// `twin.toml` [requires] check, as a windowed editor scene test.
//
// The Twin around this scene requires engine 99.0.0, LunCo library 0.9.0, a
// library no build provides and a version that does not parse. Each must be
// reported in `GetDiagnostics` (producer `twin-requirements`) and once in
// Recent Events, naming both versions where there are two. The scene itself
// runs: a requirement is reported, not enforced.
const TEST_KIND = "editor";
// Waits are counted in Recent Events answers, one per window frame: simulated
// time runs far ahead of the window that answers.
const MAX_ANSWERS = 300;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "ReadRecentEvents"], required_inputs: [] }
}

fn findings() {
    query("GetDiagnostics", #{scope: "runtime"}).diagnostics.filter(|f| f.source == "twin-requirements")
}

fn finding(code, component) {
    for f in findings() {
        if f.code == code && f.subject == component { return f; }
    }
    ()
}

// Recent Events entries of the requirements check that contain `text`.
fn raised(events, text) {
    let count = 0;
    for event in events {
        if event.message.contains("TWIN_REQUIREMENT_UNMET") && event.message.contains(text) {
            count += 1;
        }
    }
    count
}

fn on_start(me, ctx) {
    this.done = false;
    this.answers = 0;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let recent = this.window_query("recent", "ReadRecentEvents", #{});
    if recent == () { return; }
    if recent.ok == false { throw "ReadRecentEvents failed: " + recent.to_string(); }
    this.answers += 1;
    let engine_raised = raised(recent.events, "engine 99.0.0");
    let library_raised = raised(recent.events, "modelica.LunCo 0.9.0");
    if (findings().len() < 4 || engine_raised == 0 || library_raised == 0)
        && this.answers < MAX_ANSWERS { return; }
    let engine = finding("twin-requirement-unmet", "engine");
    let library = finding("twin-requirement-unmet", "modelica.LunCo");
    let unknown = finding("twin-requirement-unknown", "modelica.NoSuchLibrary");
    let invalid = finding("twin-requirement-invalid", "modelica.Malformed");
    report_verdict([
        t_true(engine != () && engine.message.contains("needs engine 99.0.0 or newer; this build has "),
            "an older engine names the required and actual versions: " + engine),
        t_true(library != () && library.message.contains("made for modelica.LunCo 0.9.0; this build has 2."),
            "a library major-version mismatch names both versions: " + library),
        t_true(unknown != () && invalid != (),
            "an unknown component and a malformed version are reported"),
        t_true(findings().len() == 4, "nothing else is reported: " + findings().map(|f| f.subject)),
        t_true(engine_raised == 1 && library_raised == 1,
            "each finding is raised once in Recent Events: engine " + engine_raised + ", library " + library_raised),
    ], "TWIN REQUIREMENTS CHECK", "TWIN_REQUIREMENTS_CHECK");
    this.done = true;
}
