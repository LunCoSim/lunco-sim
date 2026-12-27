// @timing presentation
// Uniform media let through, scatter, emit and shade what their equations say.
//
// Every row is built to show the luminance of the reference, 500 / pi =
// 159.155 cd/m2, so equal rows need no knowledge of the tone curve:
//   slab            optical depth 2/m * 0.5 m = 1 before a card of e * reference
//   overlap         slab and disc, together 2, before e^2 * reference
//   inside          the camera in a sphere, 0.5/m * 2 m = 1 before e * reference
//   haze            the Sun behind the camera, E = 121330 lx, scattered once:
//                   albedo * E / (8 pi) * (1 - e^(-2 * 0.2)), albedo 0.1
//   haze, backward  Henyey-Greenstein g = -0.5 sends (1 - g) / (1 + g)^2 = 6
//                   times as much light back; albedo 0.1 / 6
//   glow            emission reference / 2 per metre, 2 m, no density
//   shade           a wall of e * reference in the shadow of optical depth 1
//
// Two Twins run this scenario. The rasterizer does not draw the shadow of a
// medium, and its emissive surfaces ignore the exposure, so it uses walls under
// the Sun in place of the cards and leaves the shade out.
//
// The picture averages its samples until the view moves. Each step therefore
// changes the scene first and then looks through the other camera of its pair,
// which starts a new average.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "UNIFORM MEDIUM";
const VERDICT = "UNIFORM_MEDIUM";

const ROOT = "/UniformMedium";
// Everything a step shows or hides.
const PARTS = ["/Sun", "/Card", "/CardE", "/CardE2", "/Wall", "/WallE", "/WallE2", "/Slab", "/Disc", "/Around",
    "/Empty", "/Haze", "/HazeBack", "/Glow", "/Shade"];
const FRONT = ["/Near", "/Back"];
const SIDE = ["/Side", "/SideBack"];
// Share of the reference luma.
const TOLERANCE_TRACED = 0.03;
const TOLERANCE_RASTER = 0.05;
const REGION = [780, 480, 40, 40];
const DARK = 0.05;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const AVERAGE_FRAMES = 30;
// Light reaches or leaves a medium by chance. The tone curve needs the noise of
// one pixel small, not only that of the region.
const MEDIUM_FRAMES = 400;
const MAX_PHASE_FRAMES = 1800;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness"], required_inputs: [] }
}

fn row(name, show, expect) {
    #{ name: name, show: show, expect: expect, cameras: FRONT, frames: AVERAGE_FRAMES }
}

fn traced_steps() {
    let rows = [
        row("card", ["/Card"], "reference"),
        row("wall", ["/Sun", "/Wall"], "same"),
        row("slab", ["/CardE", "/Slab"], "same"),
        row("card without its slab", ["/CardE"], "brighter"),
        row("overlap", ["/CardE2", "/Slab", "/Disc"], "same"),
        row("camera inside", ["/CardE", "/Around"], "same"),
        row("no density", ["/Card", "/Empty"], "same"),
        row("haze in the sun", ["/Sun", "/Haze"], "same"),
        row("backward haze", ["/Sun", "/HazeBack"], "same"),
        row("haze without the sun", ["/Haze"], "dark"),
        row("glow", ["/Glow"], "same"),
        row("wall in the shade", ["/Sun", "/WallE", "/Shade"], "same"),
        row("wall without the shade", ["/Sun", "/WallE"], "brighter"),
    ];
    for i in 0..rows.len() {
        if rows[i].name.contains("shade") { rows[i].cameras = SIDE; }
        for part in ["/Slab", "/Around", "/Haze", "/HazeBack"] {
            if part in rows[i].show { rows[i].frames = MEDIUM_FRAMES; }
        }
    }
    rows
}

fn raster_steps() {
    [
        row("wall", ["/Sun", "/Wall"], "reference"),
        row("slab", ["/Sun", "/WallE", "/Slab"], "same"),
        row("wall without its slab", ["/Sun", "/WallE"], "brighter"),
        row("overlap", ["/Sun", "/WallE2", "/Slab", "/Disc"], "same"),
        row("camera inside", ["/Sun", "/WallE", "/Around"], "same"),
        row("no density", ["/Sun", "/Wall", "/Empty"], "same"),
        row("haze in the sun", ["/Sun", "/Haze"], "same"),
        row("backward haze", ["/Sun", "/HazeBack"], "same"),
        row("glow", ["/Glow"], "same"),
    ]
}

fn on_start(me, ctx) {
    this.step = 0;
    this.steps = [];
    this.backend = "";
    this.measures = #{};
    this.checks = [];
    this.reference = ();
    this.advance("settle");
}

fn judge(step, luma) {
    let label = "uniform medium " + this.backend + " " + step.name + ": luma " + luma;
    print(label);
    let tolerance = if this.backend == "path_tracer" { TOLERANCE_TRACED } else { TOLERANCE_RASTER };
    if step.expect == "reference" {
        this.reference = luma;
        // Clear of black and of white, or equal lumas would prove nothing.
        this.checks.push(t_true(luma > 0.2 && luma < 0.8, label + ", in the middle of the scale"));
    } else if step.expect == "same" {
        this.checks.push(t_true(abs(luma - this.reference) <= tolerance * this.reference,
            label + ", as the reference " + this.reference));
    } else if step.expect == "brighter" {
        this.checks.push(t_true(luma > 1.1 * this.reference, label + ", over the reference " + this.reference));
    } else {
        this.checks.push(t_true(luma < DARK, label + ", dark"));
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

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    // Every phase counts window frames, so this test runs at 1x. The editor
    // runner asks for 64x at some point after the scene starts playing.
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES {
        let at = if this.step < this.steps.len() { this.steps[this.step].name } else { "the start" };
        this.finish("timed out in phase " + this.phase + " at " + at);
        return;
    }
    if this.phase == "settle" {
        // The window shows a loading screen until the scene is ready.
        if query("GetReadiness").ready != true { return; }
        if this.frames < SETTLE_FRAMES { return; }
        for part in PARTS { if find_path(ROOT + part) < 0 { return; } }
        if !this.renderer_ready() { return; }
        this.steps = if this.backend == "path_tracer" { traced_steps() } else { raster_steps() };
        this.advance("change");
        return;
    }
    let step = this.steps[this.step];
    if this.phase == "change" {
        let batches = [];
        for part in PARTS {
            batches.push(#{ target: find_path(ROOT + part),
                writes: [#{ property: "visibility", value: #{ Bool: #{ value: part in step.show } } }] });
        }
        let written = cmd("SetSceneView", #{ batches: batches });
        if written.status != "applied" { this.finish(step.name + ": the visibility was not written: " + written); return; }
        this.advance("look");
        return;
    }
    if this.phase == "look" {
        if this.frames < CHANGE_FRAMES { return; }
        // The renderer judges a medium when it is shown.
        if !this.renderer_ready() { return; }
        let looked = this.window_command("look", "SetUserCamera", #{ name: ROOT + step.cameras[this.step % 2] });
        if looked == () { return; }
        if looked.ok != true { this.finish(step.name + ": SetUserCamera refused: " + looked.error); return; }
        this.advance("average");
        return;
    }
    if this.phase == "average" {
        if this.frames < step.frames { return; }
        let armed = this.window_command("measure", "MeasureScreenshot",
            #{ threshold: DARK, region: REGION, request: step.name });
        if armed == () { return; }
        if armed.ok != true { this.finish(step.name + ": MeasureScreenshot refused: " + armed.error); return; }
        this.advance("measured");
        return;
    }
    if !(step.name in this.measures) { return; }
    this.judge(step, this.measures[step.name].mean_luma);
    this.step += 1;
    if this.step == this.steps.len() { this.finish(""); return; }
    this.advance("change");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
