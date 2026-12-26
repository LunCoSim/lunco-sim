// A height above the range of the standard atmosphere stops the run instead of
// giving air the function does not know. The sweep goes to 150 km and the range ends
// at 120 km. The fault is expected only once the sweep is close to that end, so a
// model that fails earlier, for another reason, fails the test.
const EARTH = "/AtmosphereOutOfRange/Earth";
const NEAR_END_M = 115000.0;
const PAST_END_M = 121000.0;
// The sweep passes 120 km after 21.3 s, tick 1278.
const TIMEOUT_TICKS = 2400;

fn simulation_dependencies(me, ctx) {
    let earth = find_path(EARTH);
    #{ modelica_entities: [earth], entity_reads: [earth], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.expecting = false;
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    let height = get(find_path(EARTH), "height");
    if !this.expecting && height != () && height > NEAR_END_M && height <= 120000.0 {
        this.expecting = true;
        print("[atmosphere-out-of-range] the model runs at " + height + " m; its range ends at 120000 m");
        expect_runtime_fault("modelica-step-failed");
    }
    if this.ticks < TIMEOUT_TICKS && (height == () || height < PAST_END_M) { return; }
    this.done = true;
    report_verdict(["the sweep was not stopped at the end of the range, height " + height + " m"],
        "ATMOSPHERE OUT OF RANGE", "ATMOSPHERE_OUT_OF_RANGE");
}
