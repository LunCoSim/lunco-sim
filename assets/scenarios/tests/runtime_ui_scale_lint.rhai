import "lunco://scripting/tools/asset_preflight" as preflight;

// The authored `lint.runtime_ui` policy through the public ValidateAsset
// surface. The fixture Twin's manifest pairs one template with two
// stylesheets: `scaled.css` scales a text node, a container of text (on hover)
// and a text-free artwork node; `clean.css` sizes text with tokens and scales
// only the artwork. `orphan.css` scales a node no surface renders it with, so
// its targets cannot be checked.
const ROOT = "lunco://scenes/tests/runtime_ui_scale_lint/ui/";

// The query prepares off the simulation thread. A headless run is not paced to
// real time and its `clock_snapshot()` counts simulated time only, so the wait is
// bounded with `timestamp()`.
const PREFLIGHT_WALL_S = 60.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ValidateAsset"], required_inputs: [] }
}

fn findings(report, rule) {
    if report == () { return []; }
    report.findings.filter(|f| f.rule == rule)
}

fn on_start(me, ctx) {
    this.done = false;
    this.started = timestamp();
    this.preflight = preflight::create([ROOT + "scaled.css", ROOT + "clean.css", ROOT + "orphan.css"]);
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.preflight = preflight::advance(this.preflight);
    if this.preflight.error != () || this.started.elapsed > PREFLIGHT_WALL_S {
        this.done = true;
        report_verdict([if this.preflight.error != () { this.preflight.error } else { "preflight preparation timed out" }],
            "RUNTIME UI SCALE LINT", "RUNTIME_UI_SCALE_LINT");
        return;
    }
    if !this.preflight.done { return; }

    let scaled = this.preflight.reports[ROOT + "scaled.css"];
    let clean = this.preflight.reports[ROOT + "clean.css"];
    let orphan = this.preflight.reports[ROOT + "orphan.css"];
    let over_text = findings(scaled, "scale-over-text");
    let subjects = over_text.map(|f| f.subject);
    this.done = true;
    report_verdict([
        t_true(scaled != () && scaled.kind == "runtime_ui", "ValidateAsset reads a stylesheet as runtime_ui: " + scaled),
        t_true(subjects.contains("#card-title") && subjects.contains(".card:hover"),
            "scale on a text node and on a container of text are both reported: " + subjects),
        t_true(!subjects.contains("#art"), "scaling a node without text is allowed: " + subjects),
        t_true(over_text.all(|f| f.severity == "warning" && f.message.contains("scaled.css")),
            "each finding is a warning naming the stylesheet: " + over_text),
        t_true(scaled != () && scaled.ok, "warnings do not fail the stylesheet"),
        t_true(clean != () && clean.ok && clean.findings.is_empty(), "the clean stylesheet passes: " + clean),
        t_true(findings(orphan, "scale-unchecked").len() == 1,
            "a scaling rule with unreadable targets is reported unchecked: " + orphan),
    ], "RUNTIME UI SCALE LINT", "RUNTIME_UI_SCALE_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["runtime UI scale lint stopped before validation"],
            "RUNTIME UI SCALE LINT", "RUNTIME_UI_SCALE_LINT");
    }
}
