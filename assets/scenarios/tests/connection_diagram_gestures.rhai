// Editor acceptance over `scenes/tests/editor/connection_diagram_gestures/`: native mouse
// gestures through the production canvas and USD journal on its owned `network.usda`.
const TEST_KIND = "editor";
const NETWORK = "twin://connection_diagram_gestures/network.usda";
const SOURCE = "/Network/Rover";
const SOURCE_PORT = "outputs:battery_net_power";
const SINK = "/Network/ChargeHeat";
const SINK_PORT = "inputs:heat_w";
// An acausal connector dragged onto a causal input is a rejected direction.
const INVALID_PORT = "connectors:port";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectConnectionDiagram", "ListOpenDocuments", "ReadExposures"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false; this.elapsed = 0.0; this.checks = []; this.waiting_for = "the diagram";
    subscribe("TASK_FAILED");
    this.doc = ();
    this.result = cmd("OpenUsdSourceDocument", #{ source: NETWORK });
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

fn poll_documents() {
    let data = this.window_query("documents", "ListOpenDocuments", #{});
    if data == () { return false; }
    if data.ok == false { throw "ListOpenDocuments failed: " + data; }
    this.documents = data.open_documents;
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
    state.done = true; report_verdict(state.checks, "DIAGRAM GESTURES", "DIAGRAM_GESTURES");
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

// The owned network document opens; then the canvas shows it instead of the live scene.
fn network_open(me) {
    let result = command_result(this.result.id);
    if result.status == "pending" { return false; }
    this.open_status = result.status;
    if result.status != "applied" { return true; }
    if !this.poll_documents() { return false; }
    for document in this.documents {
        if document.kind == "usd" && document.title == "network" { this.doc = document.doc_id; }
    }
    this.doc != ()
}

fn show_network(me) {
    this.checks.push(t_true(this.open_status == "applied", "the owned network document opens"));
    this.waiting_for = "the network diagram";
    cmd("FocusPanel", #{ id: "usd_connection_canvas" });
    cmd("SetConnectionSource", #{ active_scene: false });
}

fn network_opened(me) { this.open_status == "applied" }

// Card positions are provisional until the asynchronous layout lands.
fn network_diagram(me) {
    if !this.poll_diagram() { return false; }
    let d = this.d;
    d.built == true && !d.active_scene && !d.layout_pending
}

fn point(d, key, port) {
    for node in d.nodes { if node.key == key { for p in node.ports { if p.name == port { return #{x:p.screen_x, y:p.screen_y}; } } } }
    throw "Requested gesture endpoint is absent";
}
fn pointer(p) { cmd("InjectWindowInput", #{event: #{PointerMove: p}}); }
fn button(p, state) { cmd("InjectWindowInput", #{event: #{PointerButton: #{button:"Primary", state:state, x:p.x, y:p.y}}}); }

fn press(me) { input_focus(true); button(this.from, "Pressed"); }
fn drag(me) { pointer(this.to); }
fn release(me) { button(this.to, "Released"); }
fn drag_gesture() {
    // Native input needs its own rendered frames; commands are admitted before paint.
    seq([next_input_frame(), once(Fn("press")),
         next_input_frame(), once(Fn("drag")),
         next_input_frame(), once(Fn("release"))])
}

fn frame_sink(me) {
    let d = this.d;
    this.before = d.connection_count.to_int();
    this.waiting_for = "the sink framing";
    cmd("FrameConnectionDiagram", #{view_id:d.view_id, key:SINK});
}

fn sink_centered(me) {
    if !this.poll_diagram() { return false; }
    let d = this.d; let node = diagram_node(d, SINK);
    node != () && d.viewport.center_x == node.x + node.width / 2.0
}

fn start_valid_drag(me) {
    let d = this.d; let node = diagram_node(d, SINK);
    this.viewport = d.viewport; this.sink_x = node.x; this.sink_y = node.y;
    this.from = point(d, SOURCE, SOURCE_PORT); this.to = point(d, SINK, SINK_PORT);
    this.waiting_for = "the dragged connection";
    pointer(this.from);
}

fn gesture_wired(me) {
    if !this.poll_diagram() { return false; }
    for edge in this.d.connections {
        if edge.source_key == SOURCE && edge.source_port == SOURCE_PORT
            && edge.target_key == SINK && edge.target_port == SINK_PORT { return true; }
    }
    false
}

fn verify_drag_and_undo(me) {
    let d = this.d;
    this.checks.push(t_true(d.connection_count.to_int() == this.before + 1, "port drag authors exactly one USD connection"));
    this.checks.push(t_true(d.viewport == this.viewport, "authoring preserves the exploration viewport"));
    this.waiting_for = "undo";
    cmd("UndoDocument", #{doc_id:this.doc});
}

fn gesture_undone(me) {
    if !this.poll_diagram() { return false; }
    let d = this.d; let node = diagram_node(d, SINK);
    !d.layout_pending && d.connection_count.to_int() == this.before && node != () && node.x == this.sink_x && node.y == this.sink_y
}

fn start_invalid_drag(me) {
    this.checks.push(t_true(true, "Undo restores inherited topology after a mouse gesture"));
    let d = this.d;
    this.from = point(d, SINK, INVALID_PORT); this.to = point(d, SINK, SINK_PORT);
    this.waiting_for = "the invalid-drag explanation";
    pointer(this.from);
}

fn drag_rejected(me) { this.poll_diagram() && this.d.error != () }

fn verify_invalid_drag(me) {
    let d = this.d;
    this.checks.push(t_true(d.error.contains("cannot connect"), "invalid drag explains the rejected port direction"));
    this.checks.push(t_true(d.connection_count.to_int() == this.before, "invalid drag preserves USD topology"));
    this.done = true; report_verdict(this.checks, "DIAGRAM GESTURES", "DIAGRAM_GESTURES");
}

fn task(me, ctx) {
    seq([
        wait_until(Fn("network_open")), once(Fn("show_network")), check(Fn("network_opened")),
        wait_until(Fn("network_diagram")), once(Fn("frame_sink")),
        wait_until(Fn("sink_centered")), once(Fn("start_valid_drag")), drag_gesture(),
        wait_until(Fn("gesture_wired")), once(Fn("verify_drag_and_undo")),
        wait_until(Fn("gesture_undone")), once(Fn("start_invalid_drag")), drag_gesture(),
        wait_until(Fn("drag_rejected")), once(Fn("verify_invalid_drag")),
    ])
}
