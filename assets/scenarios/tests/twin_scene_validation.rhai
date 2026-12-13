// Production contract for `ValidateTwin` scene coverage. The fixture Twin
// declares `[usd] scenes = ["scenes/*.usda"]`; each loadable scene must be
// validated exactly as `ValidateAsset` validates one `.usda`, while layers
// outside the declared scenes are only referenced and are not reported as scenes.

const PATH = "twin://twin_scene_validation";
const TIMEOUT_TICKS = 600;

fn simulation_dependencies(me, ctx) {
    #{
        modelica_entities: [],
        entity_reads: [], entity_writes: [],
        query_reads: ["ValidateTwin"],
        required_inputs: [],
    }
}

fn scene_named(report, path) {
    for scene in report.scenes {
        if scene.path == path { return scene; }
    }
    ()
}

fn has_rule(scene, rule) {
    if scene == () { return false; }
    for finding in scene.findings {
        if finding.rule == rule { return true; }
    }
    false
}

fn scene_checks(report) {
    let checks = [];
    let paths = report.scenes.map(|scene| scene.path);
    checks.push(t_true(paths.len() == 3
        && paths.contains("runner.usda")
        && paths.contains("scenes/clean.usda")
        && paths.contains("scenes/broken.usda"),
        "ValidateTwin reports the default scene and every declared scene: " + paths.to_string()));
    checks.push(t_true(!paths.contains("parts/broken_part.usda"),
        "a layer outside the declared scenes is not validated as a scene"));

    let broken = scene_named(report, "scenes/broken.usda");
    checks.push(t_true(broken != () && broken.ok == false && broken.kind == "usd"
        && has_rule(broken, "collision-enabled-without-api"),
        "the broken scene carries its lint.usd finding: " + broken.to_string()));
    let clean = scene_named(report, "scenes/clean.usda");
    checks.push(t_true(clean != () && clean.ok == true && clean.errors.len() == 0,
        "the clean scene validates without errors: " + clean.to_string()));
    let runner = scene_named(report, "runner.usda");
    checks.push(t_true(runner != () && runner.ok == true,
        "the default scene validates without errors: " + runner.to_string()));

    let attributed = report.errors.filter(|line| line.starts_with("scene scenes/broken.usda: "));
    checks.push(t_true(report.ok == false && attributed.len() > 0,
        "a scene error fails the Twin report and names its scene: " + report.errors.to_string()));
    checks.push(t_true(report.errors.filter(|line| line.contains("broken_part")).len() == 0,
        "the unreferenced part layer contributes no scene error"));
    checks
}

fn on_start(me, ctx) {
    this.done = false;
    this.wait_ticks = 0;
    this.operation_id = ();
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.wait_ticks += 1;
    let validation = if this.operation_id == () {
        query("ValidateTwin", #{ path: PATH })
    } else {
        query("ValidateTwin", #{ operation_id: this.operation_id })
    };
    if validation != () && validation.state == "pending" {
        this.operation_id = validation.operation_id;
        if this.wait_ticks <= TIMEOUT_TICKS { return; }
    }
    let checks = if validation != () && validation.state == "ready" {
        scene_checks(validation.report)
    } else {
        [t_true(false, "ValidateTwin did not produce its ready report: " + validation.to_string())]
    };
    report_verdict(checks, "TWIN SCENE VALIDATION", "TWIN_SCENE_VALIDATION");
    this.done = true;
}
