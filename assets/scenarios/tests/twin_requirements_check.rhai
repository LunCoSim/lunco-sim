// `twin.toml` [requires] check, as a windowed editor scene test.
//
// The Twin around this scene requires engine 99.0.0, LunCo library 0.9.0, a
// library no build provides and a version that does not parse. Each must be
// reported in `GetDiagnostics` (producer `twin-requirements`) and once in
// Recent Events, naming both versions where there are two. The scene itself
// runs: a requirement is reported, not enforced.
const TEST_KIND = "editor";
const TIMEOUT_TICKS = 1800;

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
fn raised(text) {
    let count = 0;
    for event in query("ReadRecentEvents", #{}).events {
        if event.message.contains("TWIN_REQUIREMENT_UNMET") && event.message.contains(text) {
            count += 1;
        }
    }
    count
}

fn on_start(me, ctx) {
    this.done = false;
    this.waited = 0;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.waited += 1;
    if findings().len() < 4 && this.waited < TIMEOUT_TICKS { return; }
    let engine = finding("twin-requirement-unmet", "engine");
    let library = finding("twin-requirement-unmet", "modelica.LunCo");
    let unknown = finding("twin-requirement-unknown", "modelica.NoSuchLibrary");
    let invalid = finding("twin-requirement-invalid", "modelica.Malformed");
    report_verdict([
        t_true(engine != () && engine.message.contains("needs engine 99.0.0 or newer; this build has "),
            "an older engine names the required and actual versions: " + engine),
        t_true(library != () && library.message.contains("made for modelica.LunCo 0.9.0; this build has 1."),
            "a library major-version mismatch names both versions: " + library),
        t_true(unknown != () && invalid != (),
            "an unknown component and a malformed version are reported"),
        t_true(findings().len() == 4, "nothing else is reported: " + findings().map(|f| f.subject)),
        t_true(raised("engine 99.0.0") == 1 && raised("modelica.LunCo 0.9.0") == 1,
            "each finding is raised once in Recent Events"),
    ], "TWIN REQUIREMENTS CHECK", "TWIN_REQUIREMENTS_CHECK");
    this.done = true;
}
