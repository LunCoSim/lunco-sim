import "lunco://scripting/tools/asset_preflight" as preflight;

// The authored Rhai lint policy owns this contract. The Rust validator supplies
// generic file facts; this observer exercises the public ValidateAsset surface.

const BUILD_PROFILE = "lunco://scenarios/tests/fixtures/invalid_build_profile_gate.rhai";
const PRODUCTION_TICK = "lunco://scripting/lint_fixtures/production_on_tick.rhai";
const TEST_TICK = "lunco://scripting/tests/fixtures/on_tick_verdict.rhai";

// The query prepares off the simulation thread. A headless run is not paced to
// real time and its `clock_snapshot()` counts simulated time only, so the wait is
// bounded with `timestamp()`.
const PREFLIGHT_WALL_S = 60.0;

fn has_error(report, needle) {
    if report == () || report.errors == () { return false; }
    for error in report.errors {
        if error.contains(needle) { return true; }
    }
    false
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ValidateAsset"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false;
    this.started = timestamp();
    this.preflight = preflight::create([global::BUILD_PROFILE, global::PRODUCTION_TICK, global::TEST_TICK]);
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.preflight = preflight::advance(this.preflight);
    if this.preflight.error != () || this.started.elapsed > PREFLIGHT_WALL_S {
        this.done = true;
        report_verdict([if this.preflight.error != () { this.preflight.error } else { "preflight preparation timed out" }], "RHAI LINT POLICY", "RHAI_LINT_POLICY");
        return;
    }
    if !this.preflight.done { return; }

    let report = this.preflight.reports[global::BUILD_PROFILE];
    let production = this.preflight.reports[global::PRODUCTION_TICK];
    let test = this.preflight.reports[global::TEST_TICK];
    this.done = true;
    report_verdict([
        t_true(report != (), "ValidateAsset returned no Rhai report"),
        t_true(report != () && report.ok == false,
               "the build-profile fixture was accepted by Rhai lint"),
        t_true(has_error(report, "rhai-build-profile-gate"),
               "Rhai lint did not report rule `rhai-build-profile-gate`"),
        t_true(has_error(production, "production-rhai-on-tick"),
               "`on_tick` outside a tests/ folder was accepted"),
        t_true(test != () && test.ok,
               "`on_tick` in a tests/ folder was rejected"),
    ], "RHAI LINT POLICY", "RHAI_LINT_POLICY");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["Rhai lint policy stopped before validation"],
            "RHAI LINT POLICY", "RHAI_LINT_POLICY");
    }
}
