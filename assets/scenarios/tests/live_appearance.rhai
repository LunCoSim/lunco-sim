// @timing presentation
// A script can change how an object looks in a window. Two squares face the
// camera: the left one is a white preview surface, the right one draws a
// shader. The simulation changes their looks and the window draws them, so
// every step is judged by the light the window shows.
const TEST_KIND = "editor";
const MAX_PHASE_FRAMES = 900;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["ReadExposures", "GetReadiness"], required_inputs: [] }
}

// What to change, and the squares that must be lit afterwards. A step with
// `error` must be refused with that text and change nothing.
fn steps() {
    [
        #{ name: "authored", surface: true, shader: true },
        #{ name: "surface colour", on: "Surface", property: "base_color", value: "0,0,0", surface: false, shader: true },
        #{ name: "surface restored", on: "Surface", property: "base_color", value: "0.8,0.8,0.8", surface: true, shader: true },
        #{ name: "surface hidden", on: "Surface", property: "visible", value: "false", surface: false, shader: true },
        #{ name: "surface shown", on: "Surface", property: "visible", value: "true", surface: true, shader: true },
        #{ name: "shader value", on: "Shaded", property: "base_color", value: "0,0,0", surface: true, shader: false },
        #{ name: "unknown shader value", on: "Shaded", property: "no_such_value", value: "1",
           error: "no parameter no_such_value", surface: true, shader: false },
        #{ name: "malformed shader value", on: "Shaded", property: "base_color", value: "bright",
           error: "invalid value 'bright'", surface: true, shader: false },
        #{ name: "shader value restored", on: "Shaded", property: "base_color", value: "0.8,0.8,0.8", surface: true, shader: true },
        #{ name: "another shader", on: "Surface", property: "shader", value: "lunco://shaders/strut_glow.wesl", surface: (), shader: true },
        #{ name: "value of the new shader", on: "Surface", property: "base_color", value: "0,0,0", surface: false, shader: true },
    ]
}

fn on_start(me, ctx) {
    this.step = -1;
    this.frames = 0;
    this.waited = 0;
    this.phase = "settle";
    this.asked = #{};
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
    report_verdict(this.checks, "LIVE APPEARANCE", "LIVE_APPEARANCE");
}

// The share of the square's region that is lit, or () until it is measured.
fn lit(square) {
    let token = square + this.step;
    if !(token in this.asked) {
        let x = if square == "surface" { 520 } else { 980 };
        let r = this.window_command("measure_" + token, "MeasureScreenshot",
            #{ threshold: 0.45, region: [x, 440, 100, 100], request: token });
        if r == () { return (); }
        if !r.ok { this.finish("MeasureScreenshot refused: " + r.error); return (); }
        this.asked[token] = true;
    }
    if token in this.measures { this.measures[token].lit_fraction } else { () }
}

fn advance() {
    this.step += 1;
    this.frames = 0;
    this.phase = "edit";
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.phase == "settle" {
        if this.waited < 30 || this.frames < 60 || find("/LiveAppearance/Shaded") < 0 { return; }
        // The view is covered until its first complete picture is drawn.
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = 60; return; }
        this.advance();
    }
    let step = steps()[this.step];
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out: " + step.name); return; }
    if this.phase == "edit" {
        if "property" in step {
            let r = cmd("SetObjectProperty", #{ entity_id: find("/LiveAppearance/" + step.on), property: step.property, value: step.value });
            if "error" in step {
                this.checks.push(t_true(!r.ok && r.error.contains(step.error), step.name + " is refused: " + r));
            } else if !r.ok {
                // The source of a newly assigned shader is read in the background.
                if r.error.contains("still loading") { return; }
                this.finish(step.name + " refused: " + r.error);
                return;
            }
        }
        this.frames = 0;
        this.phase = "look";
        return;
    }
    if this.frames < 20 { return; }
    let surface = this.lit("surface");
    if surface == () { return; }
    let shader = this.lit("shader");
    if shader == () { return; }
    print("live appearance: " + step.name + ": surface " + surface + ", shader " + shader);
    if step.surface != () {
        this.checks.push(t_true(if step.surface { surface > 0.99 } else { surface < 0.01 }, step.name + ": surface square lit " + surface));
    }
    this.checks.push(t_true(if step.shader { shader > 0.99 } else { shader < 0.01 }, step.name + ": shader square lit " + shader));
    if this.step + 1 == steps().len() { this.finish(""); return; }
    this.advance();
}
