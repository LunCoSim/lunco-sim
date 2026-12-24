// @timing presentation
// The authored drawing order of see-through surfaces. The camera is inside a
// dark, nearly opaque ball of air with a glowing cube ahead of it, one above
// and one below. The centre of the air is 30 m down, so by the depth of the
// centres it is behind the cube below only, and covers the other two.
//
// 1. `behind` on the air (authored): every cube shows, whatever the view.
// 2. `normal` on the air: only the cube below shows. This is the default.
// 3. `front` on the cubes: every cube shows again, over the same air.
const TEST_KIND = "editor";
const MAX_PHASE_FRAMES = 600;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures", "ListOpenDocuments"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.orders = ["behind", "normal", "front"];
    this.views = ["Level", "Up", "Down"];
    this.order = 0;
    this.view = 0;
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

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "SURFACE DRAW ORDER", "SURFACE_DRAW_ORDER");
}

fn author(path, order) {
    let doc = ();
    for open in query("ListOpenDocuments", #{}).open_documents {
        if open.origin != () && open.origin.path != ()
            && open.origin.path.ends_with("surface_draw_order.usda") { doc = open.doc_id; }
    }
    if doc == () { this.finish("the scene document is not open"); return; }
    let r = cmd("ApplyUsdOp", #{ doc_id: doc, op: #{ SetAttribute: #{ edit_target: "@runtime@",
        path: path, name: "lunco:surface:drawOrder", type_name: "token", value: "\"" + order + "\"" } } });
    if r.ok != true { this.finish("the order was refused: " + r.error); }
}

fn look(name) {
    if this.phase == "done" { return; }
    let r = cmd("SetUserCamera", #{ name: "/DrawOrder/" + name });
    if !r.ok { this.finish("SetUserCamera refused: " + r.error); }
    this.phase = "look";
    this.frames = 0;
}

// Bright pixels in the middle of the view, or () until they are counted.
fn lit(token) {
    if !(token in this.answers) {
        let r = this.window_command("measure_" + token, "MeasureScreenshot",
            #{ threshold: 0.7, region: [600, 300, 400, 300], request: token });
        if r == () { return (); }
        if !r.ok { this.finish("MeasureScreenshot refused: " + r.error); return (); }
        this.answers[token] = r;
    }
    if token in this.measures { this.measures[token].lit_fraction } else { () }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out in phase " + this.phase); return; }
    if this.phase == "settle" {
        if this.waited >= 30 && this.frames >= 60 && find("/DrawOrder/Flames/Below") >= 0 {
            this.look(this.views[0]);
        }
        return;
    }
    if this.frames < 20 { return; }
    let order = this.orders[this.order];
    let share = this.lit(order + this.views[this.view]);
    if share == () { return; }
    let expected = order != "normal" || this.views[this.view] == "Down";
    let what = "air " + (if order == "front" { "normal, cubes front" } else { order })
        + ", view " + this.views[this.view] + ": the cube is " + (if expected { "" } else { "not " })
        + "seen (bright share " + share + ")";
    print(what);
    this.checks.push(t_true(if expected { share > 0.1 } else { share < 0.01 }, what));
    this.view += 1;
    if this.view == this.views.len() {
        this.view = 0;
        this.order += 1;
        if this.order == this.orders.len() { this.finish(""); return; }
        if this.order == 1 {
            this.author("/DrawOrder/Air", "normal");
        } else {
            for cube in ["Ahead", "Above", "Below"] { this.author("/DrawOrder/Flames/" + cube, "front"); }
        }
    }
    this.look(this.views[this.view]);
}
