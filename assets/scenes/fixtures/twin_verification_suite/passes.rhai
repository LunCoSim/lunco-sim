// Verification case that passes: its one check holds.
fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    report_verdict([t_true(1 + 1 == 2, "arithmetic holds")], "SUITE PASSES", "SUITE_PASSES");
}
