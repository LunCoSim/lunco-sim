// @timing presentation
// The orbit line and the axes of a prim are drawn at the prim, and go with it.
// The followed prim has no geometry, so every pixel gained by showing it
// belongs to its annotations.
const TEST_KIND = "editor";
const MAX_PHASE_FRAMES = 600;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["ReadExposures"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.frames = 0;
    this.waited = 0;
    this.answers = #{};
    this.measures = #{};
    this.checks = [];
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measures[evt.value.request] = evt.value; }
    if evt.name == "viewport.image.failed" { this.finish("capture failed: " + evt.value.error); }
}

fn answer(key, name, params) {
    if !(key in this.answers) {
        let r = this.window_command(key, name, params);
        if r == () { return (); }
        this.answers[key] = r;
    }
    this.answers[key]
}

fn measure(token) {
    let r = this.answer("measure_" + token, "MeasureScreenshot", #{ threshold: 0.05, request: token });
    if r == () { return false; }
    if !r.ok { this.finish("MeasureScreenshot refused: " + r.error); }
    r.ok
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "ORBIT ANNOTATIONS", "ORBIT_ANNOTATIONS");
}

fn enter(phase) { this.phase = phase; this.frames = 0; }

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    let frame = this.window_query("frame", "ReadExposures", #{ surface: "engine-health" });
    if frame != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out in phase " + this.phase); return; }
    let sat = find("/OrbitAnnotations/Sat");
    if this.phase == "settle" {
        if sat < 0 || world_pos(sat) == () || this.waited < 30 { return; }
        let follow = this.answer("follow", "FollowTarget", #{ target: sat });
        if follow == () { return; }
        // The scene's avatar arrives after its root is placed in the world;
        // until then the follow is refused, so ask again.
        if !follow.ok && follow.error.contains("embodiment") { this.answers.remove("follow"); return; }
        this.checks.push(t_true(follow.ok, "the Avatar follows the prim: " + follow));
        this.enter("shown");
    } else if this.phase == "shown" {
        if this.frames < 60 || !this.measure("shown") || !("shown" in this.measures) { return; }
        let hide = cmd("SetSceneView", #{ batches: [#{ target: sat,
            writes: [#{ property: "visibility", value: #{ Bool: #{ value: false } } }] }] });
        this.checks.push(t_true(hide.ok, "the prim is hidden: " + hide));
        this.enter("hidden");
    } else if this.phase == "hidden" {
        if this.frames < 10 || !this.measure("hidden") || !("hidden" in this.measures) { return; }
        let shown = this.measures.shown.lit_count;
        let hidden = this.measures.hidden.lit_count;
        this.checks.push(t_true(shown > hidden + 500,
            "the annotations light pixels and go with the prim: " + shown + " shown, " + hidden + " hidden"));
        this.finish("");
    }
}
