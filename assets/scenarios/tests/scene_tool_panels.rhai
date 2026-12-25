// The panels that act on the scene, as one windowed editor scene test.
//
// Spawn, Programs, Tools and Cinematic ship as HTML, CSS and `runtime_ui` actions over
// data the scene editor publishes. The test opens a category, chooses an object
// and cancels it, arms a brush and types its size, arms a script tool, and plays
// the scene's camera path. Each value read back is the editor's, not the pressed one.
// Authoring Review and Camera & Control show property rows; the test switches an
// inspection layer on and off again.
// Negative cases: an unknown object, program, brush and tool are refused, a size out of
// range changes nothing, and a search without a match says so.
// Screenshots are saved under target/scene-tests/.
const TEST_KIND = "editor";

const SPAWN = "spawn_palette";
const PROGRAMS = "rover_models";
const TOOLS = "tools_palette";
const CINEMATIC = "cinematic_tools";
const REVIEW = "authoring_review";
const STATUS = "avatar_status";
// Answers of the window, not ticks.
const TIMEOUT_ANSWERS = 400;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness"], required_inputs: [] }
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

// Wait until the panel shows every text and none of the others.
fn shows(surface, texts, hidden, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            let seen = if view.ok == true { view.data.nodes.filter(|node| node.visible).map(|node| node.text) } else { [] };
            let ok = texts.all(|text| seen.some(|shown| shown.contains(text))) && !hidden.some(|text| seen.contains(text));
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + seen }));
            true
        }),
    ])
}

// Wait until `accept` holds for the values of the panel's form.
fn form(panel, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let form = this.window_command("form", "InspectRuntimeUiForm", #{ form_id: panel });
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

// Press the first visible button whose label starts with `part`.
fn press_first(surface, part) {
    seq([
        once(|m| { this.answers = 0; this.label = (); }),
        wait_until(|m| {
            let view = this.window_command("nodes", "InspectRuntimeUiNodes", #{ surface: surface });
            if view == () { return false; }
            this.answers += 1;
            if view.ok == true {
                for node in view.data.nodes {
                    if this.label == () && node.visible && node.role == "button" && node.label.starts_with(part) { this.label = node.label; }
                }
            }
            if this.label == () && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(this.label != (), surface + " has a button " + part));
            true
        }),
        wait_until(|m| {
            if this.label == () { return true; }
            let result = this.window_command("act", "PressRuntimeUiNode", #{ surface: surface, label: this.label });
            if result == () { return false; }
            this.checks.push(t_true(result.ok == true, "pressed " + this.label + ": " + result));
            true
        }),
    ])
}

fn press(surface, label) { act("PressRuntimeUiNode", #{ surface: surface, label: label }) }
fn press_id(surface, id) { act("PressRuntimeUiNode", #{ surface: surface, id: id }) }
fn key(name) {
    seq([
        act("InjectWindowInput", #{ event: #{ Key: #{ key: name, state: "Pressed" } } }),
        act("InjectWindowInput", #{ event: #{ Key: #{ key: name, state: "Released" } } }),
    ])
}
// Let the window answer `count` times. The simulated clock runs too fast to
// time the window by.
fn answers(count) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            if this.window_command("pause", "InspectRuntimeUiForm", #{ form_id: TOOLS }) != () { this.answers += 1; }
            this.answers >= count
        }),
    ])
}
fn type_text(surface, id, text) {
    seq([act("TypeRuntimeUiNode", #{ surface: surface, id: id, text: text }), answers(40), key("Enter")])
}
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/scene_tool_panels_" + name + ".png" }) }

fn task(me, ctx) {
    seq([
        once(|m| { this.checks = []; }),
        wait_until(|m| query("GetReadiness").ready),

        act("FocusPanel", #{ id: SPAWN }),
        shows(SPAWN, ["+", "Click an object"], ["Cancel", "No objects to place"], "the categories start closed and nothing is being placed"),
        type_text(SPAWN, "spawn-search", "skid_rover"),
        shows(SPAWN, ["Skid Rover"], [], "a search shows the objects it finds"),
        press_first(SPAWN, "Skid Rover"),
        shows(SPAWN, ["Placing skid_rover", "Cancel", "placing"], [], "the pressed object is being placed"),
        shot("spawn"),
        press(SPAWN, "Cancel"),
        shows(SPAWN, ["Click an object"], ["Cancel", "placing"], "the pressed Cancel stops placing"),
        type_text(SPAWN, "spawn-search", "no such object"),
        shows(SPAWN, ["No matching objects"], ["Skid Rover"], "a search without a match says so"),
        refused("ChooseSpawnable", #{ entry: "no_such_object" }, "has no object"),

        act("FocusPanel", #{ id: PROGRAMS }),
        type_text(PROGRAMS, "programs-search", "balloon"),
        press_first(PROGRAMS, "Modelica Balloon Earth"),
        shows(PROGRAMS, ["Attaching ", "Cancel", "attaching"], [], "the pressed program is being attached"),
        shot("programs"),
        press(PROGRAMS, "Cancel"),
        shows(PROGRAMS, ["Click a program"], ["Cancel", "attaching"], "the pressed Cancel stops attaching"),
        type_text(PROGRAMS, "programs-search", "no such program"),
        shows(PROGRAMS, ["No matching programs"], [], "a search without a program says so"),
        refused("ChooseProgram", #{ source: "no/such/program.mo" }, "there is no program"),

        act("FocusPanel", #{ id: TOOLS }),
        form(TOOLS, |v| v.brush == "off" && v.script_tool == "off", "nothing is armed at first"),
        press(TOOLS, "Crater"),
        form(TOOLS, |v| v.brush == "crater", "the pressed brush is armed"),
        shows(TOOLS, ["Click stamps one crater"], [], "and the panel says what a click does"),
        type_text(TOOLS, "tools-radius.value", "12"),
        form(TOOLS, |v| v.radius == "12" && v.brush == "crater", "a typed radius reaches the brush"),
        refused("SetTerrainBrush", #{ radius: 5000.0 }, "is not between"),
        refused("SetTerrainBrush", #{ tool: "shovel" }, "no terrain brush"),
        form(TOOLS, |v| v.radius == "12" && v.brush == "crater", "a refused change leaves the brush alone"),
        act("SetTerrainBrush", #{ tool: "off" }),
        form(TOOLS, |v| v.brush == "off", "the brush is off again"),
        press(TOOLS, "Recover"),
        form(TOOLS, |v| v.script_tool == "recover", "the pressed script tool is armed"),
        shows(TOOLS, ["Click an object in the scene"], [], "and the panel says how to use it"),
        shot("tools"),
        refused("ArmScriptTool", #{ tool: "no_such_tool" }, "no script tool"),
        act("ArmScriptTool", #{ tool: "off" }),
        form(TOOLS, |v| v.script_tool == "off", "the script tool is off again"),

        act("FocusPanel", #{ id: CINEMATIC }),
        shows(CINEMATIC, ["Add camera here", "Restart", "Time"], ["This scene does not have exactly one camera path."], "the scene's camera path can be played"),
        form(CINEMATIC, |v| v.show_paths == "true" && v.rate == "1", "the paths are drawn and the rate is real time"),
        act("CameraPathTransport", #{ playing: false, seek_secs: 3.0, rate: 2.0 }),
        form(CINEMATIC, |v| v.seek_secs == "3.0" && v.rate == "2", "the path stops at the asked time"),
        refused("CameraPathTransport", #{ path: "/No/Such/Path", playing: true }, "no camera path"),
        shows(CINEMATIC, ["Play"], ["Pause"], "a stopped path can be played"),
        shot("cinematic"),
        press_id(CINEMATIC, "cinematic-play"),
        shows(CINEMATIC, ["Pause"], ["Play"], "the pressed Play plays it"),
        press_id(CINEMATIC, "cinematic-paths"),
        form(CINEMATIC, |v| v.show_paths == "false", "the pressed check hides the paths"),

        act("FocusPanel", #{ id: REVIEW }),
        shows(REVIEW, ["Active target chain", "nothing", "Inspection layers", "Select a body in the scene"], ["Collision geometry"], "without a selection there is no body to inspect"),
        form(REVIEW, |v| v["none/layers/joints"] == "false", "the joint layer is off"),
        act("EditPropertyRow", #{ panel: REVIEW, row: "none/layers/joints", value: "true" }),
        form(REVIEW, |v| v["none/layers/joints"] == "true", "the joint layer is switched on"),
        act("SetDiagnosticLayers", #{ enabled: false, layers: ["joints"] }),
        form(REVIEW, |v| v["none/layers/joints"] == "false", "and the panel follows a script that switches it off"),
        refused("EditPropertyRow", #{ panel: REVIEW, row: "none/layers/no_such_layer", value: "true" }, "shows no editable row"),
        shot("review"),
        act("FocusPanel", #{ id: STATUS }),
        shows(STATUS, ["Driving", "nothing, free flight", "Camera", "Controls"], ["Return to orbit"], "nothing is driven and no body is near"),
        shot("status"),

        once(|m| report_verdict(this.checks, "SCENE TOOL PANELS", "SCENE_TOOL_PANELS")),
    ])
}
