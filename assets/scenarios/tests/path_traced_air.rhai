// @timing presentation
// The air between the camera and what it sees, path traced. Three scenes run
// this file. All have black boards at 1, 10 and 50 km:
//   path_traced_air           an Earth site with its sky
//   path_traced_vacuum        negative case: no sky, so no air
//   path_traced_air_no_site   negative case: a sky without a site
//
// A black board shows the light of the air before it and nothing else. It gets
// brighter with distance and comes near to the sky at the horizon, which is the
// same air without an end. The air lets about a third of green light through over
// 10 km, less of blue and more of red: a white lamp at that distance is reddish.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "PATH TRACED AIR";
const VERDICT = "PATH_TRACED_AIR";

const ROOT = "/AirTest";
const STEPS = ["Near", "Mid", "Far", "Horizon", "Reflection", "ThroughSmoke", "Lit"];
const LIT = 0.05;
const REGION = [780, 480, 40, 40];
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 10;
const AVERAGE_FRAMES = 60;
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

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn judge_vacuum() {
    for step in STEPS {
        if step == "Lit" { continue; }
        let luma = this.measures[step].mean_luma;
        this.check(luma < 0.005, step + " is black without air: " + luma);
    }
    let lit = this.measures["Lit"];
    this.check(lit.mean_luma > 0.1, "the lamp lights its board: " + lit.mean_luma);
    this.check(abs(lit.mean_rgb[0] - lit.mean_rgb[2]) < 0.01, "the lamp is white without air: " + lit.mean_rgb);
}

fn judge_air() {
    let near = this.measures["Near"];
    let mid = this.measures["Mid"].mean_luma;
    let far = this.measures["Far"].mean_luma;
    let horizon = this.measures["Horizon"].mean_luma;
    this.check(near.mean_luma > 0.03, "1 km of air is seen: " + near.mean_luma);
    this.check(near.mean_rgb[2] > 1.1 * near.mean_rgb[0], "thin haze is blue: " + near.mean_rgb);
    this.check(mid > near.mean_luma + 0.05, "10 km, " + mid + ", is brighter than 1 km, " + near.mean_luma);
    this.check(far > mid + 0.02, "50 km, " + far + ", is brighter than 10 km, " + mid);
    this.check(far < horizon, "50 km, " + far + ", is darker than the sky above it, " + horizon);
    this.check(far > 0.8 * horizon, "50 km, " + far + ", fades into the sky above it, " + horizon);

    let mirror = this.measures["Reflection"].mean_luma;
    this.check(abs(mirror - mid) < 0.03 * mid, "a mirror shows the board at 10 km, " + mirror + ", as it is, " + mid);

    // An optical depth of 1 leaves 37 % of the light, which is more than half of
    // the encoded value.
    let smoke = this.measures["ThroughSmoke"].mean_luma;
    this.check(smoke < 0.8 * far && smoke > 0.4 * far, "black smoke, " + smoke + ", dims the haze behind it, " + far);

    let lit = this.measures["Lit"];
    this.check(lit.mean_luma > 0.1, "the lamp lights its board: " + lit.mean_luma);
    this.check(lit.mean_rgb[0] > 1.15 * lit.mean_rgb[2], "10 km of air redden the lamp: " + lit.mean_rgb);
}

fn judge() {
    for step in STEPS {
        print("air " + this.kind + " " + step + ": luma " + this.measures[step].mean_luma + " rgb " + this.measures[step].mean_rgb);
    }
    if this.kind == "air" {
        this.check(this.sky.sky != () && this.sky.problem == (), "the scene has a sky: " + this.sky);
        this.judge_air();
        return;
    }
    this.check(this.sky.sky == (), "the scene has no sky: " + this.sky.sky);
    if this.kind == "no site" {
        this.check(this.sky.problem != () && this.sky.problem.code == "sky-without-site", "the reason is named: " + this.sky.problem);
    }
    this.judge_vacuum();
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

// Whether the path tracer is ready to be measured. It ends the test when it
// refuses the scene.
fn renderer_ready() {
    let status = this.window_query("renderer", "GetOfflineRecordingStatus", #{});
    if status == () { return false; }
    if status.ok == false { this.finish("the renderer state cannot be read: " + status); return false; }
    if status.renderer_error != () { this.finish("the renderer refused the scene: " + status.renderer_error); return false; }
    if status.render_backend != "path_tracer" { this.finish("the scene is drawn by " + status.render_backend); return false; }
    status.renderer_pending_reason == ()
}

fn sky_ready() {
    let answer = this.window_query("sky", "ReadSky", #{});
    if answer == () { return false; }
    if answer.ok == false { this.finish("the sky cannot be read: " + answer); return false; }
    this.sky = answer;
    // Without a dome there is no sky to wait for.
    if this.kind == "vacuum" { !answer.authored } else { answer.authored && answer.settled }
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
        if find_path(ROOT + "/Lamp") < 0 || find_path(ROOT + "/Scenario") < 0 { return; }
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = SETTLE_FRAMES; return; }
        if !this.renderer_ready() { return; }
        this.kind = if find_path(ROOT + "/WithoutSite") >= 0 { "no site" }
            else if find_path(ROOT + "/Sky") >= 0 { "air" }
            else { "vacuum" };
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
        this.advance("average");
        return;
    }
    if this.phase == "average" {
        if this.frames < AVERAGE_FRAMES { return; }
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
