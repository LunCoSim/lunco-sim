// @timing presentation
// Point, spot and rectangle lights give the illuminance their photometry says.
//
// Each lamp stands 2 m in front of a matte wall and is built to light its
// middle with 1000 lx, the same as the directional reference lamp:
//   point and spot   lumens / 4 pi / distance^2 = 50265 / 12.566 / 4
//   rectangle        lumens / pi / distance^2 = 12566 / 3.1416 / 4
//   point at range   the same with the range window (1 - (d/r)^4)^2 = 0.5625
// One lamp shows at a time, and the wall must be as bright as under the
// reference. The card gives the reference its absolute value: it emits the
// luminance the wall must have, 0.5 * 1000 / pi = 159.155 cd/m2.
//
// Two Twins run this scenario. Under the path tracer every row runs. Under the
// rasterizer the card, the plate and the back of the rectangle are left out:
// its emission ignores the exposure, and a lamp there casts a shadow only when
// it is authored to. The same lamps against the same reference in both show
// that the renderers agree.
//
// The picture averages its samples until the view moves. Each step therefore
// changes the lamps first and then looks through the other camera, which
// starts a new average.
const TEST_KIND = "editor";
const TEST_REQUIRES = "ray_query";
const TITLE = "PATH TRACED LOCAL LIGHTS";
const VERDICT = "PATH_TRACED_LOCAL_LIGHTS";

const ROOT = "/LocalLights";
// Everything a step shows or hides.
const PARTS = ["/Wall", "/Card", "/Plate", "/Lamps/Reference", "/Lamps/Point", "/Lamps/PointWide",
    "/Lamps/PointRange", "/Lamps/PointShort", "/Lamps/PointUnshadowed", "/Lamps/Spot", "/Lamps/SpotAside",
    "/Lamps/Rect", "/Lamps/RectAway", "/Lamps/Headlight"];
// Share of the reference luma. The path tracer has noise; the raster area
// light is a fit.
const TOLERANCE_TRACED = 0.03;
const TOLERANCE_RASTER = 0.05;
const REGION = [780, 480, 40, 40];
const DARK = 0.05;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 20;
const AVERAGE_FRAMES = 30;
const MAX_PHASE_FRAMES = 900;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "GetOfflineRecordingStatus"], required_inputs: [] }
}

fn on_the_wall(name, lamp, expect) { #{ name: name, show: ["/Wall", "/Lamps/" + lamp], expect: expect } }
fn behind_the_plate(name, lamp) { #{ name: name, show: ["/Wall", "/Plate", "/Lamps/" + lamp], expect: "dark" } }

fn steps(backend) {
    let rows = [
        on_the_wall("reference", "Reference", "reference"),
        on_the_wall("point", "Point", "same"),
        on_the_wall("wide point", "PointWide", "same"),
        on_the_wall("point at half its range", "PointRange", "same"),
        on_the_wall("spot", "Spot", "same"),
        on_the_wall("rectangle", "Rect", "same"),
        on_the_wall("headlight", "Headlight", "brighter"),
        on_the_wall("wall beyond the range", "PointShort", "dark"),
        on_the_wall("wall outside the cone", "SpotAside", "dark"),
        #{ name: "no lamp", show: ["/Wall"], expect: "dark" },
    ];
    if backend == "path_tracer" {
        rows.push(#{ name: "card", show: ["/Card"], expect: "same" });
        rows.push(on_the_wall("wall behind the rectangle", "RectAway", "dark"));
        rows.push(behind_the_plate("plate before the point", "Point"));
        rows.push(behind_the_plate("plate before the spot", "Spot"));
        rows.push(behind_the_plate("plate before the rectangle", "Rect"));
        // Every light casts a shadow here, whatever inputs:shadow:enable says.
        rows.push(behind_the_plate("plate before the point without shadows", "PointUnshadowed"));
        // The plate rows are dark because of the plate.
        rows.push(on_the_wall("point without shadows", "PointUnshadowed", "same"));
    }
    rows
}

fn on_start(me, ctx) {
    this.step = 0;
    this.steps = [];
    this.backend = "";
    this.measures = #{};
    this.checks = [];
    this.reference = ();
    this.advance("settle");
}

fn judge(step, luma) {
    print("local lights " + this.backend + " " + step.name + ": luma " + luma);
    let tolerance = if this.backend == "path_tracer" { TOLERANCE_TRACED } else { TOLERANCE_RASTER };
    let label = "local lights " + this.backend + " " + step.name + ": luma " + luma;
    if step.expect == "reference" {
        this.reference = luma;
        // Clear of black and of white, or equal lumas would prove nothing.
        this.checks.push(t_true(luma > 0.2 && luma < 0.8, label + ", in the middle of the scale"));
    } else if step.expect == "same" {
        this.checks.push(t_true(abs(luma - this.reference) <= tolerance * this.reference,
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
