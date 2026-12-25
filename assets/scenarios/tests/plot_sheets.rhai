// @timing presentation
// Plot tabs, signal grids and graph HUDs, as one windowed editor scene test.
//
// A body falls while its height and speed are plotted. A signal grid tab shows
// one chart per channel on one time axis, a plot tab shows one plot, and a
// graph HUD shows the same channels in a window over the scene. The buttons of
// a plot switch its value axis and open its options, a signal can be added to
// a plot, and a closed tab or HUD takes its charts with it.
//
// Negative cases: options for a plot that does not exist, for a plot and a HUD
// at once, a fifth HUD parameter and a HUD of no width are refused, and a plot
// that does not exist cannot be configured.
const TEST_KIND = "editor";

const PROBE = "/PlotSheets/Probe";
const GRID = "plots-grid1";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectGraphHud", "InspectSignalGrid", "InspectWorkbench", "ListTelemetryChannels", "ReadExposures"],
       required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.step = 0;
    this.done = false;
    this.plot = ();
    this.hud = ();
    this.range = ();
}

fn check(condition, label) { this.checks.push(t_true(condition, label)); }

fn next() { this.step += 1; }

fn finish() {
    this.done = true;
    report_verdict(this.checks, "PLOT SHEETS", "PLOT_SHEETS");
}

// A window command's answer, or () while it is pending.
fn ask(name, params) { this.window_command(`ask ${this.step} ${name}`, name, params) }

// The answer of a command the window must accept, or () while it is pending.
fn accepted(name, params) {
    let result = this.window_command(`step ${this.step} ${name}`, name, params);
    if result == () { return (); }
    if !result.ok { throw `${name}: ${result.error}`; }
    result
}

// The answer of a command the window must refuse, or () while it is pending.
fn refused(key, name, params, reason, label) {
    let result = this.window_command(`step ${this.step} ${key}`, name, params);
    if result == () { return false; }
    this.check(!result.ok && result.error.contains(reason), `negative case, ${label} (${result.error})`);
    true
}

// The charts of a surface, or () while the window has not answered.
fn charts(surface) {
    let result = this.ask("InspectRuntimeUiCharts", #{ surface: surface });
    if result == () || result.ok != true { return (); }
    result.data.charts
}

fn drawn(charts, count) {
    charts != () && charts.len() == count
        && charts.all(|chart| chart.series.len() > 0 && chart.series.all(|s| s.drawn && s.points > 1))
}

fn channel(name) {
    for channel in query("ListTelemetryChannels", #{ name: name }).channels {
        if channel.active && channel.source != () && channel.samples.to_float() > 2.0 { return channel; }
    }
    ()
}

// The options window as its owner published it, or () while pending.
fn options() {
    let result = this.window_query("options", "ReadExposures", #{ surface: "plot_options" });
    if result == () || !("surfaces" in result) { return (); }
    let surfaces = result.surfaces;
    if "plot_options" in surfaces { surfaces.plot_options } else { #{ visible: false, properties: #{} } }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(3000) {
        this.check(false, `timed out in step ${this.step}`);
        this.finish();
        return;
    }
    switch this.step {
        0 => {
            let height = channel("position.y");
            let speed = channel("linear_speed");
            if height == () || speed == () { return; }
            this.height = #{ target_gid: height.source, signal: height.name, caption: "Height" };
            this.speed = #{ target_gid: speed.source, signal: speed.name, caption: "Speed" };
            this.next();
        }
        1 => { if this.accepted("ActivatePerspective", #{ id: "analysis" }) != () { this.next(); } }
        2 => {
            if this.accepted("ConfigureSignalGrid", #{ grid: 1, title: "Motion", columns: 2,
                signals: [this.height, this.speed] }) != () { this.next(); }
        }
        3 => { if this.accepted("OpenTab", #{ kind: "signal_grid", instance: 1 }) != () { this.next(); } }
        4 => {
            let charts = this.charts(GRID);
            if !drawn(charts, 2) { return; }
            let nodes = this.ask("InspectRuntimeUiNodes", #{ surface: GRID });
            if nodes == () { return; }
            if nodes.ok != true { throw `InspectRuntimeUiNodes: ${nodes}`; }
            let plots = nodes.data.nodes.filter(|node| node.role == "chart" && node.visible);
            this.check(charts[0].unit == "m" && charts[1].unit == "m/s", "each grid channel is charted in its unit");
            this.check(charts[0].span == charts[1].span, `the charts of a grid share one time axis (${charts[0].span}, ${charts[1].span})`);
            this.check(plots.len() == 2 && plots[0].rect[1] == plots[1].rect[1] && plots[0].rect[0] + plots[0].rect[2] <= plots[1].rect[0] + 1.0,
                `two columns put the charts side by side (${plots.map(|p| p.rect)})`);
            this.next();
        }
        5 => {
            let grids = this.window_query("grids", "InspectSignalGrid", #{});
            if grids == () { return; }
            this.plot = grids.grids[0].plots[1];
            this.sheet = "plots-" + this.plot;
            this.next();
        }
        6 => { if this.ask("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/plot_sheets.png" }) != () { this.next(); } }
        7 => { if this.accepted("OpenTab", #{ kind: "lunco_viz_panel", instance: this.plot }) != () { this.next(); } }
        8 => {
            let charts = this.charts(this.sheet);
            if !drawn(charts, 1) { return; }
            this.range = charts[0].range;
            this.check(charts[0].chart == "plot-" + this.plot && charts[0].series.len() == 1, "a plot tab shows its plot");
            this.next();
        }
        9 => { if this.accepted("PressRuntimeUiNode", #{ surface: this.sheet, label: "Signals and options" }) != () { this.next(); } }
        10 => {
            let options = this.options();
            if options == () || !options.visible || !("rows" in options.properties) { return; }
            let labels = options.properties.rows.map(|row| row.label);
            this.check(options.properties.title == "Plot options: Speed", `the options are those of the plot (${options.properties.title})`);
            this.check(labels.contains("Signals (1)") && labels.contains("Appearance") && labels.contains("Probe · linear speed"),
                `they list its signals and its appearance (${labels})`);
            this.next();
        }
        11 => {
            if this.accepted("TypeRuntimeUiNode", #{ surface: "plot_options", label: "Find a signal", text: "velocity.y" }) != () { this.next(); }
        }
        12 => {
            // The search narrows the offered signals; ticking one binds it.
            let options = this.options();
            if options == () || !options.visible { return; }
            let found = options.properties.rows.filter(|row| row.kind == "flag" && row.label == "Probe · linear velocity.y");
            if found.is_empty() { return; }
            if this.accepted("EditPropertyRow", #{ panel: "plot_options", row: found[0].key, value: "true" }) != () { this.next(); }
        }
        13 => {
            let charts = this.charts(this.sheet);
            if !drawn(charts, 1) || charts[0].series.len() != 2 { return; }
            this.check(true, "a signal ticked in the options is bound to the plot and drawn");
            this.range = charts[0].range;
            this.next();
        }
        14 => {
            if !("logged" in this) {
                if this.accepted("PressRuntimeUiNode", #{ surface: this.sheet, label: "log Y" }) == () { return; }
                this.logged = true;
            }
            let charts = this.charts(this.sheet);
            // Speeds of hundreds of metres a second are below 20 only as logarithms.
            if charts == () || charts.len() != 1 || charts[0].range == () || charts[0].range[1] >= 20.0 { return; }
            this.check(this.range[1] > 20.0, `the log button makes the value axis logarithmic (${this.range} -> ${charts[0].range}, ${charts[0].axis})`);
            this.next();
        }
        15 => {
            if this.refused("none", "ShowPlotOptions", #{ plot: 999999 }, "no line plot", "options for a plot that does not exist are refused") { this.next(); }
        }
        16 => {
            if this.refused("both", "ShowPlotOptions", #{ plot: this.plot, hud: 1 }, "not both", "options for a plot and a HUD at once are refused") { this.next(); }
        }
        17 => {
            if this.refused("plot", "ConfigureLinePlot", #{ plot: 999999, log_y: true }, "999999", "a plot that does not exist cannot be configured") { this.next(); }
        }
        18 => { if this.accepted("PressRuntimeUiNode", #{ surface: "plot_options", label: "×" }) != () { this.next(); } }
        19 => {
            let options = this.options();
            if options == () || options.visible { return; }
            this.check(true, "its close button closes the options");
            this.next();
        }
        20 => { if this.accepted("CloseTab", #{ kind: "lunco_viz_panel", instance: this.plot }) != () { this.next(); } }
        21 => {
            let charts = this.charts(this.sheet);
            if charts == () || !charts.is_empty() { return; }
            this.check(true, "a closed plot tab takes its chart with it");
            this.next();
        }
        22 => {
            let created = this.accepted("CreateGraphHud", #{ here: true });
            if created == () { return; }
            this.hud = created.data.hud;
            this.window = "graph_hud-" + this.hud;
            this.next();
        }
        23 => {
            if this.accepted("SetGraphHud", #{ hud: this.hud, signals: [this.height, this.speed], columns: 2,
                visible: true }) != () { this.next(); }
        }
        24 => {
            let charts = this.charts(this.window);
            if !drawn(charts, 2) { return; }
            let huds = this.window_query("huds", "InspectGraphHud", #{});
            if huds == () { return; }
            let id = this.hud;
            let hud = huds.huds.filter(|hud| hud.hud == id)[0];
            if !hud.rendered || hud.rect == () { return; }
            let r = hud.rect; let v = hud.viewport;
            this.check(hud.perspective == "analysis", `a HUD made here belongs to the shown perspective (${hud.perspective})`);
            this.check(r[2] >= 320.0 && r[3] >= 240.0, `the HUD is a readable window (${r})`);
            this.check(r[0] >= v[0] - 1.0 && r[1] >= v[1] - 1.0 && r[0] + r[2] <= v[0] + v[2] + 1.0 && r[1] + r[3] <= v[1] + v[3] + 1.0,
                `it is inside the scene (${r}, ${v})`);
            this.check(charts[0].unit == "m" && charts[1].unit == "m/s", "it charts each parameter in its unit");
            this.next();
        }
        25 => {
            if this.refused("five", "SetGraphHud", #{ hud: this.hud, signals: [this.height, this.speed, this.height, this.speed, this.height] },
                "", "a fifth HUD parameter is refused") { this.next(); }
        }
        26 => {
            if this.refused("flat", "SetGraphHud", #{ hud: this.hud, width: 0.0 }, "", "a HUD of no width is refused") { this.next(); }
        }
        27 => { if this.accepted("SetGraphHud", #{ hud: this.hud, width: 420.0, height: 280.0 }) != () { this.next(); } }
        28 => {
            let huds = this.window_query("huds", "InspectGraphHud", #{});
            if huds == () { return; }
            let id = this.hud;
            let hud = huds.huds.filter(|hud| hud.hud == id)[0];
            if hud.rect == () || (hud.rect[2] - 420.0).abs() > 1.0 { return; }
            this.check((hud.rect[3] - 280.0).abs() <= 1.0 && hud.signals.len() == 2, `the HUD takes the size it is given and keeps its parameters (${hud.rect})`);
            this.next();
        }
        29 => { if this.accepted("PressRuntimeUiNode", #{ surface: this.window, label: "Parameters (2)" }) != () { this.next(); } }
        30 => {
            let options = this.options();
            if options == () || !options.visible || !("rows" in options.properties) || options.properties.title.starts_with("Plot options") { return; }
            let labels = options.properties.rows.map(|row| row.label);
            this.check(options.properties.title == "Telemetry " + this.hud && labels.contains("Parameters (2 of 4)") && labels.contains("Height"),
                `the Parameters button opens the HUD's options (${options.properties.title}, ${labels})`);
            this.next();
        }
        31 => { if this.accepted("RemoveGraphHud", #{ hud: this.hud }) != () { this.next(); } }
        32 => {
            let charts = this.charts(this.window);
            let options = this.options();
            if charts == () || options == () || !charts.is_empty() || options.visible { return; }
            this.check(true, "a closed HUD takes its charts and its options with it");
            this.next();
        }
        33 => { if this.accepted("CloseTab", #{ kind: "signal_grid", instance: 1 }) != () { this.next(); } }
        _ => {
            let charts = this.charts(GRID);
            if charts == () || !charts.is_empty() { return; }
            this.check(true, "a closed grid tab takes its charts with it");
            this.finish();
        }
    }
}
