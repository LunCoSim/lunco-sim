// Editor acceptance over `scenes/tests/editor/connection_diagram_wiring/`: composed port
// authoring in its owned, unsaved `network.usda` document.
const TEST_KIND = "editor";
const NETWORK = "twin://connection_diagram_wiring/network.usda";
const SOURCE_PATH = "/Network/Rover";
const SOURCE_PORT = "outputs:battery_net_power";
const SINK_PATH = "/Network/ChargeHeat";
const SINK_PORT = "inputs:heat_w";
const PORT_TYPE = "double";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectConnectionDiagram", "ListOpenDocuments"], required_inputs: [] }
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
    state.done = true; report_verdict(state.checks, "DIAGRAM WIRING", "DIAGRAM_WIRING");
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

fn network_diagram(me) {
    if !this.poll_diagram() { return false; }
    let d = this.d;
    d.built == true && !d.active_scene
}

fn wire(doc, sink, sources) {
    cmd("ApplyUsdOps", #{ doc_id: doc, label: "Test composed connection", ops: [
        #{ SetConnection: #{ edit_target: "@root@", path: sink, name: SINK_PORT,
            type_name: PORT_TYPE, sources: sources } }
    ] })
}

fn wire_found(d) {
    for edge in d.connections {
        if edge.source == SOURCE_PATH && edge.source_port == SOURCE_PORT
            && edge.target == SINK_PATH && edge.target_port == SINK_PORT { return true; }
    }
    false
}

fn add_source(me) {
    let d = this.d;
    this.before = d.connection_count.to_int();
    let sources = [];
    for edge in d.connections {
        if edge.target == SINK_PATH && edge.target_port == SINK_PORT {
            sources.push(edge.source + "." + edge.source_port);
        }
    }
    sources.push(SOURCE_PATH + "." + SOURCE_PORT);
    this.waiting_for = "the composed connection";
    this.result = wire(this.doc, SINK_PATH, sources);
}

fn wired(me) {
    let result = command_result(this.result.id);
    if result.status == "pending" { return false; }
    this.poll_diagram() && (result.status != "applied" || wire_found(this.d))
}

fn verify_wire(me) {
    let d = this.d;
    this.checks.push(t_true(command_result(this.result.id).status == "applied", "referenced sink accepts a local connection opinion"));
    this.checks.push(t_true(wire_found(d) && d.connection_count.to_int() == this.before + 1, "composed wiring appears in the USD diagram"));
}

fn wire_applied(me) { command_result(this.result.id).status == "applied" }

fn undo_wire(me) {
    this.waiting_for = "undo";
    cmd("UndoDocument", #{ doc_id: this.doc });
}

fn topology_restored(me) { this.poll_diagram() && this.d.connection_count.to_int() == this.before }

// The command has its result and a diagram read requested after it has answered.
fn settled_diagram(me) { command_result(this.result.id).status != "pending" && this.poll_diagram() }

fn verify_undo_and_wire_absent(me) {
    this.checks.push(t_true(true, "undo removes the local opinion and restores inherited topology"));
    this.waiting_for = "the missing-sink rejection";
    this.result = wire(this.doc, SINK_PATH + "/AbsentPortOwner", [SOURCE_PATH + "." + SOURCE_PORT]);
}

fn verify_absent_rejected(me) {
    this.checks.push(t_true(rejected(command_result(this.result.id)), "missing composed sink rejects without crashing"));
    this.checks.push(t_true(this.d.connection_count.to_int() == this.before, "rejected wiring leaves topology intact"));
    this.done = true; report_verdict(this.checks, "DIAGRAM WIRING", "DIAGRAM_WIRING");
}

fn task(me, ctx) {
    seq([
        wait_until(Fn("network_open")), once(Fn("show_network")), check(Fn("network_opened")),
        wait_until(Fn("network_diagram")), once(Fn("add_source")),
        wait_until(Fn("wired")), once(Fn("verify_wire")), check(Fn("wire_applied")),
        once(Fn("undo_wire")), wait_until(Fn("topology_restored")), once(Fn("verify_undo_and_wire_absent")),
        wait_until(Fn("settled_diagram")), once(Fn("verify_absent_rejected")),
    ])
}
