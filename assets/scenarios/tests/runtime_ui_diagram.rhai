// Runtime UI diagram, as one windowed editor scene test.
//
// The Twin around this scene ships one panel with a node-and-wire diagram and
// no Rust code: two data sources, three kinds of node with an HTML template,
// vector icons and a small plot, and context menus. This scenario owns the
// rows, as a Twin does: it publishes them and answers every edit. With the
// real pointer and keyboard the test selects, drags, connects, bends, sizes,
// deletes, opens both context menus, zooms and pans. Negative cases: a move or a
// size the owner refuses goes back, and a row of an unknown kind raises `value-dropped` while the rest
// of the diagram stays. Screenshots are saved under target/scene-tests/.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 3000;
const SURFACE = "cooling";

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

fn check(passed, text) { this.checks.push(t_true(passed, text)); }

fn next(stage) { this.stage = stage; this.since = this.waited; this.sent = 0; }

fn part(key, kind, name, value, x, y) {
    #{ far_color: "#445566", key: key, kind: kind, name: name, value: value, x: x.to_string(), y: y.to_string() }
}

fn pointer(at) { cmd("InjectWindowInput", #{ event: #{ PointerMove: #{ x: at[0], y: at[1] } } }); }

fn button(name, state, at) {
    cmd("InjectWindowInput", #{ event: #{ PointerButton: #{ button: name, state: state, x: at[0], y: at[1] } } });
}

fn key(input) {
    cmd("InjectWindowInput", #{ event: #{ Key: #{ key: input, state: "Pressed" } } });
    cmd("InjectWindowInput", #{ event: #{ Key: #{ key: input, state: "Released" } } });
}

// Drag from one point to another, one step every four answers. Returns true
// once the button is released.
fn dragged(name, from, to) {
    if this.waited < this.since + this.sent * 4 { return false; }
    let step = this.sent;
    this.sent += 1;
    if step == 0 { pointer(from); return false; }
    if step == 1 { button(name, "Pressed", from); return false; }
    if step <= 7 {
        let part = (step - 1).to_float() / 6.0;
        pointer([from[0] + (to[0] - from[0]) * part, from[1] + (to[1] - from[1]) * part]);
        return false;
    }
    if step == 8 { button(name, "Released", to); return false; }
    true
}

fn clicked(name, at) { this.dragged(name, at, at) }

fn dropped() {
    for finding in query("GetDiagnostics", #{scope: "runtime"}).diagnostics {
        if finding.source == "runtime-ui" && finding.code == "runtime-ui-value-dropped" { return finding; }
    }
    ()
}

fn near(a, b, reach) { (a - b).abs() <= reach }

fn text_of(view, node, text) {
    for shown in view.texts { if shown.node == node && shown.text == text { return shown; } }
    ()
}

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.stage = "title";
    this.since = 0;
    this.sent = 0;
    this.edits = [];
    this.selections = [];
    this.chosen = [];
    this.opened = [];
    this.done = false;
    this.view = ();
    this.kept = ();
    this.parts = [
        part("tank", "tank", "Tank", "12 l", 0.0, 0.0),
        part("pump", "pump", "Pump", "40 %", 260.0, 60.0),
        part("spare", "pump", "Spare", "off", 260.0, 220.0),
        part("speed", "plot", "Drop speed", "", 520.0, 0.0)
    ];
    this.pipes = [
        #{ key: "supply", from: "tank.out", to: "pump.in", color: "accent" },
        #{ key: "return", from: "pump.out", to: "speed.in" }
    ];
}

fn on_event(me, evt, ctx) {
    if evt.name != "runtime.ui.action" { return; }
    let parameters = evt.value.parameters;
    if evt.value.action == "cooling.edit" { this.edits.push(parameters); }
    if evt.value.action == "cooling.select" { this.selections.push(parameters); }
    if evt.value.action == "cooling.menu" { this.chosen.push(parameters); }
    if evt.value.action == "cooling.open" { this.opened.push(parameters); }
}

fn finish(failure) {
    if failure != "" { this.check(false, failure); }
    this.done = true;
    report_verdict(this.checks, "RUNTIME UI DIAGRAM", "RUNTIME_UI_DIAGRAM");
}

// Publish one source; true once it is accepted.
fn publish(source, rows) {
    let answer = this.ask("publish " + source, "SetRuntimeUiDataSource", #{ namespace: SURFACE, source: source, items: rows });
    if answer == () { return false; }
    if answer.ok != true { this.finish("publishing " + source + " failed: " + answer); return false; }
    true
}

fn shoot(name) {
    let shot = this.ask(name, "CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/runtime_ui_diagram_" + name + ".png" });
    if shot == () { return false; }
    this.check(shot.ok == true, "screenshot saved: " + shot);
    true
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.waited > TIMEOUT_ANSWERS {
        this.finish("timed out in stage " + this.stage + "; edits " + this.edits + "; diagram " + this.view);
        return;
    }
    // Stages that publish or save through one window command.
    if this.stage == "title" {
        let titled = this.ask("title", "SetRuntimeUiValues", #{ namespace: SURFACE, values: #{ shown: #{ Text: "yes" } } });
        if titled != () && titled.ok == true { this.next("focus"); }
        return;
    }
    if this.stage == "focus" {
        let focused = this.ask("focus", "FocusPanel", #{ id: SURFACE });
        if focused != () { this.next("part menu"); }
        return;
    }
    if this.stage == "part menu" {
        if this.publish("part_commands", [#{ key: "drain", label: "Drain" }, #{ key: "rename", label: "Rename" }]) { this.next("canvas menu"); }
        return;
    }
    if this.stage == "canvas menu" {
        if this.publish("canvas_commands", [
            #{ key: "more", label: "Add", opens: "kinds" },
            #{ list: "kinds", key: "add", label: "Add a pump here" }
        ]) { this.next("parts"); }
        return;
    }
    if this.stage == "parts" {
        if this.publish("parts", this.parts) { this.next("pipes"); }
        return;
    }
    if this.stage == "pipes" {
        if this.publish("pipes", this.pipes) { this.next("filled"); }
        return;
    }
    if this.stage == "shot" {
        if this.shoot("open") { this.next("select"); }
        return;
    }
    if this.stage == "live" {
        if this.publish("parts", this.parts) { this.next("updated"); }
        return;
    }
    if this.stage == "confirm move" {
        if this.publish("parts", this.parts) { this.next("moved"); }
        return;
    }
    if this.stage == "refuse move" {
        if this.publish("parts", this.parts) { this.next("refused"); }
        return;
    }
    if this.stage == "confirm connect" {
        if this.publish("pipes", this.pipes) { this.next("connected"); }
        return;
    }
    if this.stage == "confirm delete" {
        if this.publish("pipes", this.pipes) { this.next("deleted"); }
        return;
    }
    if this.stage == "refuse size" {
        if this.publish("parts", this.parts) { this.next("size refused"); }
        return;
    }
    if this.stage == "confirm bend" {
        if this.publish("pipes", this.pipes) { this.next("bent"); }
        return;
    }
    if this.stage == "shot bent" {
        if this.shoot("bent") { this.edits = []; this.next("node menu"); }
        return;
    }
    if this.stage == "shot zoomed" {
        if this.shoot("zoomed") { this.next("pan"); }
        return;
    }
    if this.stage == "bad kind" {
        let rows = this.parts + [part("valve", "valve", "Valve", "", 0.0, 200.0)];
        if this.publish("parts", rows) { this.next("dropped"); }
        return;
    }
    if this.stage == "good kinds" {
        if this.publish("parts", this.parts) { this.next("withdrawn"); }
        return;
    }
    // Ports of one node, a wire at one of them, a link between two nodes and
    // the texts on both.
    if this.stage == "own ports" {
        let rows = [
            #{ key: "tank drain", node: "tank", port: "drain.valve", x: "150", y: "75", label: "drain", color: "output", shape: "diamond" },
            #{ key: "nobody", node: "absent", port: "in", x: "0", y: "0" }
        ];
        if this.publish("part_ports", rows) { this.next("own wires"); }
        return;
    }
    if this.stage == "own wires" {
        let rows = this.pipes + [
            #{ key: "drain", from: "tank.drain.valve", to: "spare.in", color: "signal", arrow: "true" },
            #{ key: "watches", from: "pump", to: "tank", label: "2 reads" }
        ];
        if this.publish("pipes", rows) { this.next("texts"); }
        return;
    }
    if this.stage == "texts" {
        if this.publish("pipe_values", [
            #{ key: "drain", text: "3 l/min", active: "true", flow: "forward" },
            #{ key: "supply", flow: "back" }
        ]) { this.next("shown"); }
        return;
    }
    if this.stage == "shot ports" {
        if this.shoot("ports") { this.next("open"); }
        return;
    }

    let listed = this.ask("diagrams", "InspectRuntimeUiDiagrams", #{ surface: SURFACE });
    if listed == () { return; }
    let view = if listed.ok == true && listed.data.diagrams.len() == 1 { listed.data.diagrams[0] } else { () };
    this.view = view;
    if view == () { return; }
    let nodes = view.nodes;

    if this.stage == "filled" {
        if nodes.len() != 4 || view.wires.len() != 2 || text_of(view, "pump", "40 %") == () || this.waited < this.since + 90 { return; }
        this.check(dropped() == (), "every row is shown: " + dropped());
        this.check(text_of(view, "speed", "Speed") != (), "the plot inside the node shows its legend: " + view.texts);
        this.next("shot");
        return;
    }
    if this.stage == "select" {
        if !this.clicked("Primary", nodes.pump.center) || this.selections.is_empty() { return; }
        this.check(view.selected_nodes == ["pump"] && this.selections[0].nodes == ["pump"] && this.selections[0].diagram == "cooling",
            "a click selects the pump and reports it: " + this.selections);
        this.check(this.edits.is_empty(), "a click edits nothing: " + this.edits);
        this.parts[1].value = "55 %";
        this.next("live");
        return;
    }
    if this.stage == "updated" {
        if text_of(view, "pump", "55 %") == () { return; }
        this.check(text_of(view, "pump", "40 %") == (), "a published value replaces the old one in the node");
        this.check(view.selected_nodes == ["pump"], "a publication keeps the selection");
        this.kept = [nodes.pump.center, view.zoom];
        this.next("move");
        return;
    }
    if this.stage == "move" {
        let from = this.kept[0];
        if !this.dragged("Primary", from, [from[0] + 60.0, from[1] - 45.0]) || this.edits.is_empty() { return; }
        let edit = this.edits[0];
        let x = 260.0 + 60.0 / this.kept[1];
        let y = 60.0 - 45.0 / this.kept[1];
        this.check(edit.edit == "move" && edit.nodes.len() == 1 && edit.nodes[0].key == "pump", "a drag reports one moved node: " + edit);
        this.check(near(edit.nodes[0].x, x, 3.0) && near(edit.nodes[0].y, y, 3.0), "it moved as far as the pointer: " + edit.nodes[0] + ", expected " + x + ", " + y);
        this.parts[1].x = edit.nodes[0].x.to_string();
        this.parts[1].y = edit.nodes[0].y.to_string();
        this.next("confirm move");
        return;
    }
    if this.stage == "moved" {
        if this.waited < this.since + 20 { return; }
        this.check(near(nodes.pump.x, this.edits[0].nodes[0].x, 0.01), "the confirmed node stays where it was dropped: " + nodes.pump);
        this.edits = [];
        this.kept = nodes.tank;
        this.next("move tank");
        return;
    }
    // Negative case: the owner refuses the move by publishing its rows again.
    if this.stage == "move tank" {
        let from = this.kept.center;
        if !this.dragged("Primary", from, [from[0], from[1] + 70.0]) || this.edits.is_empty() { return; }
        this.check(nodes.tank.y > 20.0, "a move shows before it is answered: " + nodes.tank);
        this.next("refuse move");
        return;
    }
    if this.stage == "refused" {
        if this.waited < this.since + 20 { return; }
        this.check(near(nodes.tank.y, 0.0, 0.01), "a refused move goes back: " + nodes.tank);
        this.edits = [];
        this.next("connect");
        return;
    }
    if this.stage == "connect" {
        if !this.dragged("Primary", nodes.tank.ports.out, nodes.spare.ports["in"]) || this.edits.is_empty() { return; }
        let edit = this.edits[0];
        this.check(edit.edit == "connect" && edit.from == "tank.out" && edit.to == "spare.in", "a drag between ports reports a connection: " + edit);
        this.check(view.wires.len() == 2, "the owner adds the wire, not the diagram");
        this.pipes.push(#{ key: "bypass", from: edit.from, to: edit.to, color: "caution" });
        this.edits = [];
        this.next("confirm connect");
        return;
    }
    if this.stage == "connected" {
        if view.wires.len() != 3 || this.waited < this.since + 10 { return; }
        this.next("pick wire");
        return;
    }
    if this.stage == "pick wire" {
        if !this.clicked("Primary", view.wires.bypass) { return; }
        if view.selected_wires != ["bypass"] && this.waited < this.since + 120 { return; }
        this.check(view.selected_wires == ["bypass"] && view.selected_nodes.is_empty(), "a click on a wire selects it: " + view.selected_wires);
        key("Delete");
        this.next("delete");
        return;
    }
    if this.stage == "delete" {
        if this.edits.is_empty() { return; }
        let edit = this.edits[0];
        this.check(edit.edit == "delete" && edit.wires == ["bypass"] && edit.nodes.is_empty(), "Delete reports the selected wire: " + edit);
        this.pipes.pop();
        this.next("confirm delete");
        return;
    }
    if this.stage == "deleted" {
        if this.waited < this.since + 20 { return; }
        this.check(view.wires.len() == 2, "the deleted wire is gone: " + view.wires);
        this.edits = [];
        this.next("size");
        return;
    }
    if this.stage == "size" {
        let plot = nodes.speed;
        if this.sent == 0 {
            this.kept = [plot.center[0] + plot.width / 2.0 * view.zoom, plot.center[1] + plot.height / 2.0 * view.zoom];
        }
        let from = this.kept;
        if !this.dragged("Primary", from, [from[0] - 40.0, from[1] - 30.0]) || this.edits.is_empty() { return; }
        let edit = this.edits[0];
        this.check(edit.edit == "resize" && edit.node == "speed" && near(edit.width, 260.0 - 40.0 / view.zoom, 3.0)
            && near(edit.height, 160.0 - 30.0 / view.zoom, 3.0), "a drag of the corner reports a size: " + edit);
        this.check(plot.width < 250.0, "the size shows before it is answered: " + plot);
        this.next("refuse size");
        return;
    }
    if this.stage == "size refused" {
        if this.waited < this.since + 20 { return; }
        this.check(near(nodes.speed.width, 260.0, 0.01), "a refused size goes back: " + nodes.speed);
        this.edits = [];
        this.kept = view.wires["return"];
        this.next("bend");
        return;
    }
    if this.stage == "bend" {
        // A piece of a wire only slides to its side, so drag along both axes.
        let from = this.kept;
        if !this.dragged("Primary", from, [from[0] + 25.0, from[1] + 25.0]) || this.edits.is_empty() { return; }
        let edit = this.edits[0];
        this.check(edit.edit == "bend" && edit.wire == "return" && edit.points.len() >= 2, "a drag of a wire reports its bends: " + edit);
        let places = [];
        for at in edit.points { places.push(at.x.to_string() + "," + at.y.to_string()); }
        let pipe = this.pipes[1];
        pipe.points = "";
        for place in places { pipe.points += if pipe.points == "" { place } else { " " + place }; }
        pipe.width = "1.5";
        pipe.color = "#d08020";
        this.pipes[1] = pipe;
        this.kept = view.wires["return"];
        this.next("confirm bend");
        return;
    }
    if this.stage == "bent" {
        if this.waited < this.since + 20 { return; }
        let at = view.wires["return"];
        this.check(near(at[0], this.kept[0], 1.0) && near(at[1], this.kept[1], 1.0), "the confirmed wire stays as it was bent: " + this.kept + " to " + at);
        this.check(view.wires.len() == 2 && dropped() == (), "its row is accepted: " + dropped());
        this.next("shot bent");
        return;
    }
    if this.stage == "node menu" {
        if !this.clicked("Secondary", nodes.spare.center) || this.waited < this.since + 60 { return; }
        this.check(view.selected_nodes == ["spare"], "a right click selects the node under it: " + view.selected_nodes);
        key("ArrowDown");
        this.next("choose");
        return;
    }
    if this.stage == "choose" {
        if this.waited < this.since + 15 { return; }
        if this.sent == 0 { key("Enter"); this.sent = 1; }
        if this.chosen.is_empty() { return; }
        let choice = this.chosen[0];
        this.check(choice.key == "rename" && choice.node == "spare" && choice.diagram == "cooling",
            "the node's menu reports the item and the node: " + choice);
        this.chosen = [];
        this.next("empty menu");
        return;
    }
    if this.stage == "empty menu" {
        let at = [nodes.tank.center[0], nodes.spare.center[1]];
        if !this.clicked("Secondary", at) || this.waited < this.since + 60 { return; }
        key("Enter");
        this.next("place");
        return;
    }
    if this.stage == "place" {
        // "Add" leads to a list with "Back" and the pump.
        if this.sent < 2 {
            if this.waited < this.since + 20 { return; }
            key(if this.sent == 0 { "ArrowDown" } else { "Enter" });
            this.sent += 1;
            this.since = this.waited;
            return;
        }
        if this.chosen.is_empty() { return; }
        let choice = this.chosen[0];
        this.check(choice.key == "add" && !("node" in choice) && near(parse_float(choice.y), 265.0, 5.0),
            "a row of a list in the canvas menu reports the place: " + choice);
        this.kept = view.zoom;
        this.next("zoom");
        return;
    }
    if this.stage == "zoom" {
        if this.sent == 0 { pointer(nodes.pump.center); this.sent = 1; return; }
        if this.sent <= 6 {
            cmd("InjectWindowInput", #{ event: #{ Scroll: #{ x: 0.0, y: 1.0 } } });
            this.sent += 1;
            this.since = this.waited;
            return;
        }
        if this.waited < this.since + 60 { return; }
        this.check(view.zoom > this.kept * 1.8, "the wheel zooms in: " + this.kept + " to " + view.zoom);
        let text = text_of(view, "pump", "55 %");
        this.check(text != () && text.scale == 1.0 && near(text.font_px, 18.0 * view.zoom, 1.0),
            "text is drawn at its size on screen: " + text);
        this.next("shot zoomed");
        return;
    }
    if this.stage == "pan" {
        if this.sent == 0 { this.kept = nodes.pump.center; }
        let from = this.kept;
        if !this.dragged("Secondary", from, [from[0] - 80.0, from[1] + 30.0]) || this.waited < this.since + 90 { return; }
        this.check(near(nodes.pump.center[0], from[0] - 80.0, 4.0) && near(nodes.pump.center[1], from[1] + 30.0, 4.0),
            "a right drag moves the view: " + from + " to " + nodes.pump.center);
        this.check(this.chosen.len() == 1, "and opens no menu");
        this.next("bad kind");
        return;
    }
    if this.stage == "dropped" {
        if dropped() == () && this.waited < this.since + 120 { return; }
        let finding = dropped();
        this.check(finding != () && finding.message.contains("`valve`"), "a node of an unknown kind is named: " + finding);
        this.check(nodes.len() == 4, "the other nodes stay: " + nodes.len());
        this.next("good kinds");
        return;
    }
    if this.stage == "withdrawn" {
        if this.waited < this.since + 30 { return; }
        this.check(dropped() == (), "a good publication withdraws the finding: " + dropped());
        this.next("own ports");
        return;
    }
    if this.stage == "shown" {
        if view.labels.len() < 2 || view.wires.len() != 3 || this.waited < this.since + 20 { return; }
        this.check("drain.valve" in nodes.tank.ports, "a node has a port of its own: " + nodes.tank.ports);
        this.check(view.links == ["watches"], "a wire between two nodes is a link: " + view.links);
        this.check(view.labels.drain == "3 l/min" && view.labels.watches == "2 reads", "wires show their texts: " + view.labels);
        let finding = dropped();
        this.check(finding != () && finding.message.contains("`absent`"), "ports of an unknown node are named: " + finding);
        this.next("shot ports");
        return;
    }
    if this.stage == "open" {
        // The view is still zoomed in on the pump.
        let at = nodes.pump.center;
        if this.waited < this.since + 20 { return; }
        if this.sent == 0 {
            pointer(at);
            for click in 0..2 { button("Primary", "Pressed", at); button("Primary", "Released", at); }
            this.sent = 1;
        }
        if this.opened.is_empty() { return; }
        this.check(this.opened.len() == 1 && this.opened[0].node == "pump", "a double click opens the node: " + this.opened);
        this.next("far");
        return;
    }
    if this.stage == "far" || this.stage == "back" {
        // Only the pump's kind names a plain colour for when it is unreadable.
        let far = this.stage == "far";
        if this.sent < 40 {
            cmd("InjectWindowInput", #{ event: #{ Scroll: #{ x: 0.0, y: if far { -1.0 } else { 1.0 } } } });
            this.sent += 1;
            this.since = this.waited;
            return;
        }
        if this.waited < this.since + 60 { return; }
        let pump = text_of(view, "pump", "55 %") != ();
        if far {
            this.check(view.zoom < 0.2 && !pump && "pump" in nodes, "zoomed out far, the pump is a plain box: " + view.zoom);
            this.check(view.texts.some(|shown| shown.node == "tank"), "and the tank keeps its HTML: " + view.texts);
            this.next("back");
            return;
        }
        this.check(view.zoom > 1.0 && pump, "zoomed in again, the pump has its HTML: " + view.zoom);
        this.finish("");
    }
}
