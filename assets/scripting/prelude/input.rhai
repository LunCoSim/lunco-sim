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
// Injected input reaches egui and picking only when a frame is rendered, and
// rendered frames are not simulation ticks. `next_input_frame()` is a task
// node that completes after two engine-health revisions, so consecutive
// injected events land in distinct rendered frames on any display or GPU.
// Callers declare `ReadExposures` in their query reads.
fn input_frame_revision() {
    let result = query("ReadExposures", #{ surface: "engine-health" });
    if result == () || result.surfaces == () { return (); }
    let surface = result.surfaces["engine-health"];
    if surface == () || surface.properties == () { return (); }
    surface.properties.engine_revision
}

fn begin_input_frame_boundary(me) {
    this.input_frame_samples = 0;
    this.input_frame_revision = input_frame_revision();
}

fn advance_input_frame_boundary(me) {
    let revision = input_frame_revision();
    if revision != () && revision != this.input_frame_revision {
        this.input_frame_revision = revision;
        this.input_frame_samples += 1;
    }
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
