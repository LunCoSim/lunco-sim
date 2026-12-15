// Script-owned screen values, as one windowed editor scene test.
//
// The Twin around this scene ships one interactive screen with two tabs, a
// plan form that opens and closes, a sowing date, a harvest and a caption. None
// of it is declared in Modelica or USD: the screen's state lives in
// `SetRuntimeUiValues`, which this script sets the way a Twin policy would,
// from the screen's own actions. The test reads the values back typed, drives
// the tabs, the form and a dropdown through real pointer input, and requires
// the simulation clock to keep running throughout. Rejected writes (unknown
// namespace, bad name, malformed time, bad format) must change nothing.
const TEST_KIND = "editor";

const TIMEOUT_TICKS = 3600;
const SCREEN = "field-screen";
const SURFACE = "field-screen";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: [], required_inputs: [] }
}

fn inspect() {
    let result = cmd("InspectRuntimeUiNodes", #{ surface: SURFACE });
    if result.ok == true { result.data } else { #{ nodes: [], issues: [], window: () } }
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

fn values() {
    let result = cmd("InspectRuntimeUiValues", #{ namespace: SCREEN });
    if result.ok == true { result.data.values } else { #{} }
}

fn set_values(map) {
    cmd("SetRuntimeUiValues", #{ namespace: SCREEN, values: map })
}

fn rejected(result, needle) {
    result.ok != true && result.error.to_string().contains(needle)
}

fn on_start(me, ctx) {
    this.phase = "setup";
    this.checks = [];
    this.waited = 0;
    this.start_tick = ();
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
        let open = values().plan_open;
        set_values(#{ plan_open: #{ Bool: open != true } });
    }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS {
        let view = inspect();
        this.finish("timed out in phase " + this.phase + "; values: " + values().to_string() + "; nodes: "
            + view.nodes.map(|n| n.id + "=" + n.text + " " + n.visible).to_string());
        return;
    }
    if this.phase == "setup" {
        // The screen's manifest is known a few frames after the Twin opens.
        let set = set_values(#{
            tab: #{ Text: "soil" },
            plan_open: #{ Bool: false },
            caption: #{ Text: "Field 3" },
            harvest: #{ Number: 4.25 },
            sown: #{ Timestamp: #{ utc: "2026-04-02T06:30:00+02:00", format: "%d %b %Y" } },
        });
        let form = cmd("SetRuntimeUiFormValues", #{ form_id: "plan", values: #{ crop: "" } });
        let rows = cmd("SetRuntimeUiDataSource", #{ namespace: SURFACE, source: "crops",
            items: [#{ key: "wheat", label: "Wheat" }, #{ key: "barley", label: "Barley" }] });
        if set.ok != true || form.ok != true || rows.ok != true { return; }
        for probe in [
            [cmd("SetRuntimeUiValues", #{ namespace: "no-such-screen", values: #{ caption: #{ Text: "x" } } }),
                "not a runtime surface namespace", "a namespace no surface declares is refused"],
            [set_values(#{ "bad name": #{ Text: "x" } }), "is not a value name", "a malformed value name is refused"],
            [set_values(#{ caption: #{ Text: "BROKEN" }, sown: #{ Timestamp: #{ utc: "02/04/2026", format: "" } } }),
                "is not an RFC 3339 time", "a malformed time is refused"],
            [set_values(#{ sown: #{ Timestamp: #{ utc: "2026-04-02T06:30:00Z", format: "%Q" } } }),
                "is not a strftime format", "a malformed date format is refused"],
        ] {
            this.checks.push(t_true(rejected(probe[0], probe[1]), probe[2] + ": " + probe[0]));
        }
        let stored = values();
        this.checks.push(t_true(stored.caption == "Field 3", "a refused write changes no value: " + stored.caption));
        this.checks.push(t_true(type_of(stored.plan_open) == "bool" && stored.plan_open == false, "a boolean reads back as a boolean"));
        this.checks.push(t_true(type_of(stored.harvest) == "f64" && stored.harvest == 4.25, "a number reads back as a number"));
        this.checks.push(t_true(stored.sown.utc == "2026-04-02T04:30:00Z" && stored.sown.text == "02 Apr 2026",
            "a timestamp reads back as its UTC instant and shown text: " + stored.sown));
        this.advance("shown");
        return;
    }
    if this.phase == "shown" {
        let view = inspect();
        // Buttons take their press callbacks a few frames after they mount.
        let ready = ["tab-soil", "tab-crops", "open-plan"].all(|id| node(view, id) != () && node(view, id).role == "button");
        if !ready || node(view, "screen-caption") == () || node(view, "screen-caption").text != "Field 3"
            || !shown(view, "page-soil") || shown(view, "page-crops") || shown(view, "plan-form") { return; }
        this.checks.push(t_true(true, "the caption, the soil tab and a closed plan form show with no Modelica or USD state"));
        this.start_tick = clock_snapshot().sim_tick;
        let pressed = cmd("PressRuntimeUiNode", #{ label: "Crops" });
        this.checks.push(t_true(pressed.ok == true, "the Crops tab can be pressed: " + pressed));
        this.advance("crops");
        return;
    }
    if this.phase == "crops" {
        let view = inspect();
        if values().tab != "crops" || !shown(view, "page-crops") || shown(view, "page-soil") { return; }
        this.checks.push(t_true(true, "pressing a tab selects it through a screen value"));
        let pressed = cmd("PressRuntimeUiNode", #{ label: "Plan" });
        this.checks.push(t_true(pressed.ok == true, "the Plan button can be pressed: " + pressed));
        this.advance("plan");
        return;
    }
    if this.phase == "plan" {
        let view = inspect();
        if values().plan_open != true || !shown(view, "plan-form") { return; }
        this.checks.push(t_true(node(view, "sown-text").text == "Sown 02 Apr 2026", "the date shows in its format: " + node(view, "sown-text").text));
        this.checks.push(t_true(node(view, "harvest-text").text == "Harvest 4.25 t/ha", "the number shows: " + node(view, "harvest-text").text));
        let opened = cmd("PressRuntimeUiNode", #{ id: "crop-pick" });
        this.checks.push(t_true(opened.ok == true, "the dropdown can be opened: " + opened));
        this.advance("dropdown");
        return;
    }
    if this.phase == "dropdown" {
        let option = labelled(inspect(), "Barley");
        if option == () || !option.visible { return; }
        let chosen = cmd("PressRuntimeUiNode", #{ label: "Barley" });
        this.checks.push(t_true(chosen.ok == true, "an option can be chosen: " + chosen));
        this.advance("chosen");
        return;
    }
    if this.phase == "chosen" {
        let form = cmd("InspectRuntimeUiForm", #{ form_id: "plan" });
        if form.ok != true || form.data.fields.crop != "barley" { return; }
        // Let the clock run on after the last interaction.
        if this.waited < 30 { return; }
        let clock = clock_snapshot();
        this.checks.push(t_true(clock.sim_tick > this.start_tick + 10,
            "the simulation kept running through tabs, the form and the dropdown: " + this.start_tick + " -> " + clock.sim_tick));
        this.checks.push(t_true(clock.virtual_paused != true, "the simulation clock was never paused"));
        let cleared = cmd("ClearRuntimeUiValues", #{ namespace: SCREEN, names: ["caption"] });
        let stored = values();
        this.checks.push(t_true(cleared.ok == true && stored.caption == () && stored.tab == "crops",
            "clearing one value keeps the others: " + stored));
        this.finish("");
    }
}
