// The Ports and Port Details panels, as one windowed editor scene test.
//
// Ports is a tree of the scene's ports with live values. The test opens the rover,
// searches its throttle, chooses it, holds it at a value in Port Details, reads that
// value back in the tree and releases it.
// Nothing is wired to the throttle, so the released port keeps its value.
// Negative cases: a value that is no number is refused, so is a row that is not in
// the tree, and a search without a match lists nothing.
// Screenshots are saved under target/scene-tests/.
const TEST_KIND = "editor";

const PORTS = "port_inspector";
const DETAILS = "port_details";
const TIMEOUT_ANSWERS = 300;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["GetReadiness"], required_inputs: [] }
}

// Record a check, and print it so a test that stops shows how far it came.
fn check(ok, what) {
    print("ports: " + (if ok { "ok" } else { "FAILED" }) + " " + what);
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

// Ask `name` until `accept` holds for the answer's data, which stays in `this.data`.
fn ask(name, params, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let result = this.window_command("ask", name, params);
            if result == () { return false; }
            this.answers += 1;
            this.data = if result.ok == true { result.data } else { () };
            let ok = this.data != () && accept.call(this.data, this.port);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.check(ok, what + if ok { "" } else { ": " + result });
            true
        }),
    ])
}

// Wait for the tree's rows, each the label and what stands behind it.
fn tree(accept, what) {
    ask("InspectRuntimeUiTables", #{ surface: PORTS }, |data, port| data.tables.len() == 1 && accept.call(data.tables[0], port), what)
}
fn labels(view) { view.visible_cells.map(|cells| cells[0]) }
fn cell(view, label) {
    for cells in view.visible_cells { if cells[0] == label { return cells[1]; } }
    "no such row"
}
// The rover's input, which has a row of its own beside an output of the same name.
fn throttle(view) {
    for key in view.visible_rows { if key.ends_with(":in:throttle") { return key; } }
    "no such row"
}
fn value_of(view, key) {
    let at = view.visible_rows.index_of(key);
    if at < 0 { "no such row" } else { view.visible_cells[at][1] }
}

fn on_row(key, what) {
    wait_until(|m| {
        let result = this.window_command("row", "ActOnTreeRow", #{ tree: PORTS, row: if key == () { this.port } else { key }, act: what, value: "" });
        if result == () { return false; }
        this.check(if key == () { result.ok == true } else { result.ok != true && result.to_string().contains("has no row") }, what + " a row: " + result);
        true
    })
}

// Change a row of Port Details; `reason` is why it is refused.
fn edit(row, value, reason) {
    wait_until(|m| {
        let result = this.window_command("edit", "EditPropertyRow", #{ panel: DETAILS, row: this.port + "/control/" + row, value: value });
        if result == () { return false; }
        let ok = if reason == "" { result.ok == true } else { result.ok != true && result.to_string().contains(reason) };
        this.check(ok, row + " " + value + ": " + result);
        true
    })
}
fn shows(texts, what) {
    ask("InspectRuntimeUiNodes", #{ surface: DETAILS }, |data, port| texts.all(|text| data.nodes.some(|node| node.visible && node.text == text)), what)
}
fn hides(text, what) {
    ask("InspectRuntimeUiNodes", #{ surface: DETAILS }, |data, port| !data.nodes.some(|node| node.visible && node.text == text), what)
}
fn search(text) {
    seq([
        act("TypeRuntimeUiNode", #{ surface: PORTS, id: "tree-search", text: "x" }),
        ask("InspectRuntimeUiForm", #{ form_id: PORTS }, |data, port| data.fields.search.contains("x"), "the search field takes text"),
        act("InjectWindowInput", #{ event: #{ Key: #{ key: "ControlLeft", state: "Pressed" } } }),
        act("InjectWindowInput", #{ event: #{ Key: #{ key: "KeyA", state: "Pressed", text: "a" } } }),
        act("InjectWindowInput", #{ event: #{ Key: #{ key: "KeyA", state: "Released" } } }),
        act("InjectWindowInput", #{ event: #{ Key: #{ key: "ControlLeft", state: "Released" } } }),
        act("InjectWindowInput", #{ event: #{ Key: #{ key: "KeyX", state: "Pressed", text: text } } }),
        act("InjectWindowInput", #{ event: #{ Key: #{ key: "KeyX", state: "Released" } } }),
    ])
}
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/ports_panel_" + name + ".png" }) }

fn task(me, ctx) {
    seq([
        once(|m| { this.checks = []; this.port = (); }),
        wait_until(|m| query("GetReadiness").ready),
        act("ActivatePerspective", #{ id: "analysis" }),
        act("FocusPanel", #{ id: PORTS }),
        tree(|view, port| labels(view).contains("Rover") && !labels(view).contains("Throttle"), "the scene's parts are listed, the rover closed"),
        shows(["Choose a port in Ports to see and set it."], "no port is chosen yet"),
        search("no port is called this"),
        tree(|view, port| view.row_count == 0, "a search without a match lists nothing"),
        search("throttle"),
        tree(|view, port| throttle(view) != "no such row", "the search finds the throttle in the closed rover"),
        once(|m| { this.port = throttle(this.data.tables[0]); }),
        on_row("port:1:in:nothing", "press"),
        on_row((), "press"),
        tree(|view, port| view.chosen == [port], "the pressed port is selected"),
        shows(["Throttle", "Rover", "Input", "Hold at"], "Port Details shows it"),
        edit("set", "fast", "enter a number"),
        edit("set", "0.25", ""),
        tree(|view, port| value_of(view, port) == "0.25", "the rover holds the value"),
        shows(["Held at", "Release"], "and the details say so"),
        shot("held"),
        edit("release", "", ""),
        hides("Release", "a released port is no longer held"),
        tree(|view, port| value_of(view, port) == "0.25", "and keeps its value, as nothing is wired to it"),
        once(|m| { report_verdict(this.checks, "PORTS PANEL", "PORTS_PANEL"); }),
    ])
}
