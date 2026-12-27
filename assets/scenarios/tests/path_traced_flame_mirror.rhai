// @timing presentation
// A mirror shows an engine's flame, so rays meet it and not only the camera.
//
// The flame stands outside the picture. The measured place on the ball reflects
// it, and is dark while the flame is hidden: nothing else gives light.
//
// The picture averages its samples until the view moves. Each step therefore
// changes the scene first and then looks through the other camera of the pair,
// which starts a new average.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "PATH TRACED FLAME MIRROR";
const VERDICT = "PATH_TRACED_FLAME_MIRROR";

const ROOT = "/FlameMirror";
const FLAME = "/Engine/Flame";
const CAMERAS = ["/Near", "/Back"];
const STEPS = [
    #{ name: "flame", flame: true },
    #{ name: "hidden flame", flame: false },
    #{ name: "flame again", flame: true },
];
const BRIGHT = 0.3;
const REGION = [780, 480, 40, 40];
const DARK = 0.05;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const AVERAGE_FRAMES = 60;
const MAX_PHASE_FRAMES = 1800;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.step = 0;
    this.measures = #{};
    this.checks = [];
    this.advance("settle");
}

fn judge(step, luma) {
    let label = "flame mirror, " + step.name + ": luma " + luma;
    print(label);
    if step.flame {
        this.checks.push(t_true(luma > BRIGHT, label + ", bright"));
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
        let at = if this.step < STEPS.len() { STEPS[this.step].name } else { "the end" };
        this.finish("timed out in phase " + this.phase + " at " + at);
        return;
    }
    if this.phase == "settle" {
        // The window shows a loading screen until the scene is ready.
        if query("GetReadiness").ready != true { return; }
        if this.frames < SETTLE_FRAMES { return; }
        if find_path(ROOT + FLAME) < 0 { return; }
        if !this.renderer_ready() { return; }
        this.advance("change");
        return;
    }
    let step = STEPS[this.step];
    if this.phase == "change" {
        let written = cmd("SetSceneView", #{ batches: [#{ target: find_path(ROOT + FLAME),
            writes: [#{ property: "visibility", value: #{ Bool: #{ value: step.flame } } }] }] });
        if written.status != "applied" { this.finish(step.name + ": the visibility was not written: " + written); return; }
        this.advance("look");
        return;
    }
    if this.phase == "look" {
        if this.frames < CHANGE_FRAMES { return; }
        // The renderer judges a medium when it is shown.
        if !this.renderer_ready() { return; }
        let looked = this.window_command("look", "SetUserCamera", #{ name: ROOT + CAMERAS[this.step % 2] });
        if looked == () { return; }
        if looked.ok != true { this.finish(step.name + ": SetUserCamera refused: " + looked.error); return; }
        this.advance("average");
        return;
    }
    if this.phase == "average" {
        if this.frames < AVERAGE_FRAMES { return; }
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
    if this.step == STEPS.len() { this.finish(""); return; }
    this.advance("change");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
