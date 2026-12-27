// A discard issued while the stage that composes its document changes, as one
// windowed editor scene test.
//
// vehicle.usda references part.usda, the only layer that defines the Body, half
// a metre up. A discard reads the file again and resets the document to it. The
// stage around the document may change during that read: the window's preview
// mounts a document that was just opened, and it projects an accepted edit.
//
// Each round opens the document, moves the Body, discards the move and requires
// the document to read as on disk, then closes it. An odd round also discards in
// the step the document is first listed, and discards the move once the document
// shows it. An even round discards the move in the step it is accepted. Every
// discard must be accepted. Nothing is saved.
//
// The negative case is a discard of the document closed last: it must be
// refused, and the reason must say that the document is unknown.
const TEST_KIND = "editor";

const SOURCE = "lunco://scenes/tests/editor/saved_reference_reload/vehicle.usda";
const BODY = "/Vehicle/Part/Body";
const DISK_HEIGHT = 0.5;
const ROUNDS = 6;
const WINDOW_FRAMES = 3600;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ListOpenDocuments", "QueryUsdPrim", "ReadExposures"], required_inputs: [] }
}

// The entry of the open USD document with this title, or ().
fn open_entry(title) {
    for document in query("ListOpenDocuments").open_documents {
        if document.kind == "usd" && document.title == title { return document; }
    }
    ()
}

// The height of the Body in the composed document, or () while it has none.
fn body_height(doc) {
    let body = query("QueryUsdPrim", #{ doc_id: doc, path: BODY });
    if body == () || body.attrs == () { return (); }
    let position = body.attrs["xformOp:translate"];
    if position == () { return (); }
    position[1]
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
    report_verdict(this.checks, "DISCARD RIGHT AFTER OPEN", "DISCARD_RIGHT_AFTER_OPEN");
}

// Discard the document. Returns true once the discard is accepted, false while
// it is pending and after a refusal, which ends the test.
fn discard(moment) {
    let result = this.window_command("discard", "DiscardDocument", #{ doc_id: this.doc });
    if result == () { return false; }
    if result.ok != true {
        this.finish("round " + this.round + ": the discard " + moment + " was refused: " + result);
        return false;
    }
    this.checks.push(t_true(true, "round " + this.round + ": the discard " + moment + " is accepted"));
    true
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(WINDOW_FRAMES) {
        this.finish("timed out in round " + this.round + ", phase " + this.phase);
        return;
    }
    if this.phase == "ready" {
        if query("GetReadiness").ready != true { return; }
        if open_entry("vehicle") != () { this.finish("vehicle.usda is open before the test opens it"); return; }
        this.phase = "open";
    }
    if this.phase == "open" {
        // The document can be listed before the answer to this command is read,
        // so the listing alone decides when to go on.
        this.opening = cmd("OpenUsdSourceDocument", #{ source: SOURCE }).id;
        this.phase = "listed";
        return;
    }
    if this.phase == "listed" {
        let entry = open_entry("vehicle");
        if entry == () {
            let opened = command_result(this.opening);
            if opened.status != "pending" && opened.ok != true {
                this.finish("round " + this.round + ": vehicle.usda did not open: " + opened);
            }
            return;
        }
        this.doc = entry.doc_id;
        // No return: the first command goes out in this same step.
        this.phase = if this.round % 2 == 1 { "discard opened" } else { "edit" };
    }
    if this.phase == "discard opened" {
        if !this.discard("right after opening") { return; }
        this.phase = "edit";
    }
    if this.phase == "edit" {
        let edit = this.window_command("edit", "ApplyUsdOp", #{ doc_id: this.doc,
            op: #{ SetTranslate: #{ edit_target: "@root@", path: BODY, value: [0.0, 1.0 * this.round, 0.0] } } });
        if edit == () { return; }
        if edit.ok != true {
            this.finish("round " + this.round + ": the edit was refused: " + edit);
            return;
        }
        // No return: an even round discards in the step the edit is accepted.
        this.phase = if this.round % 2 == 1 { "moved" } else { "discard edit" };
    }
    if this.phase == "moved" {
        if body_height(this.doc) != 1.0 * this.round { return; }
        this.checks.push(t_true(true, "round " + this.round + ": the document holds the edit"));
        this.phase = "discard edit";
    }
    if this.phase == "discard edit" {
        if !this.discard("of the edit") { return; }
        this.phase = "as on disk";
    }
    if this.phase == "as on disk" {
        let entry = open_entry("vehicle");
        if entry == () {
            this.doc = ();
            this.finish("round " + this.round + ": the discard closed the document");
            return;
        }
        if entry.dirty || body_height(this.doc) != DISK_HEIGHT { return; }
        this.checks.push(t_true(entry.doc_id == this.doc,
            "round " + this.round + ": the same document reads as on disk"));
        cmd("CloseDocument", #{ doc_id: this.doc });
        this.phase = "closed";
        return;
    }
    if this.phase == "closed" {
        if open_entry("vehicle") != () { return; }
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
        let refusal = this.window_command("discard", "DiscardDocument", #{ doc_id: this.doc });
        if refusal == () { return; }
        this.checks.push(t_true(refusal.ok != true && refusal.to_string().contains("unknown USD document"),
            "a discard of a closed document is refused as unknown: " + refusal));
        this.doc = ();
        this.finish("");
    }
}
