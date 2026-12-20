// `twin.toml` [settings] check, as a windowed editor scene test.
//
// The Twin around this scene misspells `telemetry.max_channels` as
// `telemetry.max_chanels` and gives `ui.status_bar` a text value. Both must be
// reported in `GetDiagnostics` (producer `twin-settings`) and in Recent
// Events, naming the key, the suggestion and the expected type. Its other keys
// must not be reported: `ui.staus_bar` (the `ui` namespace is shared with
// runtime UI manifests and Twin scripts), `ui.camera_status` (read by the
// application's runtime UI manifest), `ui.status_bars` (read by this Twin's
// manifest), `soil.irrigation` (the Twin's own namespace) and
// `telemetry.max_channels` (a declared integer).
// Finally `SetTwinSetting` must reject a value of the wrong type for a
// declared key, without writing the manifest.
const TEST_KIND = "editor";
// Waits are counted in Recent Events answers, one per window frame: simulated
// time runs far ahead of the window that answers.
const MAX_ANSWERS = 300;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "ReadRecentEvents"], required_inputs: [] }
}

fn findings() {
    query("GetDiagnostics", #{scope: "runtime"}).diagnostics.filter(|f| f.source == "twin-settings")
}

fn finding(code, key) {
    for f in findings() {
        if f.code == code && f.subject == key { return f; }
    }
    ()
}

// Recent Events entries of the settings check that contain `text`.
fn raised(events, text) {
    let count = 0;
    for event in events {
        if event.message.contains("TWIN_SETTINGS_INVALID") && event.message.contains(text) {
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
    let unknown = finding("twin-setting-unknown", "telemetry.max_chanels");
    let wrong = finding("twin-setting-wrong-type", "ui.status_bar");
    let unknown_raised = raised(recent.events, "unknown key `telemetry.max_chanels`");
    let wrong_raised = raised(recent.events, "`ui.status_bar` must be");
    if (unknown == () || wrong == () || unknown_raised == 0 || wrong_raised == 0)
        && this.answers < MAX_ANSWERS { return; }
    let subjects = findings().map(|f| f.subject);
    let rejected = cmd("SetTwinSetting", #{ key: "telemetry.max_channels", value: "many" });
    report_verdict([
        t_true(unknown != () && unknown.message.contains("Did you mean `telemetry.max_channels`?"),
            "a misspelled key is reported with the key it was meant to be: " + unknown),
        t_true(wrong != () && wrong.message.contains("must be a boolean, found text"),
            "a wrong type names the key and the expected type: " + wrong),
        t_true(subjects.len() == 2, "no valid key is reported: " + subjects),
        t_true(unknown_raised == 1 && wrong_raised == 1,
            "each finding is raised once in Recent Events: unknown " + unknown_raised + ", wrong type " + wrong_raised),
        t_true(rejected.ok == false && rejected.error.contains("must be an integer, found text"),
            "SetTwinSetting rejects a wrong type for a declared key: " + rejected),
    ], "TWIN SETTINGS CHECK", "TWIN_SETTINGS_CHECK");
    this.done = true;
}
