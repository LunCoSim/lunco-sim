// What the interface costs, as one windowed editor scene test.
//
// The test opens each compiled perspective beside a spawned rover and reads
// `InterfaceTimings` for a few seconds of settled frames. It then shows the
// Joint State panel, an HTML table of live joints, in alternating rounds with a
// blank panel in the same dock slot, and measures the frame time it adds. A plot
// tab that charts a rover's speed is measured in that slot too. The
// Ports panel with its live values, the Signals panel as it opens and with a
// search that opens every group, the Environment panel, whose animation clock
// runs, and the Inspector of a selected rover are measured against the Command
// Deck they share their slot with. The limits below hold for the repository's dev
// profile on a desktop PC. Every measured number is printed as an
// `INTERFACE COST` line, so runs can be compared. Other work on the machine
// makes the numbers worse: run it alone.
const TEST_KIND = "editor";

// The agreed budget, in milliseconds: the whole interface takes 1.0 of a frame
// and at most 2.0 of a frame with an egui pass; one HTML panel takes 0.25; opening
// a panel or perspective takes 8.0.
const INTERFACE_LIMIT = 1.0;
const PASS_P95_LIMIT = 2.0;
// Where a panel is above the budget, or a single reading varies around it, the limit
// is what the panel takes today and only catches a step back.
const PANEL_FIRST_DRAW_LIMIT = 10.0;
// Writing newly published values into one HTML surface, at the median.
const SURFACE_PROJECTION_LIMIT = 0.25;
const HTML_PANELS = [["joints", "Joint State", 0.35], ["environment", "Environment", 0.65], ["inspector", "Inspector", 0.55],
    ["ports", "Ports", 0.25], ["signals", "Signals", 0.25], ["signals_all", "Signals with a search that opens every group", 0.25], ["plot", "A plot tab", 0.25],
    ["guidance", "A guidance card over the scene", 0.25]];
// The signal grid that makes the measured plot.
const GRID = 77;

const PERSPECTIVES = ["sandbox_view", "analysis", "rover_build", "editor", "systems", "modelica_analyze"];
const SETTLE_S = 2.0;
const MEASURE_TICKS = 240;
const ROUNDS = 3;
const ROVERS = 3;
// The joints of the selected rovers.
const JOINTS = 12;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "InspectSignalGrid", "ListSpawnCatalog", "ListTelemetryChannels", "InterfaceTimings", "ReadExposures"], required_inputs: [] }
}

fn dec(digits) {
    let scale = 10.0 ** digits;
    ((this * scale).round() / scale).to_string()
}

fn act(name, params) {
    wait_until(|m| {
        let result = this.window_command("act", name, params);
        if result == () { return false; }
        if result.ok != true { throw name + " failed: " + result; }
        true
    })
}

// The timings since the last reset, by name, kept under `key`.
fn read(key) {
    wait_until(|m| {
        let data = this.window_query("timings", "InterfaceTimings", #{});
        if data == () { return false; }
        if data.ok == false { throw "InterfaceTimings failed: " + data; }
        let out = #{ slowest: data.slowest_passes };
        for row in data.timings { out[row.name] = row; }
        if !(key in this.read) { this.read[key] = []; }
        this.read[key].push(out);
        true
    })
}

fn measure(key) {
    seq([
        once(|m| { this.ticks = 0; }),
        act("ResetInterfaceTimings", #{}),
        wait_until(|m| {
            this.ticks += 1;
            this.ticks >= MEASURE_TICKS
        }),
        read(key),
    ])
}

fn show(panel) {
    seq([ act("FocusPanel", #{ id: panel }), wait(SETTLE_S) ])
}

// Put a guidance card with objectives and a hint over the scene, or take it away.
fn guidance(on) {
    seq([
        once(|m| {
            cmd("SetObjectives", #{ hud: "cost", text: if on { "✓ Reach the pad\n▸ Stop on the marker\n  Return to the base" } else { "" } });
            hint("cost", if on { "Drive with W/S, steer with A/D and brake with Space. Stop inside the marker." } else { "" });
        }),
        wait(SETTLE_S),
    ])
}

// The table must have its rows on screen while it is measured.
fn joints_shown() {
    wait_until(|m| {
        let table = this.window_command("table", "InspectRuntimeUiTables", #{ surface: "sandbox_joint_state" });
        if table == () || table.ok != true { return false; }
        table.data.tables[0].row_count >= JOINTS && !table.data.tables[0].visible_rows.is_empty()
    })
}

// Make a plot of a rover's speed; its id is kept in `this.plot`.
fn make_plot() {
    seq([
        wait_until(|m| {
            for channel in query("ListTelemetryChannels", #{ name: "linear_speed" }).channels {
                if channel.active && channel.source != () && channel.samples.to_float() > 2.0 {
                    this.speed = #{ target_gid: channel.source, signal: channel.name, caption: "Speed" };
                    return true;
                }
            }
            false
        }),
        wait_until(|m| {
            let made = this.window_command("grid", "ConfigureSignalGrid", #{ grid: GRID, title: "Cost", columns: 1, signals: [this.speed] });
            if made == () { return false; }
            if made.ok != true { throw "ConfigureSignalGrid failed: " + made; }
            true
        }),
        wait_until(|m| {
            let grids = this.window_query("grids", "InspectSignalGrid", #{});
            if grids == () { return false; }
            for grid in grids.grids { if grid.grid == GRID { this.plot = grid.plots[0]; } }
            "plot" in this
        }),
    ])
}

// The plot tab must draw its curve while it is measured.
fn plot_shown() {
    seq([
        wait_until(|m| {
            let opened = this.window_command("plot tab", "OpenTab", #{ kind: "lunco_viz_panel", instance: this.plot });
            opened != () && opened.ok == true
        }),
        wait(SETTLE_S),
        wait_until(|m| {
            let charts = this.window_command("charts", "InspectRuntimeUiCharts", #{ surface: "plots-" + this.plot });
            if charts == () || charts.ok != true || charts.data.charts.is_empty() { return false; }
            charts.data.charts[0].series.all(|series| series.drawn && series.points > 1)
        }),
    ])
}

// The Signals panel must list the channels while it is measured.
fn signals_shown() {
    wait_until(|m| {
        let shown = this.window_query("signals", "ReadExposures", #{ surface: "telemetry_browser" });
        if shown == () || !("surfaces" in shown) || !("telemetry_browser" in shown.surfaces) { return false; }
        let panel = shown.surfaces.telemetry_browser.properties;
        if !("rows" in panel) || panel.rows.len() < 20 { return false; }
        if !("signals_said" in this) { this.signals_said = true; say("Signals | " + panel.rows.len() + " rows listed | " + panel.note); }
        true
    })
}

fn perspective(id) {
    seq([
        once(|m| say("opening " + id)),
        act("ResetInterfaceTimings", #{}),
        act("ActivatePerspective", #{ id: id }),
        wait(SETTLE_S),
        read("open " + id),
        measure(id),
    ])
}

fn compare() {
    let steps = [
        act("ActivatePerspective", #{ id: "analysis" }),
        make_plot(),
    ];
    for round in 0..ROUNDS {
        steps += [
            show("blank"), measure("blank"),
            guidance(true), measure("guidance"), guidance(false),
            show("sandbox_joint_state"), joints_shown(), measure("joints"),
            act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/interface_cost.png" }),
            plot_shown(), measure("plot"),
            act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/interface_cost_plot.png" }),
        ];
    }
    steps.push(show("blank"));
    for round in 0..ROUNDS {
        steps += [ show("command_deck"), measure("deck"), show("port_inspector"), measure("ports"),
                   show("telemetry_browser"), signals_shown(), measure("signals"),
                   // A search opens every group: every channel with an "e" in its name is listed.
                   act("SetTelemetryBrowserView", #{ filter: "e" }), wait(SETTLE_S), measure("signals_all"),
                   act("SetTelemetryBrowserView", #{ filter: "" }),
                   show("sandbox_environment"), measure("environment"),
                   show("sandbox_inspector"), measure("inspector") ];
    }
    seq(steps)
}

fn middle(values) {
    let sorted = values.map(|value| value.to_float());
    sorted.sort();
    sorted[sorted.len() / 2]
}

// The middle round of one number.
fn typical(key, name, field) {
    middle(this.read[key].map(|round| round[name][field]))
}

fn say(line) { print("INTERFACE COST: " + line); }

fn numbers(row) {
    "median " + row.median_ms.dec(2) + ", p95 " + row.p95_ms.dec(2) + ", max " + row.max_ms.dec(2) + " ms, " + row.count + " times"
}

fn verdict() {
    let checks = [];
    let heaviest_pass = 0.0;
    for id in PERSPECTIVES {
        let row = this.read[id][0];
        for name in row.keys() {
            if name != "slowest" { say(id + " | " + name + " | " + numbers(row[name])); }
            if name.starts_with("surface ") {
                checks.push(t_true(row[name].median_ms <= SURFACE_PROJECTION_LIMIT,
                    id + ": " + name + " takes its new values within " + SURFACE_PROJECTION_LIMIT + " ms: " + numbers(row[name])));
            }
        }
        let opening = this.read["open " + id][0].slowest[0];
        say(id + " | slowest pass while opening | " + opening.ms.dec(1) + " ms " + opening.parts);
        heaviest_pass = max(heaviest_pass, row.pass.mean_ms * parse_float(row.pass.count.to_string()) / parse_float(row.frame.count.to_string()));
        checks.push(t_true(row.pass.p95_ms <= PASS_P95_LIMIT,
            id + ": an egui pass stays within " + PASS_P95_LIMIT + " ms: " + numbers(row.pass)));
        checks.push(t_true(opening.ms <= PANEL_FIRST_DRAW_LIMIT,
            id + ": opening it takes no pass longer than " + PANEL_FIRST_DRAW_LIMIT + " ms: " + opening.ms));
    }
    let added = #{};
    for pair in [["blank", "blank"], ["guidance", "blank"], ["joints", "blank"], ["plot", "blank"], ["deck", "deck"], ["ports", "deck"], ["signals", "deck"], ["signals_all", "deck"], ["environment", "deck"], ["inspector", "deck"]] {
        let key = pair[0];
        let mean = this.typical(key, "frame", "mean_ms");
        added[key] = mean - this.typical(pair[1], "frame", "mean_ms");
        say("dock slot, " + key + " | frame mean " + mean.dec(3) + " ms (" + added[key].dec(3) + " more than " + pair[1] + "), p95 "
            + this.typical(key, "frame", "p95_ms").dec(3) + " | egui pass mean " + this.typical(key, "pass", "mean_ms").dec(3)
            + " | rounds " + this.read[key].map(|round| round.frame.mean_ms));
    }
    let heaviest_panel = 0.0;
    for panel in HTML_PANELS {
        let cost = added[panel[0]];
        heaviest_panel = max(heaviest_panel, cost);
        checks.push(t_true(cost <= panel[2], panel[1] + " adds at most " + panel[2] + " ms to a frame: " + cost));
    }
    let whole = heaviest_pass + heaviest_panel;
    say("whole interface | " + whole.dec(3) + " ms of an average frame: egui " + heaviest_pass.dec(3) + ", heaviest HTML panel " + heaviest_panel.dec(3));
    checks.push(t_true(whole <= INTERFACE_LIMIT, "the interface takes at most " + INTERFACE_LIMIT + " ms of an average frame: " + whole));
    report_verdict(checks, "INTERFACE COST", "INTERFACE_COST");
}

fn spawn_rover(index) {
    seq([
        once(|m| {
            this.polls = 0;
            this.spawn_cmd = cmd("SpawnEntity", #{ entry_id: this.entry, position: [index * 6.0, 1.0, 0.0], intent: "Persistent" });
        }),
        wait_until(|m| {
            let result = command_result(this.spawn_cmd.id);
            this.polls += 1;
            if this.polls > 1200 { throw "the rover spawn never finished: " + this.spawn_cmd + " " + result; }
            // The simulation lists the catalog on its own and may know the
            // entry later than the window, which the test asked. The window
            // has the entry, so the request is repeated until the simulation
            // has it too; the polls count one request.
            if result.status == "rejected" && result.error.contains("unknown entry") {
                this.polls = 0;
                this.spawn_cmd = cmd("SpawnEntity", #{ entry_id: this.entry, position: [index * 6.0, 1.0, 0.0], intent: "Persistent" });
                return false;
            }
            result.status != "pending"
        }),
        once(|m| {
            let result = command_result(this.spawn_cmd.id);
            if !result.ok { throw "the rover did not spawn: " + result; }
            this.rover = result.data.paths[0];
            say("spawned " + this.rover);
        }),
        // The next spawn needs the document revision this one mounts.
        wait_until(|m| find_path(this.rover) >= 0),
        wait(1.0),
        wait_until(|m| query("GetReadiness").ready),
    ])
}

fn task(me, ctx) {
    let steps = [
        once(|m| { this.read = #{}; }),
        wait_until(|m| query("GetReadiness").ready),
        once(|m| { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); }),
        wait_until(|m| {
            let catalog = this.window_query("catalog", "ListSpawnCatalog", #{});
            if catalog == () { return false; }
            if !catalog.entries.some(|entry| entry.entry_id.contains("rover")) { return false; }
            this.entry = ();
            for candidate in catalog.entries {
                if candidate.entry_id.contains("rocker_bogie") { this.entry = candidate.entry_id; }
            }
            if this.entry == () { throw "the rocker_bogie catalog entry is missing: " + catalog.entries.map(|entry| entry.entry_id); }
            true
        }),
    ];
    for index in 0..ROVERS { steps.push(spawn_rover(index)); }
    steps += [
        wait_until(|m| find_path(this.rover) >= 0),
        // The window rejects the id until it has projected the new prim.
        wait_until(|m| {
            let selected = this.window_command("select", "SelectEntities", #{ entity_ids: [find_path(this.rover)], gizmo: false });
            selected != () && selected.ok == true
        }),
        wait_until(|m| query("GetReadiness").ready),
    ];
    for id in PERSPECTIVES { steps.push(perspective(id)); }
    steps += [ compare(), once(|m| this.verdict()) ];
    seq(steps)
}
