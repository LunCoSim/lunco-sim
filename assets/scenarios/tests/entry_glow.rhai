// @timing presentation
// The glow of a vehicle that enters an atmosphere follows its heating. Two capsules
// of the entry_glow component move at 7 km/s with the heat shield first: the left one
// in air, the right one in a vacuum. The models must give the heating of Sutton and
// Graves, the light and the hull temperature for the left one and none of them for the
// right one, and the window must show light round the left one only, from outside and
// with the camera inside the volume. The layer must follow a nose that draws in to a point.
const TEST_KIND = "editor";
const MAX_PHASE_FRAMES = 900;
const HOT = "/EntryGlowTest/Hot/Effect";
const AIRLESS = "/EntryGlowTest/Airless/Effect";
// The place on the left capsule where a tile is lost.
const BARE = "/EntryGlowTest/BareSteel";
// 1.7415e-4*sqrt(1e-4/6)*7000^3 W/m2 on a surface with a radius of 6 m.
const HEATING_W_M2 = 243861.0;
// Of that 0.0027 radiated, at 100 lm/W, over pi.
const LUMINANCE_CD_M2 = 20958.0;
// Simulated seconds from the start of the scene, in which the temperatures are read. A
// frame spans several of them, because the runner speeds the clock up. After 15 s the
// outer face is near the balance of heating and radiation, 1487 K, less some 20 K for the
// heat that still goes inwards, and the steel is as cold as at the start. By 60 s the face
// in a vacuum, which radiates to 250 K, has cooled from 290 K to 280.6 K; the steel in air
// is 1.7 K warmer at 200 s and 150 K warmer at 1200 s.
const WARM_S = 15.0;
const WARM_END_S = 60.0;

fn simulation_dependencies(me, ctx) {
    let models = [find_path(HOT + "/Air"), find_path(HOT + "/Shield"),
        find_path(AIRLESS + "/Air"), find_path(AIRLESS + "/Shield"), find_path(BARE)];
    #{ modelica_entities: models, entity_reads: models, entity_writes: [], query_reads: ["ReadExposures"], required_inputs: [] }
}

fn views() {
    [
        #{ name: "outside, in air", camera: "Outside", region: [470, 390, 200, 200], lit: true },
        #{ name: "outside, in a vacuum", camera: "Outside", region: [930, 390, 200, 200], lit: false },
        #{ name: "inside, in air", camera: "InsideHot", region: [700, 390, 200, 200], lit: true },
        #{ name: "inside, in a vacuum", camera: "InsideAirless", region: [700, 390, 200, 200], lit: false },
        // The upper right corner of two bodies that lie broadside to the stream, 1.5 to 2.5 m off their axes.
        #{ name: "corner of a flat end", camera: "Broadside", region: [613, 356, 28, 28], corner: true },
        #{ name: "beside a pointed nose", camera: "Broadside", region: [1073, 356, 28, 28], nose: true },
    ]
}

fn on_start(me, ctx) {
    this.phase = "warm";
    this.view = 0;
    this.frames = 0;
    this.answers = #{};
    this.measures = #{};
    this.checks = [];
    this.corner = 0.0;
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measures[evt.value.request] = evt.value; }
    if evt.name == "viewport.image.failed" { this.finish("capture failed: " + evt.value.error); }
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "ENTRY GLOW", "ENTRY_GLOW");
}

// A model's output must lie from `least` to `most`.
fn within(path, port, least, most, what) {
    let value = get(find_path(path), port);
    print("entry glow: " + what + ": " + value);
    this.checks.push(t_true(value != () && value >= least && value <= most,
        what + ": " + value + ", expected " + least + " to " + most));
}

fn read_models(now) {
    print("entry glow: models read at " + now + " s");
    this.checks.push(t_true(now <= WARM_END_S, "models read at " + now + " s, expected " + WARM_S + " to " + WARM_END_S));
    this.within(HOT + "/Air", "heating_w_m2", 0.999 * HEATING_W_M2, 1.001 * HEATING_W_M2, "heating in air, W/m2");
    this.within(HOT + "/Air", "layer_luminance_cd_m2", 0.999 * LUMINANCE_CD_M2, 1.001 * LUMINANCE_CD_M2, "luminance in air, cd/m2");
    this.within(HOT + "/Air", "stream_y", 0.9999, 1.0001, "the air streams up past a capsule that falls");
    this.within(HOT + "/Shield", "surface_k", 1430.0, 1500.0, "outer face in air, K");
    this.within(HOT + "/Shield", "steel_k", 289.9, 291.0, "steel behind the tile, K");
    // Bare steel, 15.7 kJ/(m2.K), first warms by 15.5 K each second and radiates more as it heats up.
    this.within(BARE, "steel_k", 480.0, 1100.0, "steel without a tile, K");
    let bare = find_path(BARE);
    this.checks.push(t_true(get(bare, "surface_k") == get(bare, "steel_k"), "without a tile the steel is the outer face"));
    this.within(AIRLESS + "/Air", "airspeed", 6999.0, 7001.0, "speed in a vacuum, m/s");
    this.within(AIRLESS + "/Air", "heating_w_m2", 0.0, 0.0, "heating in a vacuum, W/m2");
    this.within(AIRLESS + "/Air", "layer_luminance_cd_m2", 0.0, 0.0, "luminance in a vacuum, cd/m2");
    this.within(AIRLESS + "/Shield", "surface_k", 280.0, 290.0, "outer face in a vacuum, K");
}

fn look() {
    if this.phase == "done" { return; }
    let r = cmd("SetUserCamera", #{ name: "/EntryGlowTest/" + views()[this.view].camera });
    if !r.ok { this.finish("SetUserCamera refused: " + r.error); return; }
    this.phase = "look";
    this.frames = 0;
}

// Share of the view's region that shines, or () until it is measured.
fn lit(view) {
    let token = "view" + this.view;
    if !(token in this.answers) {
        let r = this.window_command("measure_" + token, "MeasureScreenshot",
            #{ threshold: 0.2, region: view.region, request: token });
        if r == () { return (); }
        if !r.ok { this.finish("MeasureScreenshot refused: " + r.error); return (); }
        this.answers[token] = true;
    }
    if token in this.measures { this.measures[token].lit_fraction } else { () }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    if this.phase == "warm" {
        let now = clock_snapshot().world_sim_s;
        if now < WARM_S { return; }
        this.read_models(now);
        this.phase = "settle";
        return;
    }
    if this.phase == "settle" {
        if this.frames >= 60 { this.look(); }
        return;
    }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out at " + views()[this.view].name); return; }
    if this.frames < 20 { return; }
    let view = views()[this.view];
    let share = this.lit(view);
    if share == () { return; }
    print("entry glow: " + view.name + ": bright share " + share);
    let luma = this.measures["view" + this.view].mean_luma;
    if "corner" in view {
        this.corner = luma;
        this.checks.push(t_true(luma > 0.2, view.name + ": luma " + luma + ", expected light"));
    } else if "nose" in view {
        this.checks.push(t_true(luma < 0.5 * this.corner, view.name + ": luma " + luma + ", expected under half of " + this.corner));
    } else {
        this.checks.push(t_true(if view.lit { share > 0.1 } else { share < 0.005 }, view.name + ": bright share " + share));
    }
    this.view += 1;
    if this.view == views().len() { this.finish(""); return; }
    this.look();
}
