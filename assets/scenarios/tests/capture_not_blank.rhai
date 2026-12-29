// @timing presentation
// A window capture holds the picture that is on the screen.
//
// A capture that is lost on its way back from the GPU arrives as a black image,
// not as an error. A white wall in front of the camera is lit from the front;
// the capture must show it as bright pixels in the middle of the view.
//
// Negative case: with the wall hidden the same region is dark, and the check
// that accepts the lit picture must refuse it. The whole window is measured with
// the dark region: the interface around the view is still drawn, so a dark
// middle there is the scene and not a blank capture.
//
// `MeasureScreenshot` is not available in a `graphics` run, where the recorder
// owns the render target, and the capture under test is that of the window.
const TEST_KIND = "editor";
const MAX_PHASE_FRAMES = 600;
const LIT = 0.45;
const DRAWN = 0.1;
const LIT_SHARE = 0.05;

// The middle of the scene view, clear of the interface.
fn middle() { [500, 200, 600, 600] }

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["ReadExposures", "GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.frames = 0;
    this.answers = #{};
    this.measures = #{};
    this.checks = [];
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measures[evt.value.request] = evt.value; }
    if evt.name == "viewport.image.failed" { this.finish("capture failed: " + evt.value.error); }
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "CAPTURE NOT BLANK", "CAPTURE_NOT_BLANK");
}

fn enter(phase) { this.phase = phase; this.frames = 0; }

// The measurement `token`, or () until it is ready.
fn measure(token, params) {
    if !(token in this.answers) {
        params.request = token;
        let r = this.window_command("measure_" + token, "MeasureScreenshot", params);
        if r == () { return (); }
        if !r.ok { this.finish("MeasureScreenshot refused: " + r.error); return (); }
        this.answers[token] = r;
    }
    if token in this.measures { this.measures[token] } else { () }
}

fn shows_wall(image) { image.lit_fraction > LIT_SHARE }

fn describe(image) {
    "lit share " + image.lit_fraction + ", mean luminance " + image.mean_luma + ", brightest " + image.max_luma
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out in phase " + this.phase); return; }
    if this.phase == "settle" {
        if this.frames < 60 || find_path("/CaptureNotBlank/Wall") < 0 { return; }
        // The view is covered until its first complete picture is drawn.
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = 60; return; }
        this.enter("lit");
        return;
    }
    if this.phase == "lit" {
        let image = this.measure("lit", #{ threshold: LIT, region: middle() });
        if image == () { return; }
        print("CAPTURE lit: " + describe(image));
        this.checks.push(t_true(shows_wall(image), "the capture shows the lit wall: " + describe(image)));
        let r = cmd("SetSceneView", #{ batches: [#{ target: find_path("/CaptureNotBlank/Wall"),
            writes: [#{ property: "visibility", value: #{ Bool: #{ value: false } } }] }] });
        if !r.ok { this.finish("SetSceneView refused: " + r.error); return; }
        this.enter("dark");
        return;
    }
    if this.frames < 10 { return; }
    let image = this.measure("dark", #{ threshold: LIT, region: middle() });
    if image == () { return; }
    let window = this.measure("window", #{ threshold: DRAWN });
    if window == () { return; }
    print("CAPTURE dark: " + describe(image) + "; window: " + describe(window));
    this.checks.push(t_true(!shows_wall(image), "the same check refuses the dark view: " + describe(image)));
    this.checks.push(t_true(window.lit_count > 0, "the window around the dark view is still in the capture: " + describe(window)));
    this.finish("");
}
