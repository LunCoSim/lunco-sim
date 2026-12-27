// @timing presentation
// Marched volumes drawn at full, half and quarter resolution.
//
// 1. A black bar stands before bright gas. Light on the bar's edge, or a dark rim in
//    the gas beside it, would change the count of pixels above a low or a high
//    brightness. The counts of the small images must be those of the full one.
// 2. A ball that shines only when it is drawn into a small image is the witness that
//    the setting has an effect.
// 3. A glowing cube shows through dark air drawn `behind` it, at every resolution, and
//    is covered when the air has the normal order.
// 4. A resolution that is not 1, 0.5 or 0.25 is an error that names the property.
const TEST_KIND = "editor";
const MAX_VIEW_FRAMES = 900;
const SETTLED_FRAMES = 60;
const SCENE = "/VolumeResolution/";
const REGION = [600, 300, 400, 300];
// Two edges of the bar, 300 pixels each, may move by one pixel.
const EDGE_PIXELS = 600;
// The graphics profile's bloom would lay the gas's glow over the whole bar. This much is
// too weak to see, and keeps the HDR picture that bloom needs.
const BLOOM = "0.0001";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "ListOpenDocuments", "RuntimeDiagnostics"], required_inputs: [] }
}

fn steps() {
    let steps = [];
    for value in ["1.0", "0.5", "0.25"] {
        steps.push(#{ resolution: value, camera: "Edges", threshold: 0.1, judge: "edges" });
        steps.push(#{ resolution: value, camera: "Edges", threshold: 0.6, judge: "edges" });
        steps.push(#{ resolution: value, camera: "Small", threshold: 0.5,
            judge: if value == "1.0" { "dark" } else { "bright" } });
        steps.push(#{ resolution: value, camera: "Order", threshold: 0.6, judge: "bright" });
    }
    steps.push(#{ resolution: "0.25", order: "normal", camera: "Order", threshold: 0.6, judge: "dark" });
    steps
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.steps = steps();
    this.step = 0;
    this.resolution = "1.0";
    this.order = "behind";
    this.frames = 0;
    this.full = #{};
    this.asked = false;
    this.measures = #{};
    this.checks = [];
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measures[evt.value.request] = evt.value; }
    if evt.name == "viewport.image.failed" { this.finish("capture failed: " + evt.value.error); }
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "VOLUME RESOLUTION", "VOLUME_RESOLUTION");
}

fn author(prim, name, type_name, value) {
    let doc = ();
    for open in query("ListOpenDocuments", #{}).open_documents {
        if open.origin != () && open.origin.path != ()
            && open.origin.path.ends_with("volume_resolution.usda") { doc = open.doc_id; }
    }
    if doc == () { this.finish("the scene document is not open"); return; }
    let r = cmd("ApplyUsdOp", #{ doc_id: doc, op: #{ SetAttribute: #{ edit_target: "@runtime@",
        path: SCENE + prim, name: name, type_name: type_name, value: value } } });
    if r.ok != true { this.finish(name + " was refused: " + r.error); }
}

fn begin() {
    let step = this.steps[this.step];
    if step.resolution != this.resolution {
        this.resolution = step.resolution;
        for ball in ["Gas", "Witness", "Air"] {
            this.author(ball, "lunco:surface:volumeResolution", "double", step.resolution);
        }
    }
    if "order" in step && step.order != this.order {
        this.order = step.order;
        this.author("Air", "lunco:surface:drawOrder", "token", "\"" + step.order + "\"");
    }
    if this.phase == "done" { return; }
    let r = cmd("SetUserCamera", #{ name: SCENE + step.camera });
    if !r.ok { this.finish("SetUserCamera refused: " + r.error); return; }
    this.phase = "look";
    this.asked = false;
    this.frames = 0;
}

fn judge(step, seen) {
    let share = seen.lit_fraction;
    let what = "resolution " + step.resolution + ", " + step.camera + ", brighter than "
        + step.threshold + ": " + seen.lit_count + " pixels, share " + share;
    print("volume resolution: " + what);
    if step.judge == "dark" { this.checks.push(t_true(share < 0.01, what + ", expected none")); return; }
    if step.judge == "bright" { this.checks.push(t_true(share > 0.1, what + ", expected light")); return; }
    let key = "" + step.threshold;
    if step.resolution == "1.0" {
        this.full[key] = seen.lit_count;
        this.checks.push(t_true(share > 0.4 && share < 0.95, what + ", expected gas and the bar"));
        return;
    }
    let change = abs(seen.lit_count - this.full[key]);
    this.checks.push(t_true(change <= EDGE_PIXELS,
        what + ", changed by " + change + " from full resolution, at most " + EDGE_PIXELS));
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.frames > MAX_VIEW_FRAMES { this.finish("timed out at step " + this.step); return; }
    if this.frames < SETTLED_FRAMES { return; }
    if this.phase == "settle" {
        if find(SCENE + "Flame") < 0 { return; }
        this.author("Environment", "lunco:env:bloomIntensity", "float", BLOOM);
        if this.phase != "done" { this.begin(); }
        return;
    }
    if this.phase == "refuse" {
        this.checks.push(t_true(refused(), "resolution 0.3 was not refused"));
        this.finish("");
        return;
    }
    let step = this.steps[this.step];
    let token = "step" + this.step;
    if !this.asked {
        let r = this.window_command("measure_" + token, "MeasureScreenshot",
            #{ threshold: step.threshold, region: REGION, request: token });
        if r == () { return; }
        if !r.ok { this.finish("MeasureScreenshot refused: " + r.error); return; }
        this.asked = true;
    }
    if !(token in this.measures) { return; }
    this.judge(step, this.measures[token]);
    this.step += 1;
    if this.step < this.steps.len() { this.begin(); return; }
    this.checks.push(t_true(!refused(), "the valid resolutions were refused"));
    this.author("Gas", "lunco:surface:volumeResolution", "double", "0.3");
    if this.phase == "done" { return; }
    this.phase = "refuse";
    this.frames = 0;
}

// Whether the runtime reports a volume resolution as malformed.
fn refused() {
    for finding in query("RuntimeDiagnostics", #{}).findings {
        if finding.code == "usd-shader-material-attribute"
            && finding.message.contains("lunco:surface:volumeResolution") { return true; }
    }
    false
}
