// @timing presentation
// A twin sets the strength of the synthesized ground detail. Two 1.6 m panels
// of regolith face the camera, lit by a Sun 10 degrees above their plane. The
// left panel authors `inputs:regolith_detail_strength = 0`. The right panel
// authors no strength, so it shows the shader's default, and the test then
// sets 1 and 0 on it while it runs. Every step is judged by the light the
// window shows.
//
// Ground without detail has one brightness. The detail share of a panel is the
// part of its region whose brightness is more than BAND away from that of the
// panel without detail: nothing on flat ground, a large part where grain and
// clods are lit from the side.
const TEST_KIND = "editor";
const MAX_PHASE_FRAMES = 900;
// The detail is baked on a worker the first time a machine draws it and read
// from the cache afterwards; the panels are drawn before it arrives.
const MAX_DETAIL_FRAMES = 3600;
const BAND = 0.15;
const FLAT_SHARE = 0.01;
const DETAIL_SHARE = 0.10;
const SAME_LOOK = 0.30;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["ReadExposures", "GetReadiness"], required_inputs: [] }
}

// Strengths set on the right panel while the test runs.
fn steps() {
    [
        #{ name: "strength 1", value: "1", detail: true },
        #{ name: "strength 0", value: "0", detail: false },
    ]
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.frames = 0;
    this.waited = 0;
    this.step = 0;
    this.looks = 0;
    this.next_look = 0;
    this.detail_seen = false;
    this.flat = 0.0;
    this.default_share = 0.0;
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
    report_verdict(this.checks, "REGOLITH DETAIL STRENGTH", "REGOLITH_DETAIL_STRENGTH");
}

fn enter(phase) { this.phase = phase; this.frames = 0; }

// The measurement `token` of a panel's region, or () until it arrives.
fn measure(token, panel, threshold) {
    if !(token in this.asked) {
        let x = if panel == "off" { 520 } else { 980 };
        let r = this.window_command("measure_" + token, "MeasureScreenshot",
            #{ threshold: threshold, region: [x, 440, 100, 100], request: token });
        if r == () { return (); }
        if !r.ok { this.finish("MeasureScreenshot refused: " + r.error); return (); }
        this.asked[token] = true;
    }
    if token in this.measures { this.measures[token] } else { () }
}

// The detail share of a panel's region, or () until both captures arrive.
fn detail_share(token, panel) {
    let bright = this.measure(token + "_bright", panel, this.flat * (1.0 + BAND));
    if bright == () { return (); }
    let dark = this.measure(token + "_dark", panel, this.flat * (1.0 - BAND));
    if dark == () { return (); }
    bright.lit_fraction + 1.0 - dark.lit_fraction
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    if this.window_query("frame", "ReadExposures", #{ surface: "engine-health" }) != () { this.frames += 1; }
    let budget = if this.phase == "detail" { MAX_DETAIL_FRAMES + MAX_PHASE_FRAMES } else { MAX_PHASE_FRAMES };
    if this.frames > budget { this.finish("timed out in phase " + this.phase); return; }
    if this.phase == "settle" {
        if this.waited < 30 || this.frames < 60 || find("/RegolithDetailStrength/Default") < 0 { return; }
        // The view is covered until its first complete picture is drawn.
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = 60; return; }
        this.enter("flat");
        return;
    }
    if this.phase == "flat" {
        let flat = this.measure("flat", "off", 0.5);
        if flat == () { return; }
        this.flat = flat.mean_luma;
        print("regolith detail strength: ground without detail has luma " + this.flat);
        // Both thresholds of the detail share must lie inside the display range.
        if this.flat < 0.05 || this.flat * (1.0 + BAND) > 0.95 {
            this.finish("the panel without detail is not lit within the display range: luma " + this.flat);
            return;
        }
        this.enter("detail");
        return;
    }
    if this.phase == "detail" {
        if this.frames < this.next_look { return; }
        let share = this.detail_share("default" + this.looks, "default");
        if share == () { return; }
        // The two captures of the look in which the detail arrives can lie on
        // both sides of its arrival, so the look after it is the one judged.
        let arrived = share >= DETAIL_SHARE && !this.detail_seen;
        if arrived || (share < DETAIL_SHARE && this.frames <= MAX_DETAIL_FRAMES) {
            if arrived { this.detail_seen = true; }
            this.looks += 1;
            this.next_look = this.frames + 30;
            return;
        }
        print("regolith detail strength: default: detail share " + share);
        this.default_share = share;
        this.checks.push(t_true(share >= DETAIL_SHARE, "the default strength shows the detail: share " + share));
        this.enter("off");
        return;
    }
    if this.phase == "off" {
        // Measured once the detail is on the right panel, so a flat left panel
        // is the authored strength and not a detail that has yet to arrive.
        let share = this.detail_share("off", "off");
        if share == () { return; }
        print("regolith detail strength: authored 0: detail share " + share);
        this.checks.push(t_true(share < FLAT_SHARE, "an authored strength of 0 leaves the ground without detail: share " + share));
        this.enter("edit");
        return;
    }
    let step = steps()[this.step];
    if this.phase == "edit" {
        let r = cmd("SetObjectProperty", #{ entity_id: find("/RegolithDetailStrength/Default"),
            property: "regolith_detail_strength", value: step.value });
        if !r.ok {
            // The source of a shader is read in the background.
            if r.error.contains("still loading") { return; }
            this.finish(step.name + " refused: " + r.error);
            return;
        }
        this.enter("look");
        return;
    }
    if this.frames < 20 { return; }
    let share = this.detail_share("step" + this.step, "default");
    if share == () { return; }
    print("regolith detail strength: " + step.name + ": detail share " + share);
    if step.detail {
        this.checks.push(t_true(share > this.default_share * (1.0 - SAME_LOOK) && share < this.default_share * (1.0 + SAME_LOOK),
            step.name + " is the default look: share " + share + ", default " + this.default_share));
    } else {
        this.checks.push(t_true(share < FLAT_SHARE, step.name + " leaves the ground without detail: share " + share));
    }
    if this.step + 1 == steps().len() { this.finish(""); return; }
    this.step += 1;
    this.enter("edit");
}
