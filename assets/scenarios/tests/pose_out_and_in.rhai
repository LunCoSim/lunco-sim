// Bodies that rest on the ground are posed while they touch it, and bodies are
// taken out of physics, put two kilometres away and let in again.
//
// `Slab` is a static body with two shapes. It lies on static ground and a pose
// for it must leave it static: a body that changes its kind there can stop the
// whole simulation inside the physics engine.
const TEST_KIND = "headless";
const TITLE = "POSE OUT AND IN";
const CHANNEL = "POSE_OUT_AND_IN";
const START_TICK = 60;
const LIFT_TICKS = 60;
const OUT_TICKS = 60;
const FALL_TICKS = 360;
const LIMIT_TICKS = 2400;
const LEVEL = [0.0, 0.0, 0.0, 1.0];
const SLAB_HOME = [-10.0, 0.5, 0.0];
const SLAB_FAR = [2000.0, 0.5, 0.0];
const BOX_FAR = [2001.0, 2.5, 0.0];
const BOX_HOME = [6.0, 1.5, 0.0];

fn simulation_dependencies(me, ctx) {
    let bodies = [find_path("/World/Slab"), find_path("/World/Box")];
    #{ modelica_entities: [], entity_reads: bodies, entity_writes: bodies,
       query_reads: ["QueryPhysicsState"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.stage = "wait";
    this.since = 0;
    this.lifts_ok = true;
    this.stayed_static = true;
}

fn state(id) { query("QueryPhysicsState", #{ id: id }) }

fn off(id, place) {
    let position = world_pos(id);
    if position == () { return 1.0e9; }
    vlen(vsub(position, place))
}

fn pose(id, place) { #{ target: id, translation: place, rotation: LEVEL } }

fn on_tick(me, ctx) {
    if this.stage == "done" { return; }
    let now = sim_tick();
    let slab = find_path("/World/Slab");
    let box = find_path("/World/Box");
    if now > LIMIT_TICKS {
        let stage = this.stage;
        this.stage = "done";
        fail_fast("timed out in stage " + stage, TITLE, CHANNEL);
        return;
    }
    let spent = now - this.since;

    if this.stage == "wait" {
        if now < START_TICK || state(box).body_mode != "dynamic" { return; }
        this.stage = "lift";
        this.since = now;
    } else if this.stage == "lift" {
        // Off the ground and back, a new pose in every step.
        let height = if spent % 2 == 0 { 0.5 } else { 0.8 };
        let result = cmd("SetSceneParticipation", #{
            poses: [pose(slab, [-10.0, height, 0.0])],
            bodies: [#{ target: slab, active: true }] });
        if !result.ok { this.lifts_ok = false; }
        if state(slab).body_mode != "static" { this.stayed_static = false; }
        if spent < LIFT_TICKS { return; }
        this.checks.push(t_true(this.lifts_ok, "a pose for a static body on the ground was refused"));
        this.checks.push(t_true(this.stayed_static, "a pose changed the kind of a static body"));
        this.checks.push(t_max(off(slab, SLAB_HOME), 1.0e-3, "static body after the poses, m off"));

        let before = world_pos(box);
        let too_far = cmd("SetSceneParticipation", #{ poses: [pose(box, BOX_FAR)] });
        this.checks.push(t_true(!too_far.ok && too_far.error.contains("out of physics"),
            "a body in physics must be refused a jump of 2 km, with the way to do it: " + too_far));
        this.checks.push(t_max(off(box, before), 1.0e-9, "body after the refused jump, m off"));

        let out = cmd("SetSceneParticipation", #{
            poses: [pose(box, BOX_FAR), pose(slab, SLAB_FAR)],
            bodies: [#{ target: box, active: false }, #{ target: slab, active: false }] });
        this.checks.push(t_true(out.ok, "taking the bodies out and far away was refused: " + out));
        this.checks.push(t_true(state(box).rigid_body_disabled && state(slab).rigid_body_disabled,
            "both bodies must be out of physics"));
        this.checks.push(t_max(off(box, BOX_FAR), 1.0e-3, "body that left, m off its new place"));
        this.stage = "out";
        this.since = now;
    } else if this.stage == "out" {
        if spent < OUT_TICKS { return; }
        this.checks.push(t_max(off(box, BOX_FAR), 1.0e-3, "body out of physics moved, m"));
        let back = cmd("SetSceneParticipation", #{
            bodies: [#{ target: box, active: true }, #{ target: slab, active: true }] });
        this.checks.push(t_true(back.ok, "letting the bodies in was refused: " + back));
        this.stage = "fall";
        this.since = now;
    } else if this.stage == "fall" {
        if spent < FALL_TICKS { return; }
        // It fell one metre and lies on one shape of the slab, so both take part again.
        this.checks.push(t_true(!state(box).rigid_body_disabled, "the body must be in physics again"));
        this.checks.push(t_max(off(box, [2001.0, 1.5, 0.0]), 0.05, "body on the far slab, m off"));
        this.checks.push(t_max(off(slab, SLAB_FAR), 1.0e-3, "far slab, m off"));

        let out = cmd("SetSceneParticipation", #{ bodies: [#{ target: box, active: false }] });
        let home = cmd("SetSceneParticipation", #{
            poses: [pose(box, BOX_HOME)], bodies: [#{ target: box, active: true }] });
        this.checks.push(t_true(out.ok && home.ok, "a pose with the return was refused: " + home));
        this.checks.push(t_max(off(box, BOX_HOME), 1.0e-3, "body that returned, m off its place"));
        this.stage = "home";
        this.since = now;
    } else if this.stage == "home" {
        if spent < FALL_TICKS { return; }
        this.checks.push(t_max(off(box, [6.0, 0.5, 0.0]), 0.05, "body on the ground at home, m off"));
        this.checks.push(t_true(state(slab).body_mode == "static", "the slab must still be static"));
        this.stage = "done";
        report_verdict(this.checks, TITLE, CHANNEL);
    }
}
