import "lunco://scripting/tools/asset_preflight" as preflight;

// A component, group or assembly is a USD model only below groups and
// assemblies. The prim that breaks the chain is reported once: a prim without a
// kind and a component, each holding models. A valid chain, a subcomponent in a
// component and a model below an already broken chain are not.
const FIXTURE = "lunco://scenes/fixtures/kind_outside_model_hierarchy.usda";
const RULE = "kind-outside-model-hierarchy";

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
            "MODEL HIERARCHY LINT", "MODEL_HIERARCHY_LINT");
        return;
    }
    if !this.preflight.done { return; }

    this.done = true;
    let findings = findings_of(this.preflight.reports[FIXTURE], RULE);
    let subjects = findings.map(|f| f.subject);
    let mounts = finding_at(findings, "/Vehicle/Mounts");
    let wheel = finding_at(findings, "/Vehicle/Wheel");
    report_verdict([
        t_true(mounts != () && mounts.severity == "warning"
            && mounts.message.contains("authors no kind")
            && mounts.message.contains("3 model prim(s)"),
            "a prim without a kind that holds models is a warning: " + mounts),
        t_true(wheel != () && wheel.severity == "warning"
            && wheel.message.contains("kind = \"component\"")
            && wheel.message.contains("1 model prim(s)"),
            "a component that holds a component is a warning: " + wheel),
        t_true(findings.len() == 2,
            "a valid hierarchy, a subcomponent and an inner group are not reported: " + subjects),
    ], "MODEL HIERARCHY LINT", "MODEL_HIERARCHY_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["model hierarchy lint stopped before validation"],
            "MODEL HIERARCHY LINT", "MODEL_HIERARCHY_LINT");
    }
}
