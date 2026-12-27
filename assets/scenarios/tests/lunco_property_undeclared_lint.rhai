import "lunco://scripting/tools/asset_preflight" as preflight;

// A `lunco:` property that no registered schema declares is reported. A declared
// one is not, and neither is a name in a namespace keyed by the author: a script
// parameter or a port factor.
const FIXTURE = "lunco://scenes/fixtures/lunco_property_undeclared.usda";
const RULE = "lunco-property-undeclared";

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
            "LUNCO PROPERTY LINT", "LUNCO_PROPERTY_LINT");
        return;
    }
    if !this.preflight.done { return; }

    this.done = true;
    let findings = findings_of(this.preflight.reports[FIXTURE], RULE);
    let subjects = findings.map(|f| f.subject);
    let typo = finding_at(findings, "/Properties/Typo");
    report_verdict([
        t_true(typo != () && typo.severity == "warning"
            && typo.message.contains("lunco:spawnabel"),
            "a misspelled lunco: property is a warning naming it: " + typo),
        t_true(findings.len() == 1,
            "declared and author-keyed properties are not reported: " + subjects),
    ], "LUNCO PROPERTY LINT", "LUNCO_PROPERTY_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["lunco property lint stopped before validation"],
            "LUNCO PROPERTY LINT", "LUNCO_PROPERTY_LINT");
    }
}
