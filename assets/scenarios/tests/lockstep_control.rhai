// @timing presentation
// Lock-step external control: hold, set a joint target, step exact cycles and
// read the state of exactly the completed cycle. The scenario acts as an
// external controller from outside the fixed loop and awaits each
// StepSimulation receipt through command_result(id), with no sleeps.
//
// Two identical position-driven hinges start at rest. Hinge A gets its target
// and one request for 30 cycles; hinge B then gets the same target and 30
// single-cycle requests, reading its angle after each. Both must end in the
// same state. Negative cases: a zero step count and steps while the simulation
// runs unheld are rejected; releasing the hold retires an open request.
const TEST_KIND = "headless";
const ROOT = "/LockstepControl";
const CYCLES = 30;
const TARGET = 0.5;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [],
      entity_reads: [find_path(ROOT + "/HingeA"), find_path(ROOT + "/HingeB")],
      entity_writes: [find_path(ROOT + "/HingeA"), find_path(ROOT + "/HingeB")],
      query_reads: ["GetReadiness"], required_inputs: []}
}

fn on_start(me, ctx) {
    this.checks = [];
    this.a = find_path(ROOT + "/HingeA");
    this.b = find_path(ROOT + "/HingeB");
    this.request = 0;
    this.single = 0;
    this.trajectory = [];
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

// Send a step request and remember its receipt.
fn step(params) {
    let result = cmd("StepSimulation", params);
    this.check(result.ok && result.status == "pending",
        `StepSimulation ${params} is admitted with a pending receipt: ${result}`);
    this.request = result.id;
}

fn receipt() { command_result(this.request) }
fn settled() { this.receipt().status != "pending" }

fn set_target(joint) {
    let result = cmd("SetPorts", #{target: joint, writes: [["angle", TARGET]]});
    this.check(result.ok, `the joint target is written while held: ${result}`);
}

// The receipt reports the completed cycles, and the simulation stays at the
// end of the last one.
fn check_receipt(cycles, start_tick, what) {
    let r = this.receipt();
    let clock = clock_snapshot();
    this.check(r.status == "applied" && r.data.cycles == cycles
        && r.data.sim_tick == start_tick + cycles && clock.sim_tick == r.data.sim_tick
        && clock.queued_simulation_steps.to_int() == 0 && clock.manual_simulation_hold,
        `${what}: receipt ${r}, clock tick ${clock.sim_tick} from ${start_tick}`);
}

fn rejected(params, why) {
    let result = cmd("StepSimulation", params);
    this.check(!result.ok, `${why} is rejected: ${result}`);
}

fn task(me, ctx) {
    seq([
        wait_until(|m| query("GetReadiness").ready),
        once(|m| this.rejected(#{steps: 1}, "a step request while the simulation runs unheld")),
        once(|m| this.step(#{hold: true})),
        wait_until(|m| this.settled()),
        once(|m| {
            this.check(this.receipt().status == "applied" && this.receipt().data.cycles == 0,
                `a hold-only request settles at once: ${this.receipt()}`);
            this.rejected(#{steps: 0}, "a zero step count");
            this.start = clock_snapshot().sim_tick;
            this.set_target(this.a);
            this.step(#{steps: CYCLES});
        }),
        wait_until(|m| this.settled()),
        once(|m| {
            this.check_receipt(CYCLES, this.start, "one request for 30 cycles");
            this.angle_a = get(this.a, "angle");
            this.check(this.angle_a > 0.05, `hinge A moved toward its target: ${this.angle_a}`);
            this.check(abs(get(this.b, "angle")) < 1.0e-9, "hinge B is still at rest");
            this.start = clock_snapshot().sim_tick;
            this.set_target(this.b);
            this.step(#{steps: 1});
        }),
        wait_until(|m| {
            if !this.settled() { return false; }
            this.single += 1;
            this.check_receipt(1, this.start + this.single - 1, `single request ${this.single}`);
            this.trajectory.push(get(this.b, "angle"));
            if this.single == CYCLES { return true; }
            this.step(#{steps: 1});
            false
        }),
        once(|m| {
            let angle_b = this.trajectory[CYCLES - 1];
            this.check(abs(angle_b - this.angle_a) < 1.0e-9,
                `30 single requests reach the state of one 30-cycle request: B ${angle_b}, A ${this.angle_a}`);
            this.step(#{steps: 1000});
            let request = this.request;
            let release = cmd("StepSimulation", #{hold: false});
            this.check(release.ok, `the hold is released: ${release}`);
            this.request = request;
        }),
        wait_until(|m| this.settled()),
        once(|m| {
            let r = this.receipt();
            this.check(r.status == "rejected" && r.error.contains("hold was released"),
                `releasing the hold retires the open request: ${r}`);
            report_verdict(this.checks, "LOCKSTEP CONTROL", "LOCKSTEP_CONTROL");
        })
    ])
}
