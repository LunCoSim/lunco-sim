// @timing presentation
// A picture without a window needs no mesh in view: the sky alone is a picture.
const TEST_KIND = "render-contract";

const REGION = [600, 100, 80, 40];
const LIT = 0.05;
// Real seconds: a windowless run draws frames as fast as it can.
const TIMEOUT_S = 90.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ReadSky"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.started = clock_snapshot().wall_elapsed_s;
    this.phase = "ready";
    this.refusal = "";
}

fn finish(checks) {
    if this.phase == "done" { return; }
    this.phase = "done";
    report_verdict(checks, "OFFSCREEN SKY ONLY", "OFFSCREEN_SKY_ONLY");
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.failed" { this.finish([t_true(false, "capture failed: " + evt.value.error)]); }
    if evt.name == "viewport.image.measured" {
        let rgb = evt.value.mean_rgb;
        this.finish([
            t_true(evt.value.lit_fraction == 1.0, "the sky fills the picture: lit " + evt.value.lit_fraction),
            t_true(rgb[2] > rgb[0], "the sky is blue: " + rgb),
        ]);
    }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if clock_snapshot().wall_elapsed_s - this.started > TIMEOUT_S {
        this.finish([t_true(false, "timed out in phase " + this.phase + ": " + this.refusal)]);
        return;
    }
    if this.phase == "ready" {
        if query("GetReadiness").ready != true { return; }
        let answer = this.window_query("sky", "ReadSky", #{});
        if answer == () || answer.ok == false || answer.sky == () || !answer.settled { return; }
        this.phase = "arm";
    }
    if this.phase == "arm" {
        let armed = this.window_command("measure", "MeasureScreenshot",
            #{ threshold: LIT, region: REGION, request: "sky" });
        if armed == () { return; }
        // The camera has not presented its first image yet.
        if armed.ok != true { this.refusal = armed.error; return; }
        this.phase = "measure";
    }
}

fn on_stop(me, ctx) {
    this.finish([t_true(false, "stopped in phase " + this.phase)]);
}
