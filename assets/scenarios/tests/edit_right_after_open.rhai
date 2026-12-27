// An edit issued in the step a document is first listed, as one windowed
// editor scene test.
//
// vehicle.usda references part.usda, the only layer that defines the Body. The
// document is listed before that reference is loaded and before the window's
// preview has mounted its stage. Each round opens the document, moves the Body
// at once, requires the edit to be accepted and to be in the document, and
// closes the document without saving. The rounds repeat because the preview
// mounts at a different moment of the edit's preparation each time.
//
// The negative case is the same edit against the document closed last: it must
// be refused, and the reason must say that the document is not open.
const TEST_KIND = "editor";

const SOURCE = "lunco://scenes/tests/editor/saved_reference_reload/vehicle.usda";
const BODY = "/Vehicle/Part/Body";
const ROUNDS = 5;
const WINDOW_FRAMES = 1800;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ListOpenDocuments", "QueryUsdPrim", "ReadExposures"], required_inputs: [] }
}

fn open_doc(title) {
    for document in query("ListOpenDocuments").open_documents {
        if document.kind == "usd" && document.title == title { return document.doc_id; }
    }
    ()
}

fn on_start(me, ctx) {
    this.checks = [];
    this.done = false;
    this.round = 1;
    this.doc = ();
    this.phase = "ready";
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    if this.doc != () { cmd("CloseDocument", #{ doc_id: this.doc }); }
    this.done = true;
    report_verdict(this.checks, "EDIT RIGHT AFTER OPEN", "EDIT_RIGHT_AFTER_OPEN");
}

// Move the Body to the height of this round. Returns () while it is pending.
fn move_body() {
    this.window_command("edit", "ApplyUsdOp", #{ doc_id: this.doc,
        op: #{ SetTranslate: #{ edit_target: "@root@", path: BODY, value: [0.0, 1.0 * this.round, 0.0] } } })
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(WINDOW_FRAMES) {
        this.finish("timed out in round " + this.round + ", phase " + this.phase);
        return;
    }
    if this.phase == "ready" {
        if query("GetReadiness").ready != true { return; }
        if open_doc("vehicle") != () { this.finish("vehicle.usda is open before the test opens it"); return; }
        this.phase = "open";
    }
    if this.phase == "open" {
        // The document can be listed before the answer to this command is read,
        // so the listing alone decides when to edit.
        this.opening = cmd("OpenUsdSourceDocument", #{ source: SOURCE }).id;
        this.phase = "listed";
        return;
    }
    if this.phase == "listed" {
        this.doc = open_doc("vehicle");
        if this.doc == () {
            let opened = command_result(this.opening);
            if opened.status != "pending" && opened.ok != true {
                this.finish("round " + this.round + ": vehicle.usda did not open: " + opened);
            }
            return;
        }
        // No return: the edit goes out in this same step.
        this.phase = "edit";
    }
    if this.phase == "edit" {
        let edit = this.move_body();
        if edit == () { return; }
        if edit.ok != true {
            this.finish("round " + this.round + ": the edit right after opening was refused: " + edit);
            return;
        }
        this.checks.push(t_true(true, "round " + this.round + ": the edit is accepted"));
        this.phase = "moved";
    }
    if this.phase == "moved" {
        let body = query("QueryUsdPrim", #{ doc_id: this.doc, path: BODY });
        if body == () || body.attrs == () { return; }
        let position = body.attrs["xformOp:translate"];
        if position == () || position[1] != 1.0 * this.round { return; }
        this.checks.push(t_true(true, "round " + this.round + ": the document holds the edit"));
        cmd("CloseDocument", #{ doc_id: this.doc });
        this.phase = "closed";
        return;
    }
    if this.phase == "closed" {
        if open_doc("vehicle") != () { return; }
        if this.round < ROUNDS {
            this.round += 1;
            this.doc = ();
            this.phase = "open";
        } else {
            this.phase = "refused";
        }
        return;
    }
    if this.phase == "refused" {
        let edit = this.move_body();
        if edit == () { return; }
        this.checks.push(t_true(edit.ok != true && edit.to_string().contains("is not open"),
            "an edit of a closed document is refused as not open: " + edit));
        this.doc = ();
        this.finish("");
    }
}
