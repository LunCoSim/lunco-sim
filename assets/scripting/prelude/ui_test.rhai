// ── UI tests: task nodes for an interface the window draws ──────────────────
//
// A windowed test is a `seq` of these nodes, returned from `task(me, ctx)`:
//
//   fn task(me, ctx) {
//       seq([
//           ui_step("the panel opens", [
//               ui_do("FocusPanel", #{ id: "field-notes" }),
//               ui_see("field-notes", "its headline shows", |view| ui_text(view, "headline") == "Plot 7"),
//           ]),
//           ui_step("the button reports", [
//               ui_press("field-notes", "field-mark"),
//               ui_see("field-notes", "the action arrives", |view| this.actions == ["field.mark"]),
//           ]),
//           ui_finish("FIELD NOTES", "FIELD_NOTES"),
//       ])
//   }
//
// Steps have names and no numbers, so a step is added by adding a line. Every
// node waits for the window by itself: `ui_see` asks until `accept` holds,
// `ui_press` until the control can be pressed. A wait counts the window's
// answers, 900 unless `this.ui_patience` says otherwise, so the bound does not
// depend on how fast simulation time runs. The first wait that gives up records
// a failed check with the step's name and what the surface held, and every
// later node is skipped, so `ui_finish` reports at once.
//
// An `accept` closure takes what `InspectRuntimeUiNodes` returned for the
// surface (`nodes`, `issues`) and runs with the scenario state as `this`. A
// surface that is not mounted has no nodes. Each `ui_see` that holds is one
// passed check.

// Record a check under the name of the running step. Call as `this.ui_check`.
fn ui_check(ok, what) {
    if !("ui_checks" in this) { this.ui_checks = []; }
    let step = if "ui_step_name" in this { "[" + this.ui_step_name + "] " } else { "" };
    this.ui_checks.push(t_true(ok, step + what));
}

// Record a failure and skip the nodes that follow. Call as `this.ui_fail`.
fn ui_fail(what) {
    this.ui_check(false, what);
    this.ui_failed = true;
}

// A window command's result, or () while it is pending. Call as `this.ui_ask`.
fn ui_ask(name, params) {
    let result = this.window_command("ui", name, params);
    if result != () { this.ui_answers += 1; }
    result
}

// The node of a view with element `id`, or ().
fn ui_node(view, id) {
    for row in view.nodes { if row.id == id { return row; } }
    ()
}

// The node of a view with `role` and exact `label`, or ().
fn ui_labelled(view, role, label) {
    for row in view.nodes { if row.role == role && row.label == label { return row; } }
    ()
}

// The nodes of a view that are on screen.
fn ui_visible(view) { view.nodes.filter(|row| row.visible) }

// Whether the element `id` is on screen.
fn ui_shown(view, id) {
    let row = ui_node(view, id);
    row != () && row.visible
}

// The text of the element `id` while it is on screen, otherwise "".
fn ui_text(view, id) {
    let row = ui_node(view, id);
    if row != () && row.visible { row.text } else { "" }
}

// Whether the rectangle `[x, y, width, height]` lies within `area`, a map with
// `left`, `top`, `width` and `height`, to one pixel.
fn ui_inside(rect, area) {
    rect[0] >= area.left - 1.0 && rect[1] >= area.top - 1.0
        && rect[0] + rect[2] <= area.left + area.width + 1.0
        && rect[1] + rect[3] <= area.top + area.height + 1.0
}

fn __ui_held(view) {
    if view == () { return "nothing was read"; }
    "nodes " + view.nodes.map(|row| row.id + "/" + row.role + "/" + row.label + "=" + row.text + (if row.visible { "" } else { " hidden" }))
        + "; issues " + view.issues
}

// Wait until `done` holds, for at most the patience in window answers.
fn __ui_wait(what, done) {
    seq([
        once(|m| { this.ui_answers = 0; this.ui_view = (); }),
        wait_until(|m| {
            if "ui_failed" in this { return true; }
            if this.call(done) { return true; }
            let patience = if "ui_patience" in this { this.ui_patience } else { 900 };
            if this.ui_answers <= patience { return false; }
            this.ui_fail("gave up: " + what + "; " + __ui_held(this.ui_view));
            true
        }),
    ])
}

// Read the nodes of `surface` into `this.ui_view`. False while pending.
fn __ui_read(surface) {
    let seen = this.ui_ask("InspectRuntimeUiNodes", #{ surface: surface });
    if seen == () { return false; }
    this.ui_view = if seen.ok == true { seen.data } else { #{ nodes: [], issues: [] } };
    true
}

// A named part of the test: `nodes` in order.
fn ui_step(name, nodes) {
    seq([once(|m| { this.ui_step_name = name; print("UI STEP: " + name); })] + nodes)
}

// Issue a window command that must be accepted.
fn ui_do(name, params) {
    __ui_wait(name, || {
        let result = this.ui_ask(name, params);
        if result == () { return false; }
        if result.ok != true { this.ui_fail(name + " " + params + " was not accepted: " + result); }
        true
    })
}

// Issue a window command that must be refused with `reason` in its answer.
fn ui_refused(name, params, reason) {
    __ui_wait(name, || {
        let result = this.ui_ask(name, params);
        if result == () { return false; }
        this.ui_check(result.ok != true && result.to_string().contains(reason), name + " " + params + " is refused: " + result);
        true
    })
}

// Wait until `accept(view)` holds for `surface`, and record `what` as passed.
fn ui_see(surface, what, accept) {
    __ui_wait(what, || {
        if !this.__ui_read(surface) || !this.call(accept, this.ui_view) { return false; }
        this.ui_check(true, what);
        true
    })
}

// As `ui_see`, with the dock: `accept(view, bench)` also takes the answer of
// `InspectWorkbench`, which the test declares among its `query_reads`.
fn ui_see_docked(surface, what, accept) {
    seq([
        once(|m| { this.ui_bench = (); }),
        __ui_wait(what, || {
            let bench = this.window_query("ui_bench", "InspectWorkbench", #{});
            if bench != () { this.ui_bench = bench; }
            if !this.__ui_read(surface) || this.ui_bench == () || !this.call(accept, this.ui_view, this.ui_bench) { return false; }
            this.ui_check(true, what);
            true
        }),
    ])
}

// Let the window answer `answers` times, so that what follows is settled.
fn ui_pause(answers) {
    __ui_wait("a pause", || {
        this.ui_ask("InspectRuntimeUiNodes", #{ surface: "ui-pause" });
        this.ui_answers >= answers
    })
}

// Wait until the control `id` of `surface` is on screen and enabled, then
// press it with the pointer.
fn ui_press(surface, id) {
    seq([
        __ui_wait("`" + id + "` can be pressed", || {
            if !this.__ui_read(surface) { return false; }
            let row = ui_node(this.ui_view, id);
            row != () && row.visible && row.enabled
        }),
        ui_do("PressRuntimeUiNode", #{ surface: surface, id: id }),
    ])
}

// As `ui_press`, for the button with the exact `label`.
fn ui_press_label(surface, label) {
    seq([
        __ui_wait("the button `" + label + "` can be pressed", || {
            if !this.__ui_read(surface) { return false; }
            let row = ui_labelled(this.ui_view, "button", label);
            row != () && row.visible && row.enabled
        }),
        ui_do("PressRuntimeUiNode", #{ surface: surface, label: label }),
    ])
}

// Send one input event to the window.
fn ui_input(event) { ui_do("InjectWindowInput", #{ event: event }) }

// Press and release the key `name` where the keyboard focus is.
fn ui_key(name) {
    seq([
        ui_input(#{ Key: #{ key: name, state: "Pressed" } }),
        ui_input(#{ Key: #{ key: name, state: "Released" } }),
    ])
}

// Type `text` where the keyboard focus is. F24 is a real key that no binding
// uses; the event's text carries the character.
fn ui_type(text) {
    let keys = [];
    for letter in text {
        keys.push(ui_input(#{ Key: #{ key: "F24", state: "Pressed", text: letter.to_string() } }));
        keys.push(ui_input(#{ Key: #{ key: "F24", state: "Released" } }));
    }
    seq(keys)
}

// Save a screenshot of the window to `path`.
fn ui_shot(path) { ui_do("CaptureScreenshot", #{ save_to_file: true, path: path }) }

// Report the verdict of every recorded check.
fn ui_finish(title, channel) {
    once(|m| {
        if !("ui_checks" in this) { this.ui_checks = []; }
        report_verdict(this.ui_checks, title, channel);
    })
}
