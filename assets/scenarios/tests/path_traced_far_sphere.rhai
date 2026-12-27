// @timing presentation
// A path-traced reflection reaches a body a thousand kilometres away.
//
// The camera faces a mirror ball. A lit sphere stands 1000 km behind the
// camera, so the only way it reaches the picture is a ray that leaves the ball
// and travels that far. The middle of the ball shows it when it is there, and
// is dark when it is hidden. The ball reflects nine tenths of the light: the
// path tracer ends a path by its remaining light, so a ray that enters a ball
// that loses none would never end.
//
// The picture averages its samples until the view moves. Each step therefore
// changes the sphere first and then looks through the other camera, which
// starts a new average.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";

const FAR = "/FarSphere/Far";
const REGION = [760, 460, 80, 80];
const THRESHOLD = 0.45;
const MIN_LIT = 0.9;
const MAX_DARK = 0.01;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const AVERAGE_FRAMES = 30;
const MAX_PHASE_FRAMES = 900;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus"], required_inputs: [] }
}

fn steps() {
    [
        #{ name: "present", visible: true, camera: "Near" },
        #{ name: "hidden", visible: false, camera: "Back" },
        #{ name: "present again", visible: true, camera: "Near" },
    ]
}

fn on_start(me, ctx) {
    this.step = 0;
    this.measures = #{};
    this.checks = [];
    this.advance("settle");
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measures[evt.value.request] = evt.value; }
    if evt.name == "viewport.image.failed" { this.finish("capture failed: " + evt.value.error); }
}

fn advance(phase) {
    this.phase = phase;
    this.frames = 0;
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "PATH TRACED FAR SPHERE", "PATH_TRACED_FAR_SPHERE");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    // Every phase counts window frames, so this test runs at 1x. The editor
    // runner asks for 64x at some point after the scene starts playing.
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES {
        this.finish("timed out in phase " + this.phase + " of step " + steps()[this.step].name);
        return;
    }
    if this.phase == "settle" {
        if this.frames < SETTLE_FRAMES || find_path(FAR) < 0 { return; }
        let status = this.window_query("renderer", "GetOfflineRecordingStatus", #{});
        if status == () { return; }
        if status.ok == false { this.finish("the renderer state cannot be read: " + status); return; }
        if status.renderer_error != () { this.finish("the path tracer refused the scene: " + status.renderer_error); return; }
        if status.render_backend != "path_tracer" {
            this.finish("the Twin did not select the path tracer but " + status.render_backend);
            return;
        }
        if status.renderer_pending_reason != () { return; }
        this.advance("change");
        return;
    }
    let step = steps()[this.step];
    if this.phase == "change" {
        let written = cmd("SetSceneView", #{ batches: [#{ target: find_path(FAR),
            writes: [#{ property: "visibility", value: #{ Bool: #{ value: step.visible } } }] }] });
        if written.status != "applied" { this.finish(step.name + ": the visibility was not written: " + written); return; }
        this.advance("look");
        return;
    }
    if this.phase == "look" {
        if this.frames < CHANGE_FRAMES { return; }
        let looked = this.window_command("look", "SetUserCamera", #{ name: "/FarSphere/" + step.camera });
        if looked == () { return; }
        if looked.ok != true { this.finish(step.name + ": SetUserCamera refused: " + looked.error); return; }
        this.advance("average");
        return;
    }
    if this.phase == "average" {
        if this.frames < AVERAGE_FRAMES { return; }
        let armed = this.window_command("measure", "MeasureScreenshot",
            #{ threshold: THRESHOLD, region: REGION, request: step.name });
        if armed == () { return; }
        if armed.ok != true { this.finish(step.name + ": MeasureScreenshot refused: " + armed.error); return; }
        this.advance("measured");
        return;
    }
    if !(step.name in this.measures) { return; }
    let seen = this.measures[step.name];
    print("far sphere " + step.name + ": lit " + seen.lit_fraction + ", luma " + seen.mean_luma);
    this.checks.push(t_true(
        if step.visible { seen.lit_fraction >= MIN_LIT } else { seen.lit_fraction <= MAX_DARK },
        "far sphere " + step.name + ": the middle of the mirror ball is lit " + seen.lit_fraction));
    this.step += 1;
    if this.step == steps().len() { this.finish(""); return; }
    this.advance("change");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
