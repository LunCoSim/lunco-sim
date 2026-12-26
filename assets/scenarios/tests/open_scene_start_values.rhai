// A scene opened from the end state of another one continues that state.
//
// The first scene flies a free body and integrates a level. It asks for the
// second scene with values that cannot be used, which must leave it running,
// and then with its own end state. The second scene holds the same vehicle, but
// under a turned and moved carrier and with other authored values. It checks
// what it started from after the opening, after a restart, after a runtime
// reset, after another opening with other values, and after an opening without
// any.
//
// The body turns freely about a principal axis with no gravity, so its path
// from the start values is known exactly at every step.
const TEST_KIND = "headless";

fn state() { "/World/State" }
fn body() { if find_path("/World/Carrier/Ship") >= 0 { "/World/Carrier/Ship" } else { "/World/Ship" } }
fn value(name) { get(find_path(state()), name) }

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [find_path(state())], entity_reads: [find_path(body())], entity_writes: [],
       query_reads: ["ReadActiveTwinContract"], required_inputs: [] }
}

fn vector(names) {
    let id = find_path(body());
    let out = [];
    for name in names { out.push(get(id, name)); }
    out
}

fn moving() { #{
    position: vec3_array(world_pose(find_path(body())).pos),
    rotation: quat_array(world_pose(find_path(body())).rot),
    velocity: vector(["velocity_x", "velocity_y", "velocity_z"]),
    rate: vector(["angvel_x", "angvel_y", "angvel_z"]),
} }

fn wanted(prefix, axes) {
    let out = [];
    for axis in axes { out.push(value("expected_" + prefix + axis)); }
    out
}

fn sub3(a, b) { [a[0] - b[0], a[1] - b[1], a[2] - b[2]] }
fn dot3(a, b) { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
fn size(a) { sqrt(dot3(a, a)) }

// How far `delta` is from a whole-number-free motion along `rate`: the part
// across the direction of motion, and the time that the part along it took.
fn along(delta, rate) {
    let speed = size(rate);
    let time = dot3(delta, rate) / (speed * speed);
    #{ time: time, off: size(sub3(delta, [rate[0] * time, rate[1] * time, rate[2] * time])) }
}

// Rotation vector from orientation `a` to orientation `b`.
fn turn(a, b) {
    let q = quat_array(quat_from(b) * quat_inverse(quat_from(a)));
    let s = if q[3] < 0.0 { -1.0 } else { 1.0 };
    let v = [q[0] * s, q[1] * s, q[2] * s];
    let sine = size(v);
    if sine < 1.0e-12 { return [0.0, 0.0, 0.0]; }
    let angle = 2.0 * atan(sine, q[3] * s);
    [v[0] * angle / sine, v[1] * angle / sine, v[2] * angle / sine]
}

fn opening(path, more) {
    let twin = query("ReadActiveTwinContract", #{});
    let request = #{ twin_id: twin.twin_id, relative_path: path };
    for key in more.keys() { request[key] = more[key]; }
    cmd("OpenTwinScene", request)
}

fn generation() { execution_context().generation.to_string() }

fn on_start(me, ctx) {
    this.ticks = 0;
    this.done = false;
    this.checks = [];
    this.refusals = [];
    this.asked = -1;
    subscribe("SCENE_START_VALUES_REFUSED");
}

fn on_event(me, evt, ctx) {
    if evt.name == "SCENE_START_VALUES_REFUSED" { this.refusals.push(evt.value.to_string()); }
}

fn fail(reason) {
    this.checks.push(t_true(false, reason));
    this.finish();
}

fn failed() {
    for check in this.checks { if check != "" { return true; } }
    false
}

fn finish() {
    this.done = true;
    report_verdict(this.checks, "OPEN SCENE START VALUES", "OPEN_SCENE_START_VALUES");
}

// The body's state together with the values that carry it to the next scene.
fn start_from(now, level, run) {
    // The run number goes as a plain attribute value, the rest as parameters.
    let s = [["level_start", level]];
    let axes = ["x", "y", "z", "w"];
    for i in 0..3 {
        s.push([axes[i], now.position[i]]);
        s.push(["v" + axes[i], now.velocity[i]]);
        s.push(["w" + axes[i], now.rate[i]]);
    }
    for i in 0..4 { s.push(["q" + axes[i], now.rotation[i]]); }
    #{
        start_bodies: [#{ path: "/World/Carrier/Ship", position: now.position, rotation: now.rotation,
            velocity: now.velocity, angular_velocity: now.rate }],
        start_parameters: [#{ path: state(), values: s }],
        start_attributes: [#{ path: state(), name: "parameters:run", value: run.to_int().to_string() }],
    }
}

fn refused_at_once() {
    let ship = "/World/Carrier/Ship";
    let nan = 0.0 / 0.0;
    [
        [#{ start_bodies: [#{ path: ship, velocity: [nan, 0.0, 0.0] }] }, "non-finite"],
        [#{ start_bodies: [#{ path: ship, rotation: [0.0, 0.0, 0.0, 2.0] }] }, "unit quaternion"],
        [#{ start_bodies: [#{ path: ship }] }, "no start value"],
        [#{ start_bodies: [#{ path: ship, position: [0.0, 0.0, 0.0] }, #{ path: ship, position: [1.0, 0.0, 0.0] }] }, "given twice"],
        [#{ start_parameters: [#{ path: state(), values: [["level_start", 1.0 / 0.0]] }] }, "non-finite"],
        [#{ start_attributes: [#{ path: state(), name: "parameters:run", value: "1" }, #{ path: state(), name: "parameters:run", value: "2" }] }, "given twice"],
        [#{ start_attributes: [#{ path: state(), value: "1" }] }, "names no attribute"],
    ]
}

fn refused_by_scene() {
    let ship = "/World/Carrier/Ship";
    [
        [#{ start_bodies: [#{ path: "/World/Ship", position: [0.0, 0.0, 0.0] }] }, "no prim `/World/Ship`"],
        [#{ start_bodies: [#{ path: "/World/Carrier", position: [0.0, 0.0, 0.0] }] }, "not a rigid body"],
        [#{ start_bodies: [#{ path: ship, velocity: [1.0e300, 0.0, 0.0] }] }, "too large"],
        [#{ start_parameters: [#{ path: state(), values: [["levle_start", 1.0]] }] }, "no parameter `levle_start`"],
        [#{ start_parameters: [#{ path: state(), values: [["run", 1.5]] }] }, "is `int` and cannot be 1.5"],
        [#{ start_parameters: [#{ path: ship, values: [["run", 1.0]] }] }, "not a program"],
        [#{ start_attributes: [#{ path: "/World/Nowhere", name: "parameters:run", value: "1" }] }, "no prim `/World/Nowhere`"],
        [#{ start_attributes: [#{ path: state(), name: "parameters:rnu", value: "1" }] }, "authors no attribute `parameters:rnu`"],
        [#{ start_attributes: [#{ path: state(), name: "parameters:run", value: "one" }] }, "is `int` and cannot be `one`"],
    ]
}

fn first_scene() {
    let cases = refused_by_scene();
    if this.asked < 0 {
        if this.ticks < 30 { return; }
        for bad in refused_at_once() {
            let answer = opening("second.usda", bad[0]);
            this.checks.push(t_true(answer != () && answer.ok != true && ("" + answer.error).contains(bad[1]),
                "refused at once because it is " + bad[1] + ": " + answer));
        }
        this.asked = 0;
        this.level = value("level");
    } else if this.refusals.len() < this.asked {
        return;
    } else if this.asked > 0 {
        let bad = cases[this.asked - 1];
        this.checks.push(t_true(this.refusals[this.asked - 1].contains(bad[1]),
            "refused by the scene with `" + bad[1] + "`: " + this.refusals[this.asked - 1]));
    }
    if this.asked < cases.len() {
        let answer = opening("second.usda", cases[this.asked][0]);
        this.checks.push(t_true(answer != () && answer.ok == true, "the scene has to be read to judge it: " + answer));
        this.asked += 1;
        return;
    }
    this.checks.push(t_true(generation() == "1" && value("level") > this.level,
        "the first scene is still running after every refusal"));
    let now = moving();
    this.checks.push(t_true(size(now.position) > 5.0 && size(now.velocity) > 1.0 && size(now.rate) > 0.5,
        "the first scene ends in motion: " + now));
    if this.failed() { this.finish(); return; }
    let answer = opening("second.usda", start_from(now, value("level"), 2.0));
    if answer == () || answer.ok != true { this.fail("the end state was refused: " + answer); return; }
    this.done = true;
}

// The body must be on the path that leads out of the expected state.
fn compare() {
    let now = moving();
    let moved = along(sub3(now.position, wanted("", ["x", "y", "z"])), wanted("v", ["x", "y", "z"]));
    let turned = along(turn(wanted("q", ["x", "y", "z", "w"]), now.rotation), wanted("w", ["x", "y", "z"]));
    let run = " in generation " + generation();
    this.checks += [
        t_true(size(sub3(now.velocity, wanted("v", ["x", "y", "z"]))) < 1.0e-4,
            "the velocity is the requested one" + run + ": " + now.velocity),
        t_true(size(sub3(now.rate, wanted("w", ["x", "y", "z"]))) < 1.0e-4,
            "the angular velocity is the requested one" + run + ": " + now.rate),
        t_true(moved.off < 1.0e-3 && moved.time >= -1.0e-3 && moved.time < 1.0,
            "the body left from the requested position" + run + ": " + moved),
        t_true(turned.off < 1.0e-3 && abs(turned.time - moved.time) < 1.0e-2,
            "the body turned from the requested orientation" + run + ": " + turned),
        t_true(abs(value("level") - value("first_level") - 2.0 * moved.time) < 0.1,
            "the model integrates on from the requested value" + run + ": " + value("level")),
    ];
}

fn second_scene() {
    let g = generation();
    this.compare();
    let run = value("opened_by");
    let expected = if g == "2" || g == "3" || g == "4" { 2.0 } else if g == "5" { 4.0 } else { 0.0 };
    this.checks.push(t_true(run == expected, "generation " + g + " runs the values of opening " + expected + ": " + run));
    if this.failed() { this.finish(); return; }
    let answer = ();
    if g == "2" { answer = cmd("RestartScene", #{ reset_document: false }); }
    else if g == "3" { answer = cmd("ResetSceneRuntime", #{}); }
    else if g == "4" {
        let other = #{ position: [-7.0, 3.0, 11.0], rotation: [0.5, 0.5, 0.5, 0.5], velocity: [0.0, -4.0, 1.0], rate: [0.0, 1.0, 0.0] };
        answer = opening("second.usda", start_from(other, 40.0, 4.0));
    }
    else if g == "5" { answer = opening("second.usda", #{}); }
    else { this.finish(); return; }
    if answer == () || answer.ok != true { this.fail("generation " + g + " could not go on: " + answer); return; }
    this.done = true;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > 1500 { this.fail("timed out in generation " + generation() + " after " + this.asked + " requests"); return; }
    if this.ticks < 5 || value("level") == () { return; }
    if find_path("/World/Ship") >= 0 { this.first_scene(); } else { this.second_scene(); }
}
