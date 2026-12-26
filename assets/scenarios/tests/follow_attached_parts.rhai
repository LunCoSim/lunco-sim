// The follow camera frames a vehicle from its whole boom although parts joined
// to the vehicle stand in the way, as one windowed editor scene test.
//
// The followed Lander carries a Front and a Back part, each its own rigid body
// on a fixed joint, so every boom from the Lander's centre passes through one.
// They belong to the vehicle and must not shorten the boom. A Wall that is not
// joined to it stands behind the Lander: the negative case, which must shorten
// the boom. Each SetCameraFollow must move the camera, and the Lander must stay
// in view throughout.
//
// The Lander also carries a hidden 60 m beam, as a range sensor does. The view
// that FollowTarget opens with is sized from the vehicle's shown parts, so it
// must not back away to frame the beam.
const TEST_KIND = "editor";

const LANDER = "/FollowAttachedParts/Lander";
const BOOM_M = 20.0;
// The opening orbit boom is 50 m for a subject of 2 m radius. The 2 m cube has a
// radius of 1.7 m; counting the beam makes the boom several times longer.
const OPENING_BOOM_LIMIT_M = 60.0;
const TOLERANCE_M = 0.5;
const PITCH_RAD = -0.3;
const WINDOW_FRAMES = 1800;
// Window answers over which the camera must hold still to count as settled.
const STILL_FRAMES = 40;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path(LANDER)], entity_writes: [],
       query_reads: ["ReadExposures", "GetReadiness"], required_inputs: [] }
}

// Boom settings in order. `clear` means that only joined parts are in the way.
fn steps() {
    [
        #{ name: "front", yaw_rad: 0.0, clear: true },
        #{ name: "wall side", yaw_rad: 3.14159265, clear: false },
        #{ name: "front again", yaw_rad: 0.0, clear: true },
    ]
}

fn on_start(me, ctx) {
    this.checks = [];
    this.step = -1;
    this.eyes = [];
    this.done = false;
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "FOLLOW ATTACHED PARTS", "FOLLOW_ATTACHED_PARTS");
}

fn separation(a, b) {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn aim(index) {
    this.step = index;
    this.still = 0;
    this.last = ();
    let sent = cmd("SetCameraFollow", #{ distance_m: BOOM_M, height_m: 0.0, yaw_rad: steps()[index].yaw_rad, pitch_rad: PITCH_RAD });
    if cmd_refused(sent) { this.finish("SetCameraFollow refused: " + sent); }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(WINDOW_FRAMES) { this.finish("timed out at step " + this.step + ", eye " + this.last); return; }
    // One look at the camera per window answer.
    if this.window_beats == this.beat { return; }
    this.beat = this.window_beats;
    let lander = find_path(LANDER);
    let ray = viewport_ray([1.0, 1.0]);
    if ray == () || lander < 0 || query("GetReadiness").ready != true { return; }
    // Each read renews the request, which the window answers with the frame it draws.
    let screen = viewport_position(lander);
    if this.step < 0 {
        if this.following != true {
            let sent = follow(lander);
            if cmd_refused(sent) { this.finish("FollowTarget refused: " + sent); return; }
            this.following = true;
            this.still = 0;
            this.last = ();
            return;
        }
        let eye = ray.origin;
        let moved = if this.last == () { 1.0 } else { separation(eye, this.last) };
        this.last = eye;
        this.still = if moved < 0.001 { this.still + 1 } else { 0 };
        if this.still < STILL_FRAMES { return; }
        let boom = separation(eye, world_pos(lander));
        this.checks.push(t_true(boom > 10.0 && boom < OPENING_BOOM_LIMIT_M,
            "the opening view is sized from the shown parts, " + boom + " m"));
        this.aim(0);
        return;
    }
    let eye = ray.origin;
    let moved = if this.last == () { 1.0 } else { separation(eye, this.last) };
    this.last = eye;
    this.still = if moved < 0.001 { this.still + 1 } else { 0 };
    if this.still < STILL_FRAMES { return; }
    let step = steps()[this.step];
    let boom = separation(eye, world_pos(lander));
    print("[follow-attached] " + step.name + " eye=" + eye + " boom=" + boom);
    if step.clear {
        this.checks.push(t_true((boom - BOOM_M).abs() < TOLERANCE_M,
            step.name + ": joined parts do not shorten the boom, " + boom + " m"));
    } else {
        this.checks.push(t_true(boom < BOOM_M - 5.0 && boom > 2.0,
            step.name + ": a separate wall shortens the boom, " + boom + " m"));
    }
    this.checks.push(t_true(screen != (), step.name + ": the Lander stays in view"));
    if this.eyes.len() > 0 {
        let turned = separation(eye, this.eyes[this.eyes.len() - 1]);
        this.checks.push(t_true(turned > 5.0, step.name + ": SetCameraFollow moves the camera, " + turned + " m"));
    }
    this.eyes.push(eye);
    if this.step + 1 == steps().len() { this.finish(""); return; }
    this.aim(this.step + 1);
}
