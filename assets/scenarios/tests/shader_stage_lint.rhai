import "lunco://scripting/tools/asset_preflight" as preflight;

// The scene of volume_contract is wrong on purpose. Validation reports what the
// renderer refuses there, and not the volume that follows the contract.
const EXPECTED = #{
    "lunco://scenes/tests/volume_contract.usda": [
        "/VolumeContract/NoFunction shader-stage-refused error",
        "/VolumeContract/OnSurface shader-stage-refused error",
        "/VolumeContract/OwnFragment shader-stage-refused error",
        "/VolumeContract/ReadsDepth shader-stage-refused error",
    ],
    "lunco://components/environment/entry_glow.usda": [],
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
            "SHADER STAGE LINT", "SHADER_STAGE_LINT");
        return;
    }
    if !this.preflight.done { return; }

    this.done = true;
    let checks = [];
    for path in EXPECTED.keys() {
        let found = this.preflight.reports[path].findings.filter(|f| f.rule == "shader-stage-refused")
            .map(|f| f.subject + " " + f.rule + " " + f.severity);
        found.sort();
        checks.push(t_true(found == EXPECTED[path], path + ": " + found + ", expected " + EXPECTED[path]));
    }
    report_verdict(checks, "SHADER STAGE LINT", "SHADER_STAGE_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["shader stage lint stopped before validation"],
            "SHADER STAGE LINT", "SHADER_STAGE_LINT");
    }
}
