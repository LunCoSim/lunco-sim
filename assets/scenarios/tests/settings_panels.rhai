// The Twin settings and Keybindings panels, as one windowed editor scene test.
//
// Every edit is made with the keyboard: Tab to a control, then keys. Twin
// settings: each kind of value is saved with its type, the three-way choice
// sets and clears an override, the filter narrows the list, and Reset removes a
// setting. Keybindings: recording, typing and saving a key for an action, the
// conflict shown before a save takes a key from another action, a command
// shortcut with a parameter, and its use. Negative cases: a fraction for a whole
// number, a value of the wrong type, a chord for a movement, a cancelled
// recording, an unknown command, a script writing an engine panel's form, and a
// shortcut pressed while it is recorded are refused and change nothing. The
// fixture's own settings are put back at the end. Screenshots are saved under
// target/scene-tests/.
const TEST_KIND = "editor";

const TWIN = "lunco.workbench.twin_settings";
const KEYS = "input_keybindings";
const TIMEOUT_ANSWERS = 4000;
const MOST_TABS = 150;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

// A window command's result, or () while it is pending.
fn ask(key, name, params) {
    let result = this.window_command(key, name, params);
    if result != () { this.waited += 1; }
    result
}

fn bindings() {
    let result = this.window_query("bindings", "InspectInputBindings", #{});
    if result != () { this.waited += 1; }
    result
}

// The visible control that has the id, or the label and role, in `spec`.
fn find(view, spec) {
    for row in view.nodes {
        if !row.visible { continue; }
        if "id" in spec {
            if row.id == spec.id { return row; }
        } else if row.label == spec.label && row.role == spec.role { return row; }
    }
    #{ visible: false, focused: false, text: "", role: "missing" }
}

fn shows(view, text) { view.nodes.some(|row| row.visible && row.role == "text" && row.text.contains(text)) }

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

fn chord(names) {
    this.event("Focus", #{ focused: true });
    for name in names { this.event("Key", #{ key: name, state: "Pressed" }); }
    for name in names { this.event("Key", #{ key: name, state: "Released" }); }
}

fn check(ok, what) { this.checks.push(t_true(ok, what)); }

fn next() {
    this.step += 1;
    this.tabs = 0;
    this.sent = false;
    this.issued = false;
}

fn finish(failure) {
    if failure != "" { this.check(false, failure); }
    this.done = true;
    report_verdict(this.checks, "SETTINGS PANELS", "SETTINGS_PANELS");
}

// Tab until the control has the keyboard, type `text` over what it holds, then
// press `keys`. True once all of it is sent.
fn on(view, spec, text, keys) {
    if this.sent { return true; }
    if !find(view, spec).focused {
        if this.tabs < MOST_TABS { this.tabs += 1; this.key("Tab"); }
        return false;
    }
    for character in text.to_chars() {
        this.event("Key", #{ key: "F24", state: "Pressed", text: character.to_string() });
        this.event("Key", #{ key: "F24", state: "Released" });
    }
    for name in keys { this.key(name); }
    this.sent = true;
    false
}

// Issue a window command once; its result, then () until the next step.
fn issue(name, params) {
    if this.issued { return (); }
    let result = this.ask("issue", name, params);
    if result != () { this.issued = true; }
    result
}

fn intent(state, name) {
    for row in state.global_intents { if row.name == name { return row.keys; } }
    ()
}

fn shortcut(state, id) {
    for row in state.global_commands { if row.id == id { return row; } }
    ()
}

fn on_start(me, ctx) {
    this.checks = [];
    this.inputs = [];
    this.waited = 0;
    this.step = 0;
    this.next();
    this.surface = TWIN;
    this.view = ();
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.waited > TIMEOUT_ANSWERS {
        let nodes = if this.view == () { "" } else { this.view.nodes.filter(|n| n.visible).map(|n| n.id + "/" + n.role + "/" + n.label + "=" + n.text + " " + n.focused).to_string() };
        this.finish("timed out in step " + this.step + "; nodes " + nodes);
        return;
    }
    // One native event at a time, each answered by the window before the next.
    if !this.inputs.is_empty() {
        if this.ask("input", "InjectWindowInput", #{ event: this.inputs[0] }) != () { this.inputs.remove(0); }
        return;
    }
    let answer = this.ask("nodes", "InspectRuntimeUiNodes", #{ surface: this.surface });
    if answer == () { return; }
    if answer.ok != true {
        // The panel is not open yet.
        if this.step == 1 || this.step == 20 { this.issue("FocusPanel", #{ id: this.surface }); }
        return;
    }
    let view = answer.data;
    this.view = view;
    if this.surface == TWIN { this.twin_step(view); } else { this.keys_step(view); }
}

fn twin_step(view) {
    let flag = #{ label: "Garden Open", role: "checkbox" };
    let beds = #{ label: "Garden Beds", role: "input" };
    let title = #{ label: "Garden Title", role: "input" };
    let rate = #{ label: "Garden Rate", role: "input" };
    let scene = #{ id: "twin-settings-scene" };
    let filter = #{ id: "twin-settings-query" };
    switch this.step {
        1 => {
            this.issue("FocusPanel", #{ id: TWIN });
            if !find(view, flag).visible || !find(view, title).visible { return; }
            this.check(find(view, flag).text == "false" && find(view, beds).text == "3" && find(view, rate).text == "0.5" && find(view, title).text == "Rows",
                "the panel shows each setting of the Twin");
            this.check(shows(view, "garden") && !shows(view, "No Twin is open") && !shows(view, "No settings match"), "settings are grouped and the empty texts are hidden");
            this.next();
        }
        2 => {
            if !this.on(view, flag, "", ["Space"]) || get_twin_setting("garden.open") != true { return; }
            this.check(true, "Space on a checkbox saves a boolean");
            this.next();
        }
        3 => {
            if !this.on(view, beds, "7", ["Enter"]) || get_twin_setting("garden.beds") != 7 { return; }
            this.check(type_of(get_twin_setting("garden.beds")) == "i64", "a whole number is saved as an integer");
            this.next();
        }
        4 => {
            if !this.on(view, beds, "7.5", ["Enter"]) || !view.nodes.some(|row| row.visible && row.text.contains("whole number")) { return; }
            this.check(get_twin_setting("garden.beds") == 7, "a fraction is refused with a message and changes nothing");
            this.next();
        }
        5 => {
            if !this.sent { this.sent = true; this.key("Escape"); return; }
            if find(view, beds).text != "7" { return; }
            this.check(true, "Escape puts the saved number back");
            this.next();
        }
        6 => {
            if !this.on(view, rate, "2", ["Enter"]) || get_twin_setting("garden.rate") != 2.0 { return; }
            this.check(type_of(get_twin_setting("garden.rate")) == "f64", "a float setting stays a float");
            this.next();
        }
        7 => {
            if !this.on(view, title, "Tomatoes", ["Tab"]) || get_twin_setting("garden.title") != "Tomatoes" { return; }
            this.check(true, "text is saved when the field loses the keyboard");
            this.next();
        }
        8 => {
            if !this.on(view, scene, "", ["Enter", "End", "Enter"]) || get_twin_setting("scene.load_default") != false { return; }
            this.check(find(view, scene).text == "Start empty", "the last choice overrides the default scene: " + find(view, scene).text);
            this.next();
        }
        9 => {
            if !this.on(view, scene, "", ["Enter", "Home", "Enter"]) || get_twin_setting("scene.load_default") != () { return; }
            this.check(true, "the first choice removes the override");
            this.next();
        }
        10 => {
            let refused = this.issue("EditTwinSetting", #{ key: "garden.beds", value: "many" });
            if refused != () { this.check(refused.ok != true, "text for an integer is refused: " + refused); }
            if !shows(view, "garden.beds must be an integer") { return; }
            this.check(get_twin_setting("garden.beds") == 7, "the panel says why an edit was refused");
            this.next();
        }
        11 => {
            let refused = this.issue("SetRuntimeUiFormValues", #{ form_id: TWIN, values: #{ query: "x" } });
            if refused == () { return; }
            this.check(refused.ok != true && find(view, filter).text == "", "a script cannot write the panel's form: " + refused);
            this.next();
        }
        12 => {
            let shot = this.issue("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/twin_settings.png" });
            if shot != () { this.next(); }
        }
        13 => {
            if !this.on(view, filter, "RATE", []) || find(view, flag).visible || find(view, title).visible { return; }
            this.check(find(view, rate).visible, "the filter keeps the settings that match");
            this.next();
        }
        14 => {
            if !this.on(view, #{ label: "Reset", role: "button" }, "", ["Enter"]) || get_twin_setting("garden.rate") != () || !shows(view, "No settings match") { return; }
            this.check(true, "Reset removes the setting and its row");
            this.next();
        }
        15 => {
            for entry in [["garden.beds", 3], ["garden.open", false], ["garden.rate", 0.5], ["garden.title", "Rows"]] { cmd("SetTwinSetting", #{ key: entry[0], value: entry[1] }); }
            this.next();
        }
        16 => {
            if get_twin_setting("garden.title") != "Rows" || get_twin_setting("garden.rate") != 0.5 || !find(view, rate).visible || find(view, rate).text != "0.5" { return; }
            this.check(true, "a change made elsewhere reaches the panel");
            this.step = 19;
            this.next();
            this.surface = KEYS;
        }
    }
}

fn keys_step(view) {
    let state = this.bindings();
    if state == () { return; }
    let filter = #{ id: "keybindings-filter" };
    let record = #{ label: "Record key", role: "button" };
    let editor = #{ id: "keybindings-intent-keys" };
    let save = #{ id: "keybindings-save-intent" };
    let chord = #{ id: "keybindings-record" };
    let keys = #{ id: "keybindings-keys" };
    let save_command = #{ id: "keybindings-save-command" };
    switch this.step {
        20 => {
            this.issue("FocusPanel", #{ id: KEYS });
            if !find(view, filter).visible || !find(view, record).visible { return; }
            this.check(shows(view, "Forward") && !shows(view, "No action matches"), "the panel lists the actions");
            this.next();
        }
        21 => {
            if !this.on(view, filter, "switch mode", []) || shows(view, "Forward") { return; }
            this.check(shows(view, "Switch Mode") && shows(view, "No command shortcut matches"), "the filter keeps the actions that match");
            this.next();
        }
        22 => {
            if !this.on(view, record, "", ["Enter"]) || !view.nodes.some(|row| row.visible && row.text.contains("Escape cancels")) { return; }
            this.check(true, "Enter starts recording a key");
            this.next();
        }
        23 => {
            if !this.sent { this.sent = true; this.key("Escape"); return; }
            if !find(view, record).visible { return; }
            this.check(!find(view, editor).visible && intent(state, "switch_mode") == ["KeyV"], "Escape cancels the recording and changes nothing");
            this.next();
        }
        24 => {
            if !this.on(view, record, "", ["Enter", "F8"]) || find(view, editor).text != "F8" { return; }
            this.check(intent(state, "switch_mode") == ["KeyV"], "a recorded key waits in the editor");
            this.next();
        }
        25 => {
            if !this.on(view, save, "", ["Enter"]) || intent(state, "switch_mode") != ["F8"] { return; }
            this.check(!find(view, editor).visible, "saving gives the action its key and closes the editor");
            this.next();
        }
        26 => {
            if !this.on(view, #{ label: "Edit", role: "button" }, "", ["Enter"]) || find(view, editor).text != "F8" { return; }
            this.next();
        }
        27 => {
            if !this.on(view, editor, "Ctrl+W", []) || find(view, editor).text != "Ctrl+W" { return; }
            this.next();
        }
        28 => {
            if !this.on(view, save, "", ["Enter"]) || !shows(view, "Use single-key alternatives") { return; }
            this.check(intent(state, "switch_mode") == ["F8"] && find(view, editor).text == "Ctrl+W", "a chord for an action is refused and stays in the field");
            this.next();
        }
        29 => {
            if !this.on(view, editor, "KeyW, F9", []) || !shows(view, "removes this shortcut from Forward") { return; }
            this.check(intent(state, "forward") == ["KeyW"], "a conflict is shown before it is saved");
            this.next();
        }
        30 => {
            let shot = this.issue("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/keybindings.png" });
            if shot != () { this.next(); }
        }
        31 => {
            if !this.on(view, save, "", ["Enter"]) || intent(state, "switch_mode") != ["KeyW", "F9"] { return; }
            this.check(intent(state, "forward") == [] && !shows(view, "Use single-key alternatives"), "saving takes the key from the other action");
            this.next();
        }
        32 => {
            if !this.on(view, #{ label: "Restore default", role: "button" }, "", ["Enter"]) || intent(state, "switch_mode") != ["KeyV"] { return; }
            this.check(true, "Restore default brings the shipped key back");
            this.next();
        }
        33 => {
            if !this.on(view, #{ label: "Unbind", role: "button" }, "", ["Enter"]) || intent(state, "switch_mode") != [] || !shows(view, "Unbound") { return; }
            this.check(true, "Unbind leaves the action without a key");
            for name in ["forward", "switch_mode"] { cmd("RestoreDefaultKeybinding", #{ target: "intent:" + name }); }
            this.next();
        }
        34 => {
            if !this.on(view, save_command, "", ["Enter"]) || !shows(view, "Give the shortcut a name") { return; }
            this.check(true, "a shortcut without a name is refused");
            this.next();
        }
        35 => {
            if !this.on(view, #{ id: "keybindings-id" }, "test.find", []) || find(view, #{ id: "keybindings-id" }).text != "test.find" { return; }
            this.next();
        }
        36 => {
            if !this.on(view, #{ id: "keybindings-command" }, "SearchNav", []) || find(view, #{ id: "keybindings-command" }).text != "SearchNav" { return; }
            this.next();
        }
        37 => {
            if !this.on(view, save_command, "", ["Enter"]) || !shows(view, "SearchNav") { return; }
            this.check(shortcut(state, "test.find") == (), "an unknown command is refused");
            this.next();
        }
        38 => {
            if !this.on(view, #{ id: "keybindings-command-picker" }, "", ["Enter", "Enter"]) || find(view, #{ id: "keybindings-command" }).text != "SearchNavigation" { return; }
            this.check(true, "the list offers the commands that match and fills the field");
            this.next();
        }
        39 => {
            if !this.on(view, chord, "", ["Enter"]) { return; }
            if !this.issued { this.issued = true; this.chord(["ControlLeft", "ShiftLeft", "F9"]); return; }
            if find(view, keys).text != "Ctrl+Shift+F9" { return; }
            this.check(true, "a chord is recorded with its modifiers");
            this.next();
        }
        40 => {
            if !this.on(view, #{ id: "keybindings-add-parameter" }, "", ["Enter"]) || !find(view, #{ label: "Parameter name", role: "input" }).visible { return; }
            this.next();
        }
        41 => {
            if !this.on(view, #{ label: "Parameter name", role: "input" }, "query", []) || find(view, #{ label: "Parameter name", role: "input" }).text != "query" { return; }
            this.next();
        }
        42 => {
            if !this.on(view, #{ label: "Parameter value", role: "input" }, "Panels", []) || find(view, #{ label: "Parameter value", role: "input" }).text != "Panels" { return; }
            this.next();
        }
        43 => {
            if !this.on(view, save_command, "", ["Enter"]) || shortcut(state, "test.find") == () { return; }
            let saved = shortcut(state, "test.find");
            this.check(saved.command == "SearchNavigation" && saved.parameters.query == "Panels" && saved.keys.len() == 3, "the command shortcut is saved with its parameter: " + saved);
            this.next();
        }
        44 => {
            // Recording the saved chord again must not run it.
            if !this.on(view, chord, "", ["Enter"]) { return; }
            if !this.issued { this.issued = true; this.chord(["ControlLeft", "ShiftLeft", "F9"]); return; }
            let nav = this.window_query("nav", "InspectWorkbenchNavigation", #{});
            if nav == () || find(view, chord).text != "Record shortcut" { return; }
            this.check(!nav.open, "a recorded shortcut does not run its command");
            this.next();
        }
        45 => {
            // The parameter's type changes the control and resets the value.
            if !this.on(view, #{ label: "Parameter type", role: "select" }, "", ["Enter", "ArrowDown", "Enter"]) || !find(view, #{ label: "Enabled", role: "checkbox" }).visible { return; }
            this.check(shortcut(state, "test.find").parameters.query == "Panels", "a parameter becomes a boolean in the editor only");
            this.next();
        }
        46 => {
            if !this.on(view, #{ label: "Remove", role: "button" }, "", ["Enter"]) || find(view, #{ label: "Parameter name", role: "input" }).visible { return; }
            this.check(true, "Remove takes the parameter out of the editor");
            this.next();
        }
        47 => {
            // Leave the keyboard to the application, then use the shortcut.
            if !this.sent {
                let title = find(view, filter).rect;
                this.sent = true;
                this.event("PointerButton", #{ button: "Primary", state: "Pressed", x: title[0] + 2.0, y: title[1] - 20.0 });
                this.event("PointerButton", #{ button: "Primary", state: "Released", x: title[0] + 2.0, y: title[1] - 20.0 });
                this.chord(["ControlLeft", "ShiftLeft", "F9"]);
                return;
            }
            let nav = this.window_query("nav", "InspectWorkbenchNavigation", #{});
            if nav == () || !nav.open { return; }
            this.check(nav.query == "Panels", "the shortcut runs its command with the parameter");
            this.finish("");
        }
    }
}
