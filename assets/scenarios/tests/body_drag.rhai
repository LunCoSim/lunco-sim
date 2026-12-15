// Production gate: the simulation-owned body-drag transaction and runtime
// mass/damping port writes. The fixture is the dynamic 50 kg Box50 under lunar
// gravity in body_drag.usda.
// A drag makes the body kinematic and holds physics; cancel restores the
// original pose, commit keeps the dragged pose, and both return the body to
// dynamic. Commands that do not follow Begin/Update/End are rejected.
const TEST_KIND = "headless";
const BODY = "/SandboxScene/Box50";
const LIFTED = [6.0, 3.0, 0.0];
const IDENTITY = [0.0, 0.0, 0.0, 1.0];
const POSITION_TOLERANCE = 0.02;

fn simulation_dependencies(me, ctx) {
    let body = find_path(BODY);
    #{modelica_entities: [], entity_reads: [body], entity_writes: [body],
      query_reads: [], required_inputs: []}
}

fn on_start(me, ctx) {
    this.body = find_path(BODY);
    this.t = 0.0;
    this.phase = 0;
    this.rest = ();
    this.released_at = 0.0;
    this.done = false;
    this.failures = [];
}

fn fail(me, message) {
    if !me.done {
        me.done = true;
        report_verdict([message], "BODY DRAG", "BODY_DRAG");
    }
}

fn distance(a, b) {
    if a == () || b == () { return 1.0e9; }
    vlen(vsub(a, b))
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.t += dt();
    let b = this.body;
    if this.phase == 0 {
        // Let the box settle on the ground before dragging it.
        if this.t < 1.0 { return; }
        this.rest = world_pos(b);
        this.failures.push(t_true(!cmd("UpdateBodyDrag", #{entity_id:b, translation:LIFTED, rotation:IDENTITY}).ok,
            "an update without an open drag is rejected"));
        this.failures.push(t_true(!cmd("EndBodyDrag", #{entity_id:b, commit:true}).ok,
            "an end without an open drag is rejected"));
        let begin = cmd("BeginBodyDrag", #{entity_id:b});
        if !begin.ok { fail(this, "BeginBodyDrag was rejected: " + begin.error); return; }
        this.failures.push(t_true(!cmd("BeginBodyDrag", #{entity_id:b}).ok,
            "a second drag of the same body is rejected"));
        this.failures.push(t_true(!cmd("UpdateBodyDrag", #{entity_id:b, translation:LIFTED, rotation:[0.0, 0.0, 0.0, 0.0]}).ok,
            "a degenerate drag rotation is rejected"));
        let moved = cmd("UpdateBodyDrag", #{entity_id:b, translation:LIFTED, rotation:IDENTITY});
        let cancelled = cmd("EndBodyDrag", #{entity_id:b, commit:false});
        if !moved.ok || !cancelled.ok { fail(this, "cancelled drag was rejected"); return; }
        let edited = cmd("SetPorts", #{target:b, writes:[["mass", 60.0], ["angular_damping", 0.2]]});
        if !edited.ok { fail(this, "body mass and damping write was rejected: " + edited.error); return; }
        // A rejected write changes nothing, including its valid fields: the
        // mass must stay at 60 kg and the linear damping at zero.
        this.failures.push(t_true(!cmd("SetPorts", #{target:b, writes:[["mass", -1.0]]}).ok,
            "a nonpositive mass is rejected"));
        this.failures.push(t_true(!cmd("SetPorts", #{target:b, writes:[["mass", 80.0], ["linear_damping", -0.5]]}).ok,
            "a negative damping rejects the whole write"));
        this.phase = 1;
        this.released_at = this.t;
    } else if this.phase == 1 {
        if this.t - this.released_at < 0.5 { return; }
        this.failures.push(t_true(abs(port(b, "mass") - 60.0) < 1.0e-3
            && abs(port(b, "angular_damping") - 0.2) < 1.0e-6 && port(b, "linear_damping") == 0.0,
            "accepted mass and damping reach the solver and a rejected write leaves them"));
        this.failures.push(t_true(distance(world_pos(b), this.rest) < POSITION_TOLERANCE,
            "a cancelled drag restores the original resting pose"));
        let begin = cmd("BeginBodyDrag", #{entity_id:b});
        let moved = cmd("UpdateBodyDrag", #{entity_id:b, translation:LIFTED, rotation:IDENTITY});
        let committed = cmd("EndBodyDrag", #{entity_id:b, commit:true});
        if !begin.ok || !moved.ok || !committed.ok { fail(this, "committed drag was rejected"); return; }
        this.phase = 2;
        this.released_at = this.t;
    } else if this.phase == 2 {
        let p = world_pos(b);
        if p == () { return; }
        this.failures.push(t_true(distance(p, LIFTED) < 0.05,
            "a committed drag keeps the dragged pose at release"));
        this.phase = 3;
    } else if this.phase == 3 {
        // Released at rest and dynamic again: it falls about 0.29 m in 0.6 s.
        if this.t - this.released_at < 0.6 { return; }
        let p = world_pos(b);
        this.failures.push(t_true(p != () && p[1] < LIFTED[1] - 0.15 && p[1] > LIFTED[1] - 0.5,
            "the released body is dynamic again and falls from rest"));
        this.done = true;
        report_verdict(this.failures, "BODY DRAG", "BODY_DRAG");
    }
}
