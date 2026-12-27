import "lunco://scripting/tools/asset_preflight" as preflight;

// A lamp stands for one volume. A missing target, a target that is no volume and
// two targets are errors on the lamp; a lamp of a volume and a lamp without the
// relationship are not reported.
const FIXTURE = "lunco://scenes/fixtures/light_stands_for.usda";
const EXPECTED = #{
    "/Lamps/Missing": "light-stands-for-missing",
    "/Lamps/Solid": "light-stands-for-not-a-volume",
    "/Lamps/Two": "light-stands-for-ambiguous",
};

// The query prepares off the simulation thread. A headless run is not paced to
// real time and its `clock_snapshot()` counts simulated time only, so the wait is
// bounded with `timestamp()`.
const PREFLIGHT_WALL_S = 60.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ValidateAsset"], required_inputs: [] }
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
            "LIGHT STANDS FOR LINT", "LIGHT_STANDS_FOR_LINT");
        return;
    }
    if !this.preflight.done { return; }

    this.done = true;
    let findings = this.preflight.reports[FIXTURE].findings.filter(|f| f.rule.starts_with("light-stands-for-"));
    let checks = [t_true(findings.len() == EXPECTED.len(),
        "each fault is reported once and the controls are not: " + findings)];
    for subject in EXPECTED.keys() {
        let found = findings.filter(|f| f.subject == subject);
        checks.push(t_true(found.len() == 1 && found[0].rule == EXPECTED[subject] && found[0].severity == "error",
            subject + " is the error " + EXPECTED[subject] + ": " + found));
    }
    report_verdict(checks, "LIGHT STANDS FOR LINT", "LIGHT_STANDS_FOR_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["light stands for lint stopped before validation"],
            "LIGHT STANDS FOR LINT", "LIGHT_STANDS_FOR_LINT");
    }
}
