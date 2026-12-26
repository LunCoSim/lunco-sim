// The air of Earth and Mars against its sources, and the drag of a slender body
// against forces worked out by hand. Each example compares its fixed cases itself and
// reports the largest difference; this test reads that, and the ends of the sweeps,
// which only a running model reaches. After 120 s the Earth sweep is at 120 km, the
// Mars sweep at 60 km and the falling stage at the ground.
const EARTH = "/AtmosphereAero/Earth";
const MARS = "/AtmosphereAero/Mars";
const DRAG = "/AtmosphereAero/Drag";
// 120 s at 60 ticks a second.
const SWEEP_TICKS = 7200;

fn simulation_dependencies(me, ctx) {
    let models = [find_path(EARTH), find_path(MARS), find_path(DRAG)];
    #{ modelica_entities: models, entity_reads: models, entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.done = false;
    this.fastest = 0.0;
}

fn near(model, port, expected, tolerance, what) {
    let value = get(model, port);
    if value == () { return what + ": " + port + " is not reported"; }
    t_true(abs(value / expected - 1.0) < tolerance, what + ": " + value + ", expected " + expected)
}

fn below(model, port, limit, what) {
    let value = get(model, port);
    if value == () { return what + ": " + port + " is not reported"; }
    t_true(value >= 0.0 && value < limit, what + ": " + value + ", limit " + limit)
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    let drag = find_path(DRAG);
    let mach = get(drag, "falling_mach");
    if mach != () && mach > this.fastest { this.fastest = mach; }
    if this.ticks < SWEEP_TICKS { return; }
    this.done = true;
    let earth = find_path(EARTH);
    let mars = find_path(MARS);
    print("[atmosphere-aero] worst: earth=" + get(earth, "worst") + " mars=" + get(mars, "worst")
        + " drag=" + get(drag, "worst") + "; stage at the ground: " + get(drag, "falling_force")
        + " N, largest Mach number on the way " + this.fastest);
    let checks = [];
    checks.push(below(earth, "worst", 1.0e-3, "Earth's air agrees with the table of the 1976 standard"));
    checks.push(below(mars, "worst", 1.0e-3, "the air of Mars agrees with its source's equations"));
    checks.push(below(drag, "worst", 1.0e-6, "drag and torque agree with the forces worked out by hand"));

    // U.S. Standard Atmosphere, 1976, table I, 120 km.
    checks.push(near(earth, "height", 120000.0, 1.0e-4, "the Earth sweep reaches its top, m"));
    checks.push(near(earth, "temperature", 360.0, 1.0e-3, "temperature at 120 km, K"));
    checks.push(near(earth, "pressure", 2.5382e-3, 1.0e-3, "pressure at 120 km, Pa"));
    checks.push(near(earth, "density", 2.222e-8, 1.0e-3, "density at 120 km, kg/m3"));

    // NASA Glenn's equations at 60 km: 273.1 - 23.4 - 0.00222*60000 = 116.5 K and
    // 699*exp(-5.4) = 3.1571 Pa.
    checks.push(near(mars, "height", 60000.0, 1.0e-4, "the Mars sweep reaches its top, m"));
    checks.push(near(mars, "temperature", 116.5, 1.0e-3, "Mars at 60 km, K"));
    checks.push(near(mars, "pressure", 3.1571, 1.0e-3, "Mars at 60 km, Pa"));

    // At sea level, 100 m/s: 0.5*1.225*0.55*63.617*100^2 N at Mach 100/340.294. In
    // the coldest air on this fall, from 20 km to 11 km, the same speed is Mach 0.339.
    checks.push(near(drag, "falling_force", 214310.6, 1.0e-3, "force on the stage at the ground, N"));
    checks.push(near(drag, "falling_mach", 0.293863, 1.0e-3, "Mach number at the ground"));
    checks.push(t_true(this.fastest > 0.33 && this.fastest < 0.345,
        "the same speed is a larger Mach number in the cold air on the way, " + this.fastest));
    report_verdict(checks, "ATMOSPHERE AERO", "ATMOSPHERE_AERO");
}
