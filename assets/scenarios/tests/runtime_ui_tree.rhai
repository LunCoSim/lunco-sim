// Tree rows of a runtime UI table, as one windowed editor scene test.
//
// The Twin around this scene ships one window with a tree of 50 sites that start
// closed. The scenario owns the data: it publishes the 100 samples of a site only
// when the site opens, keeps the selection, and gives a sample its new name. The
// test opens a site by its sign and closes it from the keyboard, moves between a
// site and its samples with Left and Right, selects several rows with Ctrl,
// opens one with a double click and with Enter, chooses from the menu that a right
// click and the menu key open, renames with F2, and drags a row.
// Negative cases: Escape leaves the name, and a site, a row that is not shown and
// a tree that is not shown refuse a rename.
// Screenshots are saved under target/scene-tests/. The window World serves the
// tree, so every wait counts its answers.
const TEST_KIND = "editor";

const SURFACE = "sample-tree";
const SITES = 50;
const SAMPLES = 100;
const TIMEOUT_ANSWERS = 400;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness"], required_inputs: [] }
}

fn on_event(me, evt, ctx) {
    if evt.name != "runtime.ui.action" || evt.value.action != "sample.act" { return; }
    let what = evt.value.parameters;
    this.acts.push(what.act + " " + what.row + switch what.act { "menu" => " " + what.key, "rename" => " " + what.value, _ => "" });
    switch what.act {
        "toggle" => {
            if this.open.contains(what.row) { this.open.retain(|site| site != what.row); } else { this.open.push(what.row); }
        }
        "press" => { this.chosen = [what.row]; }
        "add" => {
            if this.chosen.contains(what.row) { this.chosen.retain(|key| key != what.row); } else { this.chosen.push(what.row); }
        }
        "rename" => { this.names[what.row] = what.value; }
        _ => {}
    }
}

fn rows() {
    let rows = [];
    for site in 1..(SITES + 1) {
        let key = "s" + site;
        let open = this.open.contains(key);
        rows.push(#{ key: key, name: "Site " + site, open: open.to_string() });
        if !open { continue; }
        for sample in 1..(SAMPLES + 1) {
            let id = key + "-" + sample;
            let name = if id in this.names { this.names[id] } else { "Sample " + site + "." + sample };
            rows.push(#{ key: id, name: name, mass: sample + " g", depth: "1", menu: "sample", rename: name, drag: "true" });
        }
    }
    rows
}

fn publish(source, items) {
    wait_until(|m| {
        let result = this.window_command("publish", "SetRuntimeUiDataSource", #{ namespace: SURFACE, source: source, items: this.call(items), merge: false });
        if result == () { return false; }
        if result.ok != true { throw source + " was not published: " + result; }
        true
    })
}
fn publish_all() {
    seq([
        publish("samples", || this.rows()),
        publish("chosen", || this.chosen.map(|key| #{ key: key })),
    ])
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

// Wait until `accept` holds for the tree.
fn tree(accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("tree", "InspectRuntimeUiTables", #{ surface: SURFACE });
            if view == () { return false; }
            this.answers += 1;
            this.view = if view.ok == true && view.data.tables.len() == 1 { view.data.tables[0] } else { () };
            let ok = this.view != () && accept.call(this.view);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + this.view }));
            true
        }),
    ])
}

// Wait until the row last did `expected`, then show what its owner made of it.
fn did(expected, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            if this.window_command("pause", "InspectRuntimeUiTables", #{ surface: SURFACE }) != () { this.answers += 1; }
            let ok = !this.acts.is_empty() && this.acts[this.acts.len() - 1] == expected;
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + ": " + this.acts));
            this.acts = [];
            true
        }),
        publish_all(),
    ])
}

fn answers(count) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            if this.window_command("pause", "InspectRuntimeUiTables", #{ surface: SURFACE }) != () { this.answers += 1; }
            this.answers >= count
        }),
    ])
}

fn input(event) { act("InjectWindowInput", #{ event: event }) }
fn hold(name, state) { input(#{ Key: #{ key: name, state: state } }) }
fn key(name) { seq([hold(name, "Pressed"), hold(name, "Released"), answers(6)]) }

// Type where the focus is. F24 is a real key that no binding uses; the text
// carries the character.
fn type_here(text) {
    let keys = [];
    for letter in text {
        keys.push(act("InjectWindowInput", #{ event: #{ Key: #{ key: "F24", state: "Pressed", text: letter.to_string() } } }));
        keys.push(hold("F24", "Released"));
    }
    keys.push(answers(20));
    seq(keys)
}

// Where the row at `place` in view is, `x` from its left end.
fn at(place, x) {
    let body = this.view.body_rect;
    let height = (body[3] + this.view.scroll_max) / parse_float(this.view.row_count.to_string());
    #{ x: body[0] + x, y: body[1] + height * (place + 0.5) }
}
fn point(place, x) {
    wait_until(|m| this.window_command("point", "InjectWindowInput", #{ event: #{ PointerMove: this.at(place, x) } }) != ())
}
fn button(name, state, place, x) {
    wait_until(|m| {
        let where = this.at(place, x);
        this.window_command("button", "InjectWindowInput", #{ event: #{ PointerButton: #{ button: name, state: state, x: where.x, y: where.y } } }) != ()
    })
}
fn click(name, place, x) {
    seq([point(place, x), button(name, "Pressed", place, x), button(name, "Released", place, x)])
}
fn press(place) { click("Primary", place, 120.0) }
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/runtime_ui_tree_" + name + ".png" }) }

fn task(me, ctx) {
    seq([
        once(|m| {
            this.checks = [];
            this.acts = [];
            this.open = [];
            this.chosen = [];
            this.names = #{};
        }),
        wait_until(|m| query("GetReadiness").ready),
        act("SetRuntimeUiValues", #{ namespace: SURFACE, values: #{ title: #{ Text: "Samples" } } }),
        publish("menus", || [
            #{ key: "weigh", list: "sample", label: "Weigh again" },
            #{ key: "drop", list: "sample", label: "Throw away" },
        ]),
        publish_all(),
        tree(|view| view.row_count == SITES && view.visible_cells[0][0] == "Site 1" && view.first_visible_classes == "table-row", "the sites show, closed"),

        click("Primary", 1, 12.0),
        did("toggle s2", "a click on the sign opens the site"),
        tree(|view| view.row_count == SITES + SAMPLES && view.visible_cells[2][0] == "Sample 2.1", "the samples of the open site come after it"),
        shot("open"),

        press(2),
        did("press s2-1", "a click presses the sample"),
        tree(|view| view.chosen == ["s2-1"] && view.focused == "s2-1", "it is selected and has the focus"),
        hold("ControlLeft", "Pressed"),
        press(4),
        hold("ControlLeft", "Released"),
        did("add s2-3", "Ctrl adds a sample"),
        tree(|view| view.chosen.len() == 2, "two samples are selected"),
        shot("selected"),
        press(3),
        did("press s2-2", "a click without Ctrl selects one"),
        press(5),
        did("press s2-4", "a click elsewhere comes first"),
        press(3),
        press(3),
        did("open s2-2", "a double click opens the sample"),

        key("Enter"),
        did("open s2-2", "so does Enter"),
        key("ArrowDown"),
        key("Space"),
        did("press s2-3", "Down and Space press the next"),
        key("ArrowLeft"),
        tree(|view| view.focused == "s2", "Left goes to the site"),
        key("ArrowRight"),
        tree(|view| view.focused == "s2-1", "Right goes into it"),

        click("Secondary", 3, 120.0),
        answers(10),
        shot("menu"),
        act("PressRuntimeUiNode", #{ surface: SURFACE, label: "Weigh again" }),
        did("menu s2-2 weigh", "a right click opens the menu of the sample"),
        press(2),
        did("press s2-1", "the menu is closed"),
        key("ContextMenu"),
        answers(6),
        key("ArrowDown"),
        key("Enter"),
        did("menu s2-1 drop", "the menu key opens it for the focused sample"),

        press(2),
        did("press s2-1", "the sample has the focus again"),
        key("F2"),
        tree(|view| view.renaming == "s2-1", "F2 edits the name"),
        answers(10),
        shot("rename"),
        type_here("Basalt"),
        key("Enter"),
        did("rename s2-1 Basalt", "Enter gives the new name"),
        tree(|view| view.renaming == () && view.visible_cells[2][0] == "Basalt" && view.focused == "s2-1", "the sample shows it and has the focus"),
        act("RenameRuntimeUiRow", #{ tree: SURFACE, row: "s2-1" }),
        tree(|view| view.renaming == "s2-1", "the command edits the name too"),
        answers(10),
        type_here("Glass"),
        key("Escape"),
        tree(|view| view.renaming == () && view.visible_cells[2][0] == "Basalt", "Escape leaves the name"),
        once(|m| { this.checks.push(t_true(this.acts == [], "and reports nothing: " + this.acts)); }),
        refused("RenameRuntimeUiRow", #{ tree: SURFACE, row: "s2" }, "cannot be renamed"),
        refused("RenameRuntimeUiRow", #{ tree: SURFACE, row: "s3-1" }, "no row"),
        refused("RenameRuntimeUiRow", #{ tree: "nowhere", row: "s2" }, "no tree"),

        point(3, 120.0),
        button("Primary", "Pressed", 3, 120.0),
        point(5, 160.0),
        point(6, 160.0),
        did("drag s2-2", "moving with the button down drags the sample"),
        button("Primary", "Released", 6, 160.0),
        answers(6),
        once(|m| { this.checks.push(t_true(this.acts == [], "and does not press it: " + this.acts)); }),

        press(1),
        did("press s2", "a click presses the site"),
        key("ArrowLeft"),
        did("toggle s2", "Left closes it"),
        tree(|view| view.row_count == SITES && view.visible_cells[2][0] == "Site 3", "its samples are gone"),
        once(|m| { report_verdict(this.checks, "RUNTIME UI TREE", "RUNTIME_UI_TREE"); }),
    ])
}
