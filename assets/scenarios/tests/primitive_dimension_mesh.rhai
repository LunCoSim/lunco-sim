// Attach through RunScenarioAsset to the settled replacement fixture in a
// windowed or --offscreen session: render geometry exists only where
// UsdVisualPlugin is installed.
// A live primitive dimension edit replaces only the edited prim's mesh, keeps
// its entity, and leaves an equal neighbour on its shared mesh. A nonpositive
// size is reported by the projector and leaves that prim with no fallback
// geometry; nothing else changes.
const ROOT = "/World/PrimitiveDimensionMesh";
const EDITED = "/World/PrimitiveDimensionMesh/Edited";
const NEIGHBOUR = "/World/PrimitiveDimensionMesh/Neighbour";
const SETTLE_TICKS = 30;
const TIMEOUT_TICKS = 600;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["ListOpenDocuments", "QueryUsdPrim"], required_inputs: []}
}
fn add_cube(name) {
    #{AddPrim: #{edit_target: "@root@", parent_path: ROOT, name: name,
        type_name: "Cube", reference: (), reference_prim_path: ()}}
}
fn set_size_at(path, value) {
    #{SetAttribute: #{edit_target: "@root@", path: path, name: "size",
        type_name: "double", value: value}}
}
fn set_size(value) { set_size_at(EDITED, value) }
fn mesh(path) {
    let id = find(path);
    if id < 0 { return (); }
    track_entity_read(id);
    get(id, "Mesh3d")
}
fn edit(me, label, ops) {
    let queued = cmd("ApplyUsdOps", #{doc_id: me.doc, parent_gen: (), label: label, ops: ops});
    if queued == () || queued.id == () { throw(label + " was not admitted"); }
    me.pending = queued.id;
}
fn on_start(me, ctx) {
    this.phase = 0; this.doc = (); this.pending = (); this.checks = [];
    this.started = sim_tick(); this.wait_until = 0;
}
fn on_tick(me, ctx) {
    if this.phase == 99 { return; }
    if sim_tick() - this.started > TIMEOUT_TICKS {
        this.checks.push(t_true(false, "primitive dimension mesh timed out at phase " + this.phase));
        report_verdict(this.checks, "PRIMITIVE DIMENSION MESH", "PRIMITIVE_DIMENSION_MESH");
        this.phase = 99; return;
    }
    if this.doc == () {
        for document in query("ListOpenDocuments", #{}).open_documents {
            if document.active && document.kind == "usd" { this.doc = document.doc_id; }
        }
        if this.doc == () { return; }
    }
    if this.pending != () {
        let result = command_result(this.pending);
        if result.status == "pending" { return; }
        if result.ok != true || result.status != "applied" { throw("edit failed: " + result.to_string()); }
        this.pending = ();
        this.wait_until = sim_tick() + SETTLE_TICKS;
    }
    if sim_tick() < this.wait_until { return; }
    if this.phase == 0 {
        edit(this, "Primitive dimension fixture", [
            #{AddPrim: #{edit_target: "@root@", parent_path: "/World", name: "PrimitiveDimensionMesh",
                type_name: "Xform", reference: (), reference_prim_path: ()}},
            add_cube("Edited"), add_cube("Neighbour"),
            // Explicit equal sizes keep the fixture valid when it is rerun on
            // a document that retains an earlier run's edits.
            set_size_at(EDITED, "1"), set_size_at(NEIGHBOUR, "1")
        ]);
        this.phase = 1;
    } else if this.phase == 1 {
        let edited = mesh(EDITED); let neighbour = mesh(NEIGHBOUR);
        if edited == () || neighbour == () { return; }
        this.edited_id = find(EDITED); this.neighbour_id = find(NEIGHBOUR);
        this.edited_mesh = edited.to_string(); this.neighbour_mesh = neighbour.to_string();
        this.checks.push(t_true(this.edited_mesh == this.neighbour_mesh,
            "equal cubes share one primitive mesh"));
        edit(this, "Primitive dimension edit", [set_size("0.8")]);
        this.phase = 2;
    } else if this.phase == 2 {
        let edited = mesh(EDITED);
        this.checks.push(t_true(find(EDITED) == this.edited_id && edited != ()
            && edited.to_string() != this.edited_mesh,
            "a live size edit replaces the edited prim's mesh on the same entity"));
        this.checks.push(t_true(find(NEIGHBOUR) == this.neighbour_id
            && mesh(NEIGHBOUR).to_string() == this.neighbour_mesh,
            "the equal neighbour keeps its shared mesh"));
        this.resized_mesh = edited.to_string();
        edit(this, "Invalid primitive dimension", [set_size("0")]);
        this.phase = 3;
    } else if this.phase == 3 {
        let id = find(EDITED);
        track_entity_read(id);
        this.checks.push(t_true(id == this.edited_id && get(id, "Mesh3d") == (),
            "a nonpositive size leaves the edited prim with no fallback geometry"));
        this.checks.push(t_true(mesh(NEIGHBOUR).to_string() == this.neighbour_mesh
            && get(this.neighbour_id, "UsdSceneProjectionFailed") == (),
            "an invalid size leaves the neighbour unchanged"));
        report_verdict(this.checks, "PRIMITIVE DIMENSION MESH", "PRIMITIVE_DIMENSION_MESH");
        this.phase = 99;
    }
}
