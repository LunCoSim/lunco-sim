// @timing presentation
// A scene authors its solver substeps with `lunco:physics:substeps`. This scene
// authors 16 instead of the standard 8, so it runs at 16 without a script
// calling `set_physics_substeps`, and lint does not call its own count high.
//
// A live edit to 12 reaches the solver. Negative case: a live edit to 0 is
// reported by lint as `physics-scene-substeps-invalid` and is not applied, so
// the solver keeps 12.
const TEST_KIND = "headless";
const ROOT = "/PhysicsSubsteps";
const AUTHORED = 16;
const EDITED = 12;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["GetReadiness", "ListOpenDocuments", "QueryUsdPrim", "GetDiagnostics"],
      required_inputs: []}
}

fn on_start(me, ctx) {
    this.checks = [];
    this.polls = 0;
    this.reported = 0;
}

fn on_event(me, evt, ctx) {
    if evt.name == "physics.solver-profile" { this.reported += 1; }
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn author(count) {
    let doc = ();
    for document in query("ListOpenDocuments", #{}).open_documents {
        if document.origin != () && document.origin.path.ends_with("physics_substeps.usda") {
            doc = document.doc_id;
        }
    }
    this.check(doc != (), "the scene document is open");
    let edit = cmd("ApplyUsdOp", #{doc_id: doc, op: #{SetAttribute: #{
        edit_target: "@runtime@", path: ROOT + "/Physics",
        name: "lunco:physics:substeps", type_name: "uint", value: count.to_string()}}});
    this.check(edit.ok, `the scene authors ${count} substeps: ${edit}`);
}

fn authored() {
    let prim = query("QueryUsdPrim", #{path: ROOT + "/Physics"});
    if prim == () { () } else { prim.attrs["lunco:physics:substeps"] }
}

fn findings(scope, code) {
    query("GetDiagnostics", #{scope: scope}).diagnostics.filter(|f| f.code == code)
}

fn task(me, ctx) {
    seq([
        wait_until(|m| query("GetReadiness").ready),
        once(|m| {
            this.check(physics_substeps() == AUTHORED,
                `the scene runs at its authored count: ${physics_substeps()}`);
            this.check(cmd("RunLint", #{domain: "physics"}).ok, "the solver lint runs");
        }),
        wait_until(|m| {
            this.polls += 1;
            this.polls > 2 && query("GetDiagnostics", #{scope: "physics"}).complete == true
        }),
        once(|m| {
            let high = this.findings("physics", "physics-substeps-above-standard");
            this.check(high.len() == 0, `an authored count is the scene's standard: ${high}`);
            this.author(EDITED);
        }),
        wait_until(|m| physics_substeps() != AUTHORED),
        once(|m| {
            this.check(physics_substeps() == EDITED,
                `a live edit reaches the solver: ${physics_substeps()}`);
            this.author(0);
        }),
        // Lint reads the composed stage, so it runs once the edit has composed.
        wait_until(|m| this.authored() == 0),
        once(|m| {
            let lint = cmd("RunLint", #{});
            this.check(lint.ok, `the stage lint runs: ${lint}`);
            this.polls = 0;
        }),
        // RunLint publishes a pending scope before the queued inspection runs;
        // its report is read from the next frame on.
        wait_until(|m| {
            this.polls += 1;
            let report = query("GetDiagnostics", #{scope: "loaded_stages"});
            this.polls > 2 && report != () && report.available == true && report.complete == true
        }),
        once(|m| {
            let invalid = this.findings("loaded_stages", "physics-scene-substeps-invalid");
            this.check(invalid.len() == 1 && invalid[0].severity == "error"
                && invalid[0].message.contains("lunco:physics:substeps"),
                `lint reports the invalid count once, as an error: ${invalid}`);
            this.check(physics_substeps() == EDITED,
                `an invalid count is not applied: ${physics_substeps()}`);
            this.check(this.reported == 0,
                `no authored count is reported as above the scene's own: ${this.reported} reports`);
            report_verdict(this.checks, "PHYSICS SUBSTEPS", "PHYSICS_SUBSTEPS");
        })
    ])
}
