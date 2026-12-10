// @timing presentation
// Negative binding gate: a wire from a compiling Modelica participant waits
// for the model, but a wire into an input its endpoint does not declare is
// still a terminal authoring fault once the binding epoch seals. The valid
// companion wire from the same compiled model binds and carries its samples.
// A USD-declared Modelica port that the compiled class lacks is rejected
// earlier, as a participant contract error, so the undeclared end of this
// fixture is the native body's input surface.
fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["GetPort", "GetBrokenConnections"], required_inputs: []}
}
fn require(result) { if result.ok != true { throw(result.to_string()); } }
fn settled() {
    let clock = clock_snapshot();
    !clock.barrier_held && !clock.simulation_progress.held && !clock.simulation_cycle_active
        && clock.queued_simulation_steps.to_int() == 0
}
fn value(target, name) {
    let result = query("GetPort", #{api_id: target, name: name});
    if result.value == () { throw(result.to_string()); }
    result.value
}
fn on_start(me, ctx) {
    this.checks = []; this.done = false;
    // The runner fails the scene if this terminal rejection never occurs.
    expect_fault("missingInput");
    require(cmd("StepSimulation", #{hold: true}));
}
fn task(me, ctx) {
    seq([
        wait_until(|m| find_path("/World/Source") >= 0 && find_path("/World/Target") >= 0 && settled()),
        once(|m| {
            this.source = find_path("/World/Source"); this.target = find_path("/World/Target");
            require(cmd("StepSimulation", #{steps: 3}));
        }),
        wait_until(|m| settled()),
        wait(0.1),
        once(|m| {
            // The terminal `missingInput` rejection itself is asserted by
            // `expect_fault` against the binder's fault ledger: the runner fails
            // this scene if it never occurs or if any other wire is rejected.
            let wiring = query("GetBrokenConnections");
            let source_time = value(this.source, "sampleTime");
            this.checks += [
                t_true(source_time > 0.0, "the source model compiled and advanced: sampleTime=" + source_time),
                t_true(wiring.pending_count == 0, "no wire is left pending after the epoch sealed: " + wiring.to_string()),
                t_true(wiring.runtime_fault == (), "an authoring miss is not escalated to a runtime fault"),
                t_true(value(this.target, "com_x") > 0.02, "the valid wire carries the compiled model's samples")
            ];
            this.done = true;
            report_verdict(this.checks, "CONNECTION MISSING MODEL PORT", "CONNECTION_MISSING_MODEL_PORT");
        })
    ])
}
fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["connection_missing_model_port stopped before its wiring observation"],
            "CONNECTION MISSING MODEL PORT", "CONNECTION_MISSING_MODEL_PORT");
    }
}
