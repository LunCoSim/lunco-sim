// @timing presentation
// Presentation readiness, as one windowed editor scene test.
//
// The Twin around this scene declares two datasets the scene consumes and that
// are never installed. Its `readiness.presentation` policy marks both optional,
// so the scene becomes ready with both listed as degraded, once the viewport
// has drawn its first complete frame and the runtime UI is mounted.
//
// The negative case: a scene policy (`SetRhaiPolicy`, authored under
// `/PresentationReadiness/Policies`) makes the required probe required.
// Readiness must turn false and name it, and the dataset must hold the
// simulation, while the optional probe stays degraded. The window must then
// open the download prompt for the required probe alone. Removing the scene
// policy restores the Twin's rule, the prompt must close, and the scene must
// become ready again.
const TEST_KIND = "editor";

const TIMEOUT_FRAMES = 3600;
const POLICY = "PresentationProbe";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ListOpenDocuments", "ReadExposures", "ListDatasets"], required_inputs: [] }
}

fn named(items, kind, text) {
    for item in items {
        if item.kind == kind && (item.label.contains(text) || item.detail.contains(text)) { return true; }
    }
    false
}

// Keep the download prompt as the window last answered it.
fn read_prompt() {
    let answer = this.window_query("prompt", "ReadExposures", #{ surface: "asset-consent" });
    if answer != () && "surfaces" in answer {
        this.prompt = answer.surfaces["asset-consent"];
        this.answers += 1;
    }
}

fn runner_doc() {
    for document in query("ListOpenDocuments").open_documents {
        if document.kind == "usd" && document.origin.kind == "file"
            && document.origin.path.ends_with("presentation_readiness/runner.usda") {
            return document.doc_id;
        }
    }
    ()
}

fn on_start(me, ctx) {
    this.phase = "ready";
    this.checks = [];
    this.waited = 0;
    this.prompt = ();
    this.answers = 0;
}

fn advance(phase) {
    this.phase = phase;
    this.waited = 0;
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.phase = "done";
    report_verdict(this.checks, "PRESENTATION READINESS", "PRESENTATION_READINESS");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    this.read_prompt();
    let ready = query("GetReadiness");
    if this.waited > TIMEOUT_FRAMES {
        this.finish("timed out in phase " + this.phase + "; readiness: " + ready + "; prompt: " + this.prompt);
        return;
    }
    if this.phase == "ready" {
        if ready.ready != true || this.prompt == () { return; }
        this.checks.push(t_true(this.prompt.visible == false, "optional datasets open no download prompt"));
        this.checks.push(t_true(named(ready.degraded, "dataset", "optional probe")
            && named(ready.degraded, "dataset", "required probe"),
            "ready lists the missing optional datasets as degraded: " + ready.degraded));
        this.checks.push(t_true(ready.presentation.len() == 0,
            "ready has drawn the first frame and mounted the runtime UI: " + ready.presentation));
        this.checks.push(t_true(ready.preparation_held == false, "optional datasets do not hold the simulation"));
        let set = cmd("SetRhaiPolicy", #{ name: POLICY, seam: "readiness.presentation",
            entry: "presentation_requirement",
            source: `fn presentation_requirement(ctx) {
                if ctx.kind == "dataset" && ctx.detail.contains("optional probe") { "optional" } else { "required" }
            }`,
            deterministic: true });
        this.checks.push(t_true(set.ok == true, "a scene policy can replace the presentation rule: " + set));
        this.advance("held");
        return;
    }
    if this.phase == "held" {
        if !named(ready.presentation, "dataset", "required probe") || this.prompt.visible != true { return; }
        let rows = this.prompt.properties.rows;
        this.checks.push(t_true(rows.len() == 1 && rows[0].label.contains("required probe")
            && rows[0].action == "request",
            "the prompt offers the required dataset alone: " + rows));
        this.checks.push(t_true(ready.ready == false, "a missing required dataset keeps readiness false"));
        this.checks.push(t_true(named(ready.degraded, "dataset", "optional probe")
            && !named(ready.presentation, "dataset", "optional probe"),
            "a missing optional dataset stays degraded, not required"));
        this.checks.push(t_true(ready.preparation.to_string().contains("required probe")
            && !ready.preparation.to_string().contains("optional probe"),
            "only the required dataset holds the simulation: " + ready.preparation));
        this.scope = "twin:presentation_readiness";
        let scoped = query("ListDatasets", #{ scope: this.scope });
        this.checks.push(t_true(scoped.datasets.len() == 2 && !scoped.datasets.some(|d| d.scope != "twin:presentation_readiness"),
            "the scope of the prompt lists the data of this Twin alone"));
        let unknown = query("ListDatasets", #{ scope: "twin:__absent_dataset_scope__" });
        this.checks.push(t_true(unknown.ok == false && unknown.error.contains("scope"),
            "an unknown scope is refused: " + unknown));
        this.checks.push(t_true(cmd_refused(cmd("RequestDataset", #{ id: "__absent_dataset__" })),
            "a download that nothing declares is refused"));
        this.shown = this.prompt;
        cmd("DismissDatasetProvisioning", #{ scope: "__absent_provisioning_scope__" });
        this.answers = 0;
        this.advance("other scope");
        return;
    }
    if this.phase == "other scope" {
        // The window shows the effect of a command a few answers later.
        if this.answers < 20 { return; }
        this.checks.push(t_true(this.prompt == this.shown, "dismissing another scope keeps the prompt"));
        cmd("DismissDatasetProvisioning", #{ scope: this.scope });
        this.advance("dismissed");
        return;
    }
    if this.phase == "dismissed" {
        if this.prompt.visible != false { return; }
        this.checks.push(t_true(this.prompt.properties.len() == 0, "dismissing the scope of the prompt clears it"));
        let doc = runner_doc();
        let removed = if doc == () { #{ ok: false, error: "runner document is not open" } } else {
            cmd("ApplyUsdOps", #{ doc_id: doc, label: "retire presentation policy",
                ops: [#{ RemovePrim: #{ edit_target: "@root@", path: "/PresentationReadiness/Policies/" + POLICY } }] })
        };
        this.checks.push(t_true(removed.ok == true || removed.status == "applied",
            "the scene policy is retired: " + removed));
        this.advance("restored");
        return;
    }
    if this.phase == "restored" {
        if ready.ready != true || this.prompt.visible != false { return; }
        this.checks.push(t_true(named(ready.degraded, "dataset", "required probe"),
            "retiring the scene policy restores the Twin's rule"));
        this.finish("");
    }
}
