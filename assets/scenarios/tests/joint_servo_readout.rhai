// Which part of a held joint's error is the solver's, and which is the
// readout's?
//
// The chains of `pendulum_reference` (1, 2 and 7 horizontal links of 0.25 m and
// 1 kg, held at zero by an angular spring in every joint) sag under lunar
// gravity along -Y until they hang still. Four numbers are compared at every
// joint:
//
// * the gravity moment, from nothing but the body poses: the sum of m g times
//   the lever arm of every link further out;
// * `gravity_effort` of `QueryArticulation` and the `gravity_torque` port,
//   which read the poses and never the solver;
// * the `torque` port: the effort the solver reports for the drive;
// * the spring law, stiffness times the measured angle: what the drive's
//   parameters ask for at that angle.
//
// A chain at rest carries exactly its gravity moment. A difference between that
// and one of the readouts is a readout error. A difference between that and the
// spring law is the solver's: the drive is softer than its stiffness says.
//
// The bodies are kept awake. An island falls asleep below a speed limit, also at
// the turning point of a swing, and a chain caught there keeps the angle and the
// torque of a moment in which it was not in balance.
//
// Every number is printed as SERVO_READOUT. The verdict covers the readouts, not
// the softness of the drive. Negative cases: the torque of a chain that still
// swings does not match its gravity moment, the moment of the authored straight
// chain does not match the sagged one, and a released joint reports no torque
// while gravity still loads it.
const TEST_KIND = "headless";
const G = 1.62;
const HALF_LINK = 0.125;
const SWING_S = 1.0;
const RELEASE_S = 0.2;
const STILL_MPS = 5e-3;
const TOLERANCE = 0.01;

fn chain_sizes() { [1, 2, 7] }

// The long chain at 8 substeps is lightly damped and swings for over a minute.
fn rounds() { [#{ substeps: 64, settle_s: 30.0 }, #{ substeps: 8, settle_s: 90.0 }] }

fn chain(n) {
    let base = "/World/Chain" + n;
    let bodies = [];
    let joints = [];
    for i in 0..n {
        bodies.push(find_path(base + "Link" + i));
        joints.push(find_path(base + "Joint" + i));
    }
    #{ n: n, bodies: bodies, joints: joints }
}

fn simulation_dependencies(me, ctx) {
    let parts = [];
    for n in chain_sizes() {
        let c = chain(n);
        parts += c.bodies;
        parts += c.joints;
    }
    #{ modelica_entities: [], entity_reads: parts, entity_writes: parts,
       query_reads: ["QueryArticulation", "QueryPhysicsState"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.original = physics_substeps();
    this.chains = chain_sizes().map(|n| chain(n));
    for c in this.chains {
        for body in c.bodies {
            for part in ["linear", "angular"] {
                if set(body, "SleepThreshold." + part, -1.0) != true { throw "sleeping was not switched off"; }
            }
        }
    }
    this.sag = #{};
    this.round = -1;
    this.since = 0.0;
    this.phase = "next";
}

fn finish() {
    this.phase = "done";
    if !set_physics_substeps(this.original) { throw "solver profile restoration failed"; }
    report_verdict(this.checks, "JOINT SERVO READOUT", "JOINT_SERVO_READOUT");
}

// The gravity moment at each joint, where `lever(i, j)` is the horizontal
// distance from joint i to the centre of link j.
fn moments(n, lever) {
    let out = [];
    for i in 0..n {
        let sum = 0.0;
        for j in i..n { sum += G * lever.call(i, j); }
        out.push(sum);
    }
    out
}

// The largest relative difference over the joints.
fn worst(got, want) {
    let most = 0.0;
    for i in 0..got.len() { most = max(most, abs(got[i] - want[i]) / abs(want[i])); }
    most
}

fn sample(c) {
    let positions = [];
    let anchors = [];
    let angles = [];
    let torque = [];
    let gravity_port = [];
    let law = [];
    let speed = 0.0;
    let sleeping = false;
    let turned = 0.0;
    let angle_error = 0.0;
    for i in 0..c.n {
        let body = c.bodies[i];
        let state = query("QueryPhysicsState", #{ id: body });
        if abs(state.mass_kg - 1.0) > 1e-6 { throw "unexpected link mass " + state.mass_kg; }
        speed = max(speed, vlen(state.linear_velocity_mps));
        sleeping = sleeping || state.sleeping;
        let along = qrot(world_rotation_quat(body), vec3(1.0, 0.0, 0.0));
        let pitch = atan(along.y, along.x);
        let position = world_pos3(body);
        positions.push(position.x);
        anchors.push(position.x - HALF_LINK * along.x);
        let angle = get(c.joints[i], "angle");
        angle_error = max(angle_error, abs(angle - (pitch - turned)));
        turned = pitch;
        angles.push(angle);
        torque.push(get(c.joints[i], "torque"));
        gravity_port.push(-get(c.joints[i], "gravity_torque"));
        law.push(-joint_drive(c.joints[i]).stiffness * angle);
    }
    let arm = query("QueryArticulation", #{ id: c.bodies[c.n - 1] });
    if arm.ok == false { throw "QueryArticulation refused the chain: " + arm; }
    #{ moment: moments(c.n, |i, j| positions[j] - anchors[i]),
       query: arm.gravity_effort.map(|effort| -effort),
       gravity_port: gravity_port, torque: torque, law: law, angles: angles,
       angle_error: angle_error, speed: speed, sleeping: sleeping }
}

fn judge(c, substeps) {
    let s = sample(c);
    let label = c.n + " links at " + substeps + " substeps: ";
    let gravity_query = worst(s.query, s.moment);
    let gravity_port = worst(s.gravity_port, s.moment);
    let torque = worst(s.torque, s.moment);
    print("SERVO_READOUT " + #{ links: c.n, substeps: substeps, gravity_moment_Nm: s.moment,
        query_Nm: s.query, torque_port_Nm: s.torque, spring_law_Nm: s.law, angle_rad: s.angles,
        query_error: gravity_query, gravity_port_error: gravity_port, torque_port_error: torque,
        spring_law_over_moment: s.law[0] / s.moment[0], speed_mps: s.speed });
    this.sag["" + c.n + "/" + substeps] = -s.angles[0];
    this.checks.push(t_true(!s.sleeping && s.speed < STILL_MPS,
        label + "the chain is awake and hangs still: " + s.speed + " m/s"));
    this.checks.push(t_true(s.angle_error < 1e-3,
        label + "the angle ports agree with the body rotations: " + s.angle_error + " rad"));
    this.checks.push(t_true(gravity_query < TOLERANCE,
        label + "QueryArticulation reads the gravity moment of the poses: relative error " + gravity_query));
    this.checks.push(t_true(gravity_port < TOLERANCE,
        label + "the gravity_torque ports read the same moment: relative error " + gravity_port));
    this.checks.push(t_true(torque < TOLERANCE,
        label + "the torque ports read the moment the joints carry: relative error " + torque));
    if c.n == 7 {
        let straight = worst(moments(c.n, |i, j| (2 * (j - i) + 1).to_float() * HALF_LINK), s.moment);
        this.checks.push(t_true(straight > TOLERANCE,
            label + "the moment of the authored straight chain is told apart: relative difference " + straight));
    }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let now = clock_snapshot().physics_elapsed_s;
    let elapsed = now - this.since;
    if this.phase == "next" {
        this.round += 1;
        if !set_physics_substeps(rounds()[this.round].substeps) { throw "solver profile rejected"; }
        this.since = now;
        this.phase = if this.round == 0 { "swing" } else { "settle" };
        return;
    }
    if this.phase == "swing" {
        if elapsed < SWING_S { return; }
        let s = sample(this.chains[2]);
        this.checks.push(t_true(s.speed > STILL_MPS && worst(s.torque, s.moment) > TOLERANCE,
            "a chain that still swings is not in balance: " + s.speed + " m/s, relative difference " + worst(s.torque, s.moment)));
        this.phase = "settle";
        return;
    }
    if this.phase == "settle" {
        let round = rounds()[this.round];
        if elapsed < round.settle_s { return; }
        for c in this.chains { this.judge(c, round.substeps); }
        if this.round + 1 < rounds().len() { this.phase = "next"; return; }
        for n in chain_sizes() {
            this.checks.push(t_true(this.sag[n + "/64"] < this.sag[n + "/8"] + 1e-3,
                n + " links: more substeps do not soften the drive: " + this.sag[n + "/64"] + " and " + this.sag[n + "/8"] + " rad"));
        }
        if !set_joint_drive(this.chains[0].joints[0], 0.0, 0.0, 0.0) { throw "drive release rejected"; }
        this.since = now;
        this.phase = "released";
        return;
    }
    if elapsed < RELEASE_S { return; }
    let s = sample(this.chains[0]);
    this.checks.push(t_true(abs(s.torque[0]) < 1e-6 && s.query[0] > 0.1 && s.speed > 0.05,
        "a released joint reports no torque while gravity still loads it: " + s.torque[0] + " and " + s.query[0] + " N m"));
    this.finish();
}
