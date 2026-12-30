// @timing presentation
// The same cloud is as bright in the rasterizer as in the path tracer.
//
// Four Twins run this scenario: `path_traced_mist` and `raster_mist` with the fog of
// `mist.wesl`, `path_traced_smoke` and `raster_smoke` with the cloud of `smoke.wesl`. Matte
// walls of known reflectance stand in the same sunlight, and both renderers show them
// alike. The brightness of the cloud is given as the reflectance of the wall that would look
// the same, so neither the tone curve nor the exposure is in it.
//
// The path tracer sets the number. `cloud_light.wesl` holds the value that brings the
// rasterizer to it.
//
// The path tracer also shows that the dense cloud throws a shadow. A plate throws one on
// either cloud in both renderers.
//
// The picture averages its samples until the view moves. Each step therefore
// changes the scene first and then looks through the other camera of its pair,
// which starts a new average.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "CLOUD BRIGHTNESS";
const VERDICT = "CLOUD_BRIGHTNESS";

// `walls` are the reflectances of Wall1 to Wall4. `reflectance` is that of the cloud, as the
// path traced Twin prints it.
// `card` says whether the scene has a card for the shadow of the cloud.
const CLOUDS = [
    #{ root: "/MistTest", walls: [0.005, 0.01, 0.02, 0.04], reflectance: 0.01256, card: false },
    #{ root: "/SmokeTest", walls: [0.1, 0.2, 0.4, 0.8], reflectance: 0.2051, card: true },
];
const TOLERANCE_TRACED = 0.05;
const TOLERANCE_RASTER = 0.1;

// Everything a step shows or hides.
const PARTS = ["/Sun", "/Base", "/Cloud", "/Plate", "/Wall1", "/Wall2", "/Wall3", "/Wall4"];
const FRONT = ["/Near", "/Back"];
const SIDE = ["/Side", "/SideBack"];

// Some 4 to 7 m of the cloud, so its billows even out.
const REGION = [740, 440, 120, 120];
const DARK = 0.05;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const AVERAGE_FRAMES = 60;
// Light in a cloud scatters many times, and the samples of a pixel differ more.
const MEDIUM_FRAMES = 400;
// A shadow is far from its limit, so a rougher average will do.
const SHADOW_FRAMES = 100;
const MAX_PHASE_FRAMES = 1800;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness"], required_inputs: [] }
}

fn row(name, show, cameras, frames) { #{ name: name, show: show, cameras: cameras, frames: frames } }

fn steps_of(backend, card) {
    let steps = [
        row("wall 1", ["/Sun", "/Wall1"], FRONT, AVERAGE_FRAMES),
        row("wall 2", ["/Sun", "/Wall2"], FRONT, AVERAGE_FRAMES),
        row("wall 3", ["/Sun", "/Wall3"], FRONT, AVERAGE_FRAMES),
        row("wall 4", ["/Sun", "/Wall4"], FRONT, AVERAGE_FRAMES),
        row("no cloud", ["/Sun", "/Base"], FRONT, AVERAGE_FRAMES),
        row("cloud", ["/Sun", "/Base", "/Cloud"], FRONT, MEDIUM_FRAMES),
        row("cloud behind a plate", ["/Sun", "/Base", "/Cloud", "/Plate"], FRONT, SHADOW_FRAMES),
        row("cloud without the Sun", ["/Base", "/Cloud"], FRONT, AVERAGE_FRAMES),
    ];
    if card && backend == "path_tracer" {
        steps.push(row("card", ["/Sun", "/Card"], SIDE, AVERAGE_FRAMES));
        steps.push(row("card under the cloud", ["/Sun", "/Card", "/Cloud"], SIDE, SHADOW_FRAMES));
    }
    steps
}

fn on_start(me, ctx) {
    this.step = 0;
    this.steps = [];
    this.cloud = ();
    this.parts = [];
    this.backend = "";
    this.measures = #{};
    this.checks = [];
    this.lumas = #{};
    this.advance("settle");
}

// The reflectance of the wall that would show `luma`, between two of the four
// walls, or () outside them. Each wall reflects twice as much as the one before.
fn reflectance_of(luma, lumas, walls) {
    for i in 1..walls.len() {
        if luma >= lumas[i - 1] && luma <= lumas[i] {
            let share = (luma - lumas[i - 1]) / (lumas[i] - lumas[i - 1]);
            return walls[i - 1] * pow(2.0, share);
        }
    }
    ()
}

fn judge(step, luma) {
    this.lumas[step.name] = luma;
    let label = "cloud " + this.cloud.root + " " + this.backend + ", " + step.name + ": luma " + luma;
    print(label);
    if step.name == "no cloud" || step.name == "cloud without the Sun" {
        this.checks.push(t_true(luma < DARK, label + ", dark"));
    } else if step.name == "cloud" {
        let lumas = [];
        for i in 1..5 { lumas.push(this.lumas["wall " + i]); }
        let found = reflectance_of(luma, lumas, this.cloud.walls);
        let expected = this.cloud.reflectance;
        print("cloud " + this.cloud.root + " " + this.backend + ": reflectance " + found);
        let tolerance = if this.backend == "path_tracer" { TOLERANCE_TRACED } else { TOLERANCE_RASTER };
        this.checks.push(t_true(found != () && abs(found - expected) <= tolerance * expected,
            label + ", reflectance " + found + ", expected " + expected + "; the walls show " + lumas));
    } else if step.name == "cloud behind a plate" {
        this.checks.push(t_true(luma < 0.6 * this.lumas["cloud"], label + ", in the shade, without the plate " + this.lumas["cloud"]));
    } else if step.name == "card under the cloud" {
        // On the tone curve, 0.9 is about a third less light.
        this.checks.push(t_true(luma < 0.9 * this.lumas["card"], label + ", in the shade, without the cloud " + this.lumas["card"]));
    } else {
        // Clear of black and of white, or the walls would not tell anything.
        this.checks.push(t_true(luma > DARK && luma < 0.95, label + ", inside the scale"));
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
        for cloud in CLOUDS { if find_path(cloud.root) >= 0 { this.cloud = cloud; } }
        if this.cloud == () { return; }
        this.parts = PARTS;
        if this.cloud.card { this.parts += "/Card"; }
        for part in this.parts { if find_path(this.cloud.root + part) < 0 { return; } }
        if !this.renderer_ready() { return; }
        this.steps = steps_of(this.backend, this.cloud.card);
        this.advance("change");
        return;
    }
    let step = this.steps[this.step];
    if this.phase == "change" {
        let batches = [];
        for part in this.parts {
            batches.push(#{ target: find_path(this.cloud.root + part),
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
        let looked = this.window_command("look", "SetUserCamera", #{ name: this.cloud.root + step.cameras[this.step % 2] });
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
