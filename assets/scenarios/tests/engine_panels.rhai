// The engine's own HTML dock panels, as one windowed editor scene test.
//
// Joint State, Command Deck, Environment, Console, Diagnostics, Change history,
// Modelica Workspace, Welcome, Component Library, Component Properties, Model State
// and Experiments ship as HTML, CSS and `runtime_ui` actions over data their
// domain crates publish. The test reads
// what each panel shows and presses its buttons with the real pointer: the
// empty state without a selection, a rover's joints, requesting and releasing
// its control, the findings of a new Modelica model, the jump from a finding
// to the source, and clearing both logs. In Environment it types a light value,
// stops and rewinds the animation, arms the terrain diagnostic and changes the
// obstacle field; each value read back is the engine's, not the typed one. The
// rover's long Inspector list builds only the rows near the view; the test reveals
// a row at each end.
// Negative cases: an unusable obstacle setting is refused, a part without joints
// or inputs offers no control request, an unknown row is not revealed, and a finding that does not exist is
// rejected. Screenshots are saved under target/scene-tests/.
// A window command also announces its outcome with the `command_settled`
// event: a focused panel as applied, and as negative cases an unknown row and a
// screenshot path outside the output root, each with the window's reason.
const TEST_KIND = "editor";

const JOINTS = "sandbox_joint_state";
const DECK = "command_deck";
const CONSOLE = "modelica_console";
const DIAGNOSTICS = "modelica_diagnostics";
const PAGES = "settings";
const HISTORY = "modelica_journal";
const WORKSPACE = "modelica_workspace";
const WELCOME = "modelica_welcome";
const COMPONENTS = "modelica_component_palette";
const PROPERTIES = "modelica_diagram_inspector";
const STATE = "modelica_inspector";
const EXPERIMENTS = "modelica_experiments";
// The sheet of the Graphs tab, which is plot 1, and the window of a plot's options.
const GRAPHS = "plots-1";
const PLOT_OPTIONS = "plot_options";
const DOCUMENTATION = "modelica_documentation";
const ICON = "modelica_icon";
const TAB_MENU = "workbench_tab_menu";
const SETTINGS = "modelica_settings";
const DIAGRAM = "modelica_diagram";
const CODE = "modelica_code";
const CODE_TEXT = "modelica-code-text";
const SOURCE = "source_editor";
const REPL = "rhai_repl";
const SMALL = "model Small \"decays\"\n  parameter Real a = 1 \"rate\";\n  Real x \"level\";\nequation\n  der(x) = -a * x;\nend Small;\n";
const ENVIRONMENT = "sandbox_environment";
const INSPECTOR = "sandbox_inspector";
const ROVER = "/PhysicalRoverControls/SkidPhysical";
const PART = "/PhysicalRoverControls/Ground";
// Answers of the window, not ticks.
const TIMEOUT_ANSWERS = 400;
const PAGE = `model Page "A documented model"
  Real x(start = 1);
equation
  der(x) = -x;
  annotation(Documentation(info = "<html>
<p><a href='modelica://LunCo.Mobility.RoverDrivetrain'>Open the rover drivetrain</a></p>
<p>Heat flows by <b>Fourier's law</b> &amp; more.</p>
<ul><li>one<ol><li>deep</li></ol></li></ul>
<table><tr><th>name</th><th>unit</th></tr><tr><td>G</td><td>W/K</td></tr></table>
<pre>der(x) = -x;</pre>
<p><img src='modelica://LunCo/no_such_picture.png'/></p>
</html>", revisions = "<html><p>First version</p></html>"),
    Icon(graphics = {
      Rectangle(extent = {{-100, -100}, {100, 100}}, lineColor = {0, 0, 200}),
      Text(extent = {{-90, 40}, {90, 90}}, textString = "%name"),
      Bitmap(extent = {{-40, -60}, {40, 20}}, fileName = "modelica://LunCo/no_such_icon.png")}));
end Page;`;

// Two parts on a wire and one beside them. Places are the middles of the parts.
const LOOP = `model Loop "Parts in a row"
  connector Pin Real v; flow Real i;
    annotation(Icon(graphics = {Rectangle(extent = {{-100, -100}, {100, 100}}, fillColor = {0, 0, 255}, fillPattern = FillPattern.Solid)}));
  end Pin;
  model Part
    Pin a annotation(Placement(transformation(extent = {{-110, -10}, {-90, 10}})));
    Pin b annotation(Placement(transformation(extent = {{90, -10}, {110, 10}})));
  equation
    a.i + b.i = 0;
    a.v = b.v;
    annotation(Icon(graphics = {Rectangle(extent = {{-90, -60}, {90, 60}}), Text(extent = {{-80, -30}, {80, 30}}, textString = "%name")}));
  end Part;
  Part first annotation(Placement(transformation(extent = {{-80, -10}, {-60, 10}})));
  Part second annotation(Placement(transformation(extent = {{-10, -10}, {10, 10}})));
  Part third annotation(Placement(transformation(extent = {{60, -10}, {80, 10}})));
equation
  connect(first.b, second.a) annotation(Line(points = {{-60, 0}, {-10, 0}}, color = {0, 0, 255}));
  annotation(Diagram(graphics = {Text(extent = {{-40, 40}, {40, 60}}, textString = "A loop")}));
end Loop;`;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "GetDocumentSource", "ReadExposures", "InspectWorkbench"], required_inputs: [] }
}

fn act(name, params) {
    wait_until(|m| {
        let result = this.window_command("act", name, params);
        if result == () { return false; }
        if result.ok != true { throw name + " failed: " + result; }
        true
    })
}

// A command that must be refused.
fn refused(name, params, reason) {
    wait_until(|m| {
        let result = this.window_command("refused", name, params);
        if result == () { return false; }
        this.checks.push(t_true(result.ok != true && result.to_string().contains(reason), name + " " + params + " is refused: " + result));
        true
    })
}

fn on_start(me, ctx) {
    this.settled = ();
    subscribe("command_settled");
}

// The window answers once per step of the simulation, and a step at the
// runner's 64x runs many ticks. At real time the answers come at frame rate.
fn on_tick(me, ctx) {
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); }
}

// Keep the outcome event of the command `settles` waits for.
fn on_event(me, evt, ctx) {
    if evt.name == "command_settled" && "awaited" in this && evt.value.id == this.awaited { this.settled = evt.value; }
}

// Send a window command once and wait for the event that announces its
// outcome. An empty `reason` expects success; another one a refusal that
// carries it, in the event and in `command_result`.
fn settles(name, params, reason) {
    seq([
        once(|m| {
            this.settled = ();
            this.answers = 0;
            let issued = cmd(name, params);
            this.awaited = issued.id;
            this.checks.push(t_true(issued.status == "pending", name + " answers on a later update: " + issued));
        }),
        wait_until(|m| {
            if this.settled != () { return true; }
            if this.window_query("pause", "ReadExposures", #{ surface: "engine-health" }) != () { this.answers += 1; }
            this.answers >= TIMEOUT_ANSWERS
        }),
        once(|m| {
            let event = this.settled;
            let result = command_result(this.awaited);
            let expected = if event == () { false }
                else if reason == "" { event.ok == true && event.status == "applied" && result.ok == true }
                else { event.ok == false && event.error.contains(reason) && result.ok != true && result.error.contains(reason) };
            let ok = expected && event.command == name && event.status == result.status;
            this.checks.push(t_true(ok, name + " " + params + " announces its outcome: " + event + ", read back as " + result));
        }),
    ])
}

// Wait until the panel shows every text and none of the others.
fn shows(surface, texts, hidden, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            let seen = if view.ok == true { view.data.nodes.filter(|node| node.visible).map(|node| node.text) } else { [] };
            let ok = texts.all(|text| seen.contains(text)) && !hidden.some(|text| seen.contains(text));
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + seen }));
            true
        }),
    ])
}

// Wait until a notification that contains `text` is on the screen.
fn noticed(text, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: "notifications" });
            if view == () { return false; }
            this.answers += 1;
            let seen = if view.ok == true { view.data.nodes.filter(|node| node.visible).map(|node| node.text) } else { [] };
            let ok = seen.some(|shown| shown.contains(text));
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + seen }));
            true
        }),
    ])
}

// Wait until the simulation's document of the created model holds `part`.
fn document(part) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let source = query("GetDocumentSource", #{ doc_id: this.doc });
            this.answers += 1;
            let ok = source.source.contains(part);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, "the document has " + part));
            true
        }),
    ])
}

// Wait until `accept` holds for the text that the `<code>` element `id` shows.
fn code(surface, id, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("code", "InspectRuntimeUiCode", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            let shown = if view.ok == true { view.data.editors.filter(|editor| editor.id == id) } else { [] };
            let ok = shown.len() == 1 && accept.call(shown[0]);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + shown }));
            true
        }),
    ])
}

// Wait until `accept` holds for the panel's table.
fn table(surface, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("table", "InspectRuntimeUiTables", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            let shown = if view.ok == true && view.data.tables.len() == 1 { view.data.tables[0] } else { () };
            let ok = shown != () && accept.call(shown);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.shown = shown;
            this.checks.push(t_true(ok, what + ": " + shown));
            true
        }),
    ])
}

// Reveal the Inspector row whose key ends in `name`, and wait until its input
// `label` lies within the panel. It must not be built before.
fn reveals(name, label) {
    seq([
        wait_until(|m| {
            let form = this.window_command("keys", "InspectRuntimeUiForm", #{ form_id: INSPECTOR });
            if form == () || form.ok != true { return false; }
            for key in form.data.fields.keys() {
                if key.ends_with(name) { this.row_key = key; }
            }
            "row_key" in this && this.row_key.ends_with(name)
        }),
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("far", "InspectRuntimeUiNodes", #{ surface: INSPECTOR });
            if view == () || view.ok != true { return false; }
            this.answers += 1;
            let built = view.data.nodes.some(|node| node.label == label);
            if built && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(!built, "the row " + label + " is out of view and not built"));
            true
        }),
        wait_until(|m| {
            let revealed = this.window_command("reveal", "RevealRuntimeUiRow", #{ surface: INSPECTOR, source: "rows", key: this.row_key });
            if revealed == () { return false; }
            this.checks.push(t_true(revealed.ok == true, label + " is revealed: " + revealed));
            true
        }),
        // The rows around it are built and the view settles.
        answers(60),
        wait_until(|m| {
            let view = this.window_command("near", "InspectRuntimeUiNodes", #{ surface: INSPECTOR });
            if view == () || view.ok != true { return false; }
            let window = view.data.window;
            let shown = view.data.nodes.filter(|node| node.role == "input" && node.label == label && node.visible);
            let ok = shown.len() == 1 && shown[0].rect[1] >= 60.0 && shown[0].rect[1] + shown[0].rect[3] <= window[1];
            this.checks.push(t_true(ok, "and " + label + " is in view: " + shown));
            true
        }),
    ])
}

// Press the button of the panel whose label contains `part`, once there is one.
fn press_part(surface, part) {
    seq([
        once(|m| { this.answers = 0; this.label = (); }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            if view.ok == true {
                for node in view.data.nodes {
                    if node.visible && node.role == "button" && node.label.contains(part) { this.label = node.label; }
                }
            }
            if this.label == () && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(this.label != (), surface + " has a button with " + part));
            true
        }),
        wait_until(|m| {
            if this.label == () { return true; }
            let result = this.window_command("act", "PressRuntimeUiNode", #{ surface: surface, label: this.label });
            if result == () { return false; }
            this.checks.push(t_true(result.ok == true, "pressed " + this.label));
            true
        }),
        delivered(),
    ])
}

// Wait until the panel's own form shows `value` in a row.
fn row_reads(panel, row, value) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let form = this.window_command("form", "InspectRuntimeUiForm", #{ form_id: panel });
            if form == () { return false; }
            let shown = ();
            if form.ok == true {
                for key in form.data.fields.keys() { if key.ends_with(row) { shown = form.data.fields[key].to_string(); } }
            }
            this.answers += 1;
            if shown != value && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(shown == value, panel + " shows " + value + " in " + row + ": " + shown));
            true
        }),
    ])
}

// Set the property row whose key ends with `row`, or holds it when `row` ends
// with a dash; a `reason` expects a refusal.
fn set_row(panel, row, value, reason) {
    seq([
        once(|m| { this.answers = 0; this.key = (); }),
        wait_until(|m| {
            let form = this.window_command("form", "InspectRuntimeUiForm", #{ form_id: panel });
            if form == () { return false; }
            if form.ok == true {
                for key in form.data.fields.keys() { if key.ends_with(row) || (row.ends_with("-") && key.contains(row)) { this.key = key; } }
            }
            this.answers += 1;
            if this.key == () && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(this.key != (), panel + " shows " + row));
            true
        }),
        wait_until(|m| {
            if this.key == () { return true; }
            let result = this.window_command("act", "EditPropertyRow", #{ panel: panel, row: this.key, value: value });
            if result == () { return false; }
            let ok = if reason == "" { result.ok == true } else { result.ok != true && result.to_string().contains(reason) };
            this.checks.push(t_true(ok, row + " set to " + value + ": " + result));
            true
        }),
    ])
}

// Wait until `accept` holds for the chart of the Graphs tab.
fn graph(accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("charts", "InspectRuntimeUiCharts", #{ surface: GRAPHS });
            if view == () { return false; }
            this.answers += 1;
            let chart = if view.ok == true && !view.data.charts.is_empty() { view.data.charts[0] } else { () };
            let ok = chart != () && accept.call(chart);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + chart }));
            true
        }),
    ])
}

// The curves of finished runs in a chart: their legend names the run.
fn run_curves(chart) { chart.series.filter(|series| series.label.contains(" · ")) }

// Click with the right button on the row of tabs above the shown model, this far
// to the right of its page's edge.
fn right_click_tab(right) {
    seq([
        wait_until(|m| {
            let bench = this.window_query("landmarks", "InspectWorkbench", #{});
            if bench == () || !("model_view.view_toggles" in bench.landmarks) { return false; }
            let views = bench.landmarks["model_view.view_toggles"];
            this.tab_at = #{ x: views[0] + right, y: views[1] - 22.0 };
            true
        }),
        // A press that lasts is no click.
        wait_until(|m| this.window_command("point", "InjectWindowInput", #{ event: #{ PointerMove: this.tab_at } }) != ()),
        answers(4),
        wait_until(|m| this.window_command("press", "InjectWindowInput", #{ event: this.tab_button("Pressed") }) != ()),
        wait_until(|m| this.window_command("release", "InjectWindowInput", #{ event: this.tab_button("Released") }) != ()),
    ])
}
fn tab_button(state) { #{ PointerButton: #{ x: this.tab_at.x, y: this.tab_at.y, button: "Secondary", state: state } } }

// Wait until a control of a surface satisfies `accept`.
fn control_is(surface, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("control", "InspectRuntimeUiNodes", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            let nodes = if view.ok == true { view.data.nodes } else { [] };
            let ok = nodes.some(|node| accept.call(node));
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            let seen = "";
            if !ok { seen = ": " + nodes; }
            this.checks.push(t_true(ok, what + seen));
            true
        }),
    ])
}
// Pin the tab whose menu is open, or unpin it, whichever is offered.
fn press_pin() {
    seq([
        wait_until(|m| {
            let view = this.window_command("pins", "InspectRuntimeUiNodes", #{ surface: TAB_MENU });
            if view == () || view.ok != true { return false; }
            let pins = view.data.nodes.filter(|node| node.label == "Pin tab" || node.label == "Unpin");
            if pins.is_empty() { return false; }
            this.pin = pins[0].label;
            true
        }),
        wait_until(|m| this.window_command("pin", "PressRuntimeUiNode", #{ surface: TAB_MENU, label: this.pin }) != ()),
        delivered(),
    ])
}

// Wait until the open menu offers the opposite of what was pressed.
fn pin_changed(what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("pins", "InspectRuntimeUiNodes", #{ surface: TAB_MENU });
            if view == () { return false; }
            this.answers += 1;
            let next = if this.pin == "Unpin" { "Pin tab" } else { "Unpin" };
            let labels = if view.ok == true { view.data.nodes.map(|node| node.label) } else { [] };
            let ok = labels.contains(next);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what));
            true
        }),
    ])
}
fn checked(surface, id, on, what) { control_is(surface, |node| node.id == id && node.text == on.to_string(), what) }
fn field(surface, label, text, what) { control_is(surface, |node| node.label == label && node.text == text, what) }

// Wait until a panel is not drawn any more.
fn gone(panel, what) {
    seq([
        answers(20),
        wait_until(|m| {
            let bench = this.window_query("gone", "InspectWorkbench", #{});
            if bench == () { return false; }
            let shown = bench.rendered_panels.some(|shown| shown.id == panel);
            this.checks.push(t_true(!shown, what));
            true
        }),
    ])
}

// Each model tab has a toolbar of its own. Keep the one of the tab called `title`.
fn use_toolbar(title) {
    wait_until(|m| {
        let bench = this.window_query("bench", "InspectWorkbench", #{});
        if bench == () { return false; }
        for tab in bench.docked_instance_tabs {
            if tab.title.contains(title) && tab.kind == "modelica_model_view" { this.bar = "modelica_toolbar-" + tab.instance; return true; }
        }
        false
    })
}

// Wait until `accept` holds for the visible elements of that toolbar, by id.
fn toolbar(accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("bar", "InspectRuntimeUiNodes", #{ surface: this.bar });
            if view == () { return false; }
            this.answers += 1;
            let shown = #{};
            if view.ok == true { for node in view.data.nodes { if node.visible && node.id != "" && node.id != () { shown[node.id] = node; } } }
            let ok = accept.call(shown);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + this.bar + " " + shown.keys() }));
            true
        }),
    ])
}

fn press_tool(id) {
    seq([
        wait_until(|m| {
            let result = this.window_command("tool", "PressRuntimeUiNode", #{ surface: this.bar, id: id });
            if result == () { return false; }
            if result.ok != true { throw "press " + id + " failed: " + result; }
            true
        }),
        delivered(),
    ])
}

// A press is answered once it is queued. The window then takes its four input
// events, one in each frame, and a panel that is covered before the last one
// never sees the click.
fn delivered() { answers(5) }

fn press(surface, label) { seq([act("PressRuntimeUiNode", #{ surface: surface, label: label }), delivered()]) }
fn select(path) { act("SelectEntities", #{ entity_ids: [find_path(path)], gizmo: false }) }
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/engine_panels_" + name + ".png" }) }

// Wait until `accept` holds for the Environment form's values.
fn environment(accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let form = this.window_command("form", "InspectRuntimeUiForm", #{ form_id: ENVIRONMENT });
            if form == () { return false; }
            this.answers += 1;
            let values = if form.ok == true { form.data.fields } else { () };
            let ok = values != () && accept.call(values);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + ": " + values));
            true
        }),
    ])
}

// Wait until the icon of a model tab shows exactly these texts.
fn icon_shows(texts, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("icon", "InspectRuntimeUiDiagrams", #{ surface: ICON });
            if view == () { return false; }
            this.answers += 1;
            let seen = if view.ok == true && view.data.diagrams.len() == 1 { view.data.diagrams[0].texts.map(|shown| shown.text) } else { () };
            let ok = seen != () && seen.len() == texts.len() && texts.all(|text| seen.contains(text));
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + ": " + seen));
            true
        }),
    ])
}

// Wait until the diagram of the model tab satisfies `accept`.
fn diagram(accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("diagram", "InspectRuntimeUiDiagrams", #{ surface: DIAGRAM });
            if view == () { return false; }
            this.answers += 1;
            let shown = ();
            if view.ok == true {
                for each in view.data.diagrams { if each.diagram == DIAGRAM { shown = each; } }
            }
            let ok = shown != () && accept.call(shown);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            if ok { this.view = shown; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + if shown == () { view } else { shown } }));
            true
        }),
    ])
}

// Drag between two points of the diagram last shown.
fn drag(from, to) { gesture("Primary", from, to) }
fn gesture(button, from, to) {
    let steps = [
        once(|m| {
            this.drag_button = button;
            this.drag_from = from.call(this.view);
            this.drag_to = to.call(this.view);
        }),
        drag_step("move", 0.0),
        drag_step("Pressed", 0.0),
    ];
    for part in [0.25, 0.5, 0.75, 1.0] { steps.push(drag_step("move", part)); }
    steps.push(drag_step("Released", 1.0));
    seq(steps)
}
fn drag_step(action, part) {
    seq([
        wait_until(|m| this.window_command("drag", "InjectWindowInput", #{ event: this.drag_event(action, part) }) != ()),
        answers(6),
    ])
}
fn drag_event(action, part) {
    let from = this.drag_from;
    let to = this.drag_to;
    let at = #{ x: from[0] + (to[0] - from[0]) * part, y: from[1] + (to[1] - from[1]) * part };
    if action == "move" { return #{ PointerMove: at }; }
    at.button = this.drag_button;
    at.state = action;
    #{ PointerButton: at }
}

// Hold Control and press a key.
fn control(key) {
    seq([
        input(#{ Key: #{ key: "ControlLeft", state: "Pressed" } }),
        input(#{ Key: #{ key: key, state: "Pressed" } }),
        input(#{ Key: #{ key: key, state: "Released" } }),
        input(#{ Key: #{ key: "ControlLeft", state: "Released" } }),
    ])
}

fn near(a, b) { (a - b).abs() < 1.5 }

// Let the window answer `count` times. The simulated clock runs too fast to
// time the window by.
fn answers(count) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            if this.window_query("pause", "ReadExposures", #{ surface: "engine-health" }) != () { this.answers += 1; }
            this.answers >= count
        }),
    ])
}

fn input(event) { act("InjectWindowInput", #{ event: event }) }

// Scroll the panel until the control is near its middle.
fn bring(id) {
    seq([
        wait_until(|m| {
            let view = this.window_command("rows", "InspectRuntimeUiNodes", #{ surface: ENVIRONMENT });
            if view == () || view.ok != true { return false; }
            for node in view.data.nodes {
                if node.id == "environment" { this.panel = node.rect; }
                if node.id == id { this.row = node.rect; }
            }
            true
        }),
        wait_until(|m| {
            let at = #{ x: this.panel[0] + this.panel[2] / 2.0, y: this.panel[1] + this.panel[3] / 2.0 };
            this.window_command("point", "InjectWindowInput", #{ event: #{ PointerMove: at } }) != ()
        }),
        answers(5),
        wait_until(|m| {
            let lines = (this.panel[1] + this.panel[3] / 2.0 - this.row[1]) / 100.0;
            this.window_command("scroll", "InjectWindowInput", #{ event: #{ Scroll: #{ x: 0.0, y: lines } } }) != ()
        }),
        answers(20),
    ])
}

// Turn the wheel over a panel of rows, up for positive `lines`. Rows far out of
// view are not built.
fn scroll_rows(surface, lines) {
    seq([
        wait_until(|m| {
            let view = this.window_command("rows", "InspectRuntimeUiNodes", #{ surface: surface });
            if view == () || view.ok != true { return false; }
            for node in view.data.nodes { if ["property-panel", "documentation", "welcome"].contains(node.id) { this.panel = node.rect; } }
            true
        }),
        wait_until(|m| {
            let at = #{ x: this.panel[0] + this.panel[2] / 2.0, y: this.panel[1] + this.panel[3] / 2.0 };
            this.window_command("point", "InjectWindowInput", #{ event: #{ PointerMove: at } }) != ()
        }),
        answers(5),
        wait_until(|m| this.window_command("scroll", "InjectWindowInput", #{ event: #{ Scroll: #{ x: 0.0, y: lines } } }) != ()),
        answers(20),
    ])
}

// Click the first letters of a text, as a reader follows a link.
fn click_text(surface, text) {
    seq([
        once(|m| { this.row = (); }),
        wait_until(|m| {
            let view = this.window_command("rows", "InspectRuntimeUiNodes", #{ surface: surface });
            if view == () || view.ok != true { return false; }
            for node in view.data.nodes { if node.visible && node.text == text { this.row = node.rect; } }
            this.row != ()
        }),
        wait_until(|m| this.window_command("point", "InjectWindowInput", #{ event: #{ PointerMove: this.at_row() } }) != ()),
        answers(5),
        wait_until(|m| this.window_command("press", "InjectWindowInput", #{ event: #{ PointerButton: this.button_at_row("Pressed") } }) != ()),
        answers(2),
        wait_until(|m| this.window_command("release", "InjectWindowInput", #{ event: #{ PointerButton: this.button_at_row("Released") } }) != ()),
    ])
}
fn at_row() { #{ x: this.row[0] + 12.0, y: this.row[1] + this.row[3] / 2.0 } }
fn button_at_row(state) {
    let event = this.at_row();
    event.button = "Primary";
    event.state = state;
    event
}

fn press_id(id) { seq([bring(id), act("PressRuntimeUiNode", #{ surface: ENVIRONMENT, id: id }), delivered()]) }

// Replace a number and confirm it with Enter.
fn type_number(id, text) {
    seq([
        bring(id),
        act("TypeRuntimeUiNode", #{ surface: ENVIRONMENT, id: id + ".value", text: text }),
        answers(40),
        input(#{ Key: #{ key: "Enter", state: "Pressed" } }),
        input(#{ Key: #{ key: "Enter", state: "Released" } }),
        // Long enough for the form to show the engine's value again.
        answers(200),
    ])
}

// The cells of the first row on screen; none until the table has drawn a row.
fn first_cells(shown) { if shown.visible_cells.is_empty() { [] } else { shown.visible_cells[0] } }

fn finding(row) {
    let cells = first_cells(row);
    cells.len() == 5 && cells[3].contains(":") && row.headings == ["time", "level", "model", "line", "message"]
}

// Open the library examples of Welcome and close them again. A machine may have
// an indexed Modelica library or none: the heading counts the examples, and
// without a library the open section says so.
fn library_examples() {
    let missing = "No Modelica library is indexed yet. The LunCoSim demos remain available.";
    seq([
        examples_heading("+ ", |texts, count| true, "Welcome counts the examples of the installed libraries"),
        act("PressWelcomeRow", #{ row: "section/examples" }),
        answers(20),
        // A long section fills the view; its heading is above it.
        scroll_rows(WELCOME, 400.0),
        examples_heading("− ", |texts, count| texts.contains(missing) == (count == 0),
            "the open section says that no library is indexed exactly when there is no example"),
        act("PressWelcomeRow", #{ row: "section/examples" }),
        examples_heading("+ ", |texts, count| !texts.contains(missing), "the section closes again"),
    ])
}

// The component library counts its components: none exactly when no library is
// indexed, which leaves it without packages.
fn counts_components() {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: COMPONENTS });
            if view == () { return false; }
            this.answers += 1;
            let seen = if view.ok == true { view.data.nodes.filter(|node| node.visible).map(|node| node.text) } else { [] };
            let count = seen.find(|text| text.ends_with(" components") && text.split(" ").len() == 2);
            let packages = seen.some(|text| text.starts_with("+ ") && text.ends_with(")"));
            let ok = count != () && packages == (parse_int(count.split(" ")[0]) > 0) && (this.examples == 0) == !packages;
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, "the component library counts the components of its packages: " + if ok { count } else { seen }));
            true
        }),
    ])
}

// Wait until Welcome shows the heading of the library examples behind `sign`
// and `accept` holds for the visible texts and the count in the heading.
fn examples_heading(sign, accept, what) {
    let start = sign + "Installed library examples (";
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: WELCOME });
            if view == () { return false; }
            this.answers += 1;
            let seen = if view.ok == true { view.data.nodes.filter(|node| node.visible).map(|node| node.text) } else { [] };
            let heading = seen.find(|text| text.starts_with(start) && text.ends_with(" available)"));
            if heading != () { this.examples = parse_int(heading.sub_string(start.len()).split(" ")[0]); }
            let ok = heading != () && accept.call(seen, this.examples);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + ": " + if ok { heading } else { seen }));
            true
        }),
    ])
}

fn task(me, ctx) {
    seq([
        once(|m| { this.checks = []; }),
        wait_until(|m| query("GetReadiness").ready),

        act("FocusPanel", #{ id: DECK }),
        shows(DECK, ["Select an entity in the scene"], ["Request control", "Release control"], "nothing selected: the deck asks for a selection"),
        act("FocusPanel", #{ id: JOINTS }),
        shows(JOINTS, ["No vessel selected"], ["joint"], "nothing selected: no joint table"),

        // The window rejects the id until it has projected the prim.
        wait_until(|m| {
            let selected = this.window_command("first", "SelectEntities", #{ entity_ids: [find_path(ROVER)], gizmo: false });
            selected != () && selected.ok == true
        }),
        table(JOINTS, |shown| shown.row_count >= 4 && first_cells(shown).contains("revolute"), "the rover's joints are listed"),
        // Joint State opens in its own perspective, where the deck was not open.
        act("FocusPanel", #{ id: DECK }),
        shows(DECK, ["Request control"], ["Release control", "Select an entity in the scene"], "the rover's control can be requested"),
        shot("rover"),
        press(DECK, "Request control"),
        shows(DECK, ["Controlled by you", "Release control"], ["Request control"], "the pressed request takes control"),
        press(DECK, "Release control"),
        shows(DECK, ["Request control"], ["Controlled by you", "Release control"], "the pressed release gives it back"),

        act("FocusPanel", #{ id: INSPECTOR }),
        reveals("/joint/setpoint", "Setpoint"),
        reveals("/position/xyz", "Position X"),
        refused("RevealRuntimeUiRow", #{ surface: INSPECTOR, source: "rows", key: "no/such/row" }, "no row"),
        settles("RevealRuntimeUiRow", #{ surface: INSPECTOR, source: "rows", key: "no/such/row" }, "no row"),
        settles("CaptureScreenshot", #{ save_to_file: true, path: "../engine_panels_outside.png" }, "must stay under"),
        settles("FocusPanel", #{ id: DECK }, ""),

        select(PART),
        shows(DECK, ["No live writable control endpoint"], ["Release control"], "a part without inputs has no control endpoint"),
        refused("PressRuntimeUiNode", #{ surface: DECK, id: "command-deck-request" }, "command-deck-request"),

        act("FocusPanel", #{ id: ENVIRONMENT }),
        environment(|v| v.illuminance != () && v["craters.density"] != (), "the panel has the scene's light and the obstacle field"),
        type_number("environment-illuminance", "54321"),
        environment(|v| v.illuminance == "54321", "a typed illuminance reaches the sun"),
        shows(ENVIRONMENT, ["Pause"], ["Play"], "the animation plays"),
        press_id("environment-play"),
        shows(ENVIRONMENT, ["Play"], ["Pause"], "the pressed Pause stops the animation"),
        press_id("environment-rewind"),
        environment(|v| v.seek_secs == "0.00", "Rewind returns the stopped animation to its start"),
        press_id("environment-enabled"),
        shows(ENVIRONMENT, ["Opacity", "Cliff from"], [], "the terrain diagnostic opens its settings"),
        shot("environment"),
        press_id("environment-lod-depth"),
        shows(ENVIRONMENT, ["Opacity"], ["Cliff from"], "the level of detail view has no slope limits"),
        press_id("environment-enabled"),
        shows(ENVIRONMENT, ["Show terrain diagnostic"], ["Opacity"], "a disarmed diagnostic hides its settings"),
        type_number("environment-craters-density", "0"),
        environment(|v| v["craters.density"] == "0", "a typed crater density reaches the obstacle field"),
        refused("EditObstacleField", #{ field: "craters.density", value: "many" }, "must be a number"),
        environment(|v| v["craters.density"] == "0", "a refused setting changes nothing"),
        press_id("environment-reseed"),
        environment(|v| v["craters.density"] == "0", "a new seed keeps the other settings"),
        shot("obstacles"),

        act("FocusPanel", #{ id: WORKSPACE }),
        shows(WORKSPACE, ["No Modelica model open", "New Model"], ["Modelica workspace"], "without a model the workspace offers to start one"),
        refused("ShowActiveModel", #{}, "no Modelica model is active"),
        shot("workspace"),
        press(WORKSPACE, "Learning paths and examples"),
        shows(WELCOME, ["New Model", "Learning paths"], ["Balloon"], "the pressed link opens Welcome with its demos closed"),
        library_examples(),
        act("PressWelcomeRow", #{ row: "section/demos" }),
        shows(WELCOME, ["Balloon", "BouncyBall Projectile under gravity with floor collisions"], [], "the demos section opens"),
        shot("welcome"),
        refused("PressWelcomeRow", #{ row: "demo/Nothing" }, "has no row"),
        refused("PressWelcomeRow", #{ row: "path/99" }, "has no row"),
        refused("AddLibraryComponent", #{ class: "No.Such.Part" }, "Open or create"),
        press(WELCOME, "Balloon"),
        // The demo is the active model once it has loaded.
        act("FocusPanel", #{ id: WORKSPACE }),
        shows(WORKSPACE, ["Modelica workspace"], ["No Modelica model open"], "the pressed demo opens a model"),
        shot("demo"),
        // The demos are read-only.
        act("FocusPanel", #{ id: COMPONENTS }),
        shows(COMPONENTS, ["The active Modelica source is read-only. Duplicate it to add components."], ["Clear"], "the component library says why it cannot add to a demo"),
        counts_components(),
        refused("AddLibraryComponent", #{ class: "No.Such.Part" }, "read-only"),
        refused("DragLibraryComponent", #{ class: "No.Such.Part" }, "read-only"),
        shot("components"),
        act("FocusPanel", #{ id: PROPERTIES }),
        shows(PROPERTIES, ["Model", "Pin to this model", "No component selected"], ["No Modelica model open"], "component properties wait for a selection"),
        refused("EditPropertyRow", #{ panel: PROPERTIES, row: "none/modifications/R", value: "1" }, "shows no editable row"),
        refused("EditPropertyRow", #{ panel: "no_such_panel", row: "a", value: "1" }, "is not a property panel"),
        press(PROPERTIES, "Pin to this model"),
        shows(PROPERTIES, ["Pinned model", "Follow the active tab"], ["Pin to this model"], "the pressed pin keeps the panel on its model"),
        press(PROPERTIES, "Follow the active tab"),
        shows(PROPERTIES, ["Pin to this model"], ["Pinned model"], "the pressed Follow releases it"),
        act("FocusPanel", #{ id: STATE }),
        shows(STATE, ["– Simulation", "Compile", "Filter", "Plot in"], [], "the model state offers to compile the demo"),
        shot("model_state"),
        // Folded, the parameters leave room for the button in a low dock slot.
        press(STATE, "– Parameters (7)"),
        shows(STATE, ["+ Parameters (7)"], ["dragCoeff"], "the pressed heading folds the parameters"),
        press(STATE, "Compile"),
        shows(STATE, ["Time", "Play"], ["Compile"], "the compiled demo has a time and run controls"),
        shot("model_state_run"),
        act("FocusPanel", #{ id: EXPERIMENTS }),
        shows(EXPERIMENTS, ["– Setup of the next run", "Run", "Automatic"], [], "the experiments offer to run the demo"),
        scroll_rows(EXPERIMENTS, -20.0),
        shows(EXPERIMENTS, ["– Runs (1)"], [], "the interactive run is listed"),
        press_part(EXPERIMENTS, "Parameter overrides (0 of"),
        set_row(EXPERIMENTS, "/overrides/mass", "heavy", "expected a decimal number"),
        set_row(EXPERIMENTS, "/overrides/mass", "5.5", ""),
        shows(EXPERIMENTS, ["Clear override of mass"], [], "an override can be cleared"),
        set_row(EXPERIMENTS, "/setup/end", "-1", ""),
        scroll_rows(EXPERIMENTS, 20.0),
        shows(EXPERIMENTS, ["The end time must be greater than the start time."], ["Run"], "a run that ends before it starts is not offered"),
        set_row(EXPERIMENTS, "/setup/end", "2", ""),
        shows(EXPERIMENTS, ["Run"], [], "a run with a corrected end is offered again"),
        press(EXPERIMENTS, "Run"),
        scroll_rows(EXPERIMENTS, -20.0),
        press_part(EXPERIMENTS, "· done in"),
        scroll_rows(EXPERIMENTS, -20.0),
        shows(EXPERIMENTS, ["Overrides", "mass = 5.5", "Run again", "Copy to setup", "Export CSV…", "Delete run"], ["Cancel run"], "a finished run shows its setup and what can be done with it"),
        shot("experiments"),
        act("OpenTab", #{ kind: "modelica_plot", instance: 1 }),
        shows(GRAPHS, ["The runs of this model are not drawn: the open Twin does not own the model."], [],
            "Graphs says why it leaves out the runs of a library model"),
        act("FocusPanel", #{ id: EXPERIMENTS }),
        scroll_rows(EXPERIMENTS, -20.0),
        set_row(EXPERIMENTS, "/name", "Heavy", ""),
        press_part(EXPERIMENTS, "– Heavy · done in"),
        press_part(EXPERIMENTS, "+ Heavy · done in"),
        scroll_rows(EXPERIMENTS, -20.0),
        shows(EXPERIMENTS, ["Delete run"], [], "the renamed run opens again"),
        press(EXPERIMENTS, "Delete run"),
        scroll_rows(EXPERIMENTS, -20.0),
        shows(EXPERIMENTS, ["– Runs (1)"], ["Delete run"], "a deleted run is gone"),
        // The command has no answer; its document shows in the panel below.
        once(|m| { cmd("NewDocument", #{ kind: "modelica" }); }),
        act("FocusPanel", #{ id: DIAGNOSTICS }),
        table(DIAGNOSTICS, |shown| shown.row_count > 0 && finding(shown), "the findings of a new model are listed"),
        // No id means the active document.
        act("SetViewMode", #{ mode: "text" }),
        refused("GoToModelicaDiagnostic", #{ entry: 999999 }, "no entry 999999"),
        wait_until(|m| {
            let key = this.shown.visible_rows[0];
            let jump = this.window_command("jump", "GoToModelicaDiagnostic", #{ entry: parse_int(key.split(".")[0]) });
            if jump == () { return false; }
            this.checks.push(t_true(jump.ok == true, "a finding opens its source: " + jump));
            true
        }),
        wait(1.0),
        shot("diagnostics"),
        press(DIAGNOSTICS, "Clear"),
        shows(DIAGNOSTICS, ["0 messages"], ["time"], "the pressed Clear empties Diagnostics"),

        act("FocusPanel", #{ id: HISTORY }),
        table(HISTORY, |shown| shown.row_count > 0 && shown.headings == ["time", "order", "kind", "author", "change"]
            && first_cells(shown).contains("document opened"), "the history of the new model starts with its opening"),
        shot("history"),
        act("FocusPanel", #{ id: WORKSPACE }),
        shows(WORKSPACE, ["Modelica workspace"], ["No Modelica model open"], "the workspace offers the active model"),
        press(WORKSPACE, "New Model"),
        act("FocusPanel", #{ id: HISTORY }),
        table(HISTORY, |shown| shown.row_count == 1, "the pressed New Model opens another model with its own history"),
        act("ShowActiveModel", #{}),
        refused("AddLibraryComponent", #{ class: "No.Such.Part" }, "have no component"),

        act("CreateNewScratchModel", #{ name: "Page", source: PAGE }),
        answers(40),
        act("FocusPanel", #{ id: EXPERIMENTS }),
        scroll_rows(EXPERIMENTS, 20.0),
        press(EXPERIMENTS, "Run"),
        act("OpenTab", #{ kind: "modelica_plot", instance: 1 }),
        graph(|chart| !run_curves(chart).is_empty() && run_curves(chart).all(|series| series.drawn && series.points > 1),
            "Graphs draws the variables of the finished run that change most"),
        shot("graphs"),
        act("SetPlotScrubTime", #{ plot: 0, time_s: 0.5 }),
        graph(|chart| chart.picked == 0.5, "the time cursor is marked in the plot"),
        refused("SetPlotScrubTime", #{ plot: 987654, time_s: 1.0 }, "No plot with id"),
        act("ShowPlotOptions", #{ plot: 1 }),
        press_part(PLOT_OPTIONS, "– Signals ("),
        shows(PLOT_OPTIONS, ["– Runs (1)", "Live signals", "Colour by run", "Export CSV", "Clear the time cursor"], [],
            "the options of Graphs list its runs"),
        press(PLOT_OPTIONS, "Clear the time cursor"),
        graph(|chart| chart.picked == (), "the cleared time cursor is gone from the plot"),
        set_row(PLOT_OPTIONS, "run-", "false", ""),
        graph(|chart| run_curves(chart).is_empty(), "an unticked run is taken out of the plot"),
        set_row(PLOT_OPTIONS, "run-", "true", ""),
        graph(|chart| !run_curves(chart).is_empty(), "a ticked run is drawn again"),
        act("ShowPlotOptions", #{}),
        act("SetViewMode", #{ doc_id: 0, mode: "docs" }),
        shows(DOCUMENTATION, ["Page", "A documented model", "Heat flows by Fourier's law & more.", "• one", "1. deep"],
            ["(no documentation)"], "the documentation shows the class and its text"),
        scroll_rows(DOCUMENTATION, -20.0),
        shows(DOCUMENTATION, ["unit", "W/K", "der(x) = -x;", "Revisions", "First version"], [], "tables, code and revisions follow"),
        shows(DOCUMENTATION, [], ["Loading image…"], "an image that cannot be read says why"),
        shot("documentation"),
        scroll_rows(DOCUMENTATION, 20.0),
        act("SetViewMode", #{ mode: "icon" }),
        icon_shows(["Page", "no_such_icon.png"], "the Icon view shows the class's name and names an image it cannot show"),
        shot("icon"),
        act("SetViewMode", #{ mode: "docs" }),
        shows(DOCUMENTATION, ["Open the rover drivetrain"], [], "the Docs view returns"),
        click_text(DOCUMENTATION, "Open the rover drivetrain"),
        shows(DOCUMENTATION, [], ["Open the rover drivetrain"], "a pressed link opens its class"),
        use_toolbar("RoverDrivetrain"),
        toolbar(|bar| "toolbar-read-only" in bar && "toolbar-duplicate" in bar, "a library model says that it is read-only and offers a copy"),
        shot("toolbar_read_only"),

        // The menu of a tab, opened with the pointer.
        right_click_tab(230.0),
        shows(TAB_MENU, ["Open in new view", "Close others", "Close to the right", "Close saved", "Close all", "Reveal in Twin", "Close"], [],
            "a right click on a model tab opens its menu"),
        shot("tab_menu"),
        press_pin(),
        shows(TAB_MENU, [], ["Pin tab", "Unpin", "Close all"], "a chosen entry closes the menu"),
        right_click_tab(230.0),
        pin_changed("and the next menu offers the opposite"),
        input(#{ Key: #{ key: "Escape", state: "Pressed" } }),
        input(#{ Key: #{ key: "Escape", state: "Released" } }),
        shows(TAB_MENU, [], ["Close all"], "Escape closes the menu"),
        right_click_tab(60.0),
        shows(TAB_MENU, ["Close"], ["Unpin", "Pin tab", "Close all"], "a tab without entries of its own can be closed"),
        input(#{ Key: #{ key: "Escape", state: "Pressed" } }),
        input(#{ Key: #{ key: "Escape", state: "Released" } }),
        refused("ChooseTabMenuItem", #{ kind: "modelica_workspace", item: "pin" }, "no entry"),
        refused("ChooseTabMenuItem", #{ kind: "modelica_model_view", instance: 999999, item: "pin" }, "no tab"),

        // The settings of the Modelica tools.
        act("FocusPanel", #{ id: SETTINGS }),
        shows(SETTINGS, ["Code editor", "Component library", "Diagram", "Source library", "Editor index"], ["Install the library"], "the Modelica settings are a panel"),
        shot("modelica_settings"),
        checked(SETTINGS, "modelica-word-wrap", true, "Word wrap is on"),
        press(SETTINGS, "Word wrap"),
        checked(SETTINGS, "modelica-word-wrap", false, "a press turns it off"),
        act("EditModelicaSetting", #{ setting: "word_wrap", value: "true" }),
        checked(SETTINGS, "modelica-word-wrap", true, "the panel follows a command"),
        act("EditModelicaSetting", #{ setting: "text_percent", value: "150" }),
        field(SETTINGS, "Text size", "150", "also for the size of the text"),
        press(SETTINGS, "Reset"),
        field(SETTINGS, "Text size", "100", "which Reset sets back"),
        refused("EditModelicaSetting", #{ setting: "text_percent", value: "20" }, "from 50 to 300"),
        refused("EditModelicaSetting", #{ setting: "max_nodes", value: "many" }, "not a number"),
        refused("SetModelicaLibraryFolder", #{ path: "no/such/folder" }, "cannot hold the library"),
        refused("EditModelicaSetting", #{ setting: "colour", value: "red" }, "no Modelica setting"),
        act("ChooseTabMenuItem", #{ kind: SETTINGS, item: "workbench.close" }),
        gone(SETTINGS, "the menu's Close closes a panel"),

        // The pages of the Settings panel.
        act("OpenSettings", #{ page: "general" }),
        shows(PAGES, ["Load the default scene when opening a Twin", "Fixed viewport exposure"], ["Exposure"], "the General settings are a page"),
        set_row(PAGES, "/fixed_exposure", "true", ""),
        shows(PAGES, ["Exposure", "EV100"], [], "a fixed exposure has a value to set"),
        set_row(PAGES, "/ev100", "500", "outside -100 to 100"),
        set_row(PAGES, "/fixed_exposure", "false", ""),
        shot("settings_general"),
        act("OpenSettings", #{ page: "graphics" }),
        shows(PAGES, ["Renderer", "Rendering quality", "+ Terrain LOD"], ["Max depth", "Load the default scene when opening a Twin"], "Graphics replaces the page"),
        press(PAGES, "+ Terrain LOD"),
        shows(PAGES, ["– Terrain LOD", "Max depth"], [], "a pressed heading opens its numbers"),
        set_row(PAGES, "/terrain_lod_max_depth", "99", "outside 1 to 20"),
        set_row(PAGES, "/terrain_lod_max_depth", "2.5", "not a whole number"),
        shot("settings_graphics"),
        press(PAGES, "– Terrain LOD"),
        act("OpenSettings", #{ page: "entity_list" }),
        set_row(PAGES, "/show_system", "true", ""),
        row_reads(PAGES, "/show_system", "true"),
        set_row(PAGES, "/show_system", "false", ""),
        row_reads(PAGES, "/show_system", "false"),
        act("OpenSettings", #{ page: "data" }),
        shows(PAGES, ["Assets", "Find an asset", "+ Transfer settings"], ["Dataset registry is not installed."], "the data page lists the assets"),
        shot("settings_data"),
        act("OpenSettings", #{ page: "appearance" }),
        shows(PAGES, ["Interface scale", "Diagram hover values"], [], "so is the appearance"),
        act("OpenSettings", #{ page: "interface" }),
        shows(PAGES, ["Frame rate", "Interface refresh"], [], "two owners share the Interface page"),
        act("OpenSettings", #{ page: "project" }),
        shows(PAGES, ["Settings for"], ["Frame rate"], "the Project page follows the open Twin"),
        shot("settings_project"),
        act("OpenSettings", #{ page: "modelica" }),
        shows(SETTINGS, ["Code editor"], [], "a page can be a panel of its own"),
        refused("OpenSettings", #{ page: "colours" }, "there is no settings page"),
        act("ChooseTabMenuItem", #{ kind: SETTINGS, item: "workbench.close" }),
        act("ChooseTabMenuItem", #{ kind: PAGES, item: "workbench.close" }),
        gone(PAGES, "the Settings panel closes"),
        act("CreateNewScratchModel", #{ name: "Bare", source: "model Bare Real x = 1; end Bare;" }),
        answers(40),
        act("SetViewMode", #{ mode: "icon" }),
        shows(ICON, ["No icon defined for this class"], [], "a class without an icon says so"),

        act("CreateNewScratchModel", #{ name: "Loop", source: LOOP }),
        answers(40),
        use_toolbar("Loop"),
        press_tool("toolbar-text"),
        toolbar(|bar| "toolbar-compile" in bar && "toolbar-run" in bar && "toolbar-fast-run" in bar && "toolbar-graphs" in bar
            && !("toolbar-arrange" in bar) && !("toolbar-undo" in bar) && !("toolbar-read-only" in bar) && !("toolbar-reset" in bar),
            "the toolbar offers what a new model can do, and neither undo nor a layout of its text"),
        code(CODE, CODE_TEXT, |shown| shown.text.contains("Parts in a row"), "its Text button shows the source"),
        press_tool("toolbar-docs"),
        shows(DOCUMENTATION, ["Loop", "Parts in a row"], [], "its Docs button shows the documentation"),
        press_tool("toolbar-diagram"),
        toolbar(|bar| "toolbar-arrange" in bar, "the diagram can be laid out"),
        wait_until(|m| {
            let bench = this.window_query("landmarks", "InspectWorkbench", #{});
            if bench == () { return false; }
            let found = ["model_view.view_toggles", "model_view.compile_buttons"].all(|key| key in bench.landmarks && bench.landmarks[key][2] > 40.0);
            this.checks.push(t_true(found, "a lesson's spotlight finds the views and the run buttons: " + bench.landmarks.keys()));
            true
        }),
        shot("toolbar"),
        diagram(|view| ["first", "second", "third"].all(|part| part in view.nodes) && view.wires.len() == 1
            && ["first", "second", "third", "A loop"].all(|text| view.texts.some(|shown| shown.text == text)),
            "the diagram shows the parts with their names, the wire and the text"),
        answers(20),
        diagram(|view| true, "and stays"),
        shot("diagram"),
        drag(|view| view.nodes.third.center, |view| [view.nodes.third.center[0], view.nodes.third.center[1] - 20.0 * view.zoom]),
        diagram(|view| near(view.nodes.third.y, -30.0) && near(view.nodes.third.x, 60.0), "a dragged part moves"),
        toolbar(|bar| "toolbar-undo" in bar && !("toolbar-redo" in bar), "the move can be undone and nothing redone"),
        press_tool("toolbar-undo"),
        diagram(|view| near(view.nodes.third.y, -10.0), "the pressed Undo takes the move back"),
        toolbar(|bar| "toolbar-redo" in bar, "which can be redone"),
        press_tool("toolbar-redo"),
        answers(60),
        diagram(|view| near(view.nodes.third.y, -30.0), "and stays there once its source is read again"),
        drag(|view| view.nodes.second.ports.b, |view| view.nodes.third.ports.a),
        diagram(|view| view.wires.len() == 2, "a drag between ports connects them"),
        shot("diagram_edited"),
        control("KeyZ"),
        diagram(|view| view.wires.len() == 1, "undo takes the wire back"),
        control("KeyZ"),
        diagram(|view| near(view.nodes.third.y, -10.0), "and then the move"),
        answers(60),
        diagram(|view| near(view.nodes.third.y, -10.0), "which stays once its source is read again"),
        gesture("Secondary", |view| view.wires["first.b > second.a"], |view| view.wires["first.b > second.a"]),
        shows(DIAGRAM, ["Delete"], [], "a right click on a wire opens its menu"),
        shot("diagram_menu"),
        press(DIAGRAM, "Delete"),
        diagram(|view| view.wires.is_empty(), "the menu's Delete removes the wire"),
        control("KeyZ"),
        diagram(|view| view.wires.len() == 1, "and undo brings it back"),
        refused("DeleteModelicaDiagramElements", #{ view_id: 0, nodes: ["first"], wires: [] }, "no diagram"),
        input(#{ Key: #{ key: "Escape", state: "Pressed" } }),
        input(#{ Key: #{ key: "Escape", state: "Released" } }),
        drag(|view| view.nodes.second.center, |view| view.nodes.second.center),
        diagram(|view| view.selected_nodes == ["second"], "a click selects a part"),
        input(#{ Key: #{ key: "Delete", state: "Pressed" } }),
        input(#{ Key: #{ key: "Delete", state: "Released" } }),
        diagram(|view| !("second" in view.nodes) && view.wires.is_empty(), "Delete removes it with its wire"),
        press(DIAGRAM, "Fit"),
        act("CreateNewScratchModel", #{ name: "Lone", source: "model Lone Real x = 1; end Lone;" }),
        answers(40),
        act("SetViewMode", #{ mode: "diagram" }),
        shows(DIAGRAM, ["Lone"], ["Fitting"], "a class without parts shows what it is"),
        shot("diagram_sheet"),

        wait_until(|m| {
            let made = this.window_command("small", "CreateNewScratchModel", #{ name: "Small", source: SMALL });
            if made == () { return false; }
            this.doc = made.data.doc_id;
            true
        }),
        answers(40),
        act("SetViewMode", #{ mode: "text" }),
        code(CODE, CODE_TEXT, |shown| shown.text == SMALL && !shown.read_only && shown.rows.len() >= 6, "the Text view shows the source"),
        shows(CODE, ["Select all", "Find"], ["Opening model…", "Copy", "Cut", "Paste"], "with its toolbar"),
        act("SelectRuntimeUiCode", #{ surface: CODE, id: CODE_TEXT, line: 5, column: 12, end_line: 5, end_column: 14 }),
        code(CODE, CODE_TEXT, |shown| shown.focused && shown.selection == [[5, 12], [5, 14]], "a place is selected and may be typed at"),
        input(#{ Key: #{ key: "Digit7", state: "Pressed", text: "7" } }),
        input(#{ Key: #{ key: "Digit7", state: "Released" } }),
        code(CODE, CODE_TEXT, |shown| shown.text.contains("der(x) = 7 * x;"), "typing replaces the selection"),
        // The document shows what was typed in its other views too.
        act("SetViewMode", #{ mode: "diagram" }),
        answers(60),
        act("SetViewMode", #{ mode: "text" }),
        document("der(x) = 7 * x;"),
        code(CODE, CODE_TEXT, |shown| shown.text.contains("der(x) = 7 * x;") && shown.caret == [5, 13], "the editor goes on where it was left"),
        act("SelectRuntimeUiCode", #{ surface: CODE, id: CODE_TEXT, line: 5, column: 3, end_line: 5, end_column: 3 }),
        control("KeyZ"),
        code(CODE, CODE_TEXT, |shown| shown.text == SMALL, "undo takes it back"),
        select(ROVER),
        act("SelectRuntimeUiCode", #{ surface: CODE, id: CODE_TEXT, line: 5, column: 3, end_line: 5, end_column: 3 }),
        input(#{ Key: #{ key: "Delete", state: "Pressed" } }),
        input(#{ Key: #{ key: "Delete", state: "Released" } }),
        code(CODE, CODE_TEXT, |shown| shown.text.contains("\n  er(x) = -a * x;"), "Delete removes the character at the caret"),
        answers(30),
        once(|m| this.checks.push(t_true(find_path(ROVER) != (), "and leaves the selected rover in the scene"))),
        control("KeyZ"),
        code(CODE, CODE_TEXT, |shown| shown.text == SMALL, "undo puts it back"),
        input(#{ Key: #{ key: "Digit9", state: "Pressed", text: ")" } }),
        input(#{ Key: #{ key: "Digit9", state: "Released" } }),
        code(CODE, CODE_TEXT, |shown| shown.marks.some(|mark| mark.line == 5), "a syntax error is marked on its line"),
        shot("code"),
        control("KeyZ"),
        code(CODE, CODE_TEXT, |shown| shown.text == SMALL && !shown.marks.some(|mark| mark.line == 5), "and the mark goes with the error"),
        act("SelectRuntimeUiCode", #{ surface: CODE, id: CODE_TEXT, line: 1, column: 7, end_line: 1, end_column: 12 }),
        press(CODE, "Find"),
        code(CODE, CODE_TEXT, |shown| shown.search != () && shown.search.query == "Small", "the pressed Find searches the selected text"),
        input(#{ Key: #{ key: "KeyX", state: "Pressed", text: "x" } }),
        input(#{ Key: #{ key: "KeyX", state: "Released" } }),
        code(CODE, CODE_TEXT, |shown| shown.search.query == "x" && shown.search.count == 3 && shown.text == SMALL, "what is typed replaces it and is found everywhere"),
        input(#{ Key: #{ key: "Escape", state: "Pressed" } }),
        input(#{ Key: #{ key: "Escape", state: "Released" } }),
        code(CODE, CODE_TEXT, |shown| shown.search == (), "Escape ends the search"),
        refused("EditRuntimeUiCode", #{ surface: CODE, id: CODE_TEXT, command: "shout" }, "is none of"),
        refused("EditRuntimeUiCode", #{ surface: CODE, id: "nowhere", command: "copy" }, "nowhere"),

        act("OpenEphemeralSource", #{ uri: "mem://engine_panels/note.txt", text: "first\nsecond\n" }),
        code(SOURCE, "source-editor-text", |shown| shown.text == "first\nsecond\n" && shown.read_only, "a text without a file is only read"),
        shows(SOURCE, ["(read-only)"], ["Save"], "and cannot be saved"),
        refused("SaveSourceTab", #{ tab: 0 }, "read-only"),
        refused("SaveSourceTab", #{ tab: 999999 }, "no source tab"),
        act("SelectRuntimeUiCode", #{ surface: SOURCE, id: "source-editor-text", line: 1, column: 1, end_line: 1, end_column: 3 }),
        input(#{ Key: #{ key: "KeyQ", state: "Pressed", text: "q" } }),
        input(#{ Key: #{ key: "KeyQ", state: "Released" } }),
        answers(20),
        code(SOURCE, "source-editor-text", |shown| shown.text == "first\nsecond\n", "typing leaves it alone"),

        act("FocusPanel", #{ id: REPL }),
        shows(REPL, ["No output yet. Try: pause()"], [], "the Rhai Console starts empty"),
        refused("RunRhaiConsole", #{}, "no script"),
        press(REPL, "Run"),
        noticed("no script", "a pressed button whose command is refused says why"),
        refused("RunRhaiToolHook", #{ tool: "runtime_ui", hook: "on_action", args: #{ Map: #{ action: #{ String: "no.such.action" }, application: #{ Bool: true } } } },
            "unknown action: no.such.action"),
        act("SelectRuntimeUiCode", #{ surface: REPL, id: "rhai-repl-input", line: 1, column: 1, end_line: 1, end_column: 1 }),
        input(#{ Key: #{ key: "Digit6", state: "Pressed", text: "6*7" } }),
        input(#{ Key: #{ key: "Digit6", state: "Released" } }),
        control("Enter"),
        code(REPL, "rhai-repl-output", |shown| shown.text.contains("› 6*7\n42"), "Ctrl+Enter runs the script and shows its answer"),
        code(REPL, "rhai-repl-input", |shown| shown.text == "" && shown.focused, "and the next one may be typed"),
        shot("repl"),
        press(REPL, "Clear"),
        code(REPL, "rhai-repl-output", |shown| shown.text == "", "the pressed Clear removes the answers"),

        act("FocusPanel", #{ id: CONSOLE }),
        table(CONSOLE, |shown| shown.visible_rows.len() > 0 && shown.headings == ["time", "level", "message"]
            && shown.first_visible_classes.contains("table-row-") && shown.scroll >= shown.scroll_max - 1.0, "the console lists messages by severity and shows the last one"),
        shot("console"),
        press(CONSOLE, "Clear"),
        shows(CONSOLE, ["0 messages", "No messages yet"], ["time"], "the pressed Clear empties the console"),

        once(|m| report_verdict(this.checks, "ENGINE PANELS", "ENGINE_PANELS")),
    ])
}
