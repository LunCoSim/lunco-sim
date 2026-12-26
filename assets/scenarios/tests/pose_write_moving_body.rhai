// @timing presentation
// Pose writes made from the frame clock, on a body that is moving and turning.
//
// Between two fixed steps a body is drawn at an eased pose that trails the pose
// physics holds. Every command below runs in that window, and `world_rotation`
// and `world_pos` report the physics pose, so each check fails when a write is
// converted through the drawn pose. A fixed-step script cannot see the
// difference: its tick runs after the drawn pose is put back.
const TEST_KIND = "headless";

const BODY = "/World/GlobeDrop";
const MOUNT = "/World/GlobeDrop/Mount";
const TURN = [0.0, 0.2474039592545229, 0.0, 0.9689124217106447];        // 0.5 rad about Y
const LOCAL_TURN = [0.14943813247359922, 0.0, 0.0, 0.9887710779360422]; // 0.3 rad about X
const MAX_ROTATION_ERROR = 0.001;  // rad; one fixed step at 60 deg/s is 0.0175
const MAX_POSITION_ERROR = 0.05;   // m; one fixed step at 20 m/s is 0.33
const SETTLE_TICKS = 30;
const TRAVEL_TICKS = 10;
const TIMEOUT_TICKS = 600;

fn simulation_dependencies(me, ctx) {
    let body = find_path(BODY);
    let mount = find_path(MOUNT);
    #{ modelica_entities: [], entity_reads: [body, mount], entity_writes: [body, mount],
       query_reads: [], required_inputs: [] }
}

fn q_mul(a, b) {
    [a[3]*b[0] + a[0]*b[3] + a[1]*b[2] - a[2]*b[1],
     a[3]*b[1] - a[0]*b[2] + a[1]*b[3] + a[2]*b[0],
     a[3]*b[2] + a[0]*b[1] - a[1]*b[0] + a[2]*b[3],
     a[3]*b[3] - a[0]*b[0] - a[1]*b[1] - a[2]*b[2]]
}

// Angle between two orientations, from the chord length so it stays exact near zero.
fn q_error(a, b) {
    if a == () || b == () { return 1000.0; }
    let sign = if a[0]*b[0] + a[1]*b[1] + a[2]*b[2] + a[3]*b[3] < 0.0 { -1.0 } else { 1.0 };
    let sum = 0.0;
    for i in 0..4 { let d = a[i] - sign * b[i]; sum += d * d; }
    2.0 * sum.sqrt()
}

fn gap(a, b) {
    if a == () || b == () { return 1000.0; }
    vlen(vsub(a, b))
}

// The rotation stored on an entity, relative to its parent: the drawn pose of a body.
fn stored_rotation(id) {
    let q = [];
    for axis in ["x", "y", "z", "w"] {
        let part = get(id, "Transform.rotation." + axis);
        if part == () { return (); }
        q.push(part);
    }
    q
}

fn accepted(result, what) {
    t_true(result.status == "applied", what + " was not applied: " + result)
}

fn finish(problem) {
    if problem != "" { this.checks.push(problem); }
    this.done = true;
    report_verdict(this.checks, "POSE WRITE ON A MOVING BODY", "POSE_WRITE_MOVING_BODY");
}

fn on_start(me, ctx) {
    this.frames = 0;
    this.checks = [];
    this.mark = ();
    this.behind = 0.0;
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let body = find_path(BODY);
    let mount = find_path(MOUNT);
    let tick = clock_snapshot().sim_tick;
    if tick > TIMEOUT_TICKS {
        this.finish("timed out at frame " + this.frames + " of the pose writes");
        return;
    }
    if body < 0 || mount < 0 || world_rotation(body) == () || tick < SETTLE_TICKS { return; }
    this.frames += 1;

    // 1. A mounted part turned through its parent's pose keeps exactly the turn.
    if this.frames == 1 {
        // Control: this frame draws the body behind its physics pose, by far
        // more than the tolerance of the checks that follow.
        let drawn = stored_rotation(body);
        let lag = q_error(drawn, world_rotation(body));
        this.checks.push(t_true(drawn != () && lag > 5.0 * MAX_ROTATION_ERROR,
            "the body is not drawn behind its physics pose in this frame (lag " + lag
            + " rad), so these checks cannot tell the two poses apart"));
        let wanted = q_mul(world_rotation(body), TURN);
        this.checks.push(accepted(cmd("RotateEntity", #{ entity_id: mount, rotation: wanted }),
            "the world rotation of the mounted part"));
        this.checks.push(t_max(q_error(world_rotation(mount), wanted), MAX_ROTATION_ERROR,
            "a mounted part reads back the world rotation it was given"));
        this.checks.push(t_max(q_error(stored_rotation(mount), TURN), MAX_ROTATION_ERROR,
            "a mounted part stores exactly its offset from the moving parent"));
        return;
    }
    // 2. The same part turned parent-relative needs no parent pose at all.
    if this.frames == 3 {
        this.checks.push(t_max(q_error(world_rotation(mount), q_mul(world_rotation(body), TURN)),
            MAX_ROTATION_ERROR, "a mounted part keeps its offset while the parent turns on"));
        this.checks.push(accepted(cmd("RotateEntityLocal", #{ entity_id: mount, rotation: LOCAL_TURN }),
            "the parent-relative rotation"));
        this.checks.push(t_max(q_error(stored_rotation(mount), LOCAL_TURN), MAX_ROTATION_ERROR,
            "a parent-relative rotation is stored as given"));
        this.checks.push(t_max(q_error(world_rotation(mount), q_mul(world_rotation(body), LOCAL_TURN)),
            MAX_ROTATION_ERROR, "a parent-relative rotation is exact in the world"));
        let refused = cmd("RotateEntityLocal", #{ entity_id: body, rotation: LOCAL_TURN });
        this.checks.push(t_true(refused.ok == false && refused.error.contains("physics body"),
            "a physics body does not refuse a parent-relative rotation: " + refused));
        return;
    }
    // 3. Writing a mounted part's own position back leaves it in place.
    if this.frames == 5 {
        let before = world_pos(mount);
        this.checks.push(accepted(cmd("MoveEntity", #{ entity_id: mount, translation: before }),
            "the position of the mounted part"));
        this.checks.push(t_max(gap(world_pos(mount), before), MAX_POSITION_ERROR,
            "a mounted part stays where it was read"));
        return;
    }
    // 4. Writing a moving body's rotation back does not move the body.
    if this.frames == 7 {
        let at = world_pos(body);
        let speed = get(body, "velocity_x");
        this.checks.push(t_true(speed != () && speed > 10.0,
            "the body is not moving along X: " + speed));
        this.checks.push(accepted(cmd("RotateEntity", #{ entity_id: body, rotation: world_rotation(body) }),
            "the rotation of the body"));
        this.checks.push(t_max(gap(world_pos(body), at), MAX_POSITION_ERROR,
            "rotating a moving body leaves it in place"));
        if speed == () { this.finish(""); return; }
        this.mark = #{ x: at[0], tick: tick, speed: speed };
        return;
    }
    // 5. Physics reads the edit back: the body is never behind the place it was
    // rotated at, and it travels on. The command holds the body for one step.
    if this.frames > 7 {
        let advance = world_pos(body)[0] - this.mark.x;
        this.behind = min(this.behind, advance);
        let ticks = tick - this.mark.tick;
        if ticks < TRAVEL_TICKS { return; }
        let step = this.mark.speed / 60.0;
        this.checks.push(t_max(this.behind, MAX_POSITION_ERROR,
            "a rotated body never steps back along its path"));
        this.checks.push(t_range(advance, step * (ticks - 2).to_float(),
            step * ticks.to_float() + MAX_POSITION_ERROR,
            "a rotated body travels on along its path"));
        this.finish("");
    }
}
