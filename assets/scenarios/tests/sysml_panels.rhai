// The SysML panels, as one windowed editor scene test.
//
// SysML Requirements lists the requirements of the Twin, searches them, and adds the
// definitions. The requirement chosen there shows in Requirement Details, whose test
// runs in a scene of its own; its evidence and verdict then change the row. The Twin
// panel shows the model; a double click opens the source at the declaration.
// Negative cases: an unknown requirement, an unknown choice of tests, a problem the
// sources do not have and a stop without a run are refused, and so is a run while
// the source has unsaved text.
// Screenshots are saved under target/scene-tests/.
const TEST_KIND = "editor";

const LIST = "sysml_requirements";
const DETAILS = "sysml_requirement_details";
const TWIN = "lunco.workbench.twin_browser";
const SOURCE = "source_editor";
const TIMEOUT_ANSWERS = 300;
// The test of the requirement starts another LunCoSim.
const RUN_ANSWERS = 6000;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["GetReadiness"],
       required_inputs: [#{ owner: "sysml.twin-analysis", identity: twin_source_identity() }] }
}

// Record a check, and print it so a test that stops shows how far it came.
fn check(ok, what) {
    print("sysml: " + (if ok { "ok" } else { "FAILED" }) + " " + what);
    this.checks.push(t_true(ok, what));
}

fn act(name, params) {
    wait_until(|m| {
        let result = this.window_command("act", name, params);
        if result == () { return false; }
        if result.ok != true { throw name + " failed: " + result; }
        true
    })
}

fn refused(name, params, reason) {
    wait_until(|m| {
        let result = this.window_command("refused", name, params);
        if result == () { return false; }
        this.check(result.ok != true && result.to_string().contains(reason), name + " is refused: " + result);
        true
    })
}

// Ask `name` until `accept` holds for what `read` finds in the answer.
fn ask(name, params, patience, read, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let result = this.window_command("ask", name, params);
            if result == () { return false; }
            this.answers += 1;
            this.data = result.data;
            let found = if result.ok == true { read.call(result.data) } else { () };
            let ok = found != () && accept.call(found);
            if !ok && this.answers < patience { return false; }
            this.check(ok, what + if ok { "" } else { ": " + found });
            true
        }),
    ])
}

// The rows of the requirements table by name, each with its cells.
fn rows(patience, accept, what) {
    ask("InspectRuntimeUiTables", #{ surface: LIST }, patience, |data| {
        for table in data.tables {
            if table.table != "requirements" { continue; }
            let found = #{};
            for cells in table.visible_cells { found[cells[0]] = cells; }
            return found;
        }
        ()
    }, accept, what)
}
fn tree(accept, what) {
    seq([
        ask("InspectRuntimeUiTables", #{ surface: TWIN }, TIMEOUT_ANSWERS,
            |data| data.tables[0].visible_cells.map(|cells| cells[0]), accept, what),
        once(|m| { this.tree = this.data.tables[0]; }),
    ])
}
fn texts(surface, patience, accept, what) {
    ask("InspectRuntimeUiNodes", #{ surface: surface }, patience, |data| {
        let shown = [];
        for node in data.nodes { if node.visible && node.text != () { shown.push(node.text); } }
        shown
    }, accept, what)
}
fn has(found, wanted) { wanted.all(|text| found.contains(text)) }

fn row_act(label, what) {
    wait_until(|m| {
        let at = -1;
        for i in 0..this.tree.visible_cells.len() { if this.tree.visible_cells[i][0] == label { at = i; } }
        if at < 0 { throw "no row " + label; }
        let result = this.window_command("row", "ActOnTreeRow", #{ tree: TWIN, row: this.tree.visible_rows[at], act: what, value: "" });
        if result == () { return false; }
        this.check(result.ok == true, what + " " + label + " is accepted: " + result);
        true
    })
}
fn press(surface, node) { act("PressRuntimeUiNode", node + #{ surface: surface }) }
fn input(event) { act("InjectWindowInput", #{ event: event }) }
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/sysml_panels_" + name + ".png" }) }

fn task(me, ctx) {
    seq([
        once(|m| { this.checks = []; }),
        wait_until(|m| query("GetReadiness").ready),
        act("ActivatePerspective", #{ id: "editor" }),
        act("FocusPanel", #{ id: DETAILS }),
        act("FocusPanel", #{ id: LIST }),
        rows(TIMEOUT_ANSWERS, |found| found.len() == 2 && found.powerBudget[1] == "INCOMPLETE" && found.otherBudget[2].contains("NO VERIFY"),
            "the requirements of the model are listed, with what is missing"),
        texts(DETAILS, TIMEOUT_ANSWERS, |found| found.some(|text| text.contains("Choose a requirement")), "no requirement is chosen yet"),
        press(LIST, #{ id: "requirements-definitions" }),
        rows(TIMEOUT_ANSWERS, |found| found.contains("PowerBudget"), "Definitions adds the definition"),
        press(LIST, #{ id: "requirements-definitions" }),
        rows(TIMEOUT_ANSWERS, |found| !found.contains("PowerBudget"), "and takes it away again"),
        act("TypeRuntimeUiNode", #{ surface: LIST, id: "requirements-search", text: "other" }),
        rows(TIMEOUT_ANSWERS, |found| found.keys() == ["otherBudget"], "the search leaves the match"),
        input(#{ Key: #{ key: "ControlLeft", state: "Pressed" } }),
        input(#{ Key: #{ key: "KeyA", state: "Pressed", text: "a" } }),
        input(#{ Key: #{ key: "KeyA", state: "Released" } }),
        input(#{ Key: #{ key: "ControlLeft", state: "Released" } }),
        input(#{ Key: #{ key: "Backspace", state: "Pressed" } }),
        input(#{ Key: #{ key: "Backspace", state: "Released" } }),
        rows(TIMEOUT_ANSWERS, |found| found.len() == 2, "without it both are back"),

        refused("SelectSysmlRequirement", #{ requirement: "AsyncTwinAnalysis::nothing" }, "has no requirement"),
        refused("RunSysmlTests", #{ tests: "some" }, "is not a choice of tests"),
        refused("RunSysmlTests", #{ tests: "chosen" }, "no mapped test"),
        refused("OpenSysmlProblem", #{ problem: 4 }, "have no problem 4"),
        refused("StopSysmlTests", #{}, "no SysML test is running"),

        act("SelectSysmlRequirement", #{ requirement: "AsyncTwinAnalysis::powerBudget" }),
        texts(DETAILS, TIMEOUT_ANSWERS, |found| has(found, ["powerBudget", "Verify the nominal electrical output of the rover.", "Run the test"]),
            "the details show the statement and the test"),
        shot("chosen"),

        act("SetBrowserSection", #{ id: "lunco.sysml.model" }),
        act("FocusPanel", #{ id: TWIN }),
        tree(|found| has(found, ["AsyncTwinAnalysis", "Rover"]), "the Twin panel shows the model"),
        row_act("Rover", "press"),
        texts(DETAILS, TIMEOUT_ANSWERS, |found| has(found, ["Rover", "Part definition"]), "a pressed element shows in the details"),
        shot("model"),
        row_act("Rover", "open"),
        ask("InspectRuntimeUiCode", #{ surface: SOURCE }, TIMEOUT_ANSWERS, |data| if data.editors.is_empty() { () } else { data.editors[0] },
            |shown| shown.text.contains("package AsyncTwinAnalysis") && shown.caret[0] > 1 && shown.focused, "its source opens at the declaration"),
        shot("source"),
        input(#{ Key: #{ key: "KeyX", state: "Pressed", text: "x" } }),
        input(#{ Key: #{ key: "KeyX", state: "Released" } }),
        act("FocusPanel", #{ id: LIST }),
        texts(LIST, TIMEOUT_ANSWERS, |found| found.some(|text| text.contains("Save the SysML sources first")), "unsaved text holds back the tests"),
        refused("RunSysmlTests", #{ tests: "all" }, "Save the SysML sources first"),
        act("EditRuntimeUiCode", #{ surface: SOURCE, id: "source-editor-text", command: "undo" }),
        texts(LIST, TIMEOUT_ANSWERS, |found| !found.some(|text| text.contains("Save the SysML sources first")), "without it they may run"),

        act("RunSysmlTests", #{ tests: "all" }),
        rows(TIMEOUT_ANSWERS, |found| found.powerBudget[1] == "RUNNING", "the row says that the test runs"),
        refused("RunSysmlTests", #{ tests: "all" }, "Wait until the tests"),
        rows(RUN_ANSWERS, |found| found.powerBudget[2].contains("PASS") && found.powerBudget[1] == "VERIFIED", "its evidence verifies the requirement"),
        texts(LIST, TIMEOUT_ANSWERS, |found| found.some(|text| text.contains("1 passed, 0 failed")), "and the panel sums up the run"),
        shot("verified"),
        once(|m| { report_verdict(this.checks, "SYSML PANELS", "SYSML_PANELS"); }),
    ])
}
