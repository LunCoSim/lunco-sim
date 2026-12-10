// Generic live physics/readiness evidence for authored scene tests.
//
// The solver and all runtime state remain in their owning Rust systems. These
// helpers only compose the existing public reads into small, typed
// reports so a Twin test can use the same acceptance vocabulary for a rover,
// articulated mechanism, habitat, or landing fixture.

fn evidence_error(message) {
    #{ ok: false, kind: "physics_evidence", error: message }
}

/// Validate the runtime's clock and compute-profile observations before comparing any
/// physical samples.  A scene test should call this once near its start and
/// carry the returned report into its verdict; this keeps pool-profile policy
/// generic instead of reimplementing clock or pool inspection in each Twin.
fn single_thread_physics_profile_acceptance() {
    let clocks = clock_snapshot();
    if clocks == () {
        return #{ ok: false, kind: "physics_compute_profile", errors: [
            "clock_snapshot was unavailable",
        ]};
    }
    let errors = [];
    if clocks.clock_contract_ok != true {
        errors.push(if clocks.clock_contract_error == "" {
            "simulation clock contract is invalid"
        } else {
            clocks.clock_contract_error
        });
    }
    if clocks.physics_profile_known != true {
        errors.push(if clocks.physics_profile_error == "" {
            "physics compute-pool profile is unavailable"
        } else {
            clocks.physics_profile_error
        });
    }
    if clocks.physics_profile_known == true && clocks.physics_compute_threads != 1 {
        errors.push("this acceptance profile requires exactly one Compute thread");
    }
    #{
        ok: errors.len() == 0,
        kind: "physics_compute_profile",
        errors: errors,
        clocks: clocks,
    }
}

/// Capture one entity's pose, velocity, speed, contact manifold, and optional
/// joint-drive facts at the current simulation instant.
fn sample(entity) {
    if entity == () || entity < 0 {
        return evidence_error("sample requires a registered entity id");
    }
    let position = world_pos(entity);
    let linear_velocity = velocity(entity);
    let contact = contact_debug(entity);
    let drive = joint_drive(entity);
    if position == () && linear_velocity == () && contact == () && drive == () {
        return evidence_error("entity has no readable physics evidence");
    }
    #{
        ok: true,
        kind: "physics_sample",
        entity: entity,
        position: position,
        velocity: linear_velocity,
        speed: if linear_velocity == () { () } else { vlen(linear_velocity) },
        contact: contact,
        joint_drive: drive,
    }
}

/// Read solver contact geometry for one body and preserve the raw snapshot.
fn contact_report(entity) {
    if entity == () || entity < 0 {
        return evidence_error("contact_report requires a registered entity id");
    }
    let contact = contact_debug(entity);
    if contact == () {
        return evidence_error("contact_debug returned no snapshot");
    }
    #{ ok: true, kind: "contact_report", entity: entity, contact: contact }
}

/// Check the contact evidence needed by a generic landing/release test.
/// Thresholds are supplied by the authored fixture; the tool never assumes
/// the geometry or solver tolerances of a particular vehicle.
fn contact_acceptance(report, min_touching_pairs, min_manifolds, max_penetration) {
    if report == () || report.ok != true || report.contact == () {
        return #{ ok: false, kind: "contact_acceptance", errors: [
            "contact acceptance has no contact report",
        ]};
    }
    let contact = report.contact;
    let errors = [];
    if contact.touching_pair_count < min_touching_pairs {
        errors.push("touching pair count is below the authored minimum");
    }
    if contact.manifold_count < min_manifolds {
        errors.push("manifold count is below the authored minimum");
    }
    if contact.max_penetration > max_penetration {
        errors.push("maximum penetration exceeds the authored limit");
    }
    #{
        ok: errors.len() == 0,
        kind: "contact_acceptance",
        errors: errors,
        touching_pair_count: contact.touching_pair_count,
        manifold_count: contact.manifold_count,
        max_penetration: contact.max_penetration,
        report: report,
    }
}

/// Check a measured constraint distance between two explicit bodies.
fn joint_distance_acceptance(anchor, body, max_distance, tolerance) {
    if anchor == () || body == () || anchor < 0 || body < 0 {
        return evidence_error("joint distance requires two registered entity ids");
    }
    let anchor_position = world_pos(anchor);
    let body_position = world_pos(body);
    if anchor_position == () || body_position == () {
        return evidence_error("joint distance could not read both body positions");
    }
    let measured = vlen(vsub(body_position, anchor_position));
    let limit = max_distance + tolerance;
    #{
        ok: measured <= limit,
        kind: "joint_distance_acceptance",
        anchor: anchor,
        body: body,
        measured: measured,
        limit: limit,
        error: if measured <= limit { "" } else { "joint distance exceeds the authored limit" },
    }
}

/// Check that two explicit positions demonstrate the minimum motion expected
/// from a drive/command. A zero move remains a failure, preventing dead tests.
fn motion_acceptance(before, after, minimum_distance) {
    if before == () || after == () || before.len() != 3 || after.len() != 3 {
        return evidence_error("motion acceptance requires two 3D positions");
    }
    let measured = vlen(vsub(after, before));
    #{
        ok: measured >= minimum_distance,
        kind: "motion_acceptance",
        measured: measured,
        minimum: minimum_distance,
        error: if measured >= minimum_distance { "" } else { "measured motion is below the authored minimum" },
    }
}

/// Summarize sampled states for a generic settling criterion. The scenario
/// owns sampling cadence and may combine this with contact or joint reports.
fn settling_acceptance(samples, max_speed, max_penetration) {
    if samples == () || samples.len() == 0 {
        return evidence_error("settling acceptance requires at least one sample");
    }
    let peak_speed = 0.0;
    let peak_penetration = 0.0;
    let errors = [];
    for item in samples {
        if item == () || item.ok != true || item.speed == () {
            errors.push("a settling sample has no finite speed");
            continue;
        }
        if item.speed > peak_speed { peak_speed = item.speed; }
        if item.contact != () && item.contact.max_penetration > peak_penetration {
            peak_penetration = item.contact.max_penetration;
        }
    }
    if peak_speed > max_speed {
        errors.push("peak settling speed exceeds the authored limit");
    }
    if peak_penetration > max_penetration {
        errors.push("peak settling penetration exceeds the authored limit");
    }
    #{
        ok: errors.len() == 0,
        kind: "settling_acceptance",
        samples: samples.len(),
        peak_speed: peak_speed,
        peak_penetration: peak_penetration,
        max_speed: max_speed,
        max_penetration: max_penetration,
        errors: errors,
    }
}

/// Collect the existing readiness, binding, and runtime-diagnostic surfaces.
/// This is the generic report used to distinguish a physical failure from a
/// model/connection that never became admissible.
fn system_evidence() {
    let readiness = query("GetReadiness", #{});
    let bindings = query("BindingStatus", #{});
    let diagnostics = query("RuntimeDiagnostics", #{});
    if readiness == () || bindings == () || diagnostics == () {
        return evidence_error("one or more runtime evidence queries were unavailable");
    }
    #{
        ok: true,
        kind: "physics_system_evidence",
        readiness: readiness,
        bindings: bindings,
        diagnostics: diagnostics,
    }
}

/// Fail closed on readiness faults and runtime errors while preserving the
/// complete reports for a useful authored verdict.
fn system_acceptance(evidence) {
    if evidence == () || evidence.ok != true {
        return evidence_error("system evidence is unavailable");
    }
    let errors = [];
    if evidence.readiness.faulted == true {
        errors.push("readiness reports a runtime fault");
    }
    for finding in evidence.diagnostics.findings {
        if finding.severity == "error" {
            errors.push("runtime diagnostics contain errors");
            break;
        }
    }
    if evidence.bindings.runtime_fault != () {
        errors.push("binding status reports a runtime fault");
    }
    #{ ok: errors.len() == 0, kind: "physics_system_acceptance", errors: errors, evidence: evidence }
}

/// Planar motion of a vehicle body this tick, read from the rigid-body ports.
/// `forward_mps` and `lateral_mps` are body-frame speeds; `yaw_rate_radps` is
/// the angular rate about the body up axis. `axle_offset_m` places the point
/// whose sideslip is measured on the body forward axis (negative behind the
/// centre): an unsteered axle for an Ackermann vehicle, zero for a skid-steer
/// pivot. `sideslip_rad` is that point's velocity angle off the heading, so a
/// gripping axle reads near zero and a drifting one grows with the slide.
fn planar_motion(entity, axle_offset_m) {
    if entity == () || entity < 0 {
        return evidence_error("planar_motion requires a registered entity id");
    }
    let v = velocity3(entity);
    let forward = world_forward3(entity);
    let right = world_right3(entity);
    let up = world_up3(entity);
    let wx = get(entity, "angvel_x");
    let wy = get(entity, "angvel_y");
    let wz = get(entity, "angvel_z");
    if v == () || forward == () || right == () || up == () || wx == () || wy == () || wz == () {
        return evidence_error("entity has no readable rigid-body velocity or orientation");
    }
    let w = vec3(wx, wy, wz);
    let axle_velocity = vadd(v, vcross(w, vscale(forward, axle_offset_m)));
    let forward_mps = vdot(v, forward);
    let lateral_mps = vdot(axle_velocity, right);
    #{
        ok: true,
        kind: "planar_motion",
        forward_mps: forward_mps,
        lateral_mps: lateral_mps,
        yaw_rate_radps: vdot(w, up),
        sideslip_rad: atan(lateral_mps, forward_mps.abs()),
        forward: vec3_array(forward),
    }
}

/// An empty handling window for `handling_add`/`handling_summary`.
fn handling_window() {
    #{ kind: "handling_window", samples: 0, speed: 0.0, yaw: 0.0, yaw_sign: 0.0, lateral: 0.0,
       kinematic_samples: 0, kinematic_yaw: 0.0, sideslip: 0.0, max_sideslip: 0.0 }
}

/// Add one `planar_motion` sample. `kinematic_yaw_radps` is the yaw rate the
/// vehicle's steering geometry commands at the sample speed, or () when the
/// fixture has no kinematic reference (for example a skid-steer pivot).
fn handling_add(window, motion, kinematic_yaw_radps) {
    if motion == () || motion.ok != true { return window; }
    window.samples += 1;
    window.speed += motion.forward_mps.abs();
    window.yaw += motion.yaw_rate_radps.abs();
    window.yaw_sign += motion.yaw_rate_radps;
    window.lateral += motion.lateral_mps;
    window.sideslip += motion.sideslip_rad.abs();
    window.max_sideslip = max(window.max_sideslip, motion.sideslip_rad.abs());
    if kinematic_yaw_radps != () {
        window.kinematic_samples += 1;
        window.kinematic_yaw += kinematic_yaw_radps.abs();
    }
    window
}

/// Mean speed, yaw response and sideslip over a window. `yaw_ratio` is the
/// measured yaw rate over the kinematic one (1 = the vehicle follows its
/// steering geometry; below 1 it ploughs), or () without a kinematic
/// reference. `yaw_direction` is the sign of the mean yaw rate.
/// `pivot_offset_m` locates the turn's point of zero lateral velocity along
/// the body forward axis, relative to the measured axle point, or () while
/// the vehicle is not yawing.
fn handling_summary(window) {
    if window == () || window.samples == 0 {
        return evidence_error("handling window holds no samples");
    }
    let n = window.samples.to_float();
    let deg = 57.29577951308232;
    #{
        ok: true,
        kind: "handling_summary",
        samples: window.samples,
        mean_speed_mps: window.speed / n,
        mean_yaw_rate_radps: window.yaw / n,
        yaw_direction: if window.yaw_sign > 0.0 { 1 } else if window.yaw_sign < 0.0 { -1 } else { 0 },
        yaw_ratio: if window.kinematic_samples > 0 && window.kinematic_yaw > 0.0 {
            window.yaw / window.kinematic_yaw
        } else { () },
        pivot_offset_m: if window.yaw_sign.abs() > 0.0 { window.lateral / window.yaw_sign } else { () },
        mean_sideslip_deg: window.sideslip / n * deg,
        max_sideslip_deg: window.max_sideslip * deg,
    }
}

/// Signed horizontal heading change in degrees, within (-180, 180], between
/// two `planar_motion.forward` vectors.
fn heading_change_deg(forward_a, forward_b) {
    if forward_a == () || forward_b == () { return (); }
    let a = atan(forward_a[0], -forward_a[2]);
    let b = atan(forward_b[0], -forward_b[2]);
    let d = (a - b) * 57.29577951308232;
    if d > 180.0 { d -= 360.0; }
    if d < -180.0 { d += 360.0; }
    d
}
