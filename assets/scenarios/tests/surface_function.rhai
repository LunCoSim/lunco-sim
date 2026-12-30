// @timing presentation
// A surface that is a shader function looks like the standard material with the same values, in
// either renderer.
//
// Three Twins run this scenario. `raster_surface_function` and `path_traced_surface_function` show
// one scene: each plate is compared with a standard material, and the glowing one with the light
// that the lamp gives a grey plate, 1276 cd/m2. So the two renderers agree with one another.
// `path_traced_surface_rays` shows what only rays find: a mirror image, the light through a hole,
// and the light of the surface on another one.
//
// The picture averages its samples until the view moves. Each step therefore
// changes the scene first and then looks through the other camera of the pair,
// which starts a new average.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "SURFACE FUNCTION";
const VERDICT = "SURFACE_FUNCTION";

const ROOT = "/SurfaceTest";
const CAMERAS = ["/Near", "/Back"];
const TOLERANCE = 0.03;
const REGION = [780, 480, 40, 40];
const DARK = 0.05;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const AVERAGE_FRAMES = 120;
// Only scattered rays find the light of a shader function.
const SCATTERED_AVERAGE_FRAMES = 300;
const MAX_PHASE_FRAMES = 1800;

// `same_as` names an earlier step. `closed_by_raster` names one that only the rasterizer matches: it
// closes holes finer than a pixel, and rays still find the dark behind them. `edit` changes an input of a plate and keeps it.
const PLATES = [
    #{ name: "grey", show: ["/Reference", "/Lamp"], middle: true },
    #{ name: "function", show: ["/Function", "/Lamp"], same_as: "grey" },
    #{ name: "frost", show: ["/FrostReference", "/Lamp"], middle: true, darker_than: "grey" },
    #{ name: "function below the level", show: ["/Function", "/Lamp"], same_as: "frost",
       edit: #{ on: "/Function", property: "level_m", value: "0.8" } },
    #{ name: "mean of the cells", show: ["/PanelReference", "/Lamp"], middle: true, darker_than: "grey" },
    #{ name: "solar cells", show: ["/Panel", "/Lamp"], same_as: "mean of the cells" },
    #{ name: "glow", show: ["/Glow"], same_as: "grey" },
    #{ name: "worn finish without wear", show: ["/WornPlate", "/Lamp"], same_as: "mean of the cells" },
    #{ name: "metric solar cells", show: ["/MetricPanel", "/Lamp"], same_as: "mean of the cells" },
    #{ name: "mean of closed wire", show: ["/WireReference", "/Lamp"], middle: true, darker_than: "grey" },
    #{ name: "wire finer than a pixel", show: ["/FineWirePlate", "/Lamp"], closed_by_raster: "mean of closed wire" },
    #{ name: "hole between wires", show: ["/CoarseWirePlate", "/Lamp"], dark: true },
];
const RAYS = [
    #{ name: "glow", show: ["/Glow"], middle: true },
    #{ name: "glow in a mirror", show: ["/Mirror", "/GlowBehind"], same_as: "glow" },
    #{ name: "backdrop", show: ["/Backdrop", "/Lamp"], middle: true },
    #{ name: "backdrop through a hole", show: ["/Backdrop", "/Holed", "/Lamp"], same_as: "backdrop" },
    #{ name: "backdrop in the shadow of the rim", show: ["/Backdrop", "/Holed", "/Lamp"], dark: true,
       edit: #{ on: "/Holed", property: "hole_radius_m", value: "0.6" } },
    #{ name: "light of a ball", show: ["/Backdrop", "/Ball"], middle: true },
    #{ name: "light of a function", show: ["/Backdrop", "/FunctionBall"], same_as: "light of a ball", scattered: true },
];

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus", "GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.step = 0;
    this.steps = [];
    this.parts = [];
    this.backend = "";
    this.lumas = #{};
    this.measures = #{};
    this.checks = [];
    this.advance("settle");
}

fn judge(step, luma) {
    this.lumas[step.name] = luma;
    let label = "surface function " + this.backend + ", " + step.name + ": luma " + luma;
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
    if "closed_by_raster" in step {
        let other = this.lumas[step.closed_by_raster];
        let ok = if this.backend == "raster" { abs(luma - other) <= TOLERANCE * other } else { luma > DARK && luma < 0.95 * other };
        this.checks.push(t_true(ok, label + ", holes against " + step.closed_by_raster + " " + other));
    }
    if "darker_than" in step {
        let other = this.lumas[step.darker_than];
        this.checks.push(t_true(luma < 0.95 * other, label + ", under " + step.darker_than + " " + other));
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
        if find_path(ROOT + "/Scenario") < 0 { return; }
        this.steps = if find_path(ROOT + "/Mirror") < 0 { PLATES } else { RAYS };
        this.parts = [];
        for step in this.steps {
            for part in step.show { if !(part in this.parts) { this.parts.push(part); } }
        }
        for part in this.parts { if find_path(ROOT + part) < 0 { return; } }
        if !this.renderer_ready() { return; }
        this.advance("change");
        return;
    }
    let step = this.steps[this.step];
    if this.phase == "change" {
        if "edit" in step {
            let change = step.edit;
            let edited = cmd("SetObjectProperty", #{ entity_id: find_path(ROOT + change.on), property: change.property, value: change.value });
            if edited.ok != true { this.finish(step.name + ": SetObjectProperty refused: " + edited.error); return; }
        }
        let batches = [];
        for part in this.parts {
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
        // The renderer judges a surface when it is shown.
        if !this.renderer_ready() { return; }
        let looked = this.window_command("look", "SetUserCamera", #{ name: ROOT + CAMERAS[this.step % 2] });
        if looked == () { return; }
        if looked.ok != true { this.finish(step.name + ": SetUserCamera refused: " + looked.error); return; }
        this.advance("average");
        return;
    }
    if this.phase == "average" {
        let frames = if "scattered" in step { SCATTERED_AVERAGE_FRAMES } else { AVERAGE_FRAMES };
        if this.frames < frames { return; }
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
