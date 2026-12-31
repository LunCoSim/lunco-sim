// Camera shots of a mission as data: how each shot is framed, and when it is on.
//
//   import "lunco://scripting/lib/shot_list.rhai" as shots;
//
// VIEWS: a map from a shot's name to its framing. Lengths in metres, angles in
// radians, `t` in seconds since the cut.
//   camera      prim path of the camera (required)
//   eye_on      prim the camera goes with; without it, the origin given to `place`
//   eye         where it stands from there; `eye_rate` moves it, per second
//   orbit       instead of `eye`: #{ radius, angle, height } round `center`, with
//               `out`, `turn` and `rise` per second; angle 0 is towards +Z
//   look_on     prim it looks at; without it, the origin
//   look        the point from there; `look_rate` moves it, or it eases to
//               `look_to` within `look_in` seconds
//   look_share  0 looks at `look` from the origin, 1 at the prim `look_on`, a
//               number or one for each axis; `look_add` shifts the result
//   on_body     true: `eye` and `look` turn with the prims they belong to
//   lens        focal length the shot was laid out for (mm); with `camera_lens`
//               given to `place`, the camera stands nearer or farther to match
//   shake       #{ port: "/Prim.port", size }: trembles with the port's value
//   shaken_by   prim path of a model that says how the camera moves: a camera on
//               the ground LunCo.Acoustics.TripodShake, one with `on_body`
//               LunCo.Acoustics.HullVibration. Without its values it stands still
//
// CUTS: an array, the first that fits is on.
//   view        name in VIEWS (required)
//   steps       mission steps it is for (TIMELINE_STEP names); without it, any
//   from, to    seconds since the step began
//   when        conditions on ports, as in a timeline: [["/Prim.port", ">", 1.0]]

fn known_view_fields() {
    ["camera", "eye_on", "eye", "eye_rate", "orbit", "look_on", "look", "look_rate", "look_to", "look_in",
     "look_share", "look_add", "on_body", "lens", "shake", "shaken_by"]
}
fn known_cut_fields() { ["view", "steps", "from", "to", "when"] }

/// Every mistake in the two lists, as text. Call it once at the start.
fn problems(views, cuts) {
    let out = [];
    for name in views.keys() {
        let view = views[name];
        if type_of(view.camera) != "string" { out.push("view " + name + " has no camera"); }
        if (view.eye == ()) == (view.orbit == ()) { out.push("view " + name + " needs either eye or orbit"); }
        for key in view.keys() { if !(key in known_view_fields()) { out.push("view " + name + " has the unknown field " + key); } }
    }
    let at = 0;
    for cut in cuts {
        if !(cut.view in views.keys()) { out.push("cut " + at + " names no view: " + cut.view); }
        for key in cut.keys() { if !(key in known_cut_fields()) { out.push("cut " + at + " has the unknown field " + key); } }
        at += 1;
    }
    out
}

/// Name of the view that is on during `step`, `waited` seconds into it, or ().
fn choose(cuts, step, waited) {
    for cut in cuts {
        if cut.steps != () && !(step in cut.steps) { continue; }
        if cut.from != () && waited < cut.from { continue; }
        if cut.to != () && waited >= cut.to { continue; }
        if cut.when != () && !ports_hold(cut.when) { continue; }
        return cut.view;
    }
    ()
}

fn plus(a, b) { [a[0] + b[0], a[1] + b[1], a[2] + b[2]] }
fn moved(from, rate, t) { if rate == () { from } else { [from[0] + rate[0] * t, from[1] + rate[1] * t, from[2] + rate[2] * t] } }
fn turned(q, v) {
    let tx = 2.0 * (q[1]*v[2] - q[2]*v[1]); let ty = 2.0 * (q[2]*v[0] - q[0]*v[2]); let tz = 2.0 * (q[0]*v[1] - q[1]*v[0]);
    [v[0] + q[3]*tx + q[1]*tz - q[2]*ty, v[1] + q[3]*ty + q[2]*tx - q[0]*tz, v[2] + q[3]*tz + q[0]*ty - q[1]*tx]
}
fn mixed(a, b, share) {
    let s = if type_of(share) == "array" { share } else { [share, share, share] };
    [a[0] + (b[0] - a[0]) * s[0], a[1] + (b[1] - a[1]) * s[1], a[2] + (b[2] - a[2]) * s[2]]
}
fn smooth(x) { let c = if x < 0.0 { 0.0 } else if x > 1.0 { 1.0 } else { x }; c * c * (3.0 - 2.0 * c) }

/// Place and attitude of a body, or () while the scene does not have it.
fn body_pose(path) {
    let id = find_path(path);
    if id == () || id <= 0 { return (); }
    let record = read_ports(id, ["position_x", "position_y", "position_z", "quat_x", "quat_y", "quat_z", "quat_w"]);
    let v = #{};
    if record.ports != () { for p in record.ports { v[p.name] = p.value; } }
    if v.quat_w == () || v.position_x == () { return (); }
    #{ at: [v.position_x, v.position_y, v.position_z], turn: [v.quat_x, v.quat_y, v.quat_z, v.quat_w] }
}

/// Where the camera stands and what it looks at, `t` seconds after the cut: #{ eye, look },
/// or () while a prim it needs is missing. `now` drives the shake; `camera_lens` may be ().
fn place(view, t, now, origin, camera_lens) {
    let still = #{ at: origin, turn: [0.0, 0.0, 0.0, 1.0] };
    let from = if view.eye_on == () { still } else { body_pose(view.eye_on) };
    let to = if view.look_on == () { still } else { body_pose(view.look_on) };
    if from == () || to == () { return (); }

    let off = if view.orbit != () {
        let o = view.orbit;
        let r = o.radius + if o.out == () { 0.0 } else { o.out * t };
        let a = o.angle + if o.turn == () { 0.0 } else { o.turn * t };
        let h = o.height + if o.rise == () { 0.0 } else { o.rise * t };
        plus(if o.center == () { [0.0, 0.0, 0.0] } else { o.center }, [r * sin(a), h, r * cos(a)])
    } else { moved(view.eye, view.eye_rate, t) };
    let aim = moved(if view.look == () { [0.0, 0.0, 0.0] } else { view.look }, view.look_rate, t);
    if view.look_to != () { aim = mixed(aim, view.look_to, smooth(t / view.look_in)); }
    if view.on_body == true { off = turned(from.turn, off); aim = turned(to.turn, aim); }

    let eye = plus(from.at, off);
    let look = if view.look_share == () { plus(to.at, aim) } else { mixed(plus(origin, aim), to.at, view.look_share) };
    if view.look_add != () { look = plus(look, view.look_add); }
    if view.lens != () && camera_lens != () {
        let k = camera_lens / view.lens;
        eye = [look[0] + k * (eye[0] - look[0]), eye[1], look[2] + k * (eye[2] - look[2])];
    }
    if view.shake != () {
        let level = port_value(view.shake.port);
        let push = if level == () { 0.0 } else { view.shake.size * level };
        look = plus(look, [push * tremble(now, 0.0, 1.3), 0.0, push * tremble(now, 2.1, 4.4)]);
        eye = plus(eye, [0.03 * push * tremble(now, 1.0, 0.2), 0.03 * push * tremble(now, 3.0, 2.0), 0.0]);
    }
    if view.shaken_by != () { return shaken(eye, look, view.shaken_by, if view.on_body == true { from.turn } else { () }); }
    #{ eye: eye, look: look }
}

/// Eye and look moved as the model `path` says, in the axes of the body that turns with `turn`, or of a camera on the
/// ground when `turn` is (): shifts sideways and up, turns to the side and up.
fn shaken(eye, look, path, turn) {
    shaken_as(eye, look, port_map(find_path(path), ["shake_x_m", "shake_y_m", "shake_z_m", "turn_x_deg", "turn_y_deg", "turn_z_deg"]), turn)
}
/// The same with the model's values `v`.
fn shaken_as(eye, look, v, turn) {
    if v.shake_x_m == () || v.turn_x_deg == () { return #{ eye: eye, look: look }; }
    let part = |x| if x == () { 0.0 } else { x };
    let to = [look[0] - eye[0], look[1] - eye[1], look[2] - eye[2]];
    let turn_x = v.turn_x_deg / 57.29577951; let turn_y = part.call(v.turn_y_deg) / 57.29577951; let turn_z = part.call(v.turn_z_deg) / 57.29577951;
    let shift = [v.shake_x_m, v.shake_y_m, part.call(v.shake_z_m)]; let about = [turn_x, turn_y, turn_z];
    if turn != () { shift = turned(turn, shift); about = turned(turn, about); } else {
        // Level, to the camera's right.
        let flat = sqrt(to[0]*to[0] + to[2]*to[2]); if flat < 1.0e-6 { flat = 1.0e-6; }
        let right = [-to[2] / flat, 0.0, to[0] / flat];
        shift = [right[0] * v.shake_x_m, v.shake_y_m, right[2] * v.shake_x_m];
        about = [right[0] * turn_x, turn_y, right[2] * turn_x];
    }
    let swing = [about[1]*to[2] - about[2]*to[1], about[2]*to[0] - about[0]*to[2], about[0]*to[1] - about[1]*to[0]];
    #{ eye: plus(eye, shift), look: plus(plus(look, shift), swing) }
}
/// Three tones that do not repeat together, within -1 to 1: the same on every run.
fn tremble(now, a, b) { 0.45 * sin(71.0 * now + a) + 0.35 * sin(47.3 * now + b) + 0.3 * sin(29.1 * now + a + b) }

/// Point a camera prim, and keep it `above` metres off the ground. Gives the command's reply.
/// With `cut` the picture changes to the new place at once; say so on the first picture of a shot,
/// or the camera is seen flying there.
fn aim(camera, eye, look, above) { aim(camera, eye, look, above, false) }
fn aim(camera, eye, look, above, cut) {
    let floor = terrain_height(eye[0], eye[2]);
    if floor != () && eye[1] < floor + above { eye[1] = floor + above; }
    let dx = look[0] - eye[0]; let dy = look[1] - eye[1]; let dz = look[2] - eye[2];
    let yaw = atan(-dx, -dz) / 2.0; let pitch = atan(dy, sqrt(dx*dx + dz*dz)) / 2.0;
    cmd("TransformEntity", #{ entity_id: find_path(camera), translation: eye,
        rotation: [cos(yaw) * sin(pitch), sin(yaw) * cos(pitch), -sin(yaw) * sin(pitch), cos(yaw) * cos(pitch)], cut: cut })
}
