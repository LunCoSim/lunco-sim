// ── Semantic pointer input ─────────────────────────────────────────────────

/// True when the generic pointer context carries the named configured intent.
/// Physical buttons and modifier keys are resolved by InputBindingsSettings;
/// authored tools consume this semantic surface instead of reimplementing a
/// keymap or hardcoding a gesture.
fn pointer_intent(context, name) {
    if context == () || type_of(name) != "string" || name == "" {
        return false;
    }
    let intents = context.pointer_intents;
    if intents == () { return false; }
    intents.contains(name)
}

// ── Native input automation ────────────────────────────────────────────────
// These wrappers enqueue typed Bevy window-input messages. They do not call a
// scene tool directly: picking, egui, focus, keymaps, selection, and authored
// tools receive the same event path as hardware input. Compose them in Rhai to
// express a gesture or workflow (for example: press Alt, click terrain,
// release Alt). The event maps use the reflected enum's externally tagged
// shape, so Rhai and API callers share exactly the same typed contract.
// A window-owned query answers on a later update. Returns () while it is
// pending, then what `query` would have returned: the data, or the rejection
// with `ok == false`. The call after an answer asks again. `key` names one
// outstanding read.
fn window_query(key, name, params) {
    if !("window_reads" in this) { this.window_reads = #{}; }
    if !(key in this.window_reads) { this.window_reads[key] = request_query(name, params); }
    let answer = query_answer(this.window_reads[key]);
    if answer.status == "pending" { return (); }
    this.window_reads.remove(key);
    if answer.ok != true { return answer; }
    answer.data
}

// A window-owned command also answers on a later update. Returns () while it
// is pending, then `command_result`: `ok`, `status`, `error` and `data`. The
// call after an answer issues the command again. `key` names one outstanding
// command. This polls, which suits a test that steps on every tick; a
// production scenario keeps the `id` of `cmd()` and handles the
// `command_settled` event in `on_event` instead.
fn window_command(key, name, params) {
    if !("window_commands" in this) { this.window_commands = #{}; }
    if !(key in this.window_commands) {
        let issued = cmd(name, params);
        if issued.status != "pending" { return issued; }
        this.window_commands[key] = issued.id;
    }
    let result = command_result(this.window_commands[key]);
    if result.status == "pending" { return (); }
    this.window_commands.remove(key);
    result
}

// Injected input reaches egui and picking only when a frame is rendered, and
// rendered frames are not simulation ticks. `next_input_frame()` is a task
// node that completes after two engine-health revisions of the World that
// draws, so consecutive injected events land in distinct rendered frames on
// any display or GPU. Callers declare `ReadExposures` in their query reads.
fn begin_input_frame_boundary(me) {
    this.input_frame_samples = 0;
    this.input_frame_revision = ();
    if "window_reads" in this { this.window_reads.remove("input_frame"); }
}

fn advance_input_frame_boundary(me) {
    let data = this.window_query("input_frame", "ReadExposures", #{ surface: "engine-health" });
    if data == () { return; }
    if data.ok == false { throw "ReadExposures failed: " + data.to_string(); }
    if data.surfaces == () { return; }
    let surface = data.surfaces["engine-health"];
    if surface == () || surface.properties == () { return; }
    let revision = surface.properties.engine_revision;
    if revision == () || revision == this.input_frame_revision { return; }
    // The first revision read after the gesture is the baseline.
    if this.input_frame_revision != () { this.input_frame_samples += 1; }
    this.input_frame_revision = revision;
}
fn input_frame_boundary_reached(me) { this.input_frame_samples > 1 }

fn next_input_frame() {
    seq([
        once(Fn("begin_input_frame_boundary")),
        step(Fn("advance_input_frame_boundary"), Fn("input_frame_boundary_reached")),
    ])
}

fn input_state_name(state) {
    if state == "pressed" { return "Pressed"; }
    if state == "released" { return "Released"; }
    state
}

fn input_button_name(button) {
    if button == "primary" || button == "left" { return "Primary"; }
    if button == "secondary" || button == "right" { return "Secondary"; }
    if button == "middle" { return "Middle"; }
    button
}

// A user's press first gives the window OS focus; gesture owners cancel an
// in-flight drag when the window is unfocused. Automation that performs a
// pointer gesture establishes that focus explicitly through the same event.
fn input_focus(focused) {
    cmd("InjectWindowInput", #{ event: #{ Focus: #{ focused: focused } } })
}

fn input_key(key, state) {
    cmd("InjectWindowInput", #{ event: #{
        Key: #{
            key: key,
            state: input_state_name(state),
            text: (),
            repeat: false
        }
    }})
}

fn input_key_press(key)   { input_key(key, "pressed") }
fn input_key_release(key) { input_key(key, "released") }

fn input_pointer_move(x, y) {
    cmd("InjectWindowInput", #{ event: #{
        PointerMove: #{ x: x, y: y }
    }})
}

fn input_pointer_button(button, state, x, y) {
    cmd("InjectWindowInput", #{ event: #{
        PointerButton: #{
            button: input_button_name(button),
            state: input_state_name(state),
            x: x,
            y: y
        }
    }})
}

// Raw relative motion is distinct from cursor positioning: the native input
// map consumes it for camera look while the configured look button is held.
fn input_mouse_motion(delta_x, delta_y) {
    cmd("InjectWindowInput", #{ event: #{
        MouseMotion: #{ delta_x: delta_x, delta_y: delta_y }
    }})
}

fn input_pointer_press(button, x, y) {
    input_pointer_button(button, "pressed", x, y)
}

fn input_pointer_release(button, x, y) {
    input_pointer_button(button, "released", x, y)
}

fn input_click(button, x, y) {
    input_pointer_press(button, x, y);
    input_pointer_release(button, x, y)
}

fn input_scroll(x, y) {
    cmd("InjectWindowInput", #{ event: #{
        Scroll: #{ x: x, y: y }
    }})
}

// Whether `cmd` refused a command. A window-owned command answers `pending`
// until the window runs it, so `ok` alone does not tell a refusal apart. Its
// refusal is logged, shown in Recent Events and announced by the
// `command_settled` event; `window_command` waits for it.
fn cmd_refused(result) {
    result == () || (result.ok != true && result.status != "pending")
}

// A timeout for work the window does. It counts the window's answers, so the
// bound does not shrink when simulation time runs faster than real time.
// Call `this.window_overdue(limit)` every tick and declare `ReadExposures` in
// the query reads. 1800 answers is about 30 seconds at 60 frames a second.
fn window_overdue(limit) {
    if !("window_beats" in this) { this.window_beats = 0; }
    if this.window_query("window_beat", "ReadExposures", #{ surface: "engine-health" }) != () {
        this.window_beats += 1;
    }
    this.window_beats > limit
}
