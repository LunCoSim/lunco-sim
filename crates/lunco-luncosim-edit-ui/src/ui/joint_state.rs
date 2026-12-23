//! Data of the Joint State panel: live joint positions, velocities and torques
//! of the selected vessel.
//!
//! [`publish_joint_state`] flattens the selected vessel's joints and wheels into
//! rows of the `sandbox_joint_state` namespace, which the panel
//! `assets/ui/joint_state.html` shows. The values are live physics, so the
//! producer runs at the exposure cadence while the panel is visible and not at
//! all while it is hidden.
//!
//! Row sources, per joint kind:
//! - **Revolute** (physical wheels, rocker-bogie pins, doors): angle = the native
//!   hinge coordinate used by the motor; ω = relative angular
//!   velocity projected on the world hinge axis; target / torque cap read
//!   straight from the joint's [`AngularMotor`] for ordinary position drives.
//!   Wheel joints instead show the solved torque published by their authored
//!   mechanical network.
//! - **Raycast wheels** (no avian joint): θ/ω are the canonical
//!   `WheelRaycast::spin_angle` / `spin_velocity`; torque is read from the
//!   solved drive [`Port`]. There is no UI-side motor curve.
//! - **Wheel heading**: raycast wheels expose their authored heading input as a
//!   scalar port. Physical steering is an ordinary revolute joint, so its angle
//!   is shown by the same generic joint row.

use avian3d::prelude::RevoluteJoint;
use bevy::prelude::*;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_mobility::WheelRaycast;
use lunco_physics::joint::JointTorqueActuator;
use lunco_port_core::Port;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

use lunco_scene_selection::SelectedEntities;

/// Panel id and exposure namespace.
const JOINT_STATE: &str = "sandbox_joint_state";

/// A value of a joint in the panel, or a dash where the joint has none.
fn shown(value: Option<f64>) -> String {
    value.map_or_else(|| "—".to_owned(), |value| format!("{value:+.3}"))
}

/// One joint or wheel of the selected vessel.
struct JointStateRow {
    entity: Entity,
    /// Readable display label resolved from the entity's authored identity.
    name: String,
    kind: &'static str,
    /// Joint angle (rad). Revolute: signed twist about the hinge axis in
    /// (−π, π]. Raycast wheel: accumulated spin angle wrapped to [0, 2π).
    angle: f64,
    /// Angular velocity about the joint axis (rad/s).
    omega: f64,
    /// Commanded motor target velocity (rad/s), when a motor is driving.
    target: Option<f64>,
    /// Torque (N·m) published by the authored mechanical network or an
    /// ordinary Avian position drive. `None` when no drive is present.
    torque: Option<f64>,
    /// Final heading command (rad) exposed by a raycast wheel's authored input.
    heading: Option<f64>,
}

impl JointStateRow {
    fn exposure(self) -> ExposureValue {
        ExposureValue::Map(
            [
                ("key", self.entity.to_bits().to_string()),
                ("name", self.name),
                ("kind", self.kind.to_owned()),
                ("angle", shown(Some(self.angle))),
                ("omega", shown(Some(self.omega))),
                ("target", shown(self.target)),
                ("torque", shown(self.torque)),
                ("heading", shown(self.heading)),
            ]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), ExposureValue::Text(value)))
            .collect(),
        )
    }
}

pub(super) fn joint_state_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(JOINT_STATE)))
}

/// Walk `ChildOf` to the top-most ancestor — the vessel root the transform
/// gizmo / selection machinery operates on.
fn root_of(entity: Entity, q_child_of: &Query<&ChildOf>) -> Entity {
    let mut cur = entity;
    while let Ok(child_of) = q_child_of.get(cur) {
        cur = child_of.parent();
    }
    cur
}

/// A motor `max_torque` of `Scalar::MAX` (avian's "unlimited" default) or any
/// other absurd magnitude is a solver setting, not a physical readout — hide it.
fn readable_torque(t: f64) -> Option<f64> {
    (t.is_finite() && t.abs() < 1.0e9).then_some(t)
}

/// Display name for a row: the entity's `Name`, else the jointed body's
/// `Name`, else the raw entity id.
fn row_name(
    entity: Entity,
    body: Option<Entity>,
    q_name: &Query<&Name>,
    q_callsign: &Query<&lunco_core::markers::Callsign>,
    q_catalog_id: &Query<&lunco_core::CatalogEntryId>,
) -> String {
    if let Ok(name) = q_name.get(entity) {
        let label = lunco_core::entity_display_name(
            Some(name),
            q_callsign.get(entity).ok(),
            q_catalog_id.get(entity).ok(),
        );
        if !label.is_empty() {
            return label;
        }
    }
    if let Some(body) = body {
        if let Ok(name) = q_name.get(body) {
            let label = lunco_core::entity_display_name(
                Some(name),
                q_callsign.get(body).ok(),
                q_catalog_id.get(body).ok(),
            );
            if !label.is_empty() {
                return label;
            }
        }
    }
    "Unnamed joint".to_string()
}

/// Publish the joints and wheels of the selected vessel, revolute joints first.
#[allow(clippy::too_many_arguments)]
pub(super) fn publish_joint_state(
    mut exposures: ResMut<EngineExposures>,
    selection: Res<SelectedEntities>,
    q_child_of: Query<&ChildOf>,
    q_name: Query<&Name>,
    q_callsign: Query<&lunco_core::markers::Callsign>,
    q_catalog_id: Query<&lunco_core::CatalogEntryId>,
    q_joints: Query<(Entity, &RevoluteJoint, Option<&JointTorqueActuator>)>,
    q_wheels: Query<(Entity, &WheelRaycast)>,
    q_ids: Query<&lunco_core::GlobalEntityId>,
    snapshots: Res<lunco_physics::snapshot::SimSnapshots>,
    q_ports: Query<&Port>,
) {
    exposures.retain_across_scenes(JOINT_STATE);
    let Some(selected) = selection.primary() else {
        let mut surface = exposures.writer(JOINT_STATE);
        surface.property("state", "no_vessel");
        surface.property("vessel", "");
        surface.property("joints", ExposureValue::Array(Vec::new()));
        surface.visible(true);
        return;
    };

    let root = root_of(selected, &q_child_of);
    let mut rows = Vec::new();

    // ── Avian revolute joints (physical wheels, suspension pins, doors) ──
    for (joint_entity, joint, torque_actuator) in q_joints.iter() {
        // Membership: the jointed child body hangs under the selected vessel.
        if root_of(joint.body2, &q_child_of) != root && root_of(joint_entity, &q_child_of) != root {
            continue;
        }
        // Body state comes from the completed-tick snapshot.
        let body = |entity| q_ids.get(entity).ok().and_then(|id| snapshots.body(*id));
        let (Some(body1), Some(body2)) = (body(joint.body1), body(joint.body2)) else {
            continue;
        };

        let Some((angle, axis_world)) =
            lunco_physics::joint::revolute_coordinate(joint, body1.rotation, body2.rotation)
        else {
            continue;
        };
        let omega = (body2.angular_velocity - body1.angular_velocity).dot(axis_world);

        // Ordinary authored angle drives use Avian's AngularMotor. Wheel
        // joints are owned by the solved scalar torque boundary instead.
        let motor_on = joint.motor.enabled && torque_actuator.is_none();
        let solved_torque = torque_actuator
            .and_then(|actuator| q_ports.get(actuator.torque_endpoint()).ok())
            .map(|port| port.value)
            .filter(|value| value.is_finite());
        rows.push(JointStateRow {
            entity: joint_entity,
            name: row_name(
                joint_entity,
                Some(joint.body2),
                &q_name,
                &q_callsign,
                &q_catalog_id,
            ),
            kind: "revolute",
            angle,
            omega,
            target: motor_on.then_some(f64::from(joint.motor.target_velocity)),
            torque: solved_torque.or_else(|| {
                if motor_on {
                    readable_torque(f64::from(joint.motor.max_torque))
                } else {
                    None
                }
            }),
            heading: None,
        });
    }

    // ── Raycast wheels (no avian joint; spin state is the wheel's own) ──
    for (wheel_entity, wheel) in q_wheels.iter() {
        if root_of(wheel_entity, &q_child_of) != root {
            continue;
        }
        let torque = q_ports
            .get(wheel.drive_port)
            .ok()
            .map(|port| port.value)
            .filter(|value| value.is_finite());
        rows.push(JointStateRow {
            entity: wheel_entity,
            name: row_name(wheel_entity, None, &q_name, &q_callsign, &q_catalog_id),
            kind: "raycast",
            angle: wheel.spin_angle,
            omega: wheel.spin_velocity,
            target: None,
            torque,
            heading: q_ports
                .get(wheel.heading_port)
                .ok()
                .map(|port| port.value)
                .filter(|value| value.is_finite()),
        });
    }

    let mut surface = exposures.writer(JOINT_STATE);
    surface.property(
        "state",
        if rows.is_empty() {
            "no_joints"
        } else {
            "joints"
        },
    );
    surface.property(
        "vessel",
        row_name(root, None, &q_name, &q_callsign, &q_catalog_id),
    );
    surface.property(
        "count",
        match rows.len() {
            1 => "1 joint".to_owned(),
            count => format!("{count} joints"),
        },
    );
    surface.property(
        "joints",
        ExposureValue::Array(rows.into_iter().map(JointStateRow::exposure).collect()),
    );
    surface.visible(true);
}
