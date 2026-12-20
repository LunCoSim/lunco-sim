// Editor acceptance for the Connections view over
// `scenes/tests/editor/connection_diagram_context/connection_diagram_context.usda`:
// composed variant wiring, causal port sides, consumed labels and colors,
// attached Modelica opening and missing-program rejection.
const TEST_KIND = "editor";
const SYSTEM = "/ConnectionDiagramContext/IdealPower";
const BATTERY_SYSTEM = "/ConnectionDiagramContext/BatteryPower";
const PROGRAM = "/ConnectionDiagramContext/IdealPower/Drivetrain";
const MODEL_SOURCE = "RoverDrivetrain.mo";
const TORQUE = "/ConnectionDiagramContext/BatteryPower/TorqueSource_FL";
const CAMERA = "/ConnectionDiagramContext/BatteryPower/FrontCamera";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectConnectionDiagram", "ListOpenDocuments"], required_inputs: [] }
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
    state.done = true; report_verdict(state.checks, "DIAGRAM CONTEXT", "DIAGRAM_CONTEXT");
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

fn model_open(documents) {
    for doc in documents {
        if doc.kind != "modelica" { continue; }
        let source = if doc.origin.path != () { doc.origin.path } else { doc.origin.filename };
        if source != () && source.ends_with(MODEL_SOURCE) { return true; }
    }
    false
}

fn variant(d, name) {
    for choice in d.variants { if choice.name == name { return choice.selection; } }
    ()
}

fn diagram_built(me) { this.poll_diagram() && this.d.built == true }

fn open_program(me) {
    this.view = this.d.view_id;
    this.waiting_for = "the attached Modelica document";
    this.result = cmd("OpenConnectionNode", #{ view_id: this.view, key: SYSTEM, program_path: PROGRAM });
}

fn program_opened(me) {
    let result = command_result(this.result.id);
    if result.status == "pending" { return false; }
    result.status != "applied" || (this.poll_documents() && model_open(this.documents))
}

fn verify_program_and_open_system(me) {
    this.checks.push(t_true(command_result(this.result.id).status == "applied" && model_open(this.documents), "explicit attached model opens its existing Modelica document"));
    cmd("FocusPanel", #{ id: "usd_connection_canvas" });
    this.waiting_for = "the ideal-power system scope";
    this.result = cmd("OpenConnectionNode", #{ view_id: this.view, key: SYSTEM });
}

// The system scope is shown once its interface cards carry their authored labels.
fn system_shown(me) {
    if command_result(this.result.id).status == "pending" || !this.poll_diagram() { return false; }
    let d = this.d;
    if d.scope != SYSTEM { return false; }
    for node in d.nodes {
        if node.role == "inputs" && node.label != "System inputs" { return false; }
        if node.role == "outputs" && node.label != "System outputs" { return false; }
    }
    true
}

fn verify_system_and_view_battery(me) {
    let d = this.d;
    this.checks.push(t_true(d.variant_error == () && variant(d, "power") == "infinite", "system displays the composed infinite-power variant"));
    let battery_links = 0; let source_links = 0; let sides = true; let boundaries = 0; let model_style = false;
    for edge in d.connections {
        if edge.source == SYSTEM + "/Battery" || edge.target == SYSTEM + "/Battery" { battery_links += 1; }
        if edge.kind == "Acausal" && (edge.source == SYSTEM + "/PowerSource" || edge.target == SYSTEM + "/PowerSource") { source_links += 1; }
    }
    for node in d.nodes {
        if node.path == PROGRAM && node.accent == "model" { model_style = true; }
        if node.role == "inputs" && node.label == "System inputs" { boundaries += 1; }
        if node.role == "outputs" && node.label == "System outputs" { boundaries += 1; }
        for port in node.ports {
            if node.role == "prim" && port.kind == "input" && port.x != node.x { sides = false; }
            if node.role == "prim" && port.kind == "output" && port.x <= node.x { sides = false; }
            if node.role == "inputs" && port.kind == "input" && port.x <= node.x { sides = false; }
            if node.role == "outputs" && port.kind == "output" && port.x != node.x { sides = false; }
        }
    }
    this.checks.push(t_true(battery_links == 0 && source_links == 4, "infinite-power topology wires motors to PowerSource and leaves Battery unused"));
    this.checks.push(t_true(sides && boundaries == 2, "causal sides and authored interface labels remain distinct"));
    this.checks.push(t_true(model_style, "Modelica card consumes the authored model color role"));
    this.waiting_for = "the battery-power view";
    this.result = cmd("CreateConnectionView", #{ view_id: this.view, name: "Variant context test", scope: BATTERY_SYSTEM });
}

fn battery_shown(me) {
    command_result(this.result.id).status != "pending" && this.poll_diagram() && this.d.scope == BATTERY_SYSTEM
}

fn verify_battery_and_open_absent(me) {
    let d = this.d;
    let links = 0;
    for edge in d.connections {
        if edge.kind == "Acausal" && (edge.source == BATTERY_SYSTEM + "/Battery" || edge.target == BATTERY_SYSTEM + "/Battery") { links += 1; }
    }
    this.checks.push(t_true(variant(d, "power") == "battery" && links == 4, "battery variant exposes its four authored motor connections"));
    let torque_contract = false; let camera_contract = false; let flange_link = false;
    for node in d.nodes {
        if node.path == TORQUE {
            let inputs = 0; let outputs = 0; let connectors = 0;
            for port in node.ports {
                if port.kind == "input" { inputs += 1; }
                if port.kind == "output" { outputs += 1; }
                if port.kind == "acausal" { connectors += 1; }
            }
            torque_contract = inputs == 1 && outputs == 0 && connectors == 1;
        }
        if node.path == CAMERA {
            let ports = 0;
            for port in node.ports { if port.kind != "joint" { ports += 1; } }
            camera_contract = ports == 0;
        }
    }
    for edge in d.connections {
        if edge.kind == "Acausal" && (edge.source == TORQUE || edge.target == TORQUE) { flange_link = true; }
    }
    this.checks.push(t_true(torque_contract && flange_link, "torque source has a causal command and a connected acausal flange, with no invented output"));
    this.checks.push(t_true(camera_contract, "USD camera remains visible without invented signal ports"));
    this.waiting_for = "the missing-program rejection";
    this.result = cmd("OpenConnectionNode", #{ view_id: this.view, key: BATTERY_SYSTEM + "/Battery", program_path: "/AbsentProgram" });
}

fn verify_absent_rejected(me) {
    this.checks.push(t_true(rejected(command_result(this.result.id)), "missing attached program rejects without opening an unrelated source"));
    this.done = true; report_verdict(this.checks, "DIAGRAM CONTEXT", "DIAGRAM_CONTEXT");
}

fn task(me, ctx) {
    seq([
        wait_until(Fn("diagram_built")), once(Fn("open_program")),
        wait_until(Fn("program_opened")), once(Fn("verify_program_and_open_system")),
        wait_until(Fn("system_shown")), once(Fn("verify_system_and_view_battery")),
        wait_until(Fn("battery_shown")), once(Fn("verify_battery_and_open_absent")),
        wait_until(Fn("settled")), once(Fn("verify_absent_rejected")),
    ])
}
