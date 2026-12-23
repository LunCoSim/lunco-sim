// @timing presentation
// A fault the window records reaches GetReadiness, as one windowed test.
//
// The scene starts clean. The test then adds a headlight below a mount scaled
// down until its square underflows single precision: the transform is valid USD,
// but the renderer cannot derive a beam direction from it, hides the light and
// raises `spotlight-transform-invalid`. Readiness must name that light
// while the simulation keeps running and stays ready. A second broken light
// must not replace the first fault. Restarting the scene drops both unsaved
// lights, and the replacement must start without a fault.
const TEST_KIND = "editor";

const TIMEOUT_S = 60.0;
const ROOT = "/PresentationFault";
const HEADLIGHT = "lunco://components/lights/headlight.usda";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ListOpenDocuments"], required_inputs: [] }
}

fn runner_doc() {
    for document in query("ListOpenDocuments").open_documents {
        if document.kind == "usd" && document.origin.kind == "file"
            && document.origin.path.ends_with("presentation_fault/runner.usda") {
            return document.doc_id;
        }
    }
    ()
}

// Add a headlight below a mount too small for the renderer to normalise.
fn add_broken_light(name) {
    let mount = ROOT + "/" + name;
    cmd("ApplyUsdOps", #{ doc_id: runner_doc(), label: "add a light with no direction", ops: [
        #{ AddPrim: #{ edit_target: "@root@", parent_path: ROOT, name: name,
            type_name: "Xform", reference: (), reference_prim_path: () } },
        #{ SetScale: #{ edit_target: "@root@", path: mount, value: [1.0e-30, 1.0e-30, 1.0e-30] } },
        #{ AddPrim: #{ edit_target: "@root@", parent_path: mount, name: "Headlight",
            type_name: (), reference: HEADLIGHT, reference_prim_path: () } },
    ] })
}

fn on_start(me, ctx) {
    this.phase = "clean";
    this.checks = [];
    this.started = clock_snapshot().wall_elapsed_s;
}

fn advance(phase) {
    this.phase = phase;
    this.started = clock_snapshot().wall_elapsed_s;
}

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "PRESENTATION FAULT", "PRESENTATION_FAULT");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let ready = query("GetReadiness");
    let waited = clock_snapshot().wall_elapsed_s - this.started;
    if waited > TIMEOUT_S {
        this.checks.push(t_true(false, "timed out in phase " + this.phase + "; readiness: " + ready));
        this.finish();
        return;
    }
    if this.phase == "clean" {
        if ready.ready != true { return; }
        this.checks.push(t_true(ready.presentation_fault == (),
            "a clean scene reports no presentation fault: " + ready.presentation_fault));
        // The scene restart below keeps this scenario's source and nothing else,
        // so the second pass is recognised by its committed generation.
        if execution_context().generation.to_string() != "1" {
            // A stale report of the retired scene would arrive within a second.
            this.advance("replacement");
            return;
        }
        let added = add_broken_light("First");
        this.checks.push(t_true(added.ok == true, "the first broken light is authored: " + added));
        this.advance("first");
        return;
    }
    if this.phase == "first" {
        let fault = ready.presentation_fault;
        if fault == () { return; }
        this.fault = fault.to_string();
        this.checks.push(t_true(fault.kind == "spotlight-transform-invalid"
            && fault.subject.starts_with(ROOT + "/First/") && fault.detail.contains("hidden"),
            "readiness names the hidden light and why: " + fault));
        this.checks.push(t_true(ready.ready == true && ready.faulted == false,
            "a presentation fault leaves the scene ready"));
        this.physics_s = clock_snapshot().physics_elapsed_s;
        let added = add_broken_light("Second");
        this.checks.push(t_true(added.ok == true, "the second broken light is authored: " + added));
        this.advance("second");
        return;
    }
    if this.phase == "second" {
        if find_path(ROOT + "/Second/Headlight/Light") == -1 || waited < 2.0 { return; }
        this.checks.push(t_true(ready.presentation_fault.to_string() == this.fault,
            "a later fault does not replace the first: " + ready.presentation_fault));
        this.checks.push(t_true(clock_snapshot().physics_elapsed_s > this.physics_s, "the simulation keeps running"));
        for check in this.checks {
            if check != "" { this.finish(); return; }
        }
        let restart = cmd("RestartScene", #{ reset_document: true });
        if restart.ok != true {
            this.checks.push(t_true(false, "the scene restarts: " + restart));
            this.finish();
            return;
        }
        this.advance("restarting");
        return;
    }
    if this.phase == "replacement" {
        if waited < 2.0 { return; }
        this.checks.push(t_true(ready.presentation_fault == (),
            "the replacement scene drops the retired scene's fault: " + ready.presentation_fault));
        this.finish();
    }
}
