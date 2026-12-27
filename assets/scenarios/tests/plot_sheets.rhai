// @timing presentation
// Plot tabs, signal grids and graph HUDs, as one windowed editor scene test.
//
// A body falls while its height and speed are plotted. A signal grid tab shows
// one chart per channel on one time axis, a plot tab shows one plot, and a
// graph HUD shows the same channels in a window over the scene. The buttons of
// a plot switch its value axis and open its options, a signal can be added to
// a plot, and a closed tab or HUD takes its charts with it. The Signals panel
// lists the channels as a tree, searches them, describes and draws the chosen
// one, and a row dragged onto a plot adds its channel there.
//
// Negative cases: options for a plot that does not exist, for a plot and a HUD
// at once, a fifth HUD parameter and a HUD of no width are refused, a plot
// that does not exist cannot be configured, a group of channels cannot be
// dragged, a row's menu takes only its own items and twelve significant digits
// are refused.
const TEST_KIND = "editor";

const PROBE = "/PlotSheets/Probe";
const GRID = "plots-grid1";
const SIGNALS = "telemetry_browser";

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

fn middle(rect) { [rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0] }

// What the Signals panel shows, or () while pending.
fn signals() {
    let result = this.window_query("signals", "ReadExposures", #{ surface: SIGNALS });
    if result == () || !("surfaces" in result) || !(SIGNALS in result.surfaces) { return (); }
    result.surfaces[SIGNALS].properties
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
        20 => { if this.accepted("FocusPanel", #{ id: SIGNALS }) != () { this.next(); } }
        21 => {
            // The tree lists the channels of the scene under the parts that own them.
            let panel = this.signals();
            if panel == () || !("rows" in panel) || panel.rows.is_empty() || panel.has_note != true { return; }
            let branches = panel.rows.filter(|row| "open" in row);
            this.check(!branches.is_empty() && panel.note.contains("channel"), `Signals lists the scene's channels as a tree (${panel.note}, ${branches.map(|row| row.label)})`);
            this.branch = branches[0].key;
            this.next();
        }
        22 => { if this.accepted("TypeRuntimeUiNode", #{ surface: SIGNALS, label: "Search", text: "position.y" }) != () { this.next(); } }
        23 => {
            let panel = this.signals();
            if panel == () || !("rows" in panel) { return; }
            let found = panel.rows.filter(|row| row.key.ends_with(":position.y"));
            let others = panel.rows.filter(|row| row.key.ends_with(":linear_speed"));
            if found.is_empty() || !others.is_empty() { return; }
            // The values of the rows in view are published apart from the rows.
            let values = panel.notes.filter(|note| note.key == found[0].key);
            if values.is_empty() { return; }
            this.channel = found[0];
            this.check(values[0].note.contains(" m"), `a search leaves the matching channels, each with its value and unit (${found[0].label}: ${values[0].note})`);
            this.next();
        }
        24 => { if this.accepted("ActOnTreeRow", #{ tree: SIGNALS, row: this.channel.key, act: "press", value: "" }) != () { this.next(); } }
        25 => {
            let panel = this.signals();
            let charts = this.charts(SIGNALS);
            if panel == () || panel.has_signal != true || !drawn(charts, 1) { return; }
            this.check(panel.signal_path == "position.y" && panel.signal_value.contains("t = "), `the chosen channel is described under the list (${panel.signal_path}: ${panel.signal_value})`);
            this.check(charts[0].chart == "preview" && charts[0].unit == "m", "and drawn there in its unit");
            this.next();
        }
        26 => {
            // Drag the row onto the plot of the open tab, with the real pointer.
            if !("from" in this) {
                let rows = this.window_command("drag from", "InspectRuntimeUiNodes", #{ surface: SIGNALS });
                let plots = this.window_command("drag to", "InspectRuntimeUiNodes", #{ surface: this.sheet });
                if rows == () || plots == () { return; }
                if !rows.ok || !plots.ok { throw `InspectRuntimeUiNodes: ${rows}, ${plots}`; }
                let label = this.channel.label;
                let row = rows.data.nodes.filter(|node| node.visible && node.text.starts_with(label + " ") && node.text.ends_with(" m"));
                let plot = plots.data.nodes.filter(|node| node.visible && node.role == "chart");
                if row.is_empty() || plot.is_empty() { throw `nothing to drag: ${label} among ${rows.data.nodes.filter(|node| node.visible && node.text != "").map(|node| node.text)}, ${plot.len()}`; }
                this.from = middle(row[0].rect);
                this.to = middle(plot[0].rect);
                this.moved = 0;
            }
            let from = this.from; let to = this.to;
            let part = (this.moved - 2).to_float() / 8.0;
            let at = #{ x: from[0] + (to[0] - from[0]) * part.max(0.0).min(1.0), y: from[1] + (to[1] - from[1]) * part.max(0.0).min(1.0) };
            let event = if this.moved == 1 || this.moved == 11 {
                at.button = "Primary"; at.state = if this.moved == 1 { "Pressed" } else { "Released" };
                #{ PointerButton: at }
            } else { #{ PointerMove: at } };
            let sent = this.window_command(`drag ${this.moved}`, "InjectWindowInput", #{ event: event });
            if sent == () { return; }
            if !sent.ok { throw `InjectWindowInput: ${sent.error}`; }
            this.moved += 1;
            if this.moved == 12 { this.next(); }
        }
        27 => {
            let charts = this.charts(this.sheet);
            if !drawn(charts, 1) || charts[0].series.len() != 3 { return; }
            this.check(true, `a channel dragged from Signals onto a plot is added and drawn (${charts[0].series.map(|s| s.label)})`);
            this.next();
        }
        28 => {
            if !("shot" in this) {
                if this.ask("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/plot_sheets_signals.png" }) == () { return; }
                this.shot = true;
            }
            if this.refused("branch", "ActOnTreeRow", #{ tree: SIGNALS, row: this.branch, act: "drag", value: "" }, "cannot be dragged", "a group of channels cannot be dragged") { this.next(); }
        }
        29 => { if this.accepted("PressRuntimeUiNode", #{ surface: SIGNALS, label: "Open as plot tab" }) != () { this.next(); } }
        30 => {
            let bench = this.window_query("bench", "InspectWorkbench", #{});
            if bench == () { return; }
            let plot = this.plot;
            let tabs = bench.docked_instance_tabs.filter(|tab| tab.kind == "lunco_viz_panel" && tab.instance != plot);
            if tabs.is_empty() { return; }
            this.opened = tabs[0].instance;
            this.next();
        }
        31 => {
            let charts = this.charts("plots-" + this.opened);
            if !drawn(charts, 1) { return; }
            this.check(charts[0].series.len() == 1 && charts[0].unit == "m", "its button opens the chosen channel in a plot tab of its own");
            this.next();
        }
        32 => { if this.accepted("CloseTab", #{ kind: "lunco_viz_panel", instance: this.opened }) != () { this.next(); } }
        33 => {
            if this.refused("digits", "SetTelemetryDisplay", #{ significant_digits: 12 }, "not 1 to 8", "twelve significant digits are refused") { this.next(); }
        }
        34 => { if this.accepted("FocusPanel", #{ id: SIGNALS }) != () { this.next(); } }
        35 => { if this.accepted("SetTelemetryDisplay", #{ show_preview: false, significant_digits: 3 }) != () { this.next(); } }
        36 => {
            let panel = this.signals();
            let nodes = this.ask("InspectRuntimeUiNodes", #{ surface: SIGNALS });
            if panel == () || nodes == () || nodes.ok != true || panel.has_preview != false { return; }
            if nodes.data.nodes.some(|node| node.role == "chart" && node.visible) { return; }
            let ticked = panel.display.filter(|item| item.label.starts_with("✓")).map(|item| item.key);
            this.check(ticked.contains("digits:3") && !ticked.contains("preview:false") && panel.has_signal == true,
                `the display settings hide the graph and tick what is in force (${ticked})`);
            this.next();
        }
        37 => { if this.accepted("SetTelemetryDisplay", #{ show_preview: true, significant_digits: 4 }) != () { this.next(); } }
        38 => { if this.accepted("SetTelemetryBrowserView", #{ filter: "", signal: "linear_speed" }) != () { this.next(); } }
        39 => {
            // A requested channel is chosen, and the groups around it are opened.
            let panel = this.signals();
            if panel == () || panel.has_signal != true || panel.signal_path != "linear_speed" { return; }
            let listed = panel.rows.filter(|row| row.key.ends_with(":linear_speed"));
            let chosen = panel.selected.map(|row| row.key);
            if listed.is_empty() { return; }
            this.check(chosen == [listed[0].key], `a view command chooses its channel and shows it in the tree (${chosen})`);
            this.next();
        }
        40 => {
            if this.refused("menu", "ActOnTreeRow", #{ tree: SIGNALS, row: this.channel.key, act: "menu", value: "erase" }, "has no", "a row's menu takes only its own items") { this.next(); }
        }
        41 => { if this.accepted("CloseTab", #{ kind: "lunco_viz_panel", instance: this.plot }) != () { this.next(); } }
        42 => {
            let charts = this.charts(this.sheet);
            if charts == () || !charts.is_empty() { return; }
            this.check(true, "a closed plot tab takes its chart with it");
            this.next();
        }
        43 => {
            let created = this.accepted("CreateGraphHud", #{ here: true });
            if created == () { return; }
            this.hud = created.data.hud;
            this.window = "graph_hud-" + this.hud;
            this.next();
        }
        44 => {
            if this.accepted("SetGraphHud", #{ hud: this.hud, signals: [this.height, this.speed], columns: 2,
                visible: true }) != () { this.next(); }
        }
        45 => {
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
        46 => {
            if this.refused("five", "SetGraphHud", #{ hud: this.hud, signals: [this.height, this.speed, this.height, this.speed, this.height] },
                "", "a fifth HUD parameter is refused") { this.next(); }
        }
        47 => {
            if this.refused("flat", "SetGraphHud", #{ hud: this.hud, width: 0.0 }, "", "a HUD of no width is refused") { this.next(); }
        }
        48 => { if this.accepted("SetGraphHud", #{ hud: this.hud, width: 420.0, height: 280.0 }) != () { this.next(); } }
        49 => {
            let huds = this.window_query("huds", "InspectGraphHud", #{});
            if huds == () { return; }
            let id = this.hud;
            let hud = huds.huds.filter(|hud| hud.hud == id)[0];
            if hud.rect == () || (hud.rect[2] - 420.0).abs() > 1.0 { return; }
            this.check((hud.rect[3] - 280.0).abs() <= 1.0 && hud.signals.len() == 2, `the HUD takes the size it is given and keeps its parameters (${hud.rect})`);
            this.next();
        }
        50 => { if this.accepted("PressRuntimeUiNode", #{ surface: this.window, label: "Parameters (2)" }) != () { this.next(); } }
        51 => {
            let options = this.options();
            if options == () || !options.visible || !("rows" in options.properties) || options.properties.title.starts_with("Plot options") { return; }
            let labels = options.properties.rows.map(|row| row.label);
            this.check(options.properties.title == "Telemetry " + this.hud && labels.contains("Parameters (2 of 4)") && labels.contains("Height"),
                `the Parameters button opens the HUD's options (${options.properties.title}, ${labels})`);
            this.next();
        }
        52 => { if this.accepted("RemoveGraphHud", #{ hud: this.hud }) != () { this.next(); } }
        53 => {
            let charts = this.charts(this.window);
            let options = this.options();
            if charts == () || options == () || !charts.is_empty() || options.visible { return; }
            this.check(true, "a closed HUD takes its charts and its options with it");
            this.next();
        }
        54 => { if this.accepted("CloseTab", #{ kind: "signal_grid", instance: 1 }) != () { this.next(); } }
        _ => {
            let charts = this.charts(GRID);
            if charts == () || !charts.is_empty() { return; }
            this.check(true, "a closed grid tab takes its charts with it");
            this.finish();
        }
    }
}
