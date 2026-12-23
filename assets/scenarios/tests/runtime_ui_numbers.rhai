// Runtime UI number, vector and colour fields, as one windowed editor scene test.
//
// The Twin around this scene ships one surface with a `<number>`, a `<vector>`
// and a `<color>`. The test works them with real pointer and key input: a typed
// number reaches the form and Rhai as the exact float, Up steps it, one drag on
// a vector's axis is one action and one undo step of the USD document it edits,
// and a colour can be typed, picked and stepped. Negative cases: text outside
// the limits or in another unit shows why and changes nothing, Escape restores
// the field, an unknown colour code changes nothing, limits that exclude each
// other and a form value of the wrong length raise `control-invalid`, and a
// field over a form the Twin never published stores nothing and raises
// `form-missing`. A screenshot is saved under target/scene-tests/. The window
// World serves the surface, so every wait counts its answers.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 1500;
const SURFACE = "numbers-panel";
const EXACT = 0.12345678901234568;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "ListOpenDocuments", "QueryUsdPrim"], required_inputs: [] }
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
    report_verdict(this.checks, "RUNTIME UI NUMBERS", "RUNTIME_UI_NUMBERS");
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

// Focus the input with Tab, which selects its text, then type over it.
fn type_on(view, id, text, last_key) {
    if this.sent { return true; }
    if !this.keys_on(view, id, []) { return false; }
    for character in text.to_chars() {
        this.event("Key", #{ key: "F24", state: "Pressed", text: character.to_string() });
        this.event("Key", #{ key: "F24", state: "Released" });
    }
    this.key(last_key);
    true
}

fn drag(rect, from, to) {
    let y = rect[1] + rect[3] / 2.0;
    this.event("PointerMove", #{ x: from, y: y });
    this.button(from, y, "Pressed");
    for part in 1..5 { this.event("PointerMove", #{ x: from + (to - from) * part / 4.0, y: y }); }
    this.button(to, y, "Released");
}

fn set_form(values) {
    if this.sent { return true; }
    let set = this.ask("set", "SetRuntimeUiFormValues", #{ form_id: "part", values: values });
    if set == () { return false; }
    this.sent = true;
    true
}

// Where the edited prim stands in the document.
fn placed(doc) {
    let prim = query("QueryUsdPrim", #{ doc_id: doc, path: "/World" });
    if prim == () || prim.attrs == () { return (); }
    prim.attrs["xformOp:translate"]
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
    this.doc = ();
    this.done = false;
}

fn on_event(me, evt, ctx) {
    if evt.name == "runtime.ui.action" && evt.value.action.starts_with("numbers.") {
        let value = evt.value.parameters.value;
        this.actions.push(#{ action: evt.value.action, value: value, fields: evt.value.parameters.fields });
        // What a Twin does with a moved part: one action, one edit.
        if evt.value.action == "numbers.position" {
            cmd("ApplyUsdOp", #{ doc_id: this.doc,
                op: #{ SetTranslate: #{ edit_target: "@runtime@", path: "/World", value: value } } });
        }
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
        let documents = this.window_query("documents", "ListOpenDocuments", #{});
        if documents == () { return; }
        if documents.ok == false { throw "ListOpenDocuments failed: " + documents; }
        this.waited += 1;
        for document in documents.open_documents { if document.kind == "usd" { this.doc = document.doc_id; } }
        if this.doc != () { this.step = 0.5; }
        return;
    }
    if this.step == 0.5 {
        if this.set_form(#{ depth: "2.25", position: "0 0 0", paint: "0 0 1", broken: "" }) { this.next(); this.step = 1; }
        return;
    }
    if this.step == 1 {
        let titled = this.ask("title", "SetRuntimeUiValues", #{ namespace: SURFACE, values: #{ title: #{ Text: "Part settings" } } });
        if titled != () && titled.ok == true { this.next(); }
        return;
    }
    let view = this.inspect();
    if view == () { return; }
    let depth = node(view, "numbers-depth.value");
    let x = node(view, "numbers-position.x");
    let y = node(view, "numbers-position.y");
    let paint = node(view, "numbers-paint");
    let code = node(view, "numbers-paint.code");
    let count = this.actions.len();
    let last = if count == 0 { () } else { this.actions[count - 1] };
    switch this.step {
        2 => {
            if !depth.visible || !y.visible || !paint.visible || depth.text != "2.25" || y.text != "0" { return; }
            this.check(depth.role == "input" && depth.label == "Depth", "a number is an input with its label: " + depth);
            this.check(y.label == "Position Y" && node(view, "numbers-position.z").visible, "a vector has a named input for each part: " + y);
            this.check(shows_text(view, "m"), "the unit is shown");
            this.check((depth.rect[2] - 60.0).abs() < 1.0, "the stylesheet sizes the input: " + depth.rect);
            this.check(paint.role == "color" && paint.text == "#0000ff" && paint.label == "Paint", "a colour shows its code: " + paint);
            this.next();
        }
        3 => {
            if !this.type_on(view, "numbers-depth.value", EXACT.to_string(), "Enter") || last == () { return; }
            this.check(count == 1 && type_of(last.value) == "f64" && last.value == EXACT, "a typed number reaches Rhai as the exact float, once: " + this.actions);
            this.check(last.fields.depth.parse_float() == EXACT, "the form holds the exact number: " + last.fields.depth);
            this.next();
        }
        4 => {
            if !this.type_on(view, "numbers-depth.value", "2.5 m", "Enter") || depth.text != "2.5" || last == () { return; }
            this.check(last.value == 2.5, "a number may be typed with its unit: " + this.actions);
            this.next();
        }
        5 => {
            if !this.keys_on(view, "numbers-depth.value", ["ArrowUp", "ArrowUp", "ArrowDown"]) || count < 3 { return; }
            this.check(count == 3 && last.value == 3.0 && depth.text == "3", "Up and Down change the number by its step: " + this.actions);
            this.next();
        }
        6 => {
            if !this.type_on(view, "numbers-depth.value", "41", "Enter") || !shows_text(view, "the most is 40 m") { return; }
            this.check(count == 0 && node(view, "numbers-depth-text").text == "3", "a number above the limit shows why and changes nothing");
            this.next();
        }
        7 => {
            if !this.keys_on(view, "numbers-depth.value", ["Escape"]) || depth.text != "3" || depth.focused { return; }
            this.check(count == 0 && !shows_text(view, "the most is 40 m") && paint.visible, "Escape restores the number and clears the message");
            this.next();
        }
        8 => {
            if !this.type_on(view, "numbers-depth.value", "2 ft", "Tab") || !shows_text(view, "`2 ft` is not a number in m") { return; }
            this.check(count == 0 && node(view, "numbers-depth-text").text == "3", "text in another unit is refused when the field is left");
            this.next();
        }
        9 => {
            if !this.type_on(view, "numbers-position.y", "1.5", "Tab") || last == () || placed(this.doc) == () { return; }
            this.check(count == 1 && last.value == [0.0, 1.5, 0.0], "a vector reports all its parts as floats when it is left: " + this.actions);
            if placed(this.doc)[1] != 1.5 { return; }
            this.next();
        }
        10 => {
            // The axis label stands just left of its input.
            let from = x.rect[0] - 10.0;
            if !this.sent { this.sent = true; this.drag(x.rect, from, from + 40.0); return; }
            if last == () || placed(this.doc)[0] == 0.0 { return; }
            this.check(count == 1 && last.value == [1.0, 1.5, 0.0], "one drag reports once, at its end: " + this.actions);
            this.check(x.text == "1" && placed(this.doc) == [1.0, 1.5, 0.0], "the drag is applied to the document: " + placed(this.doc));
            this.next();
        }
        11 => {
            if !this.sent { this.sent = true; cmd("UndoDocument", #{ doc_id: this.doc }); return; }
            if placed(this.doc)[0] != 0.0 { return; }
            this.check(placed(this.doc) == [0.0, 1.5, 0.0], "one undo takes back the whole drag and nothing else: " + placed(this.doc));
            this.next();
        }
        12 => {
            if !this.press(#{ id: "numbers-paint" }) || !code.visible || code.text != "#0000ff" { return; }
            this.check(node(view, "numbers-paint.shade").visible && node(view, "numbers-paint.hue").visible, "a press opens the picker");
            this.next();
        }
        13 => {
            if !this.type_on(view, "numbers-paint.code", "#ff0000", "Enter") || paint.text != "#ff0000" || last == () { return; }
            this.check(count == 1 && last.value == [1.0, 0.0, 0.0], "a typed code reports linear red, green and blue: " + this.actions);
            this.next();
        }
        14 => {
            if !this.type_on(view, "numbers-paint.code", "reddish", "Enter") || code.text != "reddish" { return; }
            this.check(count == 0 && paint.text == "#ff0000", "a text that is no colour changes nothing");
            this.next();
        }
        15 => {
            let shade = node(view, "numbers-paint.shade");
            if !this.sent { this.sent = true; this.drag(shade.rect, shade.rect[0] + 20.0, shade.rect[0] + shade.rect[2] / 2.0); return; }
            if last == () { return; }
            this.check(count == 1 && last.value[0] > last.value[1] && last.value[1] == last.value[2] && last.value[1] > 0.0,
                "a drag over the shades keeps the hue and reports once: " + this.actions);
            this.next();
        }
        16 => {
            let shot = this.ask("shot", "CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/runtime_ui_numbers.png" });
            if shot != () { this.next(); }
        }
        17 => {
            if !this.keys_on(view, "numbers-paint.hue", ["ArrowRight"]) || last == () { return; }
            this.check(count == 1 && last.value[1] > last.value[2], "Right moves the focused hue bar: " + this.actions);
            this.next();
        }
        18 => {
            if !this.sent { this.sent = true; this.key("Escape"); return; }
            if code.visible { return; }
            this.check(paint.visible && count == 0, "Escape closes the picker and keeps the surface");
            this.next();
        }
        19 => {
            let found = finding("runtime-ui-control-invalid", "numbers-broken");
            if found == () { return; }
            this.check(found.message.contains("ui_max"), "limits that exclude each other are reported: " + found.message);
            this.check(!node(view, "numbers-broken.value").enabled, "and the field takes no input");
            this.check(finding("runtime-ui-control-invalid", "numbers-position") == (), "a working vector has no diagnostic");
            this.next();
        }
        20 => {
            if !this.set_form(#{ position: "1 2" }) || finding("runtime-ui-control-invalid", "numbers-position") == () { return; }
            this.check(true, "a form value with a part missing is reported");
            this.next();
        }
        21 => {
            if !this.set_form(#{ position: "1 2 3" }) || node(view, "numbers-position.z").text != "3" || finding("runtime-ui-control-invalid", "numbers-position") != () { return; }
            this.check(node(view, "numbers-position.z").enabled, "a complete form value restores the vector");
            this.next();
        }
        22 => {
            if !this.type_on(view, "numbers-lost.value", "7", "Enter") || finding("runtime-ui-form-missing", "unpublished") == () { return; }
            this.check(count == 0, "a field over an unpublished form stores nothing and reports it");
            this.finish("");
        }
    }
}
