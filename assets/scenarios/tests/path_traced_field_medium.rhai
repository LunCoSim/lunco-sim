// @timing presentation
// A medium given as a function looks like the even medium it describes.
//
// The path tracer knows an even medium in closed form and follows a function in
// random steps. Each pair shows one after the other in the same place. The
// functions state twice their extinction as the majorant, and the slab with a
// gradient is as dense as the even one along the view only.
//
// The picture averages its samples until the view moves. Each step therefore
// changes the scene first and then looks through the other camera of its pair,
// which starts a new average.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "PATH TRACED FIELD MEDIUM";
const VERDICT = "PATH_TRACED_FIELD_MEDIUM";

const ROOT = "/FieldMedium";
// Everything a step shows or hides.
const PARTS = ["/Sun", "/Card", "/CardE", "/CardE2", "/Wall", "/WallE", "/WallE2", "/Slab", "/Disc", "/Around",
    "/Empty", "/Haze", "/HazeBack", "/Glow", "/Shade",
    "/FieldSlab", "/GradientSlab", "/FieldAround", "/FieldHazeBack", "/FieldGlow", "/FieldShade"];
const FRONT = ["/Near", "/Back"];
const SIDE = ["/Side", "/SideBack"];
// Share of the luma of the even medium.
const TOLERANCE = 0.02;
const REGION = [780, 480, 40, 40];
const DARK = 0.05;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
// Light reaches or leaves a medium by chance. The tone curve needs the noise of
// one pixel small, not only that of the region.
const MEDIUM_FRAMES = 120;
const MAX_PHASE_FRAMES = 1800;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness"], required_inputs: [] }
}

fn row(name, show, expect) {
    #{ name: name, show: show, expect: expect, cameras: FRONT, frames: MEDIUM_FRAMES }
}

fn traced_steps() {
    let rows = [
        row("even slab", ["/CardE", "/Slab"], "reference"),
        row("slab", ["/CardE", "/FieldSlab"], "same"),
        row("slab with a gradient", ["/CardE", "/GradientSlab"], "same"),
        row("card without a slab", ["/CardE"], "brighter"),
        row("even, camera inside", ["/CardE", "/Around"], "reference"),
        row("camera inside", ["/CardE", "/FieldAround"], "same"),
        row("even haze in the sun", ["/Sun", "/HazeBack"], "reference"),
        row("haze in the sun", ["/Sun", "/FieldHazeBack"], "same"),
        row("haze without the sun", ["/FieldHazeBack"], "dark"),
        row("even glow", ["/Glow"], "reference"),
        row("glow", ["/FieldGlow"], "same"),
        row("wall in even shade", ["/Sun", "/WallE", "/Shade"], "reference"),
        row("wall in the shade", ["/Sun", "/WallE", "/FieldShade"], "same"),
        row("wall without the shade", ["/Sun", "/WallE"], "brighter"),
    ];
    for i in 0..rows.len() {
        if rows[i].name.contains("shade") { rows[i].cameras = SIDE; }
    }
    rows
}

fn on_start(me, ctx) {
    this.step = 0;
    this.steps = [];
    this.measures = #{};
    this.checks = [];
    this.reference = ();
    this.advance("settle");
}

fn judge(step, luma) {
    let label = "field medium " + step.name + ": luma " + luma;
    print(label);
    if step.expect == "reference" {
        this.reference = luma;
        // Clear of black and of white, or equal lumas would prove nothing.
        this.checks.push(t_true(luma > 0.2 && luma < 0.8, label + ", in the middle of the scale"));
    } else if step.expect == "same" {
        this.checks.push(t_true(abs(luma - this.reference) <= TOLERANCE * this.reference,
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
        this.steps = traced_steps();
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
