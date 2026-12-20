// A model that supplies an escape trajectory stops the simulation with the
// owner's reason instead of leaving the spacecraft on an invented orbit.
fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.done = false;
    expect_runtime_fault("orbit-state-invalid");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks < 120 { return; }
    this.done = true;
    report_verdict(["an escape state was accepted as an orbit"], "ORBIT STATE UNBOUND", "ORBIT_STATE_UNBOUND");
}
