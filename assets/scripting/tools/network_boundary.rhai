// Causal boundary planning for generated Modelica network roots.
//
// A `CollectionAPI:components` root compiles its included program prims into
// one generated participant. A member input may read another member directly,
// but a causal input produced outside the collection must enter through one of
// the root's own `inputs:` ports; the domain projector rejects the network
// otherwise. These planners make that routing explicit and repeatable when a
// network is created or split from another one (for example, a presentation
// network beside the physics network it observes).
//
// The caller owns boundary identities: `boundary_name` is a Rhai function
// pointer or closure `|source_prim, source_property| -> name` returning the
// root input name without the `inputs:` prefix. Every distinct external source
// gets exactly one root input; members reading the same source share it. Plans
// are typed operations for `assembly_edit::batch`; nothing here mutates USD.

/// Explicit members of a network root, or an error record when the root does
/// not author an explicit `collection:components` membership.
fn members(doc, root) {
    let record = query("QueryUsdPrim", #{ doc_id: doc, path: root, children: false,
        position: false, relationships: true });
    if record == () || record.ok == false {
        return #{ ok: false, error: root + ": network root has not composed", members: [] };
    }
    let rule = record.attrs["collection:components:expansionRule"];
    if rule != "explicitOnly" {
        return #{ ok: false, error: root + ": boundary planning requires explicitOnly collection membership", members: [] };
    }
    let included = record.relationships["collection:components:includes"];
    if included == () || included.len() == 0 {
        return #{ ok: false, error: root + ": network root includes no members", members: [] };
    }
    #{ ok: true, members: included }
}

/// Every input of `members` whose connection source is outside that membership.
/// `members` is the network's explicit membership: pass `members(doc, root).members`
/// for an authored network, or the planned list when the same batch authors it.
/// Each record names the member, its input, the input's authored USD type and the
/// external source property. Connections to the root's own boundary or to another
/// member are internal and are not reported.
fn external_inputs(doc, root, members) {
    if type_of(members) != "array" || members.len() == 0 {
        return #{ ok: false, error: root + ": boundary planning needs the network's members", inputs: [] };
    }
    let inputs = [];
    for member in members {
        let record = query("QueryUsdPrim", #{ doc_id: doc, path: member, children: false,
            position: false, connections: true });
        if record == () || record.ok == false || record.connections == () {
            return #{ ok: false, error: member + ": network member has not composed", inputs: [] };
        }
        let types = #{};
        let inspected = query("InspectUsdDocument", #{ doc_id: doc, path: member });
        if inspected != () && inspected.prim != () && inspected.prim.attributes != () {
            for attribute in inspected.prim.attributes { types[attribute.name] = attribute.type; }
        }
        for name in record.connections.keys() {
            if !name.starts_with("inputs:") { continue; }
            let sources = record.connections[name];
            // An explicitly empty connection list leaves the input unconnected.
            if sources.len() == 0 { continue; }
            if sources.len() != 1 {
                return #{ ok: false, error: member + "." + name + ": a causal input needs exactly one source", inputs: [] };
            }
            let source = sources[0];
            let split = source.index_of(".");
            if split < 1 {
                return #{ ok: false, error: member + "." + name + ": source is not a property path", inputs: [] };
            }
            let source_prim = source.sub_string(0, split);
            if source_prim == root || members.contains(source_prim) { continue; }
            let kind = types[name];
            if kind == () {
                return #{ ok: false, error: member + "." + name + ": authored input type is unavailable", inputs: [] };
            }
            inputs.push(#{ member: member, input: name, type_name: kind, source: source,
                source_prim: source_prim, source_property: source.sub_string(split + 1) });
        }
    }
    #{ ok: true, inputs: inputs }
}

/// Route every external member input through one root boundary input per
/// distinct source. The plan authors `root.inputs:<name>` connected to the
/// real producer and retargets each member input to that boundary port.
/// Re-running it on a routed network authors no member retargets.
fn route_external_inputs_plan(doc, edit_target, root, members, boundary_name) {
    let external = external_inputs(doc, root, members);
    if !external.ok { return #{ ok: false, error: external.error, ops: [] }; }
    let boundaries = #{};
    let ops = [];
    for item in external.inputs {
        let name = boundary_name.call(item.source_prim, item.source_property);
        if type_of(name) != "string" || name == "" || name.contains(":") || name.contains(".") {
            return #{ ok: false, error: item.source + ": boundary_name must return a plain port identifier", ops: [] };
        }
        let existing = boundaries[name];
        if existing == () {
            boundaries[name] = #{ source: item.source, type_name: item.type_name };
            ops.push(#{ SetConnection: #{ edit_target: edit_target, path: root,
                name: "inputs:" + name, type_name: item.type_name, sources: [item.source] } });
        } else if existing.source != item.source || existing.type_name != item.type_name {
            return #{ ok: false, error: "inputs:" + name + " would carry both " + existing.source
                + " and " + item.source, ops: [] };
        }
        ops.push(#{ SetConnection: #{ edit_target: edit_target, path: item.member, name: item.input,
            type_name: item.type_name, sources: [root + ".inputs:" + name] } });
    }
    #{ ok: true, kind: "network_boundary_routes", boundary_count: boundaries.len(),
       routed_inputs: external.inputs.len(), ops: ops, no_op: ops.len() == 0 }
}
