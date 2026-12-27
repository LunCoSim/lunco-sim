import "lunco://scripting/tools/asset_preflight" as preflight;

// Validate the sight-line and direction-consumer contracts through the
// production USD lint policy. Invalid test inputs stay in a read-only preflight
// fixture, not the mounted simulation stage.
const FIXTURE = "lunco://scenes/fixtures/sight_line_contract_errors.usda";
const COMPONENT = "lunco://components/power/solar_panel.usda";

// The query prepares off the simulation thread. A headless run is not paced to
// real time and its `clock_snapshot()` counts simulated time only, so the wait is
// bounded with `timestamp()`.
const PREFLIGHT_WALL_S = 60.0;

fn errors_for_rule(errors, rule) {
    let out = [];
    let marker = "[usd/" + rule + "]";
    for error in errors {
        if error.contains(marker) { out.push(error); }
    }
    out
}

fn has_subject(errors, rule, subject) {
    for error in errors_for_rule(errors, rule) {
        if error.contains(subject) { return true; }
    }
    false
}

fn any_subject(errors, subject) {
    for error in errors {
        if error.contains(subject) { return true; }
    }
    false
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ValidateAsset"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.started = timestamp();
    this.done = false;
    this.preflight = preflight::create([FIXTURE, COMPONENT]);
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.preflight = preflight::advance(this.preflight);
    if this.preflight.error != () || this.started.elapsed > PREFLIGHT_WALL_S {
        this.done = true;
        report_verdict([if this.preflight.error != () { this.preflight.error } else { "preflight preparation timed out" }], "SIGHT LINE CONTRACT", "SIGHT_LINE_CONTRACT");
        return;
    }
    if !this.preflight.done { return; }

    let fixture = this.preflight.reports[FIXTURE];
    let component = this.preflight.reports[COMPONENT];
    this.done = true;
    if fixture == () || component == () {
        report_verdict(["ValidateAsset returned no sight-line contract report"],
            "SIGHT LINE CONTRACT", "SIGHT_LINE_CONTRACT");
        return;
    }

    let errors = fixture.errors;
    print("SIGHT_LINE_CONTRACT_PREFLIGHT_ERRORS " + errors);
    report_verdict([
        t_true(fixture.kind == "usd" && fixture.ok == false,
            "the malformed sight-line fixture must be rejected by USD lint"),
        t_true(!any_subject(errors, "/World/Probe/ToStation"),
            "a sight line under a probe with one existing target is valid"),
        t_true(has_subject(errors, "sight-line-target-unbound", "/World/Probe/Unbound"),
            "an unbound sight line in an assembled scene must be reported"),
        t_true(has_subject(errors, "sight-line-target-ambiguous", "/World/Probe/Ambiguous"),
            "a sight line naming two targets must be reported"),
        t_true(has_subject(errors, "sight-line-target-missing", "/World/Probe/Missing"),
            "a sight line naming an absent prim must be reported"),
        t_true(has_subject(errors, "sight-line-parent-not-probe", "/World/NotAProbe/Orphan"),
            "a sight line outside an environment probe must be reported"),
        t_true(!any_subject(errors, "/World/ValidSun") && !any_subject(errors, "/World/ValidSight")
            && !any_subject(errors, "/World/ValidRelay"),
            "probe Sun, sight-line and relay providers must satisfy the consumer contract"),
        t_true(has_subject(errors, "direction-input-triplet-invalid", "/World/Mixed"),
            "axes from two providers must be rejected"),
        t_true(has_subject(errors, "direction-input-triplet-invalid", "/World/Incomplete"),
            "an incomplete triplet must be rejected"),
        t_true(has_subject(errors, "direction-input-triplet-invalid", "/World/WrongAxis"),
            "a component wired to another axis must be rejected"),
        t_true(has_subject(errors, "direction-input-precision", "/World/Narrow"),
            "a float direction component must be rejected"),
        t_true(component.ok == true &&
               errors_for_rule(component.errors, "direction-input-triplet-invalid").len() == 0,
            "the reusable solar panel wired to its probe Sun must pass"),
    ], "SIGHT LINE CONTRACT", "SIGHT_LINE_CONTRACT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["sight-line validation stopped before the report settled"],
            "SIGHT LINE CONTRACT", "SIGHT_LINE_CONTRACT");
    }
}
