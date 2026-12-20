// @timing presentation
// Box selection gate. A primary drag on the main 3D view reaches the scene
// interaction policy, which draws a selection box and selects the outermost
// selectable roots inside it on release. Shift extends and Ctrl removes, like
// a click. A drag is not a click: a small Shift-drag on one cube that leaves
// its centre outside the box adds nothing, while a Shift-click on the same
// cube adds it.
const TEST_KIND = "editor";
const ROOT = "/BoxSelect";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "InspectSelection", "ReadExposures"], required_inputs: [] }
}

fn cube(name) { find_path(ROOT + "/" + name) }
fn screen(name) { viewport_position(cube(name)) }

fn has_id(ids, id) {
    for candidate in ids {
        if candidate == id { return true; }
    }
    false
}

fn expect_selection(label, names) {
    let actual = query("InspectSelection", #{}).selected;
    let same = actual.len() == names.len();
    for name in names {
        if !has_id(actual, cube(name)) { same = false; }
    }
    this.checks.push(t_true(same, label + " (expected " + names + ", selected " + actual + ")"));
}

fn projected() {
    screen("A") != () && screen("B") != () && screen("C") != ()
}

// Drag the box stored in `this[name]` (measured after projection) in three
// frames, holding an optional modifier key.
fn drag_box(name, key) {
    seq([
        once(|m| {
            let from = this[name][0];
            input_focus(true);
            if key != () { input_key_press(key); }
            input_pointer_move(from[0], from[1]);
        }),
        next_input_frame(),
        once(|m| { let from = this[name][0]; input_pointer_press("primary", from[0], from[1]); }),
        next_input_frame(),
        once(|m| {
            let from = this[name][0]; let to = this[name][1];
            input_pointer_move((from[0] + to[0]) / 2.0, (from[1] + to[1]) / 2.0);
        }),
        next_input_frame(),
        once(|m| { let to = this[name][1]; input_pointer_move(to[0], to[1]); }),
        next_input_frame(),
        once(|m| { let to = this[name][1]; input_pointer_release("primary", to[0], to[1]); }),
        next_input_frame(),
        once(|m| { if key != () { input_key_release(key); } }),
        next_input_frame(),
        next_input_frame(),
    ])
}

fn task(me, ctx) {
    seq([
        wait_until(|m| query("GetReadiness").ready && projected()),
        once(|m| {
            this.checks = [];
        }),
        wait_until(|m| {
            let result = this.window_command("bad", "SetViewportRect",
                #{ key: "box_select.test", rect: [1.0, 2.0, 3.0] });
            if result == () { return false; }
            this.checks.push(t_true(!result.ok, "a rectangle without four values is rejected"));
            true
        }),
        wait_until(|m| {
            let result = this.window_command("unnamed", "SetViewportRect", #{ key: "", rect: [] });
            if result == () { return false; }
            this.checks.push(t_true(!result.ok, "a rectangle without a key is rejected"));
            true
        }),
        // The window reports its camera to the simulation on a later update.
        wait_until(|m| projected()),
        once(|m| {
            let a = screen("A"); let b = screen("B"); let c = screen("C");
            this.a = a; this.b = b; this.c = c;
            let top = [a[1], b[1], c[1]];
            top.sort();
            // A box around A and B that stops halfway to C.
            this.box_ab = [[a[0] - 80.0, top[0] - 80.0], [(b[0] + c[0]) / 2.0, top[2] + 80.0]];
            this.box_c = [[(b[0] + c[0]) / 2.0, top[0] - 80.0], [c[0] + 80.0, top[2] + 80.0]];
            this.box_a = [[a[0] - 60.0, top[0] - 80.0], [(a[0] + b[0]) / 2.0, top[2] + 80.0]];
            // A small drag on A's face whose box leaves A's centre outside.
            this.inner_a = [[a[0] + 6.0, a[1] + 6.0], [a[0] + 26.0, a[1] + 26.0]];
            this.expect_selection("nothing is selected before the first drag", []);
        }),
        drag_box("box_ab", ()),
        once(|m| {
            this.expect_selection("a box around A and B selects both", ["A", "B"]);
            this.checks.push(t_true(query("InspectSelection", #{}).gizmo, "a box selection shows the gizmo"));
        }),
        drag_box("box_c", "ShiftLeft"),
        once(|m| this.expect_selection("Shift extends the selection with C", ["A", "B", "C"])),
        drag_box("box_a", "ControlLeft"),
        once(|m| this.expect_selection("Ctrl removes A", ["B", "C"])),
        drag_box("inner_a", "ShiftLeft"),
        once(|m| this.expect_selection("a Shift-drag that ends on A is not a Shift-click on A", ["B", "C"])),
        once(|m| { input_focus(true); input_key_press("ShiftLeft"); input_pointer_move(this.a[0], this.a[1]); }),
        next_input_frame(),
        once(|m| input_click("primary", this.a[0], this.a[1])),
        next_input_frame(),
        once(|m| input_key_release("ShiftLeft")),
        next_input_frame(),
        next_input_frame(),
        once(|m| {
            this.expect_selection("a Shift-click on A still extends the selection with A", ["A", "B", "C"]);
            report_verdict(this.checks, "Box select", "BOX_SELECT");
        }),
    ])
}
