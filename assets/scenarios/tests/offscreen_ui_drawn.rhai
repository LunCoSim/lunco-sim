// @timing presentation
// A picture without a window shows the Twin's panel and the billboard labels when
// the run asks for them with `--record-ui`, as the runner of these tests does.
//
// The panel shows beside the scene in the workbench: it has the gate and the
// perspective of such a panel, and there is no workbench here.
//
// The button is found by its element id and its own rectangle is measured in
// the picture, so the test fails when the interface is laid out and not drawn.
// Each subject is measured shown and hidden, in the same place: hidden, the
// place is dark. A control its stylesheet hides is never reported as visible.
const TEST_KIND = "render-contract";

const SURFACE = "take-panel";
const CONTROL = "take-ready";
const HIDDEN_CONTROL = "take-hidden";
const LABEL = "/OffscreenUiDrawn/Site";
// Above the projected origin, where the label of `Site` is painted.
const LABEL_REGION = [560, 310, 160, 44];
const THRESHOLD = 0.35;
const MAX_DARK = 0.001;
// The button is filled with a light colour; a label is thin text on a dark chip.
const MIN_BUTTON_LIT = 0.6;
const MIN_LABEL_LIT = 0.02;
// Real seconds: a windowless run draws frames as fast as it can.
const SETTLE_S = 2.0;
const TIMEOUT_S = 240.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.started = clock_snapshot().wall_elapsed_s;
    this.checks = [];
    this.measured = ();
    this.region = ();
    this.advance("ready");
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measured = evt.value; }
    if evt.name == "viewport.image.failed" { this.finish("capture failed: " + evt.value.error); }
}

fn advance(phase) {
    this.phase = phase;
    this.since = clock_snapshot().wall_elapsed_s;
    this.armed = false;
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "OFFSCREEN UI DRAWN", "OFFSCREEN_UI_DRAWN");
}

// The lit part of `region` once the picture has settled, or () until then.
fn lit(region) {
    if clock_snapshot().wall_elapsed_s - this.since < SETTLE_S { return (); }
    if !this.armed {
        let armed = this.window_command("measure", "MeasureScreenshot",
            #{ threshold: THRESHOLD, region: region, request: this.phase });
        if armed == () { return (); }
        if armed.ok == true { this.armed = true; }
        else if !armed.error.contains("pending") { this.finish("MeasureScreenshot refused: " + armed.error); }
        return ();
    }
    if this.measured == () { return (); }
    let lit = this.measured.lit_fraction;
    this.measured = ();
    print("offscreen ui: " + this.phase + ": lit " + lit);
    lit
}

// A window command's data, or () while it is pending.
fn ask(name, params) {
    let result = this.window_command(name, name, params);
    if result == () { return (); }
    if result.ok != true { this.finish(name + " failed: " + result.error); return (); }
    result
}

fn show_label(shown) {
    let set = cmd("SetSceneView", #{ batches: [#{ target: find_path(LABEL),
        writes: [#{ property: "visibility", value: #{ Bool: #{ value: shown } } }] }] });
    if set.ok != true { this.finish("the label's visibility was not set: " + set); }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if clock_snapshot().wall_elapsed_s - this.started > TIMEOUT_S {
        this.finish("timed out in phase " + this.phase);
        return;
    }
    switch this.phase {
        "ready" => {
            if find_path(LABEL) < 0 || query("GetReadiness").ready != true { return; }
            this.advance("open");
        }
        "open" => {
            if this.ask("SetRuntimeUiValues", #{ namespace: SURFACE, values: #{ caption: #{ Text: "Ready" } } }) != () {
                this.advance("find");
            }
        }
        "find" => {
            let view = this.ask("InspectRuntimeUiNodes", #{ surface: SURFACE });
            if view == () || !ui_shown(view.data, CONTROL) { return; }
            this.checks.push(t_true(!ui_shown(view.data, HIDDEN_CONTROL),
                "a control hidden by its stylesheet is not reported as visible"));
            this.region = ui_node(view.data, CONTROL).rect.map(|side| side.to_int());
            this.advance("button shown");
        }
        "button shown" => {
            let lit = this.lit(this.region);
            if lit == () { return; }
            this.checks.push(t_true(lit >= MIN_BUTTON_LIT, "the button is drawn: lit " + lit));
            this.advance("close");
        }
        "close" => {
            if this.ask("ClearRuntimeUiValues", #{ namespace: SURFACE, names: [] }) != () { this.advance("closing"); }
        }
        "closing" => {
            let view = this.ask("InspectRuntimeUiNodes", #{ surface: SURFACE });
            if view != () && !ui_shown(view.data, CONTROL) { this.advance("button hidden"); }
        }
        "button hidden" => {
            let lit = this.lit(this.region);
            if lit == () { return; }
            this.checks.push(t_max(lit, MAX_DARK, "the button's place is dark once the panel is closed"));
            this.advance("label shown");
        }
        "label shown" => {
            let lit = this.lit(LABEL_REGION);
            if lit == () { return; }
            this.checks.push(t_true(lit >= MIN_LABEL_LIT, "the billboard label is drawn: lit " + lit));
            this.show_label(false);
            if this.phase != "done" { this.advance("label hidden"); }
        }
        "label hidden" => {
            let lit = this.lit(LABEL_REGION);
            if lit == () { return; }
            this.checks.push(t_max(lit, MAX_DARK, "the label's place is dark once its prim is hidden"));
            this.finish("");
        }
    }
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
