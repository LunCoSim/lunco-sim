// Lint gate over `scenes/tests/mass_without_collider_lint.usda`: UsdPhysics counts
// only enabled colliders toward a body's mass, so a massed part with no enabled
// collider beneath it is reported. A massed part with one, an explicit point
// mass, and a part under a body with its own total mass are not.
const ROOT = "/MassWithoutColliderLint/Body";
const UNHOUSED = ROOT + "/Unhoused";
const DISABLED = ROOT + "/Disabled";
const HOUSED = ROOT + "/Housed";
const POINT_MASS = ROOT + "/PointMass";
const BUDGETED = "/MassWithoutColliderLint/Overridden/Budgeted";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false; this.elapsed = 0.0; this.checks = []; this.findings = [];
    subscribe("TASK_FAILED");
}

fn run_lint(me) { cmd("RunLint", #{ domain: "usd" }); }

fn report_complete(me) {
    let report = query("GetDiagnostics", #{ scope: "loaded_stages" });
    if report == () || !report.complete { return false; }
    this.findings = [];
    for diagnostic in report.diagnostics {
        if diagnostic.code == "mass-without-collider" { this.findings.push(diagnostic); }
    }
    true
}

fn reported(findings, subject) {
    for finding in findings { if finding.subject == subject { return finding; } }
    ()
}

fn verify(me) {
    let unhoused = reported(this.findings, UNHOUSED);
    let disabled = reported(this.findings, DISABLED);
    this.checks.push(t_true(unhoused != () && unhoused.severity == "error"
        && unhoused.message.contains("no enabled collider"),
        "a massed part with no collider beneath it is an error naming the cause"));
    this.checks.push(t_true(disabled != (), "a massed collider with collision disabled is reported"));
    this.checks.push(t_true(reported(this.findings, HOUSED) == () && this.findings.len() == 2,
        "a massed part with an enabled collider beneath it is not reported"));
    this.checks.push(t_true(reported(this.findings, POINT_MASS) == (),
        "an explicit LunCoMassContributionAPI point mass is not reported"));
    this.checks.push(t_true(reported(this.findings, BUDGETED) == (),
        "a part under a body with its own authored total mass is not reported"));
    let ready = query("GetReadiness", #{});
    this.checks.push(t_true(ready.ready && !ready.faulted,
        "the lint finding does not hold or fault simulation admission"));
    this.done = true;
    report_verdict(this.checks, "MASS WITHOUT COLLIDER LINT", "MASS_WITHOUT_COLLIDER_LINT");
}

fn task(me, ctx) {
    seq([once(Fn("run_lint")), wait_until(Fn("report_complete")), once(Fn("verify"))])
}

fn on_event(me, evt, ctx) {
    if evt.name == "TASK_FAILED" && !this.done {
        this.checks.push(t_true(false, "lint task failed"));
        this.done = true;
        report_verdict(this.checks, "MASS WITHOUT COLLIDER LINT", "MASS_WITHOUT_COLLIDER_LINT");
    }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed > 20.0 {
        this.checks.push(t_true(false, "lint report timeout"));
        this.done = true;
        report_verdict(this.checks, "MASS WITHOUT COLLIDER LINT", "MASS_WITHOUT_COLLIDER_LINT");
    }
}
