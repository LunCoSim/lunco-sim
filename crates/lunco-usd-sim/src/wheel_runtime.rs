//! Runtime wheel resynchronization over the authored vehicle parameters.

use avian3d::prelude::{Collider, Friction, RevoluteJoint};
use bevy::asset::AssetId;
use bevy::log::{error, info};
use bevy::math::DVec3;
use bevy::prelude::{Entity, Quat, World};
use lunco_mobility::wheel_axle::WheelPartRig;
use lunco_mobility::{JointedWheelTire, RaycastSupportGeometryDirty, Suspension, WheelRaycast};
use lunco_usd_bevy_scene::{UsdPrimPath, UsdVisualMeshTarget, read_geometry_orientation};
use lunco_usd_bevy_stage::{UsdRead, UsdStageAsset, canonical::CanonicalStages};
use lunco_usd_sim_authoring::WheelParams;
use lunco_usd_sim_core::PhysicalWheel;
use openusd::sdf::Path as SdfPath;
use std::collections::HashMap;

/// Mesh rest orientation for the selected wheel render root. The mechanical
/// axle and body pose do not come from this presentation basis.
pub(crate) fn visual_basis(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    wheel: &SdfPath,
) -> Result<Quat, String> {
    let render_root = lunco_usd_sim_authoring::wheel_render_root(reader, wheel)?;
    let path = render_root.as_ref().unwrap_or(wheel);
    let geometry = read_geometry_orientation(reader, path)
        .ok_or_else(|| format!("{path}: invalid geometry orientation or stage convention"))?;
    let rest = if render_root.is_some() {
        lunco_usd_bevy_stage::local_transform_at(reader, path, 0.0)
            .map_err(|error| error.to_string())?
            .map_or(Quat::IDENTITY, |pose| pose.rotation)
    } else {
        Quat::IDENTITY
    };
    Ok(rest * geometry.as_quat())
}

/// Resolve a wheel's attachment suspension prim via the standard attachment
/// topology. The map belongs to one composed stage, so its keys are stage-local
/// paths; independent instances retain independent topology maps.
pub(crate) fn attachment_suspension_path(
    wheel_path: &str,
    wheel_attachment_targets: &HashMap<String, String>,
) -> Option<SdfPath> {
    wheel_attachment_targets
        .get(wheel_path)
        .and_then(|s| SdfPath::new(s).ok())
}

/// Validate wheel values that cross the native solver and ray-query boundary.
pub(crate) fn validate_native_parameters(
    params: &WheelParams,
) -> Result<(avian3d::prelude::Mass, avian3d::prelude::AngularInertia), String> {
    let transverse_inertia =
        params.mass * (3.0 * params.radius * params.radius + params.width * params.width) / 12.0;
    for (name, value) in [
        ("radius", params.radius),
        ("width", params.width),
        ("mass", params.mass),
        ("axle inertia", params.axle_inertia()),
        ("transverse inertia", transverse_inertia),
        ("friction", params.friction_mu),
    ] {
        if !value.is_finite()
            || value.abs() > f64::from(f32::MAX)
            || (value != 0.0 && value as f32 == 0.0)
        {
            return Err(format!("wheel {name} exceeds the native solver range"));
        }
    }
    if params.suspension.is_some_and(|suspension| {
        let distance = lunco_mobility::suspension_ray_max_distance(
            lunco_mobility::suspension_ray_lead_in(suspension.rest_length, params.radius)
                + suspension.rest_length,
        );
        !distance.is_finite() || distance > f64::from(f32::MAX)
    }) {
        return Err("wheel suspension ray exceeds the native query range".to_owned());
    }
    let axis = Quat::from_rotation_arc(bevy::math::Vec3::Y, params.axle_axis.as_vec3());
    let properties = lunco_physics::body_mass::checked_mass_properties(
        DVec3::ZERO,
        params.mass,
        DVec3::new(transverse_inertia, params.axle_inertia(), transverse_inertia),
        axis.as_dquat(),
    )
    .and_then(|properties| lunco_physics::body_mass::native_mass_properties(&properties))
    .map_err(|reason| format!(
        "physxVehicleWheel:mass={}, physxVehicleWheel:moi={} (effective axle inertia {}), transverse inertia {transverse_inertia}: {reason}",
        params.mass, params.moment_of_inertia, params.axle_inertia(),
    ))?;
    Ok((properties.0, properties.1))
}

/// Resolve a wheel's attachment tire prim via the standard attachment
/// topology. The map belongs to one composed stage, so its keys are stage-local
/// paths; independent instances retain independent topology maps.
pub(crate) fn attachment_tire_path(
    wheel_path: &str,
    wheel_attachment_tires: &HashMap<String, String>,
) -> Option<SdfPath> {
    wheel_attachment_tires
        .get(wheel_path)
        .and_then(|s| SdfPath::new(s).ok())
}

/// Attribute families [`resync_wheels_for_stage`] claims from the generic
/// refresh path. Prim-scoped where a name is not wheel-specific:
/// `physxVehicleWheel:mass` is claimed only on a wheel prim — on a chassis it must keep
/// the normal refresh path (mass overrides are rebuilt by `lunco-usd-avian`).
pub(crate) fn claims_edit(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    prim: &SdfPath,
    attr: &str,
) -> bool {
    if matches!(
        attr,
        "physxVehicle:minActiveLongitudinalSlipDenominator"
            | "physxVehicle:minPassiveLongitudinalSlipDenominator"
            | "physxVehicle:minLateralSlipDenominator"
            | "physxVehicle:minLongitudinalSlipDenominator"
    ) {
        return reader.has_api_schema(prim, "PhysxVehicleContextAPI");
    }
    if attr.starts_with("physxVehicleWheel:") {
        return reader.has_api_schema(prim, "PhysxVehicleWheelAPI");
    }
    if attr == "lunco:wheel:headingAxis" {
        return reader.has_api_schema(prim, "PhysxVehicleWheelAPI");
    }
    if attr.starts_with("lunco:suspension:") || attr.starts_with("physxVehicleSuspension:") {
        return reader.has_api_schema(prim, "PhysxVehicleSuspensionAPI");
    }
    if attr.starts_with("lunco:tire:") || attr.starts_with("physxVehicleTire:") {
        return reader.has_api_schema(prim, "PhysxVehicleTireAPI");
    }
    if matches!(attr, "physics:dynamicFriction" | "physics:staticFriction") {
        return reader.has_api_schema(prim, "PhysxVehicleTireAPI");
    }
    if attr == "material:binding:physics" {
        return reader.has_api_schema(prim, "PhysxVehicleWheelAPI");
    }
    if matches!(
        attr,
        "physxVehicleWheelAttachment:wheel"
            | "physxVehicleWheelAttachment:tire"
            | "physxVehicleWheelAttachment:suspension"
            | "physxVehicleWheelAttachment:index"
    ) {
        return reader.has_api_schema(prim, "PhysxVehicleWheelAttachmentAPI");
    }
    false
}

/// One wheel's re-read result, staged so the `!Send` stage borrow is released
/// before the world is mutated.
struct WheelUpdate {
    entity: Entity,
    physical: bool,
    params: WheelParams,
    collider: Option<Collider>,
    visual_basis: Quat,
    native_material: Option<lunco_usd_avian::material::PhysicsMaterial>,
    mass_properties: (avian3d::prelude::Mass, avian3d::prelude::AngularInertia),
}

/// Re-derive every spawned wheel of `stage` from the live composed stage, in
/// place. A failed authored read raises a terminal runtime fault and leaves
/// physics held; stale wheel parameters are never retained.
pub(crate) fn resync_wheels_for_stage(
    world: &mut World,
    id: AssetId<UsdStageAsset>,
    _edited_prims: &lunco_usd_bevy_core::live_edit::UsdPropertyChanges,
) {
    let mut rows: Vec<(Entity, String, bool)> = Vec::new();
    {
        let mut q = world.query::<(
            Entity,
            &UsdPrimPath,
            Option<&WheelRaycast>,
            Option<&PhysicalWheel>,
        )>();
        for (e, prim, rc, pw) in q.iter(world) {
            if prim.stage_handle.id() != id || (rc.is_none() && pw.is_none()) {
                continue;
            }
            rows.push((e, prim.path.clone(), pw.is_some()));
        }
    }
    if rows.is_empty() {
        return;
    }

    let mut updates: Vec<WheelUpdate> = Vec::new();
    let mut failures: Vec<(Option<Entity>, String, String)> = Vec::new();
    {
        let Some(stages) = world.get_non_send::<CanonicalStages>() else {
            return;
        };
        let Some(cs) = stages.get(id) else { return };
        let view = cs.view();
        let mut topology = crate::StageJointTopology::default();
        let candidates = view.prim_schema_facts_matching(
            crate::JOINT_TOPOLOGY_TYPES,
            &[
                crate::WHEEL_ATTACHMENT_API,
                crate::VEHICLE_CONTEXT_API,
                crate::VEHICLE_WHEEL_API,
            ],
            "",
        );
        crate::collect_joint_scan_read(&view, &mut topology, &candidates);
        for (entity, path, physical) in &rows {
            let Ok(sp) = SdfPath::new(path) else { continue };
            if topology.invalid_wheel_attachments.contains(path) {
                failures.push((
                    Some(*entity),
                    path.clone(),
                    "malformed or ambiguous wheel attachment topology".to_owned(),
                ));
                continue;
            }
            let susp = topology
                .wheel_attachment_targets
                .get(path)
                .and_then(|s| SdfPath::new(s).ok());
            let tire = topology
                .wheel_attachment_tires
                .get(path)
                .and_then(|s| SdfPath::new(s).ok());
            match WheelParams::read(&view, &sp, susp.as_ref(), tire.as_ref()) {
                Ok(params) => {
                    let mass_properties = match validate_native_parameters(&params) {
                        Ok(properties) => properties,
                        Err(detail) => {
                            failures.push((Some(*entity), path.clone(), detail));
                            continue;
                        }
                    };
                    // Use the same authored pose/axis readers as the mesh owner.
                    // Keep this rest pose separate from the animated transform.
                    let geometry_basis = match visual_basis(&view, &sp) {
                        Ok(basis) => basis,
                        Err(detail) => {
                            failures.push((Some(*entity), path.clone(), detail));
                            continue;
                        }
                    };
                    let collider = if *physical {
                        if !view.has_api_schema(
                            &sp,
                            openusd_schemas::physics::tokens::PHYSICS_RIGID_BODY_API,
                        ) {
                            failures.push((
                                Some(*entity),
                                path.clone(),
                                "missing authored PhysicsRigidBodyAPI".to_owned(),
                            ));
                            continue;
                        }
                        match crate::authored_wheel_collider(&view, &sp) {
                            Ok(collider) => Some(collider),
                            Err(error) => {
                                failures.push((
                                    Some(*entity),
                                    path.clone(),
                                    format!("invalid authored collision geometry: {error}"),
                                ));
                                continue;
                            }
                        }
                    } else {
                        None
                    };
                    let native_material =
                        match lunco_usd_avian::material::read_physics_material(&view, &sp) {
                            Ok(material) => material,
                            Err(error) => {
                                failures.push((Some(*entity), path.clone(), error.to_string()));
                                continue;
                            }
                        };
                    updates.push(WheelUpdate {
                        entity: *entity,
                        physical: *physical,
                        params,
                        collider,
                        visual_basis: geometry_basis,
                        native_material,
                        mass_properties,
                    });
                }
                Err(missing) => failures.push((
                    Some(*entity),
                    path.clone(),
                    format!("missing or invalid required attributes: {missing:?}"),
                )),
            }
        }
    }

    for (entity, subject, detail) in failures {
        let first = world
            .get_resource_or_insert_with(lunco_core::RuntimeFaults::default)
            .raise(
                "usd-wheel-resync-invalid",
                entity,
                subject.clone(),
                detail.clone(),
            );
        world
            .get_resource_or_insert_with(lunco_physics::PhysicsHolds::default)
            .set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
        if first {
            error!("[wheel resync] terminal authored-state failure on {subject}: {detail}");
            world.trigger(lunco_core::RuntimeError {
                name: "usd-wheel-resync-invalid".into(),
                message: format!("{subject}: {detail}"),
            });
        }
    }

    let wheel_count = updates.len();
    for u in &updates {
        if !u.physical {
            if let Some(mut wheel) = world.get_mut::<WheelRaycast>(u.entity) {
                u.params.apply_to_raycast(&mut wheel);
                let mount = wheel.visual_mount_basis.is_some();
                if mount {
                    wheel.visual_mount_basis = Some(u.visual_basis);
                }
                let rig = WheelPartRig {
                    axle_axis: wheel.axle_axis,
                    rest_length: u.params.suspension.map_or(0.0, |s| s.rest_length),
                    wheel_radius: wheel.wheel_radius,
                };
                let mut entity = world.entity_mut(u.entity);
                entity.insert(rig);
                let drawn = entity.get::<UsdVisualMeshTarget>().map(|target| target.0);
                if mount
                    && let Some(drawn) = drawn
                    && let Some(mut transform) = world.get_mut::<bevy::prelude::Transform>(drawn)
                {
                    transform.rotation = u.visual_basis;
                }
            }
            if let Some(mut susp) = world.get_mut::<Suspension>(u.entity) {
                u.params.apply_to_suspension(&mut susp);
            }
            world
                .entity_mut(u.entity)
                .insert(RaycastSupportGeometryDirty);
            if let (Some(susp), Some(mut ray)) = (
                u.params.suspension,
                world.get_mut::<avian3d::prelude::RayCaster>(u.entity),
            ) {
                ray.origin = DVec3::new(
                    0.0,
                    lunco_mobility::suspension_ray_origin(susp.rest_length, u.params.radius),
                    0.0,
                );
                ray.max_distance = lunco_mobility::suspension_ray_max_distance(
                    lunco_mobility::suspension_ray_lead_in(susp.rest_length, u.params.radius)
                        + susp.rest_length,
                ) as f32;
            }
            continue;
        }

        let visual_entity = match world.get::<PhysicalWheel>(u.entity) {
            Some(pw) => pw.visual_entity,
            None => continue,
        };
        let axis_rot = Quat::from_rotation_arc(bevy::math::Vec3::Y, u.params.axle_axis.as_vec3());
        if let Some(mut pw) = world.get_mut::<PhysicalWheel>(u.entity) {
            pw.wheel_radius = u.params.radius as f32;
            pw.wheel_width = u.params.width as f32;
            pw.axis_rot = axis_rot;
            pw.geometry_basis = u.visual_basis;
        }
        if let Some(visual) = visual_entity
            && let Some(mut transform) = world.get_mut::<bevy::prelude::Transform>(visual)
        {
            transform.rotation = u.visual_basis;
        }
        world.entity_mut(u.entity).insert(u.mass_properties.0);
        if let Some(material) = &u.native_material {
            world.entity_mut(u.entity).remove::<(
                JointedWheelTire,
                lunco_usd_avian_filters::filtered_pairs::SharedTireContact,
            )>();
            lunco_usd_avian::insert_physics_material(
                &mut world.commands(),
                u.entity,
                Some(material.clone()),
            );
        } else {
            if let Some(mut friction) = world.get_mut::<Friction>(u.entity) {
                friction.dynamic_coefficient = u.params.friction_mu as f32;
                friction.static_coefficient = u.params.friction_mu as f32;
            }
        }
        world
            .entity_mut(u.entity)
            .insert((u.mass_properties.1, avian3d::prelude::NoAutoAngularInertia));
        let Some(collider) = u.collider.as_ref() else {
            continue;
        };
        world.entity_mut(u.entity).insert(collider.clone());
        let mut joint_entity: Option<Entity> = None;
        {
            let mut q = world.query::<(Entity, &RevoluteJoint)>();
            for (je, joint) in q.iter(world) {
                if joint.body2 == u.entity {
                    joint_entity = Some(je);
                    break;
                }
            }
        }
        let Some(je) = joint_entity else { continue };
        if u.native_material.is_none() {
            let Some(mount) = world.get::<lunco_mobility::WheelBodyMount>(u.entity) else {
                lunco_core::trigger_runtime_error(
                    &mut world.commands(),
                    "usd-wheel-mount-invalid",
                    "Physical wheel lost its authored body mount".to_owned(),
                );
                continue;
            };
            let heading_local = crate::VehicleFrame::forward(crate::GridRot(mount.local.rotation));
            world.entity_mut(u.entity).insert((
                lunco_usd_avian_filters::filtered_pairs::SharedTireContact,
                u.params.jointed_tire(je, heading_local),
            ));
        }

        if let Some(mut actuator) = world.get_mut::<lunco_physics::joint::JointTorqueActuator>(je) {
            actuator.brake_torque = u.params.brake_torque_max;
            actuator.bearing_damping = u.params.bearing_damping;
            actuator.rotational_inertia = u.params.axle_inertia();
        }
    }
    info!(
        "[wheel resync] stage {:?}: re-derived {} wheel(s) in place",
        id, wheel_count,
    );
}
