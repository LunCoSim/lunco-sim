// @timing presentation
// A picture without a window has the look of the window: bloom reaches it.
//
// An overexposed block stands before a black sky. Bloom needs the camera's HDR
// texture, so light beside the block shows that both are drawn. The strip
// beside the block is measured with bloom, and without it before and after:
// it is dark both times, so the light is bloom and not the scene.
const TEST_KIND = "render-contract";

const BLOCK = "/OffscreenWindowLook/Block";
const INSIDE = [540, 260, 200, 200];
const BESIDE = [940, 260, 60, 200];
const THRESHOLD = 0.05;
const BLOOM = 0.5;
const MAX_DARK = 0.01;
const MIN_LIT = 0.9;
// Real seconds: a windowless run draws frames as fast as it can.
const SETTLE_S = 2.0;
const TIMEOUT_S = 240.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.started = clock_snapshot().wall_elapsed_s;
    this.since = this.started;
    this.checks = [];
    this.measured = ();
    this.phase = "ready";
    this.steps = [
        #{ name: "the block is drawn", bloom: 0.0, region: INSIDE, lit: true },
        #{ name: "without bloom the sky beside it is black", bloom: 0.0, region: BESIDE, lit: false },
        #{ name: "bloom lights the sky beside it", bloom: BLOOM, region: BESIDE, lit: true },
        #{ name: "the light goes with the bloom", bloom: 0.0, region: BESIDE, lit: false },
    ];
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measured = evt.value; }
    if evt.name == "viewport.image.failed" { this.finish("capture failed: " + evt.value.error); }
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "OFFSCREEN WINDOW LOOK", "OFFSCREEN_WINDOW_LOOK");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let now = clock_snapshot().wall_elapsed_s;
    if now - this.started > TIMEOUT_S { this.finish("timed out in phase " + this.phase); return; }
    if this.phase == "ready" {
        if find_path(BLOCK) < 0 || query("GetReadiness").ready != true { return; }
        this.phase = "set";
    }
    let step = this.steps[0];
    if this.phase == "set" {
        let set = this.window_command("bloom", "SetEnvironmentLight", #{ bloom_intensity: step.bloom });
        if set == () { return; }
        if set.ok != true { this.finish("bloom was not set: " + set); return; }
        this.since = now;
        this.phase = "settle";
        return;
    }
    if this.phase == "settle" {
        if now - this.since < SETTLE_S { return; }
        let armed = this.window_command("measure", "MeasureScreenshot",
            #{ threshold: THRESHOLD, region: step.region, request: step.name });
        if armed == () { return; }
        if armed.ok != true {
            if !armed.error.contains("pending") { this.finish("MeasureScreenshot refused: " + armed.error); }
            return;
        }
        this.phase = "measure";
        return;
    }
    if this.measured == () { return; }
    let lit = this.measured.lit_fraction;
    this.measured = ();
    print("offscreen look: " + step.name + ": lit " + lit);
    this.checks.push(t_true(if step.lit { lit >= MIN_LIT } else { lit <= MAX_DARK },
        step.name + ": lit " + lit));
    this.steps.remove(0);
    this.phase = "set";
    if this.steps.is_empty() { this.finish(""); }
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
