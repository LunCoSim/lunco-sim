// @timing presentation
// The path tracer samples a glowing volume as a light, and the picture keeps its mean.
//
// Two techniques find the light of a volume with VolumeLightAPI: rays sent toward it, and
// scattered rays that cross it. A wrong weight between them makes the picture brighter or
// darker, and still plausible. So the floor is compared with the closed form of a glowing
// sphere, and with the same volume without the schema, which only scattered rays find.
//
// The picture averages its samples until the view moves. Each step therefore
// changes the scene first and then looks through the other camera of the pair,
// which starts a new average.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "PATH TRACED FLAME LIGHT";
const VERDICT = "PATH_TRACED_FLAME_LIGHT";

const ROOT = "/FlameLight";
const PARTS = ["/Glow", "/GlowLight", "/Lamp", "/Engine/Flame", "/EngineLight/Flame", "/Plate", "/Smoke"];
const CAMERAS = ["/Near", "/Back"];
const TOLERANCE = 0.03;
const REGION = [780, 480, 40, 40];
const DARK = 0.05;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const AVERAGE_FRAMES = 120;
// Only scattered rays find a volume without the schema. The sphere covers a sixteenth of what
// they may hit, so the mean needs more samples to be within the tolerance after the encoding
// of the screen.
const SCATTERED_AVERAGE_FRAMES = 300;
const SCATTERED_ONLY = ["/Glow", "/Engine/Flame"];
// A quarter of the pixels is still black then without light samples.
const FEW_FRAMES = 4;
const MAX_PHASE_FRAMES = 1800;

// `same_as`, `darker_than` and `lit_like` name an earlier step. `lit_like` measures after a
// few samples: a pixel is lit when it has half the luma of that step.
const STEPS = [
    #{ name: "nothing", show: [], dark: true },
    #{ name: "lamp", show: ["/Lamp"], middle: true },
    #{ name: "sphere", show: ["/Glow"], same_as: "lamp" },
    #{ name: "sphere as a light", show: ["/GlowLight"], same_as: "lamp" },
    #{ name: "flame", show: ["/Engine/Flame"], middle: true },
    #{ name: "flame as a light", show: ["/EngineLight/Flame"], same_as: "flame" },
    #{ name: "flame behind a plate", show: ["/Engine/Flame", "/Plate"], darker_than: "flame" },
    #{ name: "flame as a light behind a plate", show: ["/EngineLight/Flame", "/Plate"], same_as: "flame behind a plate" },
    #{ name: "smoke at a flame", show: ["/Engine/Flame", "/Smoke"], middle: true },
    #{ name: "smoke at a flame as a light", show: ["/EngineLight/Flame", "/Smoke"], same_as: "smoke at a flame" },
    #{ name: "sphere, few samples", show: ["/Glow"], lit_like: "lamp", lit_below: 0.9 },
    #{ name: "sphere as a light, few samples", show: ["/GlowLight"], lit_like: "lamp", lit_above: 0.98 },
];

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.step = 0;
    this.lumas = #{};
    this.measures = #{};
    this.checks = [];
    this.advance("settle");
}

fn judge(step, measure) {
    let luma = measure.mean_luma;
    this.lumas[step.name] = luma;
    let label = "flame light, " + step.name + ": luma " + luma + ", lit " + measure.lit_fraction;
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
    if "darker_than" in step {
        let other = this.lumas[step.darker_than];
        this.checks.push(t_true(luma < 0.95 * other, label + ", under " + step.darker_than + " " + other));
    }
    if "lit_below" in step {
        this.checks.push(t_true(measure.lit_fraction < step.lit_below, label + ", grainy"));
    }
    if "lit_above" in step {
        this.checks.push(t_true(measure.lit_fraction > step.lit_above, label + ", smooth"));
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
    if status.render_backend != "path_tracer" { this.finish("this test is of the path tracer, not of " + status.render_backend); return false; }
    status.renderer_pending_reason == ()
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    // Every phase counts window frames, so this test runs at 1x. The editor
    // runner asks for 64x at some point after the scene starts playing.
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES {
        let at = STEPS[this.step].name;
        this.finish("timed out in phase " + this.phase + " at " + at);
        return;
    }
    if this.phase == "settle" {
        // The window shows a loading screen until the scene is ready.
        if query("GetReadiness").ready != true { return; }
        if this.frames < SETTLE_FRAMES { return; }
        for part in PARTS { if find_path(ROOT + part) < 0 { return; } }
        if !this.renderer_ready() { return; }
        this.advance("change");
        return;
    }
    let step = STEPS[this.step];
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
        let looked = this.window_command("look", "SetUserCamera", #{ name: ROOT + CAMERAS[this.step % 2] });
        if looked == () { return; }
        if looked.ok != true { this.finish(step.name + ": SetUserCamera refused: " + looked.error); return; }
        this.advance("average");
        return;
    }
    if this.phase == "average" {
        let few = "lit_like" in step;
        let scattered = step.show.some(|part| part in SCATTERED_ONLY);
        let frames = if few { FEW_FRAMES } else if scattered { SCATTERED_AVERAGE_FRAMES } else { AVERAGE_FRAMES };
        if this.frames < frames { return; }
        let threshold = if few { 0.5 * this.lumas[step.lit_like] } else { DARK };
        let armed = this.window_command("measure", "MeasureScreenshot",
            #{ threshold: threshold, region: REGION, request: step.name });
        if armed == () { return; }
        if armed.ok != true { this.finish(step.name + ": MeasureScreenshot refused: " + armed.error); return; }
        this.advance("measured");
        return;
    }
    if !(step.name in this.measures) { return; }
    this.judge(step, this.measures[step.name]);
    this.step += 1;
    if this.step == STEPS.len() { this.finish(""); return; }
    this.advance("change");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
