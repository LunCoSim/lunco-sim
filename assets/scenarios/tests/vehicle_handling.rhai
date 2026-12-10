// Vehicle handling acceptance for any driven vehicle.
//
// The program prim names its vehicle through `rel inputs:subject` and authors
// the manoeuvre and its limits as `inputs:` values, so each Twin tests its own
// vehicle on its own ground with the limits its physics justifies:
//
//   settle   brake for `settleTime`
//   straight `straightThrottle`, no steer, for `straightTime`
//   turn     `turnThrottle` at `turnSteer`, for `turnTime`
//   brake    full brake for `brakeTime`
//
// Straight and turn are measured over the second half of their phase, once
// the vehicle has reached steady motion. Sideslip is the velocity angle of the
// point `axleOffset` metres along the body forward axis (negative behind the
// centre): the unsteered rear axle of an Ackermann vehicle, or the centre of a
// skid-steer one. When `wheelbase` is positive the measured yaw rate is also
// compared with the Ackermann rate of the `heading_fl`/`heading_fr` outputs.
// The turn's pivot, the point of zero lateral velocity, must stay within
// `maxPivotOffset` of that point: at the rear axle for Ackermann steering,
// inside the wheel footprint for skid steering.
//
// A gripping vehicle tracks straight, turns at its steering geometry's rate
// with a small axle sideslip, and stops straight. A sliding one fails the named
// checks. `string[] inputs:expectedFailures` turns a fixture into a negative
// case: the verdict then passes only when exactly those checks fail.

import "lunco://scripting/tools/physics_acceptance" as physics_acceptance;

const VERDICT = "VEHICLE_HANDLING";
// Sideslip is an angle of the axle velocity; below this speed it is noise.
const MIN_SLIP_SPEED = 0.2;
const STOPPED_SPEED = 0.05;
const NUMBERS = ["axleOffset", "wheelbase", "settleTime", "straightThrottle", "straightTime",
    "turnThrottle", "turnSteer", "turnTime", "brakeTime", "minSpeed", "maxStraightHeadingDeg",
    "maxStraightSideslipDeg", "minTurnYawRate", "minYawRatio", "maxTurnSideslipDeg", "maxPivotOffset",
    "maxStopTime", "maxBrakeHeadingDeg"];

// The scenario entity is the program prim itself or the owner of the
// program child whose source is this script.
fn is_handling_program(path) {
    let record = query("QueryUsdPrim", #{ path: path, schemas: true, attrs: ["info:sourceAsset"] });
    record != () && record.ok != false && record.api_schemas != ()
        && record.api_schemas.contains("LunCoProgramAPI") && record.attrs != ()
        && record.attrs["info:sourceAsset"] != ()
        && record.attrs["info:sourceAsset"].to_string().contains("vehicle_handling.rhai")
}

fn program_path(me) {
    let path = usd_path(me);
    if path == () { throw "handling program has no USD path"; }
    if is_handling_program(path) { return path; }
    let own = query("QueryUsdPrim", #{ path: path, children: true });
    if own == () || own.ok == false { throw "handling program owner is unavailable at " + path; }
    let programs = [];
    for child in own.children { if is_handling_program(child) { programs.push(child); } }
    if programs.len() != 1 { throw "owner " + path + " must hold exactly one vehicle_handling program"; }
    programs[0]
}

fn program_inputs(me) {
    let path = program_path(me);
    let attrs = ["inputs:expectedFailures"];
    for name in NUMBERS { attrs.push("inputs:" + name); }
    let record = query("QueryUsdPrim", #{ path: path, attrs: attrs, rels: ["inputs:subject"] });
    if record == () || record.ok == false || record.attrs == () || record.relationships == () {
        throw "handling program inputs are unavailable at " + path;
    }
    let subjects = record.relationships["inputs:subject"];
    if subjects == () || subjects.len() != 1 {
        throw "handling program " + path + " must name exactly one inputs:subject";
    }
    let p = #{ subject_path: subjects[0], expected_failures: [] };
    for name in NUMBERS {
        let value = record.attrs["inputs:" + name];
        if value == () { throw "handling program " + path + " is missing inputs:" + name; }
        p[name] = value.to_float();
    }
    let expected = record.attrs["inputs:expectedFailures"];
    if expected != () { p.expected_failures = expected; }
    p
}

fn subject_entity(me, p) {
    let subject = find_path_in_stage(me, p.subject_path);
    if subject < 0 { throw "handling subject has no live entity: " + p.subject_path; }
    subject
}

fn simulation_dependencies(me, ctx) {
    let p = program_inputs(me);
    let subject = subject_entity(me, p);
    #{ modelica_entities: [subject], entity_reads: [subject], entity_writes: [subject],
       query_reads: ["QueryUsdPrim", "ReadPorts"], required_inputs: [] }
}

// Ackermann yaw rate of the rear-axle centre for the current front headings.
fn kinematic_yaw(subject, wheelbase, forward_mps) {
    let headings = #{};
    for port in query("ReadPorts", #{ api_id: subject, port_names: ["heading_fl", "heading_fr"] }).ports {
        if port.direction == "out" { headings[port.name] = port.value; }
    }
    if headings.heading_fl == () || headings.heading_fr == () {
        throw "Ackermann handling subject publishes no heading_fl/heading_fr outputs";
    }
    let tl = headings.heading_fl.tan();
    let tr = headings.heading_fr.tan();
    if tl.abs() < 1e-6 || tr.abs() < 1e-6 { return 0.0; }
    forward_mps * 2.0 / (wheelbase * (1.0 / tl + 1.0 / tr))
}

fn on_start(me, ctx) {
    this.done = false;
    this.elapsed = 0.0;
    try {
        this.p = program_inputs(me);
        this.subject = subject_entity(me, this.p);
    } catch (err) {
        this.done = true;
        report_verdict([err.to_string()], "VEHICLE HANDLING", VERDICT);
        return;
    }
    let p = this.p;
    this.t_straight = p.settleTime;
    this.t_turn = this.t_straight + p.straightTime;
    this.t_brake = this.t_turn + p.turnTime;
    this.t_end = this.t_brake + p.brakeTime;
    this.straight = physics_acceptance::handling_window();
    this.turn = physics_acceptance::handling_window();
    this.brake_slip = 0.0;
    this.straight_from = ();
    this.straight_to = ();
    this.brake_from = ();
    this.brake_to = ();
    this.brake_speed = 0.0;
    this.stop_time = ();
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    let p = this.p;
    let t = this.elapsed;
    let m = physics_acceptance::planar_motion(this.subject, p.axleOffset);
    if m.ok != true {
        this.done = true;
        report_verdict([m.error], "VEHICLE HANDLING", VERDICT);
        return;
    }
    let moving = m.forward_mps.abs() > MIN_SLIP_SPEED;
    if t < this.t_straight {
        brake(this.subject);
    } else if t < this.t_turn {
        drive(this.subject, p.straightThrottle, 0.0);
        if t >= this.t_straight + 0.5 * p.straightTime {
            if this.straight_from == () { this.straight_from = m.forward; }
            this.straight_to = m.forward;
            if moving { this.straight = physics_acceptance::handling_add(this.straight, m, ()); }
        }
    } else if t < this.t_brake {
        drive(this.subject, p.turnThrottle, p.turnSteer);
        if t >= this.t_turn + 0.5 * p.turnTime && moving {
            let k = if p.wheelbase > 0.0 { kinematic_yaw(this.subject, p.wheelbase, m.forward_mps) } else { () };
            this.turn = physics_acceptance::handling_add(this.turn, m, k);
        }
    } else if t < this.t_end {
        // Straighten for one second, then brake from the straight-line state.
        let braking = t >= this.t_brake + 1.0;
        if !braking {
            drive(this.subject, p.turnThrottle, 0.0);
            this.brake_speed = m.forward_mps.abs();
            return;
        }
        brake(this.subject);
        if this.brake_from == () { this.brake_from = m.forward; }
        this.brake_to = m.forward;
        if moving { this.brake_slip = max(this.brake_slip, m.sideslip_rad.abs()); }
        if this.stop_time == () && m.forward_mps.abs() < STOPPED_SPEED {
            this.stop_time = t - this.t_brake - 1.0;
        }
    } else {
        this.done = true;
        brake(this.subject);
        finish(p, this);
    }
}

fn check(results, name, ok, message) {
    results.push(#{ name: name, ok: ok, message: message });
    results
}

// Score the recorded phases `st` against the program limits `p`.
fn finish(p, st) {
    let s = physics_acceptance::handling_summary(st.straight);
    let turn = physics_acceptance::handling_summary(st.turn);
    let results = [];
    if s.ok != true || turn.ok != true {
        report_verdict(["handling phases produced no moving samples (straight "
            + s.ok + ", turn " + turn.ok + ")"], "VEHICLE HANDLING", VERDICT);
        return;
    }
    let straight_heading = physics_acceptance::heading_change_deg(st.straight_from, st.straight_to);
    let brake_heading = physics_acceptance::heading_change_deg(st.brake_from, st.brake_to);
    let expected_yaw = if p.turnSteer > 0.0 { -1 } else { 1 };
    results = check(results, "straight_speed", s.mean_speed_mps >= p.minSpeed,
        "straight speed " + r2(s.mean_speed_mps) + " m/s below " + p.minSpeed);
    results = check(results, "straight_heading", straight_heading.abs() <= p.maxStraightHeadingDeg,
        "heading wandered " + r2(straight_heading) + " deg while driving straight");
    results = check(results, "straight_sideslip", s.max_sideslip_deg <= p.maxStraightSideslipDeg,
        "straight-line sideslip reached " + r2(s.max_sideslip_deg) + " deg");
    results = check(results, "turn_direction", turn.yaw_direction == expected_yaw,
        "steer " + p.turnSteer + " yawed the wrong way");
    results = check(results, "turn_yaw_rate", turn.mean_yaw_rate_radps >= p.minTurnYawRate,
        "turn yaw rate " + r2(turn.mean_yaw_rate_radps) + " rad/s below " + p.minTurnYawRate);
    if p.wheelbase > 0.0 {
        results = check(results, "turn_yaw_ratio", turn.yaw_ratio != () && turn.yaw_ratio >= p.minYawRatio,
            "vehicle ploughed out of the turn: yaw ratio " + r2(turn.yaw_ratio));
    }
    results = check(results, "turn_sideslip", turn.mean_sideslip_deg <= p.maxTurnSideslipDeg,
        "axle drifted " + r2(turn.mean_sideslip_deg) + " deg in the steady turn");
    results = check(results, "turn_pivot", turn.pivot_offset_m != () && turn.pivot_offset_m.abs() <= p.maxPivotOffset,
        "turn pivots " + r2(turn.pivot_offset_m) + " m from the axle point, beyond " + p.maxPivotOffset + " m");
    results = check(results, "brake_stop", st.stop_time != () && st.stop_time <= p.maxStopTime,
        "braking from " + r2(st.brake_speed) + " m/s did not stop within " + p.maxStopTime + " s");
    results = check(results, "brake_heading", brake_heading.abs() <= p.maxBrakeHeadingDeg,
        "heading swung " + r2(brake_heading) + " deg while braking");

    let evidence = #{
        subject: p.subject_path,
        straight: s, straight_heading_deg: straight_heading,
        turn: turn,
        brake_from_mps: st.brake_speed, stop_time_s: st.stop_time,
        brake_heading_deg: brake_heading, brake_max_sideslip_deg: st.brake_slip * 57.29577951308232,
        failed: [],
    };
    for r in results { if !r.ok { evidence.failed.push(r.name); } }
    print("[vehicle-handling] " + p.subject_path + " straight " + r2(s.mean_speed_mps) + " m/s heading "
        + r2(straight_heading) + " deg slip " + r2(s.max_sideslip_deg) + " deg | turn "
        + r2(turn.mean_speed_mps) + " m/s yaw " + r2(turn.mean_yaw_rate_radps) + " rad/s ratio "
        + (if turn.yaw_ratio == () { "-" } else { r2(turn.yaw_ratio) }) + " slip "
        + r2(turn.mean_sideslip_deg) + " deg pivot " + r2(turn.pivot_offset_m) + " m | brake from " + r2(st.brake_speed) + " m/s stop "
        + st.stop_time + " s heading " + r2(brake_heading) + " deg | failed " + evidence.failed);
    emit("VEHICLE_HANDLING_EVIDENCE", evidence);

    let failures = [];
    if p.expected_failures.is_empty() {
        for r in results { if !r.ok { failures.push(r.message); } }
    } else {
        for r in results {
            let expected = p.expected_failures.contains(r.name);
            if expected && r.ok { failures.push("negative case passed check " + r.name); }
            if !expected && !r.ok { failures.push("negative case also failed " + r.name + ": " + r.message); }
        }
    }
    report_verdict(failures, "VEHICLE HANDLING", VERDICT);
}

fn on_stop(me, ctx) {
    if this.subject != () && this.subject >= 0 { brake(this.subject); }
}
