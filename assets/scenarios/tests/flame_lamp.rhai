// @timing presentation
// The light of a flame reaches a wall once, in either renderer.
//
// Two Twins run this scenario: `raster_flame_lamp` and `path_traced_flame_lamp`.
// The rasterizer lights the wall with the lamp only. The path tracer
// lights it with the flame, and leaves out the lamp that stands for that flame.
// While the flame is hidden it is not traced, and its lamp lights the wall. The
// free lamp has no relationship, so its light adds to that of the flame.
//
// The picture averages its samples until the view moves. Each step therefore
// changes the scene first and then looks through the other camera of the pair,
// which starts a new average.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "FLAME LAMP";
const VERDICT = "FLAME_LAMP";

const ROOT = "/FlameLamp";
const SOURCES = ["/Engine/Flame", "/Lamp", "/FreeLamp"];
const CAMERAS = ["/Near", "/Back"];
const TOLERANCE = 0.03;
const REGION = [780, 480, 40, 40];
const DARK = 0.05;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const AVERAGE_FRAMES = 120;
const MAX_PHASE_FRAMES = 1800;

// `same_as` and `brighter_than` name an earlier step.
fn steps_of(backend) {
    let flame = "/Engine/Flame";
    let steps = [
        #{ name: "nothing", show: [], dark: true },
        #{ name: "lamp", show: ["/Lamp"], middle: true },
        #{ name: "free lamp", show: ["/FreeLamp"], same_as: "lamp" },
    ];
    if backend == "path_tracer" {
        steps.push(#{ name: "flame", show: [flame], middle: true });
        steps.push(#{ name: "flame and lamp", show: [flame, "/Lamp"], same_as: "flame" });
        steps.push(#{ name: "flame and free lamp", show: [flame, "/FreeLamp"], brighter_than: "flame" });
        steps.push(#{ name: "lamp of a hidden flame", show: ["/Lamp"], same_as: "lamp" });
    } else {
        steps.push(#{ name: "flame", show: [flame], dark: true });
        steps.push(#{ name: "flame and lamp", show: [flame, "/Lamp"], same_as: "lamp" });
    }
    steps
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.step = 0;
    this.steps = [];
    this.backend = "";
    this.lumas = #{};
    this.measures = #{};
    this.checks = [];
    this.advance("settle");
}

fn judge(step, luma) {
    this.lumas[step.name] = luma;
    let label = "flame lamp " + this.backend + ", " + step.name + ": luma " + luma;
    print(label);
    if "dark" in step { this.checks.push(t_true(luma < DARK, label + ", dark")); }
    if "middle" in step {
        // Clear of black and of white, or equal lumas would prove nothing.
        this.checks.push(t_true(luma > 0.15 && luma < 0.85, label + ", in the middle of the scale"));
    }
    if "same_as" in step {
        let other = this.lumas[step.same_as];
        this.checks.push(t_true(abs(luma - other) <= TOLERANCE * other, label + ", as " + step.same_as + " " + other));
    }
    if "brighter_than" in step {
        let other = this.lumas[step.brighter_than];
        this.checks.push(t_true(luma > 1.1 * other, label + ", over " + step.brighter_than + " " + other));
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
        let at = if this.step < this.steps.len() { this.steps[this.step].name } else { "the end" };
        this.finish("timed out in phase " + this.phase + " at " + at);
        return;
    }
    if this.phase == "settle" {
        // The window shows a loading screen until the scene is ready.
        if query("GetReadiness").ready != true { return; }
        if this.frames < SETTLE_FRAMES { return; }
        for source in SOURCES { if find_path(ROOT + source) < 0 { return; } }
        if !this.renderer_ready() { return; }
        this.steps = steps_of(this.backend);
        this.advance("change");
        return;
    }
    let step = this.steps[this.step];
    if this.phase == "change" {
        let batches = [];
        for source in SOURCES {
            batches.push(#{ target: find_path(ROOT + source),
                writes: [#{ property: "visibility", value: #{ Bool: #{ value: source in step.show } } }] });
        }
        let written = cmd("SetSceneView", #{ batches: batches });
        if written.status != "applied" { this.finish(step.name + ": the visibility was not written: " + written); return; }
        this.advance("look");
        return;
    }
    if this.phase == "look" {
        if this.frames < CHANGE_FRAMES { return; }
        // The renderer judges a flame when it is shown.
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
    if this.step == this.steps.len() { this.finish(""); return; }
    this.advance("change");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
