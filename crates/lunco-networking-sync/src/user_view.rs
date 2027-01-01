//! What each user looks at, and following another user's view.
//!
//! Every client reports the pose of the scene camera its user sees
//! ([`UserViewMsg`]). The host uses the position for interest management and
//! passes the view on to the users who follow that user. A user follows with
//! [`FollowUserView`]; the host keeps who follows whom ([`ViewFollowers`]), and
//! the followed view reaches the window through
//! [`lunco_core_session::FollowedUser`].

use std::collections::HashMap;

use bevy::ecs::system::SystemParam;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_celestial::ReferenceFrame;
use lunco_celestial_spatial_core::ReferenceFrameIndex;
use lunco_command_contracts::{Ack, OpId, Reject, SessionId, SyncChannel};
use lunco_core_session::commands::FollowUserView;
use lunco_core_session::{
    ClientConnection, FollowedUser, LocalSession, NetworkRole, SessionProfiles, UserViewPose,
};
use lunco_spatial::ActivePhysicsFrame;
use serde::{Deserialize, Serialize};

use crate::sync::{SyncDirectOutbox, SyncEnvelope, SyncOutbox, ViewCenters};

/// Seconds of real time between two reports of a moving view.
const REPORT_PERIOD_SECS: f64 = 0.1;
/// A resting view is reported again after this long: reports are best effort,
/// and a user who starts to follow needs one.
const REFRESH_SECS: f64 = 1.0;

/// A pose in a named semantic frame. Grid entities and cells are private to a
/// process, so they never cross the wire; the receiver resolves the frame.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WirePose {
    pub position_m: [f64; 3],
    pub orientation_xyzw: [f64; 4],
    pub frame: ReferenceFrame,
}

/// The scene camera of `session`: client → host, and host → the followers of
/// that session.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserViewMsg {
    /// Set by the host from the connection; a client's own value is not read.
    pub session: u64,
    pub view: WirePose,
}

/// Client → host: whose view to send it from now on, `None` to stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowUserMsg {
    pub session: Option<u64>,
}

/// Host: whose view each following session sees.
#[derive(Resource, Clone, Debug, Default)]
pub struct ViewFollowers(HashMap<SessionId, SessionId>);

impl ViewFollowers {
    /// Record that `follower` sees the view of `user`, or its own again.
    pub fn set(&mut self, follower: SessionId, user: Option<SessionId>) {
        match user {
            Some(user) if user != follower => {
                self.0.insert(follower, user);
            }
            _ => {
                self.0.remove(&follower);
            }
        }
    }

    /// Forget a session that left, as a follower and as a followed user.
    pub fn forget(&mut self, session: SessionId) {
        self.0
            .retain(|follower, user| *follower != session && *user != session);
    }

    /// Whether `session` sees another user's view.
    pub fn follows(&self, session: SessionId) -> bool {
        self.0.contains_key(&session)
    }

    fn of(&self, user: SessionId) -> impl Iterator<Item = SessionId> + '_ {
        self.0
            .iter()
            .filter_map(move |(follower, followed)| (*followed == user).then_some(*follower))
    }
}

/// Converts between this process's grids and the frames named on the wire.
#[derive(SystemParam)]
pub struct WireFrames<'w, 's> {
    active: Res<'w, ActivePhysicsFrame>,
    index: Res<'w, ReferenceFrameIndex>,
    frames: Query<'w, 's, &'static ReferenceFrame>,
    parents: Query<'w, 's, &'static ChildOf>,
    grids: Query<'w, 's, &'static Grid>,
    spatial: Query<'w, 's, (Option<&'static CellCoord>, &'static Transform)>,
}

impl WireFrames<'_, '_> {
    /// Name the frame of a pose given in the active physics frame.
    fn to_wire(&self, position: DVec3, rotation: DQuat) -> Option<WirePose> {
        let frame =
            lunco_celestial::inherited_reference_frame(self.active.0, &self.parents, &self.frames)?;
        let (position, rotation) = lunco_spatial::coords::transform_pose_between_grids(
            position,
            rotation,
            self.active.0,
            self.index.resolve(frame)?,
            &self.parents,
            &self.grids,
            &self.spatial,
        )?;
        Some(WirePose {
            position_m: position.to_array(),
            orientation_xyzw: rotation.to_array(),
            frame,
        })
    }

    /// The pose of `entity` in the active physics frame.
    fn pose(&self, entity: Entity) -> Option<(DVec3, DQuat)> {
        lunco_spatial::coords::pose_in_grid(
            entity,
            self.active.0,
            &self.parents,
            &self.grids,
            &self.spatial,
        )
    }

    /// Where a received view is in the root frame now. A body's frame moves in
    /// it, so the answer holds for this instant only.
    pub(crate) fn root_position(&self, pose: &WirePose) -> Option<DVec3> {
        let root = self.index.resolve(ReferenceFrame::World)?;
        self.from_wire(pose, root).map(|(position, _)| position)
    }

    /// A received pose in the grid `target`.
    fn from_wire(&self, pose: &WirePose, target: Entity) -> Option<(DVec3, DQuat)> {
        let position = DVec3::from_array(pose.position_m);
        let rotation = DQuat::from_array(pose.orientation_xyzw);
        if !position.is_finite() || !rotation.is_finite() || rotation.length_squared() < 0.5 {
            return None;
        }
        lunco_spatial::coords::transform_pose_between_grids(
            position,
            rotation.normalize(),
            self.index.resolve(pose.frame)?,
            target,
            &self.parents,
            &self.grids,
            &self.spatial,
        )
    }
}

/// The receiving side of the view messages.
#[derive(SystemParam)]
pub struct UserViewInbox<'w, 's> {
    frames: WireFrames<'w, 's>,
    centers: ResMut<'w, ViewCenters>,
    followers: ResMut<'w, ViewFollowers>,
    followed: ResMut<'w, FollowedUser>,
    direct: ResMut<'w, SyncDirectOutbox>,
}

impl UserViewInbox<'_, '_> {
    /// Host: take the view `sender` reports and pass it to its followers.
    pub(crate) fn receive_on_host(
        &mut self,
        sender: SessionId,
        local: SessionId,
        mut message: UserViewMsg,
    ) {
        if sender == SessionId::LOCAL {
            return;
        }
        // The connection says who sent it; a client cannot report for another.
        message.session = sender.0;
        self.centers.0.insert(sender, message.view);
        for follower in self.followers.of(sender) {
            if follower == local {
                continue;
            }
            self.direct.0.push((
                follower,
                SyncChannel::ControlStream,
                SyncEnvelope::UserView(message),
            ));
        }
        self.adopt(&message);
    }

    /// Show a received view if its user is the followed one.
    pub(crate) fn adopt(&mut self, message: &UserViewMsg) {
        if self.followed.session != Some(message.session) {
            return;
        }
        match self.frames.from_wire(&message.view, self.frames.active.0) {
            Some((eye, rotation)) => {
                let view = Some(UserViewPose { eye, rotation });
                if self.followed.view != view {
                    self.followed.view = view;
                }
            }
            None => error_once!(
                "cannot show the followed view: {:?} is missing or disconnected",
                message.view.frame
            ),
        }
    }

    /// Host: `sender` asks for the view of another user.
    pub(crate) fn follow(&mut self, sender: SessionId, message: FollowUserMsg) {
        self.followers.set(sender, message.session.map(SessionId));
    }
}

/// Report the scene camera this process's user sees: a client to its host, the
/// host to the users who follow it.
pub(crate) fn send_user_view(
    role: Res<NetworkRole>,
    local: Res<LocalSession>,
    // Real time: views move while the simulation is paused.
    time: Res<Time<Real>>,
    frames: WireFrames,
    // The window's camera, in a World that shows none itself.
    presented: Option<Res<lunco_camera_core::PresentedSceneCamera>>,
    avatar: Res<lunco_embodiment_core::roles::TheLocalEmbodiment>,
    followers: Res<ViewFollowers>,
    mut sent: Local<Option<(f64, WirePose)>>,
    mut outbox: ResMut<SyncOutbox>,
    mut direct: ResMut<SyncDirectOutbox>,
) {
    let host = role.is_host();
    if host && followers.of(local.0).next().is_none() {
        return;
    }
    let now = time.elapsed_secs_f64();
    let since = sent.map_or(f64::INFINITY, |(at, _)| now - at);
    if since < REPORT_PERIOD_SECS {
        return;
    }
    let shown = presented
        .and_then(|presented| presented.view)
        .map(|view| (view.eye, view.rotation))
        .or_else(|| avatar.0.and_then(|avatar| frames.pose(avatar)));
    let Some((eye, rotation)) = shown else {
        return;
    };
    let Some(view) = frames.to_wire(eye, rotation) else {
        error_once!("cannot report the user's view: the scene has no semantic frame");
        return;
    };
    if since < REFRESH_SECS && sent.is_some_and(|(_, last)| last == view) {
        return;
    }
    *sent = Some((now, view));
    let message = UserViewMsg {
        session: local.0.0,
        view,
    };
    if host {
        for follower in followers.of(local.0) {
            direct.0.push((
                follower,
                SyncChannel::ControlStream,
                SyncEnvelope::UserView(message),
            ));
        }
    } else {
        outbox
            .0
            .push((SyncChannel::ControlStream, SyncEnvelope::UserView(message)));
    }
}

#[lunco_core::on_command(FollowUserView)]
fn on_follow_user_view(
    trigger: On<FollowUserView>,
    role: Res<NetworkRole>,
    local: Res<LocalSession>,
    profiles: Res<SessionProfiles>,
    mut followed: ResMut<FollowedUser>,
    mut followers: ResMut<ViewFollowers>,
    mut outbox: ResMut<SyncOutbox>,
) -> Result<Ack, Reject> {
    let session = trigger.event().session;
    if let Some(user) = session {
        if !role.is_networked() {
            return Err(Reject::InvalidOp("not in a session".into()));
        }
        if user == local.0.0 {
            return Err(Reject::InvalidOp("this is your own view".into()));
        }
        if !profiles.profiles.contains_key(&user) {
            return Err(Reject::InvalidOp(format!(
                "no user with session {user} is connected"
            )));
        }
    } else if followed.session.is_none() {
        return Ok(Ack::new(OpId::new()));
    }
    followed.follow(session);
    if role.is_host() {
        followers.set(local.0, session.map(SessionId));
    } else if role.is_networked() {
        outbox.0.push((
            SyncChannel::CommandBus,
            SyncEnvelope::FollowUser(FollowUserMsg { session }),
        ));
    }
    Ok(Ack::new(OpId::new()))
}

lunco_core::register_commands!(on_follow_user_view);

/// Stop following when the followed user or this process leaves the session.
fn end_following(
    role: Res<NetworkRole>,
    connection: Res<ClientConnection>,
    profiles: Res<SessionProfiles>,
    mut followed: ResMut<FollowedUser>,
    mut followers: ResMut<ViewFollowers>,
) {
    if !role.is_host() && !followers.0.is_empty() {
        followers.0.clear();
    }
    let Some(user) = followed.session else {
        return;
    };
    let in_session = role.is_host() || (role.is_networked() && connection.0.is_some());
    if !in_session || !profiles.profiles.contains_key(&user) {
        info!("[net] stopped following session {user}: it is no longer in this session");
        followed.follow(None);
    }
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<ViewFollowers>()
        .init_resource::<ViewCenters>()
        .init_resource::<ReferenceFrameIndex>()
        .add_systems(Update, send_user_view.run_if(crate::wire_is_live))
        .add_systems(Update, end_following.after(crate::sync::drain_sync_inbox));
    register_all_commands(app);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    const MOON: ReferenceFrame = ReferenceFrame::BodyFixed {
        body: lunco_celestial::ephemeris_id::MOON,
    };

    /// A World whose active frame is a surface grid far from the Moon's centre.
    fn surface_world() -> World {
        let mut world = World::new();
        let grid = lunco_spatial::WorldGridConfig::default().grid();
        let (cell, translation) = grid.translation_to_grid(DVec3::new(384_000_000.0, 0.0, 0.0));
        let moon = world
            .spawn((
                MOON,
                lunco_spatial::WorldGridConfig::default().grid(),
                CellCoord::ZERO,
                Transform::IDENTITY,
            ))
            .id();
        let surface = world
            .spawn((
                grid,
                cell,
                Transform::from_translation(translation),
                ChildOf(moon),
            ))
            .id();
        world.insert_resource(ActivePhysicsFrame(surface));
        world.init_resource::<ReferenceFrameIndex>();
        world.init_resource::<ViewCenters>();
        world.init_resource::<ViewFollowers>();
        world.init_resource::<FollowedUser>();
        world.init_resource::<SyncDirectOutbox>();
        world
            .run_system_once(lunco_celestial_spatial_core::update_reference_frame_index)
            .unwrap();
        world
    }

    #[test]
    fn a_view_crosses_the_wire_in_its_named_frame() {
        let mut world = surface_world();
        let eye = DVec3::new(0.25, 3.0, -7.0);
        let rotation = DQuat::from_rotation_y(0.3);
        let view = world
            .run_system_once(move |frames: WireFrames| frames.to_wire(eye, rotation))
            .unwrap()
            .expect("the surface has a semantic frame");
        assert_eq!(view.frame, MOON);
        assert!((view.position_m[0] - 384_000_000.25).abs() < 1.0e-6);

        let message = UserViewMsg { session: 3, view };
        let bytes = crate::codec::serialize_env(&SyncEnvelope::UserView(message)).unwrap();
        let SyncEnvelope::UserView(received) = crate::codec::deserialize_env(&bytes).unwrap()
        else {
            panic!("another variant came back");
        };
        assert_eq!(received, message);

        world.resource_mut::<FollowedUser>().follow(Some(3));
        world
            .run_system_once(move |mut inbox: UserViewInbox| inbox.adopt(&received))
            .unwrap();
        let shown = world
            .resource::<FollowedUser>()
            .view
            .expect("the view is shown");
        assert!((shown.eye - eye).length() < 1.0e-6);
        assert!(shown.rotation.angle_between(rotation) < 1.0e-6);
    }

    #[test]
    fn a_resting_view_moves_with_its_body() {
        let mut world = surface_world();
        let grid = lunco_spatial::WorldGridConfig::default().grid();
        let moon = world
            .query_filtered::<Entity, With<ReferenceFrame>>()
            .single(&world)
            .unwrap();
        let root = world
            .spawn((
                ReferenceFrame::World,
                grid.clone(),
                CellCoord::ZERO,
                Transform::IDENTITY,
            ))
            .id();
        world.entity_mut(moon).insert(ChildOf(root));
        world
            .run_system_once(lunco_celestial_spatial_core::update_reference_frame_index)
            .unwrap();
        let view = WirePose {
            position_m: [1_737_400.0, 2.0, 3.0],
            orientation_xyzw: [0.0, 0.0, 0.0, 1.0],
            frame: MOON,
        };
        world
            .run_system_once(move |mut inbox: UserViewInbox| {
                inbox.receive_on_host(
                    SessionId(1),
                    SessionId::LOCAL,
                    UserViewMsg { session: 1, view },
                );
            })
            .unwrap();
        let place = |frames: WireFrames, centers: Res<ViewCenters>| {
            frames.root_position(&centers.0[&SessionId(1)]).unwrap()
        };
        let before = world.run_system_once(place).unwrap();
        // The Moon moves on its orbit; the user reports nothing new.
        let travelled = DVec3::new(0.0, 0.0, 30_000.0);
        let (cell, translation) = grid.translation_to_grid(travelled);
        world
            .entity_mut(moon)
            .insert((cell, Transform::from_translation(translation)));
        let after = world.run_system_once(place).unwrap();
        assert!((after - before - travelled).length() < 1.0e-3);
    }

    #[test]
    fn only_the_followers_of_a_user_get_its_view() {
        let mut world = surface_world();
        let view = WirePose {
            position_m: [1.0, 2.0, 3.0],
            orientation_xyzw: [0.0, 0.0, 0.0, 1.0],
            frame: MOON,
        };
        world
            .run_system_once(move |mut inbox: UserViewInbox| {
                inbox.follow(SessionId(2), FollowUserMsg { session: Some(1) });
                inbox.follow(SessionId(3), FollowUserMsg { session: Some(4) });
                // A client cannot report the view of another user.
                inbox.receive_on_host(
                    SessionId(1),
                    SessionId::LOCAL,
                    UserViewMsg { session: 4, view },
                );
            })
            .unwrap();
        let sent = &world.resource::<SyncDirectOutbox>().0;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, SessionId(2));
        let SyncEnvelope::UserView(message) = &sent[0].2 else {
            panic!("a view is sent");
        };
        assert_eq!(message.session, 1);

        let mut followers = world.resource_mut::<ViewFollowers>();
        followers.forget(SessionId(1));
        assert!(!followers.follows(SessionId(2)));
        assert!(followers.follows(SessionId(3)));
    }
}
