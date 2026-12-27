import "lunco://scripting/tools/asset_preflight" as preflight;

// The motor acts on its axle as a damper that answers an old speed, so an axle
// inertia below a minimum is unstable. The fixture is the shipped skid rover
// twice, on raycast and on jointed wheels. Its drivetrain (0.9 N m at 2400 rad/s,
// 200:1, 85 %) gives c*dt = 0.2941 kg m^2 at 60 steps per second: the stable
// minimum on a raycast wheel, and 0.2941 / 0.618 = 0.476 on a jointed one.
const FIXTURE = "lunco://scenes/fixtures/axle_inertia_too_small.usda";
const RULE = "axle-inertia-too-small";
// The query prepares off the simulation thread. A headless run is not paced to
// real time and its `clock_snapshot()` counts simulated time only, so the wait is
// bounded with `timestamp()`.
const PREFLIGHT_WALL_S = 60.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ValidateAsset"], required_inputs: [] }
}

fn findings_of(report, rule) {
    if report == () { return []; }
    report.findings.filter(|f| f.rule == rule)
}

/// The finding of the rule under test that names `subject`, or `()`.
fn finding_at(findings, subject) {
    for finding in findings { if finding.subject == subject { return finding; } }
    ()
}

fn on_start(me, ctx) {
    this.done = false;
    this.started = timestamp();
    this.preflight = preflight::create([FIXTURE]);
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.preflight = preflight::advance(this.preflight);
    if this.preflight.error != () || this.started.elapsed > PREFLIGHT_WALL_S {
        this.done = true;
        report_verdict([if this.preflight.error != () { this.preflight.error } else { "preflight preparation timed out" }],
            "AXLE INERTIA LINT", "AXLE_INERTIA_LINT");
        return;
    }
    if !this.preflight.done { return; }

    this.done = true;
    let findings = findings_of(this.preflight.reports[FIXTURE], RULE);
    let subjects = findings.map(|f| f.subject);
    let raycast_light = finding_at(findings, "/LightAxles/Raycast/Suspension_FL/Wheel_FL");
    let raycast_ringing = finding_at(findings, "/LightAxles/Raycast/Suspension_FR/Wheel_FR");
    let jointed_light = finding_at(findings, "/LightAxles/Jointed/Suspension_FL/Wheel_FL");
    let jointed_ringing = finding_at(findings, "/LightAxles/Jointed/Suspension_FR/Wheel_FR");
    report_verdict([
        t_true(raycast_light != () && raycast_light.severity == "warning"
            && raycast_light.message.contains("inertia of 0.2 kg m^2")
            && raycast_light.message.contains("above 0.2942 kg m^2 to be stable"),
            "an unstable raycast axle is a warning naming its inertia and the minimum: " + raycast_light),
        t_true(raycast_ringing != () && raycast_ringing.severity == "info",
            "a stable raycast axle that rings is information: " + raycast_ringing),
        t_true(jointed_light != () && jointed_light.severity == "warning"
            && jointed_light.message.contains("above 0.476 kg m^2 to be stable"),
            "the same inertia is unstable on a jointed wheel: " + jointed_light),
        t_true(jointed_ringing != () && jointed_ringing.severity == "info",
            "a stable jointed axle that rings is information: " + jointed_ringing),
        t_true(findings.len() == 4,
            "the shipped axle inertia of the rear wheels is not reported: " + subjects),
    ], "AXLE INERTIA LINT", "AXLE_INERTIA_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["axle inertia lint stopped before validation"],
            "AXLE INERTIA LINT", "AXLE_INERTIA_LINT");
    }
}
