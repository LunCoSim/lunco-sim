// Modelica owns a spacecraft's orbit on the celestial clock, and a probe on it
// sees the planet's shadow.
//
// Three satellites start from the same orbit. "Authored" carries the elements in
// USD and the core propagates them. "Secular" takes its state from
// LunCo.Orbits.SecularOrbit, the same law in Modelica, so the two must coincide at
// every clock rate. "Dynamics" integrates the equations of motion; its elements
// are instantaneous rather than averaged, so it may drift along the orbit but not
// change its size.
//
// The orbit is the same at every speed and step: the test changes the celestial
// rate, the transport rate and the simulation step while the models run, and the
// integrator exchanges data only every 0.1 s throughout.
//
// The shadow is checked against the sky the probe itself reports: while the Sun's
// disc is wholly outside the Earth's the visibility is one, and wholly inside it
// is zero. One orbit must show both.
const ROOT = "/OrbitState/";
const TIMEOUT_TICKS = 6000;
const ORBIT_S = 5740.0;

fn simulation_dependencies(me, ctx) {
    let reads = [];
    for name in ["Authored", "Secular", "Dynamics"] { reads.push(find_path(ROOT + name)); }
    for name in ["Environment", "Environment/Earth"] { reads.push(find_path(ROOT + "Secular/" + name)); }
    #{ modelica_entities: [find_path(ROOT + "SecularModel"), find_path(ROOT + "DynamicsModel")],
       entity_reads: reads, entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.ticks = 0;
    this.phase_tick = 0;
    this.checks = [];
    this.begin_phase(1.0);
}

fn begin_phase(rate) {
    this.phase_tick = 0;
    this.samples = 0;
    this.from_s = celestial_seconds();
    this.gap_m = 0.0;
    this.dynamics_gap_m = 0.0;
    this.travel_m = 0.0;
    this.lowest_m = 1.0e12;
    this.highest_m = 0.0;
    this.last = ();
    this.rate = rate;
    let set = cmd("SetCelestialClock", #{ scale: rate });
    if set == () || set.ok != true { this.checks.push("the celestial rate " + rate + " is accepted: " + set); }
}

fn change(command, params) {
    let set = cmd(command, params);
    if set == () || set.ok != true { this.checks.push(command + " " + params + " is accepted: " + set); }
}

fn celestial_seconds() { clock_snapshot().celestial_epoch_jd * 86400.0 }

fn distance(a, b) {
    let x = a[0] - b[0];
    let y = a[1] - b[1];
    let z = a[2] - b[2];
    (x * x + y * y + z * z).sqrt()
}

fn sample_positions() {
    let authored = world_pos(find_path(ROOT + "Authored"));
    let secular = world_pos(find_path(ROOT + "Secular"));
    let dynamics = world_pos(find_path(ROOT + "Dynamics"));
    if authored == () || secular == () || dynamics == () { return false; }
    let gap = distance(authored, secular);
    let drift = distance(authored, dynamics);
    if gap > this.gap_m { this.gap_m = gap; }
    if drift > this.dynamics_gap_m { this.dynamics_gap_m = drift; }
    let radius = get(find_path(ROOT + "DynamicsModel"), "radius");
    if radius == () { return false; }
    if radius < this.lowest_m { this.lowest_m = radius; }
    if radius > this.highest_m { this.highest_m = radius; }
    if this.last != () { this.travel_m += distance(this.last, secular); }
    this.last = secular;
    this.samples += 1;
    true
}

// Compare one visibility sample with the Sun and Earth the same probe reports.
fn sample_shadow() {
    let probe = find_path(ROOT + "Secular/Environment");
    let earth = find_path(ROOT + "Secular/Environment/Earth");
    let seen = get(probe, "sun_visibility");
    if seen == () || get(earth, "angular_radius") == () { return; }
    let cosine = 0.0;
    for axis in ["x", "y", "z"] {
        cosine += get(probe, "sun_direction_" + axis) * get(earth, "direction_" + axis);
    }
    let apart = max(-1.0, min(1.0, cosine)).acos();
    let earth_radius = get(earth, "angular_radius");
    let sun_radius = get(probe, "sun_angular_radius");
    let expected = -1.0;
    if apart >= earth_radius + sun_radius { expected = 1.0; }
    if apart <= earth_radius - sun_radius { expected = 0.0; }
    if seen < 0.0 || seen > 1.0 || (expected >= 0.0 && seen != expected) { this.wrong += 1; }
    if expected == 0.0 { this.dark += 1; }
    if expected == 1.0 { this.lit += 1; }
}

fn finish(problem) {
    if problem != "" { this.checks.push(problem); }
    this.phase = "done";
    report_verdict(this.checks, "ORBIT STATE", "ORBIT_STATE");
}

fn check_phase(label, max_gap_m) {
    this.checks.push(t_true(this.lowest_m > 6.90e6 && this.highest_m < 6.95e6,
        label + ": the integrated orbit keeps its size, " + this.lowest_m + " to " + this.highest_m + " m"));
    this.checks.push(t_true(this.gap_m < max_gap_m,
        label + ": the modelled orbit matches the authored one, worst " + this.gap_m + " m"));
    print("[orbit-state] " + label + " samples=" + this.samples + " gap=" + this.gap_m
        + " dynamics_gap=" + this.dynamics_gap_m + " travel=" + this.travel_m);
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.ticks += 1;
    this.phase_tick += 1;
    if this.ticks > TIMEOUT_TICKS { this.finish("timed out in phase " + this.phase); return; }
    if this.phase == "settle" {
        // The first communication interval delivers the first state.
        if this.phase_tick < 10 { return; }
        this.phase = "real_time";
        this.begin_phase(1.0);
        return;
    }
    if !this.sample_positions() { this.finish("a satellite has no position"); return; }
    let elapsed = celestial_seconds() - this.from_s;
    if this.phase == "real_time" {
        if this.phase_tick < 120 { return; }
        this.check_phase("1x", 1.0);
        this.checks.push(t_true(this.dynamics_gap_m < 100.0,
            "1x: the integrated orbit starts where the authored one is, worst " + this.dynamics_gap_m + " m"));
        // Two seconds of a 7.6 km/s orbit, seen from the turning Earth.
        this.checks.push(t_true(this.travel_m > 12000.0 && this.travel_m < 18000.0,
            "1x: the satellite moves at orbital speed, " + this.travel_m + " m in two seconds"));
        this.phase = "orbit";
        this.begin_phase(500.0);
        this.dark = 0;
        this.lit = 0;
        this.wrong = 0;
        return;
    }
    if this.phase == "orbit" {
        // Outputs of the tick that changed the clock belong to the old rate.
        if this.phase_tick < 3 { return; }
        this.sample_shadow();
        if elapsed < ORBIT_S { return; }
        this.check_phase("500x", 1.0);
        this.checks.push(t_true(this.wrong == 0 && this.dark > 100 && this.lit > 100,
            "the probe sees the Earth cover the Sun: " + this.dark + " dark, " + this.lit + " lit, "
            + this.wrong + " wrong"));
        this.phase = "fast";
        this.begin_phase(100000.0);
        return;
    }
    if this.phase == "fast" {
        if this.phase_tick < 120 { return; }
        this.check_phase("100000x", 5.0);
        this.change("SetTimeTransport", #{ rate: 64.0 });
        this.phase = "transport";
        this.begin_phase(16.0);
        return;
    }
    if this.phase == "transport" {
        if this.phase_tick < 120 { return; }
        this.check_phase("64x transport, 16x sky", 1.0);
        this.change("SetTimeTransport", #{ rate: 1.0 });
        this.change("SetSimulationRate", #{ hz: 30.0 });
        this.phase = "coarse";
        this.begin_phase(500.0);
        return;
    }
    if this.phase == "coarse" {
        if this.phase_tick < 120 { return; }
        this.check_phase("30 Hz step", 1.0);
        this.checks.push(t_true(abs(clock_snapshot().simulation_dt_s - 1.0 / 30.0) < 1.0e-9,
            "the longer step is in force"));
        this.change("SetSimulationRate", #{ hz: 240.0 });
        this.phase = "fine";
        this.begin_phase(500.0);
        return;
    }
    if this.phase == "fine" {
        if this.phase_tick < 480 { return; }
        this.check_phase("240 Hz step", 1.0);
        this.change("SetSimulationRate", #{ hz: 60.0 });
        this.change("SetCelestialClock", #{ scale: 1.0 });
        this.finish("");
    }
}
