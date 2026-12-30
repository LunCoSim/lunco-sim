use bevy::input::mouse::{AccumulatedMouseScroll, MouseScrollPixelsPerLine};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_avatar_camera_core::{OrbitCameraTransition, OrbitUserInput};
use lunco_camera_core::{
    CameraPanInput, CameraZoomInput, FreeFlightCamera, OrbitCamera, PivotCamera, PivotCameraLimits,
    SpringArmCamera, SurfaceCamera, SurfaceRelativeMode,
};
use lunco_camera_runtime::{CameraInputSettings, body_orbit_look_scale};
use lunco_celestial::CelestialBody;
use lunco_celestial_spatial_core::{LocalGravityField, surface_axes_in_grid};
use lunco_control_core::commands::ReleaseControlSource;
use lunco_control_core::{IntentAnalogState, IntentState, UserIntent};
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment};
use lunco_time::{SetTimeTransport, TimeTransport, TransportMode, WorldTime};

// ─── Intent & Input ──────────────────────────────────────────────────────────

/// Captures the avatar's mouse **look** delta (and forwards zoom) into
/// `IntentAnalogState` for the interaction-step camera behaviour system.
///
/// Movement (forward/side/up) is NO LONGER read here: it now flows through the
/// shared port path (leafwing `ActionState` → `ControlBinding` → `SetPorts` →
/// FSW `forward`/`side`/`up` → `apply_fly`), exactly like a vessel. This system
/// keeps only the look axis. It accumulates render-frame input because a render
/// frame may not contain an interaction step; the consumer drains it exactly
/// once alongside movement.
pub(crate) fn capture_avatar_intent(
    mut q_avatar: Query<
        (
            Entity,
            &IntentState,
            &mut IntentAnalogState,
            Option<&mut CameraPanInput>,
        ),
        (With<Embodiment>, With<LocalEmbodiment>),
    >,
    world: Option<Res<WorldTime>>,
    egui_focus: Res<lunco_control_core::EguiFocus>,
    drag_mode: Option<Res<lunco_interaction_core::DragModeActive>>,
    mut commands: Commands,
) {
    // Mouse look is a POINTER intent: suppress it while egui holds the pointer so
    // right-dragging over a panel doesn't orbit the scene. (Keyboard focus is
    // irrelevant to look — that gate guards movement/Cancel elsewhere.)
    let pointer_captured = egui_focus.wants_pointer || drag_mode.is_some_and(|drag| drag.active);

    for (entity, intent_state, mut analog, pan) in q_avatar.iter_mut() {
        if pointer_captured {
            // Do not carry a scene gesture across a UI handoff.
            analog.look_delta = Vec2::ZERO;
            if let Some(mut pan) = pan {
                pan.delta = Vec2::ZERO;
            }
        } else {
            let d = intent_state.axis_pair(&UserIntent::Look);
            if d.length_squared() > 0.00001 {
                analog.look_delta += d * 10.0;
            }
            // Pan is pointer travel in logical pixels; the pivot camera turns
            // it into ground motion at its own depth.
            if let Some(mut pan) = pan {
                pan.delta += intent_state.axis_pair(&UserIntent::Pan);
            }
        }

        analog.timestamp = world.as_ref().map(|w| w.epoch_jd).unwrap_or_default();

        commands.entity(entity).trigger(|e| {
            let mut a = (*analog).clone();
            a.entity = e;
            a
        });
    }
}

/// Mouse-wheel → per-avatar [`CameraZoomInput`], gated on egui pointer capture.
///
/// Camera zoom is presentation state, not a vessel control port. It consumes the
/// unit-preserving Bevy input at this boundary, then accumulates it per avatar for
/// the active camera behavior to consume + reset.
pub(crate) fn collect_camera_zoom(
    time: Res<Time<Real>>,
    egui_focus: Res<lunco_control_core::EguiFocus>,
    drag_mode: Option<Res<lunco_interaction_core::DragModeActive>>,
    scroll: Res<AccumulatedMouseScroll>,
    pixels_per_line: Res<MouseScrollPixelsPerLine>,
    mut q_avatar: Query<&mut CameraZoomInput, (With<Embodiment>, With<LocalEmbodiment>)>,
) {
    let d = scroll.to_lines(&pixels_per_line).delta.y;
    let accepted = !egui_focus.wants_pointer && !drag_mode.is_some_and(|drag| drag.active);
    for mut zoom in q_avatar.iter_mut() {
        // A neutral source frame is meaningful even while the pointer is
        // captured by UI: it completes the previous camera gesture without
        // routing UI-owned wheel input into the scene.
        zoom.ingest(d, accepted, time.delta_secs());
    }
}

/// Applies and drains look deltas from `IntentAnalogState` to whichever behavior
/// component is currently active on the avatar.
///
/// This runs on [`lunco_time::InteractionSchedule`] before the generic camera
/// pose writers. When CTRL is held (momentary free-flight overlay), look deltas
/// are applied directly to the Transform rotation since the behavior systems
/// (SpringArmCamera/OrbitCamera) are skipped during this time.
///
/// In surface mode, CTRL+look applies yaw around `local_up` and pitch around
/// the yawed-right axis, matching the surface-relative camera orientation.
pub(crate) fn avatar_behavior_input_system(
    mut q_avatar: Query<
        (Entity, &mut IntentAnalogState, Option<&SurfaceRelativeMode>),
        (With<Embodiment>, With<LocalEmbodiment>),
    >,
    mut q_spring: Query<
        &mut SpringArmCamera,
        (
            With<Embodiment>,
            With<LocalEmbodiment>,
            Without<lunco_camera_core::CameraPoseLock>,
        ),
    >,
    mut q_orbit: Query<
        (Entity, &mut OrbitCamera, Option<&mut OrbitCameraTransition>),
        (
            With<Embodiment>,
            With<LocalEmbodiment>,
            Without<lunco_camera_core::CameraPoseLock>,
        ),
    >,
    mut q_freeflight: Query<
        &mut FreeFlightCamera,
        (
            With<Embodiment>,
            With<LocalEmbodiment>,
            Without<lunco_camera_core::CameraPoseLock>,
        ),
    >,
    mut q_surface: Query<
        &mut SurfaceCamera,
        (
            With<Embodiment>,
            With<LocalEmbodiment>,
            Without<lunco_camera_core::CameraPoseLock>,
        ),
    >,

    mut q_tf: Query<
        (&mut Transform, &CellCoord, &ChildOf),
        (
            With<Embodiment>,
            With<LocalEmbodiment>,
            Without<lunco_camera_core::CameraPoseLock>,
        ),
    >,
    q_grids: Query<&Grid>,
    q_parents: Query<&ChildOf>,
    q_spatial: Query<(Option<&CellCoord>, &Transform), Without<Embodiment>>,
    settings: Res<CameraInputSettings>,
    keys: Res<ButtonInput<KeyCode>>,
    gravity: Res<LocalGravityField>,
    q_bodies: Query<(Entity, &CelestialBody)>,
    q_children: Query<&Children>,
    drag_mode: Option<Res<lunco_interaction_core::DragModeActive>>,
    mut commands: Commands,
) {
    if drag_mode.is_some_and(|drag| drag.active) {
        return;
    }
    let Some((entity, mut analog, surface_mode)) = q_avatar.single_mut().ok() else {
        return;
    };
    let look_delta = analog.look_delta;
    if look_delta.length_squared() < 0.0001 {
        return;
    }

    let delta_yaw = -look_delta.x * settings.look_radians_per_pointer_unit;
    let delta_pitch = -look_delta.y * settings.look_radians_per_pointer_unit;
    let ctrl_pressed = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    if let Some((_, _, Some(mut transition))) = q_orbit.iter_mut().next() {
        transition.cancel();
    }

    if ctrl_pressed {
        // Momentary free-flight: apply look deltas directly to Transform.
        if let Ok((mut tf, _cell, child_of)) = q_tf.single_mut() {
            let next_rotation = if surface_mode.is_some() {
                let up_v =
                    surface_axes_in_grid(child_of.0, &gravity, &q_parents, &q_grids, &q_spatial)
                        .map(|(_, _, up)| up)
                        .unwrap_or(Vec3::Y);
                let yaw_q = Quat::from_axis_angle(up_v, delta_yaw);
                let right: Vec3 = *tf.right();
                let right_yawed = yaw_q.mul_vec3(right);
                let pitch_q = Quat::from_axis_angle(right_yawed, delta_pitch);
                pitch_q * yaw_q * tf.rotation
            } else {
                // Ecliptic: YXZ euler decomposition
                let (yaw, pitch, _) = tf.rotation.to_euler(EulerRot::YXZ);
                Quat::from_euler(
                    EulerRot::YXZ,
                    yaw + delta_yaw,
                    (pitch + delta_pitch).clamp(-1.5, 1.5),
                    0.0,
                )
            };
            if tf.rotation != next_rotation {
                tf.rotation = next_rotation;
            }
        }
    } else {
        // Normal mode: apply to the active behavior component.
        if let Some(mut arm) = q_spring.iter_mut().next() {
            (arm.yaw, arm.pitch) = look_angles(arm.yaw, arm.pitch, look_delta, &settings, 1.0);
        }
        if let Some((entity, mut orbit, _)) = q_orbit.iter_mut().next() {
            let physical_target =
                lunco_spatial::find_descendant_or_self(orbit.target, &q_children, &q_bodies)
                    .unwrap_or(orbit.target);
            let scale = q_bodies.get(physical_target).map_or(1.0, |(_, body)| {
                body_orbit_look_scale(orbit.distance, body.radius_m, &settings)
            }) as f32;
            (orbit.yaw, orbit.pitch) =
                look_angles(orbit.yaw, orbit.pitch, look_delta, &settings, scale);
            commands.entity(entity).try_insert(OrbitUserInput);
        }
        if let Some(mut ff) = q_freeflight.iter_mut().next() {
            (ff.yaw, ff.pitch) = look_angles(ff.yaw, ff.pitch, look_delta, &settings, 1.0);
        }
        if let Some(mut sc) = q_surface.iter_mut().next() {
            (sc.heading, sc.pitch) = look_angles(sc.heading, sc.pitch, look_delta, &settings, 1.0);
        }
    }

    // The interaction step owns application of the buffered pointer delta.
    // Clearing it here prevents multiple interaction steps in one render frame
    // from replaying the same input.
    analog.look_delta = Vec2::ZERO;
    analog.entity = entity;
}

/// Orbit a pivot camera with the semantic Look intent.
///
/// Runs before [`avatar_behavior_input_system`] and drains the look delta, so
/// the pivot mode has no free-look overlay and Ctrl stays free for authored
/// pointer chords.
pub(crate) fn pivot_look_input_system(
    mut q_avatar: Query<
        (&mut IntentAnalogState, &mut PivotCamera, &PivotCameraLimits),
        (
            With<Embodiment>,
            With<LocalEmbodiment>,
            Without<lunco_camera_core::CameraPoseLock>,
        ),
    >,
    settings: Res<CameraInputSettings>,
    drag_mode: Option<Res<lunco_interaction_core::DragModeActive>>,
) {
    if drag_mode.is_some_and(|drag| drag.active) {
        return;
    }
    for (mut analog, mut pivot, limits) in &mut q_avatar {
        let look_delta = analog.look_delta;
        if look_delta.length_squared() < 0.0001 {
            continue;
        }
        pivot.cancel_flight();
        let (yaw, pitch) = look_angles(
            pivot.goal.yaw as f32,
            pivot.goal.pitch as f32,
            look_delta,
            &settings,
            1.0,
        );
        let mut goal = pivot.goal;
        goal.yaw = f64::from(yaw);
        goal.pitch = f64::from(pitch);
        pivot.goal = limits.clamp(goal);
        analog.look_delta = Vec2::ZERO;
    }
}

/// Apply one semantic Look intent to a camera's yaw/pitch state.
///
/// All pointer buttons are resolved by the controller into this intent before
/// reaching here. Keeping the angle conversion in one function makes the
/// right-button path identical for free-flight, orbit, spring-arm, and surface
/// cameras; no camera mode is allowed to reinterpret a raw mouse button.
pub(crate) fn look_angles(
    yaw: f32,
    pitch: f32,
    look_delta: Vec2,
    settings: &CameraInputSettings,
    scale: f32,
) -> (f32, f32) {
    let scale = scale.max(0.0);
    let yaw = yaw + -look_delta.x * settings.look_radians_per_pointer_unit * scale;
    let pitch =
        (pitch - look_delta.y * settings.look_radians_per_pointer_unit * scale).clamp(-1.5, 1.5);
    (yaw, pitch)
}

pub(crate) fn avatar_global_hotkeys(
    q_avatar: Query<
        (
            Entity,
            &IntentState,
            Option<&lunco_control_core::ControlLink>,
        ),
        (With<Embodiment>, With<LocalEmbodiment>),
    >,
    transport: Option<Res<TimeTransport>>,
    mut commands: Commands,
) {
    use lunco_camera_core::{CameraCycleScope, CycleCamera};
    for (avatar, intent_state, link) in q_avatar.iter() {
        // A controlled vehicle scopes the vehicle cycle to its own views; the
        // world cycle always spans every camera.
        if intent_state.just_pressed(&UserIntent::CycleWorldCamera) {
            commands.trigger(CycleCamera {
                scope: CameraCycleScope::World,
            });
        } else if intent_state.just_pressed(&UserIntent::SwitchMode) {
            let scope = match link {
                Some(link) => CameraCycleScope::Vehicle {
                    vehicle: link.target,
                    follow: avatar,
                },
                None => CameraCycleScope::World,
            };
            commands.trigger(CycleCamera { scope });
        }
        if intent_state.just_pressed(&UserIntent::Pause) {
            if let Some(transport) = transport.as_deref() {
                commands.trigger(SetTimeTransport {
                    playing: Some(matches!(transport.mode, TransportMode::Paused)),
                    ..default()
                });
            }
        }
    }
}

/// The semantic cancel intent releases the current avatar camera/control mode.
pub(crate) fn avatar_escape_possession(
    q_avatar: Query<
        (Entity, &IntentState),
        (
            With<Embodiment>,
            With<LocalEmbodiment>,
            Or<(
                With<lunco_control_core::ControlLink>,
                With<SpringArmCamera>,
                With<OrbitCamera>,
            )>,
        ),
    >,
    cursor_mode: lunco_interaction_core::CursorModeActive,
    mut commands: Commands,
) {
    if cursor_mode.any() {
        return;
    }
    for (entity, intent) in q_avatar.iter() {
        if intent.just_pressed(&UserIntent::Cancel) {
            commands.trigger(ReleaseControlSource {
                source: Some(entity),
            });
        }
    }
}

/// Run condition for keyboard-owned avatar actions.
pub(crate) fn scene_keyboard_active(
    focus: Res<lunco_control_core::EguiFocus>,
    retained_ui: Option<Res<lunco_control_core::RetainedUiKeyboard>>,
) -> bool {
    !lunco_control_core::keyboard_input_captured(Some(&focus), retained_ui.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_look_intent_rotates_camera_angles() {
        let mut settings = CameraInputSettings::default();
        settings.look_radians_per_pointer_unit = 0.01;
        let (yaw, pitch) = look_angles(0.0, 0.0, Vec2::new(10.0, -5.0), &settings, 1.0);

        assert!((yaw + 0.1).abs() < 1.0e-6);
        assert!((pitch - 0.05).abs() < 1.0e-6);
    }
}
