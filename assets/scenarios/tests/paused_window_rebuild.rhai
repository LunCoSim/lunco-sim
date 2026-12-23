// @timing presentation
// The window builds its scene again when an undo takes an attribute away, and a
// paused simulation publishes no later tick that would pose the new entities.
// Attach with RunScenarioAsset and params: #{ doc_id, subject, subject_path,
// point_path }. Reports its checks with PAUSED_WINDOW_REBUILD.
const TEST_KIND = "editor";
const PLACE_X_M = 30.0;
const TOLERANCE_M = 1.0;

fn on_start(me, ctx) {
    this = #{ phase: "place", checks: [], values: (), pose: (), replacements: 0,
        deadline: clock_snapshot().wall_elapsed_s + 40.0 };
}

fn report() {
    play();
    this.phase = "done";
    emit("PAUSED_WINDOW_REBUILD", this.checks);
}

// The subject's X in the window, once its Modelica values show that the entity
// read there is bound to the subject's identity.
fn presented_x(path) {
    let values = this.window_query("values", "ReadPresentationComponent",
        #{ paths: [path], component: "ModelicaVariables" });
    let pose = this.window_query("pose", "ReadPresentationComponent",
        #{ paths: [path], component: "Transform" });
    if values != () { this.values = values; }
    if pose != () { this.pose = pose; }
    if this.values == () || this.pose == () { return; }
    let bound = this.values.ok != false && this.values[path] != ();
    let shown = this.pose;
    this.values = ();
    this.pose = ();
    if !bound || shown.ok == false { return; }
    shown[path].translation[0]
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if clock_snapshot().wall_elapsed_s > this.deadline {
        this.checks.push(t_true(false, "paused window rebuild timed out at " + this.phase));
        this.report();
        return;
    }
    if this.phase == "place" {
        let moved = cmd("TransformEntity", #{ entity_id: ctx.subject,
            translation: [PLACE_X_M, 3.0, 5.0], rotation: [0.0, 0.0, 0.0, 1.0] });
        this.checks.push(t_true(moved.ok, "the subject accepts an interactive pose"));
        this.phase = "placed";
        return;
    }
    if this.phase == "placed" {
        let x = this.presented_x(ctx.subject_path);
        if x == () || abs(x - PLACE_X_M) > TOLERANCE_M { return; }
        pause();
        this.phase = "edit";
        return;
    }
    if this.phase == "edit" {
        if clock_snapshot().transport_playing { return; }
        let edited = cmd("ApplyUsdOps", #{ doc_id: ctx.doc_id,
            parent_gen: usd_document_generation(ctx.doc_id), label: "Describe a route point",
            ops: [#{ SetAttribute: #{ edit_target: "@runtime@", path: ctx.point_path,
                name: "doc", type_name: "string", value: "stop" }}] });
        this.checks.push(t_true(edited.ok, "a paused scene accepts an attribute edit"));
        this.phase = "undo";
        return;
    }
    let replacements = query("PresentationWorldStatus").stage_replacements;
    if this.phase == "undo" {
        this.replacements = replacements;
        let undone = cmd("UndoDocument", #{ doc_id: ctx.doc_id });
        this.checks.push(t_true(undone.ok, "a paused scene accepts an undo"));
        this.phase = "rebuilt";
        return;
    }
    if replacements == this.replacements { return; }
    let x = this.presented_x(ctx.subject_path);
    if x == () { return; }
    this.checks.push(t_true(abs(x - PLACE_X_M) <= TOLERANCE_M,
        "a paused window poses the subject it builds again where the simulation has it, at x " + x));
    this.checks.push(t_true(!clock_snapshot().transport_playing, "the simulation is still paused"));
    this.report();
}
