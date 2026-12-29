// @timing presentation
// The shared clouds follow their models. A jet raises a cloud from the ground; without
// thrust, or without air, there is none. A tank of cold propellant makes fog in damp air
// and none in dry air. An open vent makes a puff that the wind moves. The models must
// give those values, and the window must show the sunlit cloud and fog beside dark
// controls with the same geometry.
const TEST_KIND = "editor";
const MAX_PHASE_FRAMES = 900;
const SCENE = "/SmokeAndMistTest/";
// Simulated seconds: more than eight times the 1.2 s in which the cloud builds.
const GROWN_S = 10.0;
// A level goes to 1 from below and never passes it; the solver of a live model works to
// 1e-6 and may. This allows ten times that.
const FULL_LEVEL = 1.00001;

fn simulation_dependencies(me, ctx) {
    let models = [];
    for path in ["Cloud/Effect/Growth", "NoThrust/Effect/Growth", "NoAir/Effect/Growth",
        "Vent/Effect/Growth", "Damp/Effect/Fog", "Dry/Effect/Fog"] { models.push(find_path(SCENE + path)); }
    #{ modelica_entities: models, entity_reads: models, entity_writes: [], query_reads: ["ReadExposures", "GetReadiness"], required_inputs: [] }
}

// The fog is thin, so before a black hull it sends back about a hundredth of the sunlight.
// Its views count a fainter pixel as lit; before the dry hull there is nothing.
fn views() {
    [
        #{ name: "cloud under a jet", camera: "Clouds", region: [500, 508, 140, 36], threshold: 0.12, lit: true },
        #{ name: "no thrust", camera: "Clouds", region: [960, 508, 140, 36], threshold: 0.12, lit: false },
        #{ name: "tank in damp air", camera: "Tanks", region: [520, 440, 100, 100], threshold: 0.03, lit: true },
        #{ name: "tank in dry air", camera: "Tanks", region: [980, 440, 100, 100], threshold: 0.03, lit: false },
    ]
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.view = 0;
    this.frames = 0;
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
    report_verdict(this.checks, "SMOKE AND MIST", "SMOKE_AND_MIST");
}

// A model's output must lie from `least` to `most`.
fn within(path, port, least, most, what) {
    let value = get(find_path(SCENE + path), port);
    print("smoke and mist: " + what + ": " + value);
    this.checks.push(t_true(value != () && value >= least && value <= most,
        what + ": " + value + ", expected " + least + " to " + most));
}

fn read_models() {
    this.within("Cloud/Effect/Growth", "level", 0.99, FULL_LEVEL, "cloud under a jet at full thrust");
    // 0.1 m at the nozzle and a tenth of the 5 m to the ground.
    this.within("Cloud/Effect/Growth", "jet_m", 0.599, 0.601, "radius of the jet at the ground, m");
    this.within("NoThrust/Effect/Growth", "level", 0.0, 0.0, "cloud without thrust");
    this.within("NoAir/Effect/Growth", "level", 0.0, 0.0, "cloud without air");
    this.within("Vent/Effect/Growth", "level", 0.99, FULL_LEVEL, "puff at an open vent");
    // The source renews the puff in 0.5 s, so a wind of 2 m/s holds its middle 1 m away.
    this.within("Vent/Effect/Growth", "drift_x_m", 0.99, 1.01, "way of the puff in the wind, m");
    // The model's relations worked out by hand for 22 C, 65 % and a wall of 61.5 m at 110 K.
    this.within("Damp/Effect/Fog", "water_g_m3", 10.07, 10.17, "water in the fog, g/m3");
    this.within("Damp/Effect/Fog", "fog_per_m", 1.104, 1.115, "light lost in a metre of fog");
    this.within("Damp/Effect/Fog", "layer_m", 1.089, 1.101, "layer of cooled air, m");
    this.within("Damp/Effect/Fog", "stream_mps", 7.03, 7.11, "speed of the fog down the wall, m/s");
    this.within("Damp/Effect/Fog", "trail_m", 30.5, 30.8, "way of the fog past the wall, m");
    this.within("Dry/Effect/Fog", "fog_per_m", 0.0, 0.0, "light lost in dry air");
}

fn look() {
    if this.phase == "done" { return; }
    let r = cmd("SetUserCamera", #{ name: SCENE + views()[this.view].camera });
    if !r.ok { this.finish("SetUserCamera refused: " + r.error); return; }
    this.phase = "look";
    this.frames = 0;
}

// Share of the view's region that is lit, or () until it is measured.
fn lit(view) {
    let token = "view" + this.view;
    if !(token in this.answers) {
        let r = this.window_command("measure_" + token, "MeasureScreenshot",
            #{ threshold: view.threshold, region: view.region, request: token });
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
        if clock_snapshot().world_sim_s < GROWN_S || this.frames < 60 { return; }
        // The view is covered until its first complete picture is drawn.
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = 60; return; }
        this.read_models();
        this.look();
        return;
    }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out at " + views()[this.view].name); return; }
    if this.frames < 20 { return; }
    let view = views()[this.view];
    let share = this.lit(view);
    if share == () { return; }
    print("smoke and mist: " + view.name + ": lit share " + share);
    this.checks.push(t_true(if view.lit { share > 0.5 } else { share < 0.005 }, view.name + ": lit share " + share));
    this.view += 1;
    if this.view == views().len() { this.finish(""); return; }
    this.look();
}
