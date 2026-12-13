// A runtime UI binding that reads a port directly, as one windowed editor
// scene test.
//
// The Twin around this scene ships one surface whose namespace nothing else
// publishes. Its `position` binding reads the `translation_x` port of
// `/RuntimeUiPortBinding/Block` with two decimals and the port's unit; its
// `missing` binding names a port the block does not declare. The test checks
// that the readout shows the authored position, follows a runtime move, and
// that the missing port raises one diagnostic naming the binding. Removing the
// broken binding through `SaveSourceText` must withdraw that diagnostic, and
// writing the checked-in manifest back must raise it again.
const TEST_KIND = "editor";

const TIMEOUT_TICKS = 3600;
const BLOCK = "/RuntimeUiPortBinding/Block";
const NAMESPACE = "port-readout";
const READOUT = "port:/RuntimeUiPortBinding/Block#translation_x:2:true";
const MISSING_BINDING = `,
        "missing": {
          "port": { "prim": "/RuntimeUiPortBinding/Block", "name": "no_such_port" }
        }`;

fn manifest(missing) {
    `{
  "kind": "lunco.runtime-ui-manifest.v1",
  "surfaces": [
    {
      "id": "port-readout",
      "title": "port-readout",
      "namespace": "port-readout",
      "template": "ui/readout.html",
      "stylesheet": "ui/readout.css",
      "bindings": {
        "position": {
          "port": { "prim": "/RuntimeUiPortBinding/Block", "name": "translation_x", "decimals": 2 }
        }${missing}
      },
      "placement": {
        "mode": "window",
        "anchor": "top_left",
        "offset": [20, 80],
        "width": 240,
        "height": 60
      }
    }
  ]
}
`
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "ReadRecentEvents", "ReadExposures"],
       required_inputs: [] }
}

fn ui_findings() {
    let out = [];
    for finding in query("GetDiagnostics", #{scope: "runtime"}).diagnostics {
        if finding.source == "runtime-ui" { out.push(finding); }
    }
    out
}

fn missing_finding() {
    for finding in ui_findings() {
        if finding.code == "runtime-ui-binding-source-missing" && finding.subject == "port-readout" {
            return finding;
        }
    }
    ()
}

fn readout() {
    let surface = query("ReadExposures", #{surface: NAMESPACE}).surfaces[NAMESPACE];
    if surface == () { return (); }
    surface.properties[READOUT]
}

fn raised() {
    let count = 0;
    for event in query("ReadRecentEvents", #{source: "runtime-ui"}).events {
        if event.message.contains("no_such_port") { count += 1; }
    }
    count
}

fn save_manifest(missing) {
    let saved = cmd("SaveSourceText", #{ twin_root: twin_root(), relative_path: "ui/runtime_surfaces.json",
        text: manifest(missing), update: false });
    if saved.ok != true { throw "SaveSourceText was rejected: " + saved; }
}

fn on_start(me, ctx) {
    this.phase = "bound";
    this.checks = [];
    this.waited = 0;
    this.clear_since = ();
}

fn advance(phase) {
    this.phase = phase;
    this.waited = 0;
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.phase = "done";
    report_verdict(this.checks, "RUNTIME UI PORT BINDING", "RUNTIME_UI_PORT_BINDING");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS {
        // Leave the checked-in fixture as it was, whatever phase timed out.
        if this.phase == "repaired" { save_manifest(MISSING_BINDING); }
        this.finish("timed out in phase " + this.phase + "; readout " + readout()
            + "; findings: " + ui_findings().map(|f| f.code + " " + f.message).to_string());
        return;
    }
    if this.phase == "bound" {
        let finding = missing_finding();
        if readout() != "1.50 m" || finding == () { return; }
        this.checks.push(t_true(true, "a port binding shows the authored value with its unit"));
        this.checks.push(t_true(finding.message.contains("binding `missing`")
            && finding.message.contains("no_such_port")
            && finding.message.contains("ui/runtime_surfaces.json"),
            "a binding to an undeclared port names the binding, the port and the manifest: " + finding.message));
        this.checks.push(t_true(ui_findings().len() == 1,
            "the surface is bound by its port readout, so only the missing port is reported: "
                + ui_findings().map(|f| f.code).to_string()));
        this.checks.push(t_true(raised() == 1, "the missing port is raised once in Recent Events: " + raised()));
        let block = find_path(BLOCK);
        let moved = cmd("TransformEntity", #{ entity_id: block, translation: [2.25, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0], intent: "Interactive" });
        this.checks.push(t_true(moved.ok == true, "the block moves at runtime: " + moved));
        this.advance("moved");
        return;
    }
    if this.phase == "moved" {
        if readout() != "2.25 m" { return; }
        this.checks.push(t_true(true, "the readout follows the port's owner after a runtime move"));
        save_manifest("");
        this.advance("repaired");
        return;
    }
    if this.phase == "repaired" {
        if missing_finding() != () { this.clear_since = (); return; }
        if this.clear_since == () { this.clear_since = sim_tick(); }
        if sim_tick() < this.clear_since + 120 { return; }
        this.checks.push(t_true(ui_findings().len() == 0, "removing the broken binding withdraws its diagnostic"));
        this.checks.push(t_true(readout() == "2.25 m", "the remaining binding keeps its value: " + readout()));
        save_manifest(MISSING_BINDING);
        this.advance("restored");
        return;
    }
    if this.phase == "restored" {
        if missing_finding() == () { return; }
        this.checks.push(t_true(true, "restoring the broken binding raises its diagnostic again"));
        this.finish("");
    }
}
