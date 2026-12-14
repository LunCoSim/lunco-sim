// A scene has one simulation clock, so every PhysicsScene that authors
// `physxScene:timeStepsPerSecond` must agree. This scenario starts in a valid
// launcher scene, declares the terminal fault, then loads a fixture whose two
// PhysicsScenes author 60 and 1000. Scene-time admission must raise
// `simulation-rate-invalid` and hold the fixture's simulation instead of
// choosing one of the rates. The positive response is `simulation_rate`.
const TEST_KIND = "headless";

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [],
      required_inputs: []}
}

fn on_start(me, ctx) {
    expect_runtime_fault("simulation-rate-invalid");
    let loaded = cmd("LoadScene", #{path: "lunco://scenes/tests/simulation_rate_disagree.usda"});
    if loaded == () || loaded.ok != true {
        report_verdict([t_true(false, `the disagreeing fixture was not admitted for loading: ${loaded}`)],
            "SIMULATION RATE INVALID", "SIMULATION_RATE_INVALID");
    }
}
