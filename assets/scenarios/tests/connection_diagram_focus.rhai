// Editor acceptance over `scenes/tests/editor/connection_diagram_focus/connection_diagram_focus.usda`:
// framing uses current view identities without changing topology.
const TEST_KIND = "editor";
const NODE = "/ConnectionDiagramFocus/DischargeHeat";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectConnectionDiagram"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false; this.elapsed = 0.0; this.checks = []; this.waiting_for = "the diagram";
    subscribe("TASK_FAILED");
    cmd("FocusPanel", #{ id: "usd_connection_canvas" });
}

fn diagram() { query("InspectConnectionDiagram") }

fn diagram_node(d, key) {
    for node in d.nodes { if node.key == key { return node; } }
    ()
}

fn settled(me) { command_result(this.result.id).status != "pending" }

fn rejected(result) { result.status == "failed" || result.status == "rejected" }


fn failed_state(state, message) {
    state.checks.push(t_true(false, message + " while waiting for " + state.waiting_for));
    state.done = true; report_verdict(state.checks, "DIAGRAM FOCUS", "DIAGRAM_FOCUS");
    state
}

fn on_event(me, evt, ctx) {
    if evt.name == "TASK_FAILED" && !this.done { this = failed_state(this, "diagram task failed"); }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed > 20.0 { this = failed_state(this, "timeout"); }
}

fn diagram_built(me) { let d = diagram(); d != () && d.built == true }

fn frame_node(me) {
    let d = diagram();
    this.view = d.view_id; this.scope = d.scope; this.links = d.connection_count;
    this.waiting_for = "the card framing";
    this.result = cmd("FrameConnectionDiagram", #{ view_id: this.view, key: NODE });
}

fn verify_frame_command(me) {
    this.checks.push(t_true(command_result(this.result.id).status == "applied", "focus command is accepted"));
}

fn frame_applied(me) { command_result(this.result.id).status == "applied" }

fn node_centered(me) {
    let d = diagram(); let node = diagram_node(d, NODE);
    node != () && d.viewport.center_x == node.x + node.width / 2.0
        && d.viewport.center_y == node.y + node.height / 2.0
}

fn verify_focus_and_fit(me) {
    let d = diagram();
    this.checks.push(t_true(d.viewport.zoom > 0.0 && d.viewport.zoom <= 1.0, "focus centers the exact card at readable natural scale"));
    this.checks.push(t_true(d.scope == this.scope && d.connection_count == this.links, "framing preserves USD topology and scope"));
    this.focus_zoom = d.viewport.zoom;
    this.waiting_for = "the system overview";
    this.result = cmd("FrameConnectionDiagram", #{ view_id: this.view });
}

fn zoomed_out(me) { diagram().viewport.zoom < this.focus_zoom }

fn verify_fit_and_frame_absent(me) {
    this.checks.push(t_true(command_result(this.result.id).status == "applied", "fit restores the complete system overview"));
    this.before = diagram().viewport;
    this.waiting_for = "the missing-card rejection";
    this.result = cmd("FrameConnectionDiagram", #{ view_id: this.view, key: "/AbsentCard" });
}

fn verify_absent_rejected(me) {
    this.checks.push(t_true(rejected(command_result(this.result.id)) && diagram().viewport == this.before,
        "missing card rejects without moving the viewport"));
    this.done = true; report_verdict(this.checks, "DIAGRAM FOCUS", "DIAGRAM_FOCUS");
}

fn task(me, ctx) {
    seq([
        wait_until(Fn("diagram_built")), once(Fn("frame_node")),
        wait_until(Fn("settled")), once(Fn("verify_frame_command")), check(Fn("frame_applied")),
        wait_until(Fn("node_centered")), once(Fn("verify_focus_and_fit")),
        wait_until(Fn("zoomed_out")), once(Fn("verify_fit_and_frame_absent")),
        wait_until(Fn("settled")), once(Fn("verify_absent_rejected")),
    ])
}
