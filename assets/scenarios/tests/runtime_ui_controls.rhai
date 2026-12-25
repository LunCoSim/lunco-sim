// Runtime UI controls, as one windowed editor scene test.
//
// The Twin around this scene ships one surface with a `<checkbox>`, a
// `<slider>`, a `<menu>` and a button with a `ui_tooltip`. The test works each
// one with real pointer and key input: values are stored in the form, shown by
// the control and reach Rhai as a boolean and a float, a slider reports a drag
// once, a menu item reports its key, Escape closes an open menu without a
// choice, and the tooltip follows hover and keyboard focus. Negative cases: a
// slider without a range and a checkbox whose form value is no boolean take no
// input and raise `control-invalid`, a disabled menu item is refused, and a
// checkbox over a form the Twin never published stores nothing and raises
// `form-missing`. A second menu runs a typed command itself: its `ui_command`
// takes its fields from the chosen row, as the types the command declares. A
// template property takes the published value of its name beside the declared
// bindings. More negative cases: a button that names a command that does not
// exist and one that names a field its command does not have raise
// `control-invalid` without a press, and a stylesheet that reads a variable
// nothing defines raises `style-variable-unknown`; both are among the issues of
// the surface. A screenshot is saved under target/scene-tests/. The window
// World serves the surface, so every wait counts its answers.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 1500;
const SURFACE = "controls-panel";
const HINT = "Starts the pump at the well";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "InspectCameraFeeds"], required_inputs: [] }
}

// A window command's result, or () while it is pending.
fn ask(key, name, params) {
    let result = this.window_command(key, name, params);
    if result != () { this.waited += 1; }
    result
}

fn inspect() {
    let result = this.ask("nodes", "InspectRuntimeUiNodes", #{ surface: SURFACE });
    if result == () || result.ok != true { return (); }
    this.view = result.data;
    this.view
}

fn node(view, id) {
    for row in view.nodes { if row.id == id { return row; } }
    #{ visible: false, focused: false, text: "", role: "missing", enabled: false }
}

fn item(view, label) {
    for row in view.nodes { if row.role == "button" && row.id == "" && row.label == label { return row; } }
    #{ visible: false, focused: false, enabled: false }
}

fn shows_text(view, text) {
    for row in view.nodes { if row.role == "text" && row.text == text && row.visible { return true; } }
    false
}

fn finding(code, name) {
    for finding in query("GetDiagnostics", #{ scope: "runtime" }).diagnostics {
        if finding.code == code && finding.subject == SURFACE && finding.message.contains("`" + name + "`") { return finding; }
    }
    ()
}

fn event(kind, params) {
    let event = #{};
    event[kind] = params;
    this.inputs.push(event);
}

fn key(name) {
    this.event("Focus", #{ focused: true });
    this.event("Key", #{ key: name, state: "Pressed" });
    this.event("Key", #{ key: name, state: "Released" });
}

fn button(x, y, state) {
    this.event("PointerButton", #{ button: "Primary", state: state, x: x, y: y });
}

fn check(ok, what) { this.checks.push(t_true(ok, what)); }

fn next() {
    this.step += 1;
    this.tabs = 0;
    this.sent = false;
    this.actions = [];
}

fn finish(failure) {
    if failure != "" { this.check(false, failure); }
    this.done = true;
    report_verdict(this.checks, "RUNTIME UI CONTROLS", "RUNTIME_UI_CONTROLS");
}

// Press the control named by `params` once. True when it was accepted.
fn press(params) {
    if this.sent { return true; }
    let pressed = this.ask("press", "PressRuntimeUiNode", params);
    if pressed == () { return false; }
    this.sent = true;
    this.check(pressed.ok == true, "the pointer can press " + params + ": " + pressed);
    true
}

// Tab until the control has the keyboard focus, then send `keys` once.
fn keys_on(view, id, keys) {
    if this.sent { return true; }
    if !node(view, id).focused {
        if this.tabs < 60 { this.tabs += 1; this.key("Tab"); }
        return false;
    }
    for name in keys { this.key(name); }
    this.sent = true;
    true
}

fn set_grid(value) {
    if this.sent { return true; }
    let set = this.ask("grid", "SetRuntimeUiFormValues", #{ form_id: "controls", values: #{ grid: value } });
    if set == () { return false; }
    this.sent = true;
    true
}

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.step = 0;
    this.tabs = 0;
    this.sent = false;
    this.inputs = [];
    this.actions = [];
    this.view = ();
    this.done = false;
}

fn on_event(me, evt, ctx) {
    if evt.name == "runtime.ui.action" && evt.value.action.starts_with("controls.") {
        this.actions.push(#{ action: evt.value.action, parameters: evt.value.parameters });
    }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.waited > TIMEOUT_ANSWERS {
        let nodes = if this.view == () { "" } else { this.view.nodes.map(|n| n.id + "/" + n.role + "/" + n.label + "=" + n.text + " " + n.focused).to_string() };
        this.finish("timed out in step " + this.step + "; actions " + this.actions + "; nodes " + nodes);
        return;
    }
    // One native event at a time, each answered by the window before the next.
    if !this.inputs.is_empty() {
        if this.ask("input", "InjectWindowInput", #{ event: this.inputs[0] }) != () { this.inputs.remove(0); }
        return;
    }
    if this.step == 0 {
        let set = this.ask("form", "SetRuntimeUiFormValues", #{ form_id: "controls", values: #{ grid: "", speed: "" } });
        if set == () || set.ok != true { return; }
        this.step = 0.5;
        return;
    }
    if this.step == 0.5 {
        let titled = this.ask("title", "SetRuntimeUiValues", #{ namespace: SURFACE, values: #{ title: #{ Text: "Well settings" }, note: #{ Text: "By name" } } });
        if titled != () && titled.ok == true { this.step = 1; }
        return;
    }
    if this.step == 1 {
        let set = this.ask("parts", "SetRuntimeUiDataSource", #{ namespace: SURFACE, source: "parts", items: [
            #{ key: "pump", label: "Pump" },
            #{ key: "well", label: "Well", disabled: "true" },
            #{ key: "valve", label: "Valve" },
        ] });
        if set != () && set.ok == true { this.step = 1.5; }
        return;
    }
    if this.step == 1.5 {
        let set = this.ask("views", "SetRuntimeUiDataSource", #{ namespace: SURFACE, source: "views", items: [
            #{ key: "Wide", label: "Wide", width: "640", height: "360" },
            #{ key: "Tall", label: "Tall", width: "360", height: "640" },
        ] });
        if set != () && set.ok == true { this.step = 2; }
        return;
    }
    let view = this.inspect();
    if view == () { return; }
    let grid = node(view, "controls-grid");
    let speed = node(view, "controls-speed");
    let count = this.actions.len();
    let last = if count == 0 { () } else { this.actions[count - 1] };
    switch this.step {
        2 => {
            if !grid.visible || !speed.visible || node(view, "controls-hint").role != "button" || !node(view, "controls-add").visible { return; }
            this.check(grid.role == "checkbox" && grid.text == "false" && grid.label == "Show grid", "an unset checkbox is off: " + grid);
            this.check(speed.role == "slider" && speed.text == "0.0" && speed.label == "Pump speed", "an unset slider is at its start: " + speed);
            this.check((speed.rect[2] - 200.0).abs() < 1.0 && (speed.rect[3] - 24.0).abs() < 1.0, "the stylesheet sizes the slider: " + speed.rect);
            this.check(node(view, "controls-add").role == "menu", "a menu is listed as a menu");
            this.next();
        }
        3 => {
            if !this.press(#{ id: "controls-grid" }) || grid.text != "true" || last == () { return; }
            this.check(count == 1 && last.parameters.value == true && type_of(last.parameters.value) == "bool",
                "a click checks the box and reports a boolean: " + this.actions);
            this.check(last.parameters.fields.grid == "true", "the action carries the form's fields");
            this.next();
        }
        4 => {
            if !this.keys_on(view, "controls-grid", ["Space"]) || grid.text != "false" || last == () { return; }
            this.check(count == 1 && last.parameters.value == false, "Space clears the focused checkbox: " + this.actions);
            this.next();
        }
        5 => {
            if !this.press(#{ id: "controls-speed" }) || speed.text != "1.0" || last == () { return; }
            this.check(count == 1 && last.parameters.value == 1.0 && type_of(last.parameters.value) == "f64",
                "a press on the track sets the value there and reports a float once: " + this.actions);
            this.check(node(view, "controls-speed-text").text == "1.0", "a form text shows the slider's value");
            this.next();
        }
        6 => {
            if !this.keys_on(view, "controls-speed", ["ArrowRight", "ArrowRight"]) || speed.text != "1.2" || count < 2 { return; }
            this.check(count == 2 && last.parameters.value == 1.2, "Right moves the focused slider by exact steps: " + this.actions);
            this.next();
        }
        7 => {
            if !this.keys_on(view, "controls-speed", ["End"]) || speed.text != "2.0" || last == () { return; }
            this.check(last.parameters.value == 2.0, "End moves the slider to its end");
            this.next();
        }
        8 => {
            let x = speed.rect[0];
            let y = speed.rect[1] + speed.rect[3] / 2.0;
            if !this.sent {
                this.sent = true;
                this.event("PointerMove", #{ x: x + 9.0, y: y });
                this.button(x + 9.0, y, "Pressed");
                for at in [40.0, 80.0, 120.0, 150.0] { this.event("PointerMove", #{ x: x + at, y: y }); }
                this.button(x + 150.0, y, "Released");
                return;
            }
            if last == () { return; }
            this.check(count == 1 && last.parameters.value > 1.3 && last.parameters.value < 1.7 && speed.text == last.parameters.value.to_string(),
                "a drag stores as it moves and reports once at its end: " + speed.text + " " + this.actions);
            this.next();
        }
        9 => {
            if !this.press(#{ id: "controls-add" }) || !item(view, "Pump").visible { return; }
            this.check(item(view, "Valve").visible && !item(view, "Well").enabled, "a press opens the menu with its rows; a disabled row is disabled");
            this.next();
        }
        10 => {
            let refused = this.ask("refused", "PressRuntimeUiNode", #{ label: "Well" });
            if refused == () { return; }
            this.check(refused.ok != true && refused.error.to_string().starts_with("disabled"), "a disabled menu item cannot be pressed: " + refused);
            this.next();
        }
        11 => {
            let shot = this.ask("shot", "CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/runtime_ui_controls.png" });
            if shot != () { this.next(); }
        }
        12 => {
            if !this.press(#{ label: "Pump" }) || last == () || item(view, "Pump").visible { return; }
            this.check(count == 1 && last.action == "controls.add" && last.parameters.key == "pump", "a pressed item reports its key and closes the menu: " + this.actions);
            this.check(last.parameters.choice.label == "Pump", "it reports the fields of the chosen row: " + last.parameters);
            this.next();
        }
        13 => {
            if !this.keys_on(view, "controls-add", ["ArrowDown"]) || !item(view, "Pump").focused { return; }
            this.check(true, "Down opens the focused menu on its first item");
            this.next();
        }
        14 => {
            if !this.sent { this.sent = true; this.key("ArrowDown"); this.key("ArrowDown"); this.key("Enter"); return; }
            if last == () || item(view, "Valve").visible { return; }
            this.check(count == 1 && last.parameters.key == "valve", "Down and Enter choose an item: " + this.actions);
            this.check(node(view, "controls-add").focused, "the keyboard returns to the menu button");
            this.next();
        }
        15 => {
            if !this.keys_on(view, "controls-add", ["Enter"]) || !item(view, "Pump").focused { return; }
            this.next();
        }
        16 => {
            if !this.sent { this.sent = true; this.key("Escape"); return; }
            if item(view, "Pump").visible { return; }
            this.check(count == 0 && grid.visible, "Escape closes the menu without a choice and keeps the surface");
            this.check(!shows_text(view, HINT), "no tooltip shows away from its element");
            this.next();
        }
        17 => {
            if !this.keys_on(view, "controls-hint", []) || !shows_text(view, HINT) { return; }
            this.check(true, "keyboard focus shows a tooltip");
            this.next();
        }
        18 => {
            let title = node(view, "controls-title").rect;
            if !this.sent { this.sent = true; this.button(title[0] + 2.0, title[1] + 2.0, "Pressed"); this.button(title[0] + 2.0, title[1] + 2.0, "Released"); return; }
            if shows_text(view, HINT) { return; }
            this.next();
        }
        19 => {
            let hint = node(view, "controls-hint").rect;
            if !this.sent { this.sent = true; this.event("PointerMove", #{ x: hint[0] + 20.0, y: hint[1] + 10.0 }); return; }
            if !shows_text(view, HINT) { return; }
            this.check(true, "resting the pointer on an element shows its tooltip");
            this.next();
        }
        20 => {
            let title = node(view, "controls-title").rect;
            if !this.sent { this.sent = true; this.event("PointerMove", #{ x: title[0] + 2.0, y: title[1] + 2.0 }); return; }
            if shows_text(view, HINT) { return; }
            this.check(true, "the tooltip goes when the pointer leaves");
            this.next();
        }
        21 => {
            let refused = this.ask("refused", "PressRuntimeUiNode", #{ id: "controls-broken" });
            let found = finding("runtime-ui-control-invalid", "controls-broken");
            if refused == () || found == () { return; }
            this.check(refused.ok != true && refused.error.to_string().starts_with("disabled"), "a slider without a range takes no input: " + refused);
            this.check(found.message.contains("ui_max"), "its diagnostic names the fault: " + found.message);
            this.check(finding("runtime-ui-control-invalid", "controls-grid") == (), "a working checkbox has no diagnostic");
            this.next();
        }
        22 => {
            if !this.set_grid("maybe") || grid.enabled || finding("runtime-ui-control-invalid", "controls-grid") == () { return; }
            this.check(true, "a form value that is no boolean disables the checkbox with a diagnostic");
            this.next();
        }
        23 => {
            if !this.set_grid("true") || grid.text != "true" || !grid.enabled || finding("runtime-ui-control-invalid", "controls-grid") != () { return; }
            this.check(true, "a valid form value restores the checkbox and withdraws the diagnostic");
            this.next();
        }
        24 => {
            if !this.press(#{ id: "controls-lost" }) || finding("runtime-ui-form-missing", "unpublished") == () { return; }
            this.check(node(view, "controls-lost").text == "false", "a checkbox over an unpublished form stores nothing and reports it");
            this.next();
        }
        25 => {
            let wrong = finding("runtime-ui-control-invalid", "controls-wrong");
            let field = finding("runtime-ui-control-invalid", "controls-field");
            let style = finding("runtime-ui-style-variable-unknown", "var(--ui-note_tone)");
            if wrong == () || field == () || style == () { return; }
            this.check(wrong.message.contains("no command `NoSuchCommand`"), "a button that names no command is reported unpressed: " + wrong.message);
            this.check(field.message.contains("no field `widht`"), "so is one that names no field of its command: " + field.message);
            this.check(style.message.contains("`-` for each `_`"), "a style variable nothing defines is reported with its cause: " + style.message);
            let kinds = view.issues.map(|issue| issue.kind);
            this.check(kinds.contains("control-invalid") && kinds.contains("style-variable-unknown"), "the issues of the surface hold both: " + kinds);
            this.check(node(view, "controls-note").text == "By name", "a property takes the published value of its name beside the bindings");
            this.next();
        }
        26 => {
            if !this.press(#{ id: "controls-view" }) || !item(view, "Tall").visible { return; }
            this.next();
        }
        27 => {
            if !this.press(#{ label: "Tall" }) { return; }
            let feeds = this.ask("feeds", "InspectCameraFeeds", #{});
            if feeds == () || feeds.ok != true { return; }
            let views = feeds.data.views.filter(|view| view.label == "Tall");
            if views.is_empty() { return; }
            this.check(views[0].width == 360 && views[0].height == 640, "a menu runs its command with the chosen row's fields as numbers: " + views[0]);
            this.finish("");
        }
    }
}
