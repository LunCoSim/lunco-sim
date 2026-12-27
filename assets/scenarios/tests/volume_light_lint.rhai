import "lunco://scripting/tools/asset_preflight" as preflight;

// A volume with VolumeLightAPI is a light. A prim that is no volume is an error, and a
// light input that nothing reads is a warning; the controls are not reported.
const FIXTURE = "lunco://scenes/fixtures/volume_light.usda";
const EXPECTED = #{
    "/Glows/Solid": #{ rule: "volume-light-not-a-volume", severity: "error" },
    "/Glows/Tuned": #{ rule: "volume-light-input-unread", severity: "warning" },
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
            "VOLUME LIGHT LINT", "VOLUME_LIGHT_LINT");
        return;
    }
    if !this.preflight.done { return; }

    this.done = true;
    let findings = this.preflight.reports[FIXTURE].findings.filter(|f| f.rule.starts_with("volume-light-"));
    let checks = [t_true(findings.len() == EXPECTED.len(),
        "each fault is reported once and the controls are not: " + findings)];
    for subject in EXPECTED.keys() {
        let found = findings.filter(|f| f.subject == subject);
        checks.push(t_true(found.len() == 1 && found[0].rule == EXPECTED[subject].rule && found[0].severity == EXPECTED[subject].severity,
            subject + " is reported as " + EXPECTED[subject] + ": " + found));
    }
    report_verdict(checks, "VOLUME LIGHT LINT", "VOLUME_LIGHT_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["volume light lint stopped before validation"],
            "VOLUME LIGHT LINT", "VOLUME_LIGHT_LINT");
    }
}
