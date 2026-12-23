// Horizontal, frictionless 0.25 m links with centered unit masses.
// The world pin is on the Z axis. Gravity acts along -Y.
const TEST_KIND = "headless";
const G = 1.62;
const LENGTH = 0.25;

fn chain(n) {
    let bodies = [];
    let joints = [];
    for i in 0..n {
        let base = "/World/Chain" + n;
        bodies.push(find_path(base + "Link" + i));
        joints.push(find_path(base + "Joint" + i));
    }
    #{n: n, bodies: bodies, joints: joints}
}

fn simulation_dependencies(me, ctx) {
    let reads = [me];
    let writes = [];
    for n in [1, 2, 7] {
        let c = chain(n);
        reads += c.bodies;
        reads += c.joints;
        writes += c.joints;
    }
    #{modelica_entities: [], entity_reads: reads, entity_writes: writes,
      query_reads: ["QueryPhysicsState"], required_inputs: []}
}

fn on_start(me, ctx) {
    let count = param(me, "substeps");
    if count != 8.0 && count != 64.0 { throw "expected an 8 or 64 substep fixture"; }
    this.original = physics_substeps();
    this.count = count.to_int();
    if !set_physics_substeps(this.count) { throw "solver profile rejected"; }
    this.rigs = [chain(1), chain(2), chain(7)];
    this.checks = [];
    this.phase = "hold";
    this.peak = [0.0, 0.0, 0.0];
    this.hold = [];
    this.initial = [];
    this.previous = [];
    this.impulse = [0.0, 0.0, 0.0];
}

fn square_sum(v) {
    v[0]*v[0] + v[1]*v[1] + v[2]*v[2]
}

// Use the measured horizontal moment arms. The loaded chain is not straight.
// With isotropic inertia the rotational term is independent of body attitude.
fn sample(c) {
    let weight_moment = 0.0;
    let energy = 0.0;
    let momentum = 0.0;
    let speed = 0.0;
    let sleeping = true;
    let x = 0.0;
    let y = 0.0;
    let theta = 0.0;
    for i in 0..c.n {
        let id = c.bodies[i];
        let b = query("QueryPhysicsState", #{id: id});
        let p = world_pos(id);
        // Check each anchor so a detached, freely falling mass cannot pass
        // the global momentum and energy balances.
        theta += get(c.joints[i], "angle");
        let dx = 0.5 * LENGTH * cos(theta);
        let dy = 0.5 * LENGTH * sin(theta);
        if abs(p[0] - dx - x) > 0.001 || abs(p[1] - dy - y) > 0.001
            || abs(p[2] - c.n.to_float()) > 0.001 {
            throw "N=" + c.n + " anchor mismatch at link " + i;
        }
        x = p[0] + dx;
        y = p[1] + dy;
        let m = b.mass_kg;
        let inertia = b.inertia_principal_kgm2;
        if square_sum(b.center_of_mass_m) > 1e-12
            || abs(m - 1.0) > 1e-6 || abs(inertia[0] - 0.01) > 1e-7
            || inertia[0] != inertia[1] || inertia[1] != inertia[2] {
            throw "unexpected pendulum mass properties";
        }
        sleeping = sleeping && b.sleeping;
        let v = b.linear_velocity_mps;
        momentum += m * (p[0] * v[1] - p[1] * v[0]) + inertia[2] * b.angular_velocity_radps[2];
        let v2 = square_sum(v);
        let w2 = square_sum(b.angular_velocity_radps);
        speed = max(speed, sqrt(v2));
        weight_moment += m * G * p[0];
        energy += m * G * p[1] + 0.5 * (m * v2 + inertia[0] * w2);
    }
    let hinge = c.joints[0];
    let torque = get(hinge, "torque");
    let angle = get(hinge, "angle");
    if !momentum.is_finite() || !energy.is_finite() || !weight_moment.is_finite()
        || !angle.is_finite() || !torque.is_finite() { throw "non-finite pendulum state"; }
    #{moment: weight_moment, energy: energy, momentum: momentum,
      speed: speed, sleeping: sleeping, torque: torque, sag: -angle}
}

// Report the static residuals separately from the free-swing conservation
// tests. A sleeping island may retain velocity and drive telemetry.
fn balances(s) {
    abs(s.torque - s.moment) < 0.05 * abs(s.moment)
}

fn check_hold(c, s, count) {
    let drive = joint_drive(c.joints[0]);
    let k = drive.stiffness;
    if !drive.angular || !drive.max_effort.is_infinite() || !k.is_finite() || k <= 0.0
        || drive.target_position != 0.0 || drive.target_velocity != 0.0 {
        throw "expected an unlimited zero-target angular spring";
    }
    let expected = s.moment / k;
    let label = "N=" + c.n;
    let sag_matches = abs(s.sag - expected) < 0.05 * expected;
    print("PENDULUM_HOLD " + #{links: c.n, substeps: count, gravity_Nm: s.moment,
        reaction_Nm: s.torque, torque_error_Nm: s.torque - s.moment,
        sag_rad: s.sag, equilibrium_rad: expected, sag_error_rad: s.sag - expected,
        torque_within_5pct: balances(s), sag_within_5pct: sag_matches,
        sleeping: s.sleeping, max_speed_mps: s.speed});
    let checks = [
        t_true(s.moment > 0.0 && s.torque > 0.0 && s.sag > 0.0 && s.sag < PI()/2.0,
            label + " gravity loads the spring and the drive resists")
    ];
    if c.n == 1 {
        checks.push(t_true(balances(s), "single pendulum supports its weight within 5%"));
        if count == 64 {
            checks.push(t_true(sag_matches, "single pendulum high-resolution sag within 5%"));
        }
    }
    checks
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let clock = clock_snapshot();
    let now = clock.physics_elapsed_s;
    if now < 24.0 { return; }
    if physics_substeps() != this.count ||
        abs(clock.physics_substep_dt_s * this.count.to_float() - clock.physics_dt_s) > 1e-6 {
        throw "unexpected completed physics clock";
    }
    if this.phase == "hold" {
        for i in 0..this.rigs.len() {
            let c = this.rigs[i];
            let s = sample(c);
            if this.hold.len() == i { this.hold.push(s); }
            let start = this.hold[i];
            if abs(s.sag - start.sag) > 1e-4 || abs(s.moment - start.moment) > 1e-4 {
                throw "N=" + c.n + " root angle or gravity moment still changing";
            }
            if now < 25.0 { continue; }
            this.checks += check_hold(c, s, this.count);
            this.initial.push(s);
            this.previous.push(s.moment);
            for joint in c.joints {
                if !set_joint_drive(joint, 0.0, 0.0, 0.0) { throw "drive release rejected"; }
            }
        }
        if now < 25.0 { return; }
        this.release = now;
        this.previous_s = now;
        this.phase = "free";
        return;
    }
    let elapsed = now - this.release;
    let dt = now - this.previous_s;
    for i in 0..this.rigs.len() {
        let c = this.rigs[i];
        let s = sample(c);
        let start = this.initial[i];
        // About the world pin only gravity contributes external Z torque.
        this.impulse[i] += 0.5 * (this.previous[i] + s.moment) * dt;
        this.previous[i] = s.moment;
        // Initial height is arbitrary. Scale the conservation residual by
        // the potential drop from horizontal to vertical, m g L n^2 / 2.
        let scale = 0.5 * G * LENGTH * (c.n * c.n).to_float();
        this.peak[i] = max(this.peak[i], abs(s.energy - start.energy) / scale);
        if elapsed >= 0.5 {
            let impulse = this.impulse[i];
            let change = s.momentum - start.momentum;
            print("PENDULUM_FREE " + #{links: c.n, substeps: this.count,
                initial_J: start.energy, final_J: s.energy, peak_relative_drift: this.peak[i],
                gravity_impulse_Nms: -impulse, momentum_change_Nms: change,
                speed_mps: s.speed, reaction_Nm: s.torque});
            this.checks.push(t_true(!s.sleeping && s.speed > 0.05 && abs(s.torque) < 1e-6
                && s.moment > 0.1 * scale && !balances(s),
                "N=" + c.n + " unpowered chain cannot support its load"));
            this.checks.push(t_true(impulse > 0.0 && abs(change + impulse) < 0.02 * impulse,
                "N=" + c.n + " angular momentum follows gravity impulse within 2%"));
            this.checks.push(t_true(this.peak[i] < 0.02,
                "N=" + c.n + " undriven mechanical energy stays within 2% of the drop"));
        }
    }
    this.previous_s = now;
    if elapsed < 0.5 { return; }
    this.phase = "done";
    if !set_physics_substeps(this.original) { throw "solver profile restoration failed"; }
    report_verdict(this.checks, "Pendulum reference", "PENDULUM_REFERENCE");
}
