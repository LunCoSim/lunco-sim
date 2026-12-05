// Negative acceptance for the battery envelope check. Each fixture case keeps
// the battery component identity and breaks only its composed geometry, so a
// test that checks authored attributes without composed bounds cannot pass.
//   SixWheel: host mount translated out of the chassis.
//   Skid:     host xformOpOrder drops the case scale, leaving a 1 m cube.

const EPS = 0.0001;

fn bounds(path) {
    let record = query("QueryUsdPrim", #{ path: path, collision_bounds: true });
    if record == () || record.ok == false || record.collision_bounds == () { return (); }
    record.collision_bounds
}

fn expected_size() { [1.2, 0.2, 2.0] }

fn accepted(root) {
    let expected = expected_size();
    let battery = bounds(root + "/Battery/Body");
    let chassis = bounds(root + "/Chassis");
    if battery == () || chassis == () { return (); }
    let ok = true;
    for i in 0..3 {
        ok = ok && battery.min[i] >= chassis.min[i] - EPS
            && battery.max[i] <= chassis.max[i] + EPS
            && ((battery.max[i] - battery.min[i]) - expected[i]).abs() <= EPS;
    }
    ok
}

fn on_start(me, ctx) {
    this.done = false;
    this.elapsed = 0.0;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed < 0.5 { return; }

    let moved = accepted("/BatteryMountsNegative/SixWheel");
    let unscaled = accepted("/BatteryMountsNegative/Skid");
    this.done = true;
    if moved == () || unscaled == () {
        report_verdict(["negative battery fixture was not queryable"],
                       "BATTERY MOUNTS NEGATIVE", "BATTERY_MOUNTS_NEGATIVE");
        return;
    }
    report_verdict([
        t_true(!moved, "an out-of-envelope battery mount was accepted"),
        t_true(!unscaled, "a battery whose case scale is dropped by xformOpOrder was accepted"),
    ], "BATTERY MOUNTS NEGATIVE", "BATTERY_MOUNTS_NEGATIVE");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["negative battery fixture stopped before the rejection check"],
                       "BATTERY MOUNTS NEGATIVE", "BATTERY_MOUNTS_NEGATIVE");
    }
}
