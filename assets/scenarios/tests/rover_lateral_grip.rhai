// Rover handling on lunar regolith through the Modelica wheel-soil contact.
//
// Two instances of the same Ackermann rover (raycast and jointed realizations)
// stand on a LunCoSoilAPI ground and hold a slow full-lock turn. The standard
// regolith tire carries the measured WES side-force curve, so
// LunCo.Mobility.RegolithWheelContact supplies the contact: the jointed wheels
// sink by the Bekker front-arc depth, and the unsteered rear axle follows the
// chassis heading with little side slip. The measured yaw rate stays near the
// kinematic Ackermann rate v * tan(heading) / wheelbase.
//
// A third, jointed rover turns on a rigid slab without soil. It is the negative
// case: the same sinkage observation must read zero there, so the soil check
// cannot pass on a rigid support.

import "lunco://scripting/tools/physics_acceptance" as physics_acceptance;

const ROOT = "/RoverLateralGrip";
const WHEELBASE = 2.45;
const SETTLE_S = 1.0;
const SAMPLE_FROM_S = 5.0;
const END_S = 9.0;
const THROTTLE = 0.35;
const MIN_SPEED = 0.3;
const MIN_YAW_RATIO = 0.85;
const MAX_REAR_SLIP_DEG = 1.5;
// Bekker front-arc sinkage of a 0.4 m x 0.3 m wheel under its lunar rover
// load in the authored soil is about 17 mm.
const MIN_SINKAGE_M = 0.005;
const MAX_SINKAGE_M = 0.04;

fn simulation_dependencies(me, ctx) {
    let wheels = [];
    for rover in ["RoverPhysical", "RoverRigid"] {
        for w in ["RL", "RR"] {
            wheels.push(find_path(ROOT + "/" + rover + "/Suspension_" + w + "/Wheel_" + w));
        }
    }
    #{
        modelica_entities: [
            find_path(ROOT + "/RoverRaycast"),
            find_path(ROOT + "/RoverPhysical"),
            find_path(ROOT + "/RoverRigid"),
        ],
        entity_reads: wheels, entity_writes: [], query_reads: [], required_inputs: [],
    }
}

fn new_sample(name, path, jointed) {
    let id = find_path(ROOT + "/" + path);
    let wheels = [];
    if jointed {
        for w in ["RL", "RR"] {
            wheels.push(find_path(ROOT + "/" + path + "/Suspension_" + w + "/Wheel_" + w));
        }
    }
    #{ name: name, id: id, wheels: wheels, n: 0, measured: 0.0, kinematic: 0.0,
       speed: 0.0, slip: 0.0, sink_n: 0, sinkage: 0.0 }
}

fn on_start(me, ctx) {
    this.elapsed = 0.0;
    this.done = false;
    this.rovers = [
        new_sample("raycast", "RoverRaycast", false),
        new_sample("physical", "RoverPhysical", true),
        new_sample("rigid control", "RoverRigid", true),
    ];
    let missing = [];
    for s in this.rovers {
        if s.id < 0 { missing.push(s.name + " rover did not compose"); }
        for w in s.wheels { if w < 0 { missing.push(s.name + " rear wheel did not compose"); } }
    }
    if !missing.is_empty() {
        this.done = true;
        report_verdict(missing, "ROVER LATERAL GRIP", "ROVER_LATERAL_GRIP");
    }
}

// Yaw rate, rear-axle side slip and rear-wheel sinkage of one rover this tick.
// The rear axle carries no steering, so in a gripping turn its centre moves
// along the chassis heading.
fn accumulate(s) {
    let m = physics_acceptance::planar_motion(s.id, -0.5 * WHEELBASE);
    let hfl = get(s.id, "heading_fl");
    let hfr = get(s.id, "heading_fr");
    if m.ok != true || hfl == () || hfr == () { return s; }
    let kinematic = m.forward_mps * 0.5 * (hfl.tan() + hfr.tan()) / WHEELBASE;
    s.n += 1;
    s.measured += m.yaw_rate_radps.abs();
    s.kinematic += kinematic.abs();
    s.speed += m.forward_mps.abs();
    s.slip += m.sideslip_rad.abs();
    for w in s.wheels {
        let force = get(w, "WheelForceSample");
        if force != () && force.sinkage_m != () {
            s.sink_n += 1;
            s.sinkage += force.sinkage_m;
        }
    }
    s
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed < SETTLE_S {
        for s in this.rovers { brake(s.id); }
        return;
    }
    for s in this.rovers { drive(s.id, THROTTLE, 1.0); }
    if this.elapsed < SAMPLE_FROM_S { return; }
    let next = [];
    for s in this.rovers { next.push(accumulate(s)); }
    this.rovers = next;
    if this.elapsed < END_S { return; }

    let checks = [];
    for s in this.rovers {
        if s.n == 0 {
            checks.push(s.name + " rover produced no turn samples");
            continue;
        }
        let n = s.n.to_float();
        let speed = s.speed / n;
        let ratio = if s.kinematic > 0.0 { s.measured / s.kinematic } else { 0.0 };
        let slip_deg = s.slip / n * 57.29577951308232;
        let line = "[lateral-grip] " + s.name + " speed=" + r2(speed) + "m/s yaw_ratio="
            + r2(ratio) + " rear_slip=" + r2(slip_deg) + "deg";
        let sinkage = ();
        if !s.wheels.is_empty() {
            checks.push(t_true(s.sink_n > 0, s.name + " rover published no wheel force samples"));
            if s.sink_n > 0 {
                sinkage = s.sinkage / s.sink_n.to_float();
                line += " sinkage=" + r2(sinkage * 1000.0) + "mm";
            }
        }
        print(line);
        checks.push(t_true(speed > MIN_SPEED, s.name + " rover did not drive the turn: " + r2(speed) + " m/s"));
        if s.name == "rigid control" {
            checks.push(t_true(sinkage == 0.0,
                "rigid control rover reported soil sinkage on a support without LunCoSoilAPI: " + sinkage));
            continue;
        }
        checks.push(t_true(ratio > MIN_YAW_RATIO,
            s.name + " rover ploughed out of the turn: yaw ratio " + r2(ratio)));
        checks.push(t_true(slip_deg < MAX_REAR_SLIP_DEG,
            s.name + " rover rear axle drifted " + r2(slip_deg) + " deg"));
        if sinkage != () {
            checks.push(t_true(sinkage > MIN_SINKAGE_M && sinkage < MAX_SINKAGE_M,
                s.name + " rover sinkage " + sinkage + " m is not the Modelica soil contact"));
        }
    }
    for s in this.rovers { brake(s.id); }
    this.done = true;
    report_verdict(checks, "ROVER LATERAL GRIP", "ROVER_LATERAL_GRIP");
}

fn on_stop(me, ctx) {
    if this.rovers == () { return; }
    for s in this.rovers { if s.id >= 0 { brake(s.id); } }
}
