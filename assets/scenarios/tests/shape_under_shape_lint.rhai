import "lunco://scripting/tools/asset_preflight" as preflight;

// A USD shape is a leaf, so a shape that holds other shapes is reported once, on
// the outer shape. The same shapes side by side under an Xform are not.
const FIXTURE = "lunco://scenes/fixtures/shape_under_shape.usda";
const RULE = "shape-under-shape";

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
            "SHAPE UNDER SHAPE LINT", "SHAPE_UNDER_SHAPE_LINT");
        return;
    }
    if !this.preflight.done { return; }

    this.done = true;
    let findings = findings_of(this.preflight.reports[FIXTURE], RULE);
    let subjects = findings.map(|f| f.subject);
    let tire = finding_at(findings, "/Shapes/Nested/Tire");
    report_verdict([
        t_true(tire != () && tire.severity == "warning",
            "a shape that holds shapes is a warning: " + subjects),
        t_true(tire != () && tire.message.contains("2 shape(s)"),
            "a shape directly below and a shape below a plain prim both count: " + tire),
        t_true(findings.len() == 1,
            "shapes side by side under an Xform are not reported: " + subjects),
    ], "SHAPE UNDER SHAPE LINT", "SHAPE_UNDER_SHAPE_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["shape under shape lint stopped before validation"],
            "SHAPE UNDER SHAPE LINT", "SHAPE_UNDER_SHAPE_LINT");
    }
}
