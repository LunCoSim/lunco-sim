// What rockets do to ears, hulls and ground, against measurements and published limits. The example models run for
// a minute, collect their largest values and means, and this test compares them. Negative cases: a jet in space makes
// no sound, a hull without engines and the ground after they stop are still.
const ROOT = "/RocketShaking/";
const END_TICKS = 3780;      // 63 s: the longest example runs for 60 s

fn simulation_dependencies(me, ctx) {
    let models = ["Launch", "Hull", "Moon", "Limits"].map(|m| find_path("/RocketShaking/" + m));
    #{ modelica_entities: models, entity_reads: models, entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) { this.ticks = 0; this.done = false; }

/// True if the port's value lies from `low` to `high`; a port that says nothing is a fault.
fn within(model, port, low, high, what) {
    let value = get(find_path(ROOT + model), port);
    if value == () { return what + ": " + port + " is not reported"; }
    t_true(value >= low && value <= high, what + ": " + value + ", expected " + low + " to " + high)
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks < END_TICKS { return; }
    this.done = true;
    report_verdict([
        within("Launch", "source_db", 200.0, 204.0, "sound power like Artemis I's 202.4 dB"),
        within("Launch", "loudest_db", 133.0, 139.0, "level at 1.43 km, measured 137 dB give or take 2"),
        within("Launch", "arrived_s", 5.0, 5.8, "sound arrives after a second's wait and 4.2 s of travel"),
        within("Launch", "space_db", -100.0, 0.0, "no sound in space"),
        within("Hull", "worst", 0.0, 0.002, "frequencies of the hull against those worked out by hand"),
        within("Hull", "shaken_mm", 0.2, 3.0, "a hull shakes by about a millimetre while its engines burn"),
        within("Hull", "before_mm", 0.0, 1.0e-9, "it is still before they start"),
        within("Hull", "quiet_mm", 0.0, 0.01, "and again in space after they stop"),
        within("Moon", "low_mps2", 2.0e-4, 1.0e-2, "the Moon's ground shakes under a low ship"),
        within("Moon", "high_mps2", 0.0, 1.0e-4, "far less under a high one"),
        within("Moon", "after_deg", 0.0, 1.0e-4, "a camera on it is still after the engines stop"),
        within("Limits", "falcon_shaking_g", 0.05, 0.5, "slow shaking of a Falcon 9 below its guide's limit, 0.5 g"),
        within("Limits", "falcon_fast_g", 0.5, 5.13, "fast shaking below its guide's 5.13 g"),
        within("Limits", "falcon_sound_db", 137.6, 150.0, "sound outside above what its guide states inside"),
        within("Limits", "starship_shaking_g", 0.02, 0.5, "slow shaking of a Starship"),
        within("Limits", "starship_sound_db", 137.7, 152.0, "sound outside a Starship above what its guide states inside")
    ], "ROCKET SHAKING", "ROCKET SHAKING");
}
