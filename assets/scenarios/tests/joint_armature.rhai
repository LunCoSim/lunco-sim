// Does an authored `physxJoint:armature` add rotor inertia to its hinge?
//
// Two unit-inertia spheres spin up from rest on world-anchored hinges under the
// same velocity drive: target w = 1 rad/s, damping d = 2 N m s/rad. With inertia
// I about the axis, the speed is w (1 - exp(-d t / I)). The plain hinge has
// I = 1; the geared hinge carries a 1 kg m^2 armature, so it responds as I = 2.
// Both start together, so at any instant 1 - w_geared = sqrt(1 - w_plain).
//
// Negative cases: lint names the lint-only joints whose armature is negative or
// authored on a prismatic joint. `joint_armature_invalid` proves the runtime
// rejects a live hinge with a negative armature.
const TEST_KIND = "headless";
const ROOT = "/JointArmature";
const DAMPING = 2.0;
const SAMPLES = 90;
const TOLERANCE = 0.02;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [],
      entity_reads: [find_path(ROOT + "/PlainHinge"), find_path(ROOT + "/GearedHinge")],
      entity_writes: [],
      query_reads: ["GetDiagnostics"],
      required_inputs: []}
}

fn on_start(me, ctx) {
    this.plain = find_path(ROOT + "/PlainHinge");
    this.geared = find_path(ROOT + "/GearedHinge");
    this.samples = [];
    this.phase = "sample";
    this.lint_tick = 0;
    this.checks = [];
}

fn require(ok, message) {
    this.checks.push(t_true(ok, message));
}

// Decay rate of 1 - w between two samples: d / I for a velocity drive.
fn decay_rate(s1, s2, key) {
    ln((1.0 - s1[key]) / (1.0 - s2[key])) / (s2.t - s1.t)
}

fn check_response(samples) {
    let first = ();
    for s in samples {
        if first == () && s.plain >= 0.2 { first = s; }
    }
    this.require(first != (), "the plain hinge spins up under its drive");
    let last = samples[samples.len() - 1];
    this.require(last.t - first.t > 0.5, `the response is sampled over ${last.t - first.t} s`);
    let plain_rate = decay_rate(first, last, "plain");
    let geared_rate = decay_rate(first, last, "geared");
    this.require(abs(plain_rate - DAMPING / 1.0) <= TOLERANCE * DAMPING,
        `the plain hinge approaches its target at d / I = 2 per second: ${plain_rate}`);
    this.require(abs(geared_rate - DAMPING / 2.0) <= TOLERANCE * DAMPING,
        `the geared hinge approaches it at d / (I + armature) = 1 per second: ${geared_rate}`);
    this.require(abs((1.0 - last.geared) - sqrt(1.0 - last.plain)) <= 0.01,
        `both started together: 1 - w_geared ${1.0 - last.geared} = sqrt(1 - w_plain) ${sqrt(1.0 - last.plain)}`);
}

fn check_lint(report) {
    let negative = false;
    let slider = false;
    let geared = false;
    for finding in report.diagnostics {
        if finding.code != "joint-armature-invalid" { continue; }
        if finding.subject == ROOT + "/NegativeArmature" { negative = true; }
        if finding.subject == ROOT + "/SliderArmature" { slider = true; }
        if finding.subject == ROOT + "/GearedHinge" { geared = true; }
    }
    this.require(negative, "lint reports a negative armature");
    this.require(slider, "lint reports an armature on a prismatic joint");
    this.require(!geared, "lint accepts the geared hinge's armature");
}

fn on_tick(me, ctx) {
    if this.phase == "sample" {
        let c = clock_snapshot();
        this.samples.push(#{t: c.physics_elapsed_s,
            plain: get(this.plain, "angular_velocity"),
            geared: get(this.geared, "angular_velocity")});
        if this.samples.len() >= SAMPLES {
            this.check_response(this.samples);
            cmd("RunLint", #{});
            this.lint_tick = sim_tick();
            this.phase = "lint";
        }
        return;
    }
    if this.phase == "lint" {
        if sim_tick() == this.lint_tick { return; }
        let report = query("GetDiagnostics", #{scope: "loaded_stages"});
        if report.available != true || report.complete != true {
            if sim_tick() - this.lint_tick > 120 { throw("joint lint did not complete"); }
            return;
        }
        this.check_lint(report);
        this.phase = "done";
        report_verdict(this.checks, "JOINT ARMATURE", "JOINT_ARMATURE");
    }
}
