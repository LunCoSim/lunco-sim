// Both cases of twin.toml: the crate comes to rest at the height that the scene
// names. `Starter::CrateFallsWithoutDeck` is the negative case: the plate is no
// obstacle there, so the crate must end on the ground. A deck that carries
// nothing fails the first case, a crate that hangs in the air fails the second.
const CRATE = "/World/Crate";
const START_HEIGHT = 4.0;
const RUN_S = 10.0;
const TOLERANCE_M = 0.05;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path(CRATE)], entity_writes: [],
       query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false;
    this.elapsed = 0.0;
    this.expected = param(me, "height", -1.0);
    this.start = world_pos3(find_path(CRATE)).y;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed < RUN_S { return; }
    this.done = true;
    let height = world_pos3(find_path(CRATE)).y;
    report_verdict([
        t_true(this.expected > 0.0, "the scene names a height"),
        t_true(abs(this.start - START_HEIGHT) < TOLERANCE_M, `the crate starts at ${START_HEIGHT} m: ${this.start}`),
        t_true(abs(height - this.expected) < TOLERANCE_M, `the crate rests at ${this.expected} m: ${height}`),
    ], "CRATE COMES TO REST", "STARTER_CRATE");
}
