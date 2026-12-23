//! Shared composed OpenUSD physics readers.
//!
//! This package owns the schema-to-Avian reading mechanisms reused by the live
//! physics projector and authored-stage lint facts. It does not install Bevy
//! systems, create entities, apply runtime policy, or own scene lifecycle.

use bevy::math::{DQuat, DVec3};
use lunco_usd_bevy_stage::read::UsdReadObject;
use openusd::sdf::Path as SdfPath;

pub mod collider;
pub mod joint;

/// PhysxSceneAPI's step rate: fixed simulation steps per simulated second.
pub const PHYSX_SCENE_TIME_STEPS_PER_SECOND: &str = "physxScene:timeStepsPerSecond";

/// `LunCoPhysicsSceneAPI`'s solver substeps per fixed simulation step. PhysX
/// authors solver iterations per body and has no scene substep count.
pub const LUNCO_PHYSICS_SUBSTEPS: &str = "lunco:physics:substeps";

/// The scene's step rate from its `PhysicsScene` prims. A scene that authors
/// none runs at the default rate; every authored value must agree, because
/// one scene has one simulation clock.
pub fn scene_steps_per_second(reader: &dyn UsdReadObject) -> Result<u32, String> {
    let steps = agreed_scene_count(reader, PHYSX_SCENE_TIME_STEPS_PER_SECOND, |steps| {
        lunco_core_runtime::validate_simulation_hz(steps as f64).map(|_| ())
    })?;
    Ok(steps.unwrap_or(lunco_core_runtime::DEFAULT_SIMULATION_HZ as u32))
}

/// The solver substeps the scene's `PhysicsScene` prims author, or `None` for
/// the engine standard. Every authored value must agree, because one scene has
/// one solver.
pub fn scene_physics_substeps(reader: &dyn UsdReadObject) -> Result<Option<u32>, String> {
    agreed_scene_count(reader, LUNCO_PHYSICS_SUBSTEPS, |count| {
        u32::try_from(count)
            .map_err(|_| "outside the supported range".to_string())
            .and_then(lunco_physics::validate_substep_count)
    })
}

/// One whole number that every `PhysicsScene` authoring `attr` agrees on.
fn agreed_scene_count(
    reader: &dyn UsdReadObject,
    attr: &str,
    validate: impl Fn(i128) -> Result<(), String>,
) -> Result<Option<u32>, String> {
    let mut selected: Option<(u32, SdfPath)> = None;
    for path in reader.prim_paths_matching(&["PhysicsScene"], &[]) {
        let count = match reader.attr_value(&path, attr) {
            None if reader.has_authored_attribute(&path, attr) => {
                return Err(format!("{path}.{attr} has no readable value"));
            }
            None => continue,
            Some(openusd::sdf::Value::Uint(count)) => i128::from(count),
            Some(openusd::sdf::Value::Uint64(count)) => i128::from(count),
            Some(openusd::sdf::Value::Int(count)) => i128::from(count),
            Some(openusd::sdf::Value::Int64(count)) => i128::from(count),
            Some(other) => {
                return Err(format!("{path}.{attr} must be an integer, found {other:?}"));
            }
        };
        validate(count).map_err(|error| format!("{path}.{attr} = {count}: {error}"))?;
        let count = u32::try_from(count)
            .map_err(|_| format!("{path}.{attr} = {count} is outside the supported range"))?;
        match &selected {
            Some((first, first_path)) if *first != count => {
                return Err(format!(
                    "PhysicsScene values disagree: {first_path}.{attr} is {first} and {path}.{attr} is {count}"
                ));
            }
            Some(_) => {}
            None => selected = Some((count, path)),
        }
    }
    Ok(selected.map(|(count, _)| count))
}

/// Read a scalar only when its authored value is readable. `None` is reserved
/// for an omitted attribute, so a wrong USD type cannot become a schema default
/// at a physics boundary.
pub fn read_authored_real(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Result<Option<f64>, ()> {
    if !reader.has_authored_attribute(path, attr) {
        return Ok(None);
    }
    match reader.real(path, attr) {
        Some(value) => Ok(Some(value)),
        None => Err(()),
    }
}

/// Read an authored vector without treating a malformed value as an omitted
/// override. Physics vectors must also remain finite after the read.
pub fn read_authored_vec3(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Result<Option<DVec3>, ()> {
    if !reader.has_authored_attribute(path, attr) {
        return Ok(None);
    }
    let value = reader
        .vec3_f64(path, attr)
        .map(|v| DVec3::new(v[0], v[1], v[2]))
        .ok_or(())?;
    value.is_finite().then_some(Some(value)).ok_or(())
}

/// Read an authored quaternion, rejecting wrong types, non-finite values and
/// the zero quaternion rather than silently using identity.
pub fn read_authored_quat(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Result<Option<DQuat>, ()> {
    if !reader.has_authored_attribute(path, attr) {
        return Ok(None);
    }
    let q = reader
        .attr_value(path, attr)
        .and_then(|value| value.get::<openusd::gf::Quatf>())
        .ok_or(())?;
    let q = DQuat::from_xyzw(q.x as f64, q.y as f64, q.z as f64, q.w as f64);
    if !q.is_finite() || q.length_squared() <= f64::EPSILON {
        return Err(());
    }
    Ok(Some(q.normalize()))
}

/// Read a boolean while preserving the distinction between an omitted standard
/// default and an authored value of the wrong type.
pub fn read_authored_bool_or_default(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
    default: bool,
) -> Result<bool, ()> {
    match reader.boolean(path, attr) {
        Some(value) => Ok(value),
        None if !reader.has_authored_attribute(path, attr) => Ok(default),
        None => Err(()),
    }
}
