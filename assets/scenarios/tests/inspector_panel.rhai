// The Inspector over a live object and over a USD preview, as one windowed test.
//
// The panel (`assets/ui/property_panel.html`) lists the properties its Rust sections
// describe. The test edits a live object by typing into the panel with the real
// keyboard and by the row command, selects two objects, of which the last one is
// shown and edited, opens a closed section, then selects a prim of
// another file in a USD preview, where every edit belongs to the document: a
// transform, a variant and their undo. Last, a component parameter goes through its
// draft, the proposal and the commit.
// Negative cases: an unknown row, text a row cannot hold, a choice that is not
// offered, an edit of an object that is no longer selected, and a script that
// writes the application's form.
const TEST_KIND = "editor";

import "lunco://scripting/tools/assembly_ui" as assembly_ui;

const PANEL = "sandbox_inspector";
const PRIM = "/AssemblyPropertyEditorTest/Assembly/Panel";
const PARENT = "/AssemblyPropertyEditorTest/Assembly";
// The running scene uses a copy of this file.
const PREVIEWED = "scenes/tests/assembly_property_editor.usda";
const PREVIEW = 1;
const MOTOR = "components/mobility/motor.usda";
const MOTOR_PREVIEW = 2;
// Answers of the window, not ticks.
const TIMEOUT_ANSWERS = 400;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ListOpenDocuments"], required_inputs: [] }
}

fn act(name, params) {
    wait_until(|m| {
        let result = this.window_command("act", name, params);
        if result == () { return false; }
        if result.ok != true { throw name + " failed: " + result; }
        true
    })
}

// Record a check, and print it so a test that stops shows how far it came.
fn check(ok, what) {
    print("inspector: " + (if ok { "ok" } else { "FAILED" }) + " " + what);
    this.checks.push(t_true(ok, what));
}

// Wait until `accept` holds for the values the panel shows. Keys lose the part
// that names the selected object.
fn values(accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let form = this.window_command("form", "InspectRuntimeUiForm", #{ form_id: PANEL });
            if form == () { return false; }
            this.answers += 1;
            this.keys = #{};
            let shown = #{};
            if form.ok == true {
                for key in form.data.fields.keys() {
                    let name = key.sub_string(key.index_of("/") + 1);
                    this.keys[name] = key;
                    shown[name] = form.data.fields[key];
                }
            }
            let ok = accept.call(shown);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.check(ok, what + if ok { "" } else { ": " + shown });
            true
        }),
    ])
}

// Select live objects; the window rejects an id until it has projected the prim.
fn select(paths) {
    wait_until(|m| {
        let ids = paths.map(|path| find_path(path));
        let selected = this.window_command("select", "SelectEntities", #{ entity_ids: ids, gizmo: false });
        selected != () && selected.ok == true
    })
}

// Change one row of the shown object by its command.
fn edit(row, value) {
    wait_until(|m| {
        let result = this.window_command("edit", "EditPropertyRow", #{ panel: PANEL, row: this.keys[row], value: value });
        if result == () { return false; }
        this.check(result.ok == true, row + " takes " + value + ": " + result);
        true
    })
}

// Press a button row of the shown object. Buttons hold no value, so their key is
// built from the object part of another row's.
fn push_button(row) {
    wait_until(|m| {
        let other = this.keys["transform/translate"];
        let key = other.sub_string(0, other.index_of("/") + 1) + row;
        let result = this.window_command("push", "EditPropertyRow", #{ panel: PANEL, row: key, value: "" });
        if result == () { return false; }
        this.check(result.ok == true, row + " is pressed: " + result);
        true
    })
}

fn refused(row, value, reason) {
    wait_until(|m| {
        let key = if this.keys.contains(row) { this.keys[row] } else { row };
        let result = this.window_command("refused", "EditPropertyRow", #{ panel: PANEL, row: key, value: value });
        if result == () { return false; }
        this.check(result.ok != true && result.to_string().contains(reason), row + " refuses " + value + ": " + result);
        true
    })
}

// Wait until the panel shows the text, or no longer does.
fn shows(text, expected, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: PANEL });
            if view == () { return false; }
            this.answers += 1;
            let ok = view.ok == true && view.data.nodes.some(|node| node.visible && node.text == text) == expected;
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.check(ok, what);
            true
        }),
    ])
}

fn press(label) { act("PressRuntimeUiNode", #{ surface: PANEL, label: label }) }
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/inspector_panel_" + name + ".png" }) }

// Let the window answer `count` times. The simulated clock runs too fast to
// time the window by.
fn answers(count) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            if this.window_command("pause", "InspectRuntimeUiForm", #{ form_id: PANEL }) != () { this.answers += 1; }
            this.answers >= count
        }),
    ])
}

fn key(name) {
    seq([
        act("InjectWindowInput", #{ event: #{ Key: #{ key: name, state: "Pressed" } } }),
        act("InjectWindowInput", #{ event: #{ Key: #{ key: name, state: "Released" } } }),
    ])
}

// Keep the id of an open USD document as `field`.
fn document(title, field) {
    wait_until(|m| {
        let open = query("ListOpenDocuments");
        if open == () { return false; }
        for item in open.open_documents {
            if item.kind == "usd" && item.title == title { this[field] = item.doc_id; }
        }
        field in this
    })
}

// Select a prim of a preview once the preview shows its document.
fn select_in_preview(preview, path) {
    seq([
        wait_until(|m| {
            let viewport = this.window_query("viewport", "InspectUsdViewport", #{});
            if viewport == () || viewport.ok == false { return false; }
            viewport.previews.some(|shown| shown.preview == preview && shown.projection_ready == true)
        }),
        act("SelectUsdPrim", #{ preview: preview, path: path, extend: false, toggle: false }),
        act("FocusPanel", #{ id: PANEL }),
    ])
}

fn undo() { once(|m| { cmd("UndoDocument", #{ doc_id: this.doc }); }) }

fn task(me, ctx) {
    seq([
        once(|m| { this.checks = []; this.keys = #{}; }),
        wait_until(|m| query("GetReadiness").ready),
        act("FocusPanel", #{ id: PANEL }),
        shows("No entity selected", true, "nothing selected: the panel says so"),

        select([PRIM]),
        values(|v| v["position/xyz"] == "11 0 0" && v["material/roughness"] == "0.5", "the live object's position and material are shown"),
        // Focus selects the shown number, so the typed one replaces it. One key
        // arrives per frame.
        act("TypeRuntimeUiNode", #{ surface: PANEL, label: "Position X", text: "11.25" }),
        answers(40),
        key("Enter"),
        values(|v| v["position/xyz"] == "11.25 0 0", "a typed coordinate moves the object along one axis"),
        edit("material/roughness", "0.25"),
        values(|v| v["material/roughness"] == "0.25", "the material row changes the surface"),
        refused("material/roughness", "1.5", "1.5"),
        refused("position/xyz", "NaN 0 0", "finite"),
        refused("position/xyz", "1 2", "3"),
        refused("no/such/row", "1", "no editable row"),
        values(|v| v["position/xyz"] == "11.25 0 0" && v["material/roughness"] == "0.25", "refused values change nothing"),
        select([PRIM, PARENT]),
        values(|v| v["position/xyz"] == "0 0 0", "of two selected objects the last one is shown"),
        edit("position/xyz", "0 2 0"),
        values(|v| v["position/xyz"] == "0 2 0", "and an edit moves it"),
        select([PARENT, PRIM]),
        values(|v| v["position/xyz"] == "11.25 0 0" && v["material/roughness"] == "0.25", "the other selected object is unchanged"),
        shows("New shader from template", false, "the shader tools start closed"),
        press("+ Live shader tools"),
        shows("New shader from template", true, "a pressed title opens its section"),
        press("– Live shader tools"),
        shows("New shader from template", false, "pressed again it closes"),
        shot("live"),
        // A script may not write the application's form.
        wait_until(|m| {
            let written = this.window_command("forge", "SetRuntimeUiFormValues", #{ form_id: PANEL, values: #{ "position/xyz": "0 0 0" } });
            if written == () { return false; }
            this.check(written.ok != true, "a script cannot write the Inspector's form: " + written);
            true
        }),

        // Another file than the running scene, which a variant change would reload.
        once(|m| { cmd("OpenUsdSourceDocument", #{ source: "lunco://" + PREVIEWED }); }),
        document("assembly_property_editor", "doc"),
        once(|m| {
            this.live_row = this.keys["position/xyz"];
            let opened = assembly_ui::open_session(PREVIEW, this.doc, "@root@");
            if opened.ok != true { throw "the preview did not open: " + opened; }
        }),
        select_in_preview(PREVIEW, PRIM),
        values(|v| v["transform/translate"] == "11 0 0" && !v.contains("position/xyz"), "the preview shows the document's transform, not the live position"),
        wait_until(|m| {
            let late = this.window_command("late", "EditPropertyRow", #{ panel: PANEL, row: this.live_row, value: "0 0 0" });
            if late == () { return false; }
            this.check(late.ok != true, "an edit of the object selected before is refused: " + late);
            true
        }),
        edit("transform/translate", "3 0.5 0"),
        values(|v| v["transform/translate"] == "3 0.5 0", "the transform edit reaches the document and its preview"),
        undo(),
        values(|v| v["transform/translate"] == "11 0 0", "undo restores the transform"),
        edit("transform/rotate", "0 45 0"),
        values(|v| v["transform/rotate"] == "0 45 0" && v["transform/translate"] == "11 0 0", "a rotation is shown as typed and keeps the position"),
        undo(),
        values(|v| v["transform/rotate"] == "0 0 0", "undo restores the rotation"),
        values(|v| v["variants/configuration"] == "base", "the authored variant is shown"),
        refused("variants/configuration", "huge", "not one of the choices"),
        edit("variants/configuration", "wide"),
        values(|v| v["variants/configuration"] == "wide", "the chosen variant is composed"),
        undo(),
        values(|v| v["variants/configuration"] == "base", "undo restores the variant"),
        edit("material/roughness", "0.75"),
        shows("Apply to USD", true, "a USD material edit waits for Apply"),
        push_button("material/discard"),
        values(|v| v["material/roughness"] != "0.75", "Discard drops the waiting edit"),
        shot("preview"),

        once(|m| { cmd("OpenUsdSourceDocument", #{ source: "lunco://" + MOTOR }); }),
        document("motor", "motor"),
        once(|m| {
            let opened = assembly_ui::open_session(MOTOR_PREVIEW, this.motor, "@root@");
            if opened.ok != true { throw "the motor preview did not open: " + opened; }
        }),
        select_in_preview(MOTOR_PREVIEW, "/Motor"),
        values(|v| v["parameters/physics:mass"] == "8", "a property with an authored range is a parameter"),
        refused("parameters/physics:mass", "300", "200"),
        edit("parameters/physics:mass", "12.5"),
        values(|v| "shader/part" in v || "material/roughness" in v, "the housing's material is shown beside them"),
        shows("Prepare component proposal", true, "a changed parameter can become a proposal"),
        shows("No proposal for this component.", true, "a draft is not a proposal yet"),
        push_button("parameters/prepare"),
        shows("No proposal for this component.", false, "the proposal is listed"),
        values(|v| v["parameters/physics:mass"] == "8", "a proposal does not change the document"),
        shot("proposal"),
        wait_until(|m| {
            let view = this.window_command("commit", "InspectRuntimeUiNodes", #{ surface: PANEL });
            if view == () || view.ok != true { return false; }
            for node in view.data.nodes {
                if node.role == "button" && node.text.starts_with("Commit #") { this.commit = node.text; }
            }
            "commit" in this
        }),
        wait_until(|m| {
            let pressed = this.window_command("press_commit", "PressRuntimeUiNode", #{ surface: PANEL, label: this.commit });
            pressed != () && pressed.ok == true
        }),
        values(|v| v["parameters/physics:mass"] == "12.5", "the committed proposal changes the document"),
        once(|m| { cmd("UndoDocument", #{ doc_id: this.motor }); }),
        values(|v| v["parameters/physics:mass"] == "8", "undo restores the parameter"),

        once(|m| report_verdict(this.checks, "INSPECTOR PANEL", "INSPECTOR_PANEL")),
    ])
}
