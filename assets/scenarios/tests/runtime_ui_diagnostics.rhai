// Runtime UI surface diagnostics, as one windowed editor scene test.
//
// The Twin around this scene ships five surfaces. Four each fail one way: a
// template that does not parse, a stylesheet that does not parse, a bound value
// with no `map` entry, and a namespace this scene must publish and does not.
// Only other scenes must publish the fifth, so it must stay silent. The test
// checks that each fault raises one diagnostic naming its surface and file. Next
// the manifest names a part that does not exist: the manifest is refused by the
// part's name, and the checked-in manifest is written back. Then the test breaks the
// `runtime.ui.surface` projection with a scene policy (`SetRhaiPolicy` authors
// it under the scene root, `/RuntimeUiDiagnostics/Policies`). It repairs every file
// through `SaveSourceText` and retires the policy, requires all diagnostics to
// clear, and finally writes the checked-in broken files back and requires them
// to be raised again, each once in Recent Events. The constants below are the
// exact checked-in fixture text.
// The window World serves Recent Events and `SaveSourceText`, so both answer
// on a later update and every wait counts Recent Events answers.
const TEST_KIND = "editor";

const POLICY = "DiagnosticsProbe";
const TIMEOUT_ANSWERS = 900;
const BROKEN_HTML = `<template>
  <property name="label">waiting</property>
  <node id="diag-card"><text>{label}</text>
</template>
`;
const BROKEN_CSS = `#diag-card { padding: ; color: }}} {
`;
const OK_HTML = `<template>
  <property name="label">waiting</property>
  <node id="diag-card"><text id="diag-label">{label}</text></node>
</template>
`;
const OK_CSS = `#diag-card { padding: 4px; }
`;
const BROKEN_DROPPED = `{"source": "command_sequence", "map": {"never": "unreachable"}}`;
const BROKEN_UNBOUND = `,
    {
      "id": "diag-unbound",
      "title": "diag-unbound",
      "namespace": "diag-nothing-publishes",
      "expected_in_scenes": ["*.usda"],
      "template": "ui/ok.html",
      "stylesheet": "ui/ok.css",
      "bindings": {
        "label": {
          "source": "command_sequence"
        }
      },
      "placement": {
        "mode": "window",
        "anchor": "top_left",
        "offset": [
          20,
          230
        ],
        "width": 240,
        "height": 40
      }
    },
    {
      "id": "diag-elsewhere",
      "title": "diag-elsewhere",
      "namespace": "diag-published-elsewhere",
      "expected_in_scenes": ["film/**"],
      "template": "ui/ok.html",
      "stylesheet": "ui/ok.css",
      "bindings": {
        "label": {
          "source": "command_sequence"
        }
      },
      "placement": {
        "mode": "window",
        "anchor": "top_left",
        "offset": [
          20,
          280
        ],
        "width": 240,
        "height": 40
      }
    }`;
const REPAIRED_DROPPED = `{"source": "command_sequence"}`;
// The repair for a namespace nothing publishes is to drop that surface.
const REPAIRED_UNBOUND = "";

fn manifest(dropped, unbound) {
    `{
  "kind": "lunco.runtime-ui-manifest.v1",
  "surfaces": [
    {
      "id": "diag-template",
      "title": "diag-template",
      "namespace": "engine-health",
      "template": "ui/broken.html",
      "stylesheet": "ui/ok.css",
      "bindings": {
        "label": {
          "source": "fps"
        }
      },
      "placement": {
        "mode": "window",
        "anchor": "top_left",
        "offset": [
          20,
          80
        ],
        "width": 240,
        "height": 40
      }
    },
    {
      "id": "diag-stylesheet",
      "title": "diag-stylesheet",
      "namespace": "render-shadow",
      "template": "ui/ok.html",
      "stylesheet": "ui/broken.css",
      "bindings": {
        "label": {
          "source": "fps"
        }
      },
      "placement": {
        "mode": "window",
        "anchor": "top_left",
        "offset": [
          20,
          130
        ],
        "width": 240,
        "height": 40
      }
    },
    {
      "id": "diag-dropped",
      "title": "diag-dropped",
      "namespace": "application-cadence",
      "template": "ui/ok.html",
      "stylesheet": "ui/ok.css",
      "bindings": {
        "label": ${dropped}
      },
      "placement": {
        "mode": "window",
        "anchor": "top_left",
        "offset": [
          20,
          180
        ],
        "width": 240,
        "height": 40
      }
    }${unbound}
  ]
}
`
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "ReadRecentEvents", "GetReadiness", "ListOpenDocuments"],
       required_inputs: [] }
}

fn ui_findings() {
    let out = [];
    for finding in query("GetDiagnostics", #{scope: "runtime"}).diagnostics {
        if finding.source == "runtime-ui" { out.push(finding); }
    }
    out
}

fn ui_finding(code, surface) {
    for finding in ui_findings() {
        if finding.code == code && finding.subject == surface { return finding; }
    }
    ()
}

fn names(code, surface, file) {
    let finding = ui_finding(code, surface);
    finding != () && finding.message.contains(file)
}

// Entries of `events` that name `surface`.
fn raised(events, surface) {
    events.filter(|event| event.message.contains("`" + surface + "`")).len()
}

// How often each broken surface was raised after the event `mark`.
fn raised_since(events, mark) {
    let fresh = events.filter(|event| event.sequence > mark);
    ["diag-template", "diag-stylesheet", "diag-dropped", "diag-unbound"].map(|surface| raised(fresh, surface))
}

fn broken_checks(tick, events) {
    [
        t_true(names("runtime-ui-template-invalid", "diag-template", "ui/broken.html"),
            "a template parse error names its surface and template"),
        t_true(names("runtime-ui-stylesheet-invalid", "diag-stylesheet", "ui/broken.css"),
            "a stylesheet parse error names its surface and stylesheet"),
        t_true(names("runtime-ui-value-dropped", "diag-dropped", "ui/runtime_surfaces.json"),
            "a dropped bound value names its surface and manifest"),
        t_true(names("runtime-ui-surface-unbound", "diag-unbound", "ui/runtime_surfaces.json"),
            "a surface nothing publishes names its surface and manifest"),
        t_true(ui_finding("runtime-ui-surface-unbound", "diag-elsewhere") == () && raised(events, "diag-elsewhere") == 0,
            "a surface expected only in other scenes raises nothing"),
        t_true(ui_findings().len() == 4, "each broken surface gives exactly one diagnostic: " + ui_findings().len()),
        // The Twin's files fail when it opens, and the scene load that follows
        // retires the Recent Events recorded before it.
        t_true(raised(events, "diag-template") <= 1 && raised(events, "diag-stylesheet") <= 1 && raised(events, "diag-unbound") == 1,
            "a broken file or binding is not raised twice in Recent Events: "
                + [raised(events, "diag-template"), raised(events, "diag-stylesheet"), raised(events, "diag-unbound")]),
        t_true(raised(events, "diag-dropped") <= 1,
            "a dropped value is not raised again for every new value: " + raised(events, "diag-dropped")),
        t_true(sim_tick() > tick, "the simulation keeps advancing while panels are broken"),
        t_true(query("GetReadiness").faulted == false, "a broken optional panel does not fault the app"),
    ]
}

// The fixture files of one state, in write order.
fn fixture(repaired) {
    if repaired {
        [["ui/broken.html", OK_HTML], ["ui/broken.css", OK_CSS],
            ["ui/runtime_surfaces.json", manifest(REPAIRED_DROPPED, REPAIRED_UNBOUND)]]
    } else {
        [["ui/broken.html", BROKEN_HTML], ["ui/broken.css", BROKEN_CSS],
            ["ui/runtime_surfaces.json", manifest(BROKEN_DROPPED, BROKEN_UNBOUND)]]
    }
}

fn save_params(file) {
    #{ twin_root: twin_root(), relative_path: file[0], text: file[1], update: false }
}

// Write one fixture state, one answered save at a time. True once all of it is
// written.
fn write_fixture(repaired) {
    let files = fixture(repaired);
    let file = files[this.saved];
    let saved = this.window_command("save", "SaveSourceText", save_params(file));
    if saved == () { return false; }
    if saved.ok != true { throw "SaveSourceText " + file[0] + " was rejected: " + saved; }
    this.saved += 1;
    if this.saved < files.len() { return false; }
    this.saved = 0;
    true
}

fn scene_document() {
    for document in query("ListOpenDocuments").open_documents {
        if document.kind != "usd" || document.origin.kind != "file" { continue; }
        // A Windows path separates its folders with a backslash.
        let path = document.origin.path;
        path.replace("\\", "/");
        if path.ends_with("runtime_ui_diagnostics/runner.usda") { return document.doc_id; }
    }
    ()
}

fn on_start(me, ctx) {
    this.phase = "broken";
    this.checks = [];
    this.waited = 0;
    this.tick = ();
    this.seen_at = ();
    this.clear_since = ();
    this.mark = 0;
    this.events = ();
    this.saved = 0;
}

fn advance(phase) {
    this.phase = phase;
    this.waited = 0;
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.phase = "done";
    report_verdict(this.checks, "RUNTIME UI DIAGNOSTICS", "RUNTIME_UI_DIAGNOSTICS");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if this.waited > TIMEOUT_ANSWERS {
        // Leave the checked-in fixture as it was. The writes are not awaited:
        // the run is already failing.
        if this.phase != "broken" {
            for file in fixture(false) { cmd("SaveSourceText", save_params(file)); }
        }
        this.finish("timed out in phase " + this.phase + "; findings: " + ui_findings().map(|f| f.code + " " + f.subject).to_string());
        return;
    }
    if this.phase == "repairing" {
        if this.write_fixture(true) { this.advance("retire"); }
        return;
    }
    if this.phase == "retire" {
        let doc = scene_document();
        let removed = if doc == () { #{ ok: false } } else {
            cmd("ApplyUsdOps", #{ doc_id: doc, label: "retire diagnostics policy",
                ops: [#{ RemovePrim: #{ edit_target: "@root@", path: "/RuntimeUiDiagnostics/Policies/" + POLICY } }] })
        };
        this.checks.push(t_true(removed.ok == true, "the scene policy is retired: " + removed));
        this.advance("repaired");
        return;
    }
    if this.phase == "restoring" {
        if this.write_fixture(false) { this.advance("restored"); }
        return;
    }
    if this.phase == "part_missing" || this.phase == "part_restoring" {
        let missing = this.phase == "part_missing";
        let text = if missing {
            `{"kind": "lunco.runtime-ui-manifest.v1", "parts": ["gone.json"]}`
        } else {
            manifest(BROKEN_DROPPED, BROKEN_UNBOUND)
        };
        let saved = this.window_command("save", "SaveSourceText", save_params(["ui/runtime_surfaces.json", text]));
        if saved == () { return; }
        if saved.ok != true { throw "SaveSourceText of the manifest was rejected: " + saved; }
        this.advance(if missing { "part_refused" } else { "part_restored" });
        return;
    }
    let data = this.window_query("events", "ReadRecentEvents", #{ source: "runtime-ui" });
    if data == () { return; }
    if data.ok == false { throw "ReadRecentEvents failed: " + data; }
    this.waited += 1;
    if this.phase == "broken" {
        if ui_findings().len() < 4 { return; }
        // Let the dropped binding see several new values before the verdict.
        if this.tick == () { this.tick = sim_tick(); this.seen_at = this.waited; }
        if this.waited < this.seen_at + 120 { return; }
        for check in broken_checks(this.tick, data.events) { this.checks.push(check); }
        this.advance("part_missing");
        return;
    }
    if this.phase == "part_refused" {
        let fault = query("GetReadiness").presentation_fault;
        if fault == () { return; }
        this.checks.push(t_true(fault.kind == "runtime-ui-manifest-invalid" && fault.detail.contains("ui/gone.json"),
            "a manifest whose part cannot be read is refused by the part's name: " + fault));
        this.advance("part_restoring");
        return;
    }
    if this.phase == "part_restored" {
        if ui_findings().len() < 4 { return; }
        this.checks.push(t_true(ui_findings().len() == 4, "the manifest without the missing part is admitted again"));
        let set = cmd("SetRhaiPolicy", #{ name: POLICY, seam: "runtime.ui.surface", entry: "project",
            source: `fn project(facts) { #{visible: true, properties: "invalid view model"} }`,
            deterministic: false });
        this.checks.push(t_true(set.ok == true, "a scene policy can replace the projection: " + set));
        this.advance("policy");
        return;
    }
    if this.phase == "policy" {
        let finding = ui_finding("runtime-ui-policy-failed", "camera-status");
        if finding == () { return; }
        this.checks.push(t_true(finding.message.contains("ui/surfaces/simulator.json"),
            "a failed projection policy names its surface and the manifest part that declares it"));
        this.checks.push(t_true(finding.message.contains("must return"),
            "the policy diagnostic carries the owner's rejection"));
        this.advance("repairing");
        return;
    }
    if this.phase == "repaired" {
        if ui_findings().len() != 0 { this.clear_since = (); return; }
        // Hold the repaired state until every reload has settled before
        // writing the broken files back.
        if this.clear_since == () { this.clear_since = this.waited; }
        if this.waited < this.clear_since + 120 { return; }
        this.checks.push(t_true(true, "repaired files and policy withdraw every diagnostic"));
        this.mark = data.total;
        this.clear_since = ();
        this.advance("restoring");
        return;
    }
    if this.phase == "restored" {
        if ui_findings().len() < 4 { return; }
        // Let the dropped binding see several new values before the verdict.
        if this.clear_since == () { this.clear_since = this.waited; }
        if this.waited < this.clear_since + 120 { return; }
        this.checks.push(t_true(ui_findings().len() == 4,
            "restoring the broken files raises their diagnostics again"));
        let counts = raised_since(data.events, this.mark);
        this.checks.push(t_true(counts == [1, 1, 1, 1],
            "each broken file, binding and dropped value is raised once in Recent Events: " + counts));
        this.finish("");
    }
}
