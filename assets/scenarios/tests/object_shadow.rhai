// @timing presentation
// The shadow on a small object is the right size and holds still as the object
// moves. A 40 cm wall faces the camera with a 6 cm bar held 5 cm off it. Shadow
// ranges chosen for terrain put one texel at several centimetres, so the bar's
// shadow smears, sits beside its place and changes size with every small step.
//
// The object steps sideways, parallel to the image plane, so its picture only
// shifts: the lit area must not change. The light comes 60 degrees from the
// side, so the bar's shadow falls beside it, 6 cm by 30 cm plus the 2 mm
// thickness of the bar seen along the light: 11.9 % of the wall.
const TEST_KIND = "editor";
const MAX_PHASE_FRAMES = 600;
const STEPS = 8;
const STEP_M = 0.007;
const SHADOW_SHARE = 0.119;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["ReadExposures", "GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.frames = 0;
    this.waited = 0;
    this.step = 0;
    this.answers = #{};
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
    report_verdict(this.checks, "OBJECT SHADOW", "OBJECT_SHADOW");
}

fn enter(phase) { this.phase = phase; this.frames = 0; }

// Move the object `x` metres to the side.
fn pose(x) {
    let r = cmd("MoveEntity", #{ entity_id: find("/ObjectShadow/Object"), translation: [x, 0.0, 0.0] });
    if !r.ok { this.finish("MoveEntity refused: " + r.error); }
}

fn show(path, visible) {
    let r = cmd("SetSceneView", #{ batches: [#{ target: find(path),
        writes: [#{ property: "visibility", value: #{ Bool: #{ value: visible } } }] }] });
    if !r.ok { this.finish("SetSceneView refused: " + r.error); }
}

// Lit pixels of the capture `token`, or () until it is ready.
fn lit(token) {
    if !(token in this.answers) {
        // The lit wall is far brighter than its shadow and the interface.
        let r = this.window_command("measure_" + token, "MeasureScreenshot",
            #{ threshold: 0.45, region: [300, 60, 1000, 880], request: token });
        if r == () { return (); }
        if !r.ok { this.finish("MeasureScreenshot refused: " + r.error); return (); }
        this.answers[token] = r;
    }
    if token in this.measures { this.measures[token].lit_count } else { () }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    let frame = this.window_query("frame", "ReadExposures", #{ surface: "engine-health" });
    if frame != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out in phase " + this.phase); return; }
    if this.phase == "settle" {
        if this.waited < 30 || this.frames < 60 || find("/ObjectShadow/Object") < 0 { return; }
        // The view is covered until its first complete picture is drawn.
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = 60; return; }
        this.show("/ObjectShadow/Object/Bar", false);
        this.enter("wall");
        return;
    }
    if this.phase == "wall" {
        if this.frames < 10 || this.lit("wall") == () { return; }
        this.show("/ObjectShadow/Object/Bar", true);
        this.enter("step");
        return;
    }
    if this.phase == "step" {
        if this.frames < 10 || this.lit("step" + this.step) == () { return; }
        this.step += 1;
        if this.step == STEPS { this.judge(STEPS, 1.0 - SHADOW_SHARE); return; }
        this.pose(STEP_M * this.step);
        this.enter("step");
    }
}

fn judge(steps, expected) {
    let wall = this.lit("wall").to_float();
    let least = 1.0e12;
    let most = 0.0;
    let sum = 0.0;
    for step in 0..steps {
        let share = this.lit("step" + step).to_float() / wall;
        if share < least { least = share; }
        if share > most { most = share; }
        sum += share;
    }
    let mean = sum / steps.to_float();
    print("object shadow: wall " + wall + " px, lit share " + least + " to " + most + ", mean " + mean);
    this.checks.push(t_true(wall > 50000.0, "the wall is lit and in view: " + wall + " px"));
    this.checks.push(t_true(mean > expected - 0.01 && mean < expected + 0.01,
        "the shadow has the size of the bar: mean lit share " + mean));
    this.checks.push(t_true(most - least < 0.01, "the shadow keeps its size as the object moves: " + least + " to " + most));
    this.finish("");
}
