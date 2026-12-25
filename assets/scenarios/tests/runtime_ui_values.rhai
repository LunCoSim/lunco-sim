// Script-owned screen values, as one windowed editor scene test.
//
// The Twin around this scene ships one interactive screen with two tabs, a
// plan form that opens and closes, a sowing date, a harvest and a caption. None
// of it is declared in Modelica or USD: the screen's state lives in
// `SetRuntimeUiValues`, which this script sets the way a Twin policy would,
// from the screen's own actions. The test reads the values back typed, drives
// the tabs, the form and a dropdown through real pointer input, and requires
// the simulation clock to keep running throughout. Rejected writes (unknown
// namespace, bad name, malformed time, bad format) must change nothing. The
// window World owns the screen, so every wait counts its answers.
//
// At the end the test restarts the scene. Nothing publishes to the screen in
// the new scene, so it must stay hidden while its values can still be read;
// the first value set there must show the screen again with all of them.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 900;
const SCREEN = "field-screen";
const SURFACE = "field-screen";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures"], required_inputs: [] }
}

// A window command's result, or () while it is pending.
fn ask(key, name, params) {
    let result = this.window_command(key, name, params);
    if result != () { this.waited += 1; }
    result
}

// Run `calls` of `[name, params]` in order, one answer at a time. () until all
// are answered, then their results.
fn ask_all(calls) {
    let request = calls[this.results.len()];
    let result = this.ask("step", request[0], request[1]);
    if result == () { return (); }
    this.results.push(result);
    if this.results.len() < calls.len() { return (); }
    let all = this.results;
    this.results = [];
    all
}

fn inspect() {
    let result = this.ask("nodes", "InspectRuntimeUiNodes", #{ surface: SURFACE });
    if result == () { return (); }
    if result.ok == true {
        this.view = result.data;
    } else {
        this.view = #{ nodes: [], issues: [], window: () };
    }
    this.view
}

fn node(view, id) {
    for row in view.nodes { if row.id == id { return row; } }
    ()
}

fn shown(view, id) {
    let row = node(view, id);
    row != () && row.visible
}

fn labelled(view, label) {
    for row in view.nodes { if row.label == label && row.role == "button" { return row; } }
    ()
}

// The stored values, or () while the window has not answered.
fn values(key) {
    let result = this.ask(key, "InspectRuntimeUiValues", #{ namespace: SCREEN });
    if result == () { return (); }
    if result.ok == true {
        this.stored = result.data.values;
    } else {
        this.stored = #{};
    }
    this.stored
}

fn set_call(map) {
    ["SetRuntimeUiValues", #{ namespace: SCREEN, values: map }]
}

// The screen's policy writes without waiting for the answer.
fn set_values(map) {
    cmd("SetRuntimeUiValues", #{ namespace: SCREEN, values: map })
}

fn rejected(result, needle) {
    result.ok != true && result.error.to_string().contains(needle)
}

// Whether the screen shows and what it holds, or () while pending.
fn published() {
    let answer = this.window_query("published", "ReadExposures", #{ surface: SCREEN });
    if answer == () { return (); }
    this.waited += 1;
    if !("surfaces" in answer) || !(SCREEN in answer.surfaces) { return #{ visible: false, properties: #{} }; }
    answer.surfaces[SCREEN]
}

fn on_start(me, ctx) {
    this.phase = "begin";
    this.checks = [];
    this.waited = 0;
    this.start_tick = ();
    this.results = [];
    this.plan_presses = 0;
    this.view = ();
    this.stored = ();
}

fn advance(phase) {
    this.phase = phase;
    this.waited = 0;
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.phase = "done";
    report_verdict(this.checks, "RUNTIME UI VALUES", "RUNTIME_UI_VALUES");
}

// The screen's own policy: tabs and the plan button only change screen values.
fn on_event(me, evt, ctx) {
    if evt.name != "runtime.ui.action" { return; }
    let action = evt.value.action;
    if action == "screen.tab" {
        set_values(#{ tab: #{ Text: evt.value.parameters.tab } });
    } else if action == "screen.plan" {
        this.plan_presses += 1;
    }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    // Toggling reads the stored flag first.
    if this.plan_presses > 0 {
        let result = this.window_command("toggle", "InspectRuntimeUiValues", #{ namespace: SCREEN });
        if result != () {
            if result.ok == true {
                set_values(#{ plan_open: #{ Bool: result.data.values.plan_open != true } });
                this.plan_presses -= 1;
            }
        }
    }
    if this.waited > TIMEOUT_ANSWERS {
        let nodes = if this.view == () { () } else { this.view.nodes.map(|n| n.id + "=" + n.text + " " + n.visible) };
        this.finish("timed out in phase " + this.phase + "; values: " + this.stored + "; nodes: " + nodes);
        return;
    }
    if this.phase == "begin" {
        let stored = this.values("values");
        if stored == () { return; }
        this.advance(if stored.restarted == true { "restarted" } else { "setup" });
        return;
    }
    if this.phase == "restarted" {
        let screen = this.published();
        // Give a screen that would come back the time to do so.
        if screen == () || this.waited < 60 { return; }
        this.checks.push(t_true(screen.visible != true && !("tab" in screen.properties),
            "a screen that nothing publishes to in this scene stays hidden: " + screen));
        set_values(#{ caption: #{ Text: "Field 4" } });
        this.advance("shown-again");
        return;
    }
    if this.phase == "shown-again" {
        let screen = this.published();
        if screen == () || screen.visible != true { return; }
        this.checks.push(t_true(screen.properties.caption == "Field 4" && screen.properties.tab == "crops",
            "the first value set in the new scene shows the screen with the values it kept: " + screen.properties));
        this.finish("");
        return;
    }
    if this.phase == "setup" {
        // The screen's manifest is known a few frames after the Twin opens.
        let done = this.ask_all([
            set_call(#{
                tab: #{ Text: "soil" },
                plan_open: #{ Bool: false },
                caption: #{ Text: "Field 3" },
                harvest: #{ Number: 4.25 },
                sown: #{ Timestamp: #{ utc: "2026-04-02T06:30:00+02:00", format: "%d %b %Y" } },
            }),
            ["SetRuntimeUiFormValues", #{ form_id: "plan", values: #{ crop: "" } }],
            ["SetRuntimeUiDataSource", #{ namespace: SURFACE, source: "crops",
                items: [#{ key: "wheat", label: "Wheat" }, #{ key: "barley", label: "Barley" }] }],
        ]);
        if done == () || done.some(|result| result.ok != true) { return; }
        this.advance("refused");
        return;
    }
    if this.phase == "refused" {
        let done = this.ask_all([
            ["SetRuntimeUiValues", #{ namespace: "no-such-screen", values: #{ caption: #{ Text: "x" } } }],
            set_call(#{ "bad name": #{ Text: "x" } }),
            set_call(#{ caption: #{ Text: "BROKEN" }, sown: #{ Timestamp: #{ utc: "02/04/2026", format: "" } } }),
            set_call(#{ sown: #{ Timestamp: #{ utc: "2026-04-02T06:30:00Z", format: "%Q" } } }),
        ]);
        if done == () { return; }
        let expected = [
            ["not a runtime surface namespace", "a namespace no surface declares is refused"],
            ["is not a value name", "a malformed value name is refused"],
            ["is not an RFC 3339 time", "a malformed time is refused"],
            ["is not a strftime format", "a malformed date format is refused"],
        ];
        for i in 0..expected.len() {
            this.checks.push(t_true(rejected(done[i], expected[i][0]), expected[i][1] + ": " + done[i]));
        }
        this.advance("stored");
        return;
    }
    if this.phase == "stored" {
        let stored = this.values("values");
        if stored == () { return; }
        this.checks.push(t_true(stored.caption == "Field 3", "a refused write changes no value: " + stored.caption));
        this.checks.push(t_true(type_of(stored.plan_open) == "bool" && stored.plan_open == false, "a boolean reads back as a boolean"));
        this.checks.push(t_true(type_of(stored.harvest) == "f64" && stored.harvest == 4.25, "a number reads back as a number"));
        this.checks.push(t_true(stored.sown.utc == "2026-04-02T04:30:00Z" && stored.sown.text == "02 Apr 2026",
            "a timestamp reads back as its UTC instant and shown text: " + stored.sown));
        this.advance("shown");
        return;
    }
    if this.phase == "shown" {
        let view = this.inspect();
        if view == () { return; }
        // Buttons take their press callbacks a few frames after they mount.
        let ready = ["tab-soil", "tab-crops", "open-plan"].all(|id| node(view, id) != () && node(view, id).role == "button");
        if !ready || node(view, "screen-caption") == () || node(view, "screen-caption").text != "Field 3"
            || !shown(view, "page-soil") || shown(view, "page-crops") || shown(view, "plan-form") { return; }
        this.checks.push(t_true(!shown(view, "never-text"), "an element whose condition reads an unpublished value stays hidden"));
        this.checks.push(t_true(true, "the caption, the soil tab and a closed plan form show with no Modelica or USD state"));
        this.start_tick = clock_snapshot().sim_tick;
        this.advance("press-crops");
        return;
    }
    if this.phase == "press-crops" {
        let pressed = this.ask("press", "PressRuntimeUiNode", #{ label: "Crops" });
        if pressed == () { return; }
        this.checks.push(t_true(pressed.ok == true, "the Crops tab can be pressed: " + pressed));
        this.advance("crops");
        return;
    }
    if this.phase == "crops" {
        let view = this.inspect();
        if view != () { this.listed = view; this.phase = "crops-values"; }
        return;
    }
    if this.phase == "crops-values" {
        let stored = this.values("values");
        if stored == () { return; }
        let view = this.listed;
        if stored.tab != "crops" || !shown(view, "page-crops") || shown(view, "page-soil") {
            this.phase = "crops";
            return;
        }
        this.checks.push(t_true(true, "pressing a tab selects it through a screen value"));
        this.advance("press-plan");
        return;
    }
    if this.phase == "press-plan" {
        let pressed = this.ask("press", "PressRuntimeUiNode", #{ label: "Plan" });
        if pressed == () { return; }
        this.checks.push(t_true(pressed.ok == true, "the Plan button can be pressed: " + pressed));
        this.advance("plan");
        return;
    }
    if this.phase == "plan" {
        let view = this.inspect();
        if view != () { this.listed = view; this.phase = "plan-values"; }
        return;
    }
    if this.phase == "plan-values" {
        let stored = this.values("values");
        if stored == () { return; }
        let view = this.listed;
        if stored.plan_open != true || !shown(view, "plan-form") {
            this.phase = "plan";
            return;
        }
        this.checks.push(t_true(node(view, "sown-text").text == "Sown 02 Apr 2026", "the date shows in its format: " + node(view, "sown-text").text));
        this.checks.push(t_true(node(view, "harvest-text").text == "Harvest 4.25 t/ha", "the number shows: " + node(view, "harvest-text").text));
        this.advance("open-dropdown");
        return;
    }
    if this.phase == "open-dropdown" {
        let opened = this.ask("press", "PressRuntimeUiNode", #{ id: "crop-pick" });
        if opened == () { return; }
        this.checks.push(t_true(opened.ok == true, "the dropdown can be opened: " + opened));
        this.advance("dropdown");
        return;
    }
    if this.phase == "dropdown" {
        let view = this.inspect();
        if view == () { return; }
        let option = labelled(view, "Barley");
        if option == () || !option.visible { return; }
        this.advance("choose");
        return;
    }
    if this.phase == "choose" {
        let chosen = this.ask("press", "PressRuntimeUiNode", #{ label: "Barley" });
        if chosen == () { return; }
        this.checks.push(t_true(chosen.ok == true, "an option can be chosen: " + chosen));
        this.advance("chosen");
        return;
    }
    if this.phase == "chosen" {
        let form = this.ask("form", "InspectRuntimeUiForm", #{ form_id: "plan" });
        if form == () || form.ok != true || form.data.fields.crop != "barley" { return; }
        // Let the clock run on after the last interaction.
        if this.waited < 30 { return; }
        let clock = clock_snapshot();
        this.checks.push(t_true(clock.sim_tick > this.start_tick + 10,
            "the simulation kept running through tabs, the form and the dropdown: " + this.start_tick + " -> " + clock.sim_tick));
        this.checks.push(t_true(clock.virtual_paused != true, "the simulation clock was never paused"));
        this.advance("clear");
        return;
    }
    if this.phase == "clear" {
        let cleared = this.ask("clear", "ClearRuntimeUiValues", #{ namespace: SCREEN, names: ["caption"] });
        if cleared == () { return; }
        this.cleared = cleared;
        this.advance("cleared");
        return;
    }
    if this.phase == "cleared" {
        let stored = this.values("values");
        if stored == () { return; }
        this.checks.push(t_true(this.cleared.ok == true && stored.caption == () && stored.tab == "crops",
            "clearing one value keeps the others: " + stored));
        if this.checks.some(|check| check != "") { this.finish(""); return; }
        this.advance("mark");
        return;
    }
    if this.phase == "mark" {
        let marked = this.ask_all([set_call(#{ restarted: #{ Bool: true } })]);
        if marked == () { return; }
        cmd("RestartScene");
        this.phase = "done";
    }
}
