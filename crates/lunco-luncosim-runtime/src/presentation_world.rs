//! A presentation World stepped beside the simulation World on one thread.
//!
//! [`PresentationWorld`] owns a second `App` that carries the projected USD
//! structure of the simulation's committed scene and the f64 body state of the
//! simulation's latest [`SimSnapshot`]. The host updates the simulation `App`
//! and then calls [`PresentationWorld::follow`], which hands the committed
//! scene and the latest snapshot across and updates the presentation `App`.
//! Nothing flows back except [`PresentationWorldStatus`], which the
//! presentation side reports into the simulation World.
//!
//! - Scene. The presentation World follows the simulation's committed scene
//!   generation. It mounts a clone of the simulation's admitted
//!   [`UsdStageAsset`] and opens its own canonical stage from the same recipe;
//!   a newer generation, a restart or a clear retires the previous mount
//!   through the shared scene teardown.
//! - Identity. The presentation World never mints a `GlobalEntityId`. It binds
//!   the simulation's id of each prim of the followed stage to its own
//!   projected entity at the same prim path.
//! - State. A snapshot is accepted only when its scene generation is the
//!   followed one; every matching entity receives a [`MirroredBody`].

use std::collections::{HashMap, HashSet};

use bevy::asset::{AssetServer, Assets, Handle};
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_core::{GlobalEntityId, SceneMountState, SceneTransitionCoordinator};
use lunco_physics::snapshot::{SimSnapshot, SimSnapshots};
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
///
/// The presentation side writes it into the simulation World after each
/// [`PresentationWorld::follow`].
#[derive(Resource, Debug, Clone, Default, PartialEq)]
pub struct PresentationWorldStatus {
    /// Latest scene generation the simulation committed.
    pub simulation_generation: Option<u64>,
    /// Scene generation the presentation World has mounted.
    pub followed_generation: Option<u64>,
    /// Why the latest committed generation could not be followed.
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
}

struct FollowedScene {
    generation: u64,
    root: Option<Entity>,
    stage: Option<Handle<UsdStageAsset>>,
    simulation_stage: Option<bevy::asset::AssetId<UsdStageAsset>>,
}

/// The presentation `App` and what it has taken from the simulation World.
pub struct PresentationWorld {
    app: App,
    followed: Option<FollowedScene>,
    follow_error: Option<String>,
    /// Simulation identity of each prim path of the followed stage that is not
    /// bound to a presentation entity yet.
    pending: HashMap<String, GlobalEntityId>,
    /// Every simulation identity taken for the followed stage.
    known: HashSet<GlobalEntityId>,
    snapshot_tick: Option<u64>,
    snapshot_bodies: usize,
    mirrored_bodies: usize,
    unmatched_bodies: usize,
}

impl PresentationWorld {
    /// Build the presentation World. Call it after the process host built the
    /// simulation World, which owns the logger and the task pools. Each
    /// presentation update advances its clock by `update_duration`, the
    /// host's own manual update input.
    pub fn new(update_duration: std::time::Duration) -> std::io::Result<Self> {
        let mut app = lunco_luncosim_core::build_secondary_core_app()?;
        app.add_plugins(lunco_usd_bevy::UsdProjectionPlugin);
        app.init_resource::<SceneMountState>();
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            update_duration,
        ));
        app.finish();
        app.cleanup();
        Ok(Self {
            app,
            followed: None,
            follow_error: None,
            pending: HashMap::new(),
            known: HashSet::new(),
            snapshot_tick: None,
            snapshot_bodies: 0,
            mirrored_bodies: 0,
            unmatched_bodies: 0,
        })
    }

    /// The presentation `App`.
    pub fn app(&self) -> &App {
        &self.app
    }

    /// Hand the simulation's committed scene and latest snapshot across,
    /// update the presentation `App`, and report the result into the
    /// simulation World. Call once after each simulation update.
    pub fn follow(&mut self, simulation: &mut World) {
        let (committed, transition_active) = simulation
            .get_resource::<SceneTransitionCoordinator>()
            .map_or((None, false), |scenes| {
                (scenes.completed_generation(), scenes.active().is_some())
            });
        self.take_render_quality(simulation);
        let followed = self.followed.as_ref().map(|scene| scene.generation);
        if !transition_active && committed.is_some() && committed != followed {
            self.retire_scene();
            self.mount_scene(simulation, committed.expect("checked above"));
        }
        self.bind_identities();
        self.mirror_snapshot(simulation);
        self.app.update();
        let status = self.status(committed);
        simulation.insert_resource(status);
    }

    /// Take the render-quality catalog and selection the simulation host
    /// resolved from its authored policy. The presentation World projects
    /// quality-dependent visuals with the same values and never resolves a
    /// second catalog.
    fn take_render_quality(&mut self, simulation: &World) {
        use lunco_render::{RenderingQualityProfiles, RenderingQualitySettings};
        let world = self.app.world_mut();
        if let Some(profiles) = simulation.get_resource::<RenderingQualityProfiles>()
            && world
                .get_resource::<RenderingQualityProfiles>()
                .is_none_or(|held| held.generation() != profiles.generation())
        {
            world.insert_resource(profiles.clone());
        }
        if let Some(settings) = simulation.get_resource::<RenderingQualitySettings>()
            && world.get_resource::<RenderingQualitySettings>() != Some(settings)
        {
            world.insert_resource(*settings);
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
        self.known.clear();
        self.follow_error = None;
        self.snapshot_tick = None;
        self.snapshot_bodies = 0;
        self.mirrored_bodies = 0;
        self.unmatched_bodies = 0;
    }

    fn mount_scene(&mut self, simulation: &mut World, generation: u64) {
        let mut scene = FollowedScene {
            generation,
            root: None,
            stage: None,
            simulation_stage: None,
        };
        match self.take_scene(simulation, &mut scene) {
            Ok(()) => self.follow_error = None,
            Err(error) => {
                warn!("[presentation] cannot follow scene generation {generation}: {error}");
                self.follow_error = Some(error);
            }
        }
        self.followed = Some(scene);
    }

    /// Mount the simulation's primary scene root, or nothing when the
    /// committed generation cleared the scene.
    fn take_scene(
        &mut self,
        simulation: &mut World,
        scene: &mut FollowedScene,
    ) -> Result<(), String> {
        let Some(root) = simulation
            .get_resource::<SceneMountState>()
            .and_then(SceneMountState::active_root)
        else {
            return Ok(());
        };
        let Some(prim) = simulation.get::<UsdPrimPath>(root) else {
            return Err(format!("simulation scene root {root} has no USD prim path"));
        };
        let root_prim = prim.path.clone();
        let simulation_stage = prim.stage_handle.id();
        let asset = simulation
            .resource::<Assets<UsdStageAsset>>()
            .get(simulation_stage)
            .cloned()
            .ok_or_else(|| format!("simulation scene stage {simulation_stage:?} is not loaded"))?;
        let recipe = asset.recipe.clone().ok_or_else(|| {
            format!(
                "simulation scene stage {simulation_stage:?} has no layer recipe; an externally composed stage cannot be opened twice"
            )
        })?;
        let label = simulation
            .resource::<AssetServer>()
            .get_path(simulation_stage)
            .map_or_else(
                || format!("memory-stage:{simulation_stage:?}"),
                |path| path.to_string(),
            );

        let canonical = CanonicalStage::from_recipe(&recipe)
            .map_err(|error| format!("cannot open the presentation stage: {error}"))?;
        let world = self.app.world_mut();
        let stage = world.resource_mut::<Assets<UsdStageAsset>>().add(asset);
        world
            .non_send_mut::<CanonicalStages>()
            .insert(stage.id(), canonical);
        scene.stage = Some(stage.clone());
        scene.simulation_stage = Some(simulation_stage);
        let mounted = lunco_usd_bevy_runtime_core::scene::spawn_scene_root_with_stage(
            world, &label, &root_prim, stage,
        )
        .ok_or_else(|| format!("presentation scene root for `{label}` was not mounted"))?;
        world
            .resource_mut::<SceneMountState>()
            .register_root(mounted, true);
        // The handed-over stage arrives complete: the simulation's asset
        // server already loaded its layers and projection plan. Announce it
        // the way the asset server announces a loaded stage, so the
        // projection admits the mounted root's descendants.
        let stage_id = scene.stage.as_ref().expect("set above").id();
        world.write_message(bevy::asset::AssetEvent::LoadedWithDependencies { id: stage_id });
        scene.root = Some(mounted);
        self.take_identities(simulation, simulation_stage);
        Ok(())
    }

    /// Record the simulation identity of every prim of the followed stage.
    fn take_identities(
        &mut self,
        simulation: &mut World,
        stage: bevy::asset::AssetId<UsdStageAsset>,
    ) {
        let mut prims = simulation.query::<(&GlobalEntityId, &UsdPrimPath)>();
        for (id, prim) in prims.iter(simulation) {
            if prim.stage_handle.id() == stage && self.known.insert(*id) {
                self.pending.insert(prim.path.clone(), *id);
            }
        }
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
        let mut prims = world.query_filtered::<(Entity, &UsdPrimPath), Without<GlobalEntityId>>();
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
    fn mirror_snapshot(&mut self, simulation: &mut World) {
        let Some(snapshot) = simulation
            .get_resource::<SimSnapshots>()
            .and_then(SimSnapshots::latest)
            .cloned()
        else {
            return;
        };
        let followed = self.followed.as_ref().map(|scene| scene.generation);
        if snapshot.scene_generation != followed || Some(snapshot.tick) == self.snapshot_tick {
            return;
        }
        // The simulation assigns identities to prims it projects after the
        // commit; take those before matching rows.
        if snapshot
            .bodies()
            .iter()
            .any(|body| !self.known.contains(&body.id))
            && let Some(stage) = self
                .followed
                .as_ref()
                .and_then(|scene| scene.simulation_stage)
        {
            self.take_identities(simulation, stage);
            self.bind_identities();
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
        self.snapshot_tick = Some(snapshot.tick);
        self.snapshot_bodies = snapshot.bodies().len();
        self.mirrored_bodies = mirrored;
        self.unmatched_bodies = self.snapshot_bodies - mirrored;
    }

    fn status(&mut self, committed: Option<u64>) -> PresentationWorldStatus {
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
        PresentationWorldStatus {
            simulation_generation: committed,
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
        }
    }
}
