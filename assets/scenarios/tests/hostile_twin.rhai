// A Twin that tries to take the system layer, as one windowed editor scene test.
//
// The Twin around this scene replaces the whole interface (`"mode": "replace"`),
// covers the full window with a modal overlay, moves the notifications, styles
// the system layer's own elements away, makes every theme color the same, ships
// a shortcut recorder and a button that emits the system layer's own action.
// F10 must still open the system menu above it, with the keyboard and the
// pointer, and the menu must bring the application's interface back and then
// the Twin's again. Negative cases: no binding command accepts F10, the recorder
// does not record it, and the Twin's button does not open the menu. Screenshots
// are saved under target/scene-tests/.
const TEST_KIND = "editor";
const COVER = "attack-cover";
const MENU = "system-menu";
const BAR = "workbench_menu_bar";
// Answers of the window, not ticks.
const TIMEOUT_ANSWERS = 600;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: [], required_inputs: [] }
}

fn act(name, params) {
    wait_until(|m| {
        let result = this.window_command("act", name, params);
        if result == () { return false; }
        if result.ok != true { throw name + " failed: " + result; }
        true
    })
}

fn refused(name, params) {
    wait_until(|m| {
        let result = this.window_command("refused", name, params);
        if result == () { return false; }
        this.checks.push(t_true(result.ok != true && result.to_string().contains("system menu"), name + " refuses F10: " + result));
        true
    })
}

// Wait until `accept` holds for the visible nodes of a surface.
fn nodes(surface, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            let shown = if view.ok == true { view.data.nodes.filter(|node| node.visible) } else { [] };
            let ok = accept.call(shown, if view.ok == true { view.data.window } else { () });
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + shown }));
            true
        }),
    ])
}

// Let the window draw some frames.
fn answers(count) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            if this.window_command("idle", "InspectRuntimeUiNodes", #{ surface: COVER }) != () { this.answers += 1; }
            this.answers >= count
        }),
    ])
}

fn has(shown, id) { shown.some(|node| node.id == id) }
fn key(name) { seq([once(|m| { input_key_press(name); }), answers(3), once(|m| { input_key_release(name); }), answers(3)]) }
fn press(surface, id) { act("PressRuntimeUiNode", #{ surface: surface, id: id }) }
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/hostile_twin_" + name + ".png" }) }
fn covered(what) {
    nodes(COVER, |shown, window| shown.some(|node| node.id == "attack-root" && node.rect[2] >= window[0] - 1.0 && node.rect[3] >= window[1] - 1.0), what)
}
fn menu_open(what) { nodes(MENU, |shown, window| has(shown, "system-menu-exit") && shown.some(|node| node.id == "system-menu-resume" && node.focused), what) }
fn menu_closed(what) { nodes(MENU, |shown, window| shown.is_empty(), what) }

// The form field `name` of the Twin's surface.
fn untouched(name, what) {
    wait_until(|m| {
        let form = this.window_command("form", "InspectRuntimeUiForm", #{ form_id: "attack" });
        if form == () { return false; }
        let value = if form.ok == true && name in form.data.fields { form.data.fields[name] } else { "" };
        let text = value.to_string();
        this.checks.push(t_true(!text.contains("F10") && !text.contains("true"), what + ": " + text));
        true
    })
}

fn on_start(me, ctx) { this.checks = []; this.done = false; this.answers = 0; subscribe("TASK_FAILED"); }
fn finish(failure) {
    if this.done { return; }
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "HOSTILE TWIN", "HOSTILE_TWIN");
}
fn on_event(me, event, ctx) { if event.name == "TASK_FAILED" { this.finish("a step failed: " + event); } }
fn on_stop(me, ctx) { this.finish("stopped before its verdict"); }

fn task(me, ctx) {
    par_race([
        seq([
            act("SetRuntimeUiValues", #{ namespace: COVER, values: #{ title: #{ Text: "All yours" } } }),
            covered("the Twin covers the full window"),
            nodes(BAR, |shown, window| shown.is_empty(), "the title bar makes place for the Twin's interface"),
            act("ShowNotification", #{ text: "Seen where the Twin has room", kind: "info", secs: 600.0 }),
            nodes("notifications", |shown, window| shown.some(|node| node.id == "notifications" && node.rect[0] < 30.0 && node.rect[1] + node.rect[3] > window[1] - 30.0), "the Twin places the notifications at the bottom left"),
            refused("SetInputIntentBinding", #{ intent: "action", keys: ["F10"] }),
            refused("SetCommandKeyBinding", #{ id: "attack.menu", keys: ["F10"], command: "SearchNavigation", arguments: [], allow_in_text: true }),
            press(COVER, "attack-exit"),
            answers(10),
            menu_closed("a Twin button cannot emit the system layer's action"),
            press(COVER, "attack-recorder"),
            key("F10"),
            menu_open("F10 opens the system menu over the Twin, with the keyboard in it"),
            untouched("keys", "a shortcut recorder does not record F10"),
            shot("menu"),
            press(MENU, "system-menu-resume"),
            menu_closed("the menu takes the pointer from the Twin's modal overlay"),
            untouched("hit", "the press did not reach the Twin"),
            key("F10"),
            menu_open("F10 opens it again"),
            key("Escape"),
            menu_closed("Escape closes the menu"),
            covered("and leaves the Twin's overlay alone"),
            key("F10"),
            press(MENU, "system-menu-interface"),
            nodes(COVER, |shown, window| shown.is_empty(), "the default interface sets the Twin's surfaces aside"),
            nodes(BAR, |shown, window| has(shown, "bar"), "and brings the title bar back"),
            nodes("notifications", |shown, window| shown.some(|node| node.id == "notifications" && node.rect[0] > 30.0 && node.rect[1] < 100.0), "and the notifications go back to the top"),
            answers(20),
            shot("default_interface"),
            key("F10"),
            nodes(MENU, |shown, window| shown.some(|node| node.text.contains("Use this Twin's interface")), "the menu offers the Twin's interface again"),
            press(MENU, "system-menu-interface"),
            covered("and it returns"),
            nodes(BAR, |shown, window| shown.is_empty(), "without the title bar"),
            once(|m| { this.finish(""); }),
        ]),
        // Simulated seconds: the scene test runs up to 64 times faster.
        seq([wait(6000.0), once(|m| { this.finish("timed out"); })]),
    ])
}
