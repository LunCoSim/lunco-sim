// Editor acceptance over `scenes/tests/editor/connection_diagram_explore/connection_diagram_explore.usda`:
// selected endpoints, navigation recovery and rejected authoring.
const TEST_KIND = "editor";
const NODE = "/ConnectionDiagramExplore/DischargeHeat";
const PORT = "inputs:heat_w";
const CHILD = "/ConnectionDiagramExplore/Rover";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectConnectionDiagram"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false; this.elapsed = 0.0; this.checks = []; this.waiting_for = "the diagram";
    subscribe("TASK_FAILED");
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
    state.done = true; report_verdict(state.checks, "DIAGRAM EXPLORE", "DIAGRAM_EXPLORE");
    state
}

fn on_event(me, evt, ctx) {
    if evt.name == "TASK_FAILED" && !this.done { this = failed_state(this, "diagram task failed"); }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed > 25.0 { this = failed_state(this, "timeout"); }
}

// Card positions are provisional until the asynchronous layout lands.
fn diagram_built(me) { this.poll_diagram() && this.d.built == true && !this.d.layout_pending }

// The command has its result and a diagram read requested after it has answered.
fn settled_diagram(me) { command_result(this.result.id).status != "pending" && this.poll_diagram() }

fn select_port(me) {
    let d = this.d;
    this.view = d.view_id; this.scope = d.scope; this.links = d.connection_count;
    this.waiting_for = "the port selection";
    this.result = cmd("SelectConnectionElement", #{ view_id: this.view, key: NODE, port: PORT });
}

fn port_selected(me) {
    let result = command_result(this.result.id);
    if result.status == "pending" { return false; }
    if !this.poll_diagram() { return false; }
    let d = this.d;
    result.status != "applied" || (d.selection.key == NODE && d.selection.port == PORT)
}

fn verify_selection_and_frame(me) {
    let d = this.d; let result = command_result(this.result.id);
    this.checks.push(t_true(result.status == "applied" && d.selection.key == NODE && d.selection.port == PORT, "exact USD port is selected"));
    this.checks.push(t_true(d.selection.connection_count.to_int() > 0 && d.selection.connection_count.to_int() < d.connection_count.to_int(), "port trace excludes unrelated connections"));
    this.waiting_for = "the card framing";
    this.result = cmd("FrameConnectionDiagram", #{ view_id: this.view, key: NODE });
}

fn node_centered(me) {
    if !this.poll_diagram() { return false; }
    let d = this.d; let node = diagram_node(d, NODE);
    node != () && d.viewport.center_x == node.x + node.width / 2.0
}

fn navigate_child(me) {
    this.before = this.d.viewport;
    this.waiting_for = "the child-system navigation";
    this.result = cmd("NavigateConnectionDiagram", #{ view_id: this.view, scope: CHILD });
}

fn child_shown(me) {
    let result = command_result(this.result.id);
    if result.status == "pending" { return false; }
    this.poll_diagram() && (result.status != "applied" || this.d.scope == CHILD)
}

fn verify_child_and_back(me) {
    this.checks.push(t_true(command_result(this.result.id).status == "applied" && this.d.scope == CHILD, "explicit system navigation uses composed USD scope"));
    this.waiting_for = "Back";
    this.result = cmd("NavigateConnectionDiagram", #{ view_id: this.view, back: true });
}

fn back_restored(me) { this.poll_diagram() && this.d.scope == this.scope && this.d.viewport == this.before }

fn verify_back_and_select_missing(me) {
    this.checks.push(t_true(true, "Back restores previous viewport"));
    this.waiting_for = "the missing-port rejection";
    this.result = cmd("SelectConnectionElement", #{ view_id: this.view, key: NODE, port: "inputs:missing" });
}

fn verify_missing_and_navigate_absent(me) {
    this.checks.push(t_true(rejected(command_result(this.result.id)), "missing port rejects without fabricating an interface"));
    this.waiting_for = "the invalid-navigation rejection";
    this.result = cmd("NavigateConnectionDiagram", #{ view_id: this.view, scope: "/AbsentSystem" });
}

fn verify_invalid_navigation(me) {
    let d = this.d;
    this.checks.push(t_true(rejected(command_result(this.result.id)) && d.scope == this.scope && d.connection_count == this.links, "invalid navigation preserves topology and scope"));
    this.done = true; report_verdict(this.checks, "DIAGRAM EXPLORE", "DIAGRAM_EXPLORE");
}

fn task(me, ctx) {
    seq([
        wait_until(Fn("diagram_built")), once(Fn("select_port")),
        wait_until(Fn("port_selected")), once(Fn("verify_selection_and_frame")),
        wait_until(Fn("node_centered")), once(Fn("navigate_child")),
        wait_until(Fn("child_shown")), once(Fn("verify_child_and_back")),
        wait_until(Fn("back_restored")), once(Fn("verify_back_and_select_missing")),
        wait_until(Fn("settled")), once(Fn("verify_missing_and_navigate_absent")),
        wait_until(Fn("settled_diagram")), once(Fn("verify_invalid_navigation")),
    ])
}
