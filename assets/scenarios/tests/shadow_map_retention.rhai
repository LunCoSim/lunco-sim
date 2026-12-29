// @timing presentation
// A shadow map is drawn again when its light or a caster changes, and only then.
//
// A bar stands 5 cm in front of a wall that faces the camera. The Sun throws its
// shadow to the left, with cascaded maps, and a spot light throws it to the right.
// While nothing moves, the renderer must keep every map. The negative cases are
// the changes: the bar moves, disappears and returns, and the spot light moves.
// Things at rest in a simulation creep. In one state the bar does, by a hundredth of
// the width of a shadow texel in a frame, and the maps are kept nevertheless.
// After each one the shadows must lie where the bar and the lights are now.
//
// While the bar moves, the map of the spot light starts from a copy that holds the
// wall. In another state only a mote trembles, so the shadow of the bar must come from
// the copy. At last the camera flies away and returns: the map of the spot light becomes
// as small as allowed, then as large as before, and the picture is the same again.
const TEST_KIND = "editor";

const BAR = "/ShadowRetention/Bar";
const SPOT = "/ShadowRetention/Spot";
const MOTE = "/ShadowRetention/Mote";
const CAMERA = "/ShadowRetention/Camera";
const CAMERA_NEAR_M = [0.0, 0.0, 1.5];
const CAMERA_FAR_M = [0.0, 0.0, 60.0];
const SMALLEST_MAP = 512;
const WALL_M = 0.4;
// Where the middle of each shadow lies, in metres from the middle of the wall: the
// bar is 5 cm off the wall and both lights come 60 degrees from the side.
const OFFSET_M = 0.085;
const MOVE_M = 0.05;
// From here the light still covers the wall, and the shadow lies between the patches.
const SPOT_RELIT = [-1.0, 0.0, 0.9];
const PATCH_M = 0.012;
const SETTLE_FRAMES = 60;
const CHANGE_FRAMES = 12;
// The bar counts as resting once it has stood still for 30 frames, which draws the map of
// the spot light a last time. So a change is over when this many reads find no new map.
const QUIET_READS = 40;
const MOVING_FRAMES = 20;
const CREEPING_STATE = "back";
const CREEP_M = 1.0e-7;
const TREMBLING_STATE = "trembling";
const TREMBLE_M = 0.0002;
const STILL_READS = 5;
const MAX_PHASE_FRAMES = 900;
// The Sun's cascades and the map of the spot light.
const LEAST_MAPS = 2;

// The states of the scene, in order, and for each the patches that are in shadow.
fn states() {
    [
        #{ name: "bare", dark: [] },
        #{ name: "start", dark: ["sun_start", "spot_start"] },
        #{ name: "moved", dark: ["sun_moved", "spot_moved"] },
        #{ name: "gone", dark: [] },
        #{ name: "back", dark: ["sun_moved", "spot_moved"] },
        #{ name: "trembling", dark: ["sun_moved", "spot_moved"] },
        #{ name: "relit", dark: ["sun_moved"] },
        #{ name: "returned", dark: ["sun_moved"] },
    ]
}

// The patches of the wall that are measured, in metres from its middle.
fn patches() {
    #{ sun_start: -OFFSET_M, sun_moved: MOVE_M - OFFSET_M, spot_start: OFFSET_M, spot_moved: MOVE_M + OFFSET_M }
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["ReadExposures", "GetReadiness", "RenderInventory"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.waited = 0;
    this.state = 0;
    this.answers = #{};
    this.measures = #{};
    this.checks = [];
    this.enter("settle");
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measures[evt.value.request] = evt.value; }
    if evt.name == "viewport.image.failed" { this.finish("capture failed: " + evt.value.error); }
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.check(false, problem); }
    this.phase = "done";
    report_verdict(this.checks, "SHADOW MAP RETENTION", "SHADOW_MAP_RETENTION");
}

fn enter(phase) {
    this.phase = phase;
    this.frames = 0;
    this.reads = [];
}

// The window draws many frames in one step of this script, so the maps that were drawn
// are counted over all frames between the first read and the last.
fn read_work(work) {
    this.reads.push(#{ drawn: work.shadow_maps.drawn_in_total.to_int(), on_copy: work.shadow_maps.drawn_on_copy_in_total.to_int() });
}

fn work_between_reads() {
    if this.reads.is_empty() { return #{ drawn: 0, on_copy: 0 }; }
    #{ drawn: this.reads[-1].drawn - this.reads[0].drawn, on_copy: this.reads[-1].on_copy - this.reads[0].on_copy }
}

fn place(path, position) {
    let r = cmd("MoveEntity", #{ entity_id: find(path), translation: position });
    if !r.ok { this.finish("MoveEntity refused: " + r.error); }
}

fn show_bar(visible) {
    let r = cmd("SetSceneView", #{ batches: [#{ target: find(BAR),
        writes: [#{ property: "visibility", value: #{ Bool: #{ value: visible } } }] }] });
    if !r.ok { this.finish("SetSceneView refused: " + r.error); }
}

// The measured region `token` of the window, or () until it is ready.
fn picture(token, region) {
    if !(token in this.answers) {
        let r = this.window_command("measure_" + token, "MeasureScreenshot",
            #{ threshold: 0.2, region: region, request: token });
        if r == () { return (); }
        if !r.ok { this.finish("MeasureScreenshot refused: " + r.error); return (); }
        this.answers[token] = r;
    }
    if token in this.measures { this.measures[token] } else { () }
}

// The luma of each patch in the current state, or () until all are ready.
fn wall_lumas(state) {
    let wall = this.picture("wall", [300, 60, 1000, 880]);
    if wall == () { return (); }
    if !("lit_bbox" in wall) { this.finish("the wall is not in the picture"); return (); }
    let left = 300.0 + wall.lit_bbox[0].to_float();
    let width = wall.lit_bbox[2].to_float();
    let middle = 60 + wall.lit_bbox[1] + wall.lit_bbox[3] / 2;
    let size = (PATCH_M / WALL_M * width).to_int();
    let lumas = #{};
    for name in patches().keys() {
        let x = left + width * (0.5 + patches()[name] / WALL_M);
        let patch = this.picture(state + "_" + name, [x.to_int() - size / 2, middle - size / 2, size, size]);
        if patch == () { return (); }
        lumas[name] = patch.mean_luma;
    }
    lumas
}

fn next_state() {
    this.state += 1;
    let all = states();
    if this.state == all.len { this.judge(); return; }
    let name = all[this.state].name;
    if name == "start" || name == "back" { this.show_bar(true); }
    if name == "gone" { this.show_bar(false); }
    if name == "relit" { this.place(SPOT, SPOT_RELIT); }
    if name == "moved" { this.enter("moving"); return; }
    if name == "returned" { this.place(CAMERA, CAMERA_FAR_M); this.enter("away"); return; }
    this.enter("change");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    let frame = this.window_query("frame", "ReadExposures", #{ surface: "engine-health" });
    if frame != () { this.frames += 1; }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out in phase " + this.phase + ", state " + this.state); return; }
    if this.phase != "settle" && states()[this.state].name == TREMBLING_STATE {
        this.place(MOTE, [if this.waited % 2 == 0 { TREMBLE_M } else { 0.0 }, 0.18, 0.05]);
    }
    if this.phase == "settle" {
        if this.waited < 30 || this.frames < SETTLE_FRAMES || find(BAR) < 0 { return; }
        // The view is covered until its first complete picture is drawn.
        let loaded = this.window_query("loaded", "GetReadiness", #{});
        if loaded == () || loaded.ready != true { this.frames = SETTLE_FRAMES; return; }
        this.show_bar(false);
        this.enter("change");
        return;
    }
    let name = states()[this.state].name;
    if this.phase == "moving" {
        this.place(BAR, [MOVE_M * min(1.0, this.frames.to_float() / MOVING_FRAMES.to_float()), 0.0, 0.05]);
        let work = this.window_query("work", "RenderInventory", #{ group_limit: 1 });
        if work != () { this.read_work(work); }
        if this.frames < MOVING_FRAMES + 2 { return; }
        let work = this.work_between_reads();
        this.check(work.drawn >= LEAST_MAPS, "the maps are drawn while the bar moves: " + work.drawn);
        this.check(work.on_copy >= 1, "the map of the spot light starts from a copy of the wall: " + work.on_copy);
        this.enter("change");
        return;
    }
    if this.phase == "away" {
        if this.frames < CHANGE_FRAMES { return; }
        let work = this.window_query("work", "RenderInventory", #{ group_limit: 1 });
        if work == () { return; }
        let sizes = work.shadow_maps.spot_sizes;
        this.check(sizes.len == 1 && sizes[0].to_int() == SMALLEST_MAP, "from afar the map of the spot light is small: " + sizes);
        this.place(CAMERA, CAMERA_NEAR_M);
        this.enter("change");
        return;
    }
    if this.phase == "change" {
        if this.frames < CHANGE_FRAMES { return; }
        if name == TREMBLING_STATE { this.enter("still"); return; }
        let work = this.window_query("work", "RenderInventory", #{ group_limit: 1 });
        if work == () { return; }
        this.read_work(work);
        if this.work_between_reads().drawn > 0 { this.reads = [this.reads[-1]]; }
        if this.reads.len >= QUIET_READS { this.enter("still"); }
        return;
    }
    if this.phase == "still" {
        if name == CREEPING_STATE { this.place(BAR, [MOVE_M + CREEP_M * this.frames.to_float(), 0.0, 0.05]); }
        let work = this.window_query("work", "RenderInventory", #{ group_limit: 1 });
        if work == () { return; }
        this.measures["sizes_" + name] = work.shadow_maps.spot_sizes;
        this.read_work(work);
        if this.reads.len < STILL_READS { return; }
        let between = this.work_between_reads();
        if name == TREMBLING_STATE {
            this.check(between.on_copy >= 1, "while the mote trembles, the bar and the wall come from the copy: " + between.on_copy);
            this.enter("look");
            return;
        }
        let drawn = between.drawn;
        let kept = work.shadow_maps.kept.to_int();
        this.check(drawn == 0 && kept >= LEAST_MAPS, name + if name == CREEPING_STATE { ": the bar only creeps" } else { ": nothing moves" } + ", so all maps are kept: " + kept + " kept, " + drawn + " drawn");
        this.enter("look");
        return;
    }
    if this.phase == "look" {
        let lumas = this.wall_lumas(name);
        if lumas == () { return; }
        this.measures["lumas_" + name] = lumas;
        this.next_state();
    }
}

fn judge() {
    for state in states() { print("luma of the patches, " + state.name + ": " + this.measures["lumas_" + state.name]); }
    let lit = this.measures["lumas_bare"];
    for state in states() {
        if state.name == "bare" { continue; }
        let lumas = this.measures["lumas_" + state.name];
        for patch in lumas.keys() {
            let share = lumas[patch] / lit[patch];
            // Another place of the spot light also changes the light of the wall.
            if (state.name == "relit" || state.name == "returned") && patch.starts_with("spot") { continue; }
            if state.dark.contains(patch) {
                this.check(share < 0.85, state.name + ": " + patch + " is in shadow, " + share + " of the light");
            } else {
                this.check(share > 0.95, state.name + ": " + patch + " is lit, " + share + " of the light");
            }
        }
    }
    let before = this.measures["lumas_back"];
    let after = this.measures["lumas_relit"];
    this.check(after.spot_moved / after.spot_start > 1.1 * before.spot_moved / before.spot_start,
        "the shadow leaves its place with the spot light");
    let near = this.measures["sizes_relit"];
    this.check(near.len == 1 && near[0].to_int() > SMALLEST_MAP, "the map is large when the camera is near: " + near);
    this.check(this.measures["sizes_returned"] == near, "it is as large again after the return: " + this.measures["sizes_returned"]);
    let returned = this.measures["lumas_returned"];
    for patch in after.keys() {
        let share = returned[patch] / after[patch];
        this.check(share > 0.99 && share < 1.01, patch + " looks as before after the return: " + share);
    }
    this.finish("");
}
