//! A presentation World fed by the simulation World through a channel.
//!
//! [`presentation_channel`] creates the two ends of the boundary. The
//! simulation `App` installs the [`PresentationFeed`] end with
//! [`install_presentation_feed`]; its `Last` systems publish the committed
//! scene, the simulation identities of that scene's prims, the render-quality
//! catalog and the latest [`SimSnapshot`]. [`PresentationWorld`] owns a second
//! `App` on the other end. It never reads the simulation `World`, so it can be
//! stepped on another thread ([`PresentationThread`]) or in turn on the same
//! thread ([`PresentationWorld::step`]). Nothing flows back except
//! [`PresentationWorldStatus`], which the feed serves to simulation readers.
//!
//! - Scene. A committed generation outside a scene transition hands over a
//!   clone of the admitted [`UsdStageAsset`]. The presentation World opens its
//!   own canonical stage from the same layer recipe; a newer generation, a
//!   restart or a clear retires the previous mount through the shared scene
//!   teardown.
//! - Identity. The presentation World never mints a `GlobalEntityId`. The feed
//!   sends the simulation's id of each prim of the followed stage, and the
//!   presentation World binds it to its own entity at the same prim path.
//! - State. Snapshots are latest-wins. A snapshot is accepted only when its
//!   scene generation is the followed one; every matching entity receives a
//!   [`MirroredBody`].
//! - Order. Ordered messages travel on one channel and are drained before the
//!   snapshot is read, so a snapshot never refers to a scene the presentation
//!   World has not been offered. A full or closed channel never blocks the
//!   simulation.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bevy::asset::{AssetId, AssetServer, Assets, Handle};
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_core::{GlobalEntityId, SceneMountState, SceneTransitionCoordinator};
use lunco_physics::snapshot::{SimSnapshot, SimSnapshots, SnapshotFrame};
use lunco_render::{RenderingQualityProfiles, RenderingQualitySettings};
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneRoot};
use lunco_usd_bevy_stage::UsdStageAsset;
use lunco_usd_bevy_stage::canonical::{CanonicalStage, CanonicalStages};

/// f64 state of one simulation body, from the latest snapshot the
/// presentation World accepted.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct MirroredBody {
    /// Simulation tick of the snapshot that carried this state.
    pub tick: u64,
    /// Position in the simulation's active physics frame, metres.
    pub position: DVec3,
    /// Orientation in the simulation's active physics frame.
    pub rotation: DQuat,
    /// Linear velocity, metres per second.
    pub linear_velocity: DVec3,
    /// Angular velocity, radians per second.
    pub angular_velocity: DVec3,
}

/// How far the presentation World has followed the simulation World.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresentationWorldStatus {
    /// Completed presentation updates.
    pub updates: u64,
    /// Latest scene generation the feed offered.
    pub offered_generation: Option<u64>,
    /// Scene generation the presentation World has mounted.
    pub followed_generation: Option<u64>,
    /// Why the followed generation could not be mounted.
    pub follow_error: Option<String>,
    /// Scene roots alive in the presentation World.
    pub scene_roots: usize,
    /// Projected prims of the followed stage in the presentation World.
    pub projected_prims: usize,
    /// Simulation identities bound to presentation entities.
    pub identities_bound: usize,
    /// Simulation identities whose prim the presentation World has not
    /// projected yet.
    pub identities_pending: usize,
    /// Tick of the latest snapshot the presentation World accepted.
    pub snapshot_tick: Option<u64>,
    /// Body rows in that snapshot.
    pub snapshot_bodies: usize,
    /// Rows applied to a presentation entity.
    pub mirrored_bodies: usize,
    /// Rows with no presentation entity.
    pub unmatched_bodies: usize,
    /// Whether the presentation World is inside a requested stall.
    pub stalled: bool,
    /// Requested stalls that have ended.
    pub stalls_completed: u64,
    /// Mirrored bodies whose `Transform` the latest update wrote.
    pub posed_bodies: usize,
    /// Largest distance between a posed body's composed grid pose and its
    /// mirrored position, metres.
    pub pose_error_m: Option<f64>,
    /// Why the latest snapshot's bodies could not be posed.
    pub pose_failure: Option<String>,
}

/// The presentation frame entity that mirrored body poses are expressed in.
#[derive(Resource, Debug)]
struct MirroredFrame(Result<Option<Entity>, String>);

impl Default for MirroredFrame {
    fn default() -> Self {
        Self(Ok(None))
    }
}

/// Outcome of the latest pose pass.
#[derive(Resource, Debug, Default)]
struct MirroredPoses {
    posed: usize,
    failure: Option<String>,
}

/// Write each mirrored body's `Transform` from its f64 pose with the same
/// conversion the simulation's physics writeback uses.
#[allow(clippy::type_complexity)]
fn pose_mirrored_bodies(
    frame: Res<MirroredFrame>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&big_space::prelude::Grid>,
    q_plain: Query<(Option<&big_space::prelude::CellCoord>, &Transform), Without<MirroredBody>>,
    q_mirrored: Query<&MirroredBody>,
    mut q_bodies: Query<
        (
            Entity,
            &MirroredBody,
            Option<&big_space::prelude::CellCoord>,
            &mut Transform,
        ),
        Changed<MirroredBody>,
    >,
    mut poses: ResMut<MirroredPoses>,
    mut chain: Local<Vec<(DVec3, Quat)>>,
) {
    if q_bodies.is_empty() {
        return;
    }
    poses.posed = 0;
    poses.failure = None;
    let frame = match &frame.0 {
        Ok(Some(frame)) => *frame,
        Ok(None) => {
            poses.failure = Some("the snapshot names no active physics frame".into());
            return;
        }
        Err(error) => {
            poses.failure = Some(error.clone());
            return;
        }
    };
    for (entity, body, cell, mut transform) in &mut q_bodies {
        let pose = lunco_spatial::coords::solved_body_local_pose(
            entity,
            body.position,
            body.rotation,
            cell,
            frame,
            |parent| {
                q_mirrored
                    .get(parent)
                    .ok()
                    .map(|parent| (parent.position, parent.rotation))
            },
            &q_parents,
            &q_grids,
            &q_plain,
            &mut chain,
        );
        match pose {
            Ok((translation, rotation)) => {
                if transform.translation != translation || transform.rotation != rotation {
                    transform.translation = translation;
                    transform.rotation = rotation;
                }
                poses.posed += 1;
            }
            Err(error) => {
                poses
                    .failure
                    .get_or_insert_with(|| format!("{entity}: {error}"));
            }
        }
    }
}

/// Compose every mirrored body's stored grid pose in the mirrored frame and
/// return the largest distance from its mirrored position, with the pose
/// pass's failure or the first body whose pose does not compose.
fn pose_check(world: &mut World) -> (Option<f64>, Option<String>) {
    use bevy::ecs::system::SystemState;
    use big_space::prelude::{CellCoord, Grid};
    let frame = match &world.resource::<MirroredFrame>().0 {
        Ok(Some(frame)) => *frame,
        _ => return (None, world.resource::<MirroredPoses>().failure.clone()),
    };
    let mut failure = world.resource::<MirroredPoses>().failure.clone();
    let mut state: SystemState<(
        Query<&ChildOf>,
        Query<&Grid>,
        Query<(Option<&CellCoord>, &Transform)>,
        Query<(Entity, &MirroredBody)>,
    )> = SystemState::new(world);
    let (q_parents, q_grids, q_spatial, q_bodies) =
        state.get(world).expect("read-only queries always validate");
    let mut largest: Option<f64> = None;
    for (entity, body) in &q_bodies {
        match lunco_spatial::coords::pose_in_grid(entity, frame, &q_parents, &q_grids, &q_spatial) {
            Some((position, _)) => {
                let error = position.distance(body.position);
                largest = Some(largest.map_or(error, |largest| largest.max(error)));
            }
            None => {
                failure.get_or_insert_with(|| {
                    format!("{entity} has no composed pose in the mirrored frame {frame}")
                });
            }
        }
    }
    (largest, failure)
}

/// The scene a committed generation hands to the presentation World.
struct SceneHandover {
    stage: UsdStageAsset,
    root_prim: String,
    label: String,
}

enum FeedMessage {
    /// A committed generation: its primary scene, none when it cleared the
    /// scene, or why it cannot be handed over.
    Scene {
        generation: u64,
        scene: Result<Option<SceneHandover>, String>,
    },
    /// Simulation identities of prims of the generation's stage.
    Identities {
        generation: u64,
        rows: Vec<(String, GlobalEntityId)>,
    },
    RenderQuality {
        profiles: RenderingQualityProfiles,
        settings: RenderingQualitySettings,
    },
    /// Hold presentation updates for this long. Hosts and scene tests use it
    /// to show that the simulation does not wait for presentation.
    Stall(Duration),
}

type SnapshotSlot = Arc<Mutex<Option<Arc<SimSnapshot>>>>;
type StatusSlot = Arc<Mutex<Option<PresentationWorldStatus>>>;

/// Create the simulation end and the presentation end of one boundary.
pub fn presentation_channel() -> (PresentationFeed, PresentationLink) {
    let (sender, receiver) = mpsc::channel();
    let snapshot = SnapshotSlot::default();
    let status = StatusSlot::default();
    (
        PresentationFeed {
            sender,
            snapshot: Arc::clone(&snapshot),
            status: Arc::clone(&status),
            followed: None,
            snapshot_tick: None,
            quality: None,
            closed: false,
        },
        PresentationLink {
            receiver,
            snapshot,
            status,
        },
    )
}

/// The simulation end of the boundary.
#[derive(Resource)]
pub struct PresentationFeed {
    sender: Sender<FeedMessage>,
    snapshot: SnapshotSlot,
    status: StatusSlot,
    /// Offered generation and the simulation stage it mounted.
    followed: Option<(u64, Option<AssetId<UsdStageAsset>>)>,
    snapshot_tick: Option<u64>,
    quality: Option<(Option<u64>, RenderingQualitySettings)>,
    closed: bool,
}

impl PresentationFeed {
    /// The latest status the presentation World reported.
    pub fn status(&self) -> Option<PresentationWorldStatus> {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Ask the presentation World to hold its updates for `duration`.
    pub fn stall(&mut self, duration: Duration) -> Result<(), String> {
        if self.closed {
            return Err("the presentation World has closed its end of the feed".into());
        }
        self.send(FeedMessage::Stall(duration));
        Ok(())
    }

    fn send(&mut self, message: FeedMessage) {
        if self.closed {
            return;
        }
        if self.sender.send(message).is_err() {
            self.closed = true;
            warn!("[presentation] the presentation World closed its end of the feed");
        }
    }
}

/// Install the simulation end of the boundary.
pub fn install_presentation_feed(app: &mut App, feed: PresentationFeed) {
    app.insert_resource(feed).add_systems(
        Last,
        (publish_presentation_feed, publish_presentation_identities).chain(),
    );
}

fn publish_presentation_feed(world: &mut World) {
    let (committed, transition_active) = world
        .get_resource::<SceneTransitionCoordinator>()
        .map_or((None, false), |scenes| {
            (scenes.completed_generation(), scenes.active().is_some())
        });
    let offered = world
        .resource::<PresentationFeed>()
        .followed
        .map(|(generation, _)| generation);
    if !transition_active
        && let Some(generation) = committed
        && Some(generation) != offered
    {
        let scene = scene_handover(world);
        let stage = scene
            .as_ref()
            .ok()
            .and_then(|scene| scene.as_ref().map(|(_, stage)| *stage));
        let rows = stage.map(|stage| stage_identities(world, stage));
        let mut feed = world.resource_mut::<PresentationFeed>();
        feed.followed = Some((generation, stage));
        feed.send(FeedMessage::Scene {
            generation,
            scene: scene.map(|scene| scene.map(|(handover, _)| handover)),
        });
        if let Some(rows) = rows {
            feed.send(FeedMessage::Identities { generation, rows });
        }
    }

    let quality = world
        .get_resource::<RenderingQualityProfiles>()
        .zip(world.get_resource::<RenderingQualitySettings>())
        .map(|(profiles, settings)| (profiles.clone(), *settings));
    if let Some((profiles, settings)) = quality {
        let key = (profiles.generation(), settings);
        let mut feed = world.resource_mut::<PresentationFeed>();
        if feed.quality != Some(key) {
            feed.quality = Some(key);
            feed.send(FeedMessage::RenderQuality { profiles, settings });
        }
    }

    let latest = world
        .get_resource::<SimSnapshots>()
        .and_then(SimSnapshots::latest)
        .cloned();
    let mut feed = world.resource_mut::<PresentationFeed>();
    if let Some(snapshot) = latest
        && Some(snapshot.tick) != feed.snapshot_tick
    {
        feed.snapshot_tick = Some(snapshot.tick);
        *feed.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = Some(snapshot);
    }
}

/// Identities assigned or upgraded after the commit, for the followed stage.
fn publish_presentation_identities(
    mut feed: ResMut<PresentationFeed>,
    changed: Query<(&GlobalEntityId, &UsdPrimPath), Changed<GlobalEntityId>>,
) {
    let Some((generation, Some(stage))) = feed.followed else {
        return;
    };
    let rows: Vec<(String, GlobalEntityId)> = changed
        .iter()
        .filter(|(_, prim)| prim.stage_handle.id() == stage)
        .map(|(id, prim)| (prim.path.clone(), *id))
        .collect();
    if !rows.is_empty() {
        feed.send(FeedMessage::Identities { generation, rows });
    }
}

/// The simulation's primary scene, or none when the committed generation
/// cleared the scene.
#[allow(clippy::type_complexity)]
fn scene_handover(
    world: &World,
) -> Result<Option<(SceneHandover, AssetId<UsdStageAsset>)>, String> {
    let Some(root) = world
        .get_resource::<SceneMountState>()
        .and_then(SceneMountState::active_root)
    else {
        return Ok(None);
    };
    let Some(prim) = world.get::<UsdPrimPath>(root) else {
        return Err(format!("simulation scene root {root} has no USD prim path"));
    };
    let stage = prim.stage_handle.id();
    let asset = world
        .resource::<Assets<UsdStageAsset>>()
        .get(stage)
        .cloned()
        .ok_or_else(|| format!("simulation scene stage {stage:?} is not loaded"))?;
    if asset.recipe.is_none() {
        return Err(format!(
            "simulation scene stage {stage:?} has no layer recipe; an externally composed stage cannot be opened twice"
        ));
    }
    let label = world.resource::<AssetServer>().get_path(stage).map_or_else(
        || format!("memory-stage:{stage:?}"),
        |path| path.to_string(),
    );
    Ok(Some((
        SceneHandover {
            stage: asset,
            root_prim: prim.path.clone(),
            label,
        },
        stage,
    )))
}

fn stage_identities(
    world: &mut World,
    stage: AssetId<UsdStageAsset>,
) -> Vec<(String, GlobalEntityId)> {
    let mut prims = world.query::<(&GlobalEntityId, &UsdPrimPath)>();
    prims
        .iter(world)
        .filter(|(_, prim)| prim.stage_handle.id() == stage)
        .map(|(id, prim)| (prim.path.clone(), *id))
        .collect()
}

/// The presentation end of the boundary.
pub struct PresentationLink {
    receiver: Receiver<FeedMessage>,
    snapshot: SnapshotSlot,
    status: StatusSlot,
}

struct FollowedScene {
    generation: u64,
    root: Option<Entity>,
    stage: Option<Handle<UsdStageAsset>>,
}

/// Whether the simulation end of the boundary is still open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentationStep {
    /// The presentation World updated.
    Updated,
    /// The simulation dropped its end of the feed.
    Closed,
}

/// The presentation `App` and what it has taken from the feed.
pub struct PresentationWorld {
    app: App,
    link: PresentationLink,
    offered: Option<u64>,
    followed: Option<FollowedScene>,
    follow_error: Option<String>,
    /// Simulation identity of each prim path of the followed stage that is not
    /// bound to a presentation entity yet.
    pending: HashMap<String, GlobalEntityId>,
    snapshot_tick: Option<u64>,
    snapshot_bodies: usize,
    mirrored_bodies: usize,
    unmatched_bodies: usize,
    updates: u64,
    stall: Option<Duration>,
    stalls_completed: u64,
}

impl PresentationWorld {
    /// Build the presentation World on the thread that will step it. The
    /// process host owns the logger and the task pools, so build the
    /// simulation `App` first. Each presentation update advances its clock by
    /// `update_duration`.
    pub fn new(link: PresentationLink, update_duration: Duration) -> std::io::Result<Self> {
        let mut app = lunco_luncosim_core::build_secondary_core_app()?;
        lunco_luncosim_simulation::add_big_space_plugins(&mut app);
        app.add_plugins(lunco_usd_bevy::UsdProjectionPlugin);
        app.init_resource::<MirroredFrame>()
            .init_resource::<MirroredPoses>()
            .add_systems(
                Update,
                pose_mirrored_bodies.after(lunco_usd_bevy_scene::UsdPrimProjectionSet),
            );
        app.init_resource::<SceneMountState>();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            update_duration,
        ));
        app.finish();
        app.cleanup();
        Ok(Self {
            app,
            link,
            offered: None,
            followed: None,
            follow_error: None,
            pending: HashMap::new(),
            snapshot_tick: None,
            snapshot_bodies: 0,
            mirrored_bodies: 0,
            unmatched_bodies: 0,
            updates: 0,
            stall: None,
            stalls_completed: 0,
        })
    }

    /// The presentation `App`.
    pub fn app(&self) -> &App {
        &self.app
    }

    /// Take everything the feed published, update the presentation `App` and
    /// report the status. A requested stall is returned by
    /// [`Self::take_stall`] for the caller to serve.
    pub fn step(&mut self) -> PresentationStep {
        loop {
            match self.link.receiver.try_recv() {
                Ok(message) => self.receive(message),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return PresentationStep::Closed,
            }
        }
        self.bind_identities();
        self.mirror_snapshot();
        self.app.update();
        self.updates += 1;
        self.report();
        PresentationStep::Updated
    }

    /// The stall the feed requested, if any. The status reports the stall
    /// until [`Self::end_stall`].
    pub fn take_stall(&mut self) -> Option<Duration> {
        let stall = self.stall.take()?;
        self.report_with(true);
        Some(stall)
    }

    /// Record that a stall from [`Self::take_stall`] has ended.
    pub fn end_stall(&mut self) {
        self.stalls_completed += 1;
        self.report();
    }

    fn receive(&mut self, message: FeedMessage) {
        match message {
            FeedMessage::Scene { generation, scene } => {
                self.retire_scene();
                self.offered = Some(generation);
                self.mount_scene(generation, scene);
            }
            FeedMessage::Identities { generation, rows } => {
                if self.followed.as_ref().map(|scene| scene.generation) == Some(generation) {
                    self.pending.extend(rows);
                }
            }
            FeedMessage::RenderQuality { profiles, settings } => {
                let world = self.app.world_mut();
                world.insert_resource(profiles);
                world.insert_resource(settings);
            }
            FeedMessage::Stall(duration) => self.stall = Some(duration),
        }
    }

    fn retire_scene(&mut self) {
        let Some(scene) = self.followed.take() else {
            return;
        };
        let world = self.app.world_mut();
        world.resource_mut::<SceneMountState>().begin_replacement();
        lunco_core::run_scene_teardown_with_entities(world, scene.root);
        if let Some(stage) = scene.stage {
            world.non_send_mut::<CanonicalStages>().retire(stage.id());
            world
                .resource_mut::<Assets<UsdStageAsset>>()
                .remove(stage.id());
        }
        self.pending.clear();
        self.follow_error = None;
        self.snapshot_tick = None;
        self.snapshot_bodies = 0;
        self.mirrored_bodies = 0;
        self.unmatched_bodies = 0;
    }

    fn mount_scene(&mut self, generation: u64, scene: Result<Option<SceneHandover>, String>) {
        let mut followed = FollowedScene {
            generation,
            root: None,
            stage: None,
        };
        let mounted = scene.and_then(|scene| match scene {
            Some(scene) => self.mount(scene, &mut followed),
            None => Ok(()),
        });
        if let Err(error) = mounted {
            warn!("[presentation] cannot follow scene generation {generation}: {error}");
            self.follow_error = Some(error);
        }
        self.followed = Some(followed);
    }

    fn mount(&mut self, scene: SceneHandover, followed: &mut FollowedScene) -> Result<(), String> {
        let recipe = scene
            .stage
            .recipe
            .clone()
            .ok_or_else(|| "the handed-over stage has no layer recipe".to_string())?;
        let canonical = CanonicalStage::from_recipe(&recipe)
            .map_err(|error| format!("cannot open the presentation stage: {error}"))?;
        let world = self.app.world_mut();
        let stage = world
            .resource_mut::<Assets<UsdStageAsset>>()
            .add(scene.stage);
        world
            .non_send_mut::<CanonicalStages>()
            .insert(stage.id(), canonical);
        followed.stage = Some(stage.clone());
        let root = lunco_usd_bevy_runtime_core::scene::spawn_scene_root_with_stage(
            world,
            &scene.label,
            &scene.root_prim,
            stage.clone(),
        )
        .ok_or_else(|| {
            format!(
                "presentation scene root for `{}` was not mounted",
                scene.label
            )
        })?;
        world
            .resource_mut::<SceneMountState>()
            .register_root(root, true);
        // The handed-over stage arrives complete: the simulation's asset
        // server already loaded its layers and projection plan. Announce it
        // the way the asset server announces a loaded stage, so the
        // projection admits the mounted root's descendants.
        world.write_message(bevy::asset::AssetEvent::LoadedWithDependencies { id: stage.id() });
        followed.root = Some(root);
        Ok(())
    }

    /// Give each projected presentation prim the identity the simulation
    /// assigned to the same prim path.
    fn bind_identities(&mut self) {
        let Some(stage) = self
            .followed
            .as_ref()
            .and_then(|scene| scene.stage.as_ref())
            .map(Handle::id)
        else {
            return;
        };
        if self.pending.is_empty() {
            return;
        }
        let world = self.app.world_mut();
        let mut prims = world.query::<(Entity, &UsdPrimPath)>();
        let bound: Vec<(Entity, GlobalEntityId)> = prims
            .iter(world)
            .filter(|(_, prim)| prim.stage_handle.id() == stage)
            .filter_map(|(entity, prim)| self.pending.remove(&prim.path).map(|id| (entity, id)))
            .collect();
        for (entity, id) in bound {
            world.entity_mut(entity).insert(id);
        }
    }

    /// Apply the latest snapshot of the followed generation.
    fn mirror_snapshot(&mut self) {
        let Some(snapshot) = self
            .link
            .snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        else {
            return;
        };
        let followed = self.followed.as_ref().map(|scene| scene.generation);
        if snapshot.scene_generation != followed || Some(snapshot.tick) == self.snapshot_tick {
            return;
        }
        self.apply(&snapshot);
    }

    fn apply(&mut self, snapshot: &SimSnapshot) {
        let world = self.app.world_mut();
        let mut entities = world.query::<(Entity, &GlobalEntityId)>();
        let by_id: HashMap<GlobalEntityId, Entity> = entities
            .iter(world)
            .map(|(entity, id)| (*id, entity))
            .collect();
        let mut mirrored = 0;
        for body in snapshot.bodies() {
            let Some(&entity) = by_id.get(&body.id) else {
                continue;
            };
            world.entity_mut(entity).insert(MirroredBody {
                tick: snapshot.tick,
                position: body.position,
                rotation: body.rotation,
                linear_velocity: body.linear_velocity,
                angular_velocity: body.angular_velocity,
            });
            mirrored += 1;
        }
        let frame = match snapshot.physics_frame {
            SnapshotFrame::None => Ok(None),
            SnapshotFrame::WorldGrid => {
                let mut grids = world.query_filtered::<Entity, With<lunco_spatial::WorldGrid>>();
                grids.single(world).map(Some).map_err(|error| {
                    format!("the presentation World has no single WorldGrid: {error}")
                })
            }
            SnapshotFrame::Identified(id) => by_id.get(&id).copied().map(Some).ok_or_else(|| {
                format!("the simulation physics frame {id:?} has no presentation entity")
            }),
            SnapshotFrame::Unidentified => {
                Err("the simulation physics frame has no stable identity".to_owned())
            }
        };
        world.insert_resource(MirroredFrame(frame));
        self.snapshot_tick = Some(snapshot.tick);
        self.snapshot_bodies = snapshot.bodies().len();
        self.mirrored_bodies = mirrored;
        self.unmatched_bodies = self.snapshot_bodies - mirrored;
    }

    fn report(&mut self) {
        self.report_with(false);
    }

    fn report_with(&mut self, stalled: bool) {
        let stage = self
            .followed
            .as_ref()
            .and_then(|scene| scene.stage.as_ref())
            .map(Handle::id);
        let world = self.app.world_mut();
        let scene_roots = world
            .query_filtered::<(), With<UsdSceneRoot>>()
            .iter(world)
            .count();
        let mut prims = world.query::<(&UsdPrimPath, Has<GlobalEntityId>)>();
        let (projected_prims, identities_bound) = prims
            .iter(world)
            .filter(|(prim, _)| Some(prim.stage_handle.id()) == stage)
            .fold((0, 0), |(projected, bound), (_, has_id)| {
                (projected + 1, bound + usize::from(has_id))
            });
        let (pose_error_m, pose_failure) = pose_check(world);
        let posed_bodies = world.resource::<MirroredPoses>().posed;
        let status = PresentationWorldStatus {
            updates: self.updates,
            offered_generation: self.offered,
            followed_generation: self.followed.as_ref().map(|scene| scene.generation),
            follow_error: self.follow_error.clone(),
            scene_roots,
            projected_prims,
            identities_bound,
            identities_pending: self.pending.len(),
            snapshot_tick: self.snapshot_tick,
            snapshot_bodies: self.snapshot_bodies,
            mirrored_bodies: self.mirrored_bodies,
            unmatched_bodies: self.unmatched_bodies,
            stalled,
            stalls_completed: self.stalls_completed,
            posed_bodies,
            pose_error_m,
            pose_failure,
        };
        *self
            .link
            .status
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(status);
    }
}

/// A [`PresentationWorld`] stepped on its own thread at a fixed wall-clock
/// cadence. Dropping it stops and joins the thread.
pub struct PresentationThread {
    stop: Option<Sender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl PresentationThread {
    /// Build the presentation World on a new thread and step it once per
    /// `update_duration` of wall-clock time until the feed closes or the
    /// handle drops. Returns once the World is built.
    pub fn spawn(link: PresentationLink, update_duration: Duration) -> std::io::Result<Self> {
        let (stop, stopped) = mpsc::channel::<()>();
        let (built, startup) = mpsc::channel::<std::io::Result<()>>();
        let handle = std::thread::Builder::new()
            .name("lunco-presentation".into())
            .spawn(move || {
                let mut world = match PresentationWorld::new(link, update_duration) {
                    Ok(world) => {
                        let _ = built.send(Ok(()));
                        world
                    }
                    Err(error) => {
                        let _ = built.send(Err(error));
                        return;
                    }
                };
                // The receive timeout is the pacing wait; a message or a
                // dropped handle ends the thread.
                let wait = |duration: Duration| {
                    matches!(
                        stopped.recv_timeout(duration),
                        Err(RecvTimeoutError::Timeout)
                    )
                };
                loop {
                    let started = Instant::now();
                    if world.step() == PresentationStep::Closed {
                        return;
                    }
                    if let Some(stall) = world.take_stall() {
                        if !wait(stall) {
                            return;
                        }
                        world.end_stall();
                    }
                    if !wait(update_duration.saturating_sub(started.elapsed())) {
                        return;
                    }
                }
            })?;
        startup.recv().map_err(|_| {
            std::io::Error::other("the presentation thread exited during startup")
        })??;
        Ok(Self {
            stop: Some(stop),
            handle: Some(handle),
        })
    }
}

impl Drop for PresentationThread {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
        {
            error!("[presentation] the presentation thread panicked");
        }
    }
}
