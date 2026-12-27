// @timing presentation
// A take with a medium whose majorant is below its extinction fails and names
// the prim; the same medium with a right majorant is recorded.
//
// Only an image of a take reads the counts of the path tracer.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "PATH TRACED MEDIUM MAJORANT";
const VERDICT = "PATH_TRACED_MEDIUM_MAJORANT";

const ROOT = "/MediumMajorant";
const STEPS = [
    #{ part: "/Right", says: [] },
    #{ part: "/Half", says: ["`/MediumMajorant/Half`", "above its majorant"] },
];
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const MAX_PHASE_FRAMES = 1800;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.step = 0;
    this.checks = [];
    this.recording = false;
    this.advance("settle");
}

fn advance(phase) {
    this.phase = phase;
    this.frames = 0;
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    if this.recording { cmd("StopOfflineRecording", #{}); }
    this.phase = "done";
    report_verdict(this.checks, TITLE, VERDICT);
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out in phase " + this.phase + " at " + STEPS[this.step].part); return; }
    if this.phase == "settle" {
        if query("GetReadiness").ready != true || this.frames < SETTLE_FRAMES { return; }
        for step in STEPS { if find_path(ROOT + step.part) < 0 { return; } }
        // The runner plays at 64 times the normal rate, and the first image would wait for
        // the backlog of the simulation.
        cmd("SetTimeTransport", #{ playing: true, rate: 1.0 });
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
        this.advance("arm");
        return;
    }
    if this.phase == "arm" && this.frames < CHANGE_FRAMES { return; }
    let status = this.window_query("renderer", "GetOfflineRecordingStatus", #{});
    if status == () { return; }
    if status.ok == false { this.finish("the state of the take cannot be read: " + status); return; }
    if this.phase == "arm" {
        if status.renderer_error != () { this.finish(step.part + " is refused before the take: " + status.renderer_error); return; }
        if status.renderer_pending_reason != () || status.active || status.pending { return; }
        cmd("StartOfflineRecording", #{ output_dir: "target/path-traced-medium-majorant" + step.part.to_lower(), fps: 25 });
        this.recording = true;
        this.advance("record");
        return;
    }
    // The answer may be from before the start: wait for an image or a failure.
    let failure = if status.failure == () { "" } else { status.failure };
    if failure == "" && !(status.active && status.frame_index.to_float() >= 1.0) { return; }
    print("medium majorant " + step.part + ": images " + status.frame_index + ", failure: " + failure);
    if step.says.is_empty() {
        this.checks.push(t_true(failure == "", step.part + " is recorded: " + failure));
    }
    for text in step.says {
        this.checks.push(t_true(failure.contains(text), step.part + " fails the take with \"" + text + "\": " + failure));
    }
    cmd("StopOfflineRecording", #{});
    this.recording = false;
    this.step += 1;
    if this.step == STEPS.len() { this.finish(""); return; }
    this.advance("change");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
