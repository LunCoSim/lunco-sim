// @timing presentation
// Box selection gate. A primary drag on the main 3D view reaches the scene
// interaction policy, which draws a selection box and selects the outermost
// selectable roots inside it on release. Shift extends and Ctrl removes, like
// a click. A plain drag selects in an editor perspective; in the simulation
// perspective it is the Twin's and selects nothing. A drag is not a click: a small Shift-drag on one cube that leaves
// its centre outside the box adds nothing, while a Shift-click on the same
// cube adds it.
const TEST_KIND = "editor";
const ROOT = "/BoxSelect";
const SETTLE_FRAMES = 30;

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

// Wait until the selection is `names`, or until the window has had ample
// frames to apply a gesture and report it back; then check it.
fn settled_selection(label, names) {
    this.settle_label = label;
    this.settle_names = names;
}
fn selection_matches() {
    let actual = query("InspectSelection", #{}).selected;
    if actual.len() != this.settle_names.len() { return false; }
    for name in this.settle_names {
        if !has_id(actual, cube(name)) { return false; }
    }
    true
}
fn settle(label, names) {
    seq([
        once(|m| { this.settled_selection(label, names); this.input_frame_samples = 0; }),
        once(Fn("begin_input_frame_boundary")),
        step(Fn("advance_input_frame_boundary"), |m| this.selection_matches() || this.input_frame_samples > SETTLE_FRAMES),
        once(|m| this.expect_selection(this.settle_label, this.settle_names)),
    ])
}

// For a gesture that must change nothing, wait out all those frames first.
fn hold(label, names) {
    seq([
        once(|m| { this.settled_selection(label, names); this.input_frame_samples = 0; }),
        once(Fn("begin_input_frame_boundary")),
        step(Fn("advance_input_frame_boundary"), |m| this.input_frame_samples > SETTLE_FRAMES),
        once(|m| this.expect_selection(this.settle_label, this.settle_names)),
    ])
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
        // The window answers a position request with a later frame.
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
        // A newly shown window takes the desktop's focus changes in its first
        // frames, which would cancel a gesture in flight.
        once(|m| input_focus(true)),
        next_input_frame(),
        next_input_frame(),
        next_input_frame(),
        next_input_frame(),
        next_input_frame(),
        drag_box("box_ab", "ShiftLeft"),
        settle("a Shift box around A and B selects both", ["A", "B"]),
        once(|m| {
            this.checks.push(t_true(query("InspectSelection", #{}).gizmo, "a box selection shows the gizmo"));
        }),
        drag_box("box_c", "ShiftLeft"),
        settle("Shift extends the selection with C", ["A", "B", "C"]),
        drag_box("box_a", "ControlLeft"),
        settle("Ctrl removes A", ["B", "C"]),
        drag_box("inner_a", "ShiftLeft"),
        hold("a Shift-drag that ends on A is not a Shift-click on A", ["B", "C"]),
        once(|m| { input_focus(true); input_key_press("ShiftLeft"); input_pointer_move(this.a[0], this.a[1]); }),
        next_input_frame(),
        once(|m| input_click("primary", this.a[0], this.a[1])),
        next_input_frame(),
        once(|m| input_key_release("ShiftLeft")),
        next_input_frame(),
        next_input_frame(),
        settle("a Shift-click on A still extends the selection with A", ["A", "B", "C"]),
        wait_until(|m| projected()),
        once(|m| {
            let a = screen("A"); let b = screen("B");
            this.view_box = [[a[0] - 80.0, a[1] - 80.0], [b[0] + 20.0, b[1] + 80.0]];
        }),
        drag_box("view_box", ()),
        hold("a plain drag in the View perspective selects nothing", ["A", "B", "C"]),
        wait_until(|m| projected()),
        once(|m| {
            // A plain box in an editor perspective replaces the selection. Its
            // panels offset the 3D view from the window, so the policy gets
            // the editor-mode context directly.
            let c = screen("C");
            let handled = scene_interaction::on_drag(#{
                phase: "end", button: "primary", scene_interaction_mode: "editor",
                pointer_intents: ["selection.replace"],
                min: [c[0] - 40.0, c[1] - 40.0], max: [c[0] + 40.0, c[1] + 40.0],
                candidates: [
                    #{ entity_id: cube("A"), position: screen("A"), nested: false },
                    #{ entity_id: cube("C"), position: c, nested: false },
                ],
            });
            this.checks.push(t_true(handled.action == "selection_box", "the policy takes a plain editor box: " + handled));
        }),
        // The window applies the selection and reports it back.
        next_input_frame(),
        next_input_frame(),
        next_input_frame(),
        wait_until(|m| query("InspectSelection", #{}).selected.len() == 1),
        once(|m| {
            this.expect_selection("a plain editor box replaces the selection with C", ["C"]);
            report_verdict(this.checks, "Box select", "BOX_SELECT");
        }),
    ])
}
