// Runtime UI table, as one windowed editor scene test.
//
// The Twin around this scene ships one window with a table over the `plots`
// data source: three columns with headers, widths and alignment, an empty
// state and a row action. The test requires the authored empty text before
// anything is published, 100 published rows under the header in a body that
// scrolls with the wheel, a row press that emits the row action with its key,
// Up/Down keyboard focus that keeps the focused row in view, and Enter on the
// focused row. Negative case: 129 rows break the data source limit, so the
// publication is rejected, the 100 rows stay and a `data-rejected` diagnostic
// is raised; publishing no rows then shows the empty text again and withdraws
// the diagnostic. A screenshot is saved under target/scene-tests/. The window
// World serves the table, so every wait counts its answers.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 1800;
const SURFACE = "plot-table";
fn crop(i) { ["Wheat", "Barley", "Potato", "Lentil"][i % 4] }
const STEPS = 15;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "ReadRecentEvents"], required_inputs: [] }
}

// A window command's result, or () while it is pending.
fn ask(key, name, params) {
    let result = this.window_command(key, name, params);
    if result != () { this.waited += 1; }
    result
}

fn plots(count) {
    let rows = [];
    for i in 1..(count + 1) {
        let key = if i < 10 { "p00" + i } else if i < 100 { "p0" + i } else { "p" + i };
        rows.push(#{ key: key, name: "Plot " + i, crop: crop(i), harvest: (i.to_float() / 100.0 + 1.0).to_string() });
    }
    rows
}

fn publish(rows) {
    this.ask("publish", "SetRuntimeUiDataSource", #{ namespace: SURFACE, source: "plots", items: rows })
}

fn row_label(key) {
    for row in plots(100) {
        if row.key == key { return row.name + " " + row.crop + " " + row.harvest; }
    }
    ""
}

fn rejected() {
    for finding in query("GetDiagnostics", #{scope: "runtime"}).diagnostics {
        if finding.source == "runtime-ui" && finding.code == "runtime-ui-data-rejected" { return finding; }
    }
    ()
}

fn key(input) {
    cmd("InjectWindowInput", #{ event: #{ Key: #{ key: input, state: "Pressed" } } });
    cmd("InjectWindowInput", #{ event: #{ Key: #{ key: input, state: "Released" } } });
}

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.stage = "title";
    this.since = 0;
    this.actions = [];
    this.pressed = "";
    this.steps = 0;
    this.done = false;
    this.view = ();
}

fn on_event(me, evt, ctx) {
    if evt.name != "runtime.ui.action" || evt.value.action != "plot.open" { return; }
    this.actions.push(evt.value.parameters.key);
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "RUNTIME UI TABLE", "RUNTIME_UI_TABLE");
}

fn next(stage) { this.stage = stage; this.since = this.waited; }

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.waited > TIMEOUT_ANSWERS {
        this.finish("timed out in stage " + this.stage + "; table " + this.view);
        return;
    }
    if this.stage == "title" {
        let titled = this.ask("title", "SetRuntimeUiValues", #{ namespace: SURFACE, values: #{ title: #{ Text: "Field survey" } } });
        if titled != () && titled.ok == true { this.next("unpublished"); }
        return;
    }
    // Stages that act through one window command.
    if this.stage == "publish" {
        let published = this.publish(plots(100));
        if published == () { return; }
        this.checks.push(t_true(published.ok == true, "100 rows are accepted: " + published));
        this.next("filled");
        return;
    }
    if this.stage == "shot" {
        let shot = this.ask("shot", "CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/runtime_ui_table.png" });
        if shot == () { return; }
        this.checks.push(t_true(shot.ok == true, "screenshot saved: " + shot));
        let body = this.view.body_rect;
        cmd("InjectWindowInput", #{ event: #{ PointerMove: #{ x: body[0] + body[2] / 2.0, y: body[1] + body[3] / 2.0 } } });
        this.next("wheel");
        return;
    }
    if this.stage == "press" {
        let pressed = this.ask("press", "PressRuntimeUiNode", #{ surface: SURFACE, label: row_label(this.pressed) });
        if pressed == () { return; }
        this.checks.push(t_true(pressed.ok == true, "a visible row is pressed: " + pressed));
        this.next("pressed");
        return;
    }
    if this.stage == "over" {
        // Negative case: over the row limit.
        let over = this.publish(plots(129));
        if over == () { return; }
        this.checks.push(t_true(over.ok != true && over.error.contains("at most 128 rows"), "129 rows are rejected: " + over));
        this.next("rejected");
        return;
    }
    if this.stage == "clear" {
        let cleared = this.publish([]);
        if cleared == () { return; }
        this.checks.push(t_true(cleared.ok == true, "no rows are accepted: " + cleared));
        this.next("empty");
        return;
    }
    let listed = this.ask("tables", "InspectRuntimeUiTables", #{ surface: SURFACE });
    if listed == () { return; }
    let view = if listed.ok == true && listed.data.tables.len() == 1 { listed.data.tables[0] } else { () };
    this.view = view;
    if this.stage == "unpublished" {
        if view == () || this.waited < this.since + 30 { return; }
        this.checks.push(t_true(view.empty_shown && view.rows.is_empty(),
            "before any rows are published the authored empty text shows: " + view));
        this.next("publish");
        return;
    }
    if this.stage == "filled" {
        if view == () || view.rows.len() != 100 || this.waited < this.since + 30 { return; }
        this.checks.push(t_true(view.headings == ["Plot", "Crop", "Yield t/ha"], "the header shows the column titles: " + view.headings));
        this.checks.push(t_true(view.first_row_cells == ["Plot 1", "Barley", "1.01"], "cells show the row fields in column order: " + view.first_row_cells));
        this.checks.push(t_true(!view.empty_shown, "the empty text is hidden while there are rows"));
        this.checks.push(t_true(view.scroll_max > 0.0 && view.visible_rows.len() < 100,
            "the body scrolls: " + view.visible_rows.len() + " rows in view, " + view.scroll_max + " px more"));
        this.next("shot");
        return;
    }
    if this.stage == "wheel" {
        if this.waited == this.since + 5 { cmd("InjectWindowInput", #{ event: #{ Scroll: #{ x: 0.0, y: -4.0 } } }); }
        if this.waited < this.since + 30 { return; }
        this.checks.push(t_true(view.scroll > 0.0 && !view.visible_rows.contains("p001"),
            "the wheel scrolls the body: offset " + view.scroll));
        this.pressed = view.visible_rows[1];
        this.next("press");
        return;
    }
    if this.stage == "pressed" {
        // The action can arrive before the listing shows the row's focus.
        if this.waited < this.since + 10 || this.actions.is_empty() && this.waited < this.since + 120 { return; }
        this.checks.push(t_true(this.actions == [this.pressed], "the press emits plot.open with the row key: " + this.actions));
        this.checks.push(t_true(view.focused == this.pressed, "the pressed row takes focus: " + view.focused));
        this.actions = [];
        this.next("keys");
        return;
    }
    if this.stage == "keys" {
        if this.steps < STEPS {
            if (this.waited - this.since) % 4 == 0 { key("ArrowDown"); this.steps += 1; }
            return;
        }
        if this.waited < this.since + STEPS * 4 + 30 { return; }
        let index = view.rows.index_of(this.pressed) + STEPS;
        let expected = view.rows[index];
        this.checks.push(t_true(view.focused == expected, "Down moves focus " + STEPS + " rows to " + expected + ": " + view.focused));
        this.checks.push(t_true(view.visible_rows.contains(expected), "the focused row scrolls into view: " + view.visible_rows));
        key("ArrowUp");
        this.next("up");
        return;
    }
    if this.stage == "up" {
        if this.waited < this.since + 20 { return; }
        let expected = view.rows[view.rows.index_of(this.pressed) + STEPS - 1];
        this.checks.push(t_true(view.focused == expected, "Up moves focus back one row: " + view.focused));
        key("Enter");
        this.next("enter");
        return;
    }
    if this.stage == "enter" {
        if this.actions.is_empty() && this.waited < this.since + 120 { return; }
        this.checks.push(t_true(this.actions == [view.focused], "Enter on the focused row emits its key: " + this.actions));
        this.next("over");
        return;
    }
    if this.stage == "rejected" {
        if this.waited < this.since + 30 { return; }
        this.next("findings");
        return;
    }
    if this.stage == "findings" {
        let events = this.window_query("events", "ReadRecentEvents", #{ source: "runtime-ui" });
        if events == () { return; }
        let finding = rejected();
        this.checks.push(t_true(finding != () && finding.message.contains("`plots`"), "the rejection raises data-rejected: " + finding));
        this.checks.push(t_true(view.rows.len() == 100, "the shown rows stay: " + view.rows.len()));
        let raised = events.events.filter(|e| e.message.contains("data source `plots` was not published"));
        this.checks.push(t_true(raised.len() == 1, "the rejection is raised once in Recent Events: " + raised.len()));
        this.next("clear");
        return;
    }
    if this.stage == "empty" {
        if this.waited < this.since + 30 { return; }
        this.checks.push(t_true(view.rows.is_empty() && view.empty_shown, "an empty source shows the empty text: " + view));
        this.checks.push(t_true(rejected() == (), "an accepted publication withdraws data-rejected"));
        this.finish("");
    }
}
