// The control of site_gravity_missing_body.rhai: the same scene with the solar
// system falls at the Moon's gravity, and nothing is reported or held.
const TEST_KIND = "headless";
const BODY = "/World/Cube";
const CODE = "site-anchor-celestial-body-missing";
const FALL_S = 2.0;
const MOON_GRAVITY = 1.625;
const TOLERANCE = 0.02;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [find_path(BODY)], entity_writes: [],
      query_reads: ["RuntimeDiagnostics", "QueryPhysicsState"], required_inputs: []}
}

fn on_start(me, ctx) {
    this.start = ();
    this.reported = ();
    this.done = false;
}

fn sample() {
    #{time: clock_snapshot().physics_elapsed_s,
      velocity: query("QueryPhysicsState", #{id: find_path(BODY)}).linear_velocity_mps}
}

fn on_tick(me, ctx) {
    if this.done { return; }
    for finding in query("RuntimeDiagnostics").findings {
        if finding.code == CODE { this.reported = finding; }
    }
    let now = sample();
    if now.velocity == () { return; }
    if this.start == () { this.start = now; return; }
    let elapsed = now.time - this.start.time;
    if elapsed < FALL_S { return; }
    this.done = true;
    let gravity = (this.start.velocity[1] - now.velocity[1]) / elapsed;
    let reasons = clock_snapshot().physics_hold_reasons;
    report_verdict([
        t_true((gravity - MOON_GRAVITY).abs() < TOLERANCE,
            `the cube falls at the Moon's gravity: ${gravity} m/s2 over ${elapsed} s`),
        t_true(this.reported == (), `a declared body is not reported missing: ${this.reported}`),
        t_true(!reasons.contains("site-gravity-source"), `physics is not held: ${reasons}`)
    ], "SITE GRAVITY MISSING BODY CONTROL", "SITE_GRAVITY_MISSING_BODY_CONTROL");
}
