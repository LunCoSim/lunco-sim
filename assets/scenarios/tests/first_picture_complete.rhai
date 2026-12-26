// @timing presentation
// A windowless picture shows a body in the first frame that draws it.
//
// The body is authored invisible and its shader is used by nothing else, so no
// frame has drawn it and no pipeline exists for it when the test shows it. The
// frame that shows it is measured, and a frame well after it. Both must show
// the same light: a pipeline that compiles in the background leaves the body
// out of the first of them.
//
// The simulation is held, so the two frames differ in nothing else. The region
// lies inside the body's silhouette; measured before the body is shown, it is
// the control that the region is dark without the body.
const TEST_KIND = "render-contract";

const BODY = "/FirstPicture/Shaded";
const REGION = [540, 260, 200, 200];
const THRESHOLD = 0.45;
const MAX_HIDDEN_LIT = 0.01;
const MIN_SHOWN_LIT = 0.99;
const MAX_LUMA_CHANGE = 0.02;
const MAX_LIT_CHANGE = 0.02;
// Real seconds: a windowless run draws frames as fast as it can.
const SETTLE_S = 3.0;
const LATER_FRAMES = 60;
const LATER_S = 2.0;
const TIMEOUT_S = 240.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.started = clock_snapshot().wall_elapsed_s;
    this.advance("settle");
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
    report_verdict(this.checks, "FIRST PICTURE COMPLETE", "FIRST_PICTURE_COMPLETE");
}

fn advance(phase) {
    this.phase = phase;
    this.since = clock_snapshot().wall_elapsed_s;
    this.waited = 0;
}

// Arm a measurement of the frame this update draws. False while the capture
// of an earlier request still occupies the target.
fn measure(request) {
    let armed = cmd("MeasureScreenshot", #{ threshold: THRESHOLD, region: REGION, request: request });
    if armed.status == "applied" { return true; }
    if armed.status == "pending" {
        this.finish("MeasureScreenshot was not armed in the frame it was asked for");
    } else if !armed.error.contains("pending") {
        this.finish("MeasureScreenshot refused: " + armed.error);
    }
    false
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    let now = clock_snapshot().wall_elapsed_s;
    if now - this.started > TIMEOUT_S { this.finish("timed out in phase " + this.phase); return; }

    if this.phase == "settle" {
        if find_path(BODY) < 0 || query("GetReadiness").ready != true { this.since = now; return; }
        if now - this.since < SETTLE_S { return; }
        let held = cmd("StepSimulation", #{ hold: true });
        if held.ok != true { this.finish("the simulation was not held: " + held); return; }
        this.advance("hidden");
        return;
    }
    if this.phase == "hidden" {
        if this.measure("hidden") { this.advance("hidden measured"); }
        return;
    }
    if this.phase == "hidden measured" {
        if !("hidden" in this.measures) { return; }
        // The measurement is armed first: when it is refused, the body is
        // still hidden and the next update asks again.
        if !this.measure("first") { return; }
        let shown = cmd("SetSceneView", #{ batches: [#{ target: find_path(BODY),
            writes: [#{ property: "visibility", value: #{ Bool: #{ value: true } } }] }] });
        if shown.status != "applied" { this.finish("the body was not shown: " + shown); return; }
        this.advance("first measured");
        return;
    }
    if this.phase == "first measured" {
        if !("first" in this.measures) || this.waited < LATER_FRAMES
            || now - this.since < LATER_S { return; }
        if this.measure("later") { this.advance("later measured"); }
        return;
    }
    if !("later" in this.measures) { return; }

    let hidden = this.measures["hidden"];
    let first = this.measures["first"];
    let later = this.measures["later"];
    print("first picture: hidden lit " + hidden.lit_fraction + " luma " + hidden.mean_luma
        + ", first lit " + first.lit_fraction + " luma " + first.mean_luma
        + ", later lit " + later.lit_fraction + " luma " + later.mean_luma);
    this.checks.push(t_max(hidden.lit_fraction, MAX_HIDDEN_LIT,
        "the region is dark while the body is hidden"));
    this.checks.push(t_true(later.lit_fraction >= MIN_SHOWN_LIT,
        "the shown body does not fill the region: lit " + later.lit_fraction));
    this.checks.push(t_max((first.lit_fraction - later.lit_fraction).abs(), MAX_LIT_CHANGE,
        "the first frame lights as much of the body as a later frame"));
    this.checks.push(t_max((first.mean_luma - later.mean_luma).abs(), MAX_LUMA_CHANGE,
        "the first frame shows the body as bright as a later frame"));
    this.finish("");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
