//! Joint State panel — live joint positions / velocities / torques for the
//! selected vessel (deep-review §2.7 gap 2).
//!
//! **WP-8 reactive shape:** an explicitly live view-model producer
//! ([`populate_joint_state_view`]) flattens the selected vessel's joint and
//! wheel state into [`JointStateView`]; the panel ([`JointStatePanel`]) is a
//! pure reader via [`PanelCtx::resource`]. The producer returns before any
//! joint or wheel scan while nothing is selected — while a vessel *is*
//! selected the values are live physics and change every tick, so it updates
//! each frame while its panel is visible (same bounded-by-vessel scale as the
//! `joint_viz` gizmo pass).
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
use bevy_egui::egui;
use lunco_mobility::WheelRaycast;
use lunco_physics::joint::JointTorqueActuator;
use lunco_port_core::Port;
use lunco_workbench_core::{Panel, PanelCtx, PanelId, PanelSlot, WorkbenchSnapshot};

use lunco_scene_selection::SelectedEntities;

const JOINT_STATE_PANEL_ID: PanelId = PanelId("sandbox_joint_state");

// ─────────────────────────────────────────────────────────────────────
// View-model
// ─────────────────────────────────────────────────────────────────────

/// What kind of articulation a [`JointStateRow`] describes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JointRowKind {
    /// An avian [`RevoluteJoint`] (physical wheel axle, suspension pin, door…).
    Revolute,
    /// A [`WheelRaycast`] wheel — no avian joint; spin state is its own.
    RaycastWheel,
}

impl JointRowKind {
    fn label(self) -> &'static str {
        match self {
            Self::Revolute => "revolute",
            Self::RaycastWheel => "raycast",
        }
    }
}

/// One joint / wheel of the selected vessel, flattened for display.
#[derive(Clone)]
pub struct JointStateRow {
    /// Readable display label resolved from the entity's authored identity.
    pub name: String,
    /// Which articulation kind produced this row.
    pub kind: JointRowKind,
    /// Joint angle (rad). Revolute: signed twist about the hinge axis in
    /// (−π, π]. Raycast wheel: accumulated spin angle wrapped to [0, 2π).
    pub angle: f64,
    /// Angular velocity about the joint axis (rad/s).
    pub omega: f64,
    /// Commanded motor target velocity (rad/s), when a motor is driving.
    pub target: Option<f64>,
    /// Torque (N·m) published by the authored mechanical network or an
    /// ordinary Avian position drive. `None` when no drive is present.
    pub torque: Option<f64>,
    /// Final heading command (rad) exposed by a raycast wheel's authored input.
    pub heading: Option<f64>,
}

/// Live view-model for the Joint State panel. Producer:
/// [`populate_joint_state_view`]; reader: [`JointStatePanel`].
#[derive(Resource, Default)]
pub struct JointStateView {
    /// The vessel whose joints are shown (root ancestor of the primary
    /// selection), or `None` when nothing is selected.
    pub vessel: Option<Entity>,
    /// Display name of the vessel.
    pub vessel_name: String,
    /// One row per joint / wheel, revolute joints first, then raycast wheels.
    pub rows: Vec<JointStateRow>,
}

impl lunco_core::SceneResource for JointStateView {}

pub(super) fn joint_state_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(JOINT_STATE_PANEL_ID))
}

// ─────────────────────────────────────────────────────────────────────
// Producer
// ─────────────────────────────────────────────────────────────────────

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

/// Producer for [`JointStateView`]: fills the view for the selected vessel only
/// while the Joint State panel is visible. Live joint values change every
/// physics tick, while a hidden panel has no consumer and does no scene scan.
#[allow(clippy::too_many_arguments)]
pub fn populate_joint_state_view(
    mut view: ResMut<JointStateView>,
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
    let Some(selected) = selection.primary() else {
        // Deselected: empty the view once; the gate then stands down.
        if view.vessel.is_some() || !view.rows.is_empty() {
            view.vessel = None;
            view.vessel_name.clear();
            view.rows.clear();
        }
        return;
    };

    let root = root_of(selected, &q_child_of);
    view.vessel = Some(root);
    view.vessel_name = row_name(root, None, &q_name, &q_callsign, &q_catalog_id);
    view.rows.clear();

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
        view.rows.push(JointStateRow {
            name: row_name(
                joint_entity,
                Some(joint.body2),
                &q_name,
                &q_callsign,
                &q_catalog_id,
            ),
            kind: JointRowKind::Revolute,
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
        view.rows.push(JointStateRow {
            name: row_name(wheel_entity, None, &q_name, &q_callsign, &q_catalog_id),
            kind: JointRowKind::RaycastWheel,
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
}

// ─────────────────────────────────────────────────────────────────────
// Panel
// ─────────────────────────────────────────────────────────────────────

/// Joint State panel — live θ / ω / target / τ table for the selected vessel.
pub struct JointStatePanel;

impl Panel for JointStatePanel {
    fn id(&self) -> PanelId {
        JOINT_STATE_PANEL_ID
    }
    fn title(&self) -> String {
        "Joint State".into()
    }
    fn default_slot(&self) -> PanelSlot {
        // Wide table — reads like Console/Plots, so it docks at the bottom.
        PanelSlot::Bottom
    }
    fn menu_group(&self) -> lunco_workbench_core::PanelMenuGroup {
        lunco_workbench_core::PanelMenuGroup::Analysis
    }
    fn preferred_perspective(&self) -> Option<lunco_workbench_core::PerspectiveId> {
        Some(lunco_workbench_core::PerspectiveId::new("analysis"))
    }
    fn transparent_background(&self) -> bool {
        true
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx) {
        ctx.panel_content_frame().show(ui, |ui| {
            egui::ScrollArea::both()
                .auto_shrink([false, true])
                .show(ui, |ui| joint_state_content(ui, ctx));
        });
    }
}

/// Fixed-width value cell so columns don't jitter as digits change.
fn value_cell(ui: &mut egui::Ui, v: Option<f64>) {
    match v {
        Some(v) => {
            ui.monospace(format!("{v:+9.3}"));
        }
        None => {
            ui.weak("—");
        }
    }
}

fn joint_state_content(ui: &mut egui::Ui, ctx: &mut PanelCtx) {
    let Some(view) = ctx.resource::<JointStateView>() else {
        ui.weak("joint state view unavailable");
        return;
    };

    use lunco_workbench_widgets::{UiIcon, empty_state};
    let Some(_vessel) = view.vessel else {
        empty_state(
            ui,
            UiIcon::Info,
            "No vessel selected",
            "Select a vessel in the viewport or Entity List to see its joints.",
            &[],
        );
        return;
    };

    ui.horizontal(|ui| {
        ui.strong(&view.vessel_name);
        ui.weak(format!("· {} joint(s)", view.rows.len()));
    });

    if view.rows.is_empty() {
        empty_state(
            ui,
            UiIcon::Info,
            "No joints",
            "This vessel has no jointed parts. Select one with wheels, arms or hinges.",
            &[],
        );
        return;
    }

    egui::Grid::new("joint_state_grid")
        .striped(true)
        .min_col_width(56.0)
        .show(ui, |ui| {
            // Header — units spelled out once, per column.
            ui.strong("joint");
            ui.strong("type");
            ui.strong("θ  rad");
            ui.strong("ω  rad/s");
            ui.strong("target  rad/s");
            ui.strong("τ  N·m");
            ui.strong("heading  rad");
            ui.end_row();

            for row in &view.rows {
                ui.label(&row.name);
                ui.weak(row.kind.label());
                value_cell(ui, Some(row.angle));
                value_cell(ui, Some(row.omega));
                value_cell(ui, row.target);
                value_cell(ui, row.torque);
                value_cell(ui, row.heading);
                ui.end_row();
            }
        });
}
