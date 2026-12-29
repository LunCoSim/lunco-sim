// Detaching a joint that a model drives.
//
// A Modelica oscillator sets the target of a sliding joint, and a second model
// reads the measured displacement of the same joint. `DetachJoint` then removes
// the joint. The wires at both of its ends must go with it: the load falls free,
// the run continues, and nothing reports a broken connection.
//
// Before the detach the scene also has the case of one name on both sides of an
// entity: `displacement` is the commanded target and the measured value.
const TEST_KIND = "headless";
const TITLE = "DRIVEN JOINT DETACH";
const CHANNEL = "DRIVEN_JOINT_DETACH";
const DRIVEN_TICKS = 75;
const FALL_TICKS = 60;

fn simulation_dependencies(me, ctx) {
    let lift = find_path("/World/Lift");
    #{ modelica_entities: [find_path("/World/Motor"), find_path("/World/Gauge")],
       entity_reads: [lift, find_path("/World/Load")], entity_writes: [lift],
       query_reads: ["GetBrokenConnections"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.phase = "driven";
    this.start = sim_tick();
    this.lift = find_path("/World/Lift");
    this.load = find_path("/World/Load");
    this.gauge = find_path("/World/Gauge");
    this.lowest = 1e9;
    this.highest = -1e9;
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn one_row(params) {
    params.api_id = this.lift;
    let answer = query("ReadPorts", params);
    if answer.ports.len() != 1 { throw "expected one row: " + answer; }
    answer.ports[0]
}

fn check_both_sides() {
    let measured = port(this.lift, "displacement");
    let commanded = input_port(this.lift, "displacement");
    let motor = port(find_path("/World/Motor"), "signal");
    this.check(abs(commanded - motor) < 0.2 && abs(commanded - measured) > 1e-6,
        `the target follows the model and differs from the measured value: ${motor}, ${commanded}, ${measured}`);
    let row = this.one_row(#{ port_names: ["displacement"] });
    this.check(row.direction == "out" && row.value == measured,
        "ReadPorts answers a name of both sides with the output: " + row);
    let row = this.one_row(#{ port_names: ["displacement"], direction: "in" });
    this.check(row.direction == "in" && row.value == commanded,
        "ReadPorts answers with the input when it is asked for: " + row);
    this.check(input_port(this.lift, "force") == (), "an output alone is not an input");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let tick = sim_tick() - this.start;
    let height = world_pos(this.load)[1];
    if this.phase == "driven" {
        this.lowest = min(this.lowest, height);
        this.highest = max(this.highest, height);
        if tick < DRIVEN_TICKS { return; }
        this.check(this.highest - this.lowest > 0.5,
            `the model moves the load through the joint: ${this.lowest} to ${this.highest} m`);
        this.check(abs(port(this.gauge, "scaled")) > 1e-3, "the second model reads the joint");
        this.check_both_sides();
        let result = cmd("DetachJoint", #{ target: this.lift, intent: "Interactive" });
        this.check(result.ok, "the driven joint accepts the detach: " + result);
        this.released = tick;
        this.height = height;
        this.phase = "falling";
        return;
    }
    if tick < this.released + FALL_TICKS { return; }
    this.phase = "done";
    this.check(find_path("/World/Lift") < 0, "the joint is gone");
    let read = ();
    try { read = port(this.lift, "displacement"); } catch (error) { read = (); }
    this.check(read == (), "a value of the detached joint reads as absent: " + read);
    this.check(this.height - height > 1.0,
        `the released load falls: ${this.height} to ${height} m`);
    let broken = query("GetBrokenConnections");
    this.check(broken.broken_count == 0 && broken.pending_count == 0 && broken.runtime_fault == (),
        "no connection is left broken and the run has no fault: " + broken);
    report_verdict(this.checks, TITLE, CHANNEL);
}
