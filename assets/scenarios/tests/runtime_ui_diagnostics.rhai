// Runtime UI surface diagnostics, as one windowed editor scene test.
//
// The Twin around this scene ships four surfaces that each fail one way: a
// template that does not parse, a stylesheet that does not parse, a bound value
// with no `map` entry, and a namespace nothing publishes. The test checks that
// each raises one diagnostic naming its surface and file, then breaks the
// `runtime.ui.surface` projection with a scene policy (`SetRhaiPolicy` authors
// it under the scene root, `/RuntimeUiDiagnostics/Policies`). It repairs every file
// through `SaveSourceText` and retires the policy, requires all diagnostics to
// clear, and finally writes the checked-in broken files back and requires them
// to be raised again. The constants below are the exact checked-in fixture text.
const TEST_KIND = "editor";

const POLICY = "DiagnosticsProbe";
const TIMEOUT_TICKS = 3600;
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

// Recent Events entries from the runtime UI that name `surface`.
fn raised(surface) {
    let count = 0;
    for event in query("ReadRecentEvents", #{source: "runtime-ui"}).events {
        if event.message.contains("`" + surface + "`") { count += 1; }
    }
    count
}

fn broken_checks(tick) {
    [
        t_true(names("runtime-ui-template-invalid", "diag-template", "ui/broken.html"),
            "a template parse error names its surface and template"),
        t_true(names("runtime-ui-stylesheet-invalid", "diag-stylesheet", "ui/broken.css"),
            "a stylesheet parse error names its surface and stylesheet"),
        t_true(names("runtime-ui-value-dropped", "diag-dropped", "ui/runtime_surfaces.json"),
            "a dropped bound value names its surface and manifest"),
        t_true(names("runtime-ui-surface-unbound", "diag-unbound", "ui/runtime_surfaces.json"),
            "a surface nothing publishes names its surface and manifest"),
        t_true(ui_findings().len() == 4, "each broken surface gives exactly one diagnostic: " + ui_findings().len()),
        t_true(raised("diag-template") == 1 && raised("diag-stylesheet") == 1 && raised("diag-unbound") == 1,
            "each broken file or binding is raised once in Recent Events: "
                + [raised("diag-template"), raised("diag-stylesheet"), raised("diag-unbound")]),
        t_true(raised("diag-dropped") == 1,
            "a dropped value is raised once, not again for every new value: " + raised("diag-dropped")),
        t_true(sim_tick() > tick, "the simulation keeps advancing while panels are broken"),
        t_true(query("GetReadiness").faulted == false, "a broken optional panel does not fault the app"),
    ]
}

fn save(path, text) {
    let saved = cmd("SaveSourceText", #{ twin_root: twin_root(), relative_path: path, text: text, update: false });
    if saved.ok != true { throw "SaveSourceText " + path + " was rejected: " + saved; }
}

fn write_fixture(repaired) {
    if repaired {
        save("ui/broken.html", OK_HTML);
        save("ui/broken.css", OK_CSS);
        save("ui/runtime_surfaces.json", manifest(REPAIRED_DROPPED, REPAIRED_UNBOUND));
    } else {
        save("ui/broken.html", BROKEN_HTML);
        save("ui/broken.css", BROKEN_CSS);
        save("ui/runtime_surfaces.json", manifest(BROKEN_DROPPED, BROKEN_UNBOUND));
    }
}

fn scene_document() {
    for document in query("ListOpenDocuments").open_documents {
        if document.kind == "usd" && document.origin.kind == "file"
            && document.origin.path.ends_with("runtime_ui_diagnostics/runner.usda") {
            return document.doc_id;
        }
    }
    ()
}

fn on_start(me, ctx) {
    this.phase = "broken";
    this.checks = [];
    this.waited = 0;
    this.tick = ();
    this.clear_since = ();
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
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS {
        // Leave the checked-in fixture as it was, whatever phase timed out.
        if this.phase != "broken" { write_fixture(false); }
        this.finish("timed out in phase " + this.phase + "; findings: " + ui_findings().map(|f| f.code + " " + f.subject).to_string());
        return;
    }
    if this.phase == "broken" {
        if ui_findings().len() < 4 { return; }
        // Let the dropped binding see several new values before the verdict.
        if this.tick == () { this.tick = sim_tick(); }
        if sim_tick() < this.tick + 120 { return; }
        for check in broken_checks(this.tick) { this.checks.push(check); }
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
        this.checks.push(t_true(finding.message.contains("runtime_surfaces.json"),
            "a failed projection policy names its surface and manifest"));
        this.checks.push(t_true(finding.message.contains("must return"),
            "the policy diagnostic carries the owner's rejection"));
        write_fixture(true);
        let doc = scene_document();
        let removed = if doc == () { #{ ok: false } } else {
            cmd("ApplyUsdOps", #{ doc_id: doc, label: "retire diagnostics policy",
                ops: [#{ RemovePrim: #{ edit_target: "@root@", path: "/RuntimeUiDiagnostics/Policies/" + POLICY } }] })
        };
        this.checks.push(t_true(removed.ok == true, "the scene policy is retired: " + removed));
        this.advance("repaired");
        return;
    }
    if this.phase == "repaired" {
        if ui_findings().len() != 0 { this.clear_since = (); return; }
        // Hold the repaired state until every reload has settled before
        // writing the broken files back.
        if this.clear_since == () { this.clear_since = sim_tick(); }
        if sim_tick() < this.clear_since + 120 { return; }
        this.checks.push(t_true(true, "repaired files and policy withdraw every diagnostic"));
        write_fixture(false);
        this.advance("restored");
        return;
    }
    if this.phase == "restored" {
        if ui_findings().len() < 4 { return; }
        this.checks.push(t_true(ui_findings().len() == 4,
            "restoring the broken files raises their diagnostics again"));
        this.finish("");
    }
}
