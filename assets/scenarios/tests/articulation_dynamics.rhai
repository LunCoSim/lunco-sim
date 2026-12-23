// Do the arm queries and gravity ports match the analytic values?
//
// A two-link arm swings under lunar gravity, g = 1.62 m/s^2, in the XY plane.
// The links are 2 m and 1 m long with their centres of mass halfway, masses 3
// and 2 kg and inertia 0.3 kg m^2; the elbow carries a 0.25 kg m^2 armature.
// Every expected value comes from the double-pendulum equations at the angles
// that the joints measure in the same tick. A 2 kg carriage on a vertical
// slider has a gravity force of -2 g, and a Modelica model receives the
// shoulder's gravity torque through a connection.
//
// Negative cases: a free body, a closed four-bar loop, a base that is not
// joined to the arm, the arm's own ground, and a malformed point are refused
// with their reason, and a joint in the loop has no gravity sample.
const TEST_KIND = "headless";
const ROOT = "/World";
const G = 1.62;
const M1 = 3.0;
const M2 = 2.0;
const L1 = 2.0;
const L2 = 1.0;
const INERTIA = 0.3;
const ARMATURE = 0.25;
// The solver holds the hinges to well under a millimetre.
const TOLERANCE = 0.01;
const SAMPLE_TICK = 30;

fn names() {
    ["Upper", "Lower", "Shoulder", "Elbow", "Carriage", "Rail", "Free", "LoopA", "LoopHinge", "Hold"]
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [],
       entity_reads: names().map(|name| find_path(ROOT + "/" + name)),
       entity_writes: [], query_reads: ["QueryArticulation"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ids = #{};
    for name in names() { this.ids[name] = find_path(ROOT + "/" + name); }
    this.tick = 0;
    this.checks = [];
}

fn near(got, want, what) {
    this.checks.push(t_true(abs(got - want) <= TOLERANCE, what + ": " + got + ", analytic " + want));
}

fn refused(params, reason) {
    let answer = query("QueryArticulation", params);
    this.checks.push(t_true(answer.ok == false && answer.to_string().contains(reason),
        "refused because " + reason + ": " + answer));
}

fn on_tick(me, ctx) {
    this.tick += 1;
    if this.tick != SAMPLE_TICK { return; }
    let q1 = get(this.ids.Shoulder, "angle");
    let q2 = get(this.ids.Elbow, "angle");
    let arm = query("QueryArticulation", #{ id: this.ids.Lower, point: [0.5, 0.0, 0.0] });
    this.checks.push(t_true(abs(q1) > 0.05, "the arm has swung, so the pose is not the authored one: " + q1));
    this.checks.push(t_true(arm.joints.len() == 2 && arm.joints[0].path == ROOT + "/Shoulder"
        && arm.joints[1].path == ROOT + "/Elbow" && arm.joints[0].motion == "revolute",
        "joints run from the base outwards: " + arm.joints));

    let end = q1 + q2;
    this.near(arm.jacobian[0][0], -L1 * sin(q1) - L2 * sin(end), "tip x per shoulder rate");
    this.near(arm.jacobian[1][0], L1 * cos(q1) + L2 * cos(end), "tip y per shoulder rate");
    this.near(arm.jacobian[0][1], -L2 * sin(end), "tip x per elbow rate");
    this.near(arm.jacobian[1][1], L2 * cos(end), "tip y per elbow rate");
    this.near(arm.jacobian[5][1], 1.0, "tip turn per elbow rate");

    let m22 = M2 * 0.25 + INERTIA;
    let coupling = M2 * L1 * 0.5 * cos(q2);
    this.near(arm.mass_matrix[0][0], M1 + INERTIA + m22 + M2 * L1 * L1 + 2.0 * coupling, "shoulder inertia");
    this.near(arm.mass_matrix[0][1], m22 + coupling, "coupling inertia");
    this.near(arm.mass_matrix[1][0], arm.mass_matrix[0][1], "symmetry");
    this.near(arm.mass_matrix[1][1], m22 + ARMATURE, "elbow inertia with armature");

    let elbow = -M2 * G * 0.5 * cos(end);
    let shoulder = elbow - (M1 + M2 * L1) * G * cos(q1);
    this.near(arm.gravity_effort[0], shoulder, "shoulder gravity torque");
    this.near(arm.gravity_effort[1], elbow, "elbow gravity torque");
    this.near(get(this.ids.Shoulder, "gravity_torque"), shoulder, "shoulder port");
    this.near(get(this.ids.Elbow, "gravity_torque"), elbow, "elbow port");
    this.near(get(this.ids.Rail, "gravity_force"), -2.0 * G, "slider port");
    // The model holds the value of an earlier step of a slowly turning arm.
    let model = get(this.ids.Hold, "y");
    this.checks.push(t_true(model != () && abs(model - shoulder) < 0.5,
        "Modelica receives the shoulder torque: " + model + ", now " + shoulder));

    let held = query("QueryArticulation", #{ id: this.ids.Lower, base: this.ids.Upper });
    this.checks.push(t_true(held.joints.len() == 1 && held.joints[0].path == ROOT + "/Elbow",
        "a named base ends the chain: " + held.joints));

    this.refused(#{ id: this.ids.Free }, "no static or kinematic body");
    this.refused(#{ id: this.ids.LoopA }, "closed loop");
    this.refused(#{ id: this.ids.Lower, base: this.ids.Free }, "not joined");
    this.refused(#{ id: this.ids.Lower, base: this.ids.Lower }, "dynamic body");
    this.refused(#{ id: this.ids.Lower, point: [1.0, 2.0] }, "three finite numbers");
    let loop_torque = get(this.ids.LoopHinge, "gravity_torque");
    this.checks.push(t_true(loop_torque == (), "a joint in a loop has no gravity sample: " + loop_torque));
    report_verdict(this.checks, "ARTICULATION DYNAMICS", "ARTICULATION_DYNAMICS");
}
