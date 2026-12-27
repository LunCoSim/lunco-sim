// What a scene reload takes from disk and what it keeps from the open
// documents, as one windowed editor scene test.
//
// The scene references vehicle.usda, which references part.usda. The first run
// opens the vehicle document, switches the inherited Pack off, saves it and
// restarts the scene. The restart runs this program again. The vehicle document
// is still open then, which is how the second run knows itself: it requires the
// reloaded scene to have no Pack, as a cold open of the saved files has none.
// Then it takes the edit back, saves, and requires the Pack again.
//
// Next it writes the scene file itself behind the open, clean scene document, as
// an external program does, with one more cube, and restarts. The third run
// requires that cube: a clean document is read again from disk. It adds a cube
// to the document without saving, writes yet another version of the file and
// restarts. The fourth run requires the unsaved cube and not the one on disk: a
// document with unsaved edits is kept.
//
// The first run is the negative case for the saved edit: the same check finds a
// live Pack before it. The fourth run is the negative case for the file on disk.
// Every path out restores both files. A restart starts the checks afresh, so a
// run that restarts reports a failed check at once instead of recording it.
const TEST_KIND = "editor";

const PACK = "/SavedReferenceReload/Vehicle/Part/Pack";
const BODY = "/SavedReferenceReload/Vehicle/Part/Body";
const VEHICLE_PACK = "/Vehicle/Part/Pack";
const VEHICLE_BODY = "/Vehicle/Part/Body";
const FROM_DISK = "/SavedReferenceReload/FromDisk";
const UNSAVED = "/SavedReferenceReload/Unsaved";
const REFUSED = "/SavedReferenceReload/Refused";
const SCENE_FILE = "saved_reference_reload.usda";
const WINDOW_FRAMES = 1800;
// `SaveSourceText` answers before its write is done.
const WRITE_FRAMES = 60;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "InspectUsdDocument", "ListOpenDocuments", "QueryUsdPrim", "ReadExposures"], required_inputs: [] }
}

// The checked-in text of the scene file, with `extra` as its last prims.
fn scene_text(extra) {
    `#usda 1.0
(
    defaultPrim = "SavedReferenceReload"
    upAxis = "Y"
    metersPerUnit = 1.0
)

def Xform "SavedReferenceReload"
{
    def Xform "Vehicle" (
        prepend references = @vehicle.usda@</Vehicle>
    )
    {
    }
    def Scope "Scenario" (
        prepend apiSchemas = ["LunCoProgramAPI"]
    )
    {
        uniform token info:implementationSource = "sourceAsset"
        uniform asset info:sourceAsset = @lunco://scenarios/tests/saved_reference_reload.rhai@
    }
${extra}}
`
}

fn cube(name) {
    `    def Cube "${name}"
    {
    }
`
}

fn open_doc(title) {
    for document in query("ListOpenDocuments").open_documents {
        if document.kind == "usd" && document.title == title { return document.doc_id; }
    }
    ()
}

// Whether the vehicle document is composed with part.usda, the only layer that
// defines the Body. Opening a file answers before its references are loaded.
fn vehicle_composed(doc) {
    let body = query("QueryUsdPrim", #{ doc_id: doc, path: VEHICLE_BODY });
    body != () && body.attrs != ()
}

fn dirty(doc) { query("InspectUsdDocument", #{ doc_id: doc }).dirty }

fn on_start(me, ctx) {
    this.checks = [];
    this.done = false;
    this.leaving = false;
    this.doc = open_doc("vehicle");
    this.written_at = ();
    this.phase = if this.doc == () { "before" } else { "reloaded" };
}

// Restore the files, and report once they are written.
fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    if failure != "" && this.doc != () {
        cmd("ApplyUsdOp", #{ doc_id: this.doc, op: #{ ClearActive: #{ edit_target: "@root@", path: VEHICLE_PACK } } });
        cmd("SaveDocument", #{ doc_id: this.doc });
    }
    cmd("SaveSourceText", scene_file(""));
    this.leaving = true;
    this.left_at = this.window_beats;
}

fn scene_file(extra) {
    #{ twin_root: twin_root(), relative_path: SCENE_FILE, text: scene_text(extra), update: false }
}

// Write the scene file behind its open document, wait for the write, restart.
fn write_and_restart(extra) {
    if this.written_at == () {
        let written = this.window_command("write", "SaveSourceText", scene_file(extra));
        if written == () { return; }
        if written.ok != true { this.finish("the scene file was not written: " + written); return; }
        this.written_at = this.window_beats;
    }
    if this.window_beats - this.written_at > WRITE_FRAMES { this.phase = "restart"; }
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
    let overdue = this.window_overdue(WINDOW_FRAMES);
    if this.leaving {
        if this.window_beats - this.left_at <= WRITE_FRAMES { return; }
        this.done = true;
        report_verdict(this.checks, "SAVED REFERENCE RELOAD", "SAVED_REFERENCE_RELOAD");
        return;
    }
    if overdue { this.finish("timed out in phase " + this.phase); return; }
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
            this.doc = open_doc("vehicle");
            if this.doc != () && vehicle_composed(this.doc) { this.phase = "remove"; }
        }
        "remove" => this.edit_and_save(#{ SetActive: #{ edit_target: "@root@", path: VEHICLE_PACK, active: false } }, "restart"),
        "restart" => {
            cmd("RestartScene", #{});
            this.phase = "restarting";
        }
        // Each restart runs this program again; what the scene holds tells which
        // restart it was.
        "reloaded" => {
            if find_path(UNSAVED) >= 0 {
                this.checks.push(t_true(find_path(REFUSED) < 0 && find_path(FROM_DISK) >= 0,
                    "a scene document with unsaved edits is kept over the file on disk"));
                this.checks.push(t_true(dirty(open_doc("saved_reference_reload")) == true, "its edits are still unsaved"));
                this.finish("");
                return;
            }
            if find_path(REFUSED) >= 0 { this.finish("the file on disk replaced a document with unsaved edits"); return; }
            if find_path(FROM_DISK) >= 0 {
                if dirty(open_doc("saved_reference_reload")) != false {
                    this.finish("a clean scene document read again from disk is not clean");
                    return;
                }
                this.phase = "edit";
                return;
            }
            if find_path(PACK) >= 0 {
                this.finish("the reload shows neither the saved vehicle edit nor the scene file on disk");
                return;
            }
            if dirty(this.doc) != false { this.finish("the vehicle edit is not saved"); return; }
            this.phase = "restore";
        }
        "restore" => this.edit_and_save(#{ ClearActive: #{ edit_target: "@root@", path: VEHICLE_PACK } }, "restored"),
        "restored" => {
            if find_path(PACK) < 0 { return; }
            if dirty(open_doc("saved_reference_reload")) != false { this.finish("the scene document is not clean"); return; }
            this.phase = "write";
        }
        "write" => this.write_and_restart(cube("FromDisk")),
        "edit" => {
            let edit = this.window_command("unsaved", "ApplyUsdOp", #{ doc_id: open_doc("saved_reference_reload"),
                op: #{ AddPrim: #{ edit_target: "@root@", parent_path: "/SavedReferenceReload", name: "Unsaved",
                    type_name: "Cube", reference: (), reference_prim_path: () } } });
            if edit == () { return; }
            if edit.ok != true { this.finish("scene edit refused: " + edit); return; }
            this.phase = "write over";
        }
        "write over" => this.write_and_restart(cube("Refused")),
    }
}
