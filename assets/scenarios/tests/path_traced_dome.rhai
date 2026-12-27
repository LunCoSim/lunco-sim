// @timing presentation
// A scene whose only light is its sky is path traced.
//
// The camera looks down at a mirror plate, which shows the white sky behind
// the camera. A black ball there darkens the plate only when the picture is
// traced: the rasterizer reflects the sky alone. A matte plate is lit by the
// sky too.
//
// The picture averages its samples until the view moves. Each step therefore
// changes the scene first and then looks through the other camera, which
// starts a new average.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "PATH TRACED DOME";
const VERDICT = "PATH_TRACED_DOME";

const ROOT = "/DomeOnly";
const PARTS = ["/Mirror", "/Matte", "/Ball"];
const LIT = 0.3;
const REGION = [780, 480, 40, 40];
const DARK = 0.05;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const AVERAGE_FRAMES = 30;
const MAX_PHASE_FRAMES = 900;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness"], required_inputs: [] }
}

fn steps(backend) {
    [
        #{ name: "mirror and sky", show: ["/Mirror"], lit: true },
        #{ name: "mirror and ball", show: ["/Mirror", "/Ball"], lit: false },
        #{ name: "matte and sky", show: ["/Matte"], lit: true },
    ]
}

fn on_start(me, ctx) {
    this.step = 0;
    this.steps = [];
    this.backend = "";
    this.measures = #{};
    this.checks = [];
    this.advance("settle");
}

fn judge(step, luma) {
    print("dome " + step.name + ": luma " + luma);
    this.checks.push(t_true(this.backend == "path_tracer", "the Twin selects the path tracer, not " + this.backend));
    this.checks.push(t_true(if step.lit { luma > LIT } else { luma < DARK }, "dome " + step.name + ": luma " + luma));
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
        if this.frames < SETTLE_FRAMES { return; }
        for part in PARTS { if find_path(ROOT + part) < 0 { return; } }
        // The window shows its loading screen until the sky picture is a cubemap.
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = SETTLE_FRAMES; return; }
        if !this.renderer_ready() { return; }
        this.steps = steps(this.backend);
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
        // The renderer judges a lamp when it is shown.
        if !this.renderer_ready() { return; }
        let camera = if this.step % 2 == 0 { "/Near" } else { "/Back" };
        let looked = this.window_command("look", "SetUserCamera", #{ name: ROOT + camera });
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
    if this.step == this.steps.len() { this.finish(""); return; }
    this.advance("change");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
