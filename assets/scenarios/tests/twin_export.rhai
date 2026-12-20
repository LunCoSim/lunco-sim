// `ExportTwin`, as a windowed editor scene test.
//
// The Twin around this scene holds a model, a dot file `.secrets`, and files
// its `.gitignore` lists (`private/`, `*.key`). The archive must hold the Twin
// under its folder name with the model and the scene, and leave the secret and
// the ignored files out. A relative path, a non-zip path and an existing
// archive without `replace` are refused. The finished export is announced in
// Recent Events.
const TEST_KIND = "editor";
// Waits are counted in Recent Events answers, one per window frame: simulated
// time runs far ahead of the window that answers.
const MAX_ANSWERS = 300;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadActiveWorkspace", "ReadRecentEvents"], required_inputs: [] }
}

fn notice(events) {
    for event in events {
        if event.message.contains("Exported Twin `Twin export`") { return event.message; }
    }
    ()
}

fn on_start(me, ctx) {
    this.answers = 0;
    this.done = false;
    this.packed = ();
    this.failed = ();
    subscribe("twin.exported");
    subscribe("TWIN_EXPORT_FAILED");
    let root = query("ReadActiveWorkspace", #{}).root;
    this.archive = root + "/.lunco/export/twin_export.zip";
    this.relative = cmd("ExportTwin", #{ path: "twin_export.zip" });
    this.not_zip = cmd("ExportTwin", #{ path: root + "/.lunco/export/twin_export.txt" });
    this.started = cmd("ExportTwin", #{ path: this.archive, replace: true });
}

fn on_event(me, evt, ctx) {
    if evt.name == "twin.exported" { this.packed = evt.value; }
    if evt.name == "TWIN_EXPORT_FAILED" { this.failed = evt.value; }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let recent = this.window_query("recent", "ReadRecentEvents", #{});
    if recent == () { return; }
    if recent.ok == false { throw "ReadRecentEvents failed: " + recent.to_string(); }
    this.answers += 1;
    let announced = notice(recent.events);
    let finished = this.packed != () || this.failed != ();
    if !finished && this.answers < MAX_ANSWERS { return; }
    if this.packed != () && announced == () && this.answers < MAX_ANSWERS { return; }
    this.done = true;
    let included = if this.packed == () { [] } else { this.packed.included };
    let excluded = if this.packed == () { [] } else { this.packed.excluded };
    let again = cmd("ExportTwin", #{ path: this.archive });
    report_verdict([
        t_true(this.relative.ok == false && this.relative.error.contains("absolute path"),
            "a relative path is refused: " + this.relative),
        t_true(this.not_zip.ok == false && this.not_zip.error.contains(".zip"),
            "a non-zip path is refused: " + this.not_zip),
        t_true(this.started.ok != false, "the export starts: " + this.started),
        t_true(this.failed == (), "the export does not fail: " + this.failed),
        t_true(included.contains("twin_export/twin.toml")
            && included.contains("twin_export/runner.usda")
            && included.contains("twin_export/models/Probe.mo"),
            "the archive holds the Twin under its folder name: " + included),
        t_true(!included.contains("twin_export/.secrets")
            && !included.contains("twin_export/private/notes.txt")
            && !included.contains("twin_export/keys/device.key"),
            "secrets and ignored files stay out: " + included),
        t_true(excluded.contains(".secrets") && excluded.contains("private")
            && excluded.contains("keys/device.key"),
            "the export reports what it left out: " + excluded),
        t_true(again.ok == false && again.error.contains("already exists"),
            "an existing archive is not overwritten without `replace`: " + again),
        t_true(announced != (), "Recent Events announce the export"),
    ], "TWIN EXPORT", "TWIN_EXPORT");
}
