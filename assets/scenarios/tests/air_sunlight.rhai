// @timing presentation
// The Sun's light on its way through the air, with the Sun 3 degrees high. Three
// scenes run this file:
//   air_sunlight_raster  the air of the Earth, drawn by the rasterizer
//   air_sunlight_traced  the same scene, path traced
//   air_sunlight_vacuum  negative case: no air
//
// Each point has the sunlight of its own height: a board near the ground is redder
// than one 3 km up, seen by one camera. And the scene throws its shadows into the
// air: a black board is darker behind air that a wall keeps the Sun off.
//
// Both renderers are compared with one table of values, which is of the path tracer.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "AIR SUNLIGHT";
const VERDICT = "AIR_SUNLIGHT";

const ROOT = "/SunTest";
const STEPS = ["Low", "High", "Open", "Shade"];
// Of the boards that show the air alone.
const TOLERANCE = 0.01;
// Of the grey boards. In the rasterizer the black ground does not keep the light of
// the picture under the horizon off them.
const LIT_TOLERANCE = 0.025;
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

// Mean luma, and red over blue, of the same views in air_sunlight_traced.
fn traced() { #{ Low: [0.282, 2.45], High: [0.553, 1.41], Open: [0.197, 1.03], Shade: [0.176, 0.91] } }

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn redness(step) {
    let rgb = this.measures[step].mean_rgb;
    rgb[0] / max(rgb[2], 0.0001)
}

fn judge_vacuum() {
    let low = this.measures["Low"].mean_luma;
    let high = this.measures["High"].mean_luma;
    this.check(low > 0.05 && abs(high - low) < 0.01, "without air the boards have one light: " + low + " and " + high);
    for step in ["Open", "Shade"] {
        let luma = this.measures[step].mean_luma;
        this.check(luma < 0.005, step + " is black without air: " + luma);
    }
}

fn judge_air() {
    let expected = traced();
    for step in STEPS {
        let luma = this.measures[step].mean_luma;
        let tolerance = if step == "Low" || step == "High" { LIT_TOLERANCE } else { TOLERANCE };
        this.check(abs(luma - expected[step][0]) < tolerance, step + ", " + luma + ", is as the path tracer draws it, " + expected[step][0]);
        let red = this.redness(step);
        this.check(abs(red - expected[step][1]) < 0.08 * expected[step][1], step + " has the colour of the path tracer, red over blue " + red + " and " + expected[step][1]);
    }
    this.check(this.redness("Low") > 1.5 * this.redness("High"), "the low Sun is redder near the ground, " + this.redness("Low") + ", than 3 km up, " + this.redness("High"));
    let open = this.measures["Open"].mean_luma;
    let shade = this.measures["Shade"].mean_luma;
    this.check(shade < open - 0.015, "the air in the shadow of the wall, " + shade + ", is darker than the air in the Sun, " + open);
}

fn judge() {
    for step in STEPS {
        print("sunlight " + this.kind + " " + step + ": luma " + this.measures[step].mean_luma + " rgb " + this.measures[step].mean_rgb);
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

// Whether the renderer is ready to be measured.
fn renderer_ready() {
    let status = this.window_query("renderer", "GetOfflineRecordingStatus", #{});
    if status == () { return false; }
    if status.ok == false { this.finish("the renderer state cannot be read: " + status); return false; }
    if status.renderer_error != () { this.finish("the renderer refused the scene: " + status.renderer_error); return false; }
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
        this.kind = if find_path(ROOT + "/InAir") >= 0 { "air" } else { "vacuum" };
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
