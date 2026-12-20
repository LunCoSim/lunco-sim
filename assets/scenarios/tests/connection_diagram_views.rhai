// Editor acceptance over `scenes/tests/editor/connection_diagram_views/connection_diagram_views.usda`:
// named views are presentation documents over the loaded USD. View files go to the
// ignored `.lunco/` runtime directory; damaged-file salvage is covered by the
// view-file reader's own unit test.
const TEST_KIND = "editor";
const VIEW = "Diagram contract";
const SAVED_VIEW = ".lunco/tests/connection_diagram_views.lunco-view.toml";
const MISSING_VIEW = ".lunco/tests/connection_diagram_views_absent.lunco-view.toml";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectConnectionDiagram"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false; this.elapsed = 0.0; this.checks = []; this.waiting_for = "the diagram";
    subscribe("TASK_FAILED");
    cmd("ActivatePerspective", #{ id: "editor" });
    cmd("FocusPanel", #{ id: "usd_connection_canvas" });
}

// The window owns the diagram, so a read answers on a later update. A method:
// `this.poll_diagram()` is true once it has stored a new answer in `this.d`.
fn poll_diagram() {
    let d = this.window_query("diagram", "InspectConnectionDiagram", #{});
    if d == () { return false; }
    if d.ok == false { throw "InspectConnectionDiagram failed: " + d; }
    this.d = d;
    true
}

fn diagram_node(d, key) {
    for node in d.nodes { if node.key == key { return node; } }
    ()
}

fn settled(me) { command_result(this.result.id).status != "pending" }

fn rejected(result) { result.status == "failed" || result.status == "rejected" }

fn failed_state(state, message) {
    state.checks.push(t_true(false, message + " while waiting for " + state.waiting_for));
    state.done = true; report_verdict(state.checks, "CONNECTION DIAGRAM VIEWS", "CONNECTION_DIAGRAM_VIEWS");
    state
}

fn on_event(me, evt, ctx) {
    if evt.name == "TASK_FAILED" && !this.done { this = failed_state(this, "diagram task failed"); }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed > 30.0 { this = failed_state(this, "timeout"); }
}

fn definition(d, name) {
    for view in d.definitions { if view.name == name { return view; } }
    ()
}

// The rover's runtime-provided ports resolve once the live scene publishes them.
fn scene_resolved(me) {
    if !this.poll_diagram() { return false; }
    let d = this.d;
    d.built == true && d.nodes != () && d.nodes.len() > 0 && d.unresolved_links.is_empty()
}

fn create_view(me) {
    let d = this.d;
    this.checks.push(t_true(d.unresolved_links.len() == 0, "referenced USD interfaces resolve through authored and runtime owners"));
    this.checks.push(t_true(d.active_scene && d.source != (), "default diagram belongs to loaded USD scene"));
    this.id = d.view_id; this.path = d.nodes[0].key; this.source = d.source;
    this.waiting_for = "the named view";
    cmd("CreateConnectionView", #{ view_id: this.id, name: VIEW, scope: d.scope });
}

fn view_selected(me) { this.poll_diagram() && this.d.view == VIEW }

fn move_node(me) {
    this.waiting_for = "the stored placement";
    cmd("MoveConnectionViewNode", #{ view_id: this.id, view: VIEW, path: this.path, x: 10.0, y: 20.0 });
}

fn placement_count(d) { definition(d, VIEW).positions.len() }
fn placed(me) { this.poll_diagram() && placement_count(this.d) > 0 }

fn verify_placement_and_move_absent(me) {
    let d = this.d; let view = definition(d, VIEW);
    this.checks.push(t_true(view.positions[0].x == 10.0 && view.positions[0].y == 20.0, "view stores requested placement"));
    let node = diagram_node(d, this.path);
    this.checks.push(t_true(node != () && node.x == 10.0 && node.y == 20.0, "typed placement updates the displayed node"));
    this.checks.push(t_true(definition(d, "Overview").positions.len() == 0, "other named view retains independent automatic layout"));
    this.waiting_for = "the missing-node rejection";
    this.result = cmd("MoveConnectionViewNode", #{ view_id: this.id, view: VIEW, path: "/AbsentDiagramPrim", x: 1.0, y: 2.0 });
}

fn command_settled_diagram(me) { (rejected(this.result) || command_result(this.result.id).status != "pending") && this.poll_diagram() }
// The command has its result and a diagram read requested after it has answered.
fn settled_diagram(me) { command_result(this.result.id).status != "pending" && this.poll_diagram() }
fn latest(result) { if rejected(result) { result } else { command_result(result.id) } }

fn verify_move_rejected_and_open_absent(me) {
    let d = this.d;
    this.checks.push(t_true(rejected(latest(this.result)), "missing source node rejects without crashing"));
    this.checks.push(t_true(d.source == this.source && definition(d, VIEW).positions.len() == 1, "rejection preserves source and valid layout"));
    this.waiting_for = "the missing-card rejection";
    this.result = cmd("OpenConnectionNode", #{ view_id: this.id, key: "/AbsentDiagramCard" });
}

fn verify_open_rejected_and_undo(me) {
    this.checks.push(t_true(rejected(latest(this.result)), "missing diagram card rejects navigation without crashing"));
    this.waiting_for = "layout undo";
    cmd("UndoConnectionView", #{ view_id: this.id, redo: false });
}

fn layout_undone(me) { this.poll_diagram() && placement_count(this.d) == 0 }

fn verify_undo_and_redo(me) {
    this.checks.push(t_true(true, "layout undo restores automatic placement"));
    this.waiting_for = "layout redo";
    cmd("UndoConnectionView", #{ view_id: this.id, redo: true });
}

fn layout_redone(me) { this.poll_diagram() && placement_count(this.d) == 1 }

fn verify_redo_and_save(me) {
    let d = this.d;
    this.checks.push(t_true(d.source == this.source, "layout redo preserves USD source binding"));
    this.waiting_for = "the view-file save";
    this.result = cmd("ConnectionViewFile", #{ view_id: this.id, path: SAVED_VIEW, save: true, scope: d.scope });
}

fn verify_save_and_load_missing(me) {
    this.checks.push(t_true(command_result(this.result.id).ok, "view file save completes through storage owner"));
    this.waiting_for = "the missing view file";
    this.result = cmd("ConnectionViewFile", #{ view_id: this.id, path: MISSING_VIEW, save: false, scope: this.d.scope });
}

fn verify_missing_and_load_saved(me) {
    let d = this.d;
    this.checks.push(t_true(command_result(this.result.id).ok && d.source == this.source && d.definitions.len() == 1, "missing optional view file keeps source and automatic layout"));
    this.waiting_for = "the saved view file";
    this.result = cmd("ConnectionViewFile", #{ view_id: this.id, path: SAVED_VIEW, save: false, scope: d.scope });
}

fn verify_roundtrip(me) {
    this.checks.push(t_true(command_result(this.result.id).ok && definition(this.d, VIEW).positions.len() == 1, "saved named placements roundtrip"));
    this.done = true; report_verdict(this.checks, "CONNECTION DIAGRAM VIEWS", "CONNECTION_DIAGRAM_VIEWS");
}

fn task(me, ctx) {
    seq([
        wait_until(Fn("scene_resolved")), once(Fn("create_view")),
        wait_until(Fn("view_selected")), once(Fn("move_node")),
        wait_until(Fn("placed")), once(Fn("verify_placement_and_move_absent")),
        wait_until(Fn("command_settled_diagram")), once(Fn("verify_move_rejected_and_open_absent")),
        wait_until(Fn("settled_diagram")), once(Fn("verify_open_rejected_and_undo")),
        wait_until(Fn("layout_undone")), once(Fn("verify_undo_and_redo")),
        wait_until(Fn("layout_redone")), once(Fn("verify_redo_and_save")),
        wait_until(Fn("settled_diagram")), once(Fn("verify_save_and_load_missing")),
        wait_until(Fn("settled_diagram")), once(Fn("verify_missing_and_load_saved")),
        wait_until(Fn("settled_diagram")), once(Fn("verify_roundtrip")),
    ])
}
