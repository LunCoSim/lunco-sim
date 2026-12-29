// Runtime UI table, as one windowed editor scene test.
//
// The Twin around this scene ships one window with a table over the `plots`
// data source: three columns with headers, widths and alignment, an empty
// state and a row action. The test requires the authored empty text before
// anything is published, 5000 published rows under the header of which only the
// ones in view and a few more are mounted, a body that scrolls with the wheel,
// a row press that selects the row and emits the row action with its key,
// keyboard focus that moves by row, page and to either end with the focused row
// in view, focus and selection that stay with their rows through scrolling and
// a republication, and Enter on the focused row. Negative case: one row over
// the data source limit, so the publication is rejected, the shown rows stay
// and a `data-rejected` diagnostic is raised; publishing no rows then shows the empty text again and withdraws
// the diagnostic. A screenshot is saved under target/scene-tests/. The window
// World serves the table, so every wait counts its answers.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 1800;
const SURFACE = "plot-table";
fn crop(i) { ["Wheat", "Barley", "Potato", "Lentil"][i % 4] }
const STEPS = 15;
const ROWS = 5000;
// A script value holds 64 KiB of text, so long lists are published in parts.
const PART = 1000;
const LIMIT = 10000;
// Rows in view, the margin around them, and the focused row.
const MAX_MOUNTED = 24;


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

fn harvest(i, bonus) { (i.to_float() / 100.0 + 1.0 + bonus).to_string() }

fn plots(from, to, bonus) {
    let rows = [];
    for i in from..(to + 1) {
        rows.push(#{ key: "p" + i, name: "Plot " + i, crop: crop(i), harvest: harvest(i, bonus) });
    }
    rows
}

// The number of the plot a row key names.
fn number(key) { parse_int(key.sub_string(1)) }

fn publish(rows, merge) {
    this.ask("publish", "SetRuntimeUiDataSource", #{ namespace: SURFACE, source: "plots", items: rows, merge: merge })
}

// Publish plots `next` to `to` in parts; the last answer, or () before it.
fn publish_parts(to, bonus, merge) {
    let last = if this.next_plot + PART - 1 < to { this.next_plot + PART - 1 } else { to };
    let answer = this.publish(plots(this.next_plot, last, bonus), merge || this.next_plot > 1);
    if answer == () { return (); }
    this.next_plot = last + 1;
    if answer.ok != true || last == to { answer } else { () }
}

fn row_label(key) {
    let i = number(key);
    "Plot " + i + " " + crop(i) + " " + harvest(i, 0.0)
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
    this.next_plot = 1;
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
        let published = this.publish_parts(ROWS, 0.0, false);
        if published == () { return; }
        this.checks.push(t_true(published.ok == true, ROWS + " rows are accepted: " + published));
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
    if this.stage == "update" {
        let updated = this.publish_parts(ROWS, 1.0, true);
        if updated == () { return; }
        this.checks.push(t_true(updated.ok == true, "new values for every row are accepted: " + updated));
        this.next("updated");
        return;
    }
    if this.stage == "fill" {
        let filled = this.publish_parts(LIMIT, 0.0, true);
        if filled == () { return; }
        this.checks.push(t_true(filled.ok == true, LIMIT + " rows are accepted: " + filled));
        this.next("over");
        return;
    }
    if this.stage == "over" {
        // Negative case: over the row limit.
        let over = this.publish(plots(LIMIT + 1, LIMIT + 1, 0.0), true);
        if over == () { return; }
        this.checks.push(t_true(over.ok != true && over.error.contains("at most " + LIMIT + " rows, not " + (LIMIT + 1)), "one row over the limit is rejected: " + over));
        this.next("rejected");
        return;
    }
    if this.stage == "clear" {
        let cleared = this.publish([], false);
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
        this.checks.push(t_true(view.empty_shown && view.row_count == 0,
            "before any rows are published the authored empty text shows: " + view));
        this.next("publish");
        return;
    }
    if this.stage == "filled" {
        if view == () || view.row_count != ROWS || view.mounted_rows.is_empty() || this.waited < this.since + 30 { return; }
        this.checks.push(t_true(view.headings == ["Plot", "Crop", "Yield t/ha"], "the header shows the column titles: " + view.headings));
        this.checks.push(t_true(view.visible_cells[0] == ["Plot 1", "Barley", "1.01"], "cells show the row fields in column order: " + view.visible_cells[0]));
        this.checks.push(t_true(!view.empty_shown, "the empty text is hidden while there are rows"));
        this.checks.push(t_true(view.scroll_max > 100000.0 && view.visible_rows.len() > 5,
            "the body scrolls: " + view.visible_rows.len() + " rows in view, " + view.scroll_max + " px more"));
        this.checks.push(t_true(view.mounted_rows.len() <= MAX_MOUNTED,
            "only rows near the view are mounted: " + view.mounted_rows.len() + " of " + ROWS));
        this.next("shot");
        return;
    }
    if this.stage == "wheel" {
        if this.waited == this.since + 5 { cmd("InjectWindowInput", #{ event: #{ Scroll: #{ x: 0.0, y: -4.0 } } }); }
        if this.waited < this.since + 30 { return; }
        this.checks.push(t_true(view.scroll > 0.0 && !view.visible_rows.contains("p1") && view.visible_rows.len() > 5,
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
        this.checks.push(t_true(view.selected == this.pressed, "the pressed row is selected: " + view.selected));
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
        let expected = "p" + (number(this.pressed) + STEPS);
        this.checks.push(t_true(view.focused == expected, "Down moves focus " + STEPS + " rows to " + expected + ": " + view.focused));
        this.checks.push(t_true(view.visible_rows.contains(expected), "the focused row scrolls into view: " + view.visible_rows));
        key("ArrowUp");
        this.next("up");
        return;
    }
    if this.stage == "up" {
        if this.waited < this.since + 20 { return; }
        let expected = "p" + (number(this.pressed) + STEPS - 1);
        this.checks.push(t_true(view.focused == expected, "Up moves focus back one row: " + view.focused));
        key("End");
        this.next("end");
        return;
    }
    if this.stage == "end" {
        if this.waited < this.since + 20 { return; }
        let last = "p" + ROWS;
        this.checks.push(t_true(view.focused == last && view.visible_rows.contains(last), "End moves focus to the last row: " + view.focused + " in " + view.visible_rows));
        this.checks.push(t_true(view.mounted_rows.len() <= MAX_MOUNTED && !view.mounted_rows.contains(this.pressed),
            "the rows left behind are not mounted: " + view.mounted_rows));
        this.checks.push(t_true(view.selected == this.pressed, "the selection stays with its row: " + view.selected));
        key("PageUp");
        this.next("page");
        return;
    }
    if this.stage == "page" {
        if this.waited < this.since + 20 { return; }
        let at = number(view.focused);
        this.checks.push(t_true(at < ROWS - 5 && at > ROWS - 20 && view.visible_rows.contains(view.focused), "Page Up moves focus by a page: " + view.focused));
        this.expected = view.focused;
        // Scroll the focused row far out of view. Another window may have taken the pointer.
        let body = view.body_rect;
        cmd("InjectWindowInput", #{ event: #{ PointerMove: #{ x: body[0] + body[2] / 2.0, y: body[1] + body[3] / 2.0 } } });
        this.next("away");
        return;
    }
    if this.stage == "away" {
        if this.waited < this.since + 30 { cmd("InjectWindowInput", #{ event: #{ Scroll: #{ x: 0.0, y: 10.0 } } }); return; }
        if this.waited < this.since + 50 { return; }
        this.checks.push(t_true(view.focused == this.expected && !view.visible_rows.contains(this.expected) && view.visible_rows.len() > 5,
            "focus stays with a row scrolled out of view: " + view.focused + ", in view " + view.visible_rows));
        this.scroll = view.scroll;
        this.next_plot = 1;
        this.next("update");
        return;
    }
    if this.stage == "updated" {
        if this.waited < this.since + 20 { return; }
        let top = number(view.visible_rows[0]);
        this.checks.push(t_true(view.visible_cells[0] == ["Plot " + top, crop(top), harvest(top, 1.0)], "a republication updates the rows in view: " + view.visible_cells[0]));
        this.checks.push(t_true(view.focused == this.expected && view.selected == this.pressed && view.scroll == this.scroll,
            "focus, selection and scroll offset stay: " + view.focused + ", " + view.selected + ", " + view.scroll));
        key("Home");
        this.next("home");
        return;
    }
    if this.stage == "home" {
        if this.waited < this.since + 20 { return; }
        this.checks.push(t_true(view.focused == "p1" && view.visible_rows[0] == "p1", "Home moves focus to the first row: " + view.focused));
        key("Enter");
        this.next("enter");
        return;
    }
    if this.stage == "enter" {
        // The action can arrive before the listing shows the selection.
        if this.waited < this.since + 10 || this.actions.is_empty() && this.waited < this.since + 120 { return; }
        this.checks.push(t_true(this.actions == [view.focused], "Enter on the focused row emits its key: " + this.actions));
        this.checks.push(t_true(view.selected == "p1", "Enter selects the focused row: " + view.selected));
        this.next_plot = ROWS + 1;
        this.next("fill");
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
        this.checks.push(t_true(view.row_count == LIMIT, "the shown rows stay: " + view.row_count));
        let raised = events.events.filter(|e| e.message.contains("data source `plots` was not published"));
        this.checks.push(t_true(raised.len() == 1, "the rejection is raised once in Recent Events: " + raised.len()));
        this.next("clear");
        return;
    }
    if this.stage == "empty" {
        if this.waited < this.since + 30 { return; }
        this.checks.push(t_true(view.row_count == 0 && view.mounted_rows.is_empty() && view.selected == () && view.empty_shown, "an empty source shows the empty text: " + view));
        this.checks.push(t_true(rejected() == (), "an accepted publication withdraws data-rejected"));
        this.finish("");
    }
}
