// Runs below a failed program, which holds its own subtree: it must stay idle.
// See `failed_program.rhai`, whose kind it shares.
const TEST_KIND = "editor";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) { emit("failed_program.held_ran", true); }
