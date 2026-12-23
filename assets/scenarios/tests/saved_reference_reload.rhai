// A saved edit to a referenced USD layer survives a scene reload, as one
// windowed editor scene test.
//
// The scene references vehicle.usda, which references part.usda. The first run
// opens the vehicle document, switches the inherited Pack off, saves it and
// restarts the scene. The restart runs this program again. The vehicle document
// is still open then, which is how the second run knows itself: it requires the
// reloaded scene to have no Pack, as a cold open of the saved files has none.
// Then it takes the edit back, saves, and requires the Pack again.
//
// The first run is the negative case: the same check finds a live Pack before
// the edit. Every path out restores vehicle.usda.
const TEST_KIND = "editor";

const PACK = "/SavedReferenceReload/Vehicle/Part/Pack";
const BODY = "/SavedReferenceReload/Vehicle/Part/Body";
const VEHICLE_PACK = "/Vehicle/Part/Pack";
const WINDOW_FRAMES = 1800;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "InspectUsdDocument", "ListOpenDocuments", "ReadExposures"], required_inputs: [] }
}

fn vehicle_doc() {
    for document in query("ListOpenDocuments").open_documents {
        if document.kind == "usd" && document.title == "vehicle" { return document.doc_id; }
    }
    ()
}

fn on_start(me, ctx) {
    this.checks = [];
    this.done = false;
    this.doc = vehicle_doc();
    this.phase = if this.doc == () { "before" } else { "reloaded" };
}

fn finish(failure) {
    if failure != "" {
        this.checks.push(t_true(false, failure));
        if this.doc != () {
            cmd("ApplyUsdOp", #{ doc_id: this.doc, op: #{ ClearActive: #{ edit_target: "@root@", path: VEHICLE_PACK } } });
            cmd("SaveDocument", #{ doc_id: this.doc });
        }
    }
    this.done = true;
    report_verdict(this.checks, "SAVED REFERENCE RELOAD", "SAVED_REFERENCE_RELOAD");
}

// Apply one operation to the vehicle, save it, then move to `next`.
fn edit_and_save(op, next) {
    if this.edited != true {
        let edit = this.window_command("edit", "ApplyUsdOp", #{ doc_id: this.doc, op: op });
        if edit == () { return; }
        if edit.ok != true { this.finish("vehicle edit refused: " + edit); return; }
        this.edited = true;
    }
    let saved = this.window_command("save", "SaveDocument", #{ doc_id: this.doc });
    if saved == () { return; }
    if saved.ok != true { this.finish("vehicle save refused: " + saved); return; }
    this.edited = false;
    this.phase = next;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(WINDOW_FRAMES) { this.finish("timed out in phase " + this.phase); return; }
    if query("GetReadiness").ready != true || find_path(BODY) < 0 { return; }
    switch this.phase {
        "before" => {
            if find_path(PACK) < 0 { return; }
            this.phase = "open";
        }
        "open" => {
            let opened = this.window_command("open", "OpenUsdSourceDocument", #{ source: "twin://" + twin_source_identity() + "/vehicle.usda" });
            if opened == () { return; }
            if opened.ok != true { this.finish("vehicle.usda did not open: " + opened); return; }
            this.phase = "opened";
        }
        "opened" => {
            this.doc = vehicle_doc();
            if this.doc != () { this.phase = "remove"; }
        }
        "remove" => this.edit_and_save(#{ SetActive: #{ edit_target: "@root@", path: VEHICLE_PACK, active: false } }, "restart"),
        "restart" => {
            cmd("RestartScene", #{});
            this.phase = "restarting";
        }
        "reloaded" => {
            this.checks.push(t_true(query("InspectUsdDocument", #{ doc_id: this.doc }).dirty == false,
                "the vehicle edit is saved"));
            this.checks.push(t_true(find_path(PACK) < 0, "the reloaded scene has no Pack: " + find_path(PACK)));
            this.phase = "restore";
        }
        "restore" => this.edit_and_save(#{ ClearActive: #{ edit_target: "@root@", path: VEHICLE_PACK } }, "restored"),
        "restored" => {
            if find_path(PACK) < 0 { return; }
            this.checks.push(t_true(true, "the Pack is back once the edit is taken back"));
            this.finish("");
        }
    }
}
