// @timing presentation
// TEST-ONLY. Run in a rendered production session against a scene with
// moving bodies that physics can step at 4x real time even in a debug
// build, for example scenes/tests/continuous_contacts.usda.
// Physics runs faster than real time on its own thread and the window stays
// in sync: it presents the simulation's transport, eases at the same rate,
// keeps the presented tick close to the simulated tick, survives a stalled
// window without slowing physics, and holds its poses while paused.
const RATE = 4.0;
// Largest presented-tick lag, in simulation ticks, after the window settles.
const MAX_LAG_TICKS = 30;

fn on_start(me, ctx) {
    this.failures = [];
}
fn status() { query("PresentationWorldStatus", #{}) }
fn lag(s) {
    if s.snapshot_tick == () { return 1000000; }
    clock_snapshot().sim_tick.to_int() - s.snapshot_tick.to_int()
}
fn speed_up(me) {
    this.failures += [t_true(set_rate(RATE).ok, "the simulation runs at " + RATE + "x")];
}
fn presented_fast(me) {
    let s = status();
    s.presented_rate != () && s.transport_rate == RATE
}
fn check_fast(me) {
    let s = status();
    let achieved = query("SimulationTimingProfile", #{}).transport.achieved_rate;
    let lagged = lag(s);
    this.failures += [
        t_true(!s.transport_paused && s.transport_rate == RATE,
            "the window presents the simulation's transport rate"),
        t_true(achieved != () && achieved >= 0.9 * RATE,
            "physics achieves the requested rate (" + achieved + "x)"),
        t_true(s.presented_rate >= 0.9 * RATE,
            "the window presents simulated time at the same rate (" + s.presented_rate + "x)"),
        t_true(lagged >= 0 && lagged <= MAX_LAG_TICKS,
            "the presented tick stays close to the simulated tick (" + lagged + " ticks behind)"),
        t_true(s.unmatched_bodies == 0 && s.pose_failure == () &&
            s.pose_error_m != () && s.pose_error_m <= 0.01,
            "every mirrored body is posed where the simulation put it"),
    ];
}
fn stall(me) {
    this.stalls = status().stalls_completed;
    this.stall_tick = clock_snapshot().sim_tick.to_int();
    cmd("StallPresentationWorld", #{seconds: 1.0});
}
fn stall_over(me) { status().stalls_completed > this.stalls }
fn check_stall(me) {
    let advanced = clock_snapshot().sim_tick.to_int() - this.stall_tick;
    this.failures += [t_true(advanced >= 0.8 * RATE * 60.0,
        "a stalled window does not slow physics (" + advanced + " ticks in about 1 s)")];
}
fn caught_up(me) { lag(status()) <= MAX_LAG_TICKS }
fn check_caught_up(me) {
    this.failures += [t_true(lag(status()) <= MAX_LAG_TICKS,
        "the window catches up after the stall")];
}
fn hold(me) { this.failures += [t_true(pause().ok, "pause the simulation")]; }
fn presented_paused(me) { status().transport_paused }
fn mark_paused(me) { this.paused_tick = status().snapshot_tick; }
fn check_paused(me) {
    let s = status();
    this.failures += [
        t_true(s.transport_paused, "the window presents the pause"),
        t_true(s.snapshot_tick == this.paused_tick, "no simulated tick is presented while paused"),
    ];
}
fn resume(me) {
    this.failures += [t_true(play().ok && set_rate(1.0).ok, "resume at real time")];
}
fn presented_realtime(me) {
    let s = status();
    !s.transport_paused && s.transport_rate == 1.0
}
fn finished(me) {
    report_verdict(this.failures, "FAST PHYSICS SYNC", "FAST_PHYSICS_SYNC");
}
fn task(me, ctx) {
    seq([
        wait_until(|m| !clock_snapshot().barrier_held), wait(1.0),
        once(Fn("speed_up")), wait_until(Fn("presented_fast")), wait(2.0),
        once(Fn("check_fast")),
        once(Fn("stall")), wait_until(Fn("stall_over")), once(Fn("check_stall")),
        wait_until(Fn("caught_up")), wait(0.5), once(Fn("check_caught_up")),
        once(Fn("hold")), wait_until(Fn("presented_paused")), wait(0.2),
        once(Fn("mark_paused")), wait(0.5), once(Fn("check_paused")),
        once(Fn("resume")), wait_until(Fn("presented_realtime")), once(Fn("finished"))
    ])
}
