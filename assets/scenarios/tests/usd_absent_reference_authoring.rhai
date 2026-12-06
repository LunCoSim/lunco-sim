// Authoring gate over `scenes/tests/usd_absent_reference_authoring.usda`. An arc
// to an absent layer is valid USD: the edit applies, composition drops only that
// arc, and the loaded-stage diagnostics name it. A dependency that cannot be read
// for another reason still rejects the edit atomically.
const TEST_KIND = "headless";
const ROOT = "/UsdAbsentReferenceAuthoring";
const SCENE_FILE = "usd_absent_reference_authoring.usda";
const ABSENT = "lunco://scenes/tests/usd_absent_reference_target.usda";
const ESCAPING = "lunco://../usd_absent_reference_outside.usda";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListOpenDocuments", "ResolveUsdTarget", "RuntimeDiagnostics"],
       required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false; this.elapsed = 0.0; this.checks = [];
    this.doc = (); this.absent_id = (); this.escaping_id = (); this.before = ();
    subscribe("TASK_FAILED");
}

fn reference_op(name, asset) {
    #{AddPrim: #{edit_target: "@runtime@", parent_path: ROOT, name: name,
        type_name: "Xform", reference: asset, reference_prim_path: ()}}
}

fn exists(doc, path) {
    let target = query("ResolveUsdTarget", #{doc_id: doc, path: path, edit_target: "@runtime@"});
    target != () && target.ok != false && target.status == "resolved"
}

fn find_document(me) {
    for document in query("ListOpenDocuments", #{}).open_documents {
        if document.origin != () && document.origin.path != ()
            && document.origin.path.ends_with(SCENE_FILE) {
            this.doc = document.doc_id;
        }
    }
    this.doc != ()
}

fn author_absent(me) {
    let result = cmd("ApplyUsdOps", #{doc_id: this.doc, parent_gen: (),
        label: "Reference an absent layer", ops: [reference_op("Absent", ABSENT)]});
    if result == () || result.id == () { throw "the absent-reference edit was not admitted"; }
    this.absent_id = result.id;
}

fn settled(id) { command_result(id).status != "pending" }

fn absent_settled(me) { settled(this.absent_id) }

fn absent_diagnosed(me) {
    let report = query("RuntimeDiagnostics", #{});
    if report == () || report.findings == () { return false; }
    for finding in report.findings {
        if finding.code == "USD_COMPOSITION_MISSING_DEPENDENCY"
            && finding.subject.contains("usd_absent_reference_target.usda") {
            return true;
        }
    }
    false
}

fn verify_absent(me) {
    let result = command_result(this.absent_id);
    this.checks.push(t_true(result.status == "applied" && result.ok == true,
        "an arc to an absent layer is an applied edit: " + result.to_string()));
    this.checks.push(t_true(exists(this.doc, ROOT + "/Absent"),
        "the referencing prim is authored while its arc stays unresolved"));
    this.before = usd_document_generation(this.doc);
    let escaping = cmd("ApplyUsdOps", #{doc_id: this.doc, parent_gen: (),
        label: "Reference a layer outside the library", ops: [reference_op("Escaping", ESCAPING)]});
    if escaping == () || escaping.id == () { throw "the escaping-reference edit was not admitted"; }
    this.escaping_id = escaping.id;
}

fn escaping_settled(me) { settled(this.escaping_id) }

fn verify_escaping(me) {
    let result = command_result(this.escaping_id);
    this.checks.push(t_true(result.status == "rejected" && result.ok == false
        && usd_document_generation(this.doc) == this.before
        && !exists(this.doc, ROOT + "/Escaping"),
        "an unreadable dependency still rejects the edit atomically: " + result.to_string()));
    this.done = true;
    report_verdict(this.checks, "USD ABSENT REFERENCE AUTHORING", "USD_ABSENT_REFERENCE_AUTHORING");
}

fn task(me, ctx) {
    seq([wait_until(Fn("find_document")), once(Fn("author_absent")),
        wait_until(Fn("absent_settled")), wait_until(Fn("absent_diagnosed")),
        once(Fn("verify_absent")), wait_until(Fn("escaping_settled")),
        once(Fn("verify_escaping"))])
}

fn on_event(me, evt, ctx) {
    if evt.name == "TASK_FAILED" && !this.done {
        this.checks.push(t_true(false, "authoring task failed: " + evt.value));
        this.done = true;
        report_verdict(this.checks, "USD ABSENT REFERENCE AUTHORING", "USD_ABSENT_REFERENCE_AUTHORING");
    }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed > 30.0 {
        this.checks.push(t_true(false, "absent-reference authoring timed out"));
        this.done = true;
        report_verdict(this.checks, "USD ABSENT REFERENCE AUTHORING", "USD_ABSENT_REFERENCE_AUTHORING");
    }
}
