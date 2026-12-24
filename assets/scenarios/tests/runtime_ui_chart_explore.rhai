// Exploring runtime UI charts, as one windowed editor scene test.
//
// Two bodies fall while the surface around this scene charts their recorded
// motion. The test works the charts with real pointer and key input: the wheel
// zooms at the pointer, a drag moves back in time, a
// double click and Home return to the newest samples, and the two charts on one
// time axis always show the same span and cursor time. A chart draws sixteen
// series. A signal dragged onto a chart is added and its legend entry removes
// it. Negative cases: a signal that is already shown, a seventeenth series and a chart
// that accepts no signals refuse the drop, `SetRuntimeUiChartSignals` rejects
// the same, a signal in another unit is not drawn and raises `value-dropped`,
// and a chart that is not interactive ignores the wheel. A screenshot is saved
// under target/scene-tests/. The window World serves the surface, so every wait
// counts its answers.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 3000;
const SURFACE = "explore";
const PROBE = "/RuntimeUiChart/Probe";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics"], required_inputs: [] }
}

// A window command's result, or () while it is pending.
fn ask(key, name, params) {
    let result = this.window_command(key, name, params);
    if result != () { this.waited += 1; }
    result
}

fn inspect() {
    let result = this.ask("nodes", "InspectRuntimeUiNodes", #{ surface: SURFACE });
    if result == () || result.ok != true { return (); }
    this.view = result.data;
    this.view
}

fn node(view, id) {
    for row in view.nodes { if row.id == id { return row; } }
    #{ visible: false, focused: false, text: "", role: "missing", enabled: false }
}

fn finding(code, name) {
    for finding in query("GetDiagnostics", #{ scope: "runtime" }).diagnostics {
        if finding.code == code && finding.subject == SURFACE && finding.message.contains("`" + name + "`") { return finding; }
    }
    ()
}

fn event(kind, params) {
    let event = #{};
    event[kind] = params;
    this.inputs.push(event);
}

fn key(name) {
    this.event("Focus", #{ focused: true });
    this.event("Key", #{ key: name, state: "Pressed" });
    this.event("Key", #{ key: name, state: "Released" });
}

fn button(x, y, state) {
    this.event("PointerButton", #{ button: "Primary", state: state, x: x, y: y });
}

fn check(ok, what) { this.checks.push(t_true(ok, what)); }

fn next() {
    this.step += 1;
    this.tabs = 0;
    this.sent = false;
    this.actions = [];
}

fn finish(failure) {
    if failure != "" { this.check(false, failure); }
    this.done = true;
    report_verdict(this.checks, "RUNTIME UI CHART EXPLORE", "RUNTIME_UI_CHART_EXPLORE");
}

// Press the control named by `params` once. True when it was accepted.
fn press(params) {
    if this.sent { return true; }
    let pressed = this.ask("press", "PressRuntimeUiNode", params);
    if pressed == () { return false; }
    this.sent = true;
    this.check(pressed.ok == true, "the pointer can press " + params + ": " + pressed);
    true
}

// Tab until the control has the keyboard focus, then send `keys` once.
fn keys_on(view, id, keys) {
    if this.sent { return true; }
    if !node(view, id).focused {
        if this.tabs < 60 { this.tabs += 1; this.key("Tab"); }
        return false;
    }
    for name in keys { this.key(name); }
    this.sent = true;
    true
}

// The charts by id, or () while the window has not answered.
fn charts() {
    let result = this.ask("charts", "InspectRuntimeUiCharts", #{ surface: SURFACE });
    if result == () || result.ok != true { return (); }
    let out = #{};
    for chart in result.data.charts { out[chart.chart] = chart; }
    this.all = out;
    out
}

fn near(a, b, by) { (a - b).abs() < by }

fn middle(rect) { [rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0] }

fn click(at) {
    this.button(at[0], at[1], "Pressed");
    this.button(at[0], at[1], "Released");
}

fn drag(from, to) {
    this.event("PointerMove", #{ x: from[0], y: from[1] });
    this.button(from[0], from[1], "Pressed");
    for part in 1..5 {
        this.event("PointerMove", #{ x: from[0] + (to[0] - from[0]) * part / 4.0, y: from[1] + (to[1] - from[1]) * part / 4.0 });
    }
    this.button(to[0], to[1], "Released");
}

// Send `SetRuntimeUiChartSignals` once; its answer, or () until it is there.
fn set_signals(chart, signals) {
    if this.sent { return this.answer; }
    this.answer = this.ask("signals", "SetRuntimeUiChartSignals", #{ surface: SURFACE, chart: chart, signals: signals });
    if this.answer != () { this.sent = true; }
    this.answer
}

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.step = 0;
    this.tabs = 0;
    this.sent = false;
    this.inputs = [];
    this.actions = [];
    this.view = ();
    this.all = #{};
    this.answer = ();
    this.span = ();
    this.settle = 0;
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.waited > TIMEOUT_ANSWERS {
        this.finish("timed out in step " + this.step + "; charts " + this.all);
        return;
    }
    // One native event at a time, each answered by the window before the next.
    if !this.inputs.is_empty() {
        if this.ask("input", "InjectWindowInput", #{ event: this.inputs[0] }) != () { this.inputs.remove(0); }
        this.settle = this.waited + 6;
        return;
    }
    if this.step == 0 {
        let titled = this.ask("title", "SetRuntimeUiValues", #{ namespace: SURFACE, values: #{ title: #{ Text: "Explore" } } });
        if titled != () && titled.ok == true { this.next(); }
        return;
    }
    let view = this.inspect();
    let all = this.charts();
    if view == () || all == () || all.len() < 5 { return; }
    let height = all.height;
    let speed = all.speed;
    let plot = node(view, "chart-height.plot");
    let settled = this.sent && this.waited > this.settle;
    switch this.step {
        1 => {
            // More history than the charts' window, so that there is a past to visit.
            if height.span == () || height.span[1] < 40.0 || !plot.visible { return; }
            // The runner plays faster than real time; a view of the past would
            // soon leave the recorded history.
            cmd("SetTimeTransport", #{ playing: true, rate: 1.0 });
            this.check(height.live && near(height.span[1] - height.span[0], 20.0, 1.0e-6), "a chart starts with its window at the newest sample: " + height.span);
            this.check(all.many.series.len() == 16 && all.many.series.all(|s| s.drawn && s.points > 1), "sixteen series are drawn: " + all.many.series);
            this.check(all.added.series.is_empty() && all.added.range == (), "a chart that accepts signals may start empty");
            this.check(height.cursor.is_empty(), "no cursor without a pointer");
            this.next();
        }
        2 => {
            if !this.sent { this.sent = true; let at = middle(plot.rect); this.event("PointerMove", #{ x: at[0], y: at[1] }); return; }
            if height.cursor.len() != 3 || speed.cursor.len() != 2 { return; }
            this.check(height.cursor[0].ends_with(" s") && height.cursor[1].starts_with("Height ") && height.cursor[1].ends_with(" m") && height.cursor[2].starts_with("Twin "),
                "the cursor shows the time and each value with its unit: " + height.cursor);
            this.check(speed.cursor[0] == height.cursor[0] && speed.cursor[1].starts_with("Fall speed "), "a chart on the same axis shows its value at the same time: " + speed.cursor);
            this.next();
        }
        3 => {
            if !this.sent { this.sent = true; for i in 0..9 { this.event("Scroll", #{ x: 0.0, y: 1.0 }); } return; }
            if height.live || height.series[0].points > 30 || height.span[1] - height.span[0] > 3.0 || speed.span != height.span { return; }
            let window = height.span[1] - height.span[0];
            this.check(near(window, 2.684, 0.01), "nine wheel lines zoom from 20 s to 2.7 s: " + height.span);
            this.check(height.series[0].points >= 14, "a zoomed chart draws the samples of its span and the ones next to it: " + height.series[0]);
            this.check(all.many.live && all.plain.live, "charts on other axes keep their span");
            this.span = height.span;
            this.next();
        }
        4 => {
            let shot = this.ask("shot", "CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/runtime_ui_chart_explore.png" });
            if shot != () { this.next(); }
        }
        5 => {
            let at = middle(plot.rect);
            if !this.sent { this.sent = true; this.check(height.span == this.span, "a zoomed span in the past stands still"); this.drag(at, [at[0] + 100.0, at[1]]); return; }
            if !settled || height.span == this.span { return; }
            let window = this.span[1] - this.span[0];
            let expected = this.span[1] - 100.0 / plot.rect[2] * window;
            this.check(near(height.span[1], expected, 0.02) && near(height.span[1] - height.span[0], window, 1.0e-6),
                "a drag to the right moves back in time by its distance: " + this.span + " -> " + height.span);
            this.check(speed.span == height.span, "the other chart on the axis moves with it");
            this.next();
        }
        6 => {
            let at = middle(plot.rect);
            if !this.sent { this.sent = true; this.click(at); this.click(at); return; }
            if !height.live || !speed.live { return; }
            this.check(near(height.span[1] - height.span[0], 20.0, 1.0e-6), "a double click shows the authored window again: " + height.span);
            this.next();
        }
        7 => {
            if !this.keys_on(view, "chart-height.plot", ["ArrowUp", "ArrowLeft", "ArrowLeft"]) || !settled || height.live { return; }
            this.check(near(height.span[1] - height.span[0], 16.0, 1.0e-6) && speed.span == height.span, "Up zooms and Left moves the focused chart: " + height.span);
            this.next();
        }
        8 => {
            if !this.keys_on(view, "chart-height.plot", ["Home"]) || !height.live { return; }
            this.check(near(height.span[1] - height.span[0], 20.0, 1.0e-6), "Home shows the newest samples");
            this.next();
        }
        9 => {
            if !this.sent {
                this.sent = true;
                let at = middle(node(view, "chart-plain").rect);
                this.event("PointerMove", #{ x: at[0], y: at[1] });
                this.event("Scroll", #{ x: 0.0, y: 3.0 });
                return;
            }
            if !settled { return; }
            this.check(all.plain.live && near(all.plain.span[1] - all.plain.span[0], 20.0, 1.0e-6) && all.plain.cursor.is_empty(), "a chart that is not interactive ignores the pointer");
            this.next();
        }
        10 => {
            if !this.sent { this.sent = true; this.drag(middle(node(view, "signal-height").rect), middle(node(view, "chart-added").rect)); return; }
            if all.added.series.len() != 1 || !all.added.series[0].drawn { return; }
            let series = all.added.series[0];
            this.check(series.added && series.label == "Dropped height" && series.points > 1 && all.added.unit == "m", "a dropped signal is added and drawn: " + series);
            this.next();
        }
        11 => {
            if !this.sent {
                this.sent = true;
                let from = middle(node(view, "signal-height").rect);
                for chart in ["chart-added", "chart-many", "chart-plain"] { this.drag(from, middle(node(view, chart).rect)); }
                return;
            }
            if !settled { return; }
            this.check(all.added.series.len() == 1, "a signal that is already shown is not added again");
            this.check(all.many.series.len() == 16, "a full chart refuses a seventeenth series");
            this.check(all.plain.series.len() == 1, "a chart that accepts no signals refuses the drop");
            this.next();
        }
        12 => {
            if !this.press(#{ label: "Remove Dropped height" }) || !all.added.series.is_empty() { return; }
            this.check(true, "its legend entry removes an added signal");
            this.next();
        }
        13 => {
            let set = this.set_signals("added", [ #{ prim: PROBE, signal: "position.y", label: "Height" }, #{ prim: PROBE, signal: "linear_velocity.y" } ]);
            if set == () || all.added.series.len() != 2 || !all.added.series[0].drawn || finding("runtime-ui-value-dropped", "added") == () { return; }
            this.check(set.ok == true && all.added.series[1].label == "linear_velocity.y" && !all.added.series[1].drawn, "a signal in another unit is listed but not drawn: " + all.added.series);
            this.next();
        }
        14 => {
            let set = this.set_signals("plain", [ #{ prim: PROBE, signal: "position.x" } ]);
            if set == () { return; }
            this.check(set.ok != true && set.error.contains("does not accept signals"), "the command refuses a chart that accepts no signals: " + set);
            this.next();
        }
        15 => {
            let set = this.set_signals("many", [ #{ prim: PROBE, signal: "linear_speed" } ]);
            if set == () { return; }
            this.check(set.ok != true && set.error.contains("already has 16 series"), "the command refuses a seventeenth series: " + set);
            this.finish("");
        }
    }
}
