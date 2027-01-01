//! A presentation World fed by the simulation World across a lock-free
//! boundary.
//!
//! [`presentation_channel`] creates the two ends of the boundary. The
//! simulation `App` installs the [`PresentationFeed`] end with
//! [`install_presentation_feed`]; its `Last` systems publish the committed
//! scene, the simulation identities of that scene's prims, the render-quality
//! catalog and the latest [`SimSnapshot`]. [`PresentationPlugin`] installs the
//! other end into a second `App`, which never reads the simulation `World`:
//! [`PresentationWorld`] steps such an `App` on another thread
//! ([`PresentationThread`]) or in turn on the same thread
//! ([`PresentationWorld::step`]), and a windowed host runs it as its own
//! `App`. Nothing flows back except [`PresentationWorldStatus`], which the
//! feed serves to simulation readers.
//!
//! - Transport. Neither side waits on the other. Snapshots and status travel
//!   through bounded `crossbeam_queue::ArrayQueue` rings: the writer
//!   `force_push`es (a full ring drops its oldest entry) and the reader drains
//!   to the newest. Snapshots cross as `Arc`s, so no body row is copied.
//!   Ordered messages use an unbounded `crossbeam_channel`. No lock is taken.
//! - Scene. A committed generation outside a scene transition hands over a
//!   clone of the admitted [`UsdStageAsset`]. The presentation World opens its
//!   own canonical stage from the same layer recipe. The forwarded start edge
//!   of a simulation scene transition retires the mount through the shared
//!   scene teardown, as does a newer generation offered over a live mount.
//! - Events. [`forward_event_to_presentation`] sends a clone of each chosen
//!   simulation event on the ordered channel with the update that triggered
//!   it, after that update's mirrored resources and documents; the
//!   presentation World triggers it in feed order.
//! - Identity. The presentation World never mints a `GlobalEntityId`. The feed
//!   sends the simulation's id of each prim of the followed stage, and of each
//!   entity both Worlds build from the same content without a prim (its
//!   `Provenance::Content`, such as a celestial body's ephemeris id). The
//!   presentation World binds it to its own entity with the same prim path or
//!   content provenance.
//! - State. Received snapshots wait in tick order. A snapshot is accepted
//!   only when its scene generation is the followed one; every matching
//!   entity receives a [`MirroredBody`] and its `Transform` is posed from the
//!   f64 state.
//! - Easing. `bevy_transform_interpolation` eases presented poses between two
//!   accepted snapshots. The presentation World's fixed clock steps at the
//!   simulation's tick interval and takes the next waiting snapshot on each
//!   fixed step; the plugin's overstep fraction places each presented pose
//!   between them. The fixed clock follows the measured arrival rate of
//!   simulated time and keeps a small queue waiting, sized to the longest
//!   recent stretch without a new tick, so uneven arrival between the two threads neither repeats
//!   nor skips a tick. While a
//!   recording holds the simulation clock, the World presents the latest
//!   snapshot exactly on every update instead, at its completed tick.
//! - Order. The simulation pushes each tick's snapshot in `FixedLast` and
//!   sends ordered messages in `Last`; the presentation World applies the
//!   ordered messages of each completed update together, before the snapshot
//!   ring. A tick of a scene generation not yet
//!   followed is skipped, never presented on the previous scene.

use bevy::platform::time::Instant;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use crossbeam_queue::ArrayQueue;

use bevy::asset::{AssetId, AssetServer, Assets, Handle};
use bevy::ecs::change_detection::Tick;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use bevy_transform_interpolation::prelude::{TransformInterpolation, TransformInterpolationPlugin};
use bevy_transform_interpolation::{
    RotationEasingState, ScaleEasingState, TransformEasingSystems, TranslationEasingState,
};
use big_space::prelude::{CellCoord, Grid};
use lunco_core::SceneResource as _;
use lunco_core::{
    ComponentChanges, ComponentChangesAppExt, GlobalEntityId, Provenance, SceneMountState,
    SceneTransitionCoordinator,
};
use lunco_mobility::support_contacts::WheelSupportContacts;
use lunco_physics::snapshot::{
    ActiveSnapshotFrame, SimSnapshot, SimSnapshotSet, SimSnapshots, SnapshotFrame,
};
use lunco_render::{RenderingQualityProfiles, RenderingQualitySettings};
use lunco_spatial::ActivePhysicsFrame;
use lunco_status_core::status_bus::{StatusBus, StatusLevel, USD_PROJECTION_SOURCE};
use lunco_usd_bevy_runtime_core::{StageEditLog, StageEdits};
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneRoot};
use lunco_usd_bevy_stage::UsdStageAsset;
use lunco_usd_bevy_stage::canonical::{
    CanonicalStage, CanonicalStageRecipeSnapshot, CanonicalStages,
};

mod held_rows;
mod live_poses;
mod modelica_rows;
mod ports;
mod window_reports;
pub use live_poses::{LivePose, forward_live_pose_to_presentation};
pub use modelica_rows::mirror_modelica_rows_to_presentation;
pub use ports::mirror_ports_to_presentation;
use window_reports::mirror_requested_data;
pub use window_reports::{InterfaceDrawn, SceneFrameWait, receive_window_reports};
mod query_colliders;
pub use query_colliders::mirror_query_colliders_to_presentation;
mod query_joints;
pub use query_joints::mirror_query_joints_to_presentation;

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
    /// The presentation World's fixed-step overstep fraction after its latest
    /// update, in `[0, 1]`: how far presented poses have eased from the
    /// previous mirrored step to the latest.
    pub ease_alpha: Option<f64>,
    /// Mirrored bodies that ease between the poses of two steps.
    pub eased_bodies: usize,
    /// Mirrored bodies that did not move in the latest step.
    pub resting_bodies: usize,
    /// Presentation updates and fixed steps that waited for a tick that had
    /// not arrived, holding the latest presented pose.
    pub underruns: u64,
    /// Received ticks discarded unpresented as a backlog.
    pub dropped_ticks: u64,
    /// Received ticks waiting to be presented.
    pub waiting_ticks: usize,
    /// Measured simulated seconds received per real second.
    pub arrival_rate: Option<f64>,
    /// Recent peak real time between updates that received ticks, seconds,
    /// that sizes the waiting queue.
    pub arrival_gap_secs: f64,
    /// Recent peak frame time of this World, seconds, that sizes the waiting
    /// queue.
    pub frame_peak_secs: f64,
    /// Simulation edit ops replayed on the presentation stage.
    pub stage_ops_applied: u64,
    /// Simulation stage replacements the presentation stage took.
    pub stage_replacements: u64,
    /// Why the latest stage edit could not be mirrored.
    pub stage_error: Option<String>,
    /// Simulation scene transitions that started, as forwarded to the
    /// presentation World.
    pub transitions_started: u64,
    /// Simulation scene transitions that completed.
    pub transitions_completed: u64,
    /// Simulation scene transitions that failed.
    pub transitions_failed: u64,
    /// Mounts the presentation World retired when a simulation transition
    /// started tearing down the scene they showed.
    pub mounts_retired_at_transition: u64,
    /// The latest simulation lifecycle edge.
    pub simulation_lifecycle: Option<lunco_time::SimulationLifecycleTransition>,
    /// Simulation signals whose samples this World demands.
    pub signals_demanded: usize,
    /// The transport rate this World presents, mirrored from the simulation.
    pub transport_rate: Option<f64>,
    /// Whether this World presents the simulation as paused.
    pub transport_paused: bool,
    /// Simulated seconds this World presented per wall second over the last
    /// measured second, while the transport runs.
    pub presented_rate: Option<f64>,
}

/// Simulation edges the presentation World observed from the feed.
#[derive(Resource, Default)]
struct SimulationEdges {
    started: u64,
    completed: u64,
    failed: u64,
    lifecycle: Option<lunco_time::SimulationLifecycleTransition>,
    /// A transition started: the followed mount shows a scene the simulation
    /// is tearing down.
    retire_mount: bool,
}

fn observe_transition_started(
    _: On<lunco_core::SceneTransitionStarted>,
    mut edges: ResMut<SimulationEdges>,
) {
    edges.started += 1;
    edges.retire_mount = true;
}

fn observe_transition_completed(
    _: On<lunco_core::SceneTransitionCompleted>,
    mut edges: ResMut<SimulationEdges>,
) {
    edges.completed += 1;
}

fn observe_transition_failed(
    _: On<lunco_core::SceneTransitionFailed>,
    mut edges: ResMut<SimulationEdges>,
) {
    edges.failed += 1;
}

fn observe_simulation_lifecycle(
    event: On<lunco_time::SimulationLifecycleChanged>,
    mut edges: ResMut<SimulationEdges>,
) {
    edges.lifecycle = Some(event.event().transition);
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
    /// Simulation identities of the generation's prims and content entities.
    Identities {
        generation: u64,
        rows: Vec<(IdentityKey, GlobalEntityId)>,
    },
    /// Document edit ops the simulation applied incrementally to the
    /// generation's stage, in order, with the reference layers it admitted
    /// for them.
    StageOps { generation: u64, edits: StageEdits },
    /// The simulation's live stage for the generation, captured after an edit
    /// the presentation World cannot replay.
    StageReplaced {
        generation: u64,
        snapshot: Result<CanonicalStageRecipeSnapshot, String>,
    },
    /// A simulation edge or mirrored resource, applied to the presentation
    /// World in feed order.
    Apply(FeedApply),
    /// Everything the feed carries for ticks up to this one has been sent.
    TicksComplete(u64),
    /// Every message of one simulation update has been sent. The presentation
    /// World applies them together, so a frame between two messages never sees
    /// a Twin that is still open without the documents that closed with it.
    UpdateComplete,
}

/// A clone of simulation data that applies it to the receiving World.
struct FeedApply(Box<dyn FnOnce(&mut World) + Send + Sync>);

/// Send every `E` the simulation World triggers to the presentation World,
/// which triggers it in feed order. Events are published with the update
/// that triggered them, after its mirrored resources and documents, so a
/// window observer reads the state the event belongs to.
/// [`install_presentation_feed`] forwards the scene-transition and simulation
/// lifecycle edges; a host adds the events its window consumers observe.
/// Call it after [`install_presentation_feed`].
pub fn forward_event_to_presentation<E>(app: &mut App)
where
    E: Event + Clone,
    for<'a> E::Trigger<'a>: Default,
{
    app.add_observer(|event: On<E>, mut feed: ResMut<PresentationFeed>| {
        let event = event.event().clone();
        feed.events
            .push(FeedApply(Box::new(move |world: &mut World| {
                world.trigger(event)
            })));
    });
}

/// Send every `E` the simulation World triggers to the presentation World as
/// the World-portable projection `P`, for an event that names entities.
/// `project` reads the event in the simulation World and translates its
/// entities to [`GlobalEntityId`]s; it returns `None` for an occurrence the
/// presentation does not show. `apply` realizes `P` in the presentation World
/// in feed order, after the mirrored state of the same update. Call it after
/// [`install_presentation_feed`].
pub fn forward_event_projection_to_presentation<E, P>(
    app: &mut App,
    project: fn(&E, &World) -> Option<P>,
    apply: fn(&mut World, P),
) where
    E: Event,
    P: Send + Sync + 'static,
{
    app.add_observer(
        move |event: On<E>, mut world: bevy::ecs::world::DeferredWorld| {
            let Some(projection) = project(event.event(), &world) else {
                return;
            };
            world
                .resource_mut::<PresentationFeed>()
                .events
                .push(FeedApply(Box::new(move |world: &mut World| {
                    apply(world, projection)
                })));
        },
    );
}

/// Append each status event the simulation records to the window's status
/// history, and retire that history when the simulation retires its own for a
/// scene change. The history is what `ReadRecentEvents` and the workbench read. USD projection
/// entries stay behind: the window projects its own stage and records them.
/// Requires `StatusBusPlugin` in both Worlds. Call it after
/// [`install_presentation_feed`].
pub fn mirror_status_history_to_presentation(app: &mut App) {
    app.add_systems(Last, send_status_history.before(publish_presentation_feed));
}

fn send_status_history(
    bus: Res<StatusBus>,
    mut sent_total: Local<u64>,
    mut sent_clears: Local<u64>,
    mut feed: ResMut<PresentationFeed>,
) {
    let total = bus.history_total();
    let fresh = usize::try_from(total.saturating_sub(*sent_total)).unwrap_or(usize::MAX);
    *sent_total = total;
    let cleared = std::mem::replace(&mut *sent_clears, bus.scene_clears()) != *sent_clears;
    if fresh == 0 && !cleared {
        return;
    }
    let events: Vec<(&'static str, StatusLevel, String)> = bus
        .history()
        .skip(bus.history().len().saturating_sub(fresh))
        .filter(|event| {
            event.source != USD_PROJECTION_SOURCE && event.level != StatusLevel::Progress
        })
        .map(|event| (event.source, event.level, event.message.clone()))
        .collect();
    if events.is_empty() && !cleared {
        return;
    }
    // Queued with the forwarded events, so a scene teardown that clears the
    // window's history stays ahead of the entries recorded after it.
    feed.events
        .push(FeedApply(Box::new(move |world: &mut World| {
            if let Some(mut bus) = world.get_resource_mut::<StatusBus>() {
                // The simulation retired what it had recorded before these.
                if cleared {
                    bus.clear_scene();
                }
                for (source, level, message) in events {
                    bus.push(source, level, message);
                }
            }
        })));
}

/// Send every `M` the simulation World writes to the presentation World,
/// which writes it in feed order, with the update that wrote it and after
/// its mirrored resources and documents. The presentation World registers
/// `M` itself, as its readers do. Call it after
/// [`install_presentation_feed`].
pub fn forward_message_to_presentation<M: Message + Clone>(app: &mut App) {
    app.add_systems(
        Last,
        send_forwarded_messages::<M>.before(publish_presentation_feed),
    );
}

fn send_forwarded_messages<M: Message + Clone>(
    mut messages: MessageReader<M>,
    mut feed: ResMut<PresentationFeed>,
) {
    for message in messages.read() {
        let message = message.clone();
        feed.events
            .push(FeedApply(Box::new(move |world: &mut World| {
                world.write_message(message);
            })));
    }
}

/// Mirror the simulation's `R` into the presentation World: each change is
/// inserted there in feed order, and a removal removes it. `R` must be
/// World-portable, holding no `Entity`, asset handle or other World-local id.
pub fn mirror_resource_to_presentation<R: Resource + Clone>(app: &mut App) {
    app.add_systems(
        Last,
        send_mirrored_resource::<R>.before(publish_presentation_feed),
    );
}

fn send_mirrored_resource<R: Resource + Clone>(
    resource: Option<Res<R>>,
    mut present: Local<bool>,
    mut feed: ResMut<PresentationFeed>,
) {
    let apply: Box<dyn FnOnce(&mut World) + Send + Sync> = match resource {
        Some(resource) if resource.is_changed() || !*present => {
            *present = true;
            let resource = resource.clone();
            Box::new(move |world: &mut World| world.insert_resource(resource))
        }
        None if *present => {
            *present = false;
            Box::new(|world: &mut World| {
                world.remove_resource::<R>();
            })
        }
        _ => return,
    };
    feed.send(FeedMessage::Apply(FeedApply(apply)));
}

/// Mirror the simulation's `WorkspaceResource` into the presentation World,
/// in feed order. The simulation owns the Twins, the documents and their
/// runtime owners. The window keeps its own `active_document`, which follows
/// its focused tab, and its own `active_perspective`, which follows its
/// layout. Recents are mirrored as they are: the simulation loads and
/// persists them, and the window only shows them.
pub fn mirror_workspace_to_presentation(app: &mut App) {
    app.add_systems(
        Last,
        send_mirrored_workspace.before(publish_presentation_feed),
    );
}

fn send_mirrored_workspace(
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut feed: ResMut<PresentationFeed>,
) {
    let Some(workspace) = workspace else {
        return;
    };
    if !workspace.is_changed() {
        return;
    }
    let mut replica = workspace.0.clone();
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| {
            if let Some(window) = world.get_resource::<lunco_workspace::WorkspaceResource>() {
                replica.active_document = window.active_document;
                replica.active_perspective = window.active_perspective.clone();
            }
            world.insert_resource(lunco_workspace::WorkspaceResource(replica));
        },
    ))));
}

/// Mirror the simulation's `DocumentRegistry<D>` into a read-only replica in
/// the presentation World, in feed order. On each registry revision the
/// simulation sends every document whose generation changed, or every
/// document when the revision moved without one (a save changes only the
/// saved state), and the ids it closed. A document clone shares its layers,
/// so a send copies no document content. Window panels read the replica and
/// edit through routed commands.
pub fn mirror_documents_to_presentation<D>(app: &mut App)
where
    D: lunco_doc::Document + Clone + Send + Sync + 'static,
    D::Op: lunco_twin_journal::OpPayload,
{
    app.add_systems(
        Last,
        send_mirrored_documents::<D>.before(publish_presentation_feed),
    );
}

/// The registry revision and document generations already sent.
struct SentDocuments {
    revision: Option<u64>,
    generations: HashMap<lunco_doc::DocumentId, u64>,
}

impl Default for SentDocuments {
    fn default() -> Self {
        Self {
            revision: None,
            generations: HashMap::new(),
        }
    }
}

fn send_mirrored_documents<D>(
    registry: Option<Res<lunco_doc_bevy::DocumentRegistry<D>>>,
    mut sent: Local<SentDocuments>,
    mut feed: ResMut<PresentationFeed>,
) where
    D: lunco_doc::Document + Clone + Send + Sync + 'static,
    D::Op: lunco_twin_journal::OpPayload,
{
    let Some(registry) = registry else {
        return;
    };
    if sent.revision == Some(registry.revision()) {
        return;
    }
    sent.revision = Some(registry.revision());
    // Each replica carries its owner's undo and redo depths.
    let replica = |host: &lunco_doc::DocumentHost<D>| {
        (
            host.document().clone(),
            host.undo_depth(),
            host.redo_depth(),
        )
    };
    let changed: Vec<(D, usize, usize)> = registry
        .docs()
        .filter(|(id, host)| sent.generations.get(id) != Some(&host.document().generation()))
        .map(|(_, host)| replica(host))
        .collect();
    let documents = if changed.is_empty() {
        registry.docs().map(|(_, host)| replica(host)).collect()
    } else {
        changed
    };
    let closed: Vec<lunco_doc::DocumentId> = sent
        .generations
        .keys()
        .filter(|id| !registry.contains(**id))
        .copied()
        .collect();
    for id in &closed {
        sent.generations.remove(id);
    }
    for (document, _, _) in &documents {
        sent.generations
            .insert(document.id(), document.generation());
    }
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| {
            let mut replica = world.get_resource_or_init::<lunco_doc_bevy::DocumentRegistry<D>>();
            for id in closed {
                replica.remove_document(id);
            }
            for (document, undo_depth, redo_depth) in documents {
                replica.mirror(document, undo_depth, redo_depth);
            }
        },
    ))));
}

/// Mirror a World-portable projection `P` of the simulation's component `C`
/// onto the presentation entity with the same [`GlobalEntityId`], in feed
/// order. `project` reads `C` and the rest of its entity. The simulation
/// sends a row when an identified entity's `C` changes to a new projection or
/// is removed. The presentation World applies a row with `apply` when the
/// identity is bound, and applies it again to each later entity that takes the
/// identity, because this World can build a prim again on its own. A component
/// that precedes its entity's identity is sent when the identity is assigned.
pub fn mirror_component_to_presentation<C, P>(
    app: &mut App,
    project: fn(&C, EntityRef) -> P,
    apply: fn(&mut EntityWorldMut, Option<P>),
) where
    C: Component,
    P: Clone + PartialEq + Send + Sync + 'static,
{
    let send = move |changed: Query<
        (Entity, &GlobalEntityId, &C, EntityRef),
        (
            Or<(Changed<C>, Changed<GlobalEntityId>)>,
            Without<bevy::ecs::resource::IsResource>,
        ),
    >,
                     mut removed: RemovedComponents<C>,
                     live: Query<()>,
                     mut sent: Local<HashMap<Entity, (GlobalEntityId, P)>>,
                     mut feed: ResMut<PresentationFeed>| {
        let mut rows = Vec::new();
        for entity in removed.read() {
            if let Some((id, _)) = sent.remove(&entity) {
                rows.push((id, MirroredRow::removed(live.contains(entity))));
            }
        }
        for (entity, id, component, entity_ref) in &changed {
            let value = project(component, entity_ref);
            if sent
                .get(&entity)
                .is_some_and(|(sent_id, sent_value)| sent_id == id && *sent_value == value)
            {
                continue;
            }
            sent.insert(entity, (*id, value.clone()));
            rows.push((*id, MirroredRow::Present(value)));
        }
        if rows.is_empty() {
            return;
        }
        feed.send(FeedMessage::Apply(FeedApply(Box::new(
            move |world: &mut World| apply_mirrored_rows(world, rows, apply),
        ))));
    };
    app.add_systems(Last, send.before(publish_presentation_feed));
}

/// Mirror the simulation's component `C` onto the presentation entity with
/// the same [`GlobalEntityId`] unchanged; see
/// [`mirror_component_to_presentation`].
pub fn mirror_component_copy_to_presentation<C>(app: &mut App)
where
    C: Component + Clone + PartialEq,
{
    fn copy<C: Clone>(component: &C, _: EntityRef) -> C {
        component.clone()
    }
    fn apply<C: Component>(entity: &mut EntityWorldMut, component: Option<C>) {
        match component {
            Some(component) => {
                entity.insert(component);
            }
            None => {
                entity.remove::<C>();
            }
        }
    }
    mirror_component_to_presentation(app, copy::<C>, apply::<C>);
}

/// One publication of the simulation's scalar recorders, keyed by the
/// simulation's registry slot. A recorder is described once, when it appears
/// or its owner, metadata or capacity changes. Samples cross only for the
/// slots the presentation World demands: a newly demanded slot is described
/// again with its whole history, which replaces what its replica held in one
/// step, and afterwards each publication carries its new samples. A replica
/// that is no longer demanded keeps the samples it has, so a plot shown again
/// draws its last curve until the history arrives.
struct MirroredSignalBatch {
    /// Slots whose recorder the simulation retired, applied first so a
    /// reused slot's new descriptor follows its removal.
    removed: Vec<usize>,
    /// Slots whose recorder stopped publishing but is kept, as while its model
    /// restarts: their replicas stay with their samples, inactive.
    deactivated: Vec<usize>,
    descriptors: Vec<MirroredSignalDescriptor>,
    /// New samples since the last publication, in recording order per slot.
    samples: Vec<(usize, lunco_signal::ScalarSample)>,
}

/// One recorder as the presentation World should hold it.
struct MirroredSignalDescriptor {
    slot: usize,
    /// The stable identity of the recorder's owner, `None` for a global signal.
    owner: Option<GlobalEntityId>,
    path: String,
    /// Changed metadata, when it changed.
    meta: Option<lunco_signal::SignalMeta>,
    capacity: usize,
    /// The replica's history restarts with `history`; otherwise `history`
    /// is empty and the recorder keeps its samples.
    reset: bool,
    history: Vec<lunco_signal::ScalarSample>,
}

/// What the simulation last sent for the recorder in one registry slot.
struct SentSignal {
    recorder: lunco_signal::ScalarRecorderId,
    signal: lunco_signal::SignalRef,
    /// Whether the recorder was publishing when it was last sent.
    active: bool,
    owner: Option<GlobalEntityId>,
    /// Time of the last sample sent; `None` while the slot is not demanded,
    /// so the next demand sends the whole history.
    last_time: Option<f64>,
    meta: Option<lunco_signal::SignalMeta>,
    capacity: usize,
    seen: bool,
}

/// The simulation registry slots whose samples the presentation World shows.
/// The window publishes the whole set when it changes; the newest set wins.
type SignalDemandCell = Arc<ArrayQueue<Arc<[usize]>>>;

fn signal_demand_cell() -> SignalDemandCell {
    Arc::new(ArrayQueue::new(1))
}

/// Mirror the simulation's live scalar recorders into the presentation
/// World's [`lunco_signal::SignalRegistry`]. Every recorder is described, so
/// the window's catalog lists it; samples cross only for the recorders the
/// window demands by reading their histories (see [`publish_signal_demand`]).
/// A publication scans the whole registry only when its catalog or the
/// identities of signal owners changed; otherwise it visits only the demanded
/// slots.
pub fn mirror_signals_to_presentation(app: &mut App) {
    app.add_systems(
        Last,
        send_mirrored_signals.before(publish_presentation_feed),
    );
}

#[allow(clippy::too_many_arguments)]
fn send_mirrored_signals(
    registry: Res<lunco_signal::SignalRegistry>,
    ids: Query<&GlobalEntityId>,
    changed_ids: Query<(), Changed<GlobalEntityId>>,
    mut removed_ids: RemovedComponents<GlobalEntityId>,
    mut sent: Local<Vec<Option<SentSignal>>>,
    mut sent_catalog: Local<Option<u64>>,
    mut demanded: Local<BTreeSet<usize>>,
    mut feed: ResMut<PresentationFeed>,
) {
    let demand = feed.signal_demand.pop();
    let identities_changed = removed_ids.read().count() > 0 || !changed_ids.is_empty();
    if !registry.is_changed() && demand.is_none() && !identities_changed {
        return;
    }
    let mut batch = MirroredSignalBatch {
        removed: Vec::new(),
        deactivated: Vec::new(),
        descriptors: Vec::new(),
        samples: Vec::new(),
    };
    if let Some(demand) = demand {
        let next: BTreeSet<usize> = demand.iter().copied().collect();
        for &slot in demanded.difference(&next) {
            // An inactive recorder publishes nothing that could refill its replica.
            if let Some(Some(state)) = sent.get_mut(slot)
                && state.active
            {
                state.last_time = None;
            }
        }
        *demanded = next;
    }
    let catalog_changed = *sent_catalog != Some(registry.catalog_revision());
    *sent_catalog = Some(registry.catalog_revision());
    let mut fresh = Vec::new();
    if catalog_changed || identities_changed {
        for state in sent.iter_mut().flatten() {
            state.seen = false;
        }
        for entry in registry.iter_scalar_entries() {
            let signal = entry.signal;
            let owner = if signal.entity == Entity::PLACEHOLDER {
                None
            } else {
                // A recorder on an entity with no stable identity has no
                // presentation counterpart.
                let Ok(id) = ids.get(signal.entity) else {
                    continue;
                };
                Some(*id)
            };
            let slot = entry.slot();
            if !entry.active {
                if let Some(Some(state)) = sent.get_mut(slot)
                    && state.signal == *signal
                    && state.owner == owner
                {
                    state.seen = true;
                    if state.active {
                        state.active = false;
                        batch.deactivated.push(slot);
                    }
                }
                continue;
            }
            if sent.len() <= slot {
                sent.resize_with(slot + 1, || None);
            }
            // A new recorder in the slot, or a new owner for it, replaces what
            // the window holds there.
            let replaced = match &sent[slot] {
                Some(state) => !entry.is_recorder(&state.recorder) || state.owner != owner,
                None => true,
            };
            if replaced {
                if sent[slot].is_some() {
                    batch.removed.push(slot);
                }
                sent[slot] = Some(SentSignal {
                    recorder: entry.recorder_id(),
                    signal: signal.clone(),
                    active: true,
                    owner,
                    last_time: None,
                    meta: None,
                    capacity: entry.history.capacity,
                    seen: false,
                });
            }
            let state = sent[slot].as_mut().expect("tracked above");
            state.seen = true;
            let meta_changed = (catalog_changed || replaced)
                && entry.meta.is_some()
                && entry.meta != state.meta.as_ref();
            mirror_recorder(
                &registry,
                entry,
                state,
                replaced,
                meta_changed,
                demanded.contains(&slot),
                &mut batch,
                &mut fresh,
            );
        }
        for (slot, state) in sent.iter_mut().enumerate() {
            if state.as_ref().is_some_and(|state| !state.seen) {
                *state = None;
                batch.removed.push(slot);
            }
        }
    } else {
        for &slot in demanded.iter() {
            let (Some(entry), Some(Some(state))) =
                (registry.scalar_entry(slot), sent.get_mut(slot))
            else {
                continue;
            };
            if entry.active && entry.is_recorder(&state.recorder) {
                mirror_recorder(
                    &registry, entry, state, false, false, true, &mut batch, &mut fresh,
                );
            }
        }
    }
    if batch.removed.is_empty()
        && batch.deactivated.is_empty()
        && batch.descriptors.is_empty()
        && batch.samples.is_empty()
    {
        return;
    }
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| apply_mirrored_signals(world, batch),
    ))));
}

/// Add what the window lacks of one recorder to `batch`: its description
/// when it is new or changed, and, while it is demanded, its history since
/// the last publication. An undemanded recorder sends no samples. A demanded
/// one is read through the registry, so a simulation producer that records only
/// what is read (native physics telemetry) records it.
#[allow(clippy::too_many_arguments)]
fn mirror_recorder(
    registry: &lunco_signal::SignalRegistry,
    entry: lunco_signal::ScalarEntryView<'_>,
    state: &mut SentSignal,
    replaced: bool,
    meta_changed: bool,
    demanded: bool,
    batch: &mut MirroredSignalBatch,
    fresh: &mut Vec<lunco_signal::ScalarSample>,
) {
    let slot = entry.slot();
    let capacity_changed = entry.history.capacity != state.capacity;
    let describe = |state: &mut SentSignal, reset: bool, history| {
        let meta = entry.meta.cloned().filter(|_| meta_changed);
        if meta.is_some() {
            state.meta = meta.clone();
        }
        state.capacity = entry.history.capacity;
        MirroredSignalDescriptor {
            slot,
            owner: state.owner,
            path: entry.signal.path.clone(),
            meta,
            capacity: state.capacity,
            reset,
            history,
        }
    };
    if !demanded {
        if replaced || meta_changed || capacity_changed {
            batch
                .descriptors
                .push(describe(state, replaced, Vec::new()));
        }
        return;
    }
    let back = registry
        .scalar_history(entry.signal)
        .and_then(lunco_signal::ScalarHistory::back)
        .map(|sample| sample.time);
    let reset = match (state.last_time, back) {
        (None, _) => true,
        (Some(last), Some(back)) => back < last,
        (Some(last), None) => last > f64::NEG_INFINITY,
    };
    if reset || meta_changed || capacity_changed {
        let mut history = Vec::new();
        if reset {
            history.extend(entry.history.iter().copied());
        } else if back > state.last_time {
            entry
                .history
                .samples_after_into(state.last_time.unwrap_or(f64::NEG_INFINITY), &mut history);
        }
        state.last_time = Some(history.last().map_or_else(
            || {
                state
                    .last_time
                    .filter(|_| !reset)
                    .unwrap_or(f64::NEG_INFINITY)
            },
            |sample| sample.time,
        ));
        let descriptor = describe(state, reset, history);
        batch.descriptors.push(descriptor);
    } else if back > state.last_time {
        fresh.clear();
        entry
            .history
            .samples_after_into(state.last_time.unwrap_or(f64::NEG_INFINITY), fresh);
        if let Some(sample) = fresh.last() {
            state.last_time = Some(sample.time);
        }
        batch
            .samples
            .extend(fresh.iter().map(|sample| (slot, *sample)));
    }
}

/// The presentation World's replica of each simulation recorder slot.
#[derive(Resource, Default)]
struct MirroredSignalSlots {
    slots: HashMap<usize, MirroredSignalSlot>,
    /// The simulation slot of each replica, by its slot in this World's
    /// registry.
    replicas: HashMap<usize, usize>,
}

impl MirroredSignalSlots {
    /// Record which simulation slot the replica of `slot` records into.
    fn index(&mut self, slot: usize) {
        if let Some(MirroredSignalTarget::Bound { binding, .. }) =
            self.slots.get(&slot).map(|mirrored| &mirrored.target)
        {
            self.replicas.insert(binding.slot(), slot);
        }
    }

    fn remove(&mut self, slot: usize) -> Option<MirroredSignalSlot> {
        let removed = self.slots.remove(&slot)?;
        if let MirroredSignalTarget::Bound { binding, .. } = &removed.target {
            self.replicas.remove(&binding.slot());
        }
        Some(removed)
    }
}

struct MirroredSignalSlot {
    owner: Option<GlobalEntityId>,
    path: String,
    capacity: usize,
    target: MirroredSignalTarget,
}

enum MirroredSignalTarget {
    /// The replica recorder in this World's registry.
    Bound {
        signal: lunco_signal::SignalRef,
        binding: lunco_signal::ScalarRecordingBinding,
    },
    /// The owner is not bound yet: what arrived for it, within its capacity.
    Pending {
        reset: bool,
        meta: Option<lunco_signal::SignalMeta>,
        samples: std::collections::VecDeque<lunco_signal::ScalarSample>,
    },
}

impl MirroredSignalSlot {
    /// Admit the replica recorder for `entity` and apply what was held for it.
    fn bind(
        &mut self,
        registry: &mut lunco_signal::SignalRegistry,
        entity: Entity,
        reset: bool,
        meta: Option<lunco_signal::SignalMeta>,
        samples: impl IntoIterator<Item = lunco_signal::ScalarSample>,
    ) {
        let signal = lunco_signal::SignalRef::new(entity, self.path.clone());
        let Some(binding) = registry.admit_scalar(&signal, self.capacity, usize::MAX) else {
            error!(
                "[presentation] the window registry refused the mirrored signal '{}'",
                self.path
            );
            return;
        };
        if reset && let Err(error) = registry.clear_bound_history(&binding) {
            error!("[presentation] mirrored signal '{}': {error}", self.path);
        }
        if let Some(meta) = meta {
            registry.update_meta(signal.clone(), meta);
        }
        if let Some(owner) = self.owner {
            registry.associate_global_owner(&signal, owner);
        }
        self.target = MirroredSignalTarget::Bound { signal, binding };
        for sample in samples {
            self.append(registry, sample);
        }
    }

    fn append(
        &mut self,
        registry: &mut lunco_signal::SignalRegistry,
        sample: lunco_signal::ScalarSample,
    ) {
        match &mut self.target {
            MirroredSignalTarget::Bound { signal, binding } => {
                // This World's scene teardown retires its replica recorders;
                // the next sample re-admits the replica the simulation still
                // records.
                if !registry.recording_is_current(binding) {
                    let entity = signal.entity;
                    self.bind(registry, entity, true, None, [sample]);
                    return;
                }
                if let Err(error) =
                    registry.append_bound_scalar(binding, sample.time, sample.value, self.capacity)
                {
                    error!("[presentation] mirrored signal '{}': {error}", self.path);
                }
            }
            MirroredSignalTarget::Pending { samples, .. } => {
                samples.push_back(sample);
                if samples.len() > self.capacity {
                    samples.pop_front();
                }
            }
        }
    }
}

fn apply_mirrored_signals(world: &mut World, batch: MirroredSignalBatch) {
    if !world.contains_resource::<MirroredSignalSlots>() {
        world.init_resource::<MirroredSignalSlots>();
        world.add_observer(apply_mirrored_signals_on_bind);
    }
    if !world.contains_resource::<lunco_signal::SignalRegistry>() {
        error!("[presentation] mirrored signals arrived without a SignalRegistry");
        return;
    }
    world.resource_scope(|world, mut slots: Mut<MirroredSignalSlots>| {
        world.resource_scope(|world, mut registry: Mut<lunco_signal::SignalRegistry>| {
            for slot in batch.removed {
                if let Some(MirroredSignalSlot {
                    target: MirroredSignalTarget::Bound { signal, .. },
                    ..
                }) = slots.remove(slot)
                {
                    registry.remove_signal(&signal);
                }
            }
            for slot in batch.deactivated {
                match slots.slots.get(&slot).map(|mirrored| &mirrored.target) {
                    Some(MirroredSignalTarget::Bound { signal, .. }) => {
                        registry.deactivate_signal(signal);
                    }
                    // No entity carries the owner yet, so nothing shows it.
                    Some(MirroredSignalTarget::Pending { .. }) => {
                        slots.remove(slot);
                    }
                    None => {}
                }
            }
            let api = world.resource::<lunco_core::GlobalEntityIndex>();
            for descriptor in batch.descriptors {
                let MirroredSignalDescriptor {
                    slot,
                    owner,
                    path,
                    meta,
                    capacity,
                    reset,
                    history,
                } = descriptor;
                let entity = match owner {
                    None => Some(Entity::PLACEHOLDER),
                    Some(id) => api.resolve(&id),
                };
                let mirrored = slots
                    .slots
                    .entry(slot)
                    .or_insert_with(|| MirroredSignalSlot {
                        owner,
                        path: path.clone(),
                        capacity,
                        target: MirroredSignalTarget::Pending {
                            reset: true,
                            meta: None,
                            samples: Default::default(),
                        },
                    });
                mirrored.owner = owner;
                mirrored.path = path;
                mirrored.capacity = capacity;
                match &mut mirrored.target {
                    MirroredSignalTarget::Pending {
                        reset: held_reset,
                        meta: held_meta,
                        samples,
                    } => {
                        // A reset replaces whatever was held for the slot.
                        if reset {
                            *held_reset = true;
                            samples.clear();
                        }
                        if meta.is_some() {
                            *held_meta = meta;
                        }
                        if let Some(entity) = entity {
                            let (reset, meta, held) =
                                (*held_reset, held_meta.take(), std::mem::take(samples));
                            mirrored.bind(
                                &mut registry,
                                entity,
                                reset,
                                meta,
                                held.into_iter().chain(history),
                            );
                            slots.index(slot);
                            continue;
                        }
                    }
                    MirroredSignalTarget::Bound { signal, binding } => {
                        if reset && let Err(error) = registry.clear_bound_history(binding) {
                            error!(
                                "[presentation] mirrored signal '{}': {error}",
                                mirrored.path
                            );
                        }
                        if let Some(meta) = meta {
                            registry.update_meta(signal.clone(), meta);
                        }
                    }
                }
                for sample in history {
                    mirrored.append(&mut registry, sample);
                }
                slots.index(slot);
            }
            for (slot, sample) in batch.samples {
                match slots.slots.get_mut(&slot) {
                    Some(mirrored) => {
                        mirrored.append(&mut registry, sample);
                        slots.index(slot);
                    }
                    None => error!(
                        "[presentation] a mirrored sample names undescribed simulation slot {slot}"
                    ),
                }
            }
        });
    });
}

/// Bind the mirrored recorders of an owner when its identity binds. A recorder
/// bound to an earlier entity of that identity moves to the new one with the
/// history and metadata it has.
fn apply_mirrored_signals_on_bind(bound: On<Insert<GlobalEntityId>>, mut commands: Commands) {
    let entity = bound.entity;
    commands.queue(move |world: &mut World| {
        let Some(id) = world.get::<GlobalEntityId>(entity).copied() else {
            return;
        };
        world.resource_scope(|world, mut slots: Mut<MirroredSignalSlots>| {
            let Some(mut registry) = world.get_resource_mut::<lunco_signal::SignalRegistry>()
            else {
                return;
            };
            let mut bound = Vec::new();
            let mut inactive = Vec::new();
            for (&slot, mirrored) in &mut slots.slots {
                if mirrored.owner != Some(id) {
                    continue;
                }
                let (reset, meta, samples, previous) = match &mut mirrored.target {
                    MirroredSignalTarget::Pending {
                        reset,
                        meta,
                        samples,
                    } => (*reset, meta.take(), std::mem::take(samples), None),
                    MirroredSignalTarget::Bound { signal, .. } if signal.entity == entity => {
                        continue;
                    }
                    MirroredSignalTarget::Bound { signal, binding } => {
                        let (meta, samples) = registry
                            .scalar_entry(binding.slot())
                            .filter(|entry| entry.signal == signal)
                            .map(|entry| {
                                if !entry.active {
                                    inactive.push(slot);
                                }
                                (entry.meta.cloned(), entry.history.iter().copied().collect())
                            })
                            .unwrap_or_default();
                        let previous = binding.slot();
                        registry.remove_signal(signal);
                        (true, meta, samples, Some(previous))
                    }
                };
                mirrored.bind(&mut registry, entity, reset, meta, samples);
                bound.push((slot, previous));
            }
            for slot in inactive {
                if let Some(MirroredSignalTarget::Bound { signal, .. }) =
                    slots.slots.get(&slot).map(|mirrored| &mirrored.target)
                {
                    registry.deactivate_signal(signal);
                }
            }
            for (_, previous) in &bound {
                if let Some(previous) = previous {
                    slots.replicas.remove(previous);
                }
            }
            for (slot, _) in bound {
                slots.index(slot);
            }
        });
    });
}

/// How long a mirrored history stays demanded after its last read. It exceeds
/// the slowest interface refresh (one pass per second), so a history shown in
/// a visible panel stays demanded between passes.
#[derive(Resource, Debug, Clone, Copy)]
pub struct SignalDemandSettings {
    pub release_after: Duration,
}

impl Default for SignalDemandSettings {
    fn default() -> Self {
        Self {
            release_after: Duration::from_secs(2),
        }
    }
}

/// The simulation slots this World demands, with the time each was last read.
#[derive(Resource)]
struct MirroredSignalDemand {
    cell: SignalDemandCell,
    last_read: HashMap<usize, Duration>,
    published: Arc<[usize]>,
}

/// Demand the simulation histories this World's consumers read: a plot,
/// sparkline or inspector reads [`lunco_signal::SignalRegistry::scalar_history`],
/// and the replica's simulation slot stays demanded until it goes unread for
/// [`SignalDemandSettings::release_after`]. The set is published to the
/// simulation only when it changes. A host without a `SignalRegistry` shows no
/// signals, so neither this nor [`publish_signal_demand`] runs there.
fn track_signal_reads(mut registry: ResMut<lunco_signal::SignalRegistry>) {
    registry.track_history_reads();
}

fn publish_signal_demand(world: &mut World) {
    let now = world.resource::<Time<Real>>().elapsed();
    demand_read_signals(world, now);
}

fn demand_read_signals(world: &mut World, now: Duration) {
    let reads = world
        .resource_mut::<lunco_signal::SignalRegistry>()
        .take_history_reads();
    let release_after = world.resource::<SignalDemandSettings>().release_after;
    let slots = world.get_resource::<MirroredSignalSlots>();
    let read_slots: Vec<usize> = slots
        .map(|slots| {
            reads
                .iter()
                .filter_map(|replica| slots.replicas.get(replica).copied())
                .collect()
        })
        .unwrap_or_default();
    let described = |slot: &usize| slots.is_some_and(|slots| slots.slots.contains_key(slot));
    let live: Vec<usize> = {
        let demand = world.resource::<MirroredSignalDemand>();
        demand
            .last_read
            .keys()
            .copied()
            .filter(|slot| described(slot))
            .collect()
    };
    let mut demand = world.resource_mut::<MirroredSignalDemand>();
    demand.last_read.retain(|slot, _| live.contains(slot));
    for slot in read_slots {
        demand.last_read.insert(slot, now);
    }
    demand
        .last_read
        .retain(|_, read| now.saturating_sub(*read) < release_after);
    let mut set: Vec<usize> = demand.last_read.keys().copied().collect();
    set.sort_unstable();
    if *demand.published != *set {
        let set: Arc<[usize]> = set.into();
        demand.cell.force_push(Arc::clone(&set));
        demand.published = set;
    }
}
/// What the simulation says about one identity's mirrored projection.
#[derive(Clone)]
enum MirroredRow<P> {
    Present(P),
    /// The entity lives on without the component.
    Removed,
    /// The entity is gone.
    Retired,
}

impl<P> MirroredRow<P> {
    fn removed(entity_lives: bool) -> Self {
        if entity_lives {
            Self::Removed
        } else {
            Self::Retired
        }
    }

    fn value(self) -> Option<P> {
        match self {
            Self::Present(value) => Some(value),
            Self::Removed | Self::Retired => None,
        }
    }
}

/// The newest row of a mirrored component for each identity the simulation
/// has, and how to apply it.
#[derive(Resource)]
struct MirroredRows<P: Send + Sync + 'static> {
    rows: HashMap<GlobalEntityId, MirroredRow<P>>,
    apply: fn(&mut EntityWorldMut, Option<P>),
}

fn apply_mirrored_rows<P: Clone + Send + Sync + 'static>(
    world: &mut World,
    rows: Vec<(GlobalEntityId, MirroredRow<P>)>,
    apply: fn(&mut EntityWorldMut, Option<P>),
) {
    if !world.contains_resource::<MirroredRows<P>>() {
        world.insert_resource(MirroredRows::<P> {
            rows: HashMap::new(),
            apply,
        });
        world.add_observer(apply_mirrored_rows_on_bind::<P>);
    }
    for (id, row) in rows {
        let mut held = world.resource_mut::<MirroredRows<P>>();
        if matches!(row, MirroredRow::Retired) {
            held.rows.remove(&id);
        } else {
            held.rows.insert(id, row.clone());
        }
        let entity = world
            .resource::<lunco_core::GlobalEntityIndex>()
            .resolve(&id);
        if let Some(mut entity) = entity.and_then(|entity| world.get_entity_mut(entity).ok()) {
            apply(&mut entity, row.value());
        }
    }
}

fn apply_mirrored_rows_on_bind<P: Clone + Send + Sync + 'static>(
    bound: On<Insert<GlobalEntityId>>,
    mut commands: Commands,
) {
    let entity = bound.entity;
    commands.queue(move |world: &mut World| {
        let Some(id) = world.get::<GlobalEntityId>(entity).copied() else {
            return;
        };
        let held = world.resource::<MirroredRows<P>>();
        let Some(row) = held.rows.get(&id).cloned() else {
            return;
        };
        let apply = held.apply;
        if let Ok(mut entity) = world.get_entity_mut(entity) {
            apply(&mut entity, row.value());
        }
    });
}

/// The document binding of a scripted entity, as the presentation World
/// shows it.
#[derive(Clone, PartialEq)]
struct ScriptBinding {
    document_id: Option<u64>,
    language: Option<lunco_scripting::doc::ScriptLanguage>,
}

impl ScriptBinding {
    fn of(model: &lunco_scripting::ScriptedModel, _: EntityRef) -> Self {
        Self {
            document_id: model.document_id,
            language: model.language,
        }
    }

    fn apply(entity: &mut EntityWorldMut, binding: Option<Self>) {
        match binding {
            Some(binding) => {
                entity.insert(lunco_scripting::ScriptedModel {
                    document_id: binding.document_id,
                    language: binding.language,
                    ..default()
                });
            }
            None => {
                entity.remove::<lunco_scripting::ScriptedModel>();
            }
        }
    }
}

/// Mirror the simulation's script documents, each scripted entity's document
/// binding and the documents' compile diagnostics into the presentation World,
/// in feed order. The Behaviour Editor reads the replicas and runs or saves a
/// script through routed commands.
pub fn mirror_scripts_to_presentation(app: &mut App) {
    app.add_systems(
        Last,
        send_mirrored_scripts.before(publish_presentation_feed),
    );
    mirror_component_to_presentation(app, ScriptBinding::of, ScriptBinding::apply);
}

/// The script document generations and diagnostics revisions already sent.
#[derive(Default)]
struct SentScripts {
    generations: HashMap<lunco_doc::DocumentId, u64>,
    diagnostics: HashMap<lunco_doc::DocumentId, u64>,
}

type ScriptRows = (
    Vec<lunco_scripting::ScriptDocument>,
    Vec<lunco_doc::DocumentId>,
    Vec<(lunco_doc::DocumentId, Option<lunco_doc::DocDiagnostics>)>,
);

fn send_mirrored_scripts(
    registry: Option<Res<lunco_scripting::ScriptRegistry>>,
    diagnostics: Option<Res<lunco_doc_bevy::DocumentDiagnostics>>,
    mut sent: Local<SentScripts>,
    mut feed: ResMut<PresentationFeed>,
) {
    let Some(registry) = registry else {
        return;
    };
    let diagnostics_changed = diagnostics.as_ref().is_some_and(|d| d.is_changed());
    if !registry.is_changed() && !diagnostics_changed {
        return;
    }
    let (mut documents, mut closed, mut reports): ScriptRows = Default::default();
    for (id, host) in &registry.documents {
        let document = host.document();
        if sent.generations.get(id) != Some(&document.generation) {
            sent.generations.insert(*id, document.generation);
            documents.push(document.clone());
        }
    }
    sent.generations.retain(|id, _| {
        let open = registry.documents.contains_key(id);
        if !open {
            closed.push(*id);
        }
        open
    });
    if let Some(diagnostics) = diagnostics.as_deref() {
        for id in registry.documents.keys() {
            let report = diagnostics.get(*id);
            let revision = report.map(|report| report.revision);
            if sent.diagnostics.get(id).copied() != revision {
                match revision {
                    Some(revision) => sent.diagnostics.insert(*id, revision),
                    None => sent.diagnostics.remove(id),
                };
                reports.push((*id, report.cloned()));
            }
        }
    }
    for id in &closed {
        if sent.diagnostics.remove(id).is_some() {
            reports.push((*id, None));
        }
    }
    if documents.is_empty() && closed.is_empty() && reports.is_empty() {
        return;
    }
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| {
            let mut replica = world.get_resource_or_init::<lunco_scripting::ScriptRegistry>();
            for id in closed {
                replica.documents.remove(&id);
            }
            for document in documents {
                replica.insert_document(lunco_doc::DocumentId::new(document.id), document);
            }
            let mut replica = world.get_resource_or_init::<lunco_doc_bevy::DocumentDiagnostics>();
            for (id, report) in reports {
                replica.mirror(id, report);
            }
        },
    ))));
}

/// Mirror the simulation's exposure surfaces into the presentation World's
/// `EngineExposures`, in feed order. On each revision the simulation sends
/// every surface that changed since its last send, the namespaces it
/// withdrew, and whether each surface lives across scenes. The presentation
/// World keeps the surfaces its own producers write; a namespace has one
/// producer, in one World.
pub fn mirror_exposures_to_presentation(app: &mut App) {
    app.add_systems(
        Last,
        send_mirrored_exposures.before(publish_presentation_feed),
    );
}

/// A surface as last sent, and whether it lives across scenes.
type SentSurface = (lunco_exposure_core::ExposureSurface, bool);

/// Surfaces the presentation World publishes itself (the exposures crate's
/// `PresentationExposuresPlugin`). The simulation keeps its own copy of the
/// camera fact for its scripts, made from what the window presented; it is
/// not sent back over the window's own.
const PRESENTATION_OWNED_SURFACES: [&str; 1] = ["camera-status"];

fn send_mirrored_exposures(
    exposures: Option<Res<lunco_exposure_core::EngineExposures>>,
    mut sent_revision: Local<Option<u64>>,
    mut sent: Local<HashMap<String, SentSurface>>,
    mut feed: ResMut<PresentationFeed>,
) {
    let Some(exposures) = exposures else {
        return;
    };
    if *sent_revision == Some(exposures.revision) {
        return;
    }
    *sent_revision = Some(exposures.revision);
    let changed: Vec<(String, SentSurface)> = exposures
        .surfaces
        .iter()
        .filter(|(namespace, _)| !PRESENTATION_OWNED_SURFACES.contains(&namespace.as_str()))
        .map(|(namespace, surface)| {
            (
                namespace,
                (surface, exposures.is_application_surface(namespace)),
            )
        })
        .filter(|(namespace, (surface, application))| {
            sent.get(*namespace).is_none_or(|(old, old_application)| {
                old != *surface || old_application != application
            })
        })
        .map(|(namespace, (surface, application))| {
            (namespace.clone(), (surface.clone(), application))
        })
        .collect();
    let withdrawn: Vec<String> = sent
        .keys()
        .filter(|namespace| !exposures.surfaces.contains_key(*namespace))
        .cloned()
        .collect();
    if changed.is_empty() && withdrawn.is_empty() {
        return;
    }
    for namespace in &withdrawn {
        sent.remove(namespace);
    }
    for (namespace, surface) in &changed {
        sent.insert(namespace.clone(), surface.clone());
    }
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| {
            let mut replica = world.get_resource_or_init::<lunco_exposure_core::EngineExposures>();
            for namespace in withdrawn {
                replica.remove_surface(&namespace);
            }
            for (namespace, (surface, application)) in changed {
                if application {
                    replica.retain_across_scenes(namespace.clone());
                }
                replica.replace_surface(&namespace, surface);
            }
            // The scene's exposures have now been published here, which the
            // runtime UI waits for before it reports a missing producer.
            if let Some(mut refresh) =
                world.get_resource_mut::<lunco_exposure_core::ExposureRefresh>()
            {
                refresh.first_update = false;
            }
        },
    ))));
}

/// Latest-wins snapshot ring. The simulation `force_push`es each published
/// snapshot without waiting; a full ring drops its oldest entry. Entries are
/// `Arc`s, so no body row is copied across the boundary.
type SnapshotRing = Arc<ArrayQueue<Arc<SimSnapshot>>>;
/// Latest-wins status ring, written by the presentation World.
type StatusRing = Arc<ArrayQueue<PresentationWorldStatus>>;

/// Ring capacity: the simulation may publish several ticks between two
/// presentation updates. The presentation World drains the ring every update
/// into its tick-ordered queue, so the ring only spans one update; after a
/// window stall it keeps more ticks than the presentation's backlog limit.
const RING_CAPACITY: usize = 32;

/// The simulation end of the boundary, before it is installed.
pub struct SimulationEnd {
    feed: PresentationFeed,
    route: lunco_api::CommandRoute,
}

/// Create the simulation end and the presentation end of one boundary.
pub fn presentation_channel() -> (SimulationEnd, PresentationLink) {
    let (sender, receiver) = crossbeam_channel::unbounded();
    let (ready_sender, ready) = crossbeam_channel::bounded(1);
    let (simulation_route, window_route) = lunco_api::command_route();
    let snapshots: SnapshotRing = Arc::new(ArrayQueue::new(RING_CAPACITY));
    let status: StatusRing = Arc::new(ArrayQueue::new(RING_CAPACITY));
    let signal_demand = signal_demand_cell();
    let port_demand = ports::port_demand_cell();
    let (report_sender, report_receiver) = crossbeam_channel::unbounded();
    (
        SimulationEnd {
            feed: PresentationFeed {
                sender,
                snapshots: Arc::clone(&snapshots),
                status: Arc::clone(&status),
                signal_demand: Arc::clone(&signal_demand),
                port_demand: Arc::clone(&port_demand),
                window_reports: report_receiver,
                latest_status: None,
                followed: None,
                snapshot_tick: None,
                completed_tick: None,
                stage_replacements: None,
                closed: false,
                unfinished: false,
                ready: Some(ready_sender),
                events: Vec::new(),
            },
            route: simulation_route,
        },
        PresentationLink {
            receiver,
            snapshots,
            status,
            signal_demand,
            port_demand,
            window_reports: report_sender,
            ready: SimulationReady(ready),
            route: Some(window_route),
        },
    )
}

/// The simulation end of the boundary.
#[derive(Resource)]
pub struct PresentationFeed {
    sender: Sender<FeedMessage>,
    snapshots: SnapshotRing,
    status: StatusRing,
    /// The window's newest signal demand, read by the signal mirror.
    signal_demand: SignalDemandCell,
    /// The window's newest port demand, read by the port mirror.
    port_demand: ports::PortDemandCell,
    /// Facts the window reports, applied to the simulation World.
    window_reports: Receiver<FeedApply>,
    /// Newest status drained from the status ring.
    latest_status: Option<PresentationWorldStatus>,
    /// Offered generation and the simulation stage it mounted.
    followed: Option<(u64, Option<AssetId<UsdStageAsset>>)>,
    snapshot_tick: Option<u64>,
    /// Latest tick reported to the window as complete.
    completed_tick: Option<u64>,
    /// Replacements of the followed simulation stage already mirrored; none
    /// until the first update after a handover.
    stage_replacements: Option<u64>,
    closed: bool,
    /// Messages were sent since the last [`FeedMessage::UpdateComplete`].
    unfinished: bool,
    /// Signalled once, after the first publication.
    ready: Option<Sender<()>>,
    /// Forwarded events of this update, published after its mirrors.
    events: Vec<FeedApply>,
}

impl PresentationFeed {
    /// The latest status the presentation World reported, as of this
    /// simulation update.
    pub fn status(&self) -> Option<PresentationWorldStatus> {
        self.latest_status.clone()
    }

    fn send(&mut self, message: FeedMessage) {
        if self.closed {
            return;
        }
        self.unfinished = true;
        if self.sender.send(message).is_err() {
            self.closed = true;
            warn!("[presentation] the presentation World closed its end of the feed");
        }
    }
}

/// Install the simulation end of the boundary: the feed and the simulation
/// end of the command route. Window-owned commands such as
/// [`StallPresentationWorld`] are registered here as types only, so the
/// simulation dispatcher can route them to the presentation World.
pub fn install_presentation_feed(app: &mut App, end: SimulationEnd) {
    app.register_type::<StallPresentationWorld>()
        .init_resource::<StageEditLog>();
    app.init_resource::<lunco_api::ApiQueryRegistry>();
    app.world_mut()
        .resource_mut::<lunco_api::ApiQueryRegistry>()
        .register(PresentationWorldStatusProvider);
    lunco_api::install_command_route(app, end.route);
    app.insert_resource(end.feed);
    forward_event_to_presentation::<lunco_core::SceneTransitionStarted>(app);
    forward_event_to_presentation::<lunco_core::SceneTransitionCompleted>(app);
    forward_event_to_presentation::<lunco_core::SceneTransitionFailed>(app);
    forward_event_to_presentation::<lunco_time::SimulationLifecycleChanged>(app);
    // The authored rendering-quality policy runs in the simulation's Rhai
    // runtime; the presentation World presents with its validated result.
    mirror_resource_to_presentation::<RenderingQualityProfiles>(app);
    mirror_resource_to_presentation::<RenderingQualitySettings>(app);
    mirror_clocks_to_presentation(app);
    // The window's vehicle trails record the wheel contacts observed here.
    app.init_resource::<WheelSupportContacts>()
        .add_systems(Last, send_wheel_supports.before(publish_presentation_feed));
    app.add_systems(
        Last,
        mirror_requested_data.before(publish_presentation_feed),
    )
    .add_systems(FixedLast, publish_tick_snapshot.after(SimSnapshotSet))
    .add_systems(
        Last,
        (
            publish_presentation_feed,
            publish_presentation_physics_frame,
            publish_presentation_identities,
            publish_presentation_stage_edits,
            publish_presentation_scene_document,
            complete_published_ticks,
            complete_published_update,
        )
            .chain()
            // The window admits a command only after the state it was sent
            // against.
            .before(lunco_api::CommandRouteSet::Publish),
    );
}

/// Hand each completed tick's snapshot to the presentation as the tick
/// completes, so an update that runs several ticks delivers every one of them
/// and the window presents each in order.
fn publish_tick_snapshot(snapshots: Res<SimSnapshots>, mut feed: ResMut<PresentationFeed>) {
    let Some(snapshot) = snapshots.latest() else {
        return;
    };
    if Some(snapshot.tick) != feed.snapshot_tick {
        feed.snapshot_tick = Some(snapshot.tick);
        feed.snapshots.force_push(snapshot.clone());
    }
}

/// Tell the window that it has all of the ticks this update completed. Their
/// snapshots went ahead through the ring, but the live poses and clocks of the
/// same ticks go through the feed when the update ends.
fn complete_published_ticks(mut feed: ResMut<PresentationFeed>) {
    if let Some(tick) = feed.snapshot_tick
        && feed.completed_tick != Some(tick)
    {
        feed.completed_tick = Some(tick);
        feed.send(FeedMessage::TicksComplete(tick));
    }
}

/// End the update's messages, so the window can apply them, and release the
/// host that waits for the first ones.
fn complete_published_update(mut feed: ResMut<PresentationFeed>) {
    if feed.unfinished {
        feed.send(FeedMessage::UpdateComplete);
        feed.unfinished = false;
    }
    if let Some(ready) = feed.ready.take() {
        // The waiting host may have stopped waiting; nothing is lost.
        let _ = ready.send(());
    }
}

/// Mirror the simulation's clock mapping: the mission clock, the
/// tick-to-seconds timeline, the scene-time gate and the celestial clock's
/// affine map. The presentation World takes each snapshot's tick as its own
/// `SimTick`, so its time spine derives the `WorldTime`, `CelestialTime` and
/// `SimulationPresentationTime` the simulation derives at that tick, eased
/// with the poses it presents. The recording clock's state lets a window
/// recorder grant frames and capture each settled tick. The transport's
/// mode and rate drive the presentation World's virtual clock as they drive
/// the simulation's, so the window eases one simulated tick per tick at any
/// rate, holds its poses while paused, and its controls and status show the
/// simulation's transport; the window measures the achieved rate from the
/// ticks it presents.
fn mirror_clocks_to_presentation(app: &mut App) {
    mirror_resource_to_presentation::<lunco_time::TimeTransport>(app);
    mirror_resource_to_presentation::<lunco_time::MissionClock>(app);
    mirror_resource_to_presentation::<lunco_time::RecordingClockState>(app);
    mirror_resource_to_presentation::<lunco_core_runtime::SimulationTimeline>(app);
    mirror_resource_to_presentation::<lunco_time::SceneTimeState>(app);
    app.add_systems(
        Last,
        send_celestial_clock_map.before(publish_presentation_feed),
    );
}

/// Hand the wheel contacts observed in this update's ticks to the window. Each
/// carries its tick, and the window records it when it presents that tick.
fn send_wheel_supports(
    mut contacts: ResMut<WheelSupportContacts>,
    mut feed: ResMut<PresentationFeed>,
) {
    let ticks: Vec<_> = contacts.bypass_change_detection().drain().collect();
    if ticks.is_empty() {
        return;
    }
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| {
            // A window without a trail recorder has no queue to fill.
            if let Some(mut queue) = world.get_resource_mut::<WheelSupportContacts>() {
                for tick in ticks {
                    queue.push(tick);
                }
            }
        },
    ))));
}

/// Send the celestial clock's affine map over the simulation root whenever it
/// changes. The celestial clock is always a child of the simulation root, so
/// the presentation World applies the map to its own celestial clock.
fn send_celestial_clock_map(
    clocks: Option<Res<lunco_time::Clocks>>,
    domains: Query<Ref<lunco_time::TimeDomain>>,
    mut sent: Local<bool>,
    mut feed: ResMut<PresentationFeed>,
) {
    let Some(clocks) = clocks else {
        return;
    };
    let Ok(domain) = domains.get(clocks.celestial) else {
        return;
    };
    if *sent && !domain.is_changed() {
        return;
    }
    *sent = true;
    let map = *domain;
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| {
            // A presentation World without a clock tree presents no clock.
            let Some(clocks) = world.get_resource::<lunco_time::Clocks>().copied() else {
                return;
            };
            let Some(mut domain) = world.get_mut::<lunco_time::TimeDomain>(clocks.celestial) else {
                error!("[presentation] the celestial clock has no time domain");
                return;
            };
            // Entities differ between the Worlds, so the parent stays.
            let parent = domain.parent;
            *domain = lunco_time::TimeDomain { parent, ..map };
        },
    ))));
}

fn publish_presentation_feed(world: &mut World) {
    {
        let mut feed = world.resource_mut::<PresentationFeed>();
        for event in std::mem::take(&mut feed.events) {
            feed.send(FeedMessage::Apply(event));
        }
    }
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
        feed.stage_replacements = None;
        feed.send(FeedMessage::Scene {
            generation,
            scene: scene.map(|scene| scene.map(|(handover, _)| handover)),
        });
        if let Some(rows) = rows {
            feed.send(FeedMessage::Identities { generation, rows });
        }
    }

    let mut feed = world.resource_mut::<PresentationFeed>();
    while let Some(status) = feed.status.pop() {
        feed.latest_status = Some(status);
    }
}

/// Name the followed generation's physics frame as soon as it is chosen. The
/// first tick waits until the window has drawn the scene, and the window
/// places its camera and terrain in this frame, so it cannot wait for that
/// tick's snapshot.
fn publish_presentation_physics_frame(
    frame: ActiveSnapshotFrame,
    mut sent: Local<Option<(u64, SnapshotFrame)>>,
    mut feed: ResMut<PresentationFeed>,
) {
    let Some((generation, _)) = feed.followed else {
        return;
    };
    let current = Some((generation, frame.identity()));
    if *sent == current {
        return;
    }
    *sent = current;
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| world.resource_mut::<CommittedFrame>().0 = current,
    ))));
}

/// The key both Worlds share for an entity, which binds the simulation's
/// identity to the presentation entity.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum IdentityKey {
    /// A prim of the followed stage, by path.
    Prim(String),
    /// An entity without a prim that both Worlds build from the same
    /// content, by its `Provenance::Content`.
    Content(Provenance),
}

impl IdentityKey {
    fn of_content(provenance: &Provenance) -> Option<Self> {
        matches!(provenance, Provenance::Content { .. })
            .then(|| IdentityKey::Content(provenance.clone()))
    }
}

/// Identities assigned or upgraded after the commit, for the followed stage.
#[allow(clippy::type_complexity)]
fn publish_presentation_identities(
    mut feed: ResMut<PresentationFeed>,
    changed: Query<(&GlobalEntityId, &UsdPrimPath), Changed<GlobalEntityId>>,
    content: Query<(&GlobalEntityId, &Provenance), (Changed<GlobalEntityId>, Without<UsdPrimPath>)>,
) {
    let Some((generation, Some(stage))) = feed.followed else {
        return;
    };
    let rows: Vec<(IdentityKey, GlobalEntityId)> = changed
        .iter()
        .filter(|(_, prim)| prim.stage_handle.id() == stage)
        .map(|(id, prim)| (IdentityKey::Prim(prim.path.clone()), *id))
        .chain(content.iter().filter_map(|(id, provenance)| {
            IdentityKey::of_content(provenance).map(|key| (key, *id))
        }))
        .collect();
    if !rows.is_empty() {
        feed.send(FeedMessage::Identities { generation, rows });
    }
}

/// Edits of the followed stage since the previous update. Ops the
/// presentation World can replay travel as ops. A stage replacement, an op
/// that projects from the authored document layer, or a handed-over stage that
/// already carries live edits travels as a snapshot of the simulation's live
/// stage instead.
fn publish_presentation_stage_edits(world: &mut World) {
    let followed = world.resource::<PresentationFeed>().followed;
    let edits = world
        .resource_mut::<StageEditLog>()
        .take(followed.and_then(|(_, stage)| stage));
    let Some((generation, Some(stage))) = followed else {
        return;
    };
    let (replacements, edited) = world
        .get_non_send::<CanonicalStages>()
        .and_then(|stages| stages.get(stage))
        .map_or((0, false), |live| {
            (live.replacements(), live.generation() > 0)
        });
    let seen = world
        .resource_mut::<PresentationFeed>()
        .stage_replacements
        .replace(replacements);
    let replaced = seen.map_or(edited, |seen| seen != replacements);
    if replaced
        || !edits
            .ops
            .iter()
            .all(lunco_usd_bevy_runtime_core::replays_without_document)
    {
        let snapshot = world
            .get_non_send::<CanonicalStages>()
            .and_then(|stages| stages.get(stage))
            .ok_or_else(|| format!("simulation stage {stage:?} has no live canonical stage"))
            .and_then(|live| live.recipe_snapshot().map_err(|error| error.to_string()));
        world
            .resource_mut::<PresentationFeed>()
            .send(FeedMessage::StageReplaced {
                generation,
                snapshot,
            });
    } else if !edits.is_empty() {
        world
            .resource_mut::<PresentationFeed>()
            .send(FeedMessage::StageOps { generation, edits });
    }
}

/// Name the document behind the followed scene, so the presentation World's
/// picking and inspection resolve their document edits against it. The
/// document can be registered after the scene mounts, so it is sent whenever
/// it changes.
fn publish_presentation_scene_document(
    backed: Option<Res<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    mut sent: Local<Option<(u64, Option<lunco_doc::DocumentId>)>>,
    mut feed: ResMut<PresentationFeed>,
) {
    let Some((generation, Some(stage))) = feed.followed else {
        return;
    };
    let document = backed
        .as_deref()
        .and_then(|backed| lunco_usd_bevy_twin::scene_document_for(backed, stage));
    if *sent == Some((generation, document)) {
        return;
    }
    *sent = Some((generation, document));
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| {
            let stage = world.resource::<FollowedStage>().0;
            if let Some(mut backed) =
                world.get_resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
            {
                backed.set_followed_scene(document.zip(stage));
            }
        },
    ))));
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
) -> Vec<(IdentityKey, GlobalEntityId)> {
    let mut rows: Vec<(IdentityKey, GlobalEntityId)> = world
        .resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>()
        .stage_prims(stage)
        .filter_map(|(path, entity)| {
            let id = world.get::<GlobalEntityId>(entity)?;
            Some((IdentityKey::Prim(path.to_owned()), *id))
        })
        .collect();
    let mut content =
        world.query_filtered::<(&GlobalEntityId, &Provenance), Without<UsdPrimPath>>();
    rows.extend(
        content.iter(world).filter_map(|(id, provenance)| {
            IdentityKey::of_content(provenance).map(|key| (key, *id))
        }),
    );
    rows
}

/// The snapshot source of the presentation World and what it took from it.
/// Drained snapshots go to this World's [`SimSnapshots`] replica, which
/// window readers share with the mirror.
#[derive(Resource)]
struct SnapshotMirror {
    ring: SnapshotRing,
    /// Snapshots of ticks whose feed messages have not all arrived. Shown
    /// early, such a tick would move the sky without the live poses in it.
    incomplete: VecDeque<Arc<SimSnapshot>>,
    /// The latest tick the feed reported complete.
    completed: Option<u64>,
    /// Received snapshots not yet presented, oldest first.
    waiting: VecDeque<Arc<SimSnapshot>>,
    /// Simulated seconds received per real second, smoothed.
    arrival_rate: Option<f64>,
    /// Recent peak, decaying, of the real time between updates that received
    /// ticks: how unevenly the simulation thread delivers them.
    arrival_gap_secs: f64,
    /// When the latest update that received ticks drained the ring.
    last_arrival: Option<Instant>,
    /// Recent peak, decaying, of this World's real frame time: a frame this
    /// long consumes this much presented time at once.
    frame_peak_secs: f64,
    /// Newest tick received, from which the next update measures how many
    /// ticks arrived, including ones the full ring overwrote.
    newest_received: Option<u64>,
    /// When the ring was last drained: arrival is measured over the real time
    /// between drains, which the drain samples itself because it runs before
    /// this World's clocks update.
    last_drain: Option<Instant>,
    /// Presentation updates and fixed steps that waited for a tick that had
    /// not arrived.
    underruns: u64,
    /// Waiting ticks discarded as a backlog.
    dropped: u64,
    /// Followed scene generation; snapshots of any other are ignored.
    followed: Option<u64>,
    /// Tick of the latest snapshot taken.
    tick: Option<u64>,
    bodies: usize,
    mirrored: usize,
    unmatched: usize,
}

impl SnapshotMirror {
    fn new(ring: SnapshotRing) -> Self {
        Self {
            ring,
            incomplete: VecDeque::new(),
            completed: None,
            waiting: VecDeque::new(),
            arrival_rate: None,
            arrival_gap_secs: 0.0,
            last_arrival: None,
            frame_peak_secs: 0.0,
            newest_received: None,
            last_drain: None,
            underruns: 0,
            dropped: 0,
            followed: None,
            tick: None,
            bodies: 0,
            mirrored: 0,
            unmatched: 0,
        }
    }

    fn follow(&mut self, generation: Option<u64>, snapshots: &mut SimSnapshots) {
        self.followed = generation;
        self.incomplete
            .retain(|snapshot| snapshot.scene_generation == generation);
        self.waiting.clear();
        self.arrival_rate = None;
        self.arrival_gap_secs = 0.0;
        self.last_arrival = None;
        self.frame_peak_secs = 0.0;
        self.newest_received = None;
        self.last_drain = None;
        snapshots.clear();
        self.tick = None;
        self.bodies = 0;
        self.mirrored = 0;
        self.unmatched = 0;
    }

    /// Queue the ring's snapshots in tick order, update the measured arrival
    /// rate over the real time since the previous drain and return the tick
    /// interval of the newest.
    fn drain(&mut self, snapshots: &SimSnapshots, now: Instant) -> Option<f64> {
        let real_secs = self.last_drain.replace(now).map_or(0.0, |last| {
            now.saturating_duration_since(last).as_secs_f64()
        });
        let mut popped = 0u64;
        while let Some(snapshot) = self.ring.pop() {
            self.incomplete.push_back(snapshot);
        }
        while let Some(snapshot) = self
            .incomplete
            .pop_front_if(|snapshot| Some(snapshot.tick) <= self.completed)
        {
            popped += 1;
            self.waiting.push_back(snapshot);
        }
        // Ticks that arrived, counted from tick numbers so ticks the full ring
        // overwrote during a window stall still count as arrived.
        let newest = self
            .waiting
            .back()
            .map(|snapshot| (snapshot.tick, snapshot.step_secs));
        let arrived = match (self.newest_received, newest) {
            (Some(previous), Some((tick, _))) if popped > 0 => tick.saturating_sub(previous),
            _ => popped,
        };
        if let Some((tick, _)) = newest.filter(|_| popped > 0) {
            self.newest_received = Some(tick);
        }
        let received_secs = newest.map_or(0.0, |(_, step)| arrived as f64 * step);
        let decay = (-real_secs.max(0.0) / JITTER_PEAK_DECAY_SECS).exp();
        self.arrival_gap_secs *= decay;
        if popped > 0 {
            if let Some(last) = self.last_arrival.replace(now) {
                let gap = now.saturating_duration_since(last).as_secs_f64();
                self.arrival_gap_secs = self.arrival_gap_secs.max(gap.min(MAX_BACKLOG_REAL_SECS));
            }
        }
        if real_secs > 0.0 {
            let sample = received_secs / real_secs;
            let weight = 1.0 - (-real_secs / ARRIVAL_RATE_SMOOTHING_SECS).exp();
            self.arrival_rate = Some(match self.arrival_rate {
                Some(rate) => rate + (sample - rate) * weight,
                None => sample,
            });
        }
        self.waiting
            .back()
            .or(snapshots.latest())
            .map(|snapshot| snapshot.step_secs)
    }

    /// The next snapshot to present: the oldest waiting one, after dropping
    /// a backlog the presentation can no longer ease through.
    fn next(&mut self) -> Option<Arc<SimSnapshot>> {
        let next = self.waiting.pop_front();
        if next.is_none() && self.tick.is_some() {
            self.underruns += 1;
        }
        next
    }

    /// Drop the oldest waiting ticks beyond the backlog the presentation can
    /// still ease through: about [`MAX_BACKLOG_REAL_SECS`] of arriving ticks
    /// plus the jitter margin that sizes the queue.
    /// The longest recent stretch without a new tick, in ticks: the larger of
    /// the gap between arrivals and this World's frame time, each capped at
    /// [`MAX_BACKLOG_REAL_SECS`] (a longer one is a stall, not jitter).
    fn jitter_ticks(&self, step_secs: f64) -> f64 {
        let rate = self.arrival_rate.unwrap_or(1.0);
        self.arrival_gap_secs.max(self.frame_peak_secs) * rate / step_secs
    }

    fn drop_backlog(&mut self, step_secs: f64) {
        let rate = self.arrival_rate.unwrap_or(1.0);
        let backlog = rate * MAX_BACKLOG_REAL_SECS / step_secs;
        let limit = (backlog.ceil() as usize).max(MIN_BACKLOG_TICKS)
            + self.jitter_ticks(step_secs).ceil() as usize;
        while self.waiting.len() > limit {
            self.waiting.pop_front();
            self.dropped += 1;
        }
    }

    /// The newest snapshot, discarding every older waiting one.
    fn newest(&mut self) -> Option<Arc<SimSnapshot>> {
        let newest = self.waiting.pop_back();
        self.waiting.clear();
        newest
    }
}

/// Time constant of the measured snapshot arrival rate.
const ARRIVAL_RATE_SMOOTHING_SECS: f64 = 0.5;
/// Time constant of the decaying peaks of the arrival gap and of this World's
/// frame time.
const JITTER_PEAK_DECAY_SECS: f64 = 2.0;
/// Ticks the presentation keeps waiting beyond the one it eases toward when
/// ticks arrive evenly. A recent stretch of `n` ticks without a new one adds
/// `n - 1`: the queue drains by that much before the next arrival, so this
/// keeps it at the margin, not at zero.
const TARGET_WAITING_TICKS: f64 = 1.0;
/// Fraction of the waiting-tick error the fixed clock corrects per update.
const WAITING_CORRECTION_PER_UPDATE: f64 = 0.05;
/// A backlog longer than this much real time of arriving ticks, plus the
/// jitter margin (after a window stall), is dropped instead of eased
/// through at an accelerated rate.
const MAX_BACKLOG_REAL_SECS: f64 = 0.1;
/// The backlog limit never falls below this many ticks.
const MIN_BACKLOG_TICKS: usize = 4;
/// Distance kept below the next fixed step when the clock waits for a tick.
const UNDERRUN_MARGIN_SECS: f64 = 1e-6;

/// Advance the presentation fixed clock by the simulated time that arrived,
/// not by this World's own wall clock. The feed-forward term is the measured
/// arrival rate; the correction keeps [`TARGET_WAITING_TICKS`] waiting, so
/// each fixed step finds the next tick. Bevy adds this World's virtual delta
/// to the fixed accumulator after this system; the difference is applied
/// here. A slowdown larger than the accumulated overstep (after a long window
/// frame) cannot be removed: the extra fixed steps find no tick, hold the
/// latest pose and count as underruns.
///
/// The clock never advances past the ticks that have arrived: each fixed step
/// takes a waiting tick, and with none left the overstep eases up to the
/// latest one and waits there. Such an update is an underrun. After a window
/// stall the backlog beyond [`MAX_BACKLOG_REAL_SECS`] is dropped first.
fn steer_presentation_clock(
    mut mirror: ResMut<SnapshotMirror>,
    real: Res<Time<Real>>,
    virtual_time: Res<Time<Virtual>>,
    mut fixed: ResMut<Time<Fixed>>,
) {
    let Some(rate) = mirror.arrival_rate else {
        return;
    };
    let step = fixed.timestep().as_secs_f64();
    if step <= 0.0 {
        return;
    }
    mirror.drop_backlog(step);
    let frame_secs = real.delta_secs_f64();
    let decay = (-frame_secs / JITTER_PEAK_DECAY_SECS).exp();
    mirror.frame_peak_secs =
        (mirror.frame_peak_secs * decay).max(frame_secs.min(MAX_BACKLOG_REAL_SECS));
    let overstep_ticks = fixed.overstep_fraction_f64();
    let waiting = mirror.waiting.len() as f64 - overstep_ticks;
    // Margin for the longest recent stretch without a new tick, from either
    // the simulation's delivery or this World's frames.
    let target = TARGET_WAITING_TICKS + (mirror.jitter_ticks(step) - 1.0).max(0.0);
    let correction = (waiting - target) * WAITING_CORRECTION_PER_UPDATE * step;
    let wanted = (rate * frame_secs + correction).max(0.0);
    // Steps available: one per waiting tick; the overstep may then grow to
    // just under one more step, easing onto the latest tick.
    let available = ((waiting + 1.0) * step - UNDERRUN_MARGIN_SECS).max(0.0);
    if wanted > available && mirror.tick.is_some() {
        mirror.underruns += 1;
    }
    let advance = wanted.min(available);
    let adjustment = advance - virtual_time.delta_secs_f64();
    if adjustment >= 0.0 {
        fixed.accumulate_overstep(Duration::from_secs_f64(adjustment));
    } else {
        fixed.discard_overstep(Duration::from_secs_f64(-adjustment));
    }
}

/// Run `f` with this World's snapshot mirror and its `SimSnapshots` replica.
fn with_snapshot_mirror<T>(
    world: &mut World,
    f: impl FnOnce(&mut SnapshotMirror, &mut SimSnapshots) -> T,
) -> T {
    world.resource_scope(|world, mut mirror: Mut<SnapshotMirror>| {
        f(&mut mirror, &mut world.resource_mut::<SimSnapshots>())
    })
}

/// Why the latest snapshot's physics frame has no presentation entity.
/// [`ActivePhysicsFrame`] names the presentation entity of the snapshot's
/// frame; mirrored poses and window readers express grid poses in it.
#[derive(Resource, Debug, Default)]
struct MirroredFrameError(Option<String>);

/// Physics frame of a committed generation, named before its first tick.
#[derive(Resource, Debug, Default)]
struct CommittedFrame(Option<(u64, SnapshotFrame)>);

/// This World's entity for the simulation's physics frame.
fn presentation_frame(
    world: &mut World,
    grids: &mut QueryState<Entity, With<lunco_spatial::WorldGrid>>,
    frame: SnapshotFrame,
) -> Result<Entity, String> {
    match frame {
        SnapshotFrame::None => Err("the simulation names no active physics frame".to_owned()),
        SnapshotFrame::WorldGrid => grids
            .single(world)
            .map_err(|error| format!("the presentation World has no single WorldGrid: {error}")),
        SnapshotFrame::Identified(id) => world
            .resource::<lunco_core::GlobalEntityIndex>()
            .resolve(&id)
            .ok_or_else(|| {
                format!("the simulation physics frame {id:?} has no presentation entity")
            }),
        SnapshotFrame::Unidentified => {
            Err("the simulation physics frame has no stable identity".to_owned())
        }
    }
}

/// Until the followed generation's first snapshot is presented, bind the
/// frame the simulation named for it. A frame whose prim is still being
/// projected binds on the update that gives the prim its identity.
fn bind_committed_frame(
    world: &mut World,
    grids: &mut QueryState<Entity, With<lunco_spatial::WorldGrid>>,
) {
    let Some((generation, frame)) = world.resource::<CommittedFrame>().0 else {
        return;
    };
    let mirror = world.resource::<SnapshotMirror>();
    if mirror.tick.is_some() || mirror.followed != Some(generation) {
        return;
    }
    if let Ok(entity) = presentation_frame(world, grids, frame) {
        set_mirrored_frame(world, Ok(entity));
    }
}

/// Bind this World's [`ActivePhysicsFrame`] to the presentation entity of
/// the snapshot's frame. Like the simulation, the World binds its
/// `WorldGrid` while no scene frame is mirrored: before a scene names one,
/// after its scene retires, and while the snapshot frame has no presentation
/// entity, which is recorded and reported.
fn set_mirrored_frame(world: &mut World, frame: Result<Entity, String>) {
    let (entity, error) = match frame {
        Ok(entity) => (entity, None),
        Err(error) => (lunco_spatial::ensure_world_root(world), Some(error)),
    };
    if world
        .get_resource::<ActivePhysicsFrame>()
        .map(|frame| frame.0)
        != Some(entity)
    {
        world.insert_resource(ActivePhysicsFrame(entity));
    }
    if world.resource::<MirroredFrameError>().0 != error {
        world.resource_mut::<MirroredFrameError>().0 = error;
    }
}

/// Bind the empty-state frame: this World's `WorldGrid`.
fn bind_world_grid_frame(world: &mut World) {
    let grid = lunco_spatial::ensure_world_root(world);
    set_mirrored_frame(world, Ok(grid));
}

/// Outcome of the latest pose pass and its check.
#[derive(Resource, Debug, Default)]
struct MirroredPoses {
    posed: usize,
    error_m: Option<f64>,
    failure: Option<String>,
}

fn presents_completed_tick(completed: Option<Res<lunco_time::PresentCompletedTick>>) -> bool {
    completed.is_some_and(|completed| completed.0)
}

/// Fixed-step order of the presentation World: take the latest snapshot,
/// pose its bodies, then check the poses. `bevy_transform_interpolation`
/// captures each posed `Transform` as an easing endpoint around this step and
/// eases presented poses between steps.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MirrorSystems {
    Take,
    Pose,
    Check,
}

/// Each frame's re-pose of mirrored bodies whose prims were just projected.
/// A presentation system that reads a projected body's simulated pose, such
/// as the wheel visual mount, runs after it.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProjectedBodyPoses;

/// Mirror the next waiting snapshot of the followed generation onto the
/// entities bound to its body identities.
fn take_next_snapshot(
    world: &mut World,
    grids: &mut QueryState<Entity, With<lunco_spatial::WorldGrid>>,
) {
    let snapshot = world.resource_mut::<SnapshotMirror>().next();
    present_snapshot(world, grids, snapshot);
}

/// Mirror the newest snapshot exactly, for an update that presents the
/// completed tick.
fn take_newest_snapshot(
    world: &mut World,
    grids: &mut QueryState<Entity, With<lunco_spatial::WorldGrid>>,
) {
    let snapshot = world.resource_mut::<SnapshotMirror>().newest();
    present_snapshot(world, grids, snapshot);
}

fn present_body(
    entity: &mut EntityWorldMut,
    tick: u64,
    body: &lunco_physics::snapshot::BodySample,
) {
    let state = MirroredBody {
        tick,
        position: body.position,
        rotation: body.rotation,
        linear_velocity: body.linear_velocity,
        angular_velocity: body.angular_velocity,
    };
    if let Some(mut current) = entity.get_mut::<MirroredBody>() {
        *current = state;
    } else {
        entity.insert((
            state,
            TransformInterpolation,
            lunco_usd_bevy_scene::UsdPoseExternal,
        ));
    }
}

fn present_wheel(entity: &mut EntityWorldMut, wheel: &lunco_physics::snapshot::WheelSample) {
    match entity.get_mut::<lunco_physics::PhysicsWheelAxle>() {
        Some(mut axle) => {
            axle.set_if_neq(wheel.axle);
        }
        None => {
            entity.insert(wheel.axle);
        }
    }
}

/// Give an entity that just took `id` its state in the presented tick. A held
/// or paused simulation publishes no later tick that would bring it.
fn present_latest_state(world: &mut World, entity: Entity, id: GlobalEntityId) {
    let Some(snapshot) = world.resource::<SimSnapshots>().latest().cloned() else {
        return;
    };
    if let Some(body) = snapshot.body(id) {
        present_body(&mut world.entity_mut(entity), snapshot.tick, body);
    }
    if let Some(wheel) = snapshot.wheel(id) {
        present_wheel(&mut world.entity_mut(entity), wheel);
    }
    if snapshot.physics_frame == SnapshotFrame::Identified(id) {
        set_mirrored_frame(world, Ok(entity));
    }
}

fn present_snapshot(
    world: &mut World,
    grids: &mut QueryState<Entity, With<lunco_spatial::WorldGrid>>,
    snapshot: Option<Arc<SimSnapshot>>,
) {
    let Some(snapshot) = snapshot else {
        return;
    };
    let (followed, taken) = {
        let mirror = world.resource::<SnapshotMirror>();
        (mirror.followed, mirror.tick)
    };
    if snapshot.scene_generation != followed || Some(snapshot.tick) == taken {
        return;
    }
    // Window readers of the replica see the presented tick.
    world
        .resource_mut::<SimSnapshots>()
        .receive(snapshot.clone());
    // The presented tick: this World's time spine derives its clocks from it.
    world.resource_mut::<lunco_core_runtime::SimTick>().0 = snapshot.tick;
    let by_id = |world: &World, id: &GlobalEntityId| {
        world
            .resource::<lunco_core::GlobalEntityIndex>()
            .resolve(id)
    };
    let mut mirrored = 0;
    for body in snapshot.bodies() {
        let Some(entity) = by_id(world, &body.id) else {
            continue;
        };
        present_body(&mut world.entity_mut(entity), snapshot.tick, body);
        mirrored += 1;
    }
    // A raycast wheel has no body row; its axle state is presented from the
    // wheel rows of the same tick.
    for wheel in snapshot.wheels() {
        let Some(entity) = by_id(world, &wheel.id) else {
            continue;
        };
        present_wheel(&mut world.entity_mut(entity), wheel);
    }
    let frame = presentation_frame(world, grids, snapshot.physics_frame);
    set_mirrored_frame(world, frame);
    let mut mirror = world.resource_mut::<SnapshotMirror>();
    mirror.tick = Some(snapshot.tick);
    mirror.bodies = snapshot.bodies().len();
    mirror.mirrored = mirrored;
    mirror.unmatched = mirror.bodies - mirrored;
}

/// Write each mirrored body's `Transform` from its f64 pose with the same
/// conversion the simulation's physics writeback uses.
#[allow(clippy::type_complexity)]
fn pose_mirrored_bodies(
    frame: Res<ActivePhysicsFrame>,
    frame_error: Res<MirroredFrameError>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_plain: Query<(Option<&CellCoord>, &Transform), Without<MirroredBody>>,
    q_mirrored: Query<&MirroredBody>,
    mut q_bodies: Query<
        (Entity, &MirroredBody, Option<&CellCoord>, &mut Transform),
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
    if let Some(error) = &frame_error.0 {
        poses.failure = Some(error.clone());
        return;
    }
    let frame = frame.0;
    for (entity, body, cell, mut transform) in &mut q_bodies {
        let pose = solve_mirrored_pose(
            entity,
            body,
            cell,
            frame,
            &q_mirrored,
            &q_parents,
            &q_grids,
            &q_plain,
            &mut chain,
        );
        match pose {
            Ok(pose) => {
                set_mirrored_pose(&mut transform, pose);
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

/// Pose each mirrored body whose prim was just projected or took its identity. The projection
/// writes the authored transform, which differs from the simulated pose once
/// the simulation moved the body or rewrote it at setup (a split wheel), and
/// a held or paused simulation sends no new pose that would correct it. This
/// runs every frame, since a paused window runs no fixed step.
#[allow(clippy::type_complexity)]
fn pose_projected_mirrored_bodies(
    frame: Res<ActivePhysicsFrame>,
    frame_error: Res<MirroredFrameError>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_plain: Query<(Option<&CellCoord>, &Transform), Without<MirroredBody>>,
    q_mirrored: Query<&MirroredBody>,
    mut q_bodies: Query<
        (Entity, &MirroredBody, Option<&CellCoord>, &mut Transform),
        Or<(
            Added<lunco_usd_bevy_scene::UsdSceneProjected>,
            Added<MirroredBody>,
        )>,
    >,
    mut poses: ResMut<MirroredPoses>,
    mut chain: Local<Vec<(DVec3, Quat)>>,
) {
    if q_bodies.is_empty() || frame_error.0.is_some() {
        return;
    }
    let frame = frame.0;
    for (entity, body, cell, mut transform) in &mut q_bodies {
        match solve_mirrored_pose(
            entity,
            body,
            cell,
            frame,
            &q_mirrored,
            &q_parents,
            &q_grids,
            &q_plain,
            &mut chain,
        ) {
            Ok(pose) => set_mirrored_pose(&mut transform, pose),
            Err(error) => {
                poses
                    .failure
                    .get_or_insert_with(|| format!("{entity}: {error}"));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn solve_mirrored_pose(
    entity: Entity,
    body: &MirroredBody,
    cell: Option<&CellCoord>,
    frame: Entity,
    q_mirrored: &Query<&MirroredBody>,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    q_plain: &Query<(Option<&CellCoord>, &Transform), Without<MirroredBody>>,
    chain: &mut Vec<(DVec3, Quat)>,
) -> Result<(Vec3, Quat), String> {
    lunco_spatial::coords::solved_body_local_pose(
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
        q_parents,
        q_grids,
        q_plain,
        chain,
    )
    .map_err(|error| error.to_string())
}

/// Smallest move of a body that is presented, metres. A resting vehicle
/// creeps by micrometres each tick, and a presented move recomputes the
/// positions, the visibility and the shadows of every part below the body.
const PRESENTED_MOVE_M: f32 = 1.0e-4;
/// Smallest turn of a body that is presented, as the largest change of a
/// quaternion component: half the angle in radians. A parked vehicle rocks by
/// up to 4e-5 rad; this angle moves a part two metres away by
/// [`PRESENTED_MOVE_M`].
const PRESENTED_TURN: f32 = 2.5e-5;

/// Present `pose` once it differs visibly from the presented one, so a slow
/// body follows its simulated pose within [`PRESENTED_MOVE_M`].
fn set_mirrored_pose(transform: &mut Mut<Transform>, (translation, rotation): (Vec3, Quat)) {
    let moved = (transform.translation - translation).abs().max_element() > PRESENTED_MOVE_M;
    let turned = (Vec4::from(transform.rotation) - Vec4::from(rotation))
        .abs()
        .max_element()
        > PRESENTED_TURN;
    if moved || turned {
        transform.translation = translation;
        transform.rotation = rotation;
    }
}

/// Place the bodies that moved in the last step between its two poses.
fn ease_mirrored_bodies(
    mut bodies: Query<
        (
            &mut Transform,
            &TranslationEasingState,
            &RotationEasingState,
            &ScaleEasingState,
        ),
        With<MirroredBody>,
    >,
    time: Res<Time<Fixed>>,
) {
    let overstep = time.overstep_fraction();
    for (mut transform, translation, rotation, scale) in &mut bodies {
        if let (Some(start), Some(end)) = (translation.start, translation.end) {
            transform.translation = start.lerp(end, overstep);
        }
        if let (Some(start), Some(end)) = (rotation.start, rotation.end) {
            transform.rotation = start.slerp(end, overstep);
        }
        if let (Some(start), Some(end)) = (scale.start, scale.end) {
            transform.scale = start.lerp(end, overstep);
        }
    }
}

/// Compose every mirrored body's posed grid pose in the mirrored frame and
/// record the largest distance from its mirrored position.
fn check_mirrored_poses(
    frame: Res<ActivePhysicsFrame>,
    frame_error: Res<MirroredFrameError>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform)>,
    q_bodies: Query<(Entity, &MirroredBody), Changed<MirroredBody>>,
    mut poses: ResMut<MirroredPoses>,
) {
    if q_bodies.is_empty() {
        return;
    }
    if frame_error.0.is_some() {
        poses.error_m = None;
        return;
    }
    let frame = frame.0;
    let mut largest: Option<f64> = None;
    for (entity, body) in &q_bodies {
        match lunco_spatial::coords::pose_in_grid(entity, frame, &q_parents, &q_grids, &q_spatial) {
            Some((position, _)) => {
                let error = position.distance(body.position);
                largest = Some(largest.map_or(error, |largest| largest.max(error)));
            }
            None => {
                poses.failure.get_or_insert_with(|| {
                    format!("{entity} has no composed pose in the mirrored frame {frame}")
                });
            }
        }
    }
    poses.error_m = largest;
}

/// Signalled when the simulation completed its first publication: every
/// resource it mirrors and every edge it forwarded by then is on the feed.
/// A threaded host waits for it before the presentation World's first
/// update, so window readers never see a mirrored resource missing.
#[derive(Clone)]
pub struct SimulationReady(Receiver<()>);

impl SimulationReady {
    /// Wait up to `timeout` for the simulation's first publication.
    pub fn wait(&self, timeout: Duration) -> Result<(), String> {
        match self.0.recv_timeout(timeout) {
            Ok(()) => Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                Err(format!("the simulation did not publish within {timeout:?}"))
            }
            Err(RecvTimeoutError::Disconnected) => Err(Self::stopped()),
        }
    }

    /// Whether the simulation has published, for a page, which cannot wait.
    pub fn poll(&self) -> Result<bool, String> {
        match self.0.try_recv() {
            Ok(()) => Ok(true),
            Err(TryRecvError::Empty) => Ok(false),
            Err(TryRecvError::Disconnected) => Err(Self::stopped()),
        }
    }

    fn stopped() -> String {
        "the simulation stopped before its first publication".to_owned()
    }
}

/// The presentation end of the boundary.
pub struct PresentationLink {
    receiver: Receiver<FeedMessage>,
    snapshots: SnapshotRing,
    status: StatusRing,
    signal_demand: SignalDemandCell,
    window_reports: Sender<FeedApply>,
    port_demand: ports::PortDemandCell,
    ready: SimulationReady,
    route: Option<lunco_api::CommandRoute>,
}

impl PresentationLink {
    /// The signal of the simulation's first publication.
    pub fn simulation_ready(&self) -> SimulationReady {
        self.ready.clone()
    }

    /// Install the window end of the command route into `app`. Call it on a
    /// new `App`, before any plugin registers command handlers, so that
    /// `#[on_command]` installs no handler for a simulation-owned command.
    pub fn install_route(&mut self, app: &mut App) {
        match self.route.take() {
            Some(route) => lunco_api::install_command_route(app, route),
            None => error!("[presentation] the window route is already installed"),
        }
    }
}

struct FollowedScene {
    generation: u64,
    root: Option<Entity>,
    stage: Option<Handle<UsdStageAsset>>,
}

/// Installs the presentation end of the boundary into an `App`. It drains the
/// feed in `First`, mirrors the latest snapshot on each fixed step and reports
/// its status in `Last`, so the same boundary serves a manually stepped
/// [`PresentationWorld`] and a windowed host. The host adds the plugins the
/// boundary presents with: USD projection and stage replay, the BigSpace
/// grids, transform interpolation and the API executor.
pub struct PresentationPlugin {
    link: std::sync::Mutex<Option<PresentationLink>>,
}

impl PresentationPlugin {
    /// The plugin for one presentation end.
    pub fn new(link: PresentationLink) -> Self {
        Self {
            link: std::sync::Mutex::new(Some(link)),
        }
    }
}

impl Plugin for PresentationPlugin {
    fn build(&self, app: &mut App) {
        let Some(link) = self
            .link
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            error!("[presentation] a presentation end can be installed into one App only");
            return;
        };
        if link.route.is_some() || !app.world().contains_resource::<lunco_api::CommandRoute>() {
            error!(
                "[presentation] install the window route with `PresentationLink::install_route` before the presentation"
            );
            return;
        }
        register_all_commands(app);
        // Mirrored bodies, frames and replicas resolve the identities this
        // World binds through the indexed entity registry.
        app.init_resource::<lunco_core::GlobalEntityIndex>();
        app.init_resource::<lunco_api::ApiQueryRegistry>();
        app.world_mut()
            .resource_mut::<lunco_api::ApiQueryRegistry>()
            .register(ReadPresentationAttribute);
        app.world_mut()
            .resource_mut::<lunco_api::ApiQueryRegistry>()
            .register(ReadPresentationComponent);
        ports::install_port_replicas(app, link.port_demand);
        window_reports::install_window_reports(app, link.window_reports);
        live_poses::install(app);
        app.insert_resource(MirroredSignalDemand {
            cell: link.signal_demand,
            last_read: HashMap::new(),
            published: Arc::from([]),
        })
        .init_resource::<SignalDemandSettings>()
        .add_systems(
            PostStartup,
            track_signal_reads.run_if(resource_exists::<lunco_signal::SignalRegistry>),
        )
        .add_systems(
            Last,
            publish_signal_demand
                .run_if(resource_exists::<lunco_signal::SignalRegistry>)
                .before(report_presentation_status),
        );
        app.insert_resource(SnapshotMirror::new(link.snapshots))
            .init_resource::<SimSnapshots>()
            .track_component_changes::<UsdPrimPath>()
            .track_component_changes::<GlobalEntityId>()
            .init_resource::<lunco_core_runtime::SimTick>()
            .init_resource::<lunco_time::ResolveDrawnTime>()
            .insert_resource(FeedFollower {
                receiver: link.receiver,
                arriving: Vec::new(),
                status: link.status,
                closed: false,
                offered: None,
                followed: None,
                follow_error: None,
                pending: HashMap::new(),
                identities: HashMap::default(),
                pending_content: HashMap::new(),
                updates: 0,
                stalls_completed: 0,
                reported_pose_failure: None,
                stage_ops_applied: 0,
                stage_replacements: 0,
                stage_error: None,
                mounts_retired_at_transition: 0,
                status_queries: None,
            })
            .init_resource::<MirroredFrameError>()
            .init_resource::<CommittedFrame>()
            .init_resource::<MirroredPoses>()
            .init_resource::<SceneMountState>()
            .init_resource::<RequestedStall>()
            .init_resource::<FollowedStage>()
            .init_resource::<ProjectedPrims>()
            .add_observer(collect_projected_prim)
            // `ReadPresentationComponent` reads the Modelica replicas by reflection.
            .register_type::<lunco_modelica_runtime::ModelicaModel>()
            .register_type::<lunco_modelica_runtime::ModelicaVariables>()
            .init_resource::<SimulationEdges>()
            // Presentation faults belong to this World's scene and retire with it.
            .init_resource::<lunco_core::PresentationFaults>()
            .add_systems(
                lunco_core::SceneTeardown,
                |mut faults: ResMut<lunco_core::PresentationFaults>| faults.clear(),
            )
            .add_observer(observe_transition_started)
            .add_observer(observe_transition_completed)
            .add_observer(observe_transition_failed)
            .add_observer(observe_simulation_lifecycle)
            .configure_sets(
                FixedUpdate,
                (
                    MirrorSystems::Take,
                    MirrorSystems::Pose,
                    MirrorSystems::Check,
                )
                    .chain(),
            )
            .add_systems(Startup, bind_world_grid_frame)
            .add_systems(
                Update,
                pose_projected_mirrored_bodies.in_set(ProjectedBodyPoses),
            )
            // The feed carries the simulation's recording clock state, which this
            // World's clock follows.
            .add_systems(
                First,
                (drain_presentation_feed, bind_committed_frame)
                    .chain()
                    .after(lunco_api::CommandRouteSet::Receive)
                    .before(lunco_api::CommandRouteSet::Admit)
                    .before(lunco_time::RecordingClockSet),
            )
            .add_systems(
                FixedUpdate,
                (
                    take_next_snapshot.in_set(MirrorSystems::Take),
                    pose_mirrored_bodies.in_set(MirrorSystems::Pose),
                    check_mirrored_poses.in_set(MirrorSystems::Check),
                ),
            )
            .add_systems(
                FixedLast,
                lunco_luncosim_simulation::rest_unmoved_bodies::<With<MirroredBody>>
                    .after(TransformEasingSystems::UpdateEnd),
            )
            // While a recording holds the simulation clock, each update presents
            // the latest snapshot exactly, before the fixed loop: easing starts
            // and ends on that pose and presentation time is its completed tick.
            .add_systems(
                PreUpdate,
                (
                    take_newest_snapshot,
                    pose_mirrored_bodies,
                    check_mirrored_poses,
                )
                    .chain()
                    .run_if(presents_completed_tick),
            )
            .add_systems(
                RunFixedMainLoop,
                steer_presentation_clock
                    .in_set(bevy::app::RunFixedMainLoopSystems::BeforeFixedMainLoop)
                    .run_if(not(presents_completed_tick)),
            )
            .add_systems(
                Last,
                (report_presentation_status, serve_requested_stall).chain(),
            );
    }
}

/// Make `app` a presentation World: the BigSpace grids, USD projection and
/// stage replay, transform interpolation, the API executor and the
/// presentation end of the boundary.
pub fn add_presentation(app: &mut App, link: PresentationLink) {
    lunco_luncosim_simulation::add_big_space_plugins(app);
    app.add_plugins((
        lunco_usd_bevy::UsdProjectionPlugin,
        lunco_usd_bevy_runtime_core::UsdStageReplayPlugin,
        TransformInterpolationPlugin::default(),
        lunco_api::ApiExecutorPlugin,
        PresentationPlugin::new(link),
    ));
    lunco_luncosim_simulation::ease_on_calling_thread(app);
    app.add_systems(
        RunFixedMainLoop,
        ease_mirrored_bodies.in_set(TransformEasingSystems::Ease),
    );
}

/// Apply every simulation update that has completely arrived, bind the identities it carried and
/// follow the simulation's tick interval.
fn drain_presentation_feed(world: &mut World) {
    world.resource_scope(|world, mut follower: Mut<FeedFollower>| {
        let mut arriving = std::mem::take(&mut follower.arriving);
        loop {
            match take_completed_update(&follower.receiver, &mut arriving) {
                Ok(update) => {
                    for message in update {
                        follower.receive(world, message);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // The presentation App ends with the simulation it shows.
                    if !follower.closed {
                        follower.closed = true;
                        world.write_message(AppExit::Success);
                    }
                    break;
                }
            }
        }
        follower.arriving = arriving;
        follower.bind_identities(world);
        follower.follow_tick_interval(world);
    });
}

/// The messages of the next simulation update, once all of them are here. What
/// has come of an update that is still being sent stays in `arriving`.
fn take_completed_update(
    receiver: &Receiver<FeedMessage>,
    arriving: &mut Vec<FeedMessage>,
) -> Result<Vec<FeedMessage>, TryRecvError> {
    loop {
        match receiver.try_recv()? {
            FeedMessage::UpdateComplete => return Ok(std::mem::take(arriving)),
            message => arriving.push(message),
        }
    }
}

fn report_presentation_status(world: &mut World) {
    world.resource_scope(|world, mut follower: Mut<FeedFollower>| {
        follower.updates += 1;
        follower.report_with(world, false);
    });
}

/// Serve a [`StallPresentationWorld`] at the end of the update that received
/// it: whichever thread steps this App, the GUI's main loop or the scene-test
/// presentation thread, blocks for the stall. The status reports the stall
/// while it lasts.
#[allow(
    clippy::disallowed_methods,
    reason = "only the desktop application splits its Worlds"
)]
fn serve_requested_stall(world: &mut World) {
    let Some(stall) = world.resource_mut::<RequestedStall>().0.take() else {
        return;
    };
    world.resource_scope(|world, mut follower: Mut<FeedFollower>| {
        follower.report_with(world, true);
        std::thread::sleep(stall);
        follower.stalls_completed += 1;
        follower.report_with(world, false);
    });
}

/// Whether the simulation end of the boundary is still open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentationStep {
    /// The presentation World updated.
    Updated,
    /// The simulation dropped its end of the feed.
    Closed,
}

/// A presentation `App` stepped by its caller.
pub struct PresentationWorld {
    app: App,
}

impl PresentationWorld {
    /// Build the presentation World on the thread that will step it. The
    /// process host owns the logger and the task pools, so build the
    /// simulation `App` first. Each presentation update advances its clock by
    /// `update_duration`. Each fixed step of its clock takes the latest
    /// snapshot; the fixed timestep follows the simulation's tick interval.
    /// `twin_roots` is the simulation's Twin mount registry.
    pub fn new(
        mut link: PresentationLink,
        update_duration: Duration,
        twin_roots: lunco_assets_core::TwinRoots,
    ) -> std::io::Result<Self> {
        // It presents with the documented defaults and saves no preferences.
        let settings = lunco_settings::Settings::default().shared();
        let mut app = lunco_luncosim_core::build_secondary_core_app(twin_roots, settings, false)?;
        link.install_route(&mut app);
        add_presentation(&mut app, link);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            update_duration,
        ))
        .insert_resource(Time::<Fixed>::from_duration(update_duration));
        app.finish();
        app.cleanup();
        lunco_api::publish_window_served(app.world()).map_err(std::io::Error::other)?;
        Ok(Self { app })
    }

    /// The presentation `App`.
    pub fn app(&self) -> &App {
        &self.app
    }

    /// Update the presentation `App`, which takes everything the feed
    /// published, reports the status and serves any requested stall.
    pub fn step(&mut self) -> PresentationStep {
        self.app.update();
        if self.app.world().resource::<FeedFollower>().closed {
            return PresentationStep::Closed;
        }
        PresentationStep::Updated
    }
}

/// Prims this World projected since the follower last bound identities.
#[derive(Resource, Default)]
struct ProjectedPrims(Vec<Entity>);

fn collect_projected_prim(added: On<Add<UsdPrimPath>>, mut projected: ResMut<ProjectedPrims>) {
    projected.0.push(added.event().entity);
}

/// What the presentation World has taken from the feed.
#[derive(Resource)]
struct FeedFollower {
    receiver: Receiver<FeedMessage>,
    /// Messages of the simulation update that has not completely arrived.
    arriving: Vec<FeedMessage>,
    status: StatusRing,
    /// The simulation dropped its end of the feed.
    closed: bool,
    offered: Option<u64>,
    followed: Option<FollowedScene>,
    follow_error: Option<String>,
    /// Simulation identity of each prim path of the followed stage that is not
    /// bound to a presentation entity yet.
    pending: HashMap<String, GlobalEntityId>,
    /// Every identity received for the followed stage, by prim path. A prim
    /// this World rebuilds takes its identity from here, because the
    /// simulation sends an identity only when its own entity changes.
    identities: HashMap<String, GlobalEntityId>,
    /// Simulation identity of each content entity of the followed scene that
    /// is not bound to a presentation entity yet.
    pending_content: HashMap<Provenance, GlobalEntityId>,
    updates: u64,
    stalls_completed: u64,
    /// Pose failure last reported to the log.
    reported_pose_failure: Option<String>,
    stage_ops_applied: u64,
    stage_replacements: u64,
    stage_error: Option<String>,
    mounts_retired_at_transition: u64,
    /// Queries the status report reads, kept across updates so each report
    /// matches only the archetypes created since the previous one.
    status_queries: Option<StatusQueries>,
}

/// How many prims of a stage this World shows, and how many of them have an
/// identity. Valid until a prim or an identity comes or goes.
#[derive(Clone, Copy)]
struct CountedPrims {
    stage: Option<AssetId<UsdStageAsset>>,
    changes: [Tick; 2],
    projected: usize,
    identified: usize,
}

#[allow(clippy::type_complexity)]
struct StatusQueries {
    roots: QueryState<(), With<UsdSceneRoot>>,
    /// The last count of the projected prims, and what it was made for.
    counted: Option<CountedPrims>,
    easing: QueryState<
        (
            &'static TranslationEasingState,
            &'static RotationEasingState,
        ),
        With<MirroredBody>,
    >,
}

impl FeedFollower {
    fn receive(&mut self, world: &mut World, message: FeedMessage) {
        match message {
            FeedMessage::Scene { generation, scene } => {
                self.retire_scene(world);
                self.offered = Some(generation);
                self.mount_scene(world, generation, scene);
            }
            FeedMessage::Identities { generation, rows } => {
                if self.followed.as_ref().map(|scene| scene.generation) == Some(generation) {
                    for (key, id) in rows {
                        match key {
                            IdentityKey::Prim(path) => {
                                self.identities.insert(path.clone(), id);
                                self.pending.insert(path, id);
                            }
                            IdentityKey::Content(provenance) => {
                                self.pending_content.insert(provenance, id);
                            }
                        }
                    }
                }
            }
            FeedMessage::StageOps { generation, edits } => {
                if let Some(stage) = self.followed_stage(generation) {
                    self.replay_stage_edits(world, stage, &edits);
                }
            }
            FeedMessage::StageReplaced {
                generation,
                snapshot,
            } => {
                if let Some(stage) = self.followed_stage(generation) {
                    self.replace_stage(world, stage, snapshot);
                }
            }
            FeedMessage::UpdateComplete => {}
            FeedMessage::TicksComplete(tick) => {
                world.resource_mut::<SnapshotMirror>().completed = Some(tick);
            }
            FeedMessage::Apply(apply) => {
                (apply.0)(world);
                let retire =
                    std::mem::take(&mut world.resource_mut::<SimulationEdges>().retire_mount);
                if retire && self.followed.is_some() {
                    self.retire_scene(world);
                    self.mounts_retired_at_transition += 1;
                }
            }
        }
    }

    /// Step the fixed clock at the simulation's tick interval, so each fixed
    /// step eases over one simulated tick.
    fn follow_tick_interval(&mut self, world: &mut World) {
        let now = Instant::now();
        let step = with_snapshot_mirror(world, |mirror, snapshots| mirror.drain(snapshots, now));
        let Some(step) = step.filter(|step| step.is_finite() && *step > 0.0) else {
            return;
        };
        let step = Duration::from_secs_f64(step);
        let mut fixed = world.resource_mut::<Time<Fixed>>();
        if fixed.timestep() != step {
            fixed.set_timestep(step);
        }
    }

    fn retire_scene(&mut self, world: &mut World) {
        let Some(scene) = self.followed.take() else {
            return;
        };
        world.resource_mut::<SceneMountState>().begin_replacement();
        lunco_core::run_scene_teardown_with_entities(world, scene.root);
        if let Some(stage) = scene.stage {
            world.non_send_mut::<CanonicalStages>().retire(stage.id());
            world
                .resource_mut::<Assets<UsdStageAsset>>()
                .remove(stage.id());
        }
        with_snapshot_mirror(world, |mirror, snapshots| mirror.follow(None, snapshots));
        bind_world_grid_frame(world);
        *world.resource_mut::<MirroredPoses>() = MirroredPoses::default();
        self.pending.clear();
        self.identities.clear();
        self.pending_content.clear();
        self.follow_error = None;
        self.stage_error = None;
        world.resource_mut::<FollowedStage>().0 = None;
        if let Some(mut backed) =
            world.get_resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
        {
            backed.set_followed_scene(None);
        }
    }

    fn mount_scene(
        &mut self,
        world: &mut World,
        generation: u64,
        scene: Result<Option<SceneHandover>, String>,
    ) {
        let mut followed = FollowedScene {
            generation,
            root: None,
            stage: None,
        };
        let mounted = scene.and_then(|scene| match scene {
            Some(scene) => self.mount(world, scene, &mut followed),
            None => Ok(()),
        });
        if let Err(error) = mounted {
            warn!("[presentation] cannot follow scene generation {generation}: {error}");
            self.follow_error = Some(error);
        }
        with_snapshot_mirror(world, |mirror, snapshots| {
            mirror.follow(Some(generation), snapshots)
        });
        self.followed = Some(followed);
    }

    fn mount(
        &mut self,
        world: &mut World,
        scene: SceneHandover,
        followed: &mut FollowedScene,
    ) -> Result<(), String> {
        let recipe = scene
            .stage
            .recipe
            .clone()
            .ok_or_else(|| "the handed-over stage has no layer recipe".to_string())?;
        let canonical = CanonicalStage::from_recipe(&recipe)
            .map_err(|error| format!("cannot open the presentation stage: {error}"))?;
        let stage = world
            .resource_mut::<Assets<UsdStageAsset>>()
            .add(scene.stage);
        world
            .non_send_mut::<CanonicalStages>()
            .insert(stage.id(), canonical);
        followed.stage = Some(stage.clone());
        world.resource_mut::<FollowedStage>().0 = Some(stage.id());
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

    /// The presentation stage of `generation`, when it is the followed one.
    fn followed_stage(&self, generation: u64) -> Option<AssetId<UsdStageAsset>> {
        self.followed
            .as_ref()
            .filter(|scene| scene.generation == generation)
            .and_then(|scene| scene.stage.as_ref())
            .map(Handle::id)
    }

    /// Replay the simulation's incremental edits on the presentation stage.
    fn replay_stage_edits(
        &mut self,
        world: &mut World,
        stage: AssetId<UsdStageAsset>,
        edits: &StageEdits,
    ) {
        if let Err(error) =
            lunco_usd_bevy_runtime_core::admit_stage_edit_layers(world, stage, edits)
        {
            self.report_stage_error(error);
            return;
        }
        for op in &edits.ops {
            if let Err(error) = lunco_usd_bevy_runtime_core::replay_stage_op(world, stage, op) {
                self.report_stage_error(error);
                return;
            }
            self.stage_ops_applied += 1;
        }
    }

    /// Replace the presentation stage with the simulation's live stage.
    fn replace_stage(
        &mut self,
        world: &mut World,
        stage: AssetId<UsdStageAsset>,
        snapshot: Result<CanonicalStageRecipeSnapshot, String>,
    ) {
        let replaced = snapshot
            .and_then(|snapshot| snapshot.into_recipe().map_err(|error| error.to_string()))
            .and_then(|recipe| {
                CanonicalStage::from_recipe(&recipe).map_err(|error| error.to_string())
            })
            .and_then(|replacement| {
                lunco_usd_bevy_runtime_core::replace_stage(world, stage, replacement)
            });
        match replaced {
            Ok(()) => self.stage_replacements += 1,
            Err(error) => self.report_stage_error(error),
        }
    }

    fn report_stage_error(&mut self, error: String) {
        warn!("[presentation] cannot mirror a simulation stage edit: {error}");
        self.stage_error = Some(error);
    }

    /// Give each projected presentation prim the identity the simulation
    /// assigned to the same prim path.
    fn bind_identities(&mut self, world: &mut World) {
        let Some(stage) = self
            .followed
            .as_ref()
            .and_then(|scene| scene.stage.as_ref())
            .map(Handle::id)
        else {
            return;
        };
        let mut bound: Vec<(Entity, GlobalEntityId)> = Vec::new();
        for entity in std::mem::take(&mut world.resource_mut::<ProjectedPrims>().0) {
            if let Some(prim) = world.get::<UsdPrimPath>(entity)
                && prim.stage_handle.id() == stage
                // A first projection binds from `pending` below.
                && !self.pending.contains_key(&prim.path)
                && let Some(id) = self.identities.get(&prim.path)
                && world.get::<GlobalEntityId>(entity).is_none()
            {
                bound.push((entity, *id));
            }
        }
        if !self.pending.is_empty() {
            let prims = world.resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
            self.pending
                .retain(|path, id| match prims.in_stage(stage, path).first() {
                    Some(entity) => {
                        bound.push((*entity, *id));
                        false
                    }
                    None => true,
                });
        }
        if !self.pending_content.is_empty() {
            // A content entity can outlive a scene, so a later generation
            // names it again with the identity it already carries.
            let mut content = world.query_filtered::<
                (Entity, &Provenance, Option<&GlobalEntityId>),
                Without<UsdPrimPath>,
            >();
            bound.extend(
                content
                    .iter(world)
                    .filter_map(|(entity, provenance, current)| {
                        self.pending_content
                            .remove(provenance)
                            .filter(|id| current != Some(id))
                            .map(|id| (entity, id))
                    }),
            );
        }
        for (entity, id) in bound {
            world.entity_mut(entity).insert(id);
            present_latest_state(world, entity, id);
        }
    }

    fn report_with(&mut self, world: &mut World, stalled: bool) {
        let stage = self
            .followed
            .as_ref()
            .and_then(|scene| scene.stage.as_ref())
            .map(Handle::id);
        let queries = self.status_queries.get_or_insert_with(|| StatusQueries {
            roots: world.query_filtered(),
            counted: None,
            easing: world.query_filtered(),
        });
        let scene_roots = queries.roots.iter(world).count();
        let changes = [
            world
                .resource_ref::<ComponentChanges<UsdPrimPath>>()
                .last_changed(),
            world
                .resource_ref::<ComponentChanges<GlobalEntityId>>()
                .last_changed(),
        ];
        let counted = match queries.counted {
            Some(counted) if (counted.stage, counted.changes) == (stage, changes) => counted,
            _ => {
                let (projected, identified) = stage
                    .into_iter()
                    .flat_map(|stage| {
                        world
                            .resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>()
                            .stage_prims(stage)
                    })
                    .fold((0, 0), |(projected, bound), (_, entity)| {
                        let identified = world.get::<GlobalEntityId>(entity).is_some();
                        (projected + 1, bound + usize::from(identified))
                    });
                *queries.counted.insert(CountedPrims {
                    stage,
                    changes,
                    projected,
                    identified,
                })
            }
        };
        let (mut eased_bodies, mut resting_bodies) = (0, 0);
        for (translation, rotation) in queries.easing.iter(world) {
            let ends = (translation.end.is_some(), rotation.end.is_some());
            if (translation.start.is_some(), rotation.start.is_some()) != ends {
                continue;
            }
            if ends == (false, false) {
                resting_bodies += 1;
            } else {
                eased_bodies += 1;
            }
        }
        let mirror = world.resource::<SnapshotMirror>();
        let poses = world.resource::<MirroredPoses>();
        if poses.failure != self.reported_pose_failure {
            if let Some(failure) = &poses.failure {
                warn!("[presentation] cannot pose mirrored bodies: {failure}");
            }
            self.reported_pose_failure.clone_from(&poses.failure);
        }
        let edges = world.resource::<SimulationEdges>();
        let ease_alpha = mirror
            .tick
            .map(|_| world.resource::<Time<Fixed>>().overstep_fraction_f64());
        let transport = world.get_resource::<lunco_time::TimeTransport>();
        let status = PresentationWorldStatus {
            updates: self.updates,
            offered_generation: self.offered,
            followed_generation: self.followed.as_ref().map(|scene| scene.generation),
            follow_error: self.follow_error.clone(),
            scene_roots,
            projected_prims: counted.projected,
            identities_bound: counted.identified,
            identities_pending: self.pending.len() + self.pending_content.len(),
            snapshot_tick: mirror.tick,
            snapshot_bodies: mirror.bodies,
            mirrored_bodies: mirror.mirrored,
            unmatched_bodies: mirror.unmatched,
            stalled,
            stalls_completed: self.stalls_completed,
            posed_bodies: poses.posed,
            pose_error_m: poses.error_m,
            pose_failure: poses.failure.clone(),
            ease_alpha,
            eased_bodies,
            resting_bodies,
            underruns: mirror.underruns,
            dropped_ticks: mirror.dropped,
            waiting_ticks: mirror.waiting.len(),
            arrival_rate: mirror.arrival_rate,
            arrival_gap_secs: mirror.arrival_gap_secs,
            frame_peak_secs: mirror.frame_peak_secs,
            stage_ops_applied: self.stage_ops_applied,
            stage_replacements: self.stage_replacements,
            stage_error: self.stage_error.clone(),
            transitions_started: edges.started,
            transitions_completed: edges.completed,
            transitions_failed: edges.failed,
            mounts_retired_at_transition: self.mounts_retired_at_transition,
            simulation_lifecycle: edges.lifecycle,
            signals_demanded: world
                .get_resource::<MirroredSignalDemand>()
                .map_or(0, |demand| demand.published.len()),
            transport_rate: transport.map(|transport| transport.rate),
            transport_paused: transport.is_some_and(|transport| !transport.is_running()),
            presented_rate: transport.and_then(|transport| {
                world
                    .get_resource::<lunco_time::TransportThroughput>()
                    .and_then(|throughput| throughput.achieved_rate(transport))
            }),
        };
        self.status.force_push(status);
    }
}

/// A [`PresentationWorld`] stepped on its own thread at a fixed wall-clock
/// cadence. Dropping it stops and joins the thread.
#[cfg(not(target_arch = "wasm32"))]
pub struct PresentationThread {
    stop: Option<Sender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PresentationThread {
    /// Build the presentation World on a new thread and step it once per
    /// `update_duration` of wall-clock time until the feed closes or the
    /// handle drops. It shares the simulation's Twin mount registry
    /// `twin_roots`. Returns once the World is built.
    pub fn spawn(
        link: PresentationLink,
        update_duration: Duration,
        twin_roots: lunco_assets_core::TwinRoots,
    ) -> std::io::Result<Self> {
        let (stop, stopped) = crossbeam_channel::bounded::<()>(0);
        let (built, startup) = crossbeam_channel::bounded::<std::io::Result<()>>(1);
        let handle = std::thread::Builder::new()
            .name("lunco-presentation".into())
            .spawn(move || {
                let mut world = match PresentationWorld::new(link, update_duration, twin_roots) {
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

#[cfg(not(target_arch = "wasm32"))]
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

/// Hold the presentation World's updates for a while. The command is owned
/// by the window World: the simulation routes it to the presentation World,
/// which validates and serves it. Scene tests use it to show that simulation
/// ticks do not wait for presentation.
#[lunco_core::Command(window)]
pub struct StallPresentationWorld {
    /// Stall length in seconds, greater than zero and at most ten.
    pub seconds: f64,
}

/// A stall [`StallPresentationWorld`] requested, served at the end of the
/// update that received it.
#[derive(Resource, Default)]
struct RequestedStall(Option<Duration>);

#[lunco_core::on_command(StallPresentationWorld)]
fn on_stall_presentation_world(
    trigger: On<StallPresentationWorld>,
    mut requested: ResMut<RequestedStall>,
) -> Result<lunco_core::CommandOutcome, String> {
    let seconds = trigger.event().seconds;
    if !(seconds > 0.0 && seconds <= 10.0) {
        let detail = format!("stall must be in (0, 10] seconds, got {seconds}");
        warn!("[presentation] rejected StallPresentationWorld: {detail}");
        return Ok(lunco_core::CommandOutcome::Rejected(
            lunco_command_contracts::Reject::InvalidOp(detail),
        ));
    }
    requested.0 = Some(Duration::from_secs_f64(seconds));
    Ok(lunco_core::CommandOutcome::Succeeded(
        lunco_command_contracts::Ack::default(),
    ))
}

/// The presentation stage of the followed scene generation.
#[derive(Resource, Default)]
struct FollowedStage(Option<AssetId<UsdStageAsset>>);

/// `PresentationWorldStatus` — how far the presentation World has followed the
/// simulation World, as it last reported. Served by the simulation World.
struct PresentationWorldStatusProvider;

impl lunco_api::ApiQueryProvider for PresentationWorldStatusProvider {
    fn owner(&self) -> lunco_core::WorldOwner {
        lunco_core::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "PresentationWorldStatus"
    }

    fn execute(
        &self,
        world: &World,
        _params: &lunco_api_core::ApiValue,
    ) -> lunco_api::ApiQueryResult {
        use lunco_api_core::ApiValue;
        let Some(status) = world
            .get_resource::<PresentationFeed>()
            .and_then(PresentationFeed::status)
        else {
            return Err(lunco_api::ApiQueryError::new(
                lunco_api_core::ApiErrorCode::InternalError,
                "the presentation World has not reported yet",
            ));
        };
        let simulation_generation = world
            .get_resource::<lunco_core::SceneTransitionCoordinator>()
            .and_then(lunco_core::SceneTransitionCoordinator::completed_generation);
        let generation = |value: Option<u64>| value.map_or(ApiValue::Unit, ApiValue::UInt);
        let count = |value: usize| ApiValue::UInt(value as u64);
        Ok(Some(ApiValue::map([
            ("ok", ApiValue::Bool(true)),
            ("updates", ApiValue::UInt(status.updates)),
            ("simulation_generation", generation(simulation_generation)),
            ("offered_generation", generation(status.offered_generation)),
            ("stalled", ApiValue::Bool(status.stalled)),
            ("stalls_completed", ApiValue::UInt(status.stalls_completed)),
            (
                "followed_generation",
                generation(status.followed_generation),
            ),
            (
                "follow_error",
                status
                    .follow_error
                    .clone()
                    .map_or(ApiValue::Unit, ApiValue::str),
            ),
            ("scene_roots", count(status.scene_roots)),
            ("projected_prims", count(status.projected_prims)),
            ("identities_bound", count(status.identities_bound)),
            ("identities_pending", count(status.identities_pending)),
            ("snapshot_tick", generation(status.snapshot_tick)),
            ("snapshot_bodies", count(status.snapshot_bodies)),
            ("mirrored_bodies", count(status.mirrored_bodies)),
            ("unmatched_bodies", count(status.unmatched_bodies)),
            ("posed_bodies", count(status.posed_bodies)),
            (
                "pose_error_m",
                status.pose_error_m.map_or(ApiValue::Unit, ApiValue::Float),
            ),
            (
                "pose_failure",
                status
                    .pose_failure
                    .clone()
                    .map_or(ApiValue::Unit, ApiValue::str),
            ),
            (
                "ease_alpha",
                status.ease_alpha.map_or(ApiValue::Unit, ApiValue::Float),
            ),
            ("eased_bodies", count(status.eased_bodies)),
            ("resting_bodies", count(status.resting_bodies)),
            ("underruns", ApiValue::UInt(status.underruns)),
            ("dropped_ticks", ApiValue::UInt(status.dropped_ticks)),
            ("waiting_ticks", count(status.waiting_ticks)),
            (
                "arrival_rate",
                status.arrival_rate.map_or(ApiValue::Unit, ApiValue::Float),
            ),
            ("arrival_gap_secs", ApiValue::Float(status.arrival_gap_secs)),
            ("frame_peak_secs", ApiValue::Float(status.frame_peak_secs)),
            (
                "stage_ops_applied",
                ApiValue::UInt(status.stage_ops_applied),
            ),
            (
                "stage_replacements",
                ApiValue::UInt(status.stage_replacements),
            ),
            (
                "stage_error",
                status
                    .stage_error
                    .clone()
                    .map_or(ApiValue::Unit, ApiValue::str),
            ),
            (
                "transitions_started",
                ApiValue::UInt(status.transitions_started),
            ),
            (
                "transitions_completed",
                ApiValue::UInt(status.transitions_completed),
            ),
            (
                "transitions_failed",
                ApiValue::UInt(status.transitions_failed),
            ),
            (
                "mounts_retired_at_transition",
                ApiValue::UInt(status.mounts_retired_at_transition),
            ),
            (
                "simulation_lifecycle",
                status
                    .simulation_lifecycle
                    .map_or(ApiValue::Unit, |edge| ApiValue::str(edge.telemetry_name())),
            ),
            ("signals_demanded", count(status.signals_demanded)),
            (
                "transport_rate",
                status
                    .transport_rate
                    .map_or(ApiValue::Unit, ApiValue::Float),
            ),
            ("transport_paused", ApiValue::Bool(status.transport_paused)),
            (
                "presented_rate",
                status
                    .presented_rate
                    .map_or(ApiValue::Unit, ApiValue::Float),
            ),
        ])))
    }
}
/// `ReadPresentationAttribute { path, name }` — a composed real attribute of
/// the presentation World's stage. The query is served by the window World:
/// the simulation routes it to the presentation World, which answers with the
/// value it presents. Scene tests use it to show that simulation stage edits
/// reach the presentation World.
struct ReadPresentationAttribute;

impl lunco_api::ApiQueryProvider for ReadPresentationAttribute {
    fn name(&self) -> &'static str {
        "ReadPresentationAttribute"
    }

    fn owner(&self) -> lunco_core::WorldOwner {
        lunco_core::WorldOwner::Window
    }

    fn execute(
        &self,
        world: &World,
        params: &lunco_api_core::ApiValue,
    ) -> lunco_api::ApiQueryResult {
        use lunco_usd_bevy_stage::UsdRead;
        let invalid = |message: String| {
            lunco_api::ApiQueryError::new(
                lunco_api_core::ApiErrorCode::DeserializationError,
                message,
            )
        };
        let path = lunco_api::api_param_str(params, "path")
            .ok_or_else(|| invalid("`path` must be a prim path string".to_owned()))?;
        let name = lunco_api::api_param_str(params, "name")
            .ok_or_else(|| invalid("`name` must be an attribute name string".to_owned()))?;
        let prim = openusd::sdf::Path::new(path)
            .map_err(|error| invalid(format!("invalid prim path `{path}`: {error}")))?;
        let rejected = |message: String| {
            lunco_api::ApiQueryError::new(lunco_api_core::ApiErrorCode::CommandRejected, message)
        };
        let stage = world
            .resource::<FollowedStage>()
            .0
            .and_then(|stage| world.get_non_send::<CanonicalStages>()?.get(stage))
            .ok_or_else(|| rejected("the presentation World follows no stage".to_owned()))?;
        let value = stage.view().real(&prim, name).ok_or_else(|| {
            rejected(format!(
                "{path}.{name} has no real value on the presentation stage"
            ))
        })?;
        Ok(Some(lunco_api_core::ApiValue::Float(value)))
    }
}

/// `ReadPresentationComponent { paths, component, drawn, preview }` — a
/// reflected component of each live prim as the presentation World holds it:
/// `#{ path: value }`, the component serialized as the API serializes values,
/// or `()` where the prim has none. `component` is the short type name
/// (`Visibility`, `PbrViewColor`). With `drawn: true` the component is read
/// from the entity that draws the prim's mesh: the prim's
/// `UsdVisualMeshTarget` when a visual split mounted the mesh on a child,
/// otherwise the prim itself. `drawn` defaults to `false`. With
/// `preview: true` the prim is the one an open USD preview projects, not the
/// one in the running scene; `preview` defaults to `false`.
/// A test reads what a visitor sees with this query: the window draws from
/// its own components, which the simulation's writes reach through the
/// presentation feed. A path with no single live prim, a drawn target that is
/// not a live entity, or a name that is not a reflected component, fails the
/// query, naming it.
struct ReadPresentationComponent;

impl lunco_api::ApiQueryProvider for ReadPresentationComponent {
    fn name(&self) -> &'static str {
        "ReadPresentationComponent"
    }

    fn owner(&self) -> lunco_core::WorldOwner {
        lunco_core::WorldOwner::Window
    }

    fn execute(
        &self,
        world: &World,
        params: &lunco_api_core::ApiValue,
    ) -> lunco_api::ApiQueryResult {
        use lunco_api_core::ApiValue;
        let invalid = |message: String| {
            lunco_api::ApiQueryError::new(
                lunco_api_core::ApiErrorCode::DeserializationError,
                message,
            )
        };
        let rejected = |message: String| {
            lunco_api::ApiQueryError::new(lunco_api_core::ApiErrorCode::CommandRejected, message)
        };
        let ApiValue::Map(fields) = params else {
            return Err(invalid(
                "expected `{ paths: [...], component: \"Name\" }`".to_owned(),
            ));
        };
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value)
        };
        let Some(ApiValue::Array(paths)) = field("paths") else {
            return Err(invalid("`paths` must be an array of prim paths".to_owned()));
        };
        let Some(ApiValue::Str(component)) = field("component") else {
            return Err(invalid(
                "`component` must be a component's short type name".to_owned(),
            ));
        };
        let flag = |name: &str| match field(name) {
            None => Ok(false),
            Some(ApiValue::Bool(value)) => Ok(*value),
            Some(_) => Err(invalid(format!("`{name}` must be a boolean"))),
        };
        let drawn = flag("drawn")?;
        let preview = flag("preview")?;
        let place = if preview { "a preview" } else { "the window" };
        let registry = world.resource::<AppTypeRegistry>().read();
        let reflect = registry
            .get_with_short_type_path(component)
            .and_then(|registration| registration.data::<bevy::ecs::reflect::ReflectComponent>())
            .ok_or_else(|| rejected(format!("`{component}` is not a reflected component")))?;
        let index = world
            .get_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>()
            .ok_or_else(|| rejected("the presentation World has no prim index".to_owned()))?;
        let mut values = Vec::with_capacity(paths.len());
        for path in paths {
            let ApiValue::Str(path) = path else {
                return Err(invalid("every path must be a string".to_owned()));
            };
            let mut live = index.at_path(path).filter(|entity| {
                lunco_usd_bevy_scene::is_preview_only_entity(world, *entity) == preview
            });
            let entity = match (live.next(), live.next()) {
                (Some(entity), None) => entity,
                (None, _) => {
                    return Err(rejected(format!("{path} has no live prim in {place}")));
                }
                (Some(_), Some(_)) => {
                    return Err(rejected(format!(
                        "{path} names more than one live prim in {place}"
                    )));
                }
            };
            let entity = world
                .get_entity(entity)
                .map_err(|_| rejected(format!("{path} has no entity in the window")))?;
            let entity = match entity
                .get::<lunco_usd_bevy_scene::UsdVisualMeshTarget>()
                .filter(|_| drawn)
            {
                None => entity,
                Some(target) => world.get_entity(target.0).map_err(|_| {
                    rejected(format!("{path} draws through an entity that is not live"))
                })?,
            };
            let value = match reflect.reflect(entity) {
                None => ApiValue::Unit,
                Some(value) => {
                    let serializer = bevy::reflect::serde::TypedReflectSerializer::new(
                        value.as_partial_reflect(),
                        &registry,
                    );
                    lunco_api_core::api_value_from_serializable(&serializer).map_err(|error| {
                        rejected(format!("{path}: `{component}` does not serialize: {error}"))
                    })?
                }
            };
            values.push((path.clone(), value));
        }
        Ok(Some(ApiValue::Map(values)))
    }
}

lunco_core::register_commands!(on_stall_presentation_world);

#[cfg(test)]
mod snapshot_mirror_tests {
    use super::*;

    /// A tick's snapshot overtakes the live poses and clocks of that tick,
    /// which the feed carries. The window waits for both.
    #[test]
    fn a_tick_waits_until_the_feed_has_carried_all_of_it() {
        let ring: SnapshotRing = Arc::new(ArrayQueue::new(RING_CAPACITY));
        let mut mirror = SnapshotMirror::new(Arc::clone(&ring));
        let replica = SimSnapshots::default();
        for tick in [5, 6] {
            let mut snapshot = SimSnapshot::default();
            snapshot.tick = tick;
            ring.force_push(Arc::new(snapshot));
        }
        let mut next = |completed| {
            mirror.completed = completed;
            mirror.drain(&replica, Instant::now());
            mirror.next().map(|snapshot| snapshot.tick)
        };
        assert_eq!(next(None), None);
        assert_eq!(next(Some(5)), Some(5));
        assert_eq!(next(Some(5)), None, "tick 6 is not complete");
        assert_eq!(next(Some(6)), Some(6));
    }

    /// A window frame between two messages of one update applies neither.
    #[test]
    fn an_update_is_taken_only_when_all_of_it_has_arrived() {
        let (end, link) = presentation_channel();
        let mut feed = end.feed;
        let mut arriving = Vec::new();
        let mut take = || take_completed_update(&link.receiver, &mut arriving);
        feed.send(FeedMessage::TicksComplete(1));
        assert!(matches!(take(), Err(TryRecvError::Empty)));
        feed.send(FeedMessage::TicksComplete(2));
        feed.send(FeedMessage::UpdateComplete);
        assert!(matches!(
            take().unwrap()[..],
            [FeedMessage::TicksComplete(1), FeedMessage::TicksComplete(2)]
        ));
        assert!(matches!(take(), Err(TryRecvError::Empty)));
    }

    /// The simulation reports a tick complete after the events of its update,
    /// and then the update itself, unless it sent nothing.
    #[test]
    fn a_tick_is_complete_after_the_events_of_its_update() {
        let (end, link) = presentation_channel();
        let mut simulation = App::new();
        let mut feed = end.feed;
        feed.snapshot_tick = Some(7);
        feed.events.push(FeedApply(Box::new(|_| {})));
        simulation.insert_resource(feed).add_systems(
            Last,
            (
                publish_presentation_feed,
                complete_published_ticks,
                complete_published_update,
            )
                .chain(),
        );
        simulation.update();
        simulation.update();
        let sent: Vec<_> = link.receiver.try_iter().collect();
        assert!(matches!(
            sent[..],
            [
                FeedMessage::Apply(_),
                FeedMessage::TicksComplete(7),
                FeedMessage::UpdateComplete
            ]
        ));
    }
}

#[cfg(test)]
mod signal_mirror_tests {
    use super::*;
    use lunco_signal::{SignalRef, SignalRegistry};

    /// A simulation App that mirrors its signals and a window World that
    /// applies what the feed carries and demands the histories it reads.
    fn mirror() -> (App, World, Receiver<FeedMessage>) {
        let (end, link) = presentation_channel();
        let mut simulation = App::new();
        simulation
            .insert_resource(end.feed)
            .init_resource::<SignalRegistry>()
            .add_systems(Update, send_mirrored_signals);
        let mut window = World::new();
        let mut registry = SignalRegistry::default();
        registry.track_history_reads();
        window.insert_resource(registry);
        window.init_resource::<lunco_core::GlobalEntityIndex>();
        window.init_resource::<SignalDemandSettings>();
        window.insert_resource(MirroredSignalDemand {
            cell: link.signal_demand,
            last_read: HashMap::new(),
            published: Arc::from([]),
        });
        (simulation, window, link.receiver)
    }

    fn publish(simulation: &mut App, window: &mut World, receiver: &Receiver<FeedMessage>) {
        simulation.update();
        while let Ok(message) = receiver.try_recv() {
            if let FeedMessage::Apply(apply) = message {
                (apply.0)(window);
            }
        }
        window.flush();
    }

    /// Publish the window's demand for the histories read since the last call.
    fn demand(window: &mut World, now_secs: u64) {
        demand_read_signals(window, Duration::from_secs(now_secs));
    }

    /// Read a replica's sample times, which demands it at the next
    /// [`demand`].
    fn times(window: &World, signal: &SignalRef) -> Option<Vec<f64>> {
        let history = window.resource::<SignalRegistry>().scalar_history(signal)?;
        Some(history.iter().map(|sample| sample.time).collect())
    }

    fn record(simulation: &mut App, signal: &SignalRef, time: f64) {
        simulation
            .world_mut()
            .resource_mut::<SignalRegistry>()
            .push_scalar(signal.clone(), time, time * 10.0);
    }

    fn demanded(window: &World) -> usize {
        window.resource::<MirroredSignalDemand>().published.len()
    }

    #[test]
    fn an_unread_signal_is_described_without_samples() {
        let (mut simulation, mut window, receiver) = mirror();
        let shown = SignalRef::new(Entity::PLACEHOLDER, "speed");
        for time in [0.0, 1.0, 2.0] {
            record(&mut simulation, &shown, time);
            publish(&mut simulation, &mut window, &receiver);
        }
        let registry = window.resource::<SignalRegistry>();
        assert!(registry.has_scalar_history(&shown), "the catalog lists it");
        assert!(
            registry.scalar_history(&shown).unwrap().is_empty(),
            "no sample crosses before a demand"
        );
        assert_eq!(demanded(&window), 0);
    }

    #[test]
    fn a_read_history_is_sent_whole_then_followed_and_released_unread() {
        let (mut simulation, mut window, receiver) = mirror();
        let shown = SignalRef::new(Entity::PLACEHOLDER, "speed");
        record(&mut simulation, &shown, 0.0);
        record(&mut simulation, &shown, 1.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &shown), Some(vec![]));

        demand(&mut window, 0);
        assert_eq!(demanded(&window), 1);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &shown), Some(vec![0.0, 1.0]), "backfilled");

        record(&mut simulation, &shown, 2.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &shown), Some(vec![0.0, 1.0, 2.0]));

        // Unread past the release delay, the simulation stops sending samples
        // and the replica keeps the ones it has.
        let _ = window.resource_mut::<SignalRegistry>().take_history_reads();
        demand(&mut window, 10);
        assert_eq!(demanded(&window), 0);
        record(&mut simulation, &shown, 3.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &shown), Some(vec![0.0, 1.0, 2.0]));

        // Read again, it is sent whole again.
        demand(&mut window, 11);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &shown), Some(vec![0.0, 1.0, 2.0, 3.0]));

        // A history that restarted while it was unread replaces the old one,
        // even when its newest sample is later than the replica's.
        let _ = window.resource_mut::<SignalRegistry>().take_history_reads();
        demand(&mut window, 20);
        simulation
            .world_mut()
            .resource_mut::<SignalRegistry>()
            .clear_history(&shown);
        record(&mut simulation, &shown, 2.5);
        record(&mut simulation, &shown, 4.0);
        publish(&mut simulation, &mut window, &receiver);
        let _ = times(&window, &shown);
        demand(&mut window, 21);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &shown), Some(vec![2.5, 4.0]));
    }

    #[test]
    fn a_window_demand_is_a_read_of_the_simulation_history() {
        let (mut simulation, mut window, receiver) = mirror();
        simulation
            .world_mut()
            .resource_mut::<SignalRegistry>()
            .track_history_reads();
        let shown = SignalRef::new(Entity::PLACEHOLDER, "speed");
        let binding = simulation
            .world_mut()
            .resource_mut::<SignalRegistry>()
            .admit_scalar(&shown, 8, 8)
            .expect("an empty channel is admitted");
        let reads = |simulation: &mut App| {
            simulation
                .world_mut()
                .resource_mut::<SignalRegistry>()
                .take_history_reads()
        };
        publish(&mut simulation, &mut window, &receiver);
        assert!(
            reads(&mut simulation).is_empty(),
            "a listed channel is not read"
        );

        assert_eq!(times(&window, &shown), Some(vec![]));
        demand(&mut window, 0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(reads(&mut simulation), vec![binding.slot()]);

        record(&mut simulation, &shown, 1.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &shown), Some(vec![1.0]));
    }

    #[test]
    fn a_demanded_replica_follows_restart_removal_and_slot_reuse() {
        let (mut simulation, mut window, receiver) = mirror();
        let first = SignalRef::new(Entity::PLACEHOLDER, "first");
        record(&mut simulation, &first, 0.0);
        publish(&mut simulation, &mut window, &receiver);
        let _ = times(&window, &first);
        demand(&mut window, 0);
        record(&mut simulation, &first, 1.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &first), Some(vec![0.0, 1.0]));

        // A restarted recorder replaces the replica's history.
        simulation
            .world_mut()
            .resource_mut::<SignalRegistry>()
            .clear_history(&first);
        record(&mut simulation, &first, 0.5);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &first), Some(vec![0.5]));

        // A removed signal's slot is reused by the next one admitted; the
        // demand follows the slot until the window stops reading it.
        simulation
            .world_mut()
            .resource_mut::<SignalRegistry>()
            .remove_signal(&first);
        let second = SignalRef::new(Entity::PLACEHOLDER, "second");
        record(&mut simulation, &second, 3.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &first), None);
        assert_eq!(times(&window, &second), Some(vec![3.0]));
    }

    #[test]
    fn an_owned_signal_waits_for_its_owner_to_bind() {
        let (mut simulation, mut window, receiver) = mirror();
        let id = GlobalEntityId::from_raw(42);
        let owner = simulation.world_mut().spawn(id).id();
        let signal = SignalRef::new(owner, "speed");
        record(&mut simulation, &signal, 0.0);
        publish(&mut simulation, &mut window, &receiver);
        record(&mut simulation, &signal, 1.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(
            window.resource::<SignalRegistry>().iter_scalar().count(),
            0,
            "no replica before the owner binds"
        );

        let bound = window.spawn(id).id();
        window.flush();
        let replica = SignalRef::new(bound, "speed");
        assert_eq!(
            window.resource::<SignalRegistry>().global_owner(&replica),
            Some(id)
        );
        assert_eq!(times(&window, &replica), Some(vec![]));
        demand(&mut window, 0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &replica), Some(vec![0.0, 1.0]));

        record(&mut simulation, &signal, 2.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &replica), Some(vec![0.0, 1.0, 2.0]));
    }

    #[test]
    fn a_signal_that_stops_publishing_stays_with_its_samples_until_it_returns() {
        let (mut simulation, mut window, receiver) = mirror();
        let signal = SignalRef::new(Entity::PLACEHOLDER, "speed");
        record(&mut simulation, &signal, 0.0);
        publish(&mut simulation, &mut window, &receiver);
        let _ = times(&window, &signal);
        demand(&mut window, 0);
        publish(&mut simulation, &mut window, &receiver);

        simulation
            .world_mut()
            .resource_mut::<SignalRegistry>()
            .deactivate_signal(&signal);
        publish(&mut simulation, &mut window, &receiver);
        assert!(!window.resource::<SignalRegistry>().is_active(&signal));
        assert_eq!(times(&window, &signal), Some(vec![0.0]));

        // Nothing refills an inactive recorder, so an unread one keeps its samples.
        demand(&mut window, 10);
        demand(&mut window, 20);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &signal), Some(vec![0.0]));

        record(&mut simulation, &signal, 1.0);
        publish(&mut simulation, &mut window, &receiver);
        assert!(window.resource::<SignalRegistry>().is_active(&signal));

        simulation
            .world_mut()
            .resource_mut::<SignalRegistry>()
            .remove_signal(&signal);
        publish(&mut simulation, &mut window, &receiver);
        assert!(
            !window
                .resource::<SignalRegistry>()
                .has_scalar_history(&signal)
        );
    }

    #[test]
    fn a_signal_moves_with_its_history_to_an_owner_built_again() {
        let (mut simulation, mut window, receiver) = mirror();
        let id = GlobalEntityId::from_raw(42);
        let owner = simulation.world_mut().spawn(id).id();
        let signal = SignalRef::new(owner, "speed");
        record(&mut simulation, &signal, 0.0);
        publish(&mut simulation, &mut window, &receiver);
        let first = window.spawn(id).id();
        window.flush();
        let _ = times(&window, &SignalRef::new(first, "speed"));
        demand(&mut window, 0);
        publish(&mut simulation, &mut window, &receiver);

        window.despawn(first);
        let rebuilt = window.spawn(id).id();
        window.flush();
        assert_eq!(times(&window, &SignalRef::new(first, "speed")), None);
        let replica = SignalRef::new(rebuilt, "speed");
        assert_eq!(times(&window, &replica), Some(vec![0.0]));
        demand(&mut window, 1);
        record(&mut simulation, &signal, 1.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(times(&window, &replica), Some(vec![0.0, 1.0]));
        assert_eq!(demanded(&window), 1);
    }
}

#[cfg(test)]
mod component_mirror_tests {
    use super::*;

    #[derive(Component, Clone, PartialEq, Debug)]
    struct Label(&'static str);

    #[test]
    fn a_rebuilt_entity_has_what_the_simulation_last_said_of_its_identity() {
        let (end, link) = presentation_channel();
        let mut simulation = App::new();
        simulation.insert_resource(end.feed);
        mirror_component_copy_to_presentation::<Label>(&mut simulation);
        let mut window = World::new();
        window.init_resource::<lunco_core::GlobalEntityIndex>();
        let receiver = link.receiver;
        let publish = |simulation: &mut App, window: &mut World| {
            simulation.update();
            while let Ok(message) = receiver.try_recv() {
                if let FeedMessage::Apply(apply) = message {
                    (apply.0)(window);
                }
            }
            window.flush();
        };
        let id = GlobalEntityId::from_raw(5);
        let source = simulation.world_mut().spawn((id, Label("first"))).id();
        // The window's own projection can author the component as well.
        let rebuild = |window: &mut World| {
            let entity = window.spawn((Label("authored"), id)).id();
            window.flush();
            window.get::<Label>(entity).cloned()
        };
        publish(&mut simulation, &mut window);
        assert_eq!(rebuild(&mut window), Some(Label("first")));
        assert_eq!(rebuild(&mut window), Some(Label("first")));

        simulation.world_mut().entity_mut(source).remove::<Label>();
        publish(&mut simulation, &mut window);
        assert_eq!(rebuild(&mut window), None, "the simulation removed it");

        simulation.world_mut().despawn(source);
        simulation.world_mut().spawn((id, Label("second")));
        publish(&mut simulation, &mut window);
        assert_eq!(rebuild(&mut window), Some(Label("second")));
    }
}

#[cfg(test)]
mod physics_frame_tests {
    use super::*;

    #[test]
    fn a_committed_frame_is_bound_before_the_first_tick() {
        let site = GlobalEntityId::from_raw(9);
        let (end, link) = presentation_channel();
        let mut simulation = App::new();
        simulation
            .insert_resource(end.feed)
            .add_systems(Update, publish_presentation_physics_frame);
        let frame = simulation.world_mut().spawn(site).id();
        simulation.insert_resource(ActivePhysicsFrame(frame));
        simulation
            .world_mut()
            .resource_mut::<PresentationFeed>()
            .followed = Some((1, None));

        let mut window = App::new();
        window
            .init_resource::<lunco_core::GlobalEntityIndex>()
            .insert_resource(SnapshotMirror::new(link.snapshots))
            .init_resource::<SimSnapshots>()
            .init_resource::<MirroredFrameError>()
            .init_resource::<CommittedFrame>()
            .add_systems(Update, bind_committed_frame);
        with_snapshot_mirror(window.world_mut(), |mirror, snapshots| {
            mirror.follow(Some(1), snapshots)
        });
        bind_world_grid_frame(window.world_mut());
        let world_grid = window.world().resource::<ActivePhysicsFrame>().0;

        simulation.update();
        while let Ok(message) = link.receiver.try_recv() {
            if let FeedMessage::Apply(apply) = message {
                (apply.0)(window.world_mut());
            }
        }
        window.update();
        assert_eq!(
            window.world().resource::<ActivePhysicsFrame>().0,
            world_grid,
            "the frame's prim is not projected yet"
        );

        let root = window.world_mut().spawn(site).id();
        window.update();
        assert_eq!(
            window.world().resource::<ActivePhysicsFrame>().0,
            root,
            "no snapshot has arrived, and the scene's own frame is bound"
        );
        simulation.update();
        assert!(
            link.receiver.try_recv().is_err(),
            "an unchanged frame is named once"
        );
    }
}
