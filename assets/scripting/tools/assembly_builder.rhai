// Semantic USD assembly construction tools.
//
// This library is intentionally Rhai-only. It turns common authoring intents
// such as "make a movable cube", "place this part", and "align these edges"
// into the existing typed USD operation plans. The document command layer
// still owns target validation, journalling, composition, and projection.
// Dropping a replacement .rhai in the tool-library path updates this policy
// without a Rust-core change or a second USD writer.

fn plan_error(message) {
    #{ ok: false, error: message, ops: [] }
}

fn cardinal_axis(axis) {
    axis == "X" || axis == "Y" || axis == "Z"
}

fn axis_index(axis) {
    if axis == "X" { return 0; }
    if axis == "Y" { return 1; }
    if axis == "Z" { return 2; }
    -1
}

fn vector3(value, label) {
    if value == () { return plan_error(label + " must have three components"); }
    let value = if type_of(value) == "Vec3" { vec3_array(value) } else { value };
    if type_of(value) != "array" || value.len() != 3 {
        return plan_error(label + " must have three components");
    }
    #{ ok: true, value: value }
}

fn parent_path(path) {
    let parts = path.split("/");
    if parts.len() <= 2 { return "/"; }
    let last = parts.len() - 1;
    let result = "";
    for i in 1..last {
        if i > 1 { result += "/"; }
        result += parts[i];
    }
    if result == "" { "/" } else { "/" + result }
}

fn variant_selection_values(path, variants) {
    let selections = [];
    if variants == () { return #{ ok: true, value: selections }; }
    let seen = [];
    for selection in variants {
        if selection == () || selection.variant_set == ()
            || selection.variant == () || selection.variant_set == ""
            || selection.variant == "" || seen.contains(selection.variant_set) {
            return plan_error(path + ": variants require unique variant_set and variant fields");
        }
        seen.push(selection.variant_set);
        selections.push(selection);
    }
    #{ ok: true, value: selections }
}

/// Return one local transform change set. Rotation is Euler XYZ degrees and
/// scale is unitless, matching the existing Inspector transform contract.
/// The result is a pure typed plan; it does not mutate the document.
fn place_plan(edit_target, path, translation, rotation, scale) {
    if edit_target == () || path == () {
        return plan_error("place_plan requires an edit target and exact prim path");
    }
    if translation == () && rotation == () && scale == () {
        return plan_error("place_plan requires translation, rotation, or scale");
    }
    if translation != () {
        let valid = vector3(translation, "translation");
        if !valid.ok { return valid; }
    }
    if rotation != () {
        let valid = vector3(rotation, "rotation");
        if !valid.ok { return valid; }
    }
    if scale != () {
        let valid = vector3(scale, "scale");
        if !valid.ok { return valid; }
    }

    let ops = [];
    if translation != () {
        ops.push(#{ SetTranslate: #{
            edit_target: edit_target,
            path: path,
            value: translation,
        }});
    }
    if rotation != () {
        ops.push(#{ SetRotate: #{
            edit_target: edit_target,
            path: path,
            value: rotation,
        }});
    }
    if scale != () {
        ops.push(#{ SetScale: #{
            edit_target: edit_target,
            path: path,
            value: scale,
        }});
    }
    // The canonical transform reader evaluates the authored xform order.  A
    // scale-before-translate order would scale a part's placement (for
    // example, turning a 1.5 m rail offset into 0.15 m when its section is
    // 0.1 m).  Every generated placement therefore owns one deterministic
    // translate → rotate → scale order, independent of the weaker source
    // opinion that happened to exist before this edit.
    let order = "[";
    let order_count = 0;
    if translation != () {
        order += "\"xformOp:translate\"";
        order_count += 1;
    }
    if rotation != () {
        if order_count > 0 { order += ", "; }
        order += "\"xformOp:rotateXYZ\"";
        order_count += 1;
    }
    if scale != () {
        if order_count > 0 { order += ", "; }
        order += "\"xformOp:scale\"";
    }
    order += "]";
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target,
        path: path,
        name: "xformOpOrder",
        type_name: "token[]",
        value: order,
    }});
    #{ ok: true, kind: "placement", path: path, ops: ops }
}

/// Build a generic multi-parameter edit for one exact prim.
///
/// `parameters` is an array of `{ name, type_name, value }` maps. `value` is
/// the canonical USD literal string, so this helper supports scalar and
/// structured properties without inventing a second value codec. The helper
/// only validates the plan and returns typed `SetAttribute` operations; callers
/// submit them through `assembly_edit::batch` or `assembly_edit::propose`, the
/// same compound document boundary used by the Inspector and API.
fn parameter_plan(edit_target, path, parameters) {
    if edit_target == () || path == () || parameters == () {
        return plan_error("parameter_plan requires an edit target, exact prim path, and parameter list");
    }
    if !path.starts_with("/") || path.ends_with("/") && path != "/" {
        return plan_error("parameter_plan path must be an absolute USD prim path");
    }
    if parameters.len() == 0 {
        return plan_error("parameter_plan requires at least one parameter");
    }

    let names = [];
    let ops = [];
    for parameter in parameters {
        if parameter == () || parameter.name == () || parameter.type_name == ()
            || parameter.value == () || parameter.name == ""
            || parameter.type_name == "" {
            return plan_error(path + ": parameters require name, type_name, and value");
        }
        if names.contains(parameter.name) {
            return plan_error(path + ": parameter names must be unique");
        }
        names.push(parameter.name);
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target,
            path: path,
            name: parameter.name,
            type_name: parameter.type_name,
            value: parameter.value,
        }});
    }
    #{ ok: true, kind: "parameter_edit", path: path, parameters: names, ops: ops }
}

// Build the standard authored terrain-material inputs for a stable lunar
// albedo. The expensive orthophoto decode and illumination-field removal are
// performed once by the native `lunco-assets-processing` `kind = "albedo"` pipeline. This
// helper is deliberately policy-only: it validates the logical asset paths and
// returns ordinary USD SetAttribute operations for the caller's existing
// generation-checked assembly_edit boundary.
//
// `shader_path` is the exact UsdShade.Shader prim, not the geometry prim. The
// caller may extend the returned parameter list with mineral/surface inputs or
// a Twin-specific weight without adding another Rust writer.
fn lunar_albedo_material_plan(edit_target, shader_path, albedo_asset, normal_asset, albedo_weight, normal_weight) {
    if edit_target == () || shader_path == () || albedo_asset == () {
        return plan_error("lunar_albedo_material_plan requires edit target, shader path, and albedo asset");
    }
    if !shader_path.starts_with("/") || shader_path.ends_with("/") {
        return plan_error("lunar_albedo_material_plan requires an absolute UsdShade.Shader path");
    }
    if type_of(albedo_asset) != "string" || albedo_asset == ""
        || (!albedo_asset.starts_with("twin://") && !albedo_asset.starts_with("lunco://")) {
        return plan_error("albedo asset must be a logical twin:// or lunco:// asset path");
    }
    if (type_of(albedo_weight) != "i64" && type_of(albedo_weight) != "f64")
        || albedo_weight < 0.0 || albedo_weight > 1.0 {
        return plan_error("albedo weight must be in [0, 1]");
    }
    let params = [
        #{ name: "inputs:albedo_map", type_name: "asset", value: "@" + albedo_asset + "@" },
        #{ name: "inputs:weight_albedo", type_name: "float", value: albedo_weight },
    ];
    if normal_asset != () {
        if type_of(normal_asset) != "string" || normal_asset == ""
            || (!normal_asset.starts_with("twin://") && !normal_asset.starts_with("lunco://")) {
            return plan_error("normal asset must be a logical twin:// or lunco:// asset path");
        }
        if (type_of(normal_weight) != "i64" && type_of(normal_weight) != "f64")
            || normal_weight < 0.0 || normal_weight > 1.0 {
            return plan_error("normal weight must be in [0, 1]");
        }
        params.push(#{ name: "inputs:normal_map", type_name: "asset", value: "@" + normal_asset + "@" });
        params.push(#{ name: "inputs:weight_normal", type_name: "float", value: normal_weight });
    }
    parameter_plan(edit_target, shader_path, params)
}

// Return the small, schema-owned field vocabulary exposed by the editor.
// Names outside this vocabulary are rejected instead of being guessed from a
// prim or written as an unregistered LunCo property. `inputs:` and `outputs:`
// are standard USD properties whose concrete type is supplied by inspection.
fn standard_editable_field_definition(name) {
    if name == () || type_of(name) != "string" || name == "" { return (); }
    if name == "xformOp:translate" {
        return #{ owner: "UsdGeom.Xformable", kind: "transform", type_name: "double3", units: "m", edit_kind: "translate", writable: true };
    }
    if name == "xformOp:rotateXYZ" {
        return #{ owner: "UsdGeom.Xformable", kind: "transform", type_name: "double3", units: "deg", edit_kind: "rotate", writable: true };
    }
    if name == "xformOp:scale" {
        return #{ owner: "UsdGeom.Xformable", kind: "transform", type_name: "double3", units: "unitless", edit_kind: "scale", writable: true };
    }
    if name == "xformOpOrder" {
        return #{ owner: "UsdGeom.Xformable", kind: "structure", type_name: "token[]", units: "()", edit_kind: "readonly", writable: false };
    }
    if name == "size" {
        return #{ owner: "UsdGeom.Gprim", kind: "geometry", type_name: "double", units: "m", edit_kind: "attribute", writable: true };
    }
    if name == "radius" || name == "height" {
        return #{ owner: "UsdGeom.Gprim", kind: "geometry", type_name: "double", units: "m", edit_kind: "attribute", writable: true };
    }
    if name == "axis" || name == "visibility" || name == "purpose" {
        return #{ owner: "UsdGeom.Gprim", kind: "geometry", type_name: "token", units: "()", edit_kind: "attribute", writable: true };
    }
    if name == "extent" {
        return #{ owner: "UsdGeom.Boundable", kind: "derived_geometry", type_name: "float3[]", units: "m", edit_kind: "readonly", writable: false };
    }
    if name == "physics:mass" {
        return #{ owner: "UsdPhysics.MassAPI", kind: "physics", type_name: "float", units: "kg", edit_kind: "attribute", writable: true };
    }
    if name == "physics:centerOfMass" {
        return #{ owner: "UsdPhysics.MassAPI", kind: "physics", type_name: "point3f", units: "m", edit_kind: "attribute", writable: true };
    }
    if name == "physics:diagonalInertia" {
        return #{ owner: "UsdPhysics.MassAPI", kind: "physics", type_name: "float3", units: "kg*m^2", edit_kind: "attribute", writable: true };
    }
    if name == "physics:principalAxes" {
        return #{ owner: "UsdPhysics.MassAPI", kind: "physics", type_name: "quatf", units: "unitless", edit_kind: "attribute", writable: true };
    }
    if name == "physics:collisionEnabled" || name == "physics:kinematicEnabled"
        || name == "physics:startsAsleep" {
        return #{ owner: "UsdPhysics", kind: "physics", type_name: "bool", units: "()", edit_kind: "attribute", writable: true };
    }
    if name == "material:binding" {
        return #{ owner: "UsdShade", kind: "relationship", type_name: "relationship", units: "()", edit_kind: "relationship", writable: true };
    }
    if name == "physics:simulationOwner" || name == "physics:body0"
        || name == "physics:body1" {
        return #{ owner: "UsdPhysics", kind: "relationship", type_name: "relationship", units: "()", edit_kind: "relationship", writable: true };
    }
    if name == "kind" {
        return #{ owner: "USD metadata", kind: "metadata", type_name: "token", units: "()", edit_kind: "kind", writable: true };
    }
    if name.starts_with("inputs:") && name.len() > "inputs:".len() {
        return #{ owner: "USD attribute", kind: "parameter", type_name: (), units: "()", edit_kind: "attribute", writable: true };
    }
    if name.starts_with("outputs:") && name.len() > "outputs:".len() {
        return #{ owner: "USD attribute", kind: "port", type_name: (), units: "()", edit_kind: "attribute", writable: true };
    }
    if name.starts_with("variant:") && name.len() > "variant:".len() {
        return #{ owner: "USD metadata", kind: "variant", type_name: "token", units: "()", edit_kind: "variant", writable: true };
    }
    ()
}

fn editable_attribute_record(prim, name) {
    if prim == () || prim.attributes == () { return (); }
    for attribute in prim.attributes {
        if attribute.name == name { return attribute; }
    }
    ()
}

fn editable_source_record(target) {
    if target == () || target.prim_stack == () || target.prim_stack.len() == 0 {
        return ();
    }
    target.prim_stack[0]
}

fn editable_value_matches(actual, expected) {
    if actual == () || expected == () { return actual == expected; }
    if type_of(expected) == "array" {
        if type_of(actual) != "array" || actual.len() != expected.len() { return false; }
        for i in 0..expected.len() {
            if !editable_value_matches(actual[i], expected[i]) { return false; }
        }
        return true;
    }
    if type_of(expected) == "string" || type_of(expected) == "bool" {
        return actual == expected;
    }
    if type_of(actual) == "string" || type_of(actual) == "bool" {
        return false;
    }
    (actual - expected).abs() <= 0.000001
}

fn editable_usd_literal(type_name, value) {
    if type_name == () || type_name == "" || value == () { return (); }
    if type_of(value) == "array" {
        if value.len() == 3 { return assembly_edit::tuple3_literal(value); }
        if value.len() == 4 { return assembly_edit::quat4_literal(value); }
        return ();
    }
    if type_name == "token" || type_name == "string" || type_name == "asset" {
        if type_of(value) != "string" || value.contains("\"") { return (); }
        return "\"" + value + "\"";
    }
    if type_name == "bool" {
        if type_of(value) != "bool" { return (); }
        return value.to_string();
    }
    if type_of(value) == "string" || type_of(value) == "bool" {
        return ();
    }
    value.to_string()
}

fn editable_catalog_field(properties, name) {
    for property in properties {
        if property.name == name { return property; }
    }
    ()
}

fn editable_property_catalog(doc, path, edit_target, requested) {
    if doc == () || path == () || edit_target == () {
        return plan_error("editable_property_catalog requires document, exact prim path, and edit target");
    }
    if !path.starts_with("/") || path.ends_with("/") && path != "/" {
        return plan_error("editable_property_catalog path must be an absolute USD prim path");
    }
    let inspection = assembly_edit::inspect(doc, path);
    if !query_ok(inspection) || inspection.prim == () || inspection.prim.exists != true {
        return plan_error(path + ": prim is not available for property inspection");
    }
    let target = assembly_edit::resolve_target(doc, path, edit_target);
    if !query_ok(target) || target.status != "resolved" {
        return plan_error(path + ": edit target could not resolve the composed prim");
    }

    let names = [];
    let automatic = requested == ();
    if automatic {
        if inspection.prim.attributes != () {
            for attribute in inspection.prim.attributes {
                if standard_editable_field_definition(attribute.name) != () {
                    names.push(attribute.name);
                }
            }
        }
        let kind = inspection.prim.metadata.kind.composed;
        if kind != () && kind.present == true { names.push("kind"); }
        // Variant selections are standard USD metadata and are exposed by the
        // existing document inspector, not by a parallel LunCo field.
        let variants = inspection.prim.metadata.variantSelections.composed;
        if variants != () && variants.value != () {
            for variant_set in variants.value.keys() {
                names.push("variant:" + variant_set);
            }
        }
        // Keep relationship fields visible even when their target list is
        // currently empty; the editor can then author an explicit binding.
        names.push("material:binding");
        names.push("physics:simulationOwner");
        names.push("physics:body0");
        names.push("physics:body1");
    } else {
        if type_of(requested) != "array" || requested.len() == 0 {
            return plan_error("editable_property_catalog requested fields must be a non-empty array");
        }
        for name in requested {
            if type_of(name) != "string" || name == "" {
                return plan_error(path + ": requested field names must be non-empty strings");
            }
            if standard_editable_field_definition(name) == () {
                return plan_error(path + ": unsupported or unregistered USD field `" + name + "`");
            }
            if names.contains(name) {
                return plan_error(path + ": requested field names must be unique");
            }
            names.push(name);
        }
    }

    let attrs = [];
    let rels = [];
    for name in names {
        let definition = standard_editable_field_definition(name);
        if definition.edit_kind == "relationship" {
            if !rels.contains(name) { rels.push(name); }
        } else if definition.edit_kind != "kind" && definition.edit_kind != "variant"
            && !attrs.contains(name) {
            attrs.push(name);
        }
    }
    let prim = query("QueryUsdPrim", #{
        doc_id: doc,
        path: path,
        attrs: attrs,
        rels: rels,
        children: false,
    });
    if !query_ok(prim) { return plan_error(path + ": composed property values are unavailable"); }

    let source = editable_source_record(target);
    let editable_scope = target.edit_scope == "authored_layer"
        || target.edit_scope == "local_override";
    let properties = [];
    for name in names {
        let definition = standard_editable_field_definition(name);
        let attribute = editable_attribute_record(inspection.prim, name);
        let present = attribute != ();
        let value = ();
        let literal = ();
        let type_name = definition.type_name;
        if definition.edit_kind == "kind" {
            let metadata = inspection.prim.metadata.kind.composed;
            if metadata != () && metadata.present == true {
                present = true;
                value = metadata.value;
            }
        } else if definition.edit_kind == "variant" {
            let variant_set = name.sub_string("variant:".len());
            let metadata = inspection.prim.metadata.variantSelections.composed;
            if metadata != () && metadata.value != () && metadata.value[variant_set] != () {
                present = true;
                value = metadata.value[variant_set];
            }
        } else if definition.edit_kind == "relationship" {
            value = prim.relationships[name];
            present = value != () && value.len() > 0;
        } else {
            if attribute != () {
                type_name = attribute.type;
                literal = attribute.value;
            }
            if prim.attrs != () { value = prim.attrs[name]; }
        }
        let read_only_reason = if !editable_scope {
            "edit target is composed_read_only"
        } else if !definition.writable {
            "field is structural or derived and is read-only"
        } else {
            ""
        };
        properties.push(#{
            name: name,
            owner: definition.owner,
            kind: definition.kind,
            edit_kind: definition.edit_kind,
            type_name: type_name,
            units: definition.units,
            value: value,
            literal: literal,
            present: present,
            authored_here: target.authored_here,
            authored_in_document: target.authored_in_document,
            status: if target.authored_here { "authored_here" } else if editable_scope { "editable_override" } else { "read_only" },
            editable: editable_scope && definition.writable,
            edit_scope: target.edit_scope,
            source: source,
            source_path: if source == () { () } else { source.path },
            read_only_reason: read_only_reason,
        });
    }
    #{
        ok: true,
        kind: "editable_property_catalog",
        doc_id: doc,
        path: path,
        edit_target: edit_target,
        generation: assembly_edit::describe(doc).generation,
        target: target,
        source: source,
        properties: properties,
        no_properties: properties.len() == 0,
    }
}

fn editable_relationship_targets(value, path) {
    if type_of(value) != "array" { return plan_error(path + " must be an array of USD prim paths"); }
    let targets = [];
    for target in value {
        if type_of(target) != "string" || !target.starts_with("/")
            || target.ends_with("/") || targets.contains(target) {
            return plan_error(path + " contains an invalid or duplicate USD prim path");
        }
        targets.push(target);
    }
    #{ ok: true, value: targets }
}

// Build a typed, generation-checked dry patch. The caller reviews and submits
// only `ops` through assembly_edit; this function never mutates USD.
fn editable_property_patch_plan(doc, edit_target, path, edits, parent_gen) {
    if doc == () || edit_target == () || path == () || edits == () {
        return plan_error("editable_property_patch_plan requires document, edit target, exact path, and edits");
    }
    if !path.starts_with("/") || path.ends_with("/") && path != "/" {
        return plan_error("editable_property_patch_plan path must be an absolute USD prim path");
    }
    if type_of(edits) != "array" { return plan_error("editable_property_patch_plan edits must be an array"); }
    let current = assembly_edit::describe(doc);
    if !query_ok(current) || current.generation == () {
        return plan_error("editable_property_patch_plan could not read document generation");
    }
    if parent_gen != () && current.generation != parent_gen {
        return plan_error("editable_property_patch_plan rejected stale document generation");
    }
    if edits.len() == 0 {
        return #{ ok: true, kind: "editable_property_patch", path: path,
            edit_target: edit_target, parent_generation: current.generation,
            changed: [], no_op: true, ops: [], catalog: () };
    }

    let names = [];
    for edit in edits {
        if edit == () || edit.name == () || type_of(edit.name) != "string"
            || edit.name == "" || edit.value == () {
            return plan_error(path + ": each edit requires a name and value");
        }
        if names.contains(edit.name) { return plan_error(path + ": edit names must be unique"); }
        names.push(edit.name);
    }
    let catalog = editable_property_catalog(doc, path, edit_target, names);
    if !catalog.ok { return catalog; }
    let ops = [];
    let changed = [];
    for edit in edits {
        let field = editable_catalog_field(catalog.properties, edit.name);
        if field == () { return plan_error(path + ": field is missing from the catalog"); }
        if !field.editable { return plan_error(path + ": field `" + edit.name + "` is not editable"); }
        let value = edit.value;
        if field.edit_kind == "translate" || field.edit_kind == "rotate"
            || field.edit_kind == "scale" {
            let valid = vector3(value, edit.name);
            if !valid.ok { return valid; }
            if editable_value_matches(field.value, value) { continue; }
            if field.edit_kind == "translate" {
                ops.push(#{ SetTranslate: #{
                    edit_target: edit_target, path: path, value: value,
                }});
            } else if field.edit_kind == "rotate" {
                ops.push(#{ SetRotate: #{
                    edit_target: edit_target, path: path, value: value,
                }});
            } else {
                ops.push(#{ SetScale: #{
                    edit_target: edit_target, path: path, value: value,
                }});
            }
        } else if field.edit_kind == "kind" {
            if type_of(value) != "string" || value == "" {
                return plan_error(path + ": kind must be a non-empty string");
            }
            if editable_value_matches(field.value, value) { continue; }
            ops.push(#{ SetPrimKind: #{ edit_target: edit_target, path: path, kind: value }});
        } else if field.edit_kind == "variant" {
            if type_of(value) != "string" || value == "" {
                return plan_error(path + ": variant selection must be a non-empty string");
            }
            if editable_value_matches(field.value, value) { continue; }
            ops.push(#{ SetVariantSelection: #{
                edit_target: edit_target,
                path: path,
                variant_set: edit.name.sub_string("variant:".len()),
                variant: value,
            }});
        } else if field.edit_kind == "relationship" {
            let valid = editable_relationship_targets(value, edit.name);
            if !valid.ok { return valid; }
            if editable_value_matches(field.value, valid.value) { continue; }
            ops.push(#{ SetRelationship: #{
                edit_target: edit_target, path: path, name: edit.name, targets: valid.value,
            }});
        } else {
            let type_name = if edit.type_name == () { field.type_name } else { edit.type_name };
            if type_name == () || type_name == "" {
                return plan_error(path + ": attribute `" + edit.name + "` needs an explicit USD type");
            }
            if field.type_name != () && field.type_name != "" && type_name != field.type_name {
                return plan_error(path + ": attribute `" + edit.name + "` has the wrong USD type");
            }
            let literal = editable_usd_literal(type_name, value);
            if literal == () { return plan_error(path + ": value for `" + edit.name + "` does not match its USD type"); }
            if editable_value_matches(field.value, value) { continue; }
            ops.push(#{ SetAttribute: #{
                edit_target: edit_target, path: path, name: edit.name,
                type_name: type_name, value: literal,
            }});
        }
        changed.push(edit.name);
    }
    #{
        ok: true,
        kind: "editable_property_patch",
        path: path,
        edit_target: edit_target,
        parent_generation: current.generation,
        changed: changed,
        no_op: ops.len() == 0,
        ops: ops,
        catalog: catalog,
    }
}

/// Build one referenced component instance without writing USDA source.
///
/// The reference is the component's identity and composition boundary; local
/// schemas, attributes, and transform opinions are explicit instance
/// decisions. Variant selections have a separate second-phase plan because
/// they recompose the subtree and must not race first-use reference loading.
/// The parent and target are inspected before a plan is returned, so a recipe
/// cannot silently create a duplicate or write below a missing frame. The
/// typed document owner still validates the reference, composition, and
/// operation ordering when the plan is reviewed. Both package (`lunco://`)
/// and Twin-local (`twin://`) asset identities are accepted.
fn referenced_instance_plan(doc, edit_target, parent, name, type_name, asset,
    translation, rotation, scale, api_schemas, attributes) {
    referenced_instance_targeted_plan(
        doc, edit_target, parent, name, type_name, asset, (),
        translation, rotation, scale, api_schemas, attributes,
    )
}

/// Build a referenced component instance with an optional explicit prim target.
/// `reference_prim_path == ()` uses the referenced layer's defaultPrim. A
/// targeted reference is useful when a composition asset owns variants on a
/// named prim and the dynamic authoring path must preserve that identity.
fn referenced_instance_targeted_plan(doc, edit_target, parent, name, type_name, asset,
    reference_prim_path, translation, rotation, scale, api_schemas, attributes) {
    if doc == () || edit_target == () || parent == () || name == ()
        || type_name == () || asset == () {
        return plan_error("referenced_instance_plan requires document, edit target, parent, name, type, and asset");
    }
    if !parent.starts_with("/") || parent.ends_with("/") && parent != "/" {
        return plan_error("referenced_instance_plan parent must be an absolute USD path");
    }
    if name == "" || name.contains("/") {
        return plan_error("referenced_instance_plan name must be one USD identifier");
    }
    if type_name == "" {
        return plan_error("referenced_instance_plan requires an explicit USD type");
    }
    let is_lunco_asset = asset.starts_with("lunco://");
    let is_twin_asset = asset.starts_with("twin://");
    if (!is_lunco_asset && !is_twin_asset)
        || asset.len() <= if is_lunco_asset { "lunco://".len() } else { "twin://".len() }
        || asset.contains(" ") || asset.contains("@") {
        return plan_error("referenced_instance_plan asset must be a non-empty lunco:// or twin:// URI without USDA delimiters");
    }
    if reference_prim_path != () && (!reference_prim_path.starts_with("/")
        || reference_prim_path.ends_with("/")) {
        return plan_error("referenced_instance_plan reference prim path must be an absolute prim path");
    }

    let parent_record = query("QueryUsdPrim", #{
        doc_id: doc,
        path: parent,
        children: false,
    });
    if !query_ok(parent_record) {
        return plan_error(parent + ": referenced instance parent is unavailable");
    }
    let path = if parent == "/" { "/" + name } else { parent + "/" + name };
    let existing = query("QueryUsdPrim", #{
        doc_id: doc,
        path: path,
        children: false,
    });
    if query_ok(existing) {
        return plan_error(path + ": referenced instance identity is already occupied");
    }

    let schemas = [];
    if api_schemas != () {
        let seen = [];
        for schema in api_schemas {
            if schema == () || schema == "" || seen.contains(schema) {
                return plan_error(path + ": API schema list contains an empty or duplicate entry");
            }
            seen.push(schema);
            schemas.push(schema);
        }
    }

    let attrs = [];
    if attributes != () {
        let seen = [];
        for attribute in attributes {
            if attribute == () || attribute.name == () || attribute.type_name == ()
                || attribute.value == () || attribute.name == ""
                || attribute.type_name == "" || seen.contains(attribute.name) {
                return plan_error(path + ": attributes require unique name, type_name, and value fields");
            }
            seen.push(attribute.name);
            attrs.push(attribute);
        }
    }

    let authored_reference_prim_path = if reference_prim_path == () {
        ""
    } else {
        reference_prim_path
    };
    let add_prim = #{
        edit_target: edit_target,
        parent_path: parent,
        name: name,
        type_name: type_name,
        reference: asset,
        reference_prim_path: authored_reference_prim_path,
    };
    let ops = [#{ AddPrim: add_prim }];
    if schemas.len() > 0 {
        ops.push(#{ SetApiSchemas: #{
            edit_target: edit_target,
            path: path,
            schemas: schemas,
        }});
    }
    for attribute in attrs {
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target,
            path: path,
            name: attribute.name,
            type_name: attribute.type_name,
            value: attribute.value.to_string(),
        }});
    }
    if translation != () || rotation != () || scale != () {
        let placement = place_plan(edit_target, path, translation, rotation, scale);
        if !placement.ok { return placement; }
        for op in placement.ops { ops.push(op); }
    }
    #{
        ok: true,
        kind: "referenced_instance",
        path: path,
        asset: asset,
        ops: ops,
    }
}

/// Build an ordered set of referenced instances from one explicit template.
/// Each placement must provide its own USD identifier and local pose; the
/// input order is preserved in both `paths` and `ops`. The helper composes the
/// existing single-instance planner, so references, schemas, attributes, and
/// transforms keep one validation and write path.
fn referenced_instance_pattern_plan(doc, edit_target, parent, template, placements) {
    if doc == () || edit_target == () || parent == () || template == ()
        || placements == () {
        return plan_error("referenced_instance_pattern_plan requires document, edit target, parent, template, and placements");
    }
    if placements.len() == 0 {
        return plan_error("referenced_instance_pattern_plan requires at least one placement");
    }
    if template.type_name == () || template.asset == () {
        return plan_error("referenced_instance_pattern_plan template requires type_name and asset");
    }

    let names = [];
    let paths = [];
    let ops = [];
    for placement in placements {
        if placement == () || placement.name == () || placement.name == ""
            || placement.name.contains("/") {
            return plan_error("referenced_instance_pattern_plan placements require one USD identifier");
        }
        if names.contains(placement.name) {
            return plan_error(parent + "/" + placement.name + ": pattern placement identity is duplicated");
        }
        if placement.translation == () && placement.rotation == ()
            && placement.scale == () {
            return plan_error(parent + "/" + placement.name + ": pattern placement requires an explicit local pose");
        }
        names.push(placement.name);
        let reference_prim_path = if template.reference_prim_path == () {
            ()
        } else {
            template.reference_prim_path
        };
        let instance = referenced_instance_targeted_plan(
            doc, edit_target, parent, placement.name, template.type_name,
            template.asset, reference_prim_path,
            placement.translation, placement.rotation, placement.scale,
            template.api_schemas, template.attributes,
        );
        if !instance.ok { return instance; }
        paths.push(instance.path);
        for op in instance.ops { ops.push(op); }
    }
    #{
        ok: true,
        kind: "referenced_instance_pattern",
        parent: parent,
        paths: paths,
        placement_names: names,
        ops: ops,
    }
}

/// Build one mirrored referenced instance across a parent-local cardinal
/// coordinate plane. Reflection of a non-zero Euler rotation is intentionally
/// rejected: callers must provide an orientation that remains meaningful
/// under the explicit translation mirror rather than receiving a guessed
/// reflected rotation. The operation itself is delegated to the pattern and
/// single-instance planners above.
fn referenced_instance_mirror_plan(doc, edit_target, parent, template, name,
    mirror_axis, source_translation, source_rotation, scale) {
    if name == () || mirror_axis == () || source_translation == () {
        return plan_error("referenced_instance_mirror_plan requires name, mirror axis, and source translation");
    }
    if !cardinal_axis(mirror_axis) {
        return plan_error("referenced_instance_mirror_plan mirror axis must be X, Y, or Z");
    }
    let valid_translation = vector3(source_translation, "source_translation");
    if !valid_translation.ok { return valid_translation; }
    if source_rotation != () {
        let valid_rotation = vector3(source_rotation, "source_rotation");
        if !valid_rotation.ok { return valid_rotation; }
        for value in source_rotation {
            if value.abs() > 0.0001 {
                return plan_error("referenced_instance_mirror_plan supports only zero source rotation");
            }
        }
    }

    let mirrored_translation = [
        source_translation[0],
        source_translation[1],
        source_translation[2],
    ];
    let index = axis_index(mirror_axis);
    mirrored_translation[index] = -mirrored_translation[index];
    let placement = #{
        name: name,
        translation: mirrored_translation,
        rotation: source_rotation,
        scale: scale,
    };
    let pattern = referenced_instance_pattern_plan(
        doc, edit_target, parent, template, [placement],
    );
    if !pattern.ok { return pattern; }
    pattern.kind = "referenced_instance_mirror";
    pattern.mirror_axis = mirror_axis;
    pattern.source_translation = source_translation;
    pattern.mirrored_translation = mirrored_translation;
    pattern
}

/// Build a second-phase variant-selection plan for an already materialized
/// referenced instance. Variant changes recompose a subtree, so first-use
/// reference materialization must complete before this plan is proposed. The
/// plan is still pure and dynamically reloadable; the document owner remains
/// responsible for the coarse rebuild and journal boundary.
fn select_variants_plan(doc, edit_target, path, variants) {
    if doc == () || edit_target == () || path == () || variants == () {
        return plan_error("select_variants_plan requires document, edit target, path, and variants");
    }
    if !path.starts_with("/") || path.ends_with("/") {
        return plan_error("select_variants_plan path must be an absolute USD prim path");
    }
    let record = query("QueryUsdPrim", #{ doc_id: doc, path: path, children: false });
    if !query_ok(record) {
        return plan_error(path + ": variant-selection target is unavailable");
    }
    let valid = variant_selection_values(path, variants);
    if !valid.ok { return valid; }
    if valid.value.len() == 0 {
        return plan_error(path + ": select_variants_plan requires at least one selection");
    }
    let ops = [];
    for selection in valid.value {
        ops.push(#{ SetVariantSelection: #{
            edit_target: edit_target,
            path: path,
            variant_set: selection.variant_set,
            variant: selection.variant,
        }});
    }
    #{
        ok: true,
        kind: "variant_selection",
        path: path,
        variants: valid.value,
        ops: ops,
    }
}

/// Build an empty authored Xform frame with an optional local placement.
///
/// Frames are the namespace and transform owner for authored parts; geometry,
/// collision, body, and joint contracts remain separate explicit plans. This
/// small unit lets higher-level Rhai recipes create a clean hierarchy without
/// spelling a raw USD prim operation at every call site.
fn frame_plan(edit_target, parent, name, translation, rotation, scale) {
    if edit_target == () || parent == () || name == () || name == ""
        || name.contains("/") {
        return plan_error("frame_plan requires an edit target, parent, and one Xform name");
    }
    if !parent.starts_with("/") || parent.ends_with("/") && parent != "/" {
        return plan_error("frame_plan parent must be an absolute USD path");
    }
    let path = if parent == "/" { "/" + name } else { parent + "/" + name };
    let placement = place_plan(edit_target, path, translation, rotation, scale);
    if !placement.ok && (translation != () || rotation != () || scale != ()) {
        return placement;
    }
    let ops = [#{ AddPrim: #{
        edit_target: edit_target,
        parent_path: parent,
        name: name,
        type_name: "Xform",
        reference: (),
        reference_prim_path: "",
    }}];
    if placement.ok {
        for op in placement.ops { ops.push(op); }
    }
    #{ ok: true, kind: "frame", path: path, ops: ops }
}

/// Build a standard Cube shape under an existing frame with an explicit scale
/// and collider. This helper never creates a body or a wrapper Xform.
fn cube_shape_plan(edit_target, parent, name, size, scale, collision_enabled) {
    if edit_target == () || parent == () || name == () || name == ""
        || name.contains("/") {
        return plan_error("cube_shape_plan requires an edit target, parent path, and name");
    }
    if !parent.starts_with("/") || parent.ends_with("/") && parent != "/" {
        return plan_error("cube_shape_plan parent must be an absolute USD path");
    }
    if size == () || size <= 0.0 {
        return plan_error("cube_shape_plan requires a positive size");
    }
    let shape = if parent == "/" { "/" + name } else { parent + "/" + name };
    let ops = [#{ AddPrim: #{
        edit_target: edit_target,
        parent_path: parent,
        name: name,
        type_name: "Cube",
        reference: (),
        reference_prim_path: "",
    }}];
    if scale != () {
        let valid = vector3(scale, "cube scale");
        if !valid.ok { return valid; }
        ops.push(#{ SetScale: #{
            edit_target: edit_target,
            path: shape,
            value: scale,
        }});
    }
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target,
        path: shape,
        name: "size",
        type_name: "double",
        value: size.to_string(),
    }});
    ops.push(#{ SetApiSchemas: #{
        edit_target: edit_target,
        path: shape,
        schemas: ["PhysicsCollisionAPI"],
    }});
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target,
        path: shape,
        name: "physics:collisionEnabled",
        type_name: "bool",
        value: collision_enabled.to_string(),
    }});
    #{ ok: true, kind: "cube_shape", path: shape, ops: ops }
}

/// Derive a hidden collision primitive from a composed sibling in the same frame.
/// Geometry and ordered transforms come from the source; dynamics stay with
/// the nearest rigid body. Reject unsupported transform stacks before editing.
fn collision_proxy_plan(doc, edit_target, source_path, proxy_path) {
    if edit_target == () || source_path == proxy_path || !source_path.starts_with("/")
        || !proxy_path.starts_with("/") || parent_path(source_path) != parent_path(proxy_path) {
        return plan_error("collision proxy requires distinct absolute sibling paths");
    }
    let source = composed_query(doc, #{path:source_path,children:false,
        attrs:["radius","height","axis","size","xformOp:translate",
            "xformOp:rotateXYZ","xformOp:scale","xformOpOrder"]});
    if !query_ok(source) || !["Cylinder","Cube"].contains(source.type_name) {
        return plan_error(source_path + ": collision source must be a composed Cylinder or Cube");
    }
    let a=source.attrs;
    let order=if a["xformOpOrder"] == () { [] } else { a["xformOpOrder"] };
    let expected=[];
    for name in ["xformOp:translate","xformOp:rotateXYZ","xformOp:scale"] {
        if order.contains(name) { expected.push(name); }
    }
    if order != expected {
        return plan_error(source_path + ": collision source requires translate, rotateXYZ, scale order without reset or inverse operations");
    }
    let translation=if order.contains("xformOp:translate") {a["xformOp:translate"]} else {()};
    let rotation=if order.contains("xformOp:rotateXYZ") {a["xformOp:rotateXYZ"]} else {()};
    let scale=if order.contains("xformOp:scale") {a["xformOp:scale"]} else {()};
    for name in order {
        let valid=finite_vector3(a[name],source_path+" "+name);
        if !valid.ok {return valid;}
    }
    let parts=proxy_path.split("/");
    let parent=parent_path(proxy_path);
    let name=parts[parts.len()-1];
    let shape=if source.type_name == "Cylinder" {
        if a.radius == () || !a.radius.is_finite() || a.height == () || !a.height.is_finite() {
            return plan_error(source_path + ": finite cylinder dimensions are required");
        }
        cylinder_shape_plan_axis(edit_target,parent,name,a.radius,a.height,
            translation,rotation,scale,a.axis,true)
    } else {
        if a.size == () || !a.size.is_finite() {
            return plan_error(source_path + ": finite cube size is required");
        }
        cube_shape_plan(edit_target,parent,name,a.size,scale,true)
    };
    if !shape.ok {return shape;}
    let existing=composed_query(doc,#{path:proxy_path,children:false,schemas:true});
    if query_ok(existing) && existing.type_name != source.type_name {
        return plan_error(proxy_path + ": proxy type differs from its geometry source");
    }
    if query_ok(existing) && existing.api_schemas.contains("PhysicsRigidBodyAPI") {
        return plan_error(proxy_path+": a generated collider cannot replace a rigid body");
    }
    let schemas=if query_ok(existing) {existing.api_schemas} else {[]};
    for schema in ["PhysicsCollisionAPI","LunCoDerivedGeometryAPI"] {
        if !schemas.contains(schema) {schemas.push(schema);}
    }
    let ops=[];
    for op in shape.ops {
        if op.contains("SetApiSchemas") {continue;}
        if !query_ok(existing) || !op.contains("AddPrim") {ops.push(op);}
    }
    ops.push(#{SetApiSchemas:#{edit_target:edit_target,path:proxy_path,schemas:schemas}});
    if source.type_name == "Cube" && order.len()>0 {
        let pose=place_plan(edit_target,proxy_path,translation,rotation,scale);
        if !pose.ok {return pose;}
        for op in pose.ops {ops.push(op);}
    }
    // An empty stack has standard USD identity semantics, including on updates.
    ops.push(#{SetAttribute:#{edit_target:edit_target,path:proxy_path,
        name:"xformOpOrder",type_name:"token[]",value:order.to_string()}});
    for item in [#{name:"purpose",value:"proxy"},#{name:"visibility",value:"invisible"}] {
        ops.push(#{SetAttribute:#{edit_target:edit_target,path:proxy_path,
            name:item.name,type_name:"token",value:"\""+item.value+"\""}});
    }
    ops.push(#{SetRelationship:#{edit_target:edit_target,path:proxy_path,
        name:"lunco:derived:source",targets:[source_path]}});
    #{ok:true,path:proxy_path,source_path:source_path,ops:ops}
}

fn _mesh_tuple3(value, label) {
    if value == () || value.len() != 3 {
        throw(label + " must have three components");
    }
    "(" + value[0].to_string() + ", " + value[1].to_string() + ", "
        + value[2].to_string() + ")"
}

fn _mesh_tuple3_array(values, label) {
    let literal = "[";
    for index in 0..values.len() {
        if index > 0 { literal += ", "; }
        literal += _mesh_tuple3(values[index], label);
    }
    literal + "]"
}

fn _mesh_points_value(points, label) {
    if type_of(points) != "array" || points.is_empty() {
        return plan_error(label + " must be a non-empty point array");
    }
    let values = [];
    for point in points {
        let parsed = vector3(point, label);
        if !parsed.ok { return parsed; }
        for component in parsed.value {
            if type_of(component) == "f64" {
                if !component.is_finite() {
                    return plan_error(label + " must contain only finite coordinates");
                }
            } else if type_of(component) != "i64" {
                return plan_error(label + " coordinates must be numeric");
            }
        }
        values.push(parsed.value);
    }
    #{ok: true, value: _mesh_tuple3_array(values, label)}
}

fn _mesh_int_array(values, label) {
    let literal = "[";
    for index in 0..values.len() {
        if index > 0 { literal += ", "; }
        let value = values[index];
        if value < 0 { throw(label + " cannot contain negative indices"); }
        literal += value.to_string();
    }
    literal + "]"
}

fn _mesh_geometry_attribute_ops(edit_target, shape, points, face_counts,
                                face_indices) {
    let point_value = _mesh_points_value(points, "mesh points");
    if !point_value.ok { return point_value; }
    if type_of(face_counts) != "array" || face_counts.is_empty()
        || type_of(face_indices) != "array" || face_indices.is_empty() {
        return plan_error("mesh geometry requires non-empty points and face topology");
    }
    let index_count = 0;
    for count in face_counts {
        if type_of(count) != "i64" || count < 3 {
            return plan_error("mesh faces must contain at least three vertices");
        }
        index_count += count;
    }
    if index_count != face_indices.len() {
        return plan_error("mesh face counts do not match the index array");
    }
    for index in face_indices {
        if type_of(index) != "i64" || index < 0 || index >= points.len() {
            return plan_error("mesh face index is outside the point array");
        }
    }
    let ops = [#{ SetAttribute: #{
        edit_target: edit_target, path: shape, name: "points",
        type_name: "point3f[]", value: point_value.value,
    }}];
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target, path: shape, name: "faceVertexCounts",
        type_name: "int[]", value: _mesh_int_array(face_counts, "face counts"),
    }});
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target, path: shape, name: "faceVertexIndices",
        type_name: "int[]", value: _mesh_int_array(face_indices, "face indices"),
    }});
    #{ok: true, ops: ops}
}

/// Update only the standard UsdGeomMesh points attribute from numeric Rhai
/// vectors. The plan keeps coordinates typed until the schema-aware USD literal
/// boundary and leaves the mesh's existing face topology unchanged.
fn mesh_points_update_plan(edit_target, path, points) {
    if edit_target == () || path == () || !path.starts_with("/")
        || path == "/" || path.ends_with("/") {
        return plan_error("mesh_points_update_plan requires an edit target and absolute mesh path");
    }
    let point_value = _mesh_points_value(points, "mesh points");
    if !point_value.ok { return point_value; }
    #{ok: true, kind: "mesh_points_update", path: path,
      ops: [#{SetAttribute: #{
          edit_target: edit_target, path: path, name: "points",
          type_name: "point3f[]", value: point_value.value,
      }}]}
}

/// Standard mesh surface attributes, kept numeric until the USD wire boundary.
/// Cardinality/interpolation is selected by the mesh owner (vertex or face-varying).
fn mesh_surface_attributes_plan(edit_target, path, normals, texcoords) {
    if edit_target==() || path==() || !path.starts_with("/") || path=="/" || path.ends_with("/") {
        return plan_error("mesh surface attributes require an edit target and mesh path");
    }
    let ops=[];
    if normals!=() {
        let encoded=_mesh_points_value(normals,"mesh normals");
        if !encoded.ok {return encoded;}
        for n in normals {
            if n[0]==0.0 && n[1]==0.0 && n[2]==0.0 {
                return plan_error("mesh normals must be nonzero");
            }
        }
        ops.push(#{SetAttribute:#{edit_target:edit_target,path:path,name:"normals",
            type_name:"normal3f[]",value:encoded.value}});
    }
    if texcoords!=() {
        if type_of(texcoords)!="array" || texcoords.is_empty() {
            return plan_error("mesh texture coordinates must be a non-empty array");
        }
        let literal="[";
        for i in 0..texcoords.len() {
            let uv=texcoords[i];
            if type_of(uv)!="array" || uv.len()!=2 {
                return plan_error("mesh texture coordinates must have two components");
            }
            for v in uv {
                if type_of(v)!="i64" && type_of(v)!="f64" {
                    return plan_error("mesh texture coordinates must be numeric");
                }
                if type_of(v)=="f64" && !v.is_finite() {
                    return plan_error("mesh texture coordinates must be finite");
                }
            }
            if i>0 {literal+=", ";}
            literal+="("+uv[0]+", "+uv[1]+")";
        }
        ops.push(#{SetAttribute:#{edit_target:edit_target,path:path,name:"primvars:st",
            type_name:"texCoord2f[]",value:literal+"]"}});
    }
    #{ok:true,kind:"mesh_surface_attributes",path:path,ops:ops}
}

/// Update a UsdGeomMesh point array and face topology together while preserving
/// its material, purpose, and physics metadata.
fn mesh_geometry_update_plan(edit_target, path, points, face_counts,
                             face_indices) {
    if edit_target == () || path == () || !path.starts_with("/")
        || path == "/" || path.ends_with("/") {
        return plan_error("mesh_geometry_update_plan requires an edit target and absolute mesh path");
    }
    let attributes = _mesh_geometry_attribute_ops(edit_target, path, points,
        face_counts, face_indices);
    if !attributes.ok { return attributes; }
    #{ok: true, kind: "mesh_geometry_update", path: path, ops: attributes.ops}
}

fn _mesh_shape_attribute_ops(edit_target, shape, points, face_counts,
                             face_indices, color, collision_enabled,
                             collision_approximation) {
    let geometry = _mesh_geometry_attribute_ops(edit_target, shape, points,
        face_counts, face_indices);
    if !geometry.ok { return geometry; }
    if color == () || color.len() != 3 {
        return plan_error("mesh geometry color must have three components");
    }
    if type_of(collision_enabled) != "bool" {
        return plan_error("mesh collision state must be boolean");
    }
    let ops = geometry.ops;
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target, path: shape, name: "subdivisionScheme",
        type_name: "token", value: "\"none\"",
    }});
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target, path: shape, name: "purpose",
        type_name: "token", value: "\"render\"",
    }});
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target, path: shape, name: "primvars:displayColor",
        type_name: "color3f[]", value: "[" + _mesh_tuple3(color, "mesh color") + "]",
    }});
    if collision_approximation != () {
        let capabilities = query("AvianMeshCollisionApproximations", #{});
        if !query_ok(capabilities) || capabilities.modes == () {
            return plan_error("mesh collision approximation is not implemented by the active Avian USD adapter");
        }
        let supported = false;
        for mode in capabilities.modes {
            if mode.token == collision_approximation { supported = true; }
        }
        if !supported {
            return plan_error("mesh collision approximation is not implemented by the active Avian USD adapter");
        }
    }
    ops.push(#{ SetApiSchemas: #{
        edit_target: edit_target, path: shape, schemas: ["PhysicsCollisionAPI"],
    }});
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target, path: shape,
        name: "physics:collisionEnabled", type_name: "bool",
        value: collision_enabled.to_string(),
    }});
    if collision_approximation != () {
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: shape,
            name: "physics:approximation", type_name: "token",
            value: "\"" + collision_approximation + "\"",
        }});
    }
    #{ok: true, ops: ops}
}

// Build a small native UsdGeomMesh from typed topology arrays.  This is the
// generic escape hatch for faceted panels and housings that cannot be
// represented honestly by a Cube primitive; callers still submit the result
// through assembly_edit::batch and the normal USD authoring journal.
fn mesh_shape_plan(edit_target, parent, name, points, face_counts,
                   face_indices, color, collision_enabled) {
    if edit_target == () || parent == () || name == () || name == ""
        || name.contains("/") {
        return plan_error("mesh_shape_plan requires an edit target, parent path, and name");
    }
    if !parent.starts_with("/") || parent.ends_with("/") && parent != "/" {
        return plan_error("mesh_shape_plan parent must be an absolute USD path");
    }
    let shape = if parent == "/" { "/" + name } else { parent + "/" + name };
    let ops = [#{ AddPrim: #{
        edit_target: edit_target,
        parent_path: parent,
        name: name,
        type_name: "Mesh",
        reference: (),
        reference_prim_path: "",
    }}];
    let attributes = _mesh_shape_attribute_ops(edit_target, shape, points,
        face_counts, face_indices, color, collision_enabled, ());
    if !attributes.ok { return attributes; }
    for op in attributes.ops { ops.push(op); }
    #{ ok: true, kind: "mesh_shape", path: shape, ops: ops }
}

/// Update geometry on an existing Mesh through the same typed authoring
/// journal as mesh creation. The shared serializer and topology validation
/// keep create/update behavior aligned for generic assembly tooling.
fn mesh_shape_update_plan(edit_target, path, points, face_counts,
                          face_indices, color, collision_enabled,
                          collision_approximation) {
    if edit_target == () || path == () || !path.starts_with("/")
        || path == "/" || path.ends_with("/") {
        return plan_error("mesh_shape_update_plan requires an edit target and absolute mesh path");
    }
    let attributes = _mesh_shape_attribute_ops(edit_target, path, points,
        face_counts, face_indices, color, collision_enabled,
        collision_approximation);
    if !attributes.ok { return attributes; }
    #{ok: true, kind: "mesh_shape_update", path: path, ops: attributes.ops}
}

fn _cylinder_extent_literal(radius, height, axis) {
    let half_height = height / 2.0;
    if axis == "X" {
        return "[(-" + half_height.to_string() + ", -" + radius.to_string()
            + ", -" + radius.to_string() + "), (" + half_height.to_string()
            + ", " + radius.to_string() + ", " + radius.to_string() + ")]";
    }
    if axis == "Y" {
        return "[(-" + radius.to_string() + ", -" + half_height.to_string()
            + ", -" + radius.to_string() + "), (" + radius.to_string()
            + ", " + half_height.to_string() + ", " + radius.to_string() + ")]";
    }
    "[(-" + radius.to_string() + ", -" + radius.to_string() + ", -"
        + half_height.to_string() + "), (" + radius.to_string() + ", "
        + radius.to_string() + ", " + half_height.to_string() + ")]"
}

/// Build a standard Cylinder shape with explicit dimensions, placement,
/// schema axis, extent, and collision ownership. UsdGeomCylinder declares
/// `radius` and `height` as `double`; `extent` is the renderer-facing
/// `float3[]` bound required when either dimension is authored. The caller's
/// values remain Rhai f64 until this typed USD boundary.
fn cylinder_shape_plan_axis(edit_target, parent, name, radius, height,
    translation, rotation, scale, axis, collision_enabled) {
    if edit_target == () || parent == () || name == () || name == ""
        || name.contains("/") {
        return plan_error("cylinder_shape_plan_axis requires an edit target, parent, and one Cylinder name");
    }
    if !parent.starts_with("/") || parent.ends_with("/") && parent != "/" {
        return plan_error("cylinder_shape_plan_axis parent must be an absolute USD path");
    }
    if radius == () || radius <= 0.0 || height == () || height <= 0.0 {
        return plan_error("cylinder_shape_plan_axis requires positive radius and height");
    }
    if axis == () || !cardinal_axis(axis) {
        return plan_error("cylinder_shape_plan_axis axis must be X, Y, or Z");
    }
    let path = if parent == "/" { "/" + name } else { parent + "/" + name };
    let placement = place_plan(edit_target, path, translation, rotation, scale);
    if !placement.ok && (translation != () || rotation != () || scale != ()) {
        return placement;
    }
    if scale != () {
        for component in scale {
            if component <= 0.0 {
                return plan_error(path + ": cylinder scale components must be positive");
            }
        }
    }
    let ops = [#{ AddPrim: #{
        edit_target: edit_target,
        parent_path: parent,
        name: name,
        type_name: "Cylinder",
        reference: (),
        reference_prim_path: "",
    }}];
    if placement.ok {
        for op in placement.ops { ops.push(op); }
    }
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target,
        path: path,
        name: "radius",
        type_name: "double",
        value: radius.to_string(),
    }});
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target,
        path: path,
        name: "height",
        type_name: "double",
        value: height.to_string(),
    }});
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target,
        path: path,
        name: "axis",
        type_name: "token",
        value: "\"" + axis + "\"",
    }});
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target,
        path: path,
        name: "extent",
        type_name: "float3[]",
        value: _cylinder_extent_literal(radius, height, axis),
    }});
    ops.push(#{ SetApiSchemas: #{
        edit_target: edit_target,
        path: path,
        schemas: ["PhysicsCollisionAPI"],
    }});
    ops.push(#{ SetAttribute: #{
        edit_target: edit_target,
        path: path,
        name: "physics:collisionEnabled",
        type_name: "bool",
        value: collision_enabled.to_string(),
    }});
    #{ ok: true, kind: "cylinder_shape", path: path, axis: axis, ops: ops }
}

/// Convenience form for the USD default Z axis.
fn cylinder_shape_plan(edit_target, parent, name, radius, height,
    translation, rotation, scale, collision_enabled) {
    cylinder_shape_plan_axis(edit_target, parent, name, radius, height,
        translation, rotation, scale, "Z", collision_enabled)
}

// ── Generic component bundles ──────────────────────────────────────────────

fn bundle_plan_error(message) {
    #{ ok: false, error: message, ops: [] }
}

fn bundle_identifier(value, label) {
    if value == () || value == "" || value.contains("/") || value.contains(":") {
        return bundle_plan_error(label + " must be one USD identifier without `/` or `:`");
    }
    #{ ok: true, value: value }
}

fn bundle_vector3(value, label, positive) {
    if value == () { return bundle_plan_error(label + " must have three components"); }
    let value = if type_of(value) == "Vec3" { vec3_array(value) } else { value };
    if type_of(value) != "array" || value.len() != 3 {
        return bundle_plan_error(label + " must have three components");
    }
    for component in value {
        if !component.is_finite() || positive && component <= 0.0 {
            let rule = if positive { " finite positive" } else { " finite" };
            return bundle_plan_error(label + " must contain" + rule + " components");
        }
    }
    #{ ok: true, value: value }
}

fn bundle_vector2(value, label, ordered) {
    if value == () || value.len() != 2 {
        return bundle_plan_error(label + " must have two components");
    }
    for component in value {
        if !component.is_finite() {
            return bundle_plan_error(label + " must contain finite components");
        }
    }
    if ordered && value[0] > value[1] {
        return bundle_plan_error(label + " must be ordered from lower to upper");
    }
    #{ ok: true, value: value }
}

fn bundle_tuple2_literal(value) {
    if value == () || value.len() != 2 { return (); }
    "(" + value[0].to_string() + ", " + value[1].to_string() + ")"
}

fn bundle_token_literal(value) {
    "\"" + value + "\""
}

fn bundle_port_name(direction, name) {
    if direction == "input" { return "inputs:" + name; }
    if direction == "output" { return "outputs:" + name; }
    ()
}

fn bundle_value_matches(actual, expected) {
    if actual == () || expected == () { return actual == expected; }
    let expected = if type_of(expected) == "Vec3" { vec3_array(expected) } else { expected };
    if type_of(expected) == "array" {
        if type_of(actual) != "array" || actual.len() != expected.len() { return false; }
        for i in 0..expected.len() {
            if (actual[i] - expected[i]).abs() > 0.000001 { return false; }
        }
        return true;
    }
    if type_of(expected) != "string" && type_of(expected) != "bool" {
        return (actual - expected).abs() <= 0.000001;
    }
    actual == expected
}

fn bundle_optional_transform(spec, path) {
    let translation = if spec.translation == () { () } else { spec.translation };
    let rotation = if spec.rotation == () { () } else { spec.rotation };
    let scale = if spec.scale == () { () } else { spec.scale };
    if translation != () {
        let valid = bundle_vector3(translation, path + " translation", false);
        if !valid.ok { return valid; }
    }
    if rotation != () {
        let valid = bundle_vector3(rotation, path + " rotation", false);
        if !valid.ok { return valid; }
    }
    if scale != () {
        let valid = bundle_vector3(scale, path + " scale", true);
        if !valid.ok { return valid; }
    }
    #{ ok: true, translation: translation, rotation: rotation, scale: scale }
}

/// Normalize one reusable component contract before any USD operation is
/// proposed. Dimensions are SI metres. `geometry` is one list so a shape can
/// explicitly be visual, collision-only, or both without duplicating a path.
/// `frames` and `actuators` are named contracts, not vehicle-specific schemas.
fn component_bundle_facts(bundle) {
    if bundle == () {
        return bundle_plan_error("component_bundle_facts requires a bundle map");
    }
    if bundle.units != "m" {
        return bundle_plan_error("component bundle units must be explicit SI metres (`m`)");
    }
    let dimensions = bundle_vector3(bundle.dimensions,
        "component bundle dimensions", true);
    if !dimensions.ok { return dimensions; }
    if bundle.geometry == () || bundle.geometry.len() == 0 {
        return bundle_plan_error("component bundle requires at least one geometry entry");
    }

    let names = [];
    let geometry = [];
    let visual = [];
    let collision = [];
    for spec in bundle.geometry {
        let identity = bundle_identifier(spec.name, "geometry name");
        if !identity.ok { return identity; }
        if names.contains(spec.name) {
            return bundle_plan_error("component bundle identity is duplicated: " + spec.name);
        }
        names.push(spec.name);
        if spec.kind != "Cube" && spec.kind != "Cylinder" && spec.kind != "Cone" {
            return bundle_plan_error(spec.name + ": geometry kind must be Cube, Cylinder, or Cone");
        }
        let render = if spec.render == () { true } else { spec.render };
        let collide = if spec.collision == () { false } else { spec.collision };
        if !render && !collide {
            return bundle_plan_error(spec.name + ": geometry must render, collide, or both");
        }
        let transform = bundle_optional_transform(spec, spec.name);
        if !transform.ok { return transform; }
        let shape = #{
            name: spec.name,
            kind: spec.kind,
            render: render,
            collision: collide,
            translation: transform.translation,
            rotation: transform.rotation,
            scale: transform.scale,
            material: if spec.material == () { () } else { spec.material },
        };
        if spec.kind == "Cube" {
            let size = if spec.size == () { () } else { spec.size };
            if size == () || !size.is_finite() || size <= 0.0 {
                return bundle_plan_error(spec.name + ": Cube requires a finite positive size");
            }
            shape.size = size;
        } else {
            let radius = if spec.radius == () { () } else { spec.radius };
            let height = if spec.height == () { () } else { spec.height };
            if radius == () || height == () || !radius.is_finite() || !height.is_finite()
                || radius <= 0.0 || height <= 0.0 {
                return bundle_plan_error(spec.name + ": " + spec.kind + " requires finite positive radius and height");
            }
            shape.radius = radius;
            shape.height = height;
        }
        if spec.axis != () && !cardinal_axis(spec.axis) {
            return bundle_plan_error(spec.name + ": axis must be X, Y, or Z");
        }
        shape.axis = if spec.axis == () { () } else { spec.axis };
        if shape.material != () && (!shape.material.starts_with("/") || shape.material.ends_with("/")) {
            return bundle_plan_error(spec.name + ": material must be an absolute USD prim path");
        }
        geometry.push(shape);
        if render { visual.push(spec.name); }
        if collide { collision.push(spec.name); }
    }

    let frames = [];
    let mount = ();
    if bundle.frames != () {
        for spec in bundle.frames {
            let identity = bundle_identifier(spec.name, "frame name");
            if !identity.ok { return identity; }
            if names.contains(spec.name) {
                return bundle_plan_error("component bundle identity is duplicated: " + spec.name);
            }
            names.push(spec.name);
            if spec.role != "datum" && spec.role != "attachment" && spec.role != "actuator" {
                return bundle_plan_error(spec.name + ": frame role must be datum, attachment, or actuator");
            }
            let transform = bundle_optional_transform(spec, spec.name);
            if !transform.ok { return transform; }
            let frame = #{
                name: spec.name,
                role: spec.role,
                translation: transform.translation,
                rotation: transform.rotation,
                scale: transform.scale,
                mount_kind: if spec.mount_kind == () { () } else { spec.mount_kind },
            };
            if frame.mount_kind != () {
                if spec.role != "attachment" || frame.mount_kind == "" {
                    return bundle_plan_error(spec.name + ": mount_kind is only valid on a named attachment frame");
                }
                let mount_identity = bundle_identifier(frame.mount_kind, "mount kind");
                if !mount_identity.ok { return mount_identity; }
                if mount != () {
                    return bundle_plan_error("component bundle may advertise only one standard mount plug");
                }
                mount = frame;
            }
            frames.push(frame);
        }
    }

    let actuators = [];
    if bundle.actuators != () {
        let actuator_names = [];
        for spec in bundle.actuators {
            let identity = bundle_identifier(spec.name, "actuator name");
            if !identity.ok { return identity; }
            if actuator_names.contains(spec.name) {
                return bundle_plan_error("component actuator is duplicated: " + spec.name);
            }
            actuator_names.push(spec.name);
            if spec.direction != "input" && spec.direction != "output" {
                return bundle_plan_error(spec.name + ": actuator direction must be input or output");
            }
            if spec.unit == () || spec.unit == "" {
                return bundle_plan_error(spec.name + ": actuator unit is required");
            }
            if spec.frame == () || spec.frame == "" {
                return bundle_plan_error(spec.name + ": actuator requires an explicit frame");
            }
            let frame_found = false;
            for frame in frames {
                if frame.name == spec.frame {
                    frame_found = true;
                    if frame.role != "actuator" {
                        return bundle_plan_error(spec.name + ": actuator frame must have role actuator");
                    }
                }
            }
            if !frame_found {
                return bundle_plan_error(spec.name + ": actuator frame is not declared");
            }
            let default_value = if spec.default_value == () { 0.0 } else { spec.default_value };
            if !default_value.is_finite() {
                return bundle_plan_error(spec.name + ": actuator default_value must be finite");
            }
            let limits = ();
            if spec.limits != () {
                limits = bundle_vector2(spec.limits, spec.name + " limits", true);
                if !limits.ok { return limits; }
                limits = limits.value;
            }
            actuators.push(#{
                name: spec.name,
                direction: spec.direction,
                unit: spec.unit,
                frame: spec.frame,
                default_value: default_value,
                limits: limits,
            });
        }
    }

    let mass = ();
    if bundle.mass != () {
        if bundle.mass.value == () || !bundle.mass.value.is_finite() || bundle.mass.value <= 0.0 {
            return bundle_plan_error("component mass requires a finite positive value");
        }
        let center_of_mass = bundle_vector3(bundle.mass.center_of_mass,
            "component centre of mass", false);
        if !center_of_mass.ok { return center_of_mass; }
        let diagonal_inertia = bundle_vector3(bundle.mass.diagonal_inertia,
            "component diagonal inertia", true);
        if !diagonal_inertia.ok { return diagonal_inertia; }
        mass = #{
            value: bundle.mass.value,
            center_of_mass: center_of_mass.value,
            diagonal_inertia: diagonal_inertia.value,
        };
    }

    let deployment = ();
    if bundle.deployment != () {
        if bundle.deployment.state == () || bundle.deployment.state == ""
            || bundle.deployment.units == () || bundle.deployment.units == "" {
            return bundle_plan_error("deployment requires explicit state and units");
        }
        let limits = bundle_vector2(bundle.deployment.limits,
            "deployment limits", true);
        if !limits.ok { return limits; }
        deployment = #{
            state: bundle.deployment.state,
            units: bundle.deployment.units,
            limits: limits.value,
        };
    }

    #{
        ok: true,
        units: bundle.units,
        dimensions: dimensions.value,
        geometry: geometry,
        visual: visual,
        collision: collision,
        frames: frames,
        mount: mount,
        actuators: actuators,
        mass: mass,
        deployment: deployment,
        spawnable: if bundle.spawnable == () { false } else { bundle.spawnable },
    }
}

fn bundle_geometry_plan(edit_target, parent, shape) {
    let path = parent + "/" + shape.name;
    let transform = place_plan(edit_target, path, shape.translation,
        shape.rotation, shape.scale);
    if !transform.ok && (shape.translation != () || shape.rotation != () || shape.scale != ()) {
        return transform;
    }
    let ops = [#{ AddPrim: #{
        edit_target: edit_target,
        parent_path: parent,
        name: shape.name,
        type_name: shape.kind,
        reference: (),
        reference_prim_path: "",
    }}];
    if transform.ok {
        for op in transform.ops { ops.push(op); }
    }
    if shape.kind == "Cube" {
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: "size",
            type_name: "double", value: shape.size.to_string(),
        }});
    } else {
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: "radius",
            type_name: "double", value: shape.radius.to_string(),
        }});
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: "height",
            type_name: "double", value: shape.height.to_string(),
        }});
        // UsdGeomCylinder/UsdGeomCone require an authored extent whenever
        // dimensions are authored.  `extent` is intentionally float3[] at
        // the USD/render boundary; radius and height remain double above.
        let axis = if shape.axis == () { "Z" } else { shape.axis };
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: "extent",
            type_name: "float3[]",
            value: _cylinder_extent_literal(shape.radius, shape.height, axis),
        }});
    }
    if shape.axis != () {
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: "axis",
            type_name: "token", value: bundle_token_literal(shape.axis),
        }});
    }
    if shape.collision {
        ops.push(#{ SetApiSchemas: #{
            edit_target: edit_target, path: path,
            schemas: ["PhysicsCollisionAPI"],
        }});
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path,
            name: "physics:collisionEnabled", type_name: "bool", value: "true",
        }});
    }
    if !shape.render {
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path,
            name: "visibility", type_name: "token", value: "\"invisible\"",
        }});
    }
    if shape.material != () {
        ops.push(#{ SetApiSchemas: #{
            edit_target: edit_target, path: path,
            schemas: ["MaterialBindingAPI"],
        }});
        ops.push(#{ SetRelationship: #{
            edit_target: edit_target, path: path,
            name: "material:binding", targets: [shape.material],
        }});
    }
    #{ ok: true, path: path, ops: ops }
}

/// Build one generic parametric component bundle as a pure typed USD plan.
/// USD owns prim identity, `kind`, transforms, typed geometry properties,
/// physics mass, material binding, and `inputs:`/`outputs:` ports. The bundle's
/// dimensions, actuator units/limits, and deployment state remain caller-side
/// draft data until a standard geometry, joint, variant, or Modelica declaration
/// owns them. The caller submits the returned `.ops` through one reviewed
/// `assembly_edit` proposal or batch. No vehicle identity is encoded here.
fn component_bundle_plan(edit_target, parent, name, bundle) {
    if edit_target == () || parent == () || name == () {
        return bundle_plan_error("component_bundle_plan requires edit target, parent path, name, and bundle");
    }
    if !parent.starts_with("/") || parent.ends_with("/") && parent != "/" {
        return bundle_plan_error("component_bundle_plan parent must be an absolute USD path");
    }
    let identity = bundle_identifier(name, "component bundle name");
    if !identity.ok { return identity; }
    let facts = component_bundle_facts(bundle);
    if !facts.ok { return facts; }
    let path = if parent == "/" { "/" + name } else { parent + "/" + name };
    let schemas = ["LunCoCatalogAPI"];
    if facts.mass != () { schemas.push("PhysicsMassAPI"); }
    if facts.mount != () { schemas.push("LunCoMountPlugAPI"); }
    let ops = [#{ AddPrim: #{
        edit_target: edit_target,
        parent_path: parent,
        name: name,
        type_name: "Xform",
        reference: (),
        reference_prim_path: "",
    }}];
    ops.push(#{ SetPrimKind: #{ edit_target: edit_target, path: path, kind: "component" }});
    ops.push(#{ SetApiSchemas: #{ edit_target: edit_target, path: path, schemas: schemas }});
    if facts.spawnable {
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: "lunco:spawnable",
            type_name: "bool", value: "true",
        }});
    }
    if facts.mass != () {
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: "physics:mass",
            type_name: "float", value: facts.mass.value.to_string(),
        }});
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: "physics:centerOfMass",
            type_name: "point3f", value: assembly_edit::tuple3_literal(facts.mass.center_of_mass),
        }});
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: "physics:diagonalInertia",
            type_name: "float3", value: assembly_edit::tuple3_literal(facts.mass.diagonal_inertia),
        }});
    }
    if facts.mount != () {
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: "lunco:mount:plug",
            type_name: "token", value: bundle_token_literal(facts.mount.mount_kind),
        }});
        ops.push(#{ SetRelationship: #{
            edit_target: edit_target, path: path, name: "lunco:mount:frame",
            targets: [path + "/" + facts.mount.name],
        }});
    }
    let frame_paths = [];
    for frame in facts.frames {
        let planned = frame_plan(edit_target, path, frame.name,
            frame.translation, frame.rotation, frame.scale);
        if !planned.ok { return planned; }
        for op in planned.ops { ops.push(op); }
        let frame_path = path + "/" + frame.name;
        frame_paths.push(frame_path);
    }
    for actuator in facts.actuators {
        let port_name = bundle_port_name(actuator.direction, actuator.name);
        if port_name == () {
            return bundle_plan_error("actuator direction must map to a USD inputs:/outputs: port");
        }
        ops.push(#{ SetAttribute: #{
            edit_target: edit_target, path: path, name: port_name,
            type_name: "double", value: actuator.default_value.to_string(),
        }});
    }
    let visual_paths = [];
    let collision_paths = [];
    for shape in facts.geometry {
        let planned = bundle_geometry_plan(edit_target, path, shape);
        if !planned.ok { return planned; }
        for op in planned.ops { ops.push(op); }
        if shape.render { visual_paths.push(planned.path); }
        if shape.collision { collision_paths.push(planned.path); }
    }
    #{
        ok: true,
        kind: "component_bundle",
        path: path,
        contract: facts,
        visual_paths: visual_paths,
        collision_paths: collision_paths,
        frame_paths: frame_paths,
        actuator_paths: facts.actuators.map(|actuator| path + "/" + actuator.frame),
        input_ports: facts.actuators.map(|actuator| bundle_port_name(actuator.direction, actuator.name)),
        ops: ops,
    }
}

fn bundle_transform_update_ops(edit_target, path, record, translation, rotation, scale) {
    let ops = [];
    let attrs = if record.attrs == () { #{} } else { record.attrs };
    if translation != () && !bundle_value_matches(attrs["xformOp:translate"], translation) {
        ops.push(#{ SetTranslate: #{
            edit_target: edit_target, path: path, value: translation,
        }});
    }
    if rotation != () && !bundle_value_matches(attrs["xformOp:rotateXYZ"], rotation) {
        ops.push(#{ SetRotate: #{
            edit_target: edit_target, path: path, value: rotation,
        }});
    }
    if scale != () && !bundle_value_matches(attrs["xformOp:scale"], scale) {
        ops.push(#{ SetScale: #{
            edit_target: edit_target, path: path, value: scale,
        }});
    }
    ops
}

/// Build a regeneration plan for one already-authored generic component.
///
/// The caller supplies the new component draft and optional explicit
/// Modelica/USD bindings. Existing geometry and frame identities must still
/// exist with the same primitive kinds; extra authored children and material
/// bindings are preserved. The plan changes only standard USD geometry,
/// transforms, physics mass properties, and explicit typed bindings. Bundle
/// dimensions are caller-side draft data; deployment state and actuator limits
/// belong to standard variants/joints or Modelica declarations. An unchanged
/// draft returns an empty operation list so the caller can skip the journal.
fn component_bundle_update_plan(doc, edit_target, path, bundle, bindings) {
    if doc == () || edit_target == () || path == () || bundle == () {
        return bundle_plan_error(
            "component_bundle_update_plan requires document, edit target, exact component path, and bundle",
        );
    }
    if !path.starts_with("/") || path.ends_with("/") {
        return bundle_plan_error("component_bundle_update_plan path must be an absolute USD prim path");
    }
    let facts = component_bundle_facts(bundle);
    if !facts.ok { return facts; }
    let root = query("QueryUsdPrim", #{
        doc_id: doc,
        path: path,
        attrs: [
            "lunco:spawnable", "physics:mass", "physics:centerOfMass",
            "physics:diagonalInertia", "lunco:mount:plug",
        ],
        rels: ["lunco:mount:frame"],
        children: true,
    });
    if !query_ok(root) || root.type_name != "Xform" {
        return bundle_plan_error(path + ": component root is unavailable or not an Xform");
    }

    let ops = [];
    let root_attrs = root.attrs;
    if facts.mass != () {
        if !bundle_value_matches(root_attrs["physics:mass"], facts.mass.value) {
            ops.push(#{ SetAttribute: #{
                edit_target: edit_target, path: path, name: "physics:mass",
                type_name: "float", value: facts.mass.value.to_string(),
            }});
        }
        if !bundle_value_matches(root_attrs["physics:centerOfMass"], facts.mass.center_of_mass) {
            ops.push(#{ SetAttribute: #{
                edit_target: edit_target, path: path,
                name: "physics:centerOfMass", type_name: "point3f",
                value: assembly_edit::tuple3_literal(facts.mass.center_of_mass),
            }});
        }
        if !bundle_value_matches(root_attrs["physics:diagonalInertia"], facts.mass.diagonal_inertia) {
            ops.push(#{ SetAttribute: #{
                edit_target: edit_target, path: path,
                name: "physics:diagonalInertia", type_name: "float3",
                value: assembly_edit::tuple3_literal(facts.mass.diagonal_inertia),
            }});
        }
    }
    for frame in facts.frames {
        let frame_path = path + "/" + frame.name;
        let record = query("QueryUsdPrim", #{
            doc_id: doc,
            path: frame_path,
            attrs: ["xformOp:translate", "xformOp:rotateXYZ", "xformOp:scale"],
            children: false,
        });
        if !query_ok(record) || record.type_name != "Xform" {
            return bundle_plan_error(frame_path + ": regeneration cannot change frame topology or type");
        }
        let transform_ops = bundle_transform_update_ops(edit_target, frame_path, record,
            frame.translation, frame.rotation, frame.scale);
        for op in transform_ops { ops.push(op); }
    }

    for actuator in facts.actuators {
        let frame_path = path + "/" + actuator.frame;
        let frame = query("QueryUsdPrim", #{
            doc_id: doc,
            path: frame_path,
            children: false,
        });
        if !query_ok(frame) || frame.type_name != "Xform" {
            return bundle_plan_error(frame_path + ": regeneration cannot change actuator frame topology or type");
        }
        let port_name = bundle_port_name(actuator.direction, actuator.name);
        if port_name == () {
            return bundle_plan_error("actuator direction must map to a USD inputs:/outputs: port");
        }
        let port = query("QueryUsdPrim", #{
            doc_id: doc, path: path, attrs: [port_name], children: false,
        });
        if !query_ok(port) {
            return bundle_plan_error(path + ": actuator port is unavailable: " + port_name);
        }
        if !bundle_value_matches(port.attrs[port_name], actuator.default_value) {
            ops.push(#{ SetAttribute: #{
                edit_target: edit_target, path: path, name: port_name,
                type_name: "double", value: actuator.default_value.to_string(),
            }});
        }
    }

    for shape in facts.geometry {
        let shape_path = path + "/" + shape.name;
        let record = query("QueryUsdPrim", #{
            doc_id: doc,
            path: shape_path,
            attrs: ["size", "radius", "height", "axis", "extent",
                "physics:collisionEnabled", "visibility", "xformOp:translate",
                "xformOp:rotateXYZ", "xformOp:scale"],
            rels: ["material:binding"],
            children: false,
        });
        if !query_ok(record) || record.type_name != shape.kind {
            return bundle_plan_error(shape_path + ": regeneration cannot change geometry topology or kind");
        }
        let collision_enabled = record.attrs["physics:collisionEnabled"];
        if shape.collision && collision_enabled != true {
            return bundle_plan_error(shape_path + ": collision role drifted; regeneration will not invent a collider");
        }
        if !shape.collision && collision_enabled == true {
            return bundle_plan_error(shape_path + ": collision role drifted; regeneration will not remove a collider");
        }
        let visibility = record.attrs["visibility"];
        if shape.render && visibility == "invisible" {
            return bundle_plan_error(shape_path + ": visual role drifted; regeneration will not unhide authored geometry");
        }
        if !shape.render && visibility != "invisible" {
            return bundle_plan_error(shape_path + ": visual role drifted; regeneration will not hide authored geometry");
        }
        if shape.material != () {
            let targets = record.relationships["material:binding"];
            if targets == () || targets.len() != 1 || targets[0] != shape.material {
                return bundle_plan_error(shape_path + ": material binding drifted; regeneration preserves material ownership");
            }
        }
        let transform_ops = bundle_transform_update_ops(edit_target, shape_path, record,
            shape.translation, shape.rotation, shape.scale);
        for op in transform_ops { ops.push(op); }
        let dimensions_changed = false;
        if shape.kind == "Cube" {
            if !bundle_value_matches(record.attrs["size"], shape.size) {
                ops.push(#{ SetAttribute: #{
                    edit_target: edit_target, path: shape_path, name: "size",
                    type_name: "double", value: shape.size.to_string(),
                }});
                dimensions_changed = true;
            }
        } else {
            if !bundle_value_matches(record.attrs["radius"], shape.radius) {
                ops.push(#{ SetAttribute: #{
                    edit_target: edit_target, path: shape_path, name: "radius",
                    type_name: "double", value: shape.radius.to_string(),
                }});
                dimensions_changed = true;
            }
            if !bundle_value_matches(record.attrs["height"], shape.height) {
                ops.push(#{ SetAttribute: #{
                    edit_target: edit_target, path: shape_path, name: "height",
                    type_name: "double", value: shape.height.to_string(),
                }});
                dimensions_changed = true;
            }
        }
        let axis_changed = false;
        if shape.axis != () && !bundle_value_matches(record.attrs["axis"], shape.axis) {
            ops.push(#{ SetAttribute: #{
                edit_target: edit_target, path: shape_path, name: "axis",
                type_name: "token", value: bundle_token_literal(shape.axis),
            }});
            axis_changed = true;
        }
        if shape.kind != "Cube" && (dimensions_changed || axis_changed) {
            let axis = if shape.axis == () { "Z" } else { shape.axis };
            ops.push(#{ SetAttribute: #{
                edit_target: edit_target, path: shape_path, name: "extent",
                type_name: "float3[]",
                value: _cylinder_extent_literal(shape.radius, shape.height, axis),
            }});
        }
    }

    let binding_names = [];
    if bindings != () {
        for binding in bindings {
            if binding == () || binding.path == () || binding.name == ()
                || binding.type_name == () || binding.value == ()
                || binding.expected == () || !binding.path.starts_with("/")
                || binding.name == "" || binding.type_name == ""
                || binding_names.contains(binding.path + ":" + binding.name) {
                return bundle_plan_error(path + ": bindings require unique absolute path, name, type_name, value, and expected");
            }
            let binding_prim = query("QueryUsdPrim", #{
                doc_id: doc, path: binding.path, attrs: [binding.name], children: false,
            });
            if !query_ok(binding_prim) {
                return bundle_plan_error(binding.path + ": explicit binding target is unavailable");
            }
            binding_names.push(binding.path + ":" + binding.name);
            if !bundle_value_matches(binding_prim.attrs[binding.name], binding.expected) {
                ops.push(#{ SetAttribute: #{
                    edit_target: edit_target, path: binding.path, name: binding.name,
                    type_name: binding.type_name, value: binding.value.to_string(),
                }});
            }
        }
    }
    #{
        ok: true,
        kind: "component_bundle_update",
        path: path,
        topology_preserved: true,
        bindings: binding_names,
        no_op: ops.len() == 0,
        ops: ops,
    }
}

/// Build a standard Cube part with an explicit local placement and collider.
/// This is the common visual/collision construction unit used by higher-level
/// assembly policies; it does not silently create a rigid body.
fn cube_plan(edit_target, parent, name, size, translation, rotation, scale,
    collision_enabled) {
    if edit_target == () || parent == () || name == () {
        return plan_error("cube_plan requires an edit target, parent path, and name");
    }
    if size == () || size <= 0.0 {
        return plan_error("cube_plan requires a positive size");
    }
    let path = parent + "/" + name;
    let placement = place_plan(edit_target, path, translation, rotation, scale);
    if !placement.ok && (translation != () || rotation != () || scale != ()) {
        return placement;
    }
    let shape = cube_shape_plan(edit_target, path, "Shape", size, (), collision_enabled);
    if !shape.ok { return shape; }
    let ops = [#{ AddPrim: #{
        edit_target: edit_target,
        parent_path: parent,
        name: name,
        type_name: "Xform",
        reference: (),
        reference_prim_path: "",
    }}];
    if placement.ok {
        for op in placement.ops { ops.push(op); }
    }
    for op in shape.ops { ops.push(op); }
    #{ ok: true, kind: "cube", path: path, shape: shape.path, ops: ops }
}

/// Build one complete movable cube: rigid body, explicit mass/inertia, local
/// placement, and a standard collision shape. Joint ownership remains an
/// explicit separate intent so a missing attachment cannot be hidden.
fn movable_cube_plan(edit_target, parent, name, mass, center_of_mass,
    diagonal_inertia, size, translation, rotation, scale, collision_enabled) {
    let body = assembly_edit::rigid_body_plan(
        edit_target, parent, name, mass, center_of_mass, diagonal_inertia,
    );
    if !body.ok { return body; }
    let shape = cube_shape_plan(edit_target, body.path, "Shape", size,
        scale, collision_enabled);
    if !shape.ok { return shape; }

    let placement = place_plan(edit_target, body.path, translation, rotation, ());
    if !placement.ok { return placement; }
    let ops = [];
    for op in body.ops { ops.push(op); }
    for op in placement.ops { ops.push(op); }
    for op in shape.ops { ops.push(op); }
    #{ ok: true, kind: "movable_cube", path: body.path, shape: shape.path, ops: ops }
}

/// Promote one existing composed Xform into an explicitly massed movable
/// body. This is the retrofit counterpart to `movable_cube_plan`: referenced
/// parts already own their visual/collision children, so the builder
/// must add the body opinion without replacing or duplicating that geometry.
/// Every collider path is explicit and must already exist below the body;
/// body/joint validators still own the final schema and relationship checks.
/// The first operation defines a local Xform over the composed target. It does
/// not copy the referenced children; it creates the authored prim spec required
/// for persistent schema and mass opinions to land in @root@.
fn existing_rigid_body_plan(doc, edit_target, path, mass, center_of_mass,
    diagonal_inertia, collider_paths) {
    if doc == () || edit_target == () || path == () {
        return plan_error("existing_rigid_body_plan requires a document, edit target, and exact body path");
    }
    if mass == () || mass <= 0.0 {
        return plan_error("existing_rigid_body_plan requires positive mass");
    }
    let com = assembly_edit::tuple3_literal(center_of_mass);
    let inertia = assembly_edit::tuple3_literal(diagonal_inertia);
    if com == () || inertia == () {
        return plan_error("existing_rigid_body_plan requires three-component centre of mass and inertia");
    }
    if collider_paths == () || collider_paths.len() == 0 {
        return plan_error("existing_rigid_body_plan requires explicit collider paths");
    }

    let body = query("QueryUsdPrim", #{
        doc_id: doc,
        path: path,
        children: false,
    });
    if !query_ok(body) {
        return plan_error(path + ": existing body prim is unavailable: " + body.error);
    }
    if body.type_name != "Xform" {
        return plan_error(path + ": existing movable body must be an Xform");
    }
    if body.attrs["physics:mass"] != ()
        && body.attrs["physics:centerOfMass"] != ()
        && body.attrs["physics:diagonalInertia"] != () {
        return plan_error(path + ": existing prim already has a complete body contract; use an attribute/transform edit instead of promoting it again");
    }

    let checked = [];
    for collider_path in collider_paths {
        if collider_path == () || !collider_path.starts_with(path + "/") {
            return plan_error(collider_path + ": collider must be an exact descendant of the body");
        }
        if checked.contains(collider_path) {
            return plan_error(collider_path + ": collider path is listed more than once");
        }
        let collider = query("QueryUsdPrim", #{
            doc_id: doc,
            path: collider_path,
            attrs: ["physics:collisionEnabled"],
        });
        if !query_ok(collider) {
            return plan_error(collider_path + ": explicit collider prim is unavailable");
        }
        if collider.type_name == "Xform" || collider.type_name == "Scope" {
            return plan_error(collider_path + ": collider path must name a geometric prim");
        }
        checked.push(collider_path);
    }

    #{
        ok: true,
        kind: "existing_rigid_body",
        path: path,
        colliders: checked,
        ops: [
            #{ AddPrim: #{
                edit_target: edit_target,
                parent_path: parent_path(path),
                name: path.split("/")[path.split("/").len() - 1],
                type_name: "Xform",
                reference: (),
                reference_prim_path: "",
            }},
            #{ SetApiSchemas: #{
                edit_target: edit_target,
                path: path,
                schemas: ["PhysicsRigidBodyAPI", "PhysicsMassAPI"],
            }},
            #{ SetAttribute: #{
                edit_target: edit_target,
                path: path,
                name: "physics:mass",
                type_name: "float",
                value: mass.to_string(),
            }},
            #{ SetAttribute: #{
                edit_target: edit_target,
                path: path,
                name: "physics:centerOfMass",
                type_name: "point3f",
                value: com,
            }},
            #{ SetAttribute: #{
                edit_target: edit_target,
                path: path,
                name: "physics:diagonalInertia",
                type_name: "float3",
                value: inertia,
            }},
        ],
    }
}

/// Build one existing referenced part and its required revolute attachment as
/// a single reviewed plan. The body path, joint parent, both bodies, frames,
/// axis, limits, and collider paths remain explicit; the helper only prevents
/// callers from accidentally promoting a part and forgetting its joint.
fn existing_hinged_body_plan(doc, edit_target, body_path, mass,
    center_of_mass, diagonal_inertia, collider_paths, joint_parent,
    joint_name, body0, axis, local_pos0, local_pos1, local_rot0, local_rot1,
    lower_limit, upper_limit, collision_enabled) {
    if joint_parent == () || joint_name == () || body0 == () {
        return plan_error("existing_hinged_body_plan requires an explicit joint parent, name, and body0");
    }
    if joint_parent != parent_path(body_path) {
        return plan_error("existing_hinged_body_plan requires the joint to be a sibling of the body");
    }
    if body0 == body_path {
        return plan_error("existing_hinged_body_plan requires distinct body0 and body1 paths");
    }

    let body = existing_rigid_body_plan(doc, edit_target, body_path, mass,
        center_of_mass, diagonal_inertia, collider_paths);
    if !body.ok { return body; }
    let joint = hinge_plan(edit_target, joint_parent, joint_name, body0,
        body_path, axis, local_pos0, local_pos1, local_rot0, local_rot1,
        lower_limit, upper_limit, collision_enabled);
    if !joint.ok { return joint; }

    let ops = [];
    for op in body.ops { ops.push(op); }
    for op in joint.ops { ops.push(op); }
    #{
        ok: true,
        kind: "existing_hinged_body",
        path: body_path,
        joint: joint.path,
        colliders: body.colliders,
        ops: ops,
    }
}

/// Build a fully explicit revolute hinge through the existing standard-USD
/// planner. The wrapper gives assembly policies one semantic library while
/// keeping the low-level physics contract in the shared assembly editor tool.
fn hinge_plan(edit_target, parent, name, body0, body1, axis,
    local_pos0, local_pos1, local_rot0, local_rot1, lower_limit,
    upper_limit, collision_enabled) {
    return assembly_edit::revolute_joint_plan(
        edit_target, parent, name, body0, body1, axis,
        local_pos0, local_pos1, local_rot0, local_rot1,
        lower_limit, upper_limit, collision_enabled,
    );
}

fn query_ok(record) {
    record != () && record.ok != false
}

// Preserve the requested document identity through projection admission.
// An unfinished generation remains an explicit query failure at its owner.
fn composed_query(doc, params) {
    let scoped = params;
    // The query provider uses an explicit document when one is supplied and
    // the unique mounted stage otherwise. Rhai Unit means "no document"; do
    // not serialize it as an explicit doc_id because the typed provider
    // correctly rejects non-numeric document identities.
    if doc != () { scoped.doc_id = doc; }
    query("QueryUsdPrim", scoped)
}

/// Return one structured authoring record for an exact composed prim.
///
/// This is the discovery surface for both an Editor assistant and a human
/// tool: it keeps the document handle, generation, legal edit target, exact
/// prim facts, topology, collision envelope, and authored mount affordances
/// together. It never infers a component from a name and never mutates USD.
/// Callers use the returned paths to build one of the typed plans below.
fn authoring_context(doc, path, edit_target) {
    if doc == () || path == () || edit_target == () {
        return plan_error("authoring_context requires document, exact prim path, and edit target");
    }
    if !path.starts_with("/") || path.ends_with("/") && path != "/" {
        return plan_error("authoring_context path must be an absolute USD prim path");
    }

    let document = assembly_edit::describe(doc);
    if !query_ok(document) || document.generation == () {
        return plan_error("authoring_context could not read the document generation");
    }
    let target = assembly_edit::resolve_target(doc, path, edit_target);
    if !query_ok(target) {
        return plan_error(path + ": authored edit target is unavailable");
    }
    let prim = query("QueryUsdPrim", #{
        doc_id: doc,
        path: path,
        attrs: [
            "xformOp:translate",
            "xformOp:rotateXYZ",
            "xformOp:scale",
            "xformOpOrder",
            "lunco:mount:plug",
            "physics:mass",
            "physics:collisionEnabled",
        ],
        rels: [
            "lunco:mount:sockets",
            "lunco:mount:frame",
            "lunco:mount:attachmentJoint",
            "lunco:mount:part",
        ],
        topology: true,
        collision_bounds: true,
        children: false,
    });
    if !query_ok(prim) {
        return plan_error(path + ": composed prim is unavailable: " + prim.error);
    }

    let sockets = [];
    let socket_paths = mount_relationship_targets(prim, "lunco:mount:sockets");
    for socket_path in socket_paths {
        let socket = query("QueryUsdPrim", #{
            doc_id: doc,
            path: socket_path,
            attrs: [
                "lunco:mount:socket",
                "lunco:mount:joint",
                "lunco:mount:axis",
                "lunco:mount:asset",
            ],
            rels: ["lunco:mount:part"],
        });
        let socket_available = query_ok(socket) && socket.attrs != ();
        let occupied = mount_relationship_targets(socket, "lunco:mount:part");
        sockets.push(#{
            path: socket_path,
            available: socket_available,
            kind: if socket_available { socket.attrs["lunco:mount:socket"] } else { () },
            joint: if socket_available { socket.attrs["lunco:mount:joint"] } else { () },
            axis: if socket_available { socket.attrs["lunco:mount:axis"] } else { () },
            asset: if socket_available { socket.attrs["lunco:mount:asset"] } else { () },
            occupied_by: occupied,
            empty: occupied.len() == 0,
        });
    }

    let frame_paths = mount_relationship_targets(prim, "lunco:mount:frame");
    let joint_paths = mount_relationship_targets(prim, "lunco:mount:attachmentJoint");
    let plug_kind = if prim.attrs == () { () } else { prim.attrs["lunco:mount:plug"] };
    let plug = if plug_kind == () && frame_paths.len() == 0 && joint_paths.len() == 0 {
        ()
    } else {
        #{ kind: plug_kind, frame_paths: frame_paths, joint_paths: joint_paths }
    };
    let can_realign = plug_kind != () && frame_paths.len() == 1 && joint_paths.len() == 1;
    let actions = ["inspect", "transform"];
    if socket_paths.len() != 0 { actions.push("plan_component_attachment"); }
    if can_realign { actions.push("plan_existing_mount_realignment"); }
    #{
        ok: true,
        kind: "authoring_context",
        doc_id: doc,
        path: path,
        parent_path: parent_path(path),
        edit_target: edit_target,
        generation: document.generation,
        target: target,
        prim: prim,
        topology: prim.topology,
        collision_bounds: prim.collision_bounds,
        sockets: sockets,
        plug: plug,
        actions: actions,
    }
}

/// Lift the focused Editor selection into the same exact authoring record used
/// by explicit-path tools. The selection query remains the identity owner: a
/// missing, multi-selected, stale, or ambiguous selection is an actionable
/// failure rather than an invitation to guess a path or document.
fn selected_authoring_context(preview) {
    let selection = if preview == () {
        assembly_edit::selection_context()
    } else {
        assembly_edit::selection_context_for(preview)
    };
    if !query_ok(selection) {
        return plan_error("selected_authoring_context could not read Editor selection");
    }
    if selection.selection_state != "single" || selection.primary == () {
        return plan_error("selected_authoring_context requires exactly one selected prim");
    }
    if selection.stale_selection_count != ()
        && selection.stale_selection_count.to_string() != "0" {
        return plan_error("selected_authoring_context rejects stale selection entries");
    }
    if selection.ambiguous_paths != () && selection.ambiguous_paths.len() != 0 {
        return plan_error("selected_authoring_context rejects ambiguous selection paths");
    }
    if selection.edit_target == () {
        return plan_error("selected_authoring_context selection has no edit target");
    }
    let doc = if selection.doc_id != () { selection.doc_id } else { selection.doc };
    let path = selection.primary.path;
    if doc == () || path == () {
        return plan_error("selected_authoring_context selection has no document or prim path");
    }
    let context = authoring_context(doc, path, selection.edit_target);
    if !context.ok { return context; }
    context.kind = "selected_authoring_context";
    context.selection = selection;
    context.selection_identity = selection.primary.identity;
    context
}

/// Resolve exactly one empty, authored socket for a reusable component.
///
/// The host's `lunco:mount:sockets` relationship is the source of truth. This
/// helper never searches by a leaf name or invents a socket from a grouping
/// convention; zero or multiple compatible sockets fail before the attach
/// command is submitted. The returned `joint` value is the reflected typed
/// AttachJoint expected by `assembly_edit::attach_component`.
fn find_compatible_socket(doc, host_path, socket_kind, joint_kind, asset,
    require_empty) {
    if doc == () || host_path == () || socket_kind == () || joint_kind == ()
        || asset == () {
        return plan_error("find_compatible_socket requires document, host, socket kind, joint kind, and asset");
    }

    let host = query("QueryUsdPrim", #{
        doc_id: doc,
        path: host_path,
        rels: ["lunco:mount:sockets"],
    });
    if !query_ok(host) || host.relationships == ()
        || host.relationships["lunco:mount:sockets"] == () {
        return plan_error(host_path + ": host has no authored mount sockets");
    }

    let candidates = [];
    for socket_path in host.relationships["lunco:mount:sockets"] {
        let socket = query("QueryUsdPrim", #{
            doc_id: doc,
            path: socket_path,
            attrs: [
                "lunco:mount:socket",
                "lunco:mount:joint",
                "lunco:mount:axis",
                "lunco:mount:asset",
            ],
            rels: ["lunco:mount:part"],
        });
        if !query_ok(socket) || socket.attrs == () { continue; }
        if socket.attrs["lunco:mount:socket"] != socket_kind
            || socket.attrs["lunco:mount:joint"] != joint_kind
            || socket.attrs["lunco:mount:asset"] != asset {
            continue;
        }

        let occupied = socket.relationships["lunco:mount:part"];
        if require_empty && occupied != () && occupied.len() != 0 { continue; }

        let joint = socket.attrs["lunco:mount:joint"];
        let joint_value = if joint == "fixed" {
            "Fixed"
        } else if joint == "revolute" || joint == "prismatic" {
            let axis = socket.attrs["lunco:mount:axis"];
            if !cardinal_axis(axis) {
                return plan_error(socket_path + ": articulated socket requires X, Y, or Z axis");
            }
            if joint == "revolute" {
                #{ Revolute: #{ axis: axis } }
            } else {
                #{ Prismatic: #{ axis: axis } }
            }
        } else {
            return plan_error(socket_path + ": unsupported authored mount joint kind");
        };
        candidates.push(#{ path: socket_path, joint: joint_value });
    }

    if candidates.len() == 0 {
        return plan_error(host_path + ": no compatible authored mount socket");
    }
    if candidates.len() != 1 {
        return plan_error(host_path + ": compatible mount socket is ambiguous");
    }
    #{
        ok: true,
        socket_path: candidates[0].path,
        joint: candidates[0].joint,
    }
}

/// Build a dry component-attachment plan from explicit authored socket facts.
/// The returned `spec` is consumed by `assembly_edit::attach_component` only
/// after review; this function never creates a prim, reference, joint, or
/// occupancy relationship.
fn mount_component_plan(doc, edit_target, host_path, socket_kind, joint_kind,
    asset, name, joint_name) {
    if doc == () || edit_target == () || name == () || joint_name == () {
        return plan_error("mount_component_plan requires document, edit target, component name, and joint name");
    }
    let selected = find_compatible_socket(doc, host_path, socket_kind,
        joint_kind, asset, true);
    if !selected.ok { return selected; }

    let spec = #{
        edit_target: edit_target,
        socket_path: selected.socket_path,
        host_path: host_path,
        name: name,
        joint_name: joint_name,
        asset: asset,
        placement: [0.0, 0.0, 0.0],
        rotate_deg: [0.0, 0.0, 0.0],
        joint: selected.joint,
    };
    #{
        ok: true,
        kind: "component_attachment_plan",
        mode: "attach_component",
        host_path: host_path,
        socket_path: selected.socket_path,
        asset: asset,
        moved: [if host_path == "/" { "/" + name } else { host_path + "/" + name }],
        fixed: [host_path, selected.socket_path],
        mutation: "assembly_edit::attach_component",
        spec: spec,
        ops: [],
    }
}

/// Attach a reusable component after its explicit dry plan has been reviewed.
/// All lowering, frame resolution, validation, occupancy, and journalling
/// remain in the existing generic AttachComponent owner.
fn mount_component(doc, edit_target, host_path, socket_kind, joint_kind,
    asset, name, joint_name) {
    let plan = mount_component_plan(doc, edit_target, host_path, socket_kind,
        joint_kind, asset, name, joint_name);
    if !plan.ok { return plan; }

    let result = assembly_edit::attach_component(doc, plan.spec);
    if result.ok {
        result.kind = "socket_mount";
        result.socket_path = plan.socket_path;
    }
    result
}

// ── Existing-mount frame realignment ───────────────────────────────────────

fn finite_vector3(value, label) {
    if value == () { return plan_error(label + " must have three components"); }
    let value = if type_of(value) == "Vec3" { vec3_array(value) } else { value };
    if type_of(value) != "array" || value.len() != 3 {
        return plan_error(label + " must have three components");
    }
    for component in value {
        if !component.is_finite() {
            return plan_error(label + " must contain finite components");
        }
    }
    #{ ok: true, value: value }
}

// USD rotateXYZ is the fixed-axis/extrinsic sequence used by the existing
// typed SetRotate contract. The shared Rust conversion owns the exact GLAM
// Euler convention and its gimbal-lock handling.
fn mount_quat_from_xyz_deg(rotation) {
    quat_array(quat_from_euler_xyz_deg(vec3_from(rotation)))
}

// Return the canonical XYZ degrees accepted by SetRotate. This is the same
// decomposition as the shared Rust Euler converter. The native implementation
// owns the gimbal-lock branch so this policy file does not carry a second
// trigonometric implementation.
fn mount_xyz_deg_from_quat(q) {
    vec3_array(quat_to_euler_xyz_deg(quat_from(q)))
}

fn mount_transform_identity() {
    #{ translation: [0.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] }
}

// Compose a * b in the canonical stage frame. Scale is deliberately absent:
// mount frames are rigid contracts, so a non-unit scale is rejected before a
// proposal rather than silently baking scale into a rigid part placement.
fn mount_transform_compose(a, b) {
    let a_rotation = quat_from(a.rotation);
    let b_rotation = quat_from(b.rotation);
    let a_translation = vec3_from(a.translation);
    let b_translation = vec3_from(b.translation);
    #{
        translation: vec3_array(vadd(a_translation, qrot(a_rotation, b_translation))),
        rotation: quat_array(a_rotation * b_rotation),
    }
}

fn mount_transform_inverse(value) {
    let inverse_rotation = quat_inverse(quat_from(value.rotation));
    let translation = vec3_from(value.translation);
    #{
        translation: vec3_array(vscale(qrot(inverse_rotation, translation), -1.0)),
        rotation: quat_array(inverse_rotation),
    }
}

fn mount_local_transform(doc, path) {
    let record = composed_query(doc, #{
        path: path,
        attrs: ["xformOp:translate", "xformOp:rotateXYZ", "xformOp:scale", "xformOpOrder"],
    });
    if !query_ok(record) {
        return plan_error(path + ": composed frame prim is unavailable");
    }

    let translate = record.attrs["xformOp:translate"];
    let rotate = record.attrs["xformOp:rotateXYZ"];
    let scale = record.attrs["xformOp:scale"];
    let order = record.attrs["xformOpOrder"];
    if order == () {
        if translate != () || rotate != () || scale != () {
            return plan_error(path + ": frame transform data requires an explicit xformOpOrder");
        }
        return #{ ok: true, value: mount_transform_identity() };
    }

    let result = mount_transform_identity();
    let seen = [];
    for op in order {
        if op == "!resetXformStack!" || op.starts_with("!invert!") {
            return plan_error(path + ": frame transforms cannot use reset or inverse xform ops");
        }
        if seen.contains(op) {
            return plan_error(path + ": frame xformOpOrder repeats " + op);
        }
        seen.push(op);
        let operation = mount_transform_identity();
        if op == "xformOp:translate" {
            let valid = finite_vector3(translate, path + " translation");
            if !valid.ok { return valid; }
            operation.translation = valid.value;
        } else if op == "xformOp:rotateXYZ" {
            let valid = finite_vector3(rotate, path + " rotateXYZ");
            if !valid.ok { return valid; }
            operation.rotation = mount_quat_from_xyz_deg(valid.value);
        } else if op == "xformOp:scale" {
            let valid = finite_vector3(scale, path + " scale");
            if !valid.ok { return valid; }
            for component in valid.value {
                if (component - 1.0).abs() > 1.0e-9 {
                    return plan_error(path + ": mount frames require unit scale");
                }
            }
        } else {
            return plan_error(path + ": unsupported rigid frame operation " + op);
        }
        // USD's ordered stack is multiplied left-to-right. Thus the first
        // listed operation is the left matrix factor, as in the typed reader.
        result = mount_transform_compose(result, operation);
    }
    #{ ok: true, value: result }
}

// Compose a frame below a body root while intentionally excluding the body
// root's own placement. This mirrors the existing mount reader, but remains a
// dynamically replaceable authoring policy: only the resulting generic typed
// ops cross into Rust.
fn mount_frame_in_body(doc, body_root, frame_path) {
    if frame_path != body_root && !frame_path.starts_with(body_root + "/") {
        return plan_error(frame_path + ": frame is outside body root " + body_root);
    }
    if frame_path == body_root {
        return #{ ok: true, value: mount_transform_identity() };
    }

    let current = frame_path;
    let accumulated = mount_local_transform(doc, current);
    if !accumulated.ok { return accumulated; }
    let value = accumulated.value;
    while parent_path(current) != body_root {
        current = parent_path(current);
        let local = mount_local_transform(doc, current);
        if !local.ok { return local; }
        value = mount_transform_compose(local.value, value);
    }
    #{ ok: true, value: value }
}

fn mount_relationship_targets(record, name) {
    if !query_ok(record) || record.relationships == () || record.relationships[name] == () {
        return [];
    }
    record.relationships[name]
}

/// Discover the standard mount frame explicitly advertised by one component or
/// assembly root. The relationship is the source of truth; the helper never
/// scans child names or treats geometry as a frame by convention. Generic
/// datum/actuator frames are returned by the component plan to its caller and
/// are later consumed by an explicit standard joint or Modelica port contract.
fn functional_frame_catalog(doc, edit_target, root_path) {
    if doc == () || edit_target == () || root_path == () {
        return plan_error("functional_frame_catalog requires document, edit target, and root path");
    }
    if !root_path.starts_with("/") || root_path.ends_with("/") && root_path != "/" {
        return plan_error("functional_frame_catalog root path must be an absolute USD path");
    }
    let document = assembly_edit::describe(doc);
    if !query_ok(document) || document.generation == () {
        return plan_error("functional_frame_catalog could not read the document generation");
    }
    let target = assembly_edit::resolve_target(doc, root_path, edit_target);
    if !query_ok(target) {
        return plan_error(root_path + ": authored root target is unavailable");
    }
    let root = query("QueryUsdPrim", #{
        doc_id: doc,
        path: root_path,
        attrs: ["lunco:mount:plug"],
        rels: [
            "lunco:mount:frame",
            "lunco:mount:sockets",
        ],
        children: false,
    });
    if !query_ok(root) {
        return plan_error(root_path + ": composed root is unavailable");
    }

    let frame_paths = mount_relationship_targets(root, "lunco:mount:frame");

    let frames = [];
    for frame_path in frame_paths {
        let frame = query("QueryUsdPrim", #{
            doc_id: doc,
            path: frame_path,
            attrs: [
                "xformOp:translate",
                "xformOp:rotateXYZ",
                "xformOp:scale",
                "xformOpOrder",
                "lunco:mount:socket",
                "lunco:mount:joint",
                "lunco:mount:axis",
            ],
            rels: ["lunco:mount:part"],
            children: false,
        });
        if !query_ok(frame) {
            return plan_error(frame_path + ": advertised functional frame is unavailable");
        }
        let local = mount_local_transform(doc, frame_path);
        if !local.ok { return local; }
        let relative = mount_frame_in_body(doc, root_path, frame_path);
        if !relative.ok { return relative; }
        frames.push(#{
            path: frame_path,
            leaf_name: frame_path.split("/")[frame_path.split("/").len() - 1],
            role: "attachment",
            is_mount_frame: true,
            is_actuator_frame: false,
            local_transform: local.value,
            relative_transform: relative.value,
            mount: #{
                socket_kind: if frame.attrs == () { () } else { frame.attrs["lunco:mount:socket"] },
                joint_kind: if frame.attrs == () { () } else { frame.attrs["lunco:mount:joint"] },
                axis: if frame.attrs == () { () } else { frame.attrs["lunco:mount:axis"] },
                occupied_by: mount_relationship_targets(frame, "lunco:mount:part"),
            },
            actuator: #{ name: (), direction: (), unit: (), limits: (), ports: [] },
        });
    }
    #{
        ok: true,
        kind: "functional_frame_catalog",
        doc_id: doc,
        edit_target: edit_target,
        root_path: root_path,
        generation: document.generation,
        root: root,
        socket_paths: mount_relationship_targets(root, "lunco:mount:sockets"),
        frame_paths: frame_paths,
        frames: frames,
    }
}

/// Compute a dry rigid placement that makes one exact source frame coincide
/// with one exact target frame. The moving and target roots must be siblings;
/// this keeps the returned SetTranslate/SetRotate local to one authored parent
/// and avoids pretending to solve arbitrary USD hierarchy or scale.
fn align_frames_plan(doc, edit_target, moving_path, moving_frame_path,
    target_path, target_frame_path) {
    if doc == () || edit_target == () || moving_path == ()
        || moving_frame_path == () || target_path == () || target_frame_path == () {
        return plan_error("align_frames_plan requires document, edit target, moving root/frame, and target root/frame paths");
    }
    for path in [moving_path, moving_frame_path, target_path, target_frame_path] {
        if !path.starts_with("/") || path.ends_with("/") {
            return plan_error("align_frames_plan paths must be absolute USD paths");
        }
    }
    if moving_path == target_path {
        return plan_error("align_frames_plan requires distinct moving and target roots");
    }
    if parent_path(moving_path) != parent_path(target_path) {
        return plan_error("align_frames_plan requires moving and target roots to share the same authored parent");
    }
    let document = assembly_edit::describe(doc);
    if !query_ok(document) || document.generation == () {
        return plan_error("align_frames_plan could not read the document generation");
    }

    let moving_root = mount_local_transform(doc, moving_path);
    if !moving_root.ok { return moving_root; }
    let target_root = mount_local_transform(doc, target_path);
    if !target_root.ok { return target_root; }
    let source_frame = mount_frame_in_body(doc, moving_path, moving_frame_path);
    if !source_frame.ok { return source_frame; }
    let target_frame = mount_frame_in_body(doc, target_path, target_frame_path);
    if !target_frame.ok { return target_frame; }

    let target_in_parent = mount_transform_compose(target_root.value, target_frame.value);
    let placement = mount_transform_compose(
        target_in_parent, mount_transform_inverse(source_frame.value),
    );
    let translation = finite_vector3(placement.translation,
        "resolved frame alignment translation");
    if !translation.ok { return translation; }
    let rotation = mount_xyz_deg_from_quat(placement.rotation);
    let valid_rotation = finite_vector3(rotation, "resolved frame alignment rotation");
    if !valid_rotation.ok { return valid_rotation; }
    #{
        ok: true,
        kind: "frame_alignment_plan",
        mode: "placement",
        moving_path: moving_path,
        moving_frame_path: moving_frame_path,
        target_path: target_path,
        target_frame_path: target_frame_path,
        moved: [moving_path],
        fixed: [target_path, target_frame_path],
        generation: document.generation,
        placement: placement.translation,
        rotation: rotation,
        mutation: "assembly_edit::propose",
        ops: [
            #{ SetTranslate: #{
                edit_target: edit_target,
                path: moving_path,
                value: placement.translation,
            }},
            #{ SetRotate: #{
                edit_target: edit_target,
                path: moving_path,
                value: rotation,
            }},
        ],
    }
}

fn mount_count_target(targets, expected) {
    let count = 0;
    for target in targets {
        if target == expected { count += 1; }
    }
    count
}

/// Build one atomic plan to realign an already attached part to its explicit
/// socket and plug frames. This is the dynamic counterpart of the Editor's
/// mount snap: moving either authored frame is enough to recalculate the part
/// and the exact recorded joint anchor. It never creates or removes topology.
///
/// The reader deliberately supports only canonical, rigid `translate` and
/// `rotateXYZ` stacks with unit scale. Unsupported matrices, inverse stacks,
/// non-unit scales, malformed values, missing relationships, and mismatched
/// body identities fail before proposal/commit. That narrow contract keeps the
/// tool safe to hot-reload while the generic USD owner remains authoritative
/// for target validation, journalling, and projection.
fn mount_frame_realignment_plan(doc, edit_target, host_path, socket_path,
    part_path, joint_path) {
    if doc == () || edit_target == () || host_path == () || socket_path == ()
        || part_path == () || joint_path == () {
        return plan_error("mount_frame_realignment_plan requires document, edit target, host, socket, part, and joint paths");
    }
    for path in [host_path, socket_path, part_path, joint_path] {
        if !path.starts_with("/") || path.ends_with("/") {
            return plan_error("mount_frame_realignment_plan paths must be absolute USD paths");
        }
    }
    if part_path == host_path || !part_path.starts_with(host_path + "/") {
        return plan_error("mounted part must be a strict descendant of the host body");
    }
    if socket_path == host_path || !socket_path.starts_with(host_path + "/") {
        return plan_error("socket must be a strict descendant of the host body");
    }

    let host = query("QueryUsdPrim", #{
        doc_id: doc,
        path: host_path,
        rels: ["lunco:mount:sockets"],
    });
    if !query_ok(host) {
        return plan_error(host_path + ": mount host is unavailable");
    }
    let advertised = mount_relationship_targets(host, "lunco:mount:sockets");
    if mount_count_target(advertised, socket_path) != 1 {
        return plan_error(socket_path + ": socket must be advertised exactly once by its host");
    }

    let socket = query("QueryUsdPrim", #{
        doc_id: doc,
        path: socket_path,
        attrs: ["lunco:mount:socket", "lunco:mount:joint", "lunco:mount:axis"],
        rels: ["lunco:mount:part"],
    });
    if !query_ok(socket) {
        return plan_error(socket_path + ": authored socket is unavailable");
    }
    let socket_kind = socket.attrs["lunco:mount:socket"];
    let joint_kind = socket.attrs["lunco:mount:joint"];
    if socket_kind == () || socket_kind == "" || joint_kind == () || joint_kind == "" {
        return plan_error(socket_path + ": socket requires explicit mount kind and joint kind");
    }
    if joint_kind != "fixed" && joint_kind != "revolute" && joint_kind != "prismatic" {
        return plan_error(socket_path + ": unsupported authored mount joint kind");
    }
    if (joint_kind == "revolute" || joint_kind == "prismatic")
        && !cardinal_axis(socket.attrs["lunco:mount:axis"]) {
        return plan_error(socket_path + ": articulated socket requires X, Y, or Z axis");
    }
    let occupied = mount_relationship_targets(socket, "lunco:mount:part");
    if occupied.len() != 1 || occupied[0] != part_path {
        return plan_error(socket_path + ": socket occupancy must name the exact mounted part");
    }

    let part = query("QueryUsdPrim", #{
        doc_id: doc,
        path: part_path,
        attrs: ["lunco:mount:plug"],
        rels: ["lunco:mount:frame", "lunco:mount:attachmentJoint"],
    });
    if !query_ok(part) {
        return plan_error(part_path + ": mounted part is unavailable");
    }
    if part.attrs["lunco:mount:plug"] != socket_kind {
        return plan_error(part_path + ": plug kind does not match the authored socket kind");
    }
    let plug_frames = mount_relationship_targets(part, "lunco:mount:frame");
    if plug_frames.len() != 1 {
        return plan_error(part_path + ": mount frame relationship must have exactly one target");
    }
    let plug_path = plug_frames[0];
    if plug_path == part_path || !plug_path.starts_with(part_path + "/") {
        return plan_error(plug_path + ": plug frame must be a descendant of its part");
    }
    let attachment_joints = mount_relationship_targets(part, "lunco:mount:attachmentJoint");
    if attachment_joints.len() != 1 || attachment_joints[0] != joint_path {
        return plan_error(part_path + ": attachment joint relationship must name the exact supplied joint");
    }

    let joint = query("QueryUsdPrim", #{
        doc_id: doc,
        path: joint_path,
        rels: ["physics:body0", "physics:body1"],
    });
    if !query_ok(joint) {
        return plan_error(joint_path + ": attachment joint is unavailable");
    }
    let body0 = mount_relationship_targets(joint, "physics:body0");
    let body1 = mount_relationship_targets(joint, "physics:body1");
    if body0.len() != 1 || body0[0] != host_path
        || body1.len() != 1 || body1[0] != part_path {
        return plan_error(joint_path + ": joint body relationships do not match host and part");
    }

    let socket_frame = mount_frame_in_body(doc, host_path, socket_path);
    if !socket_frame.ok { return socket_frame; }
    let plug_frame = mount_frame_in_body(doc, part_path, plug_path);
    if !plug_frame.ok { return plug_frame; }
    let placement = mount_transform_compose(
        socket_frame.value, mount_transform_inverse(plug_frame.value),
    );
    let placement_rotation = mount_xyz_deg_from_quat(placement.rotation);
    let translation = finite_vector3(placement.translation, "resolved mount translation");
    if !translation.ok { return translation; }
    let rotation = finite_vector3(placement_rotation, "resolved mount rotation");
    if !rotation.ok { return rotation; }
    let local_pos0 = assembly_edit::tuple3_literal(placement.translation);
    let local_pos1 = assembly_edit::tuple3_literal([0.0, 0.0, 0.0]);
    if local_pos0 == () || local_pos1 == () {
        return plan_error("resolved mount placement could not be serialized");
    }

    #{
        ok: true,
        kind: "mount_frame_realignment",
        host_path: host_path,
        socket_path: socket_path,
        part_path: part_path,
        plug_path: plug_path,
        joint_path: joint_path,
        placement: placement.translation,
        rotation: placement_rotation,
        ops: [
            #{ SetTranslate: #{
                edit_target: edit_target,
                path: part_path,
                value: placement.translation,
            }},
            #{ SetRotate: #{
                edit_target: edit_target,
                path: part_path,
                value: placement_rotation,
            }},
            #{ SetAttribute: #{
                edit_target: edit_target,
                path: joint_path,
                name: "physics:localPos0",
                type_name: "point3f",
                value: local_pos0,
            }},
            #{ SetAttribute: #{
                edit_target: edit_target,
                path: joint_path,
                name: "physics:localPos1",
                type_name: "point3f",
                value: local_pos1,
            }},
        ],
    }
}

/// Plan either side of the generic placement/attachment workflow.
///
/// `request.mode == "attach_component"` returns an explicit AttachSpec for a
/// new referenced component. `request.mode == "realign_existing_mount"`
/// returns the reviewed USD operations for an already attached part. The
/// request must carry exact paths and authored identities in both cases; this
/// dispatcher only makes the two safe, dry planning surfaces discoverable to
/// an AI or a small human-facing tool.
fn place_or_attach_plan(doc, edit_target, request) {
    if doc == () || edit_target == () || request == () || request.mode == () {
        return plan_error("place_or_attach_plan requires document, edit target, and explicit mode");
    }
    if request.mode == "attach_component" {
        if request.host_path == () || request.socket_kind == ()
            || request.joint_kind == () || request.asset == ()
            || request.name == () || request.joint_name == () {
            return plan_error("attach_component planning requires host, socket kind, joint kind, asset, name, and joint name");
        }
        return mount_component_plan(
            doc, edit_target, request.host_path, request.socket_kind,
            request.joint_kind, request.asset, request.name, request.joint_name,
        );
    }
    if request.mode == "realign_existing_mount" {
        if request.host_path == () || request.socket_path == ()
            || request.part_path == () || request.joint_path == () {
            return plan_error("existing-mount planning requires host, socket, part, and joint paths");
        }
        let plan = mount_frame_realignment_plan(
            doc, edit_target, request.host_path, request.socket_path,
            request.part_path, request.joint_path,
        );
        if !plan.ok { return plan; }
        plan.kind = "placement_attachment_plan";
        plan.mode = request.mode;
        plan.moved = [request.part_path];
        plan.fixed = [request.host_path, request.socket_path, request.joint_path];
        plan.mutation = "assembly_edit::propose";
        return plan;
    }
    plan_error("place_or_attach_plan mode must be attach_component or realign_existing_mount")
}

/// Read a local translation while rejecting transforms this simple alignment
/// policy cannot interpret. A missing translate opinion is USD identity.
fn local_translation(doc, path) {
    let record = query("QueryUsdPrim", #{
        doc_id: doc,
        path: path,
        attrs: ["xformOp:translate", "xformOpOrder"],
    });
    if !query_ok(record) {
        return plan_error(path + ": composed prim is unavailable for alignment");
    }
    let order = record.attrs["xformOpOrder"];
    if order != () {
        for op in order {
            if op != "xformOp:translate" {
                return plan_error(path + ": alignment requires translation-only local placement");
            }
        }
    }
    let value = record.attrs["xformOp:translate"];
    if value == () { value = [0.0, 0.0, 0.0]; }
    let valid = vector3(value, "local translation");
    if !valid.ok { return valid; }
    #{ ok: true, value: value }
}

/// Align one exact prim's local centre to another exact prim on one axis.
/// The same authored parent is required, so the calculation never mistakes a
/// local coordinate for a world coordinate. `offset` is measured in metres in
/// that shared parent frame.
fn align_centers_plan(doc, edit_target, moving_path, target_path, axis, offset) {
    if moving_path == () || target_path == () || moving_path == target_path {
        return plan_error("align_centers_plan requires two distinct prim paths");
    }
    if !cardinal_axis(axis) {
        return plan_error("align_centers_plan axis must be X, Y, or Z");
    }
    if offset == () {
        return plan_error("align_centers_plan requires an explicit offset");
    }
    if parent_path(moving_path) != parent_path(target_path) {
        return plan_error("align_centers_plan requires prims with the same authored parent");
    }
    let moving = local_translation(doc, moving_path);
    let target = local_translation(doc, target_path);
    if !moving.ok { return moving; }
    if !target.ok { return target; }
    let value = moving.value;
    let index = axis_index(axis);
    value[index] = target.value[index] + offset;
    let placement = place_plan(edit_target, moving_path, value, (), ());
    placement.kind = "center_alignment";
    placement.reference = target_path;
    placement.axis = axis;
    placement.offset = offset;
    placement
}

/// Align explicit axis-aligned Cube edges in a shared parent frame. Edge
/// signs are -1 or +1 relative to each cube centre. Rotated parent parts are
/// rejected instead of producing a plausible but wrong placement.
fn align_cube_edges_plan(doc, edit_target, moving_path, moving_shape,
    target_path, target_shape, axis, moving_edge, target_edge, gap) {
    if moving_path == () || target_path == () || moving_shape == () || target_shape == () {
        return plan_error("align_cube_edges_plan requires exact prim and shape paths");
    }
    if moving_path == target_path || !cardinal_axis(axis) {
        return plan_error("align_cube_edges_plan requires distinct paths and a cardinal axis");
    }
    if moving_edge != -1 && moving_edge != 1 {
        return plan_error("moving_edge must be -1 or +1");
    }
    if target_edge != -1 && target_edge != 1 {
        return plan_error("target_edge must be -1 or +1");
    }
    if gap == () || gap < 0.0 {
        return plan_error("align_cube_edges_plan requires a non-negative gap");
    }
    if parent_path(moving_path) != parent_path(target_path) {
        return plan_error("align_cube_edges_plan requires prims with the same authored parent");
    }
    let moving = local_translation(doc, moving_path);
    let target = local_translation(doc, target_path);
    if !moving.ok { return moving; }
    if !target.ok { return target; }
    let moving_extents = assembly_audit::axis_aligned_cube_half_extents(doc, moving_shape);
    let target_extents = assembly_audit::axis_aligned_cube_half_extents(doc, target_shape);
    if moving_extents == () || target_extents == () {
        return plan_error("align_cube_edges_plan requires axis-aligned Cube shape extents");
    }

    let index = axis_index(axis);
    let value = moving.value;
    value[index] = target.value[index]
        + target_edge * target_extents[index]
        - moving_edge * moving_extents[index]
        + target_edge * gap;
    let placement = place_plan(edit_target, moving_path, value, (), ());
    placement.kind = "cube_edge_alignment";
    placement.reference = target_path;
    placement.axis = axis;
    placement.moving_edge = moving_edge;
    placement.target_edge = target_edge;
    placement.gap = gap;
    placement
}

/// Place one translation-only Cube frame while enforcing an explicit minimum
/// AABB clearance from every listed blocker. All frames and shapes are exact
/// composed paths. The common parent requirement makes the candidate and the
/// queried blocker positions comparable without inventing world-transform or
/// shape semantics; callers with rotated geometry must supply a different
/// authored contract rather than receiving a plausible placement.
fn place_with_clearance_plan(doc, edit_target, moving_path, moving_shape,
    translation, blockers, minimum_gap) {
    if doc == () || edit_target == () || moving_path == () || moving_shape == ()
        || blockers == () || blockers.len() == 0 {
        return plan_error("place_with_clearance_plan requires a document, moving Cube, and explicit blockers");
    }
    if minimum_gap == () || !minimum_gap.is_finite() || minimum_gap < 0.0 {
        return plan_error("place_with_clearance_plan requires a finite non-negative minimum gap");
    }
    let valid_translation = vector3(translation, "candidate translation");
    if !valid_translation.ok { return valid_translation; }
    if !moving_shape.starts_with(moving_path + "/") {
        return plan_error("moving shape must be an exact descendant of the moving prim");
    }

    let parent = parent_path(moving_path);
    if parent != "/" {
        let parent_frame = local_translation(doc, parent);
        if !parent_frame.ok {
            return plan_error(parent + ": clearance requires a translation-only authored parent frame");
        }
    }
    let moving = local_translation(doc, moving_path);
    if !moving.ok { return moving; }
    let moving_extents = assembly_audit::axis_aligned_cube_half_extents(doc, moving_shape);
    if moving_extents == () {
        return plan_error(moving_shape + ": moving shape must be a composed axis-aligned Cube");
    }

    let seen_paths = [];
    let seen_shapes = [];
    for blocker in blockers {
        if blocker == () || blocker.path == () || blocker.shape == () {
            return plan_error("each clearance blocker requires exact path and shape fields");
        }
        if blocker.path == moving_path || seen_paths.contains(blocker.path)
            || seen_shapes.contains(blocker.shape) {
            return plan_error("clearance blockers must be unique and distinct from the moving prim");
        }
        if parent_path(blocker.path) != parent {
            return plan_error("clearance blockers must share the moving prim's authored parent");
        }
        if !blocker.shape.starts_with(blocker.path + "/") {
            return plan_error(blocker.shape + ": blocker shape must be an exact descendant of its prim");
        }
        let blocker_position = local_translation(doc, blocker.path);
        if !blocker_position.ok { return blocker_position; }
        let blocker_extents = assembly_audit::axis_aligned_cube_half_extents(doc, blocker.shape);
        if blocker_extents == () {
            return plan_error(blocker.shape + ": blocker shape must be a composed axis-aligned Cube");
        }
        let clearance = assembly_audit::aabb_clearance(
            translation, moving_extents, blocker_position.value, blocker_extents,
        );
        if clearance == () || clearance.margin < minimum_gap {
            return plan_error(moving_path + ": candidate overlaps or violates the "
                + minimum_gap.to_string() + " m clearance from " + blocker.path);
        }
        seen_paths.push(blocker.path);
        seen_shapes.push(blocker.shape);
    }

    let placement = place_plan(edit_target, moving_path, translation, (), ());
    placement.kind = "clearance_placement";
    placement.blockers = seen_paths;
    placement.minimum_gap = minimum_gap;
    placement
}

/// Verify every ancestor frame that affects a shared-parent placement is
/// translation-only. Collision bounds are reported in canonical stage axes;
/// comparing them after a candidate translation is valid only when the common
/// parent chain does not rotate or scale those axes.
fn translation_only_frame_chain(doc, path, owner) {
    let frame = path;
    while frame != "/" {
        let inspected = local_translation(doc, frame);
        if !inspected.ok {
            return plan_error(owner + ": " + inspected.error);
        }
        frame = parent_path(frame);
    }
    #{ ok: true }
}

/// Read a body-owned composed collision envelope through the shared query
/// surface. Primitive dimensions, compound ownership, purpose filtering, and
/// malformed-data errors remain in the existing collision_aabb owner.
fn composed_collision_bounds(doc, path, role) {
    let record = assembly_audit::collision_bounds_record(doc, path);
    if !query_ok(record) {
        let detail = "composed collision query failed";
        if record.error != () { detail = record.error; }
        return plan_error(role + " " + path + ": " + detail);
    }
    let bounds = record.collision_bounds;
    if bounds == () {
        return plan_error(role + " " + path + ": no composed collision geometry");
    }
    if bounds.frame != "canonical_stage" {
        return plan_error(role + " " + path + ": collision bounds have an unsupported frame");
    }
    let center = vector3(bounds.center, role + " collision center");
    let half_extents = vector3(bounds.half_extents, role + " collision half extents");
    if !center.ok { return center; }
    if !half_extents.ok { return half_extents; }
    for i in 0..3 {
        if !half_extents.value[i].is_finite() || half_extents.value[i] < 0.0 {
            return plan_error(role + " " + path + ": collision half extents are invalid");
        }
    }
    #{ ok: true, center: center.value, half_extents: half_extents.value }
}

/// Collect the shared frame and aggregate-bound inputs used by collision-aware
/// alignment. Both bodies must be siblings under one translation-only ancestor
/// chain so canonical-stage bounds can be converted back to one local
/// SetTranslate operation without guessing a rotation or scale.
fn collision_alignment_context(doc, moving_path, target_path, operation) {
    if doc == () || moving_path == () || target_path == () || moving_path == target_path {
        return plan_error(operation + " requires an explicit document and two distinct body paths");
    }
    let parent = parent_path(moving_path);
    if parent_path(target_path) != parent {
        return plan_error(operation + " requires bodies with the same authored parent");
    }
    let frame_chain = translation_only_frame_chain(doc, parent, operation);
    if !frame_chain.ok { return frame_chain; }
    let moving = local_translation(doc, moving_path);
    let target = local_translation(doc, target_path);
    if !moving.ok { return moving; }
    if !target.ok { return target; }
    let moving_bounds = composed_collision_bounds(doc, moving_path, "moving body");
    let target_bounds = composed_collision_bounds(doc, target_path, "target body");
    if !moving_bounds.ok { return moving_bounds; }
    if !target_bounds.ok { return target_bounds; }
    #{
        ok: true,
        parent: parent,
        moving: moving,
        target: target,
        moving_bounds: moving_bounds,
        target_bounds: target_bounds,
    }
}

/// Align the aggregate collision-envelope centres of two sibling bodies on one
/// axis. The offset is measured from the target centre in the shared authored
/// parent frame; all other authored translation components are preserved.
fn align_collision_centers_plan(doc, edit_target, moving_path, target_path,
    axis, offset) {
    if edit_target == () {
        return plan_error("align_collision_centers_plan requires an explicit edit target");
    }
    if !cardinal_axis(axis) {
        return plan_error("align_collision_centers_plan axis must be X, Y, or Z");
    }
    if offset == () || !offset.is_finite() {
        return plan_error("align_collision_centers_plan requires a finite offset");
    }
    let context = collision_alignment_context(
        doc, moving_path, target_path, "align_collision_centers_plan",
    );
    if !context.ok { return context; }
    let index = axis_index(axis);
    let value = context.moving.value;
    value[index] += context.target_bounds.center[index] + offset
        - context.moving_bounds.center[index];
    let placement = place_plan(edit_target, moving_path, value, (), ());
    placement.kind = "collision_center_alignment";
    placement.reference = target_path;
    placement.axis = axis;
    placement.offset = offset;
    placement.collision_frame = "canonical_stage";
    placement
}

/// Align one aggregate collision-envelope edge to another sibling body on one
/// axis. Edge signs are -1 or +1 relative to each envelope centre and `gap`
/// is placed outward from the target edge. This uses the composed AABB only;
/// it does not invent a primitive-specific dimension or rotate a body.
fn align_collision_edges_plan(doc, edit_target, moving_path, target_path,
    axis, moving_edge, target_edge, gap) {
    if edit_target == () {
        return plan_error("align_collision_edges_plan requires an explicit edit target");
    }
    if !cardinal_axis(axis) {
        return plan_error("align_collision_edges_plan axis must be X, Y, or Z");
    }
    if moving_edge != -1 && moving_edge != 1 {
        return plan_error("align_collision_edges_plan moving_edge must be -1 or +1");
    }
    if target_edge != -1 && target_edge != 1 {
        return plan_error("align_collision_edges_plan target_edge must be -1 or +1");
    }
    if gap == () || !gap.is_finite() || gap < 0.0 {
        return plan_error("align_collision_edges_plan requires a finite non-negative gap");
    }
    let context = collision_alignment_context(
        doc, moving_path, target_path, "align_collision_edges_plan",
    );
    if !context.ok { return context; }
    let index = axis_index(axis);
    let target_edge_center = context.target_bounds.center[index]
        + target_edge * context.target_bounds.half_extents[index]
        + target_edge * gap;
    let candidate_center = target_edge_center
        - moving_edge * context.moving_bounds.half_extents[index];
    let value = context.moving.value;
    value[index] += candidate_center - context.moving_bounds.center[index];
    let placement = place_plan(edit_target, moving_path, value, (), ());
    placement.kind = "collision_edge_alignment";
    placement.reference = target_path;
    placement.axis = axis;
    placement.moving_edge = moving_edge;
    placement.target_edge = target_edge;
    placement.gap = gap;
    placement.collision_frame = "canonical_stage";
    placement
}

/// Place a translation-only body using its aggregate composed collision bounds
/// and the same bounds reader for every blocker. The caller supplies exact body
/// paths; each blocker is { path: "/Assembly/Obstacle" }. All bodies share one
/// authored parent and every ancestor frame is translation-only, so the
/// candidate shift can be applied to the canonical-stage moving AABB without
/// inventing a second transform or primitive-geometry implementation.
fn place_with_collision_clearance_plan(doc, edit_target, moving_path,
    translation, blockers, minimum_gap) {
    if doc == () || edit_target == () || moving_path == ()
        || blockers == () || blockers.len() == 0 {
        return plan_error("place_with_collision_clearance_plan requires a document, moving body, and explicit blockers");
    }
    if minimum_gap == () || !minimum_gap.is_finite() || minimum_gap < 0.0 {
        return plan_error("place_with_collision_clearance_plan requires a finite non-negative minimum gap");
    }
    let valid_translation = vector3(translation, "candidate translation");
    if !valid_translation.ok { return valid_translation; }
    for value in translation {
        if !value.is_finite() {
            return plan_error("candidate translation must contain finite components");
        }
    }

    let parent = parent_path(moving_path);
    let frame_chain = translation_only_frame_chain(doc, parent, moving_path);
    if !frame_chain.ok { return frame_chain; }
    let moving = local_translation(doc, moving_path);
    if !moving.ok { return moving; }
    let moving_bounds = composed_collision_bounds(doc, moving_path, "moving body");
    if !moving_bounds.ok { return moving_bounds; }

    let candidate_center = [
        moving_bounds.center[0] + translation[0] - moving.value[0],
        moving_bounds.center[1] + translation[1] - moving.value[1],
        moving_bounds.center[2] + translation[2] - moving.value[2],
    ];
    let seen_paths = [];
    for blocker in blockers {
        if blocker == () || blocker.path == () {
            return plan_error("each collision-clearance blocker requires an exact body path");
        }
        if blocker.path == moving_path || seen_paths.contains(blocker.path) {
            return plan_error("collision-clearance blockers must be unique and distinct from the moving body");
        }
        if parent_path(blocker.path) != parent {
            return plan_error("collision-clearance blockers must share the moving body's authored parent");
        }
        let blocker_position = local_translation(doc, blocker.path);
        if !blocker_position.ok { return blocker_position; }
        let blocker_bounds = composed_collision_bounds(doc, blocker.path, "blocker body");
        if !blocker_bounds.ok { return blocker_bounds; }
        let clearance = assembly_audit::aabb_clearance(
            candidate_center, moving_bounds.half_extents,
            blocker_bounds.center, blocker_bounds.half_extents,
        );
        if clearance == () || clearance.margin < minimum_gap {
            return plan_error(moving_path + ": candidate overlaps or violates the "
                + minimum_gap.to_string() + " m collision clearance from " + blocker.path);
        }
        seen_paths.push(blocker.path);
    }

    let placement = place_plan(edit_target, moving_path, translation, (), ());
    placement.kind = "collision_clearance_placement";
    placement.blockers = seen_paths;
    placement.minimum_gap = minimum_gap;
    placement.collision_frame = "canonical_stage";
    placement.candidate_center = candidate_center;
    placement
}
