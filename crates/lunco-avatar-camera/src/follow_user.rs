//! Show another user's view in the window.
//!
//! The session layer keeps which user is followed and what that user sees
//! ([`FollowedUser`]). While a user is followed, the local avatar's camera
//! takes that pose under [`CameraPoseLock`], so every interactive camera mode
//! rests with its state and goes on from it afterwards; a free camera stays
//! where the followed view was. The user ends it by moving, looking around,
//! zooming, choosing another camera or taking a vehicle.

use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_camera_core::{
    CameraPanInput, CameraPoseLock, CameraPoseMode, CameraZoomInput, FreeFlightCamera,
    RequestLocalEmbodimentView, SurfaceCamera, math::surface_camera_angles,
};
use lunco_celestial_spatial_core::{LocalGravityField, surface_axes_in_grid};
use lunco_control_core::{IntentAnalogState, IntentState, LocalIntentSurface, UserIntent};
use lunco_core_session::{FollowedUser, UserViewPose, commands::FollowUserView};
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment};
use lunco_spatial::{ActivePhysicsFrame, attach::migrate_to_grid_local_pose};
use lunco_viewport_core::SceneViewport;

/// Seconds over which the camera moves to each new view. Views arrive ten
/// times a second; a little longer than that keeps the motion even.
const EASE_SECS: f64 = 0.12;

/// The local avatar's camera shows another user's view.
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct FollowingUserView {
    /// The [`FollowedUser::request`] this serves.
    request: u64,
    from: UserViewPose,
    to: UserViewPose,
    since: f64,
    /// The avatar's camera has been the shown one, so another one is a choice.
    shown: bool,
}

impl FollowingUserView {
    fn new(request: u64, view: UserViewPose, now: f64) -> Self {
        Self {
            request,
            from: view,
            to: view,
            since: now,
            shown: false,
        }
    }

    fn at(&self, now: f64) -> UserViewPose {
        let t = ((now - self.since) / EASE_SECS).clamp(0.0, 1.0);
        UserViewPose {
            eye: self.from.eye.lerp(self.to.eye, t),
            rotation: self.from.rotation.slerp(self.to.rotation, t),
        }
    }

    fn aim(&mut self, view: UserViewPose, now: f64) {
        if self.to != view {
            self.from = self.at(now);
            self.to = view;
            self.since = now;
        }
    }
}

const MOVEMENT: [UserIntent; 6] = [
    UserIntent::MoveForward,
    UserIntent::MoveBackward,
    UserIntent::MoveLeft,
    UserIntent::MoveRight,
    UserIntent::MoveUp,
    UserIntent::MoveDown,
];

/// Show the followed user's view in this World's local avatar camera.
///
/// Install it only in the World that owns the window.
pub fn present_followed_user_view(app: &mut App) {
    app.init_resource::<FollowedUser>()
        .add_observer(end_on_look)
        .add_systems(
            PostUpdate,
            (end_on_input, follow_user_view)
                .chain()
                .in_set(lunco_render::SceneCameraPoseSet)
                .after(crate::transactions::orbit_return_transition_system)
                .before(TransformSystems::Propagate),
        );
}

fn end_on_look(
    look: On<IntentAnalogState>,
    following: Query<(), With<FollowingUserView>>,
    mut commands: Commands,
) {
    if look.event().look_delta != Vec2::ZERO && following.contains(look.event().entity) {
        commands.trigger(FollowUserView { session: None });
    }
}

fn end_on_input(
    following: Query<(&CameraZoomInput, Option<&CameraPanInput>), With<FollowingUserView>>,
    surfaces: Query<&IntentState, With<LocalIntentSurface>>,
    egui_focus: Option<Res<lunco_control_core::EguiFocus>>,
    retained_ui: Option<Res<lunco_control_core::RetainedUiKeyboard>>,
    mut commands: Commands,
) {
    let Ok((zoom, pan)) = following.single() else {
        return;
    };
    let captured =
        lunco_control_core::keyboard_input_captured(egui_focus.as_deref(), retained_ui.as_deref());
    let moves = !captured
        && surfaces
            .iter()
            .any(|held| MOVEMENT.iter().any(|intent| held.pressed(intent)));
    if moves || zoom.delta != 0.0 || pan.is_some_and(|pan| pan.delta != Vec2::ZERO) {
        commands.trigger(FollowUserView { session: None });
    }
}

#[allow(clippy::type_complexity)]
fn follow_user_view(
    followed: Res<FollowedUser>,
    time: Res<Time<Real>>,
    viewport: Option<Res<SceneViewport>>,
    active_frame: Option<Res<ActivePhysicsFrame>>,
    gravity: Res<LocalGravityField>,
    mut q_avatar: Query<
        (
            Entity,
            &ChildOf,
            &mut Transform,
            &mut CellCoord,
            Option<&mut FollowingUserView>,
            Has<CameraPoseLock>,
            Option<&CameraPoseMode>,
            Option<&mut FreeFlightCamera>,
            Option<&mut SurfaceCamera>,
        ),
        (With<Embodiment>, With<LocalEmbodiment>),
    >,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform), Without<Embodiment>>,
    // The request this window began to show, and the one it asked to end.
    mut begun: Local<u64>,
    mut ended: Local<u64>,
    mut commands: Commands,
) {
    let (
        Ok((avatar, parent, mut transform, mut cell, following, locked, mode, flight, surface)),
        Some(frame),
    ) = (q_avatar.single_mut(), active_frame)
    else {
        return;
    };
    let now = time.elapsed_secs_f64();
    let wanted = followed.session.and(followed.view);

    let Some(mut following) = following else {
        if followed.session.is_none() {
            return;
        }
        if *begun == followed.request {
            // Another camera transaction took the avatar's camera back.
            if *ended != followed.request {
                *ended = followed.request;
                commands.trigger(FollowUserView { session: None });
            }
            return;
        }
        // A camera an authored path or a transition owns is waited for.
        let free = !locked || mode == Some(&CameraPoseMode::Explicit);
        if let Some(view) = wanted.filter(|_| free) {
            *begun = followed.request;
            // It also ends an explicit pose with its lock, so it goes first.
            commands.trigger(RequestLocalEmbodimentView);
            commands
                .entity(avatar)
                .remove::<lunco_time::InteractionEased>()
                .try_insert((
                    CameraPoseLock,
                    FollowingUserView::new(followed.request, view, now),
                ));
        }
        return;
    };

    if followed.session.is_none() || followed.request != following.request {
        // A free camera goes on from here; the others return to their subject.
        if let Some(mut flight) = flight {
            let (yaw, pitch, _) = transform.rotation.to_euler(EulerRot::YXZ);
            (flight.yaw, flight.pitch) = (yaw, pitch);
        }
        if let Some(mut surface) = surface
            && let Some((east, north, up)) =
                surface_axes_in_grid(parent.parent(), &gravity, &q_parents, &q_grids, &q_spatial)
        {
            (surface.heading, surface.pitch) =
                surface_camera_angles(east, north, up, transform.rotation);
        }
        commands
            .entity(avatar)
            .remove::<(FollowingUserView, CameraPoseLock)>();
        return;
    }

    let shows_avatar = viewport
        .as_deref()
        .is_none_or(|viewport| viewport.active_camera == Some(avatar));
    if shows_avatar {
        following.shown = true;
    } else if following.shown && *ended != followed.request {
        *ended = followed.request;
        commands.trigger(FollowUserView { session: None });
    }
    if let Some(view) = wanted {
        following.aim(view, now);
    }
    let UserViewPose { eye, rotation } = following.at(now);
    let Ok(grid) = q_grids.get(frame.0) else {
        return;
    };
    if parent.parent() == frame.0 {
        write_pose(grid, eye, rotation, &mut cell, &mut transform);
    } else {
        migrate_to_grid_local_pose(&mut commands, avatar, frame.0, grid, eye, rotation);
    }
}

fn write_pose(
    grid: &Grid,
    eye: DVec3,
    rotation: DQuat,
    cell: &mut Mut<CellCoord>,
    transform: &mut Mut<Transform>,
) {
    let (next_cell, next) = lunco_spatial::attach::local_pose_to_grid_storage(grid, eye, rotation);
    cell.set_if_neq(next_cell);
    transform.set_if_neq(next);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(x: f64) -> UserViewPose {
        UserViewPose {
            eye: DVec3::new(x, 0.0, 0.0),
            rotation: DQuat::IDENTITY,
        }
    }

    #[test]
    fn the_camera_moves_evenly_between_two_views() {
        let mut following = FollowingUserView::new(1, view(0.0), 0.0);
        assert_eq!(following.at(5.0), view(0.0), "the first view is a cut");
        following.aim(view(1.2), 5.0);
        assert!((following.at(5.0 + EASE_SECS / 2.0).eye.x - 0.6).abs() < 1.0e-9);
        // The next view comes before the camera arrived: it goes on from there.
        following.aim(view(2.4), 5.1);
        assert!((following.at(5.1).eye.x - 1.0).abs() < 1.0e-9);
        assert_eq!(following.at(6.0), view(2.4));
    }

    /// The window's half without a session: `FollowedUser` is what the
    /// simulation would mirror.
    fn window() -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<LocalGravityField>()
            .init_resource::<FollowedUser>()
            .add_systems(Update, follow_user_view);
        let grid = app
            .world_mut()
            .spawn((
                lunco_spatial::WorldGridConfig::default().grid(),
                CellCoord::ZERO,
                Transform::IDENTITY,
            ))
            .id();
        app.insert_resource(ActivePhysicsFrame(grid));
        let avatar = app
            .world_mut()
            .spawn((
                Embodiment,
                LocalEmbodiment,
                CellCoord::ZERO,
                Transform::from_xyz(5.0, 1.0, 0.0),
                FreeFlightCamera {
                    yaw: 0.0,
                    pitch: 0.0,
                    damping: None,
                },
                ChildOf(grid),
            ))
            .id();
        (app, avatar)
    }

    #[test]
    fn a_free_camera_stays_at_the_followed_view_when_following_ends() {
        let (mut app, avatar) = window();
        {
            let mut followed = app.world_mut().resource_mut::<FollowedUser>();
            followed.follow(Some(7));
            followed.view = Some(UserViewPose {
                eye: DVec3::new(20.0, 3.0, -4.0),
                rotation: DQuat::from_rotation_y(0.7),
            });
        }
        app.update();
        app.update();
        let world = app.world();
        assert!(world.get::<CameraPoseLock>(avatar).is_some());
        let shown = world.get::<Transform>(avatar).unwrap().translation;
        assert!(
            shown.distance(Vec3::new(20.0, 3.0, -4.0)) < 1.0e-4,
            "{shown}"
        );

        app.world_mut().resource_mut::<FollowedUser>().follow(None);
        app.update();
        let world = app.world();
        assert!(world.get::<CameraPoseLock>(avatar).is_none());
        let flight = world.get::<FreeFlightCamera>(avatar).unwrap();
        assert!((flight.yaw - 0.7).abs() < 1.0e-4);
    }

    #[test]
    fn a_camera_taken_back_ends_the_following_once() {
        #[derive(Resource, Default)]
        struct Asked(u32);
        let (mut app, avatar) = window();
        app.init_resource::<Asked>()
            .add_observer(|_: On<FollowUserView>, mut asked: ResMut<Asked>| asked.0 += 1);
        {
            let mut followed = app.world_mut().resource_mut::<FollowedUser>();
            followed.follow(Some(7));
            followed.view = Some(view(2.0));
        }
        app.update();
        // What taking a vehicle does.
        app.world_mut()
            .entity_mut(avatar)
            .remove::<(FollowingUserView, CameraPoseLock)>();
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(app.world().resource::<Asked>().0, 1);
        assert!(app.world().get::<FollowingUserView>(avatar).is_none());
    }
}
