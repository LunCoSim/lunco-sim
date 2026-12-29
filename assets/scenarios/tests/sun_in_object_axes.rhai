// @timing presentation
// What a material knows of the site and the Sun. Six balls with the same tilt draw white
// where a shader helper gives the value their material authors, black where it does not.
// Two scenes run this file with the same Sun over the same tilt:
//   sun_in_object_axes.usda        no site: up is the scene's Y
//   sun_in_object_axes_site.usda   a site on the turning Earth, 3 km from its origin
// The helpers must give the same answers in both. Two balls are the negative cases. One
// takes its own Y for up, which is wrong in both. One takes the render world's Y for up,
// which is right in the plain scene only. On Earth the site is looked at again six hours
// later: its up must still be right, and the Sun must have left its place.
const TEST_KIND = "editor";
const MAX_PHASE_FRAMES = 900;
const SCENE = "/SunInObjectAxes/";
// 2024-06-21 14:00 UTC in TDB, when the Sun stands where the scenes author it.
const EPOCH_JD = 2460483.0841340744;
const LATER_JD = 2460483.3341340744;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["ReadExposures", "GetReadiness"], required_inputs: [] }
}

fn views(on_earth) {
    let views = [
        #{ what: "the site's up in the object's axes", camera: "Up", white: true },
        #{ what: "the Sun in the object's axes", camera: "SunObject", white: true },
        #{ what: "the Sun in the site's axes", camera: "SunSite", white: true },
        #{ what: "the height above the datum", camera: "Height", white: true },
        #{ what: "the object's own Y taken for up", camera: "OwnUp", white: false },
        #{ what: "the render world's Y taken for up", camera: "RenderUp", white: !on_earth },
    ];
    if on_earth {
        views.push(#{ what: "six hours later, the site's up in the object's axes", camera: "Up", white: true, later: true });
        views.push(#{ what: "six hours later, the Sun of the morning", camera: "SunSite", white: false, later: true });
    }
    views
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.view = 0;
    this.frames = 0;
    this.views = [];
    this.on_earth = false;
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
    report_verdict(this.checks, "SUN IN OBJECT AXES", "SUN_IN_OBJECT_AXES");
}

fn look() {
    if this.phase == "done" { return; }
    let view = this.views[this.view];
    // The Earth turns while the views are measured. Each starts at its own date.
    if this.on_earth {
        let r = cmd("SetCelestialClock", #{ epoch_jd: if "later" in view { LATER_JD } else { EPOCH_JD } });
        if r.ok != true { this.finish("SetCelestialClock refused: " + r.error); return; }
    }
    let r = cmd("SetUserCamera", #{ name: SCENE + view.camera + "View" });
    if r.ok != true { this.finish("SetUserCamera refused: " + r.error); return; }
    this.phase = "look";
    this.frames = 0;
}

// Share of the middle of the ball that is white, or () until it is measured.
fn white() {
    let token = "view" + this.view;
    if !(token in this.answers) {
        let r = this.window_command("measure_" + token, "MeasureScreenshot",
            #{ threshold: 0.5, region: [700, 390, 200, 200], request: token });
        if r == () { return (); }
        if !r.ok { this.finish("MeasureScreenshot refused: " + r.error); return (); }
        this.answers[token] = true;
    }
    if token in this.measures { this.measures[token].lit_fraction } else { () }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.phase == "settle" {
        if this.frames > MAX_PHASE_FRAMES { this.finish("the scene did not settle"); return; }
        if this.frames < 60 || find_path(SCENE + "RenderUp/Ball") < 0 { return; }
        // The view is covered until its first complete picture is drawn.
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = 60; return; }
        this.on_earth = find_path(SCENE + "SolarSystem") >= 0;
        this.views = views(this.on_earth);
        this.look();
        return;
    }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out at: " + this.views[this.view].what); return; }
    if this.frames < 20 { return; }
    let view = this.views[this.view];
    let share = this.white();
    if share == () { return; }
    let what = (if this.on_earth { "on Earth: " } else { "plain scene: " }) + view.what + ": white share " + share;
    print(what);
    this.checks.push(t_true(if view.white { share > 0.95 } else { share < 0.005 }, what));
    this.view += 1;
    if this.view == this.views.len() { this.finish(""); return; }
    this.look();
}
