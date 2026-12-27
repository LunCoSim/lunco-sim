import "lunco://scripting/tools/asset_preflight" as preflight;

// `physics:diagonalInertia` is stated along `physics:principalAxes`, so a prim
// that authors one of them without the other is reported. A prim with both and a
// prim with neither are not.
const FIXTURE = "lunco://scenes/fixtures/inertia_principal_axes_unpaired.usda";
const RULE = "inertia-principal-axes-unpaired";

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
            "INERTIA PRINCIPAL AXES LINT", "INERTIA_PRINCIPAL_AXES_LINT");
        return;
    }
    if !this.preflight.done { return; }

    this.done = true;
    let findings = findings_of(this.preflight.reports[FIXTURE], RULE);
    let subjects = findings.map(|f| f.subject);
    let inertia_only = finding_at(findings, "/InertiaAxes/InertiaOnly");
    let axes_only = finding_at(findings, "/InertiaAxes/AxesOnly");
    report_verdict([
        t_true(inertia_only != () && inertia_only.severity == "warning"
            && inertia_only.message.contains("without physics:principalAxes"),
            "an inertia without axes is a warning naming the missing axes: " + inertia_only),
        t_true(axes_only != () && axes_only.severity == "warning"
            && axes_only.message.contains("without physics:diagonalInertia"),
            "axes without an inertia are a warning naming the missing inertia: " + axes_only),
        t_true(findings.len() == 2,
            "the paired and the mass-only prims are not reported: " + subjects),
    ], "INERTIA PRINCIPAL AXES LINT", "INERTIA_PRINCIPAL_AXES_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["inertia principal axes lint stopped before validation"],
            "INERTIA PRINCIPAL AXES LINT", "INERTIA_PRINCIPAL_AXES_LINT");
    }
}
