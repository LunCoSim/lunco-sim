// GatedLandingGuidance and GimballedCluster in closed loop on a lander of 500 kg over
// the Moon (LunCo.GNC.Examples.LanderInFlight): straight down to the point ahead, to a
// point 100 m to the side, and with one engine of four. The last one must end hard: it
// shows that this test can tell a crash from a landing. The numbers of the soft ones
// were checked against OpenModelica, which lands both at 44.15 s.
const FLIGHTS = "/GatedLanding/Flights";
const PORTS = ["nominal_phase", "nominal_touch_mps", "nominal_miss_m", "nominal_tilt_deg", "nominal_time_s", "nominal_left_kg",
    "divert_phase", "divert_touch_mps", "divert_miss_m", "divert_tilt_deg", "divert_time_s", "weak_phase", "weak_touch_mps"];
// 60 s at 60 ticks a second.
const LAST_TICK = 3600;

fn simulation_dependencies(me, ctx) {
    let models = [find_path(FLIGHTS)];
    #{ modelica_entities: models, entity_reads: models, entity_writes: [], query_reads: ["ReadPorts"], required_inputs: [] }
}
fn on_start(me, ctx) { this.ticks = 0; this.done = false; }
fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks < LAST_TICK { return; }
    this.done = true;
    let f = port_map(find_path(FLIGHTS), PORTS);
    print("[gated-landing] " + f);
    let missing = PORTS.filter(|name| !f.contains(name));
    if !missing.is_empty() {
        report_verdict([t_true(false, "the flights report every value, missing " + missing)], "GATED LANDING", "GATED_LANDING");
        return;
    }
    let checks = [];
    for name in ["nominal", "divert"] {
        checks.push(t_true(f[name + "_phase"] == 3.0, name + ": engines off on the ground"));
        checks.push(t_true(f[name + "_touch_mps"] > 0.3 && f[name + "_touch_mps"] < 0.8, name + ": touches softly, " + f[name + "_touch_mps"] + " m/s"));
        checks.push(t_true(f[name + "_miss_m"] < 0.3, name + ": lands on its point, off by " + f[name + "_miss_m"] + " m"));
        checks.push(t_true(f[name + "_tilt_deg"] < 1.0, name + ": stands upright, " + f[name + "_tilt_deg"] + " deg"));
        checks.push(t_true(abs(f[name + "_time_s"] - 44.15) < 0.5, name + ": lands when planned, " + f[name + "_time_s"] + " s"));
    }
    checks.push(t_true(f.nominal_left_kg > 40.0 && f.nominal_left_kg < 45.0, "propellant left " + f.nominal_left_kg + " kg"));
    checks.push(t_true(f.weak_phase == 3.0 && f.weak_touch_mps > 20.0, "one engine of four ends in a crash, " + f.weak_touch_mps + " m/s"));
    report_verdict(checks, "GATED LANDING", "GATED_LANDING");
}
