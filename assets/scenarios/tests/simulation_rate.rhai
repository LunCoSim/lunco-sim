// @timing presentation
// A scene authors its simulation step rate with the standard
// `physxScene:timeStepsPerSecond`. This scene authors 1000, so one fixed tick
// is one millisecond of simulated time for every clock: the scene clock, the
// lock-step receipts and the physics solver.
//
// A position-driven hinge (20 N m/rad, 4 N m s/rad, unit inertia) is stepped
// toward its target for exactly 250 cycles. That is 0.25 s at 1 kHz, where the
// analytic step response is 0.417 of the target. At the default 60 steps per
// second the same 250 ticks would be 4.2 s and the hinge would have settled.
//
// Negative case: a live edit that authors an out-of-range rate is reported by
// lint as `physics-scene-step-rate-invalid`, and does not change the rate of
// the running scene, which is selected once at load. The load-time fault for
// an invalid rate is gated by `simulation_rate_invalid`.
const TEST_KIND = "headless";
const ROOT = "/SimulationRate";
const STEPS_PER_SECOND = 1000;
const CYCLES = 250;
const TARGET = 0.5;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [],
      entity_reads: [find_path(ROOT + "/Hinge")],
      entity_writes: [find_path(ROOT + "/Hinge")],
      query_reads: ["GetReadiness", "ListOpenDocuments", "QueryUsdPrim", "GetDiagnostics"],
      required_inputs: []}
}

fn on_start(me, ctx) {
    this.checks = [];
    this.hinge = find_path(ROOT + "/Hinge");
    this.request = 0;
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn step(params) {
    let result = cmd("StepSimulation", params);
    this.check(result.ok && result.status == "pending",
        `StepSimulation ${params} is admitted with a pending receipt: ${result}`);
    this.request = result.id;
}

fn receipt() { command_result(this.request) }
fn settled() { this.receipt().status != "pending" }

// Unit-inertia second-order step response of the drive at `t` seconds.
fn step_response(t) {
    let wn = sqrt(20.0);
    let zeta = 4.0 / (2.0 * wn);
    let sigma = zeta * wn;
    let wd = wn * sqrt(1.0 - zeta * zeta);
    1.0 - exp(-sigma * t) * (cos(wd * t) + sigma / wd * sin(wd * t))
}

fn usd_document() {
    for document in query("ListOpenDocuments", #{}).open_documents {
        if document.origin != () && document.origin.path.ends_with("simulation_rate.usda") {
            return document.doc_id;
        }
    }
    ()
}

fn task(me, ctx) {
    seq([
        wait_until(|m| query("GetReadiness").ready),
        once(|m| {
            let clock = clock_snapshot();
            this.check(clock.steps_per_second == STEPS_PER_SECOND,
                `the scene runs at its authored rate: ${clock.steps_per_second}`);
            this.check(clock.simulation_dt_s == 0.001 && clock.fixed_dt_s == 0.001,
                `one tick is one millisecond: simulation_dt_s ${clock.simulation_dt_s}, fixed_dt_s ${clock.fixed_dt_s}`);
            this.check(clock.clock_contract_ok, `the clock contract holds: ${clock.clock_contract_error}`);
            this.step(#{hold: true});
        }),
        wait_until(|m| this.settled()),
        once(|m| {
            let clock = clock_snapshot();
            this.start_tick = clock.sim_tick;
            this.start_s = clock.admitted_sim_elapsed_s;
            let write = cmd("SetPorts", #{target: this.hinge, writes: [["angle", TARGET]]});
            this.check(write.ok, `the joint target is written while held: ${write}`);
            this.step(#{steps: CYCLES});
        }),
        wait_until(|m| this.settled()),
        once(|m| {
            let r = this.receipt();
            let clock = clock_snapshot();
            this.check(r.status == "applied" && r.data.cycles == CYCLES
                && r.data.sim_tick == this.start_tick + CYCLES && clock.sim_tick == r.data.sim_tick,
                `the receipt reports ${CYCLES} cycles: ${r}`);
            let elapsed = clock.admitted_sim_elapsed_s - this.start_s;
            this.check(abs(elapsed - 0.25) < 1.0e-9,
                `${CYCLES} cycles advance the scene clock by 0.25 s: ${elapsed}`);
            let angle = get(this.hinge, "angle");
            let expected = TARGET * this.step_response(0.25);
            print(`[simulation_rate] hinge angle ${angle} rad after 0.25 s, analytic ${expected}`);
            this.check(abs(angle - expected) < 0.02 * TARGET,
                `the hinge follows the 1 kHz step response: ${angle} rad, analytic ${expected} rad`);

            let doc = this.usd_document();
            this.check(doc != (), "the scene document is open");
            let edit = cmd("ApplyUsdOp", #{doc_id: doc, op: #{SetAttribute: #{
                edit_target: "@runtime@", path: ROOT + "/Physics",
                name: "physxScene:timeStepsPerSecond", type_name: "uint", value: "0"}}});
            this.check(edit.ok, `the out-of-range rate is authored: ${edit}`);
        }),
        // Lint reads the composed stage, so it runs once the edit has composed.
        wait_until(|m| {
            let prim = query("QueryUsdPrim", #{path: ROOT + "/Physics"});
            prim != () && prim.attrs["physxScene:timeStepsPerSecond"] == 0
        }),
        once(|m| {
            let lint = cmd("RunLint", #{});
            this.check(lint.ok, `lint runs: ${lint}`);
            this.lint_polls = 0;
        }),
        // RunLint publishes a pending scope before the queued inspection runs;
        // its report is read from the next frame on.
        wait_until(|m| {
            this.lint_polls += 1;
            let report = query("GetDiagnostics", #{scope: "loaded_stages"});
            this.lint_polls > 1 && report != () && report.available == true && report.complete == true
        }),
        once(|m| {
            let findings = query("GetDiagnostics", #{scope: "loaded_stages"}).diagnostics;
            let invalid = findings.filter(|f| f.code == "physics-scene-step-rate-invalid");
            this.check(invalid.len() == 1 && invalid[0].severity == "error"
                && invalid[0].message.contains("physxScene:timeStepsPerSecond"),
                `lint reports the out-of-range rate once, as an error: ${invalid}`);
            this.check(clock_snapshot().steps_per_second == STEPS_PER_SECOND,
                "a live edit does not change the running scene's rate");
            report_verdict(this.checks, "SIMULATION RATE", "SIMULATION_RATE");
        })
    ])
}
