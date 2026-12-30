//! Transform easing on the calling thread.
//!
//! The easing plugin hands its two per-frame passes to the task pool even when
//! no body eases. Waking the pool costs more than visiting every body.

use bevy::ecs::change_detection::Tick;
use bevy::ecs::schedule::ScheduleCleanupPolicy;
use bevy::ecs::system::SystemChangeTick;
use bevy::prelude::*;
use bevy_transform_interpolation::{
    RotationEasingState, ScaleEasingState, TransformEasingPlugin, TransformEasingSystems,
    TranslationEasingState, reset_easing_states_on_transform_change,
};

/// When this World last eased. A `Transform` written later comes from outside
/// the fixed step.
#[derive(Resource, Default)]
pub(crate) struct LastEased(Tick);

/// Install `TransformEasingPlugin` without its parallel passes. The World adds
/// its own easing pass to [`TransformEasingSystems::Ease`].
pub fn ease_on_calling_thread(app: &mut App) {
    // The interpolation plugin adds it only when the app finishes.
    if !app.is_plugin_added::<TransformEasingPlugin>() {
        app.add_plugins(TransformEasingPlugin);
    }
    for removed in [
        app.remove_systems_in_set(
            RunFixedMainLoop,
            TransformEasingSystems::Ease,
            ScheduleCleanupPolicy::RemoveSystemsOnly,
        ),
        app.remove_systems_in_set(
            RunFixedMainLoop,
            reset_easing_states_on_transform_change,
            ScheduleCleanupPolicy::RemoveSystemsOnly,
        ),
    ] {
        let removed = removed.expect("the easing plugin installed its passes");
        assert_ne!(removed, 0, "the easing plugin has passes to replace");
    }
    app.init_resource::<LastEased>().add_systems(
        RunFixedMainLoop,
        (
            release_moved_endpoints.before(TransformEasingSystems::Ease),
            record_eased.in_set(TransformEasingSystems::UpdateEasingTick),
        ),
    );
}

/// Release the endpoints of an entity whose `Transform` something else wrote
/// since the last easing, so a teleport is not eased back.
#[allow(clippy::type_complexity)]
pub(crate) fn release_moved_endpoints(
    mut moved: Query<
        (
            Ref<Transform>,
            Option<&mut TranslationEasingState>,
            Option<&mut RotationEasingState>,
            Option<&mut ScaleEasingState>,
        ),
        (
            Changed<Transform>,
            Or<(
                With<TranslationEasingState>,
                With<RotationEasingState>,
                With<ScaleEasingState>,
            )>,
        ),
    >,
    last: Res<LastEased>,
    ticks: SystemChangeTick,
) {
    fn elsewhere<T: PartialEq>(now: T, start: &Option<T>, end: &Option<T>) -> bool {
        matches!((start, end), (Some(start), Some(end)) if now != *start && now != *end)
    }
    for (transform, translation, rotation, scale) in &mut moved {
        if !transform
            .last_changed()
            .is_newer_than(last.0, ticks.this_run())
        {
            continue;
        }
        if let Some(mut easing) = translation
            && elsewhere(transform.translation, &easing.start, &easing.end)
        {
            (easing.start, easing.end) = (None, None);
        }
        if let Some(mut easing) = rotation
            && elsewhere(transform.rotation, &easing.start, &easing.end)
        {
            (easing.start, easing.end) = (None, None);
        }
        if let Some(mut easing) = scale
            && elsewhere(transform.scale, &easing.start, &easing.end)
        {
            (easing.start, easing.end) = (None, None);
        }
    }
}

fn record_eased(mut last: ResMut<LastEased>, ticks: SystemChangeTick) {
    last.0 = ticks.this_run();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_pose_written_from_outside_releases_the_endpoints() {
        let mut app = App::new();
        ease_on_calling_thread(&mut app);
        app.add_systems(
            RunFixedMainLoop,
            (|mut eased: Query<&mut Transform>| {
                for mut transform in &mut eased {
                    transform.translation = Vec3::X;
                }
            })
            .in_set(TransformEasingSystems::Ease),
        );
        let body = app
            .world_mut()
            .spawn((
                Transform::default(),
                TranslationEasingState {
                    start: Some(Vec3::ZERO),
                    end: Some(Vec3::X * 2.0),
                },
            ))
            .id();
        let endpoints = |app: &mut App| {
            app.world_mut().run_schedule(RunFixedMainLoop);
            let state = app.world().get::<TranslationEasingState>(body).unwrap();
            (state.start, state.end)
        };
        let kept = (Some(Vec3::ZERO), Some(Vec3::X * 2.0));
        for _ in 0..3 {
            assert_eq!(endpoints(&mut app), kept, "the eased pose is not a move");
        }
        app.world_mut()
            .get_mut::<Transform>(body)
            .unwrap()
            .translation = Vec3::Y * 9.0;
        assert_eq!(endpoints(&mut app), (None, None), "a teleport");
    }
}
