// The title bar: its menus, the tabs beside them and what a narrow window shows.
//
// The pointer opens File -> Network and goes to the page where the saved user
// name is edited; the simulation owns the name, so the edit must cross back as
// `SetUserProfile`. A HUD choice keeps its menu open and shows the new choice.
// While a menu is open the pointer opens its neighbour by resting on it, and the
// arrow keys go into a list, back, and to the next menu. A narrow window keeps
// File and View and puts the rest under More.
// Negative cases: opening the menus changes no profile, an unknown entry is
// refused with those there are, a disabled one with its reason, and a row that
// leads to a list runs nothing.
const TEST_KIND = "editor";
const BAR = "workbench_menu_bar";
const PAGES = "settings";
// Answers of the window, not ticks.
const TIMEOUT_ANSWERS = 120;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ReadExposures", "InspectWorkbench"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.edits = [];
    subscribe("cmd:SetUserProfile");
}

fn on_event(me, evt, ctx) {
    if evt.name == "cmd:SetUserProfile" { this.edits.push(evt.value); }
}

// The window answers once per step of the simulation, and a step at the
// runner's 64x runs many ticks. At real time the answers come at frame rate.
fn on_tick(me, ctx) {
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); }
}

fn act(name, params) {
    wait_until(|m| {
        let result = this.window_command("act", name, params);
        if result == () { return false; }
        if result.ok != true { throw name + " failed: " + result; }
        true
    })
}

fn input(event) { act("InjectWindowInput", #{ event: event }) }
fn press_key(name) {
    seq([
        input(#{ Key: #{ key: name, state: "Pressed" } }),
        input(#{ Key: #{ key: name, state: "Released" } }),
        answers(6),
    ])
}
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/menu_bar_" + name + ".png" }) }

fn answers(count) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            if this.window_query("pause", "ReadExposures", #{ surface: "engine-health" }) != () { this.answers += 1; }
            this.answers >= count
        }),
    ])
}

// A choice that must be refused.
fn refused(entry, reason) {
    wait_until(|m| {
        let result = this.window_command("refused", "ChooseMenuEntry", #{ entry: entry });
        if result == () { return false; }
        this.checks.push(t_true(result.ok != true && result.to_string().contains(reason), entry + " is refused: " + result));
        true
    })
}

// Wait until the bar has these landmarks and none of the others.
fn landmarks(wanted, others, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let bench = this.window_query("landmarks", "InspectWorkbench", #{});
            if bench == () { return false; }
            this.answers += 1;
            let known = bench.landmarks;
            let ok = wanted.all(|key| key in known) && !others.some(|key| key in known);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            let seen = "";
            if !ok { seen = ": " + known.keys(); }
            this.checks.push(t_true(ok, what + seen));
            true
        }),
    ])
}

fn point_at(landmark) {
    seq([
        once(|m| { this.answers = 0; this.at = (); }),
        wait_until(|m| {
            let bench = this.window_query("landmarks", "InspectWorkbench", #{});
            if bench == () { return false; }
            this.answers += 1;
            if landmark in bench.landmarks {
                let rect = bench.landmarks[landmark];
                this.at = #{ x: rect[0] + rect[2] / 2.0, y: rect[1] + rect[3] / 2.0 };
            }
            if this.at == () && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(this.at != (), "there is " + landmark));
            if this.at == () { this.at = #{ x: 1.0, y: 1.0 }; }
            true
        }),
        wait_until(|m| this.window_command("point", "InjectWindowInput", #{ event: #{ PointerMove: this.at } }) != ()),
        answers(6),
    ])
}

fn click(landmark) {
    seq([
        // New rows take a moment to reach their places.
        answers(4),
        point_at(landmark),
        wait_until(|m| this.window_command("press", "InjectWindowInput", #{ event: this.button("Pressed") }) != ()),
        answers(2),
        wait_until(|m| this.window_command("release", "InjectWindowInput", #{ event: this.button("Released") }) != ()),
        answers(6),
    ])
}
fn button(state) { #{ PointerButton: #{ x: this.at.x, y: this.at.y, button: "Primary", state: state } } }

// Wait until `accept` holds for the rows below the menu entry `key`.
fn entries(key, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let found = this.window_command("entries", "InspectMenus", #{ menu: key });
            if found == () { return false; }
            this.answers += 1;
            let rows = if found.ok == true { found.data.entries } else { [] };
            let ok = accept.call(rows);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            let seen = "";
            if !ok { seen = ": " + found; }
            this.checks.push(t_true(ok, what + seen));
            true
        }),
    ])
}
fn is_checked(rows, key) { rows.some(|row| row.key == key && "checked" in row && row.checked) }

fn edit_name(name) {
    seq([
        once(|m| { this.answers = 0; this.key = (); }),
        wait_until(|m| {
            let form = this.window_command("form", "InspectRuntimeUiForm", #{ form_id: PAGES });
            if form == () { return false; }
            if form.ok == true { for key in form.data.fields.keys() { if key.ends_with("/name") { this.key = key; } } }
            this.answers += 1;
            this.key != () || this.answers >= TIMEOUT_ANSWERS
        }),
        once(|m| this.checks.push(t_true(this.key != (), "the Network page has the name"))),
        wait_until(|m| this.key == () || this.window_command("edit", "EditPropertyRow", #{ panel: PAGES, row: this.key, value: name }) != ()),
    ])
}

// Wait until a control of the surface shows this text.
fn control_is(surface, text, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("control", "InspectRuntimeUiNodes", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            let ok = view.ok == true && view.data.nodes.some(|node| node.text == text);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what));
            true
        }),
    ])
}

fn task(me, ctx) {
    seq([
        once(|m| { this.checks = []; }),
        wait_until(|m| query("GetReadiness").ready),
        act("SetWindowSize", #{ width: 1600.0, height: 900.0 }),
        entries("", |rows| ["file", "edit", "view", "settings", "help", "time"].all(|key| rows.some(|row| row.key == key)), "the bar lists its menus"),
        landmarks(["menu.bar", "menu.file", "menu.edit", "menu.time", "toolbar.run", "menu.perspective.analysis", "window.close"], ["menu.more"], "a wide window shows everything"),
        shot("wide"),

        click("menu.file"),
        landmarks(["menu.file.new", "menu.file.save_all", "menu.file.network"], [], "a press opens File"),
        shot("file"),
        click("menu.file.network"),
        landmarks(["menu.file.network.settings"], ["menu.file.save_all"], "Network replaces its rows"),
        shot("network"),
        once(|m| this.checks.push(t_true(this.edits.is_empty(), "opening the menus does not edit the profile"))),
        click("menu.file.network.settings"),
        landmarks(["menu.file"], ["menu.file.network.settings"], "a choice closes the menu"),
        edit_name("Tester"),
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            if this.window_query("pause", "ReadExposures", #{ surface: "engine-health" }) != () { this.answers += 1; }
            !this.edits.is_empty() || this.answers >= TIMEOUT_ANSWERS
        }),
        once(|m| this.checks.push(t_true(this.edits.len() == 1, "one edit reaches the simulation: " + this.edits))),
        control_is(PAGES, "Tester", "and the page shows it"),
        shot("page"),

        click("menu.view"),
        click("menu.view.huds"),
        click("menu.view.huds.builtin"),
        click("menu.view.huds.builtin.performance"),
        click("menu.view.huds.builtin.performance.show"),
        entries("view.huds.builtin.performance", |rows| is_checked(rows, "view.huds.builtin.performance.show"), "the HUD is shown"),
        landmarks(["menu.view.huds.builtin.performance.show"], [], "and its choices stay open"),
        answers(20),
        shot("hud"),
        act("ChooseMenuEntry", #{ entry: "view.huds.builtin.performance.auto" }),
        entries("view.huds.builtin.performance", |rows| is_checked(rows, "view.huds.builtin.performance.auto"), "a command makes the same choice"),
        press_key("ArrowLeft"),
        landmarks(["menu.view.huds.builtin.performance"], ["menu.view.huds.builtin.performance.show"], "Left leads back"),
        press_key("ArrowRight"),
        landmarks(["menu.view.huds.builtin.performance.show"], [], "Right goes into a list"),
        press_key("Escape"),
        landmarks(["menu.view"], ["menu.view.huds.builtin.performance.show"], "Escape closes the menu"),

        point_at("menu.help"),
        landmarks(["menu.help"], ["menu.help.documentation"], "the pointer alone opens nothing"),
        click("menu.time"),
        landmarks(["menu.time.rate"], [], "a press opens Time"),
        point_at("menu.help"),
        landmarks(["menu.help.documentation"], ["menu.time.rate"], "then the pointer opens its neighbour"),
        press_key("ArrowDown"),
        press_key("ArrowRight"),
        landmarks(["menu.time.rate"], ["menu.help.documentation"], "and Right goes to the next menu"),
        shot("time"),
        press_key("Escape"),

        click("menu.perspective.analysis"),
        entries("view.perspectives", |rows| is_checked(rows, "view.perspectives.analysis"), "a tab opens its perspective"),

        refused("file.nothing", "file.save_all"),
        refused("edit.undo", "No document open"),
        refused("view.huds", "runs nothing"),
        refused("colours.red", "there is no menu"),

        act("SetWindowSize", #{ width: 640.0, height: 700.0 }),
        landmarks(["menu.file", "menu.view", "menu.more", "menu.perspective.analysis", "window.close"], ["menu.edit", "menu.help"], "a narrow window keeps File and View"),
        shot("narrow"),
        click("menu.more"),
        click("menu.edit"),
        landmarks(["menu.edit.undo"], [], "More leads to Edit"),
        shot("more"),
        press_key("Escape"),
        act("SetWindowSize", #{ width: 1600.0, height: 900.0 }),
        landmarks(["menu.edit", "menu.help"], ["menu.more"], "and a wide one shows them again"),

        once(|m| report_verdict(this.checks, "TITLE BAR", "TITLE_BAR")),
    ])
}
