// What the interface costs, as one windowed editor scene test.
//
// The test opens each compiled perspective beside a spawned rover and reads
// `InterfaceTimings` for a few seconds of settled frames. It then shows the same
// joint table in the same dock slot as an egui panel and as an HTML panel, in
// alternating rounds with a blank panel, and compares the frame time each one
// adds. The limits below are the regression gate; they hold for the
// repository's dev profile on a desktop PC. Every measured number is printed as
// an `INTERFACE COST` line, so runs can be compared. Other work on the machine
// makes the numbers worse: run it alone.
const TEST_KIND = "editor";

// Milliseconds.
const PASS_MEDIAN_LIMIT = 2.5;
const PASS_P95_LIMIT = 5.0;
const PANEL_FIRST_DRAW_LIMIT = 25.0;
const HTML_PANEL_LIMIT = 1.0;

const PERSPECTIVES = ["sandbox_view", "analysis", "rover_build", "editor", "systems", "modelica_analyze"];
const SETTLE_S = 2.0;
const MEASURE_TICKS = 240;
const ROUNDS = 3;
const ROVERS = 3;
// The rows the egui panel shows for the spawned rovers.
const JOINTS = 12;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ListSpawnCatalog", "InterfaceTimings", "ReadExposures"], required_inputs: [] }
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

fn joint_rows(tick) {
    let rows = [];
    for i in 0..JOINTS {
        let value = (tick * 7 + i * 131) % 2000;
        rows.push(#{ key: "j" + i, name: "Bogie Hinge " + i, kind: "revolute",
            angle: ((value - 1000) / 318.0).dec(3), omega: ((value - 500) / 100.0).dec(3),
            target: "-", torque: (value / 10.0).dec(3), heading: "-" });
    }
    rows
}

// Measure settled frames; `live` feeds the HTML table at the egui panels' 30 Hz.
fn measure(key, live) {
    seq([
        once(|m| { this.ticks = 0; }),
        act("ResetInterfaceTimings", #{}),
        wait_until(|m| {
            this.ticks += 1;
            if live && this.ticks % 2 == 0 {
                cmd("SetRuntimeUiDataSource", #{ namespace: "html-joints", source: "joints", items: joint_rows(this.ticks) });
            }
            this.ticks >= MEASURE_TICKS
        }),
        read(key),
    ])
}

fn show(panel) {
    seq([ act("FocusPanel", #{ id: panel }), wait(SETTLE_S) ])
}

// The HTML table must have its rows on screen while it is measured.
fn html_rows_shown() {
    wait_until(|m| {
        let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: "html-joints" });
        if view == () || view.ok != true { return false; }
        let table = this.window_command("table", "InspectRuntimeUiTables", #{ surface: "html-joints" });
        if table == () || table.ok != true { return false; }
        view.data.nodes.some(|node| node.visible && node.id == "joints-vessel") && table.data.tables[0].rows.len() == JOINTS
    })
}

fn perspective(id) {
    seq([
        once(|m| say("opening " + id)),
        act("ResetInterfaceTimings", #{}),
        act("ActivatePerspective", #{ id: id }),
        wait(SETTLE_S),
        read("open " + id),
        measure(id, false),
    ])
}

fn compare() {
    let steps = [
        act("ActivatePerspective", #{ id: "analysis" }),
        act("SetRuntimeUiValues", #{ namespace: "html-joints", values: #{ vessel: #{ Text: "World Root - " + JOINTS + " joint(s)" } } }),
        act("SetRuntimeUiDataSource", #{ namespace: "html-joints", source: "joints", items: joint_rows(0) }),
    ];
    for round in 0..ROUNDS {
        steps += [
            show("blank"), measure("blank", false),
            show("sandbox_joint_state"), measure("egui", false),
            act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/interface_cost_egui.png" }),
            show("html-joints"), html_rows_shown(), measure("html still", false),
            measure("html live", true),
            act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/interface_cost_html.png" }),
        ];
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
    for id in PERSPECTIVES {
        let row = this.read[id][0];
        for name in row.keys() {
            if name != "slowest" { say(id + " | " + name + " | " + numbers(row[name])); }
        }
        let opening = this.read["open " + id][0].slowest[0];
        say(id + " | slowest pass while opening | " + opening.ms.dec(1) + " ms " + opening.parts);
        checks.push(t_true(row.pass.median_ms <= PASS_MEDIAN_LIMIT && row.pass.p95_ms <= PASS_P95_LIMIT,
            id + ": an egui pass stays within " + PASS_MEDIAN_LIMIT + " ms, p95 " + PASS_P95_LIMIT + ": " + numbers(row.pass)));
        checks.push(t_true(opening.ms <= PANEL_FIRST_DRAW_LIMIT,
            id + ": opening it takes no pass longer than " + PANEL_FIRST_DRAW_LIMIT + " ms: " + opening.ms));
    }
    let blank = this.typical("blank", "frame", "mean_ms");
    let added = #{};
    for key in ["blank", "egui", "html still", "html live"] {
        let mean = this.typical(key, "frame", "mean_ms");
        added[key] = mean - blank;
        say("joint table, " + key + " | frame mean " + mean.dec(3) + " ms (" + (mean - blank).dec(3) + " more than the blank panel), p95 "
            + this.typical(key, "frame", "p95_ms").dec(3) + " | egui pass mean " + this.typical(key, "pass", "mean_ms").dec(3)
            + " | rounds " + this.read[key].map(|round| round.frame.mean_ms));
    }
    checks.push(t_true(this.typical("egui", "panel sandbox_joint_state", "count") > 0, "the egui table was drawn while it was measured"));
    checks.push(t_true(added["html live"] <= HTML_PANEL_LIMIT, "a live HTML table adds at most " + HTML_PANEL_LIMIT + " ms to a frame: " + added["html live"]));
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
