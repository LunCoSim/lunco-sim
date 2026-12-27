import "lunco://scripting/tools/asset_preflight" as preflight;

// A scene states its air on its root, and a flat scene names the body there. The dome with a picture in the first
// fixture is correct, and so are the flat lights of the scenes without air.
const EXPECTED = #{
    "lunco://scenes/fixtures/sky_on_earth.usda": ["/Site/Elsewhere air-not-on-root error", "/Site/Fill air-with-flat-light warning"],
    "lunco://scenes/fixtures/sky_on_moon.usda": ["/Site air-on-airless-body warning"],
    "lunco://scenes/fixtures/sky_disabled.usda": [],
    "lunco://scenes/fixtures/sky_flat.usda": ["/Track/Fill air-with-flat-light warning"],
    "lunco://scenes/fixtures/sky_no_body.usda": ["/Track air-without-body error"],
    "lunco://scenes/fixtures/sky_two_bodies.usda": ["/Site air-body-twice error"],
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
        let found = this.preflight.reports[path].findings.filter(|f| f.rule.starts_with("air-"))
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
