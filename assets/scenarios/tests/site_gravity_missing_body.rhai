// @timing presentation
// A scene anchored on the Moon that declares no Moon has no gravity to give its
// falling cube. The scene is reported and its physics is held: the cube stays
// where it was authored and native time stands still.
//
// Negative case: without the dynamic body the same scene needs no gravity, so
// removing the cube withdraws the report and the hold.
// The control with the solar system is site_gravity_missing_body_control.rhai.
const TEST_KIND = "headless";
const BODY = "/World/Cube";
const CODE = "site-anchor-celestial-body-missing";
const HOLD = "site-gravity-source";
const HELD_FRAMES = 60;
const TIMEOUT_S = 60.0;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["GetReadiness", "RuntimeDiagnostics", "QueryPhysicsState", "QueryUsdPrim"],
      required_inputs: []}
}

fn on_start(me, ctx) {
    this.checks = [];
    this.frames = 0;
    this.done = false;
    this.stage = "the report of the missing body";
    this.pending = ();
    this.started = timestamp();
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn finding() {
    for finding in query("RuntimeDiagnostics").findings {
        if finding.code == CODE { return finding; }
    }
    ()
}

fn held() {
    let reasons = clock_snapshot().physics_hold_reasons;
    reasons != () && reasons.contains(HOLD)
}

fn check_reported() {
    let report = finding();
    let ready = query("GetReadiness");
    this.check(report.severity == "error" && report.subject == "/World" && report.message.contains("301"),
        `the report names the anchored prim and the missing body: ${report}`);
    this.check(held() && clock_snapshot().physics_paused,
        `physics is held for it: ${clock_snapshot().physics_hold_reasons}`);
    this.check(!ready.ready && !ready.faulted, `the scene is not ready and has not failed: ${ready}`);
    this.position = world_pos(find_path(BODY));
    this.native_time = clock_snapshot().physics_elapsed_s;
    this.check(this.position != (), "the cube is in the scene");
}

fn check_held() {
    let position = world_pos(find_path(BODY));
    let body = query("QueryPhysicsState", #{id: find_path(BODY)});
    this.check(position == this.position, `the cube has not moved: ${this.position} -> ${position}`);
    this.check(clock_snapshot().physics_elapsed_s == this.native_time,
        `native time stands still: ${this.native_time} -> ${clock_snapshot().physics_elapsed_s}`);
    let velocity = body.linear_velocity_mps;
    this.check(velocity != () && velocity[0] == 0.0 && velocity[1] == 0.0 && velocity[2] == 0.0,
        `the cube is not integrated: ${velocity}`);
}

fn remove_cube() {
    let doc = query("QueryUsdPrim", #{path: "/World"}).doc_id;
    let edit = cmd("ApplyUsdOps", #{doc_id: doc, label: "Remove the falling cube",
        ops: [#{RemovePrim: #{edit_target: "@root@", path: BODY}}]});
    this.pending = edit.id;
    this.check(this.pending != (), `the removal is admitted: ${edit}`);
}

fn task(me, ctx) {
    seq([
        wait_until(|m| finding() != ()),
        once(|m| { this.check_reported(); this.frames = 0; this.stage = "the held frames"; }),
        wait_until(|m| this.frames >= HELD_FRAMES),
        once(|m| { this.check_held(); this.remove_cube(); this.stage = "the removal of the cube"; }),
        wait_until(|m| command_result(this.pending).status != "pending"),
        once(|m| {
            let removed = command_result(this.pending);
            this.check(removed.ok == true, `the cube is removed: ${removed}`);
            this.stage = "the release without a dynamic body";
        }),
        wait_until(|m| finding() == () && !held() && query("GetReadiness").ready),
        once(|m| {
            this.check(find_path(BODY) < 0, "a site scene without a dynamic body is ready without its celestial body");
            this.done = true;
            report_verdict(this.checks, "SITE GRAVITY MISSING BODY", "SITE_GRAVITY_MISSING_BODY");
        })
    ])
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.frames += 1;
    if this.started.elapsed > TIMEOUT_S {
        this.done = true;
        fail_fast(`timed out at ${this.stage}: ${query("GetReadiness")}, ${query("RuntimeDiagnostics").findings}`,
            "SITE GRAVITY MISSING BODY", "SITE_GRAVITY_MISSING_BODY");
    }
}
