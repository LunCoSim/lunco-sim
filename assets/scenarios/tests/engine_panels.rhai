// The engine's own HTML dock panels, as one windowed editor scene test.
//
// Joint State, Command Deck, Console and Diagnostics ship as HTML, CSS and
// `runtime_ui` actions over data their domain crates publish. The test reads
// what each panel shows and presses its buttons with the real pointer: the
// empty state without a selection, a rover's joints, requesting and releasing
// its control, the findings of a new Modelica model, the jump from a finding
// to the source, and clearing both logs. Negative cases: a part without joints
// or inputs offers no control request, and a finding that does not exist is
// rejected. Screenshots are saved under target/scene-tests/.
const TEST_KIND = "editor";

const JOINTS = "sandbox_joint_state";
const DECK = "command_deck";
const CONSOLE = "modelica_console";
const DIAGNOSTICS = "modelica_diagnostics";
const ROVER = "/PhysicalRoverControls/SkidPhysical";
const PART = "/PhysicalRoverControls/Ground";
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
            let ok = texts.all(|text| seen.contains(text)) && !hidden.some(|text| seen.contains(text));
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + seen }));
            true
        }),
    ])
}

// Wait until `accept` holds for the panel's table.
fn table(surface, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("table", "InspectRuntimeUiTables", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            let shown = if view.ok == true && view.data.tables.len() == 1 { view.data.tables[0] } else { () };
            let ok = shown != () && accept.call(shown);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.shown = shown;
            this.checks.push(t_true(ok, what + ": " + shown));
            true
        }),
    ])
}

fn press(surface, label) { act("PressRuntimeUiNode", #{ surface: surface, label: label }) }
fn select(path) { act("SelectEntities", #{ entity_ids: [find_path(path)], gizmo: false }) }
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/engine_panels_" + name + ".png" }) }

fn finding(row) {
    let cells = row.first_visible_cells;
    cells.len() == 5 && cells[3].contains(":") && row.headings == ["time", "level", "model", "line", "message"]
}

fn task(me, ctx) {
    seq([
        once(|m| { this.checks = []; }),
        wait_until(|m| query("GetReadiness").ready),

        act("FocusPanel", #{ id: DECK }),
        shows(DECK, ["Select an entity in the scene"], ["Request control", "Release control"], "nothing selected: the deck asks for a selection"),
        act("FocusPanel", #{ id: JOINTS }),
        shows(JOINTS, ["No vessel selected"], ["joint"], "nothing selected: no joint table"),

        // The window rejects the id until it has projected the prim.
        wait_until(|m| {
            let selected = this.window_command("first", "SelectEntities", #{ entity_ids: [find_path(ROVER)], gizmo: false });
            selected != () && selected.ok == true
        }),
        table(JOINTS, |shown| shown.row_count >= 4 && shown.first_visible_cells.contains("revolute"), "the rover's joints are listed"),
        // Joint State opens in its own perspective, where the deck was not open.
        act("FocusPanel", #{ id: DECK }),
        shows(DECK, ["Request control"], ["Release control", "Select an entity in the scene"], "the rover's control can be requested"),
        shot("rover"),
        press(DECK, "Request control"),
        shows(DECK, ["Controlled by you", "Release control"], ["Request control"], "the pressed request takes control"),
        press(DECK, "Release control"),
        shows(DECK, ["Request control"], ["Controlled by you", "Release control"], "the pressed release gives it back"),

        select(PART),
        shows(DECK, ["No live writable control endpoint"], ["Release control"], "a part without inputs has no control endpoint"),
        refused("PressRuntimeUiNode", #{ surface: DECK, id: "command-deck-request" }, "command-deck-request"),

        // The command has no answer; its document shows in the panel below.
        once(|m| { cmd("NewDocument", #{ kind: "modelica" }); }),
        act("FocusPanel", #{ id: DIAGNOSTICS }),
        table(DIAGNOSTICS, |shown| shown.row_count > 0 && finding(shown), "the findings of a new model are listed"),
        // No id means the active document.
        act("SetViewMode", #{ mode: "text" }),
        refused("GoToModelicaDiagnostic", #{ entry: 999999 }, "no entry 999999"),
        wait_until(|m| {
            let key = this.shown.visible_rows[0];
            let jump = this.window_command("jump", "GoToModelicaDiagnostic", #{ entry: parse_int(key.split(".")[0]) });
            if jump == () { return false; }
            this.checks.push(t_true(jump.ok == true, "a finding opens its source: " + jump));
            true
        }),
        wait(1.0),
        shot("diagnostics"),
        press(DIAGNOSTICS, "Clear"),
        shows(DIAGNOSTICS, ["0 messages"], ["time"], "the pressed Clear empties Diagnostics"),

        act("FocusPanel", #{ id: CONSOLE }),
        table(CONSOLE, |shown| shown.visible_rows.len() > 0 && shown.headings == ["time", "level", "message"]
            && shown.first_visible_classes.contains("table-row-") && shown.scroll >= shown.scroll_max - 1.0, "the console lists messages by severity and shows the last one"),
        shot("console"),
        press(CONSOLE, "Clear"),
        shows(CONSOLE, ["0 messages", "No messages yet"], ["time"], "the pressed Clear empties the console"),

        once(|m| report_verdict(this.checks, "ENGINE PANELS", "ENGINE_PANELS")),
    ])
}
