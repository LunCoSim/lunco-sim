// @timing presentation
// The air between the camera and what it sees, drawn by the rasterizer. Three
// scenes run this file, with black boards at 1, 10 and 50 km, smoke, a half
// see-through board, a board of a lit WESL shader, a board behind clear glass, and
// black ground seen from 400 km:
//   raster_air      the Earth site of path_traced_air, which has air
//   raster_air_flat the same air over a flat scene, which names the body
//   raster_vacuum   negative case: no site, so no air
//
// A black board shows the light of the air before it and nothing else. The path
// tracer draws the same boards in path_traced_air, and both renderers use one
// air, so their pictures agree.
const TEST_KIND = "editor";
const TITLE = "RASTER AIR";
const VERDICT = "RASTER_AIR";

const ROOT = "/AirTest";
const STEPS = ["Near", "Mid", "Far", "Horizon", "ThroughSmoke", "SeeThrough", "Wesl", "Glass", "High"];
const TOLERANCE = 0.015;
const LIT = 0.05;
const REGION = [780, 480, 40, 40];
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 10;
const DRAWN_FRAMES = 20;
const MAX_PHASE_FRAMES = 900;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness", "ReadSky"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.step = 0;
    this.kind = "";
    this.sky = ();
    this.measures = #{};
    this.checks = [];
    this.advance("settle");
}

// Mean luma of the same views in path_traced_air. Wesl is the view Mid with a WESL shader, and
// Glass is Mid through a pane at 5 km: the air before the pane is there once.
fn traced() { #{ Near: 0.236, Mid: 0.530, Far: 0.616, Horizon: 0.636, ThroughSmoke: 0.461, Wesl: 0.530, Glass: 0.530 } }

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn judge_vacuum() {
    for step in STEPS {
        let luma = this.measures[step].mean_luma;
        this.check(luma < 0.005, step + " is black without air: " + luma);
    }
}

fn judge_air() {
    let expected = traced();
    for step in expected.keys() {
        let luma = this.measures[step].mean_luma;
        this.check(abs(luma - expected[step]) < TOLERANCE, step + ", " + luma + ", is as the path tracer draws it, " + expected[step]);
    }
    let near = this.measures["Near"];
    this.check(near.mean_rgb[2] > 1.1 * near.mean_rgb[0], "thin haze is blue: " + near.mean_rgb);

    // Half of it is the air before 10 km and half the air before 50 km. Without
    // haze of its own the board would be darker than the air at 10 km.
    let mid = this.measures["Mid"].mean_luma;
    let far = this.measures["Far"].mean_luma;
    let through = this.measures["SeeThrough"].mean_luma;
    this.check(through > mid + 0.02 && through < far - 0.02, "a half see-through board, " + through + ", is between 10 km, " + mid + ", and 50 km, " + far);

    let high = this.measures["High"];
    this.check(high.mean_luma > 0.1 && high.mean_luma < far, "the ground from 400 km has haze: " + high.mean_luma);
    this.check(high.mean_rgb[2] > 1.1 * high.mean_rgb[0], "the ground from 400 km is blue: " + high.mean_rgb);
}

fn judge() {
    for step in STEPS {
        print("air " + this.kind + " " + step + ": luma " + this.measures[step].mean_luma + " rgb " + this.measures[step].mean_rgb);
    }
    if this.kind == "air" {
        this.check(this.sky.sky != () && this.sky.problem == (), "the scene has a sky: " + this.sky);
        this.judge_air();
    } else {
        this.check(this.sky.sky == (), "the scene has no sky: " + this.sky.sky);
        this.judge_vacuum();
    }
}

fn advance(phase) {
    this.phase = phase;
    this.frames = 0;
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.check(false, problem); }
    this.phase = "done";
    report_verdict(this.checks, TITLE, VERDICT);
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measures[evt.value.request] = evt.value; }
    if evt.name == "viewport.image.failed" { this.finish("capture failed: " + evt.value.error); }
}

// Whether the rasterizer is ready to be measured.
fn renderer_ready() {
    let status = this.window_query("renderer", "GetOfflineRecordingStatus", #{});
    if status == () { return false; }
    if status.ok == false { this.finish("the renderer state cannot be read: " + status); return false; }
    if status.renderer_error != () { this.finish("the renderer refused the scene: " + status.renderer_error); return false; }
    if status.render_backend != "raster" { this.finish("the scene is drawn by " + status.render_backend); return false; }
    status.renderer_pending_reason == ()
}

fn sky_ready() {
    let answer = this.window_query("sky", "ReadSky", #{});
    if answer == () { return false; }
    if answer.ok == false { this.finish("the sky cannot be read: " + answer); return false; }
    this.sky = answer;
    // Without air there is no sky to wait for.
    if this.kind == "air" { answer.air && answer.settled } else { !answer.air }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    // Every phase counts window frames, so this test runs at 1x. The editor
    // runner asks for 64x at some point after the scene starts playing.
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES {
        this.finish("timed out in phase " + this.phase + " at " + STEPS[this.step] + " with the sky " + this.sky);
        return;
    }
    if this.phase == "settle" {
        if this.frames < SETTLE_FRAMES { return; }
        if find_path(ROOT + "/Ground") < 0 || find_path(ROOT + "/Scenario") < 0 { return; }
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = SETTLE_FRAMES; return; }
        if !this.renderer_ready() { return; }
        this.kind = if site_frame() != () || find_path(ROOT + "/InAir") >= 0 { "air" } else { "vacuum" };
        this.advance("look");
        return;
    }
    let step = STEPS[this.step];
    if this.phase == "look" {
        let looked = this.window_command("look", "SetUserCamera", #{ name: ROOT + "/" + step });
        if looked == () { return; }
        if looked.ok != true { this.finish(step + ": SetUserCamera refused: " + looked.error); return; }
        this.advance("sky");
        return;
    }
    if this.phase == "sky" {
        if this.frames < CHANGE_FRAMES { return; }
        if !this.sky_ready() || !this.renderer_ready() { return; }
        this.advance("draw");
        return;
    }
    if this.phase == "draw" {
        if this.frames < DRAWN_FRAMES { return; }
        let armed = this.window_command("measure", "MeasureScreenshot",
            #{ threshold: LIT, region: REGION, request: step });
        if armed == () { return; }
        if armed.ok != true { this.finish(step + ": MeasureScreenshot refused: " + armed.error); return; }
        this.advance("measured");
        return;
    }
    if !(step in this.measures) { return; }
    this.step += 1;
    if this.step == STEPS.len() {
        this.step -= 1;
        this.judge();
        this.finish("");
        return;
    }
    this.advance("look");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
