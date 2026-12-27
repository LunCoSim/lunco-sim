// @timing presentation
// The path tracer refuses a surface shader that a ray cannot evaluate, and names its prim.
//
// One part shows at a time. The status must hold the prim path and the reason
// of the part, and no error for the one that can be drawn.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "PATH TRACED SURFACE REFUSED";
const VERDICT = "PATH_TRACED_SURFACE_REFUSED";

const ROOT = "/SurfaceRefused";
const STEPS = [
    #{ part: "/Undeclared", says: ["`/SurfaceRefused/Undeclared`", "strut_glow.wesl", "lunco.surface.v1", "hide the prim"] },
    #{ part: "/PixelWidth", says: ["`/SurfaceRefused/PixelWidth`", "path_traced_surface_refused/pixel_width.wesl:15: ", "uv_footprint"] },
    #{ part: "/BlockReader", says: ["`/SurfaceRefused/BlockReader`", "path_traced_surface_refused/block_reader.wesl:12: ", "only its arguments"] },
    #{ part: "/Fine", says: [] },
];
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const MAX_PHASE_FRAMES = 900;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.step = 0;
    this.checks = [];
    this.advance("settle");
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

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out in phase " + this.phase + " at " + STEPS[this.step].part); return; }
    if this.phase == "settle" {
        // The window shows a loading screen until the scene is ready.
        if query("GetReadiness").ready != true { return; }
        if this.frames < SETTLE_FRAMES { return; }
        for step in STEPS { if find_path(ROOT + step.part) < 0 { return; } }
        this.advance("change");
        return;
    }
    let step = STEPS[this.step];
    if this.phase == "change" {
        let batches = [];
        for other in STEPS {
            batches.push(#{ target: find_path(ROOT + other.part),
                writes: [#{ property: "visibility", value: #{ Bool: #{ value: other.part == step.part } } }] });
        }
        let written = cmd("SetSceneView", #{ batches: batches });
        if written.status != "applied" { this.finish(step.part + ": the visibility was not written: " + written); return; }
        this.advance("judge");
        return;
    }
    if this.frames < CHANGE_FRAMES { return; }
    let status = this.window_query("renderer", "GetOfflineRecordingStatus", #{});
    if status == () { return; }
    if status.ok == false { this.finish("the renderer state cannot be read: " + status); return; }
    if status.renderer_pending_reason != () { return; }
    let error = if status.renderer_error == () { "" } else { status.renderer_error };
    print("surface refused " + step.part + ": " + error);
    if step.says.is_empty() {
        this.checks.push(t_true(error == "", step.part + " is drawn: " + error));
    }
    for text in step.says {
        this.checks.push(t_true(error.contains(text), step.part + " is refused with \"" + text + "\": " + error));
    }
    this.step += 1;
    if this.step == STEPS.len() { this.finish(""); return; }
    this.advance("change");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
