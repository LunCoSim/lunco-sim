// The application's dialogs, as one windowed editor scene test.
//
// Every dialog is one system surface over the same queue. The test opens the class
// picker and the Fast Run setup of a package with two models, and the prompt for
// unsaved changes, and answers them with their buttons and with Escape. It also
// opens the help of a perspective.
// Negative cases: a perspective and a button that are not there, a class that is not offered, an answer
// without a dialog and a second setup are refused; a run whose end is before its start
// asks again; Cancel returns to the setup as it was.
// Screenshots are saved under target/scene-tests/.
const TEST_KIND = "editor";

const DIALOG = "dialog";
const SOURCE = "package DialogTest\n  model First\n    Real x(start = 1);\n  equation\n    der(x) = -x;\n  end First;\n  model Second\n    Real y(start = 2);\n  equation\n    der(y) = -y;\n  end Second;\nend DialogTest;\n";
// Answers of the window, not ticks.
const TIMEOUT_ANSWERS = 400;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness"], required_inputs: [] }
}

fn act(name, params) {
    wait_until(|m| {
        let result = this.window_command("act", name, params);
        if result == () { return false; }
        if result.ok != true { throw name + " failed: " + result; }
        true
    })
}

// A command that must be refused.
fn refused(name, params, reason) {
    wait_until(|m| {
        let result = this.window_command("refused", name, params);
        if result == () { return false; }
        this.checks.push(t_true(result.ok != true && result.to_string().contains(reason), name + " " + params + " is refused: " + result));
        true
    })
}

// Wait until the panel shows every text and none of the others.
fn shows(surface, texts, hidden, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            let seen = if view.ok == true { view.data.nodes.filter(|node| node.visible).map(|node| node.text) } else { [] };
            let ok = texts.all(|text| seen.some(|shown| shown.contains(text))) && !hidden.some(|text| seen.contains(text));
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + seen }));
            true
        }),
    ])
}

// Wait until `accept` holds for the values of the panel's form.
fn form(panel, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let form = this.window_command("form", "InspectRuntimeUiForm", #{ form_id: panel });
            if form == () { return false; }
            this.answers += 1;
            let values = if form.ok == true { form.data.fields } else { () };
            let ok = values != () && accept.call(values);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + ": " + values));
            true
        }),
    ])
}

fn press(surface, label) { act("PressRuntimeUiNode", #{ surface: surface, label: label }) }
fn key(name) {
    seq([
        act("InjectWindowInput", #{ event: #{ Key: #{ key: name, state: "Pressed" } } }),
        act("InjectWindowInput", #{ event: #{ Key: #{ key: name, state: "Released" } } }),
    ])
}
// Let the window answer `count` times. The simulated clock runs too fast to
// time the window by.
fn answers(count) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            if this.window_command("pause", "InspectRuntimeUiForm", #{ form_id: DIALOG }) != () { this.answers += 1; }
            this.answers >= count
        }),
    ])
}
fn type_text(surface, id, text) {
    seq([act("TypeRuntimeUiNode", #{ surface: surface, id: id, text: text }), answers(40), key("Enter")])
}
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/dialogs_" + name + ".png" }) }
fn closed(what) { shows(DIALOG, [], ["Cancel"], what) }
// The keyboard starts on this button.
fn starts_on(label) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: DIALOG });
            if view == () { return false; }
            this.answers += 1;
            let focused = view.data.nodes.filter(|node| node.focused == true).map(|node| node.label);
            if focused != [label] && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(focused == [label], "the keyboard starts on " + label + ": " + focused));
            true
        }),
    ])
}
// Commands on the package this test makes.
fn on_package(name, params) {
    wait_until(|m| {
        params.doc_id = this.doc;
        let result = this.window_command("act", name, params);
        if result == () { return false; }
        this.checks.push(t_true(result.ok == true, name + ": " + result));
        true
    })
}
// Wait until the row whose key ends in `name` holds `value`, and keep its key.
fn row_shows(name, value, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let form = this.window_command("form", "InspectRuntimeUiForm", #{ form_id: DIALOG });
            if form == () { return false; }
            this.answers += 1;
            this.row = ();
            let shown = ();
            if form.ok == true {
                for key in form.data.fields.keys() {
                    if key.ends_with("/" + name) { this.row = key; shown = form.data.fields[key]; }
                }
            }
            if shown != value && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(shown == value, what + ": " + shown));
            true
        }),
    ])
}
fn change_row(value) {
    wait_until(|m| {
        let result = this.window_command("act", "EditPropertyRow", #{ panel: DIALOG, row: this.row, value: value });
        if result == () { return false; }
        this.checks.push(t_true(result.ok == true, "changed " + this.row + " to " + value + ": " + result));
        true
    })
}

fn task(me, ctx) {
    seq([
        once(|m| { this.checks = []; }),
        wait_until(|m| query("GetReadiness").ready),
        refused("AnswerModal", #{ button: "Cancel" }, "no dialog is open"),
        refused("OpenPerspectiveHelp", #{ perspective: "nowhere" }, "there is no perspective"),
        act("OpenPerspectiveHelp", #{ perspective: "editor" }),
        shows(DIALOG, ["Editor", "Keyboard shortcuts", "Mouse", "Close"], [], "the help of a perspective"),
        starts_on("Close"),
        shot("help"),
        key("Escape"),
        shows(DIALOG, [], ["Close"], "Escape closes the help"),
        once(|m| {
            let made = cmd("CreateNewScratchModel", #{ source: SOURCE, name: "DialogTest" });
            this.checks.push(t_true(made.ok == true, "made a package: " + made));
            this.doc = made.data.doc_id;
        }),
        answers(40),

        on_package("CompileFromView", #{ run: false }),
        shows(DIALOG, ["Which class should Compile build?", "Class", "Compile", "Cancel"], [], "a package with two models asks which one to compile"),
        row_shows("class", "DialogTest.First", "the first model is picked"),
        refused("ConfirmClassPicker", #{ qualified: "DialogTest.Third" }, "is not offered"),
        refused("AnswerModal", #{ button: "Save" }, "has no button"),
        change_row("DialogTest.Second"),
        row_shows("class", "DialogTest.Second", "the other model can be picked"),
        shot("class_picker"),
        press(DIALOG, "Cancel"),
        closed("Cancel closes the picker"),

        on_package("OpenFastRunSetup", #{}),
        shows(DIALOG, ["Set up the run", "End", "Solver", "Run", "Cancel"], ["The end time must be greater than the start time."], "Fast Run asks for its setup"),
        refused("OpenFastRunSetup", #{}, "already open"),
        row_shows("end", "1", "the run ends at the default time"),
        change_row("-1"),
        shows(DIALOG, ["The end time must be greater than the start time."], [], "the setup says why it cannot run"),
        press(DIALOG, "Run"),
        answers(20),
        shows(DIALOG, ["Set up the run", "The end time must be greater than the start time."], [], "and asks again"),
        shot("fast_run"),
        key("Escape"),
        closed("Escape closes the setup"),
        on_package("OpenFastRunSetup", #{}),
        row_shows("end", "1", "Escape returned to the setup as it was"),
        press(DIALOG, "Cancel"),
        closed("Cancel closes the setup"),

        act("Exit", #{ force: false }),
        shows(DIALOG, ["Save changes to", "Save", "Don't save", "Cancel"], [], "leaving asks about the unsaved package"),
        starts_on("Save"),
        shot("unsaved"),
        press(DIALOG, "Cancel"),
        closed("Cancel stays in the application"),

        on_package("CompileFromView", #{ run: false }),
        shows(DIALOG, ["Which class should Compile build?"], [], "the picker opens again"),
        starts_on("Compile"),
        key("Escape"),
        closed("Escape closes the picker"),

        once(|m| report_verdict(this.checks, "DIALOGS", "DIALOGS")),
    ])
}
