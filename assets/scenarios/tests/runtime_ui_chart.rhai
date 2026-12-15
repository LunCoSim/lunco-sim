// Runtime UI charts, as one windowed editor scene test.
//
// The Twin around this scene drops two rigid-body probes and ships one board
// of six charts over their recorded physics signals. The charts must show the
// falling height in metres with the reference line inside the axis, mark the
// `probe.mark` event this script emits, hold an authored axis limit, and draw
// two probes on one chart. Negative cases: a series in a different unit is not
// drawn and raises `value-dropped`; a series of an unrecorded signal raises
// `binding-source-missing`. A valid series must never be reported missing,
// not even before physics records its first sample. Each plot must grow with the window, and the frame
// time with six live charts is reported. The board's title is a script-owned
// screen value, its only producer. Screenshots go to target/scene-tests/.
const TEST_KIND = "editor";

const TIMEOUT_TICKS = 4800;
const SURFACE = "probe-charts";
const SMALL = [1280.0, 720.0];
const LARGE = [1920.0, 1080.0];
// Six charts in a debug build stay inside this frame budget.
const FRAME_BUDGET_MS = 100.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "ReadRecentEvents", "EnginePerformance"], required_inputs: [] }
}

fn charts() {
    let result = cmd("InspectRuntimeUiCharts", #{ surface: SURFACE });
    let out = #{};
    if result.ok == true {
        for chart in result.data.charts { out[chart.chart] = chart; }
    }
    out
}

fn ui_finding(code, text) {
    for finding in query("GetDiagnostics", #{scope: "runtime"}).diagnostics {
        if finding.source == "runtime-ui" && finding.code == code && finding.message.contains(text) {
            return finding;
        }
    }
    ()
}

fn window() {
    let result = cmd("InspectRuntimeUiNodes", #{ surface: SURFACE });
    if result.ok == true { result.data.window } else { () }
}

fn near(a, b) { (a - b).abs() < 1.0 }

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.stage = "title";
    this.since = 0;
    this.small_plot = ();
    this.done = false;
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "RUNTIME UI CHART", "RUNTIME_UI_CHART");
}

// Resize the window and wait until the layout has settled at that size.
fn sized(wanted) {
    let now = window();
    if now != () && near(now[0], wanted[0]) && near(now[1], wanted[1]) {
        return this.waited > this.since + 30;
    }
    if this.waited == this.since + 1 {
        let set = cmd("SetWindowSize", #{ width: wanted[0], height: wanted[1] });
        if set.ok != true { this.finish("SetWindowSize was rejected: " + set); }
    }
    false
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS {
        this.finish("timed out in stage " + this.stage + "; charts " + charts());
        return;
    }
    if this.stage == "title" {
        let titled = cmd("SetRuntimeUiValues", #{ namespace: SURFACE, values: #{ title: #{ Text: "Probe drop" } } });
        if titled.ok == true { this.stage = "small"; this.since = this.waited; }
        return;
    }
    if this.stage == "small" {
        if !this.sized(SMALL) { return; }
        this.stage = "falling";
        this.since = this.waited;
        return;
    }
    if this.stage == "falling" {
        // The marker lands while the probes fall.
        if this.waited == this.since + 60 { emit("probe.mark", #{ note: "chart marker" }); }
        let height = charts().height;
        if this.waited < this.since + 240 || height == () || height.series[0].points < 10 { return; }
        this.check_charts();
        this.stage = "large";
        this.since = this.waited;
        return;
    }
    if this.stage == "large" {
        if !this.sized(LARGE) { return; }
        let large = charts().height.plot_size;
        let small = this.small_plot;
        this.checks.push(t_true(small != () && large != () && large[0] > small[0] * 1.3 && large[1] > small[1] * 1.3,
            "the plot grows with the window: " + small + " -> " + large));
        let shot = cmd("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/runtime_ui_chart_1920x1080.png" });
        this.checks.push(t_true(shot.ok == true, "1920x1080 screenshot saved: " + shot));
        let perf = query("EnginePerformance", #{});
        let frame = perf.frame_time_ms;
        this.checks.push(t_true(frame != () && frame < FRAME_BUDGET_MS,
            "frame time with six live charts: " + frame + " ms (budget " + FRAME_BUDGET_MS + " ms)"));
        print("[runtime_ui_chart] frame_time_ms=" + frame + " fps=" + perf.fps);
        this.finish("");
    }
}

fn check_charts() {
    let all = charts();
    this.checks.push(t_true(all.len() == 6, "six charts are drawn: " + all.keys()));
    let height = all.height;
    let probe = height.series[0];
    this.checks.push(t_true(probe.drawn && height.unit == "m", "the height chart is in metres: " + height));
    this.checks.push(t_true(probe.last != () && probe.last < 59.0, "the probe is falling: last height " + probe.last));
    this.checks.push(t_true(height.range != () && height.range[0] <= 40.0 && height.range[1] >= 40.0,
        "the axis includes the reference line at 40 m: " + height.range));
    this.checks.push(t_true(height.axis[0].ends_with(" m") && height.axis[2] == "last 20 s",
        "axis labels carry the unit and the window: " + height.axis));
    this.checks.push(t_true(height.markers >= 1, "the emitted probe.mark is marked: " + height.markers));

    let speed = all.speed;
    this.checks.push(t_true(speed.series[0].drawn && speed.unit == "m/s", "the speed chart is in m/s: " + speed));
    let fall = all["fall-rate"];
    this.checks.push(t_true(fall.range != () && fall.range[1] == 0.0, "the authored y_max holds the axis at 0: " + fall.range));
    let pair = all.pair;
    this.checks.push(t_true(pair.series.len() == 2 && pair.series.all(|s| s.drawn && s.points > 1),
        "two probes on one chart: " + pair.series));

    // Negative cases.
    let mixed = all.mixed;
    this.checks.push(t_true(mixed.series[0].drawn && !mixed.series[1].drawn,
        "a series in another unit is not drawn: " + mixed.series));
    let dropped = ui_finding("runtime-ui-value-dropped", "chart `mixed` series `Vertical`");
    this.checks.push(t_true(dropped != (), "the unit mismatch raises value-dropped"));
    let missing = ui_finding("runtime-ui-binding-source-missing", "chart `missing` series `Nothing`");
    this.checks.push(t_true(missing != () && missing.message.contains("no_such.signal"),
        "an unrecorded signal raises binding-source-missing: " + missing));
    this.checks.push(t_true(!all.missing.series[0].drawn, "the missing series draws nothing"));
    let false_alarms = [];
    for event in query("ReadRecentEvents", #{source: "runtime-ui"}).events {
        if event.message.contains("chart `") && !event.message.contains("chart `missing`")
            && !event.message.contains("series `Vertical` is in m/s") {
            false_alarms.push(event.message);
        }
    }
    this.checks.push(t_true(false_alarms.is_empty(), "no valid series was ever reported: " + false_alarms));

    this.small_plot = height.plot_size;
    let shot = cmd("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/runtime_ui_chart_1280x720.png" });
    this.checks.push(t_true(shot.ok == true, "1280x720 screenshot saved: " + shot));
}
