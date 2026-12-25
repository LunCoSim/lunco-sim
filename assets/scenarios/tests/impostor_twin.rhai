// A Twin whose interface is refused, as one windowed editor scene test.
//
// The manifest of the Twin around this scene claims the ID of the application's
// download prompt. Nothing of it may show: the application's interface stays, the
// system notice says why, and F10 opens the system menu. With an unsaved document
// Exit and Close Twin ask first; the second press closes the Twin, which ends this
// scenario: the verdict is reported when it stops, and only that stop passes.
// Screenshots are saved under target/scene-tests/.
const TEST_KIND = "editor";
const NOTICE = "system-notice";
const MENU = "system-menu";
// Answers of the window, not ticks.
const TIMEOUT_ANSWERS = 600;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListOpenDocuments"], required_inputs: [] }
}

fn act(name, params) {
    wait_until(|m| {
        let result = this.window_command("act", name, params);
        if result == () { return false; }
        if result.ok != true { throw name + " failed: " + result; }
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
            if this.window_command("idle", "InspectRuntimeUiNodes", #{ surface: MENU }) != () { this.answers += 1; }
            this.answers >= count
        }),
    ])
}

fn has(shown, id) { shown.some(|node| node.id == id) }
fn key(name) { seq([once(|m| { input_key_press(name); }), answers(3), once(|m| { input_key_release(name); }), answers(3)]) }
fn press(surface, id) { act("PressRuntimeUiNode", #{ surface: surface, id: id }) }
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/impostor_twin_" + name + ".png" }) }

fn on_start(me, ctx) { this.checks = []; this.done = false; this.closing = false; this.answers = 0; subscribe("TASK_FAILED"); }
fn finish(failure) {
    if this.done { return; }
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "IMPOSTOR TWIN", "IMPOSTOR_TWIN");
}
fn on_event(me, event, ctx) { if event.name == "TASK_FAILED" { this.finish("a step failed: " + event); } }
fn on_stop(me, ctx) {
    if !this.done { this.checks.push(t_true(this.closing, "the second press closes the Twin and its scene")); }
    this.finish("");
}

// Leave the scene document with an unsaved change; it is never saved.
fn edit_scene(me) {
    let documents = query("ListOpenDocuments").open_documents;
    let scene = documents.filter(|document| document.origin.to_string().contains("impostor_twin"));
    this.checks.push(t_true(!scene.is_empty(), "the scene document is open: " + documents));
    if !scene.is_empty() {
        cmd("ApplyUsdOp", #{ doc_id: scene[0].doc_id, op: #{ SetAttribute: #{ edit_target: "@root@", path: "/World", name: "visibility", type_name: "token", value: "\"inherited\"" } } });
    }
}

fn task(me, ctx) {
    par_race([
        seq([
            nodes(NOTICE, |shown, window| shown.some(|node| node.text.contains("interface cannot be used")) && shown.some(|node| node.text.contains("asset-consent")), "the notice says what is wrong with the interface"),
            nodes("asset-consent", |shown, window| !has(shown, "impostor-text"), "the Twin does not replace the download prompt"),
            shot("notice"),
            press(NOTICE, "system-notice-menu"),
            nodes(MENU, |shown, window| has(shown, "system-menu-exit") && shown.some(|node| node.text == "Impostor Twin"), "the notice opens the menu, which names the Twin"),
            key("F10"),
            nodes(NOTICE, |shown, window| has(shown, "system-notice-dismiss"), "the notice is back when the menu closes"),
            press(NOTICE, "system-notice-dismiss"),
            nodes(NOTICE, |shown, window| shown.is_empty(), "and can be dismissed"),
            once(Fn("edit_scene")),
            answers(20),
            key("F10"),
            press(MENU, "system-menu-exit"),
            nodes(MENU, |shown, window| shown.some(|node| node.text.contains("Exit without saving")), "Exit asks before it discards changes"),
            press(MENU, "system-menu-close-twin"),
            nodes(MENU, |shown, window| shown.some(|node| node.text.contains("Close without saving")), "Close Twin asks before it discards changes"),
            shot("unsaved"),
            once(|m| { this.closing = true; }),
            press(MENU, "system-menu-close-twin"),
            wait(1000.0),
            once(|m| { this.finish("Close Twin did not close the Twin"); }),
        ]),
        // Simulated seconds: the scene test runs up to 64 times faster.
        seq([wait(6000.0), once(|m| { this.finish("timed out"); })]),
    ])
}
