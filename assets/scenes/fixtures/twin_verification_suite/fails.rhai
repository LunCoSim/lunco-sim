// Verification case that fails on purpose: the suite must report it.
fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    report_verdict([t_true(false, "this case fails by design")], "SUITE FAILS", "SUITE_FAILS");
}
