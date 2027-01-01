// One command poses a part and what carries it. The result does not depend on
// the order of the list, a pose may be relative to the parent, and a rigid body
// below a moved rigid body is refused before anything moves.
const TEST_KIND = "headless";
const TITLE = "POSE PARENT AND CHILD";
const CHANNEL = "POSE_PARENT_AND_CHILD";
const START_TICK = 60;
const SETTLE_TICKS = 10;
const LIMIT_TICKS = 1200;
const MAX_ERROR = 1.0e-3;
const LEVEL = [0.0, 0.0, 0.0, 1.0];
// A quarter turn about +Y takes +X to -Z.
const TURNED = [0.0, 0.7071067811865476, 0.0, 0.7071067811865476];

fn paths() { ["/World/Hull", "/World/Hull/Deck/Lamp", "/World/Hull/Wheel", "/World/Rig", "/World/Rig/Probe"] }

fn simulation_dependencies(me, ctx) {
    let all = [];
    for path in paths() { all.push(find_path(path)); }
    #{ modelica_entities: [], entity_reads: all, entity_writes: all,
       query_reads: ["QueryPhysicsState"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.stage = "wait";
    this.since = 0;
}

fn off(id, place) {
    let position = world_pos(id);
    if position == () { return 1.0e9; }
    vlen(vsub(position, place))
}

fn pose(id, place, rotation) { #{ target: id, translation: place, rotation: rotation } }

fn send(poses) { cmd("SetSceneParticipation", #{ poses: poses }) }

fn ready(ids) {
    for id in ids {
        if id < 0 || world_pos(id) == () { return false; }
    }
    true
}

fn on_tick(me, ctx) {
    if this.stage == "done" { return; }
    let now = sim_tick();
    let ids = [];
    for path in paths() { ids.push(find_path(path)); }
    if now > LIMIT_TICKS {
        let stage = this.stage;
        this.stage = "done";
        fail_fast("timed out in stage " + stage, TITLE, CHANNEL);
        return;
    }
    if now < START_TICK || !ready(ids) { return; }
    let hull = ids[0];
    let lamp = ids[1];
    let wheel = ids[2];
    let rig = ids[3];
    let probe = ids[4];
    let spent = now - this.since;

    if this.stage == "wait" {
        // The same poses in both orders, from different starting places.
        let place = [20.0, 5.0, -30.0];
        let light = [23.0, 7.0, -31.0];
        for turn in 0..2 {
            let away = send([pose(hull, [0.0, 2.0, 0.0], LEVEL)]);
            let list = [pose(lamp, light, LEVEL), pose(hull, place, TURNED)];
            if turn == 1 { list.reverse(); }
            let both = send(list);
            this.checks.push(t_true(away.ok && both.ok, `order ${turn}: refused: ${both}`));
            this.checks.push(t_max(off(hull, place), MAX_ERROR, `order ${turn}: hull, m off`));
            this.checks.push(t_max(off(lamp, light), MAX_ERROR, `order ${turn}: lamp, m off`));
        }
        this.stage = "order";
        this.since = now;
    } else if this.stage == "order" {
        if spent < SETTLE_TICKS { return; }
        this.checks.push(t_max(off(lamp, [23.0, 7.0, -31.0]), MAX_ERROR, "lamp after some steps, m off"));
        // The wheel was not named, so the hull carried it: +X of the hull is -Z.
        this.checks.push(t_max(off(wheel, [20.0, 5.0, -33.0]), MAX_ERROR, "wheel that the hull carries, m off"));

        // Relative to the parent: the deck is 1 m above the hull.
        let hung = pose(lamp, [2.0, 0.5, 0.0], LEVEL);
        hung.local = true;
        let relative = send([hung, pose(hull, [40.0, 5.0, 0.0], TURNED)]);
        this.checks.push(t_true(relative.ok, "a pose relative to the parent was refused: " + relative));
        this.checks.push(t_max(off(lamp, [40.0, 6.5, -2.0]), MAX_ERROR, "lamp placed on its parent, m off"));

        // Nothing moves when one pose of the command is refused.
        let hull_before = world_pos(hull);
        let wheel_before = world_pos(wheel);
        let lamp_before = world_pos(lamp);
        let nested = send([pose(hull, [0.0, 2.0, 0.0], LEVEL), pose(wheel, [9.0, 2.0, 0.0], LEVEL)]);
        this.checks.push(t_true(!nested.ok && nested.error.contains("rigid body below the rigid body"),
            "a rigid body below a moved rigid body must be refused with the reason: " + nested));
        let bad = send([pose(lamp, [0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.0]), pose(hull, [0.0, 2.0, 0.0], LEVEL)]);
        this.checks.push(t_true(!bad.ok, "a pose without an orientation must be refused"));
        let twice = send([pose(hull, [0.0, 2.0, 0.0], LEVEL), pose(hull, [1.0, 2.0, 0.0], LEVEL)]);
        this.checks.push(t_true(!twice.ok, "two poses for one target must be refused"));
        this.checks.push(t_max(off(hull, hull_before), 1.0e-9, "hull after refusals, m off"));
        this.checks.push(t_max(off(wheel, wheel_before), 1.0e-9, "wheel after refusals, m off"));
        this.checks.push(t_max(off(lamp, lamp_before), 1.0e-9, "lamp after refusals, m off"));

        // A body below a moved group, far enough for another grid cell.
        let far = cmd("SetSceneParticipation", #{
            poses: [pose(probe, [5003.0, 4.0, 0.0], LEVEL), pose(rig, [5000.0, 3.0, 0.0], TURNED)],
            bodies: [#{ target: probe, active: false }] });
        this.checks.push(t_true(far.ok, "a body below a moved group was refused: " + far));
        this.checks.push(t_max(off(rig, [5000.0, 3.0, 0.0]), MAX_ERROR, "far group, m off"));
        this.checks.push(t_max(off(probe, [5003.0, 4.0, 0.0]), MAX_ERROR, "far body, m off"));
        let back = cmd("SetSceneParticipation", #{ bodies: [#{ target: probe, active: true }] });
        this.checks.push(t_true(back.ok, "the far body was not let in: " + back));
        this.stage = "far";
        this.since = now;
    } else if this.stage == "far" {
        if spent < SETTLE_TICKS { return; }
        this.checks.push(t_max(off(probe, [5003.0, 4.0, 0.0]), MAX_ERROR, "far body after some steps, m off"));
        this.stage = "done";
        report_verdict(this.checks, TITLE, CHANNEL);
    }
}
