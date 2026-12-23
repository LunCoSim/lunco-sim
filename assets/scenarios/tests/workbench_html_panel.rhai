// Dock panels declared as HTML, as one windowed editor scene test.
//
// The Twin around this scene declares two panels in its runtime UI manifest and
// a perspective that docks `field-notes` in one slot with the compiled Entities
// panel. The test requires the panel in the dock before it has data, its HTML
// inside the measured tab body once a value is published, a pressed button that
// emits its semantic action, and one body at a time as the tabs of the shared
// slot are switched. `field-log` is named by no perspective, so it must stay
// closed until it is focused by id. Screenshots are saved under
// target/scene-tests/. The window World owns the dock, so every wait counts its
// answers.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 1800;
const NOTES = "field-notes";
const LOG = "field-log";
const ENTITIES = "entity_list";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectWorkbench"], required_inputs: [] }
}

// A window command's result, or () while it is pending.
fn ask(key, name, params) {
    let result = this.window_command(key, name, params);
    if result != () { this.waited += 1; }
    result
}

// Issue one accepted command, then move on.
fn act(name, params, next) {
    let result = this.ask("act", name, params);
    if result == () { return; }
    this.checks.push(t_true(result.ok == true, name + " is accepted: " + result));
    this.next(next);
}

fn next(stage) { this.stage = stage; this.since = this.waited; }

fn with_id(items, id) {
    for item in items { if item.id == id { return item; } }
    ()
}

fn inside(rect, panel) {
    rect[0] >= panel.left - 1.0 && rect[1] >= panel.top - 1.0
        && rect[0] + rect[2] <= panel.left + panel.width + 1.0
        && rect[1] + rect[3] <= panel.top + panel.height + 1.0
}

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.since = 0;
    this.stage = "perspective";
    this.actions = [];
    this.bench = ();
    this.nodes = [];
    this.done = false;
}

fn on_event(me, evt, ctx) {
    if evt.name == "runtime.ui.action" && evt.value.action == "field.mark" { this.actions.push(evt.value.action); }
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "WORKBENCH HTML PANEL", "WORKBENCH_HTML_PANEL");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.waited > TIMEOUT_ANSWERS {
        this.finish("timed out in stage " + this.stage + "; nodes " + this.nodes + "; docked "
            + if this.bench == () { "unknown" } else { this.bench.docked_panels.to_string() });
        return;
    }
    // Stages that act through one window command.
    if this.stage == "activate" { this.act("ActivatePerspective", #{ id: "twin/field" }, "focus-notes"); return; }
    if this.stage == "focus-notes" { this.act("FocusPanel", #{ id: NOTES }, "docked"); return; }
    if this.stage == "publish" {
        this.act("SetRuntimeUiValues", #{ namespace: NOTES, values: #{ headline: #{ Text: "Plot 7 needs water" } } }, "shown");
        return;
    }
    if this.stage == "shot" {
        this.act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/workbench_html_panel.png" }, "press");
        return;
    }
    if this.stage == "press" { this.act("PressRuntimeUiNode", #{ surface: NOTES, id: "field-mark" }, "pressed"); return; }
    if this.stage == "focus-entities" { this.act("FocusPanel", #{ id: ENTITIES }, "covered"); return; }
    if this.stage == "refocus" { this.act("FocusPanel", #{ id: NOTES }, "restored"); return; }
    if this.stage == "publish-log" {
        this.act("SetRuntimeUiValues", #{ namespace: LOG, values: #{ entry: #{ Text: "Pump started" } } }, "log-closed");
        return;
    }
    if this.stage == "focus-log" { this.act("FocusPanel", #{ id: LOG }, "log-open"); return; }
    if this.stage == "shot-log" {
        this.act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/workbench_html_panel_log.png" }, "end");
        return;
    }
    if this.stage == "end" { this.finish(""); return; }

    // The rest read the dock and the retained nodes of the watched surface.
    let bench = this.window_query("bench", "InspectWorkbench", #{});
    if bench != () { this.waited += 1; this.bench = bench; }
    let watched = if this.stage.starts_with("log") { LOG } else { NOTES };
    let listed = this.ask("nodes", "InspectRuntimeUiNodes", #{ surface: watched });
    if listed == () || this.bench == () { return; }
    bench = this.bench;
    this.nodes = if listed.ok == true { listed.data.nodes.filter(|n| n.visible) } else { [] };
    let settled = this.waited > this.since + 30;

    if this.stage == "perspective" {
        if bench.preparing || with_id(bench.perspectives, "twin/field") == () { return; }
        let notes = with_id(bench.panels, NOTES);
        this.checks.push(t_true(notes != () && notes.title == "Field notes",
            "the declared panel is a workbench capability with its authored title: " + notes));
        this.next("activate");
        return;
    }
    let shown = with_id(bench.rendered_panels, watched);
    if this.stage == "docked" {
        if shown == () || !settled { return; }
        this.checks.push(t_true(bench.docked_panels.contains(NOTES) && bench.docked_panels.contains(ENTITIES),
            "HTML and egui panels share the authored layout: " + bench.docked_panels));
        this.checks.push(t_true(this.nodes.is_empty(), "no HTML is drawn before the panel has data"));
        this.next("publish");
        return;
    }
    if this.stage == "shown" {
        let headline = with_id(this.nodes, "field-headline");
        if shown == () || headline == () || headline.text != "Plot 7 needs water" || !settled { return; }
        let button = with_id(this.nodes, "field-mark");
        this.checks.push(t_true(inside(headline.rect, shown) && inside(button.rect, shown),
            "the HTML lies inside the tab body: " + headline.rect + " " + button.rect + " in " + shown));
        this.next("shot");
        return;
    }
    if this.stage == "pressed" {
        if this.actions.is_empty() { return; }
        this.checks.push(t_true(this.actions == ["field.mark"], "the press emits the semantic action once: " + this.actions));
        this.next("focus-entities");
        return;
    }
    if this.stage == "covered" {
        if !this.nodes.is_empty() || with_id(bench.rendered_panels, ENTITIES) == () { return; }
        this.checks.push(t_true(shown == () && bench.docked_panels.contains(NOTES),
            "the HTML leaves the screen with its tab and stays docked: " + bench.docked_panels));
        this.next("refocus");
        return;
    }
    if this.stage == "restored" {
        let headline = with_id(this.nodes, "field-headline");
        if shown == () || headline == () { return; }
        this.checks.push(t_true(headline.text == "Plot 7 needs water" && with_id(bench.rendered_panels, ENTITIES) == (),
            "the tab returns with its published value: " + headline.text));
        this.next("publish-log");
        return;
    }
    if this.stage == "log-closed" {
        if !settled { return; }
        this.checks.push(t_true(this.nodes.is_empty() && !bench.docked_panels.contains(LOG),
            "a panel no perspective places stays closed although it has data"));
        this.next("focus-log");
        return;
    }
    if this.stage == "log-open" {
        let entry = with_id(this.nodes, "field-entry");
        if shown == () || entry == () || entry.text != "Pump started" || !settled { return; }
        this.checks.push(t_true(inside(entry.rect, shown), "focusing a closed panel by id opens it: " + entry.rect + " in " + shown));
        this.next("shot-log");
    }
}
