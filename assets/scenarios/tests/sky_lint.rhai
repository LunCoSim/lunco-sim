import "lunco://scripting/tools/asset_preflight" as preflight;

// A computed sky needs a site on the body that has the air. The dome of the first
// fixture and the sky asset itself are correct and are not reported.
const EXPECTED = #{
    "lunco://scenes/fixtures/sky_on_earth.usda": ["/Site/NoDome sky-not-a-dome error"],
    "lunco://scenes/fixtures/sky_on_moon.usda": ["/Site/Sky sky-of-another-body warning", "/Site/Sky sky-with-texture error"],
    "lunco://scenes/fixtures/sky_without_site.usda": ["/Site/Sky sky-without-site warning"],
    "lunco://lighting/earth_sky.usda": [],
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
    this.preflight = preflight::create(EXPECTED.keys());
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.preflight = preflight::advance(this.preflight);
    if this.preflight.error != () || this.started.elapsed > PREFLIGHT_WALL_S {
        this.done = true;
        report_verdict([if this.preflight.error != () { this.preflight.error } else { "preflight preparation timed out" }],
            "SKY LINT", "SKY_LINT");
        return;
    }
    if !this.preflight.done { return; }

    this.done = true;
    let checks = [];
    for path in EXPECTED.keys() {
        let found = this.preflight.reports[path].findings.filter(|f| f.rule.starts_with("sky-"))
            .map(|f| f.subject + " " + f.rule + " " + f.severity);
        found.sort();
        checks.push(t_true(found == EXPECTED[path], path + ": " + found + ", expected " + EXPECTED[path]));
    }
    report_verdict(checks, "SKY LINT", "SKY_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["sky lint stopped before validation"],
            "SKY LINT", "SKY_LINT");
    }
}
