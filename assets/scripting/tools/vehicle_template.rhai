//! Plans for a skid-steer rover from a few numbers.
//!
//! The template is a shipped assembly: `skid_rover` for four wheels,
//! `six_wheel_rover` for six. It brings the running gear, motors, gearboxes,
//! battery, drive law and controls, already wired. Two plans make it a new
//! vehicle, and neither changes anything by itself:
//!
//! 1. `instance_plan(doc, edit_target, parent, name, position, spec)` places the
//!    assembly with its parking brake on.
//! 2. `fit_plan(doc, edit_target, path, spec, measured_mass_kg)` reads the placed
//!    assembly and plans the edits that give it the track, wheelbase and mass of
//!    `spec`. It needs the composed rover, so apply the first plan before it. Take
//!    the measured mass from `QueryPhysicsState` of the live rover.
//!
//! `spec` is `#{ wheel_count, track_m, wheelbase_m, mass_kg }`: the distance
//! between the left and right wheel centres, the distance between the first and
//! the last axle, and the mass of the whole vehicle. Send the `ops` of a plan
//! through `assembly_edit::propose` or `assembly_edit::batch`.
//!
//! Wheels, tyres and drivetrain keep their shipped sizes, so the axle inertia
//! still suits the motor. For other wheels or steering follow the `build-vehicle`
//! skill.

import "assembly_builder" as assembly_builder;

// Chassis and stations stretch with the track and the wheelbase. Drive units,
// battery and lights keep their size, so beyond these factors they no longer fit.
const STRETCH_MIN = 0.7;
const STRETCH_MAX = 1.5;

fn ui_label() { "Vehicle template" }
fn ui_hint() { "Plan a rover: instance_plan(doc, edit_target, parent, name, position, spec), then fit_plan(doc, edit_target, path, spec, measured_mass_kg)" }

fn refuse(message) { #{ ok: false, error: message, ops: [] } }

// A finite positive number as a float, or ().
fn positive(value) {
    let number = f64_from(value);
    if number == () || number <= 0.0 { return (); }
    number
}

fn template_asset(wheel_count) {
    switch wheel_count {
        4 => "lunco://vessels/rovers/skid_rover.usda",
        6 => "lunco://vessels/rovers/six_wheel_rover.usda",
        _ => (),
    }
}

/// The numbers of a spec as floats, or a refusal that names the first bad one.
fn checked_spec(spec) {
    if !map_is(spec) { return refuse("spec must be a map with wheel_count, track_m, wheelbase_m and mass_kg"); }
    if template_asset(spec.wheel_count) == () {
        return refuse("wheel_count must be 4 or 6: no shipped running gear has " + spec.wheel_count + " wheels");
    }
    let out = #{ ok: true, wheel_count: spec.wheel_count };
    for name in ["track_m", "wheelbase_m", "mass_kg"] {
        out[name] = positive(spec[name]);
        if out[name] == () { return refuse(name + " must be a finite positive number"); }
    }
    out
}

/// Place the template of `spec` below `parent`, parked.
fn instance_plan(doc, edit_target, parent, name, position, spec) {
    let wanted = checked_spec(spec);
    if !wanted.ok { return wanted; }
    let plan = assembly_builder::referenced_instance_plan(doc, edit_target, parent, name, "Xform",
        template_asset(wanted.wheel_count), position, (), (), (),
        [#{ name: "inputs:brake", type_name: "double", value: "1.0" }]);
    if plan.ok { plan.kind = "vehicle_template_instance"; }
    plan
}

fn read(doc, path) {
    assembly_builder::composed_query(doc, #{ path: path, children: true, schemas: true,
        attrs: ["xformOp:translate", "xformOp:scale", "xformOpOrder", "physics:mass", "physics:localPos0",
            "physxVehicleSuspension:springStrength", "physxVehicleSuspension:springDamperRate"] })
}

fn has_wheel(prim) { prim.api_schemas.contains("PhysxVehicleWheelAttachmentAPI") }

fn stretch_refusal(name, wanted, shipped) {
    let factor = wanted / shipped;
    if factor >= STRETCH_MIN && factor <= STRETCH_MAX { return (); }
    name + " " + wanted + " m does not suit the template: from " + (shipped * STRETCH_MIN) + " to " + (shipped * STRETCH_MAX) + " m"
}

/// Give the placed template at `path` the track, wheelbase and mass of `spec`.
fn fit_plan(doc, edit_target, path, spec, measured_mass_kg) {
    let wanted = checked_spec(spec);
    if !wanted.ok { return wanted; }
    let measured = positive(measured_mass_kg);
    if measured == () { return refuse("measured_mass_kg is missing: read it from QueryPhysicsState of the live rover"); }
    let root = read(doc, path);
    if !assembly_builder::query_ok(root) { return refuse(path + " is not in the composed document"); }

    // A wheel is a child of the vehicle or of its suspension carrier. The child
    // of the vehicle holds the station.
    let parts = [];
    let wheels = [];
    let chassis = ();
    let low = ();
    let high = ();
    for child_path in root.children {
        let part = read(doc, child_path);
        if !assembly_builder::query_ok(part) { return refuse(child_path + " is unavailable"); }
        parts.push(part);
        if child_path == path + "/Chassis" { chassis = part; }
        let wheel = if has_wheel(part) { part } else { () };
        if wheel == () {
            for inner_path in part.children {
                let inner = read(doc, inner_path);
                if assembly_builder::query_ok(inner) && has_wheel(inner) { wheel = inner; }
            }
        }
        if wheel == () { continue; }
        wheels.push(wheel);
        let at = part.attrs["xformOp:translate"];
        if at == () { return refuse(child_path + " holds a wheel but has no position"); }
        if low == () { low = at; high = at; }
        for i in 0..3 { low[i] = min(low[i], at[i]); high[i] = max(high[i], at[i]); }
    }
    if wheels.len() != wanted.wheel_count { return refuse(path + " has " + wheels.len() + " wheels, not " + wanted.wheel_count); }
    if chassis == () || positive(chassis.attrs["physics:mass"]) == () || chassis.attrs["xformOp:scale"] == () {
        return refuse(path + " has no Chassis with a mass and a scale");
    }
    let track = high[0] - low[0];
    let wheelbase = high[2] - low[2];
    if !(track > 0.0 && wheelbase > 0.0) { return refuse(path + ": the wheels are not at the corners of a vehicle that drives along Z"); }
    for problem in [stretch_refusal("track_m", wanted.track_m, track), stretch_refusal("wheelbase_m", wanted.wheelbase_m, wheelbase)] {
        if problem != () { return refuse(problem); }
    }
    // The parts keep their masses; the structure takes the difference.
    let structure = chassis.attrs["physics:mass"] + wanted.mass_kg - measured;
    if !(structure > 0.0) {
        return refuse("mass_kg " + wanted.mass_kg + " is not enough: the parts without the structure have "
            + (measured - chassis.attrs["physics:mass"]) + " kg");
    }

    let sx = wanted.track_m / track;
    let sz = wanted.wheelbase_m / wheelbase;
    let ops = [];
    for part in parts {
        let at = part.attrs["xformOp:translate"];
        if at != () {
            ops.push(#{ SetTranslate: #{ edit_target: edit_target, path: part.path, value: [at[0] * sx, at[1], at[2] * sz] } });
        }
        // The slider of a physical suspension is anchored at its station.
        let anchor = part.attrs["physics:localPos0"];
        if anchor != () {
            ops.push(#{ SetAttribute: #{ edit_target: edit_target, path: part.path, name: "physics:localPos0", type_name: "point3f",
                value: "(" + (anchor[0] * sx) + ", " + anchor[1] + ", " + (anchor[2] * sz) + ")" } });
        }
    }
    let size = chassis.attrs["xformOp:scale"];
    ops.push(#{ SetScale: #{ edit_target: edit_target, path: chassis.path, value: [size[0] * sx, size[1], size[2] * sz] } });
    ops.push(#{ SetAttribute: #{ edit_target: edit_target, path: chassis.path, name: "physics:mass", type_name: "float", value: structure.to_string() } });
    // Springs and dampers follow the load, which keeps the sag and the ride.
    let load = wanted.mass_kg / measured;
    for wheel in wheels {
        for name in ["physxVehicleSuspension:springStrength", "physxVehicleSuspension:springDamperRate"] {
            let rate = positive(wheel.attrs[name]);
            if rate == () { return refuse(wheel.path + " has no " + name); }
            ops.push(#{ SetAttribute: #{ edit_target: edit_target, path: wheel.path, name: name, type_name: "float", value: (rate * load).to_string() } });
        }
    }
    #{ ok: true, kind: "vehicle_template_fit", path: path, generation: root.generation, wheels: wheels.map(|wheel| wheel.path),
       track_m: wanted.track_m, wheelbase_m: wanted.wheelbase_m, mass_kg: wanted.mass_kg, structure_mass_kg: structure, ops: ops }
}
