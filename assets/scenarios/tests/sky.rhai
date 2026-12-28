// @timing presentation
// The sky of the Earth, computed from its air. Three scenes run this file:
//   sky_raster         an Earth site, drawn by the rasterizer
//   sky_path_traced    the same scene, path traced
//   sky_moon           negative case: the same scene at a site on the Moon, which has no air
//
// The Sun's elevation comes from the date and the place. JPL Horizons gives
// 37.02 degrees at the authored epoch (see sun_from_site_epoch.rhai). The other
// dates put it at 2 and at -30 degrees by the Earth's rotation.
//
// ReadSky gives the numbers. The pictures show that both renderers use them: the
// zenith and its reflection in a mirror are blue, space and the night are black,
// and the limb of the Earth has a blue rim. Three telephoto pictures at the
// horizon show that both renderers see the sky with the texels of its picture.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "SKY";
const VERDICT = "SKY";

const ROOT = "/SkyTest";
const DAY_JD = 2460483.0841340744;
const LOW_JD = 2460482.9765;
const NIGHT_JD = 2460482.8790;
// Zenith luminance of Preetham's fit (1999) for turbidity 2 and the Sun at 37
// degrees, cd/m2. The fit is known to be bright for air this clear.
const PREETHAM_ZENITH = 3912.0;
const LIT = 0.05;
const REGION = [780, 480, 40, 40];
// Across the limb: 6 degrees high.
const LIMB = [780, 380, 40, 240];
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 10;
const AVERAGE_FRAMES = 30;
const MAX_PHASE_FRAMES = 900;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness", "ReadSky"], required_inputs: [] }
}

fn row(name, camera, jd, elevation, height) {
    #{ name: name, camera: camera, jd: jd, elevation: elevation, height: height, region: REGION }
}

fn steps() {
    if site_frame().body_id != 399 { return [row("moon", "/Up", DAY_JD, (), ())]; }
    let rows = [
        row("zenith", "/Up", DAY_JD, 37.02, 2.0),
        row("horizon", "/Horizon", DAY_JD, 37.02, 2.0),
        row("ground", "/Ground", DAY_JD, 37.02, 2.0),
        row("edge", "/Edge", DAY_JD, 37.02, 2.0),
        row("above", "/Above", DAY_JD, 37.02, 2.0),
        row("mirror", "/Reflection", DAY_JD, 37.02, 5.0),
        row("space", "/Space", DAY_JD, 37.02, 100000.0),
        row("orbit", "/Orbit", DAY_JD, 37.02, 400000.0),
        row("low sun", "/Horizon", LOW_JD, 2.0, 2.0),
        row("night", "/Up", NIGHT_JD, -30.0, 2.0),
    ];
    rows[7].region = LIMB;
    rows
}

fn on_start(me, ctx) {
    this.step = 0;
    this.steps = [];
    this.backend = "";
    this.measures = #{};
    this.skies = #{};
    this.checks = [];
    this.advance("settle");
}

fn luminance(light) { 0.2126 * light[0] + 0.7152 * light[1] + 0.0722 * light[2] }

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn judge(step, picture) {
    let answer = this.skies[step.name];
    print("sky " + this.backend + " " + step.name + ": picture " + picture.mean_rgb + " lit " + picture.lit_fraction + ", " + answer);
    let rgb = picture.mean_rgb;
    if step.name == "moon" {
        this.check(!answer.air, "a site on the Moon has no air");
        this.check(answer.sky == (), "a site on the Moon has no sky: " + answer.sky);
        this.check(answer.problem == (), "a body without air is no problem: " + answer.problem);
        this.check(picture.mean_luma < 0.01, "the Moon's sky is black: " + picture.mean_luma);
        return;
    }
    let sky = answer.sky;
    this.check(answer.problem == (), step.name + ": no problem: " + answer.problem);
    let zenith = luminance(sky.zenith_cd_m2);
    let light = luminance(sky.sky_illuminance_lux);
    if step.name == "zenith" {
        this.check(zenith > PREETHAM_ZENITH / 3.0 && zenith < PREETHAM_ZENITH, "zenith luminance " + zenith + " cd/m2");
        let horizon = luminance(sky.horizon_cd_m2);
        this.check(horizon > 1.5 * zenith, "the horizon, " + horizon + " cd/m2, is brighter than the zenith, " + zenith);
        // Clear skies give 10 to 20 klx of diffuse light.
        this.check(light > 8000.0 && light < 25000.0, "light of the sky " + light + " lx");
        this.check(rgb[2] > rgb[0] + 0.08, "the zenith is blue: " + rgb);
        this.ground_light = light;
        this.zenith_luma = picture.mean_luma;
    } else if step.name == "horizon" {
        this.check(picture.mean_luma > this.zenith_luma + 0.05,
            "the picture of the horizon, " + picture.mean_luma + ", is brighter than that of the zenith, " + this.zenith_luma);
    } else if step.name == "ground" {
        this.below_red = rgb[0] / rgb[2];
    } else if step.name == "edge" {
        this.edge_red = rgb[0] / rgb[2];
    } else if step.name == "above" {
        // The pictures lie 0.7 and 0.17 degrees below and 0.4 degrees above the level.
        let above_red = rgb[0] / rgb[2];
        let difference = this.below_red - above_red;
        print("horizon " + this.backend + ": red to blue " + [this.below_red, this.edge_red, above_red]);
        this.check(difference > 0.05, "red to blue in the sky, " + above_red + ", is less than on the far ground, " + this.below_red);
        this.check(abs(this.edge_red - this.below_red) < 0.15 * difference,
            "the horizon is sharp: red to blue " + this.edge_red + " just below it, " + this.below_red + " further down, " + above_red + " above");
    } else if step.name == "mirror" {
        this.check(rgb[2] > rgb[0] + 0.05, "a mirror shows the blue sky: " + rgb);
    } else if step.name == "space" {
        this.check(zenith < 1.0, "zenith luminance at 100 km " + zenith + " cd/m2");
        this.check(light < 0.01 * this.ground_light, "light of the sky at 100 km " + light + " lx");
        this.check(sky.sun_fraction[1] > 0.99, "the Sun is not dimmed at 100 km: " + sky.sun_fraction);
        this.check(picture.mean_luma < 0.02, "the sky is black at 100 km: " + picture.mean_luma);
    } else if step.name == "orbit" {
        this.check(picture.lit_fraction > 0.4 && picture.lit_fraction < 0.9,
            "the limb parts the lit Earth from black space: lit " + picture.lit_fraction);
        this.check(rgb[2] > rgb[0] + 0.05, "the limb is blue: " + rgb);
    } else if step.name == "low sun" {
        this.check(sky.sun_fraction[0] > 4.0 * sky.sun_fraction[1], "the low Sun is red: " + sky.sun_fraction);
        this.check(light > 500.0 && light < 5000.0, "light of the sky at a low Sun " + light + " lx");
    } else {
        this.check(sky.sun_fraction[0] == 0.0, "no sunlight at night: " + sky.sun_fraction);
        this.check(light < 0.001, "light of the sky at night " + light + " lx");
        this.check(sky.stars, "the night sky has stars");
        this.check(picture.mean_luma < 0.01, "the night is black at a daylight exposure: " + picture.mean_luma);
    }
}

fn advance(phase) {
    this.phase = phase;
    this.frames = 0;
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, TITLE, VERDICT);
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measures[evt.value.request] = evt.value; }
    if evt.name == "viewport.image.failed" { this.finish("capture failed: " + evt.value.error); }
}

// Whether the renderer is ready to be measured. It ends the test when it
// refuses the scene.
fn renderer_ready() {
    let status = this.window_query("renderer", "GetOfflineRecordingStatus", #{});
    if status == () { return false; }
    if status.ok == false { this.finish("the renderer state cannot be read: " + status); return false; }
    if status.renderer_error != () { this.finish("the renderer refused the scene: " + status.renderer_error); return false; }
    this.backend = status.render_backend;
    status.renderer_pending_reason == ()
}

// Whether the cameras show the sky of this step. The answer is kept for `judge`.
fn sky_ready(step) {
    let answer = this.window_query("sky", "ReadSky", #{});
    if answer == () { return false; }
    if answer.ok == false { this.finish("the sky cannot be read: " + answer); return false; }
    if !answer.settled { return false; }
    if step.elevation != () {
        if answer.sky == () { return false; }
        if abs(answer.sky.sun_elevation_deg - step.elevation) > 0.5 { return false; }
        // Heights are in steps of a tenth of a degree of the horizon's dip.
        if abs(answer.sky.height_m - step.height) > 10.0 + 0.02 * step.height { return false; }
    }
    this.skies[step.name] = answer;
    true
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    // Every phase counts window frames, so this test runs at 1x. The editor
    // runner asks for 64x at some point after the scene starts playing.
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES {
        let at = if this.step < this.steps.len() { this.steps[this.step].name } else { "the start" };
        this.finish("timed out in phase " + this.phase + " at " + at + " with the sky " + this.window_query("late", "ReadSky", #{}));
        return;
    }
    if this.phase == "settle" {
        if this.frames < SETTLE_FRAMES { return; }
        if find_path(ROOT + "/Mirror") < 0 || site_frame() == () { return; }
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = SETTLE_FRAMES; return; }
        if !this.renderer_ready() { return; }
        this.steps = steps();
        this.advance("date");
        return;
    }
    let step = this.steps[this.step];
    if this.phase == "date" {
        if this.step == 0 || this.steps[this.step - 1].jd != step.jd {
            let sought = cmd("SetCelestialClock", #{ epoch_jd: step.jd });
            if sought.ok != true { this.finish(step.name + ": SetCelestialClock refused: " + sought); return; }
        }
        this.advance("look");
        return;
    }
    if this.phase == "look" {
        let looked = this.window_command("look", "SetUserCamera", #{ name: ROOT + step.camera });
        if looked == () { return; }
        if looked.ok != true { this.finish(step.name + ": SetUserCamera refused: " + looked.error); return; }
        this.advance("sky");
        return;
    }
    if this.phase == "sky" {
        if this.frames < CHANGE_FRAMES { return; }
        if !this.sky_ready(step) { return; }
        if !this.renderer_ready() { return; }
        this.advance("average");
        return;
    }
    if this.phase == "average" {
        if this.frames < AVERAGE_FRAMES { return; }
        let armed = this.window_command("measure", "MeasureScreenshot",
            #{ threshold: LIT, region: step.region, request: step.name });
        if armed == () { return; }
        if armed.ok != true { this.finish(step.name + ": MeasureScreenshot refused: " + armed.error); return; }
        this.advance("measured");
        return;
    }
    if !(step.name in this.measures) { return; }
    this.judge(step, this.measures[step.name]);
    this.step += 1;
    if this.step == this.steps.len() { this.finish(""); return; }
    this.advance("date");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
