//! Physical presentation uses the simulation clock's completed-state interval.
//!
//! The simulation tick owns endpoint validity: `FixedLast` validates the
//! completed easing endpoints and raises the physics fault there. Presentation
//! only eases endpoints the tick has validated and never raises a fault.

#[cfg(test)]
mod bridge_tests;

use avian3d::prelude::*;
use bevy::prelude::*;
use bevy_transform_interpolation::{
    NonlinearRotationEasing, NonlinearTranslationEasing, RotationEasingState,
    TranslationEasingState,
};

/// Compose the native endpoint lifecycle with application-owned render time.
pub(super) struct PhysicsPresentationPlugin;

impl Plugin for PhysicsPresentationPlugin {
    fn build(&self, app: &mut App) {
        // These public extension markers select our easing consumer. Native
        // capture, change invalidation and FixedFirst endpoint restore remain
        // responsible for the interpolation state lifecycle.
        app.register_required_components::<RigidBody, NonlinearTranslationEasing>()
            .register_required_components::<RigidBody, NonlinearRotationEasing>()
            .add_systems(
                FixedLast,
                (
                    validate_physics_presentation_endpoints,
                    crate::rest_unmoved_bodies::<With<RigidBody>>,
                )
                    .chain()
                    .after(bevy_transform_interpolation::TransformEasingSystems::UpdateEnd),
            )
            .add_systems(
                RunFixedMainLoop,
                ease_physics_presentation
                    .in_set(bevy::app::RunFixedMainLoopSystems::AfterFixedMainLoop)
                    .after(lunco_time::SimulationPresentationTimeSet)
                    .after(bevy_transform_interpolation::reset_easing_states_on_transform_change)
                    .before(TransformEasingSystems::Ease),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_transform_interpolation::{
        TransformEasingPlugin, interpolation::TransformInterpolationPlugin,
    };
    use std::time::Duration;

    #[derive(Resource, Default)]
    struct InvalidEndpoint(bool);

    fn fixture_endpoints(
        invalid: Res<InvalidEndpoint>,
        mut endpoints: Query<(&mut TranslationEasingState, &mut RotationEasingState)>,
    ) {
        for (mut translation, mut rotation) in &mut endpoints {
            translation.start = Some(Vec3::ZERO);
            translation.end = Some(Vec3::X * 10.0);
            rotation.start = Some(Quat::IDENTITY);
            rotation.end = Some(if invalid.0 {
                Quat::from_xyzw(0.0, 0.0, 0.0, 0.0)
            } else {
                Quat::from_rotation_x(70.0_f32.to_radians())
            });
        }
    }

    fn fixture() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins(TaskPoolPlugin::default());
        app.insert_resource(Time::<Fixed>::from_seconds(0.02))
            .insert_resource(Time::<Virtual>::default())
            .insert_resource(Time::<Physics>::default())
            .init_resource::<lunco_time::SimulationPresentationTime>()
            .init_resource::<lunco_physics::PhysicsHolds>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .init_resource::<InvalidEndpoint>()
            .add_plugins((
                TransformEasingPlugin,
                TransformInterpolationPlugin::default(),
                PhysicsPresentationPlugin,
            ))
            .add_systems(
                RunFixedMainLoop,
                fixture_endpoints
                    .after(bevy_transform_interpolation::reset_easing_states_on_transform_change)
                    .before(ease_physics_presentation),
            )
            .add_systems(
                FixedLast,
                fixture_endpoints
                    .after(bevy_transform_interpolation::TransformEasingSystems::UpdateEnd)
                    .before(validate_physics_presentation_endpoints),
            );
        let body = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Transform::default(),
                TranslationInterpolation,
                RotationInterpolation,
                Position(bevy::math::DVec3::splat(123.0)),
            ))
            .id();
        app.finish();
        app.cleanup();
        (app, body)
    }

    #[test]
    fn physical_easing_consumes_published_sample_without_consuming_simulation_time() {
        let (mut app, body) = fixture();
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(Duration::from_secs(1));
        app.world_mut()
            .resource_mut::<lunco_time::SimulationPresentationTime>()
            .interpolation = 1.0;
        app.world_mut().run_schedule(RunFixedMainLoop);
        let transform = app.world().get::<Transform>(body).unwrap();
        assert_eq!(transform.translation, Vec3::X * 10.0);
        assert!(
            transform
                .rotation
                .angle_between(Quat::from_rotation_x(70.0_f32.to_radians()))
                < 1e-6
        );
        assert!(transform.rotation.is_normalized());
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            Duration::from_secs(1)
        );
        assert_eq!(
            app.world().get::<Position>(body).unwrap().0,
            bevy::math::DVec3::splat(123.0)
        );

        app.world_mut()
            .resource_mut::<lunco_time::SimulationPresentationTime>()
            .interpolation = 0.5;
        app.world_mut().run_schedule(RunFixedMainLoop);
        assert!((app.world().get::<Transform>(body).unwrap().translation.x - 5.0).abs() < 1e-6);
        app.world_mut()
            .resource_mut::<lunco_time::SimulationPresentationTime>()
            .interpolation = 1.0;
        app.world_mut().run_schedule(RunFixedMainLoop);
        assert_eq!(
            app.world().get::<Transform>(body).unwrap().translation,
            Vec3::X * 10.0
        );

        // Native FixedFirst restores the latest completed endpoint before the
        // next simulation read; custom easing does not replace that lifecycle.
        app.world_mut().run_schedule(FixedFirst);
        assert_eq!(
            app.world().get::<Transform>(body).unwrap().translation,
            Vec3::X * 10.0
        );
        assert!(!app.world().resource::<lunco_core::RuntimeFaults>().active());
    }

    #[test]
    fn malformed_endpoint_faults_at_the_tick_and_presentation_does_not_ease_it() {
        let (mut app, body) = fixture();
        app.world_mut().resource_mut::<InvalidEndpoint>().0 = true;
        app.world_mut().run_schedule(FixedLast);
        app.world_mut().run_schedule(RunFixedMainLoop);
        assert!(app.world().resource::<lunco_core::RuntimeFaults>().active());
        assert!(
            app.world()
                .resource::<lunco_physics::PhysicsHolds>()
                .holds(lunco_physics::PhysicsHolds::SAFETY_FAILURE)
        );
        assert!(app.world().resource::<Time<Physics>>().is_paused());
        assert_eq!(
            app.world().get::<Transform>(body).unwrap().rotation,
            Quat::IDENTITY
        );
    }
}

type TranslationEndpoints<'w, 's, T> = Query<
    'w,
    's,
    (Entity, T, &'static TranslationEasingState),
    (
        With<RigidBody>,
        With<TranslationInterpolation>,
        Without<NoTranslationEasing>,
        Without<TranslationHermiteEasing>,
    ),
>;

type RotationEndpoints<'w, 's, T> = Query<
    'w,
    's,
    (Entity, T, &'static RotationEasingState),
    (
        With<RigidBody>,
        With<RotationInterpolation>,
        Without<NoRotationEasing>,
        Without<RotationHermiteEasing>,
    ),
>;

fn translation_endpoints_valid(easing: &TranslationEasingState) -> bool {
    [easing.start, easing.end]
        .into_iter()
        .flatten()
        .all(|value| value.is_finite())
}

fn rotation_endpoints_valid(easing: &RotationEasingState) -> bool {
    [easing.start, easing.end]
        .into_iter()
        .flatten()
        .all(|value| value.is_finite() && value.is_normalized())
}

/// Validate the completed tick's easing endpoints at the simulation owner.
///
/// An invalid endpoint is a solved-pose writeback failure: the tick raises the
/// physics fault, holds integration and pauses the physics clock before any
/// presentation reads it.
fn validate_physics_presentation_endpoints(
    translations: TranslationEndpoints<()>,
    rotations: RotationEndpoints<()>,
    mut holds: ResMut<lunco_physics::PhysicsHolds>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    mut physics_time: ResMut<Time<Physics>>,
) {
    let invalid = translations
        .iter()
        .find(|(_, _, easing)| !translation_endpoints_valid(easing))
        .map(|(entity, _, _)| (entity, "translation"))
        .or_else(|| {
            rotations
                .iter()
                .find(|(_, _, easing)| !rotation_endpoints_valid(easing))
                .map(|(entity, _, _)| (entity, "rotation"))
        });
    let Some((entity, channel)) = invalid else {
        return;
    };
    holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
    physics_time.pause();
    physics_time.advance_by(std::time::Duration::ZERO);
    let detail = format!("physical render {channel} endpoints are invalid");
    if faults.raise(
        "physics-presentation-state-invalid",
        Some(entity),
        "physics presentation",
        &detail,
    ) {
        error!("[physics] {detail}");
    }
}

/// Ease validated endpoints into the render `Transform`.
fn ease_physics_presentation(
    presentation: Res<lunco_time::SimulationPresentationTime>,
    faults: Res<lunco_core::RuntimeFaults>,
    mut bodies: ParamSet<(
        TranslationEndpoints<&'static mut Transform>,
        RotationEndpoints<&'static mut Transform>,
    )>,
) {
    // A faulted tick holds its last presented pose.
    if faults.active() {
        return;
    }
    // Transform is the explicit f32 render boundary. The clock owner provides
    // a finite [0, 1] interval, so this conversion cannot change its range.
    let render_fraction = presentation.interpolation as f32;
    for (_, mut transform, easing) in &mut bodies.p0() {
        // `FixedLast` faulted any invalid endpoint, so only validated
        // endpoints reach this point; the check keeps the math total.
        if let (Some(start), Some(end), true) = (
            easing.start,
            easing.end,
            translation_endpoints_valid(easing),
        ) {
            let next = start.lerp(end, render_fraction);
            if transform.translation != next {
                transform.translation = next;
            }
        }
    }
    for (_, mut transform, easing) in &mut bodies.p1() {
        if let (Some(start), Some(end), true) =
            (easing.start, easing.end, rotation_endpoints_valid(easing))
        {
            let next = start.slerp(end, render_fraction);
            if transform.rotation != next {
                transform.rotation = next;
            }
        }
    }
}
