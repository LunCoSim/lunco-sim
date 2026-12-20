// Editor acceptance over `scenes/tests/editor/connection_diagram_authoring/`: asset drops into
// its owned `network.usda` document preview; the authored USD is never saved.
const TEST_KIND = "editor";
const NETWORK = "twin://connection_diagram_authoring/network.usda";
const REFERENCE_ASSET = "lunco://components/power/battery.usda";
const EXPECTED_REFERENCE = "/Network/battery";
const PROGRAM_ASSET = "lunco://models/LunCo/Thermal/HeatLoad.mo";
const HOST_PATH = "/Network/DischargeHeat";
const BACKEND = "Modelica";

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
    state.done = true; report_verdict(state.checks, "DIAGRAM AUTHORING", "DIAGRAM_AUTHORING");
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
    d != () && d.built == true && !d.active_scene
}

fn drop_reference(me) {
    let d = this.d;
    this.checks.push(t_true(d.connection_count.to_int() >= 2, "the network's authored connections are in the diagram"));
    let keys = #{}; let unique = true;
    for node in d.nodes { if keys.contains(node.key) { unique = false; } keys[node.key] = true; }
    this.checks.push(t_true(unique, "presentation identities are distinct"));
    this.view = d.view_id;
    this.waiting_for = "the dropped USD reference";
    this.result = cmd("DropConnectionAsset", #{ view_id: this.view, source: REFERENCE_ASSET, x: 120.0, y: 140.0 });
}

fn reference_placed(d) {
    for node in d.nodes { if node.path == EXPECTED_REFERENCE { return node.x == 120.0 && node.y == 140.0; } }
    false
}

fn reference_done(me) {
    let result = command_result(this.result.id);
    if result.status == "pending" { return false; }
    this.poll_diagram() && (result.status != "applied" || reference_placed(this.d))
}

fn verify_reference_and_drop_program(me) {
    let result = command_result(this.result.id);
    this.checks.push(t_true(result.status == "applied", "USD reference reaches terminal journal success: " + result));
    this.checks.push(t_true(reference_placed(this.d), "referenced USD prim is placed in its named view"));
    this.waiting_for = "the dropped program";
    this.result = cmd("DropConnectionAsset", #{ view_id: this.view, source: PROGRAM_ASSET, target_path: HOST_PATH, x: 200.0, y: 220.0 });
}

fn program_attached(d) {
    for node in d.nodes { for program in node.programs {
        if program.source == PROGRAM_ASSET { return program.backend == BACKEND && program.issue == (); }
    } }
    false
}

fn program_done(me) {
    let result = command_result(this.result.id);
    if result.status == "pending" { return false; }
    this.poll_diagram() && (result.status != "applied" || program_attached(this.d))
}

fn verify_program_and_drop_absent(me) {
    let result = command_result(this.result.id);
    this.checks.push(t_true(result.status == "applied", "program reaches terminal journal success: " + result));
    this.checks.push(t_true(program_attached(this.d), "program facet belongs to the composed USD prim"));
    this.waiting_for = "the absent-target rejection";
    this.result = cmd("DropConnectionAsset", #{ view_id: this.view, source: PROGRAM_ASSET, target_path: "/AbsentDropTarget", x: 0.0, y: 0.0 });
}

fn verify_absent_and_drop_unsupported(me) {
    this.checks.push(t_true(rejected(command_result(this.result.id)), "absent drop target rejects without crashing"));
    this.waiting_for = "the unsupported-source rejection";
    this.result = cmd("DropConnectionAsset", #{ view_id: this.view, source: "notes.txt", x: 0.0, y: 0.0 });
}

fn verify_unsupported(me) {
    this.checks.push(t_true(rejected(command_result(this.result.id)), "unsupported drop rejects without changing USD"));
    this.done = true; report_verdict(this.checks, "DIAGRAM AUTHORING", "DIAGRAM_AUTHORING");
}

fn task(me, ctx) {
    seq([
        wait_until(Fn("network_open")), once(Fn("show_network")), check(Fn("network_opened")),
        wait_until(Fn("network_diagram")), once(Fn("drop_reference")),
        wait_until(Fn("reference_done")), once(Fn("verify_reference_and_drop_program")),
        wait_until(Fn("program_done")), once(Fn("verify_program_and_drop_absent")),
        wait_until(Fn("settled")), once(Fn("verify_absent_and_drop_unsupported")),
        wait_until(Fn("settled")), once(Fn("verify_unsupported")),
    ])
}
