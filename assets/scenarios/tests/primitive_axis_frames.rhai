// @timing presentation
// The drawn axis of `UsdGeom` primitives whose own frame has other users, in
// the running scene and in the editor preview, as one windowed editor test.
//
// A Cylinder, Cone, Capsule or Plane is generated along +Y and turned onto its
// authored `axis`. That turn belongs to the mesh: prim children, a rigid body
// and a wheel use the prim's authored frame. The subjects are
//   * the wheels of a Crater Cup rover, whose visible tread and rim are
//     children of a hidden Cylinder wheel,
//   * a capsule body that lies along X on flat ground, whose collider must lie
//     along the same axis as its mesh,
//   * a post with a prim child, and
//   * two childless posts: one gains its first child and one is rotated by live
//     document edits.
//
// The negative case: the same check on the wheel's own frame must fail for
// every wheel, so the check tells a mesh axis from the frame that carries it.
const TEST_KIND = "editor";

const VERDICT = "PRIMITIVE_AXIS_FRAMES";

fn root() { "/PrimitiveAxisFrames" }
fn preview_id() { 15871 }
fn corners() { ["FL", "FR", "RL", "RR"] }
fn wheel(corner) { `${root()}/Rover/Suspension_${corner}/Wheel_${corner}` }

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectUsdDocument", "InspectUsdViewport", "ListOpenDocuments",
           "ReadExposures", "ReadPresentationComponent"],
       required_inputs: [] }
}

// Column `c` of a serialized `GlobalTransform` (twelve numbers), as a unit
// vector. Column 1 is the axis a generated primitive runs along.
fn column(value, c) {
    let v = [value[3 * c], value[3 * c + 1], value[3 * c + 2]];
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !(length > 0.0) { throw `degenerate transform ${value}`; }
    [v[0] / length, v[1] / length, v[2] / length]
}

fn alignment(a, b) { (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]).abs() }

fn posts() { [root() + "/Post", root() + "/Post/Band", root() + "/Plain", root() + "/Turned"] }

fn drawn_paths() {
    let paths = posts();
    for corner in corners() {
        paths.push(wheel(corner) + "/Alloy/Tread");
        paths.push(wheel(corner) + "/Alloy/Rim");
    }
    paths
}

fn wheel_paths() {
    let paths = [];
    for corner in corners() { paths.push(wheel(corner)); }
    paths
}

fn read(paths, drawn, preview) {
    request_query("ReadPresentationComponent",
        #{ paths: paths, component: "GlobalTransform", drawn: drawn, preview: preview })
}

// `()` while a read is pending or a prim is not projected yet.
fn answer(id) {
    let found = query_answer(id);
    if found.status == "pending" { return (); }
    if found.ok != true { return #{ data: () }; }
    for path in found.data.keys() {
        if found.data[path] == () { return #{ data: () }; }
    }
    found
}

fn wheel_checks(drawn, frames, place) {
    let checks = [];
    for corner in corners() {
        // The wheel's axle is the X axis of its authored frame.
        let axle = column(frames[wheel(corner)], 0);
        for part in ["Tread", "Rim"] {
            let shown = alignment(column(drawn[wheel(corner) + "/Alloy/" + part], 1), axle);
            checks.push(t_true(shown > 0.999,
                `${place}: ${corner} ${part} is drawn along its axle (|cos| ${shown})`));
        }
        let frame = alignment(column(frames[wheel(corner)], 1), axle);
        checks.push(t_true(frame < 0.5,
            `${place}: negative case, the ${corner} wheel frame's Y axis is not its axle (|cos| ${frame})`));
    }
    checks
}

fn post_checks(drawn, along, place) {
    let checks = [];
    for path in along.keys() {
        let shown = alignment(column(drawn[path], 1), along[path]);
        checks.push(t_true(shown > 0.999, `${place}: ${path} is drawn along ${along[path]} (|cos| ${shown})`));
    }
    checks
}

fn along_x() {
    let along = #{};
    for path in posts() { along[path] = [1.0, 0.0, 0.0]; }
    along
}

fn document_id() {
    for document in query("ListOpenDocuments").open_documents {
        if document.kind != "usd" { continue; }
        let found = query("InspectUsdDocument", #{ doc_id: document.doc_id, path: root() });
        if found != () && found.ok != false && found.prim != () && found.prim.exists {
            return document.doc_id;
        }
    }
    ()
}

fn on_start(me, ctx) {
    this.checks = [];
    this.phase = "settle";
    this.done = false;
    this.read = ();
    this.doc = ();
    this.command = ();
    this.from = ();
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(5400) {
        this.done = true;
        this.checks.push(t_true(false, `timed out in phase ${this.phase}`));
        report_verdict(this.checks, "PRIMITIVE AXIS FRAMES", VERDICT);
        return;
    }
    let now = clock_snapshot().admitted_sim_elapsed_s;

    if this.phase == "settle" {
        if this.from == () { this.from = now; }
        if now - this.from < 4.0 { return; }
        this.phase = "live";
        return;
    }

    if this.phase == "live" || this.phase == "steered" {
        if this.phase == "steered" {
            drive(find_path(root() + "/Rover"), 0.3, 0.6);
            if now - this.from < 2.0 { return; }
        }
        if this.read == () {
            this.read = #{ drawn: read(drawn_paths() + [root() + "/Lying", root() + "/Ground"], true, false),
                frames: read(wheel_paths(), false, false) };
            return;
        }
        let drawn = answer(this.read.drawn);
        let frames = answer(this.read.frames);
        if drawn == () || frames == () { return; }
        this.read = ();
        if drawn.data == () || frames.data == () { return; }
        this.checks += wheel_checks(drawn.data, frames.data, this.phase);
        if this.phase == "live" {
            this.checks += post_checks(drawn.data, along_x(), "live");
            // The capsule body rests on a side of radius 0.4. The window draws
            // around a moving origin, so its height is taken from the ground's.
            // A collider turned twice stands upright and rests at 1.0, or falls
            // over and lays the drawn axis upright.
            let lying = drawn.data[root() + "/Lying"];
            this.checks.push(t_true(column(lying, 1)[1].abs() < 0.05,
                `the capsule body is drawn lying (axis ${column(lying, 1)})`));
            let height = lying[10] - drawn.data[root() + "/Ground"][10];
            this.checks.push(t_true((height - 0.4).abs() < 0.03,
                `the capsule body rests on its side (height ${height})`));
            this.from = now;
            this.phase = "steered";
            return;
        }
        drive(find_path(root() + "/Rover"), 0.0, 0.0);
        this.doc = document_id();
        if this.doc == () { throw "the test scene has no open document"; }
        let opened = assembly_ui::open_session(preview_id(), this.doc, "@root@");
        if opened == () || opened.ok == false { throw `the preview was refused: ${opened}`; }
        this.phase = "preview";
        return;
    }

    if this.phase == "preview" || this.phase == "edited" {
        let viewport = this.window_query("viewport", "InspectUsdViewport", #{});
        if viewport == () { return; }
        let ready = false;
        let generation = assembly_edit::describe(this.doc).generation;
        for preview in viewport.previews {
            if preview.preview.to_string() == preview_id().to_string() {
                ready = preview.projection_ready && preview.projected_generation == generation;
            }
        }
        if !ready { return; }
        this.phase += "_read";
        return;
    }

    if this.phase == "preview_read" {
        if this.read == () {
            this.read = #{ drawn: read(drawn_paths(), true, true),
                frames: read(wheel_paths(), false, true) };
            return;
        }
        let drawn = answer(this.read.drawn);
        let frames = answer(this.read.frames);
        if drawn == () || frames == () { return; }
        this.read = ();
        if drawn.data == () || frames.data == () { return; }
        this.checks += wheel_checks(drawn.data, frames.data, "preview");
        this.checks += post_checks(drawn.data, along_x(), "preview");
        this.command = assembly_edit::batch(this.doc, "Give a post a child and turn another", [
            #{ AddPrim: #{ edit_target: "@root@", parent_path: root() + "/Plain", name: "Collar",
                type_name: "Cylinder", reference: (), reference_prim_path: () } },
            #{ SetAttribute: #{ edit_target: "@root@", path: root() + "/Plain/Collar",
                name: "axis", type_name: "token", value: "\"X\"" } },
            #{ SetRotate: #{ edit_target: "@root@", path: root() + "/Turned", value: [0.0, 90.0, 0.0] } },
        ], assembly_edit::describe(this.doc).generation).id;
        this.phase = "editing";
        return;
    }

    if this.phase == "editing" {
        let result = command_result(this.command);
        if result.status == "pending" { return; }
        if result.ok != true { throw `the edit was refused: ${result.error}`; }
        this.phase = "edited";
        return;
    }

    // phase "edited_read": the same two posts in the scene and in the preview.
    if this.read == () {
        let paths = [root() + "/Plain", root() + "/Plain/Collar", root() + "/Turned"];
        this.read = #{ live: read(paths, true, false), preview: read(paths, true, true) };
        return;
    }
    let live = answer(this.read.live);
    let preview = answer(this.read.preview);
    if live == () || preview == () { return; }
    this.read = ();
    if live.data == () || preview.data == () { return; }
    let along = #{};
    along[root() + "/Plain"] = [1.0, 0.0, 0.0];
    along[root() + "/Plain/Collar"] = [1.0, 0.0, 0.0];
    along[root() + "/Turned"] = [0.0, 0.0, 1.0];
    this.checks += post_checks(live.data, along, "live after edits");
    this.checks += post_checks(preview.data, along, "preview after edits");
    this.done = true;
    report_verdict(this.checks, "PRIMITIVE AXIS FRAMES", VERDICT);
}
