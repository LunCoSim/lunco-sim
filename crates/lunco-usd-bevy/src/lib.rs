//! # LunCoSim USD → Bevy Visual Sync
//!
//! Responsible for spawning child entities for USD prims and attaching visual components
//! (meshes, materials, transforms). This is the **first** plugin in the USD processing
//! pipeline — it must run before the animation, Avian physics, and Sim
//! simulation plugins.
//!
//! ## How It Works
//!
//! 1. The asset loader (`UsdLoader`) reads a `.usda` file and fetches its complete
//!    composed layer closure through `lunco-usd-compose`.
//! 2. The asset loader composes and snapshots the full default-time read surface on
//!    the async asset path; `process_queued_usd_visuals` only binds that owned data
//!    to Bevy over bounded frames.
//! 3. For each renderable prim, it uses the prepared authored structure and creates or schedules
//!    geometry based on the prim type (`Cube`, `Cylinder`, `Sphere`) using explicit dimensions
//!    from the USD file. A prim explicitly marked as a procedural camera background has no
//!    geometry projection; its appearance intent is consumed by the background render pass.
//! 4. It spawns the planned child hierarchy with pre-populated transforms so
//!    physics systems see them in the correct positions.
//!
//! ## Coordinate Systems
//!
//! USD uses Y-up, +Z-forward. Bevy uses Y-up, -Z-forward. The USD files store rotation
//! in degrees via `xformOp:rotateXYZ`. This system converts them to radians and applies
//! them as Bevy quaternions.
//!
//! ## Mesh Dimensions
//!
//! Bevy's `Cuboid::new()` and `Collider::cuboid()` take **full dimensions**, not
//! half-extents. The USD files store full dimensions (`width`, `height`, `depth`),
//! so no scaling is needed.
//!
//! ## Why Not Use the Observer?
//!
//! The `On<Add<UsdPrimPath>>` observer fires when the entity is spawned, but the USD
//! asset may not be loaded yet (async loading). The observer and the loaded-stage
//! event both publish the same queue marker; `process_queued_usd_visuals` is the
//! single reader and marks each projected entity with `UsdSceneProjected`.

use bevy::asset::AssetId;
use bevy::ecs::schedule::{ScheduleLabel, SingleThreadedExecutor};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use big_space::prelude::{CellCoord, Grid};
// Appearance **intent**, not a material: this crate must never name
// `MeshMaterial3d`/`StandardMaterial` (they live in `bevy_pbr` → wgpu + naga).
// `lunco-render-bevy` observes these and binds the real material.
// See docs/architecture/render-decoupling.md.
use lunco_render::{
    PbrLook, PbrTextures, ProceduralSkybox, SharedMeshAsset, SurfaceAlpha, SurfaceDrawOrder,
};
use openusd::sdf::Path as SdfPath;
use openusd::sdf::Value;

use lunco_usd_bevy_core::animation::{ANIMATED_SHADER_INPUTS, prim_is_animated};
use lunco_usd_bevy_core::point_instancer::read_point_instancer;
use lunco_usd_bevy_lathe as lathe;
use lunco_usd_bevy_light::light;
use lunco_usd_bevy_mesh::{
    EmptyMeshes, PrimitiveMeshRequest, PrimitiveMeshResult, UsdCurveMesh, UsdMeshAssets,
    UsdPrimitiveMesh, authors_mesh_topology, build_usd_curve_mesh, build_usd_mesh,
    build_usd_nurbs_patch_mesh, has_authored_nurbs_trim, read_nurbs_patch_surface,
    refresh_curve_meshes_on_stage_or_quality_change, report_empty_meshes,
    retessellate_primitive_meshes_on_quality_change, withhold_empty_meshes,
};
use lunco_usd_bevy_scene::{
    AuthoredPlaceholder, GlbPlaceholder, PlaceholderAssetUri, UsdAnimated, UsdPointInstance,
    UsdPointInstancer, UsdPoseGeometryBasis, UsdPreviewOnly, UsdPrimPath, UsdResetXformStack,
    UsdResetXformStackApplied, UsdSceneAwaitingStage, UsdSceneChangeBatch, UsdSceneGeometryPending,
    UsdScenePlugin, UsdSceneProjected, UsdSceneProjectionFailed, UsdSceneProjectionQueued,
    UsdSceneRoot, UsdSceneSyncSet, UsdSurfaceDependencies, UsdVisualMeshTarget,
    UsdVisualProjectionSet, UsdVisualVisibility, is_preview_only, primitive_frame_is_shared,
    read_geometry_orientation, read_primitive_axis, read_shape_dims, scene_root_ancestor,
    usd_axis_to_quat,
};
use lunco_usd_bevy_stage::read::{
    attr_has_time_samples, read_authored_bool_strict, read_primvar_f32_strict,
    read_primvar_vec3_strict,
};
use lunco_usd_bevy_stage::source::{UsdSourceBytes, UsdSourceBytesLoader};
use lunco_usd_bevy_stage::{
    UsdInstanceMember, UsdInstanceRoot, UsdLoader, UsdStageAsset, canonical, read,
};
use lunco_usd_bevy_stage::{
    UsdRead, UsdReadObject, canonical::CanonicalStages, grid_translation_d_at, local_transform_at,
    parent_prim_path, read_transform_from_usd, resolve_stage_prim_path, stage_convention,
};
/// Structural USD projection installed by every host.
///
/// Registers the `UsdStageAsset` type and the USD asset loader, and projects
/// composed prims into Bevy entities with identities, transforms, visibility,
/// appearance intent, editable surface definitions, cameras and lights. It
/// builds no render geometry: [`UsdVisualPlugin`] adds meshes in presentation
/// hosts.
pub struct UsdProjectionPlugin;

/// Presentation-host capability: projected geometry prims receive meshes.
/// Its presence is the projector's only geometry switch.
#[derive(Resource)]
struct UsdGeometryPresentation;

/// Render geometry for projected USD prims, installed only by presentation
/// hosts after [`UsdProjectionPlugin`].
///
/// Owns CPU mesh builds (`UsdGeomMesh`, gprims, NURBS patches, curves, point
/// instances), quality retessellation, live primitive-dimension refresh and the
/// images of dome lights. Headless and server hosts omit it; their scenes carry the same structure,
/// appearance intent, colliders and simulation state without meshes.
pub struct UsdVisualPlugin;

impl Plugin for UsdVisualPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(UsdGeometryPresentation)
            .add_plugins(lunco_usd_bevy_light::dome::DomePresentationPlugin)
            .init_resource::<EmptyMeshes>()
            .add_systems(PostUpdate, prune_primitive_mesh_requests)
            // Every mesh asset passes here, including the ones a glTF payload
            // brings, before the frame's render extraction reads them.
            .add_systems(
                PostUpdate,
                (withhold_empty_meshes, report_empty_meshes)
                    .chain()
                    .after(bevy::asset::AssetEventSystems),
            )
            .add_systems(
                Update,
                lathe::regenerate_patch_meshes
                    .after(lathe::relathe_changed)
                    .after(poll_pending_usd_meshes),
            )
            .add_systems(
                Update,
                (
                    lathe::retessellate_patch_meshes_on_quality_change
                        .after(lathe::regenerate_patch_meshes),
                    retessellate_primitive_meshes_on_quality_change
                        .after(lathe::retessellate_patch_meshes_on_quality_change),
                    refresh_curve_meshes_on_stage_or_quality_change
                        .after(retessellate_primitive_meshes_on_quality_change),
                ),
            )
            .add_systems(
                Update,
                (
                    refresh_primitive_dimensions
                        .run_if(bevy::ecs::schedule::common_conditions::on_message::<UsdSceneChangeBatch>)
                        .after(drain_usd_projection)
                        .before(poll_pending_usd_meshes),
                    poll_pending_usd_meshes
                        .run_if(any_pending_usd_meshes)
                        .after(drain_usd_projection),
                    resolve_point_instancer_meshes
                        .run_if(point_instance_render_inputs_changed)
                        .after(poll_pending_usd_meshes)
                        .after(retessellate_primitive_meshes_on_quality_change),
                    hide_point_instancer_prototypes
                        .run_if(point_instancer_visibility_inputs_changed)
                        .after(drain_usd_projection),
                )
                    .in_set(UsdVisualProjectionSet),
            );
    }
}

impl Plugin for UsdProjectionPlugin {
    fn build(&self, app: &mut App) {
        // USD mesh and light projection consumes the authoritative graphics
        // settings. Initialise the documented default at this boundary so
        // projectors never invent a separate quality profile.
        app.init_resource::<lunco_render::RenderingQualitySettings>();
        use lunco_usd_bevy_core::live_edit::{UsdLiveEditOwner, UsdLiveEditRegistry};
        app.init_resource::<UsdLiveEditRegistry>();
        app.world_mut()
            .resource_mut::<UsdLiveEditRegistry>()
            .register(UsdLiveEditOwner::new(
                "usd-visibility",
                claims_visibility_edit,
                None,
                refresh_visibility,
            ));
        app.init_resource::<UsdMeshAssets>()
            .register_type::<SharedMeshAsset>()
            .add_message::<AssetEvent<Mesh>>();
        app.add_plugins((
            UsdScenePlugin,
            lunco_usd_bevy_camera::UsdCameraPlugin,
            lunco_usd_bevy_light::UsdLightPlugin,
        ))
        .init_resource::<UsdPendingChildAdmissions>()
        .configure_sets(
            Update,
            (
                lunco_usd_bevy_scene::UsdPrimProjectionSet,
                UsdVisualProjectionSet,
                lunco_usd_bevy_camera::UsdCameraProjectionSet,
            )
                .chain(),
        );

        // Core glTF/USD scene component types. The workspace runs bevy with
        // `default-features = false`, so bevy's `reflect_auto_register` is OFF
        // and these are NOT auto-registered. Any glTF `WorldAssetRoot` we spawn (USD
        // payload overlay, terrain, rovers) is deserialized via
        // `Scene::write_to_world_with`, which panics on the first unregistered
        // component type. Register the bounded set a glTF scene can contain so
        // the registry is complete WITHOUT pulling the inventory-based
        // auto-register closure into the link (it overflowed clang's command
        // line — see the bevy dep note in `lunco-luncosim/Cargo.toml`).
        app.register_type::<Transform>()
            .register_type::<GlobalTransform>()
            .register_type::<Visibility>()
            .register_type::<InheritedVisibility>()
            .register_type::<ViewVisibility>()
            .register_type::<Name>()
            .register_type::<ChildOf>()
            .register_type::<Children>()
            .register_type::<bevy::camera::primitives::Aabb>()
            .register_type::<Mesh3d>()
            // NOTE: `MeshMaterial3d<StandardMaterial>` used to be registered here for
            // the glTF-scene deserializer. It is `bevy_pbr` — unnameable in this crate
            // now — and Bevy's own `MaterialPlugin<StandardMaterial>` (added by
            // `PbrPlugin`) already registers it in every render build, which is the
            // only build where a glTF scene carries one.
            // Skinned/morph meshes — glTF rover payloads are skinned.
            .register_type::<bevy::mesh::skinning::SkinnedMesh>()
            .register_type::<bevy::mesh::morph::MorphWeights>()
            .register_type::<bevy::mesh::morph::MeshMorphWeights>()
            // Lights the glTF loader may embed (USD-authored lights take a
            // separate path, but a glTF can carry its own).
            .register_type::<DirectionalLight>()
            .register_type::<PointLight>()
            .register_type::<SpotLight>()
            .register_type::<bevy::gltf::GltfExtras>()
            .register_type::<bevy::gltf::GltfSceneExtras>()
            .register_type::<bevy::gltf::GltfMeshExtras>()
            .register_type::<bevy::gltf::GltfMeshName>()
            // bevy 0.19: the glTF loader also stamps the scene name on spawned
            // roots — unregistered, `world_instance_spawner_system` PANICS the
            // frame a glb component (habitat, lander) instantiates.
            .register_type::<bevy::gltf::GltfSceneName>()
            .register_type::<bevy::gltf::GltfMaterialExtras>()
            .register_type::<bevy::gltf::GltfMaterialName>();
        app.init_asset::<UsdStageAsset>()
            .init_asset::<lunco_usd_bevy_stage::asset::UsdLayerReadReceipt>()
            .init_asset_loader::<UsdLoader>()
            // E1b: raw-source asset so a scene document's base layer can be read
            // through the same (web-ready) asset source the live world uses.
            .init_asset::<UsdSourceBytes>()
            .register_asset_loader(UsdSourceBytesLoader)
            .register_type::<UsdPrimPath>()
            .register_type::<lunco_core::UsdPrimKind>()
            .register_type::<UsdAnimated>()
            .register_type::<UsdResetXformStack>()
            // The retained NurbsPatch definition + its parametric layer. Registered
            // (not merely derived) because registration is what makes them reachable
            // from a script: `set(id, "UsdLathe.profile.exit_radius", 1.6)` resolves
            // through `AppTypeRegistry` by short type path. An unregistered component
            // fails there with `unknown type`, which is exactly the error the old
            // `set(me, "NurbsPatch.points", ...)` actuator died on.
            .register_type::<lathe::NurbsSurface>()
            .register_type::<lathe::UsdLathe>()
            .register_type::<lathe::LatheProfile>()
            .init_resource::<UsdVisualProjectionSettings>()
            .init_resource::<UsdProjectionWorkBudget>()
            .init_schedule(UsdProjectionPass)
            .edit_schedule(UsdProjectionPass, |schedule| {
                schedule.set_executor(SingleThreadedExecutor::new());
            })
            .add_systems(
                UsdProjectionPass,
                (
                    process_queued_usd_visuals.run_if(any_queued_usd_visuals),
                    admit_pending_usd_children.run_if(has_pending_usd_children),
                    detach_reset_xform_stack_prims,
                )
                    .chain(),
            )
            // The live canonical stages are main-thread `NonSend` resources
            // because OpenUSD `Stage` is `!Send`. Initial projection uses each
            // asset's worker-produced `UsdStageProjectionPlan`; this resource
            // serves authoring and incremental edits.
            .init_non_send::<canonical::CanonicalStages>()
            // The one "USD projection changed" signal every derived consumer
            // gates on. `PreUpdate` runs before the `Update` producers, so a
            // spawn is observed here the frame AFTER it is applied and the
            // view-model re-derives one frame later — the right trade for a
            // panel, not for anything a simulation step depends on.
            .add_observer(on_usd_prim_added)
            .add_observer(on_usd_prim_removed)
            .add_observer(on_cell_coord_added)
            // Rover/vehicle-mounted cameras: a nested `def Camera` is realised
            // as a grid-direct follower. `resolve` rigs it once during load; `follow`
            // tracks the mount each frame, before transform propagation.
            // Parametric lathes: a `UsdLathe` edit rewrites its editable
            // `NurbsSurface` definition. The filter is `Changed`, so a scene
            // nobody edits iterates nothing. `UsdVisualPlugin` orders its mesh
            // rebuild after this system, so an edit reaches the mesh in the
            // same frame.
            .add_systems(Update, lathe::relathe_changed)
            // `sync_usd_visuals` runs only on frames where a stage's
            // `LoadedWithDependencies` event was emitted. Idle frames
            // skip it entirely (run-condition short-circuits).
            .add_systems(
                Update,
                (
                    // Initial projection is served by the worker-produced plan.
                    // This system only rebuilds the !Send live stage after an
                    // authored asset modification, when incremental readers need
                    // the new document.
                    canonical::sync_canonical_stages.run_if(
                        bevy::ecs::schedule::common_conditions::on_message::<
                            AssetEvent<UsdStageAsset>,
                        >,
                    ),
                    sync_usd_visuals
                        .run_if(
                            bevy::ecs::schedule::common_conditions::on_message::<
                                AssetEvent<UsdStageAsset>,
                            >,
                        )
                        .after(canonical::sync_canonical_stages)
                        .in_set(UsdSceneSyncSet),
                    drain_usd_projection
                        .run_if(
                            any_queued_usd_visuals
                                .or_else(has_pending_usd_children)
                                .or_else(has_reset_xform_stack_work),
                        )
                        .after(sync_usd_visuals)
                        .in_set(lunco_usd_bevy_scene::UsdPrimProjectionSet),
                    ensure_point_instancer_prototypes
                        .run_if(point_instancer_structure_changed)
                        .after(drain_usd_projection)
                        .in_set(UsdVisualProjectionSet),
                    // The other half of the same queue: `sync_usd_visuals` drains
                    // prims whose stage arrived, this one drains prims whose stage
                    // never will. Both must exist or the queue has an outcome it
                    // cannot leave.
                    // Upgrades parked runtime-instance descendants to a
                    // hierarchical `Derived` id (gap G2/B.1) once their root id
                    // is allocated. Cheap: the query is empty unless a runtime
                    // spawn is mid-flight.
                    resolve_usd_instance_identities,
                ),
            );
        app.add_systems(
            Update,
            refresh_standard_surface_material_intents
                .after(drain_usd_projection)
                .before(lunco_render::LookRebind)
                .in_set(UsdVisualProjectionSet)
                .run_if(bevy::ecs::schedule::common_conditions::on_message::<UsdSceneChangeBatch>),
        );
    }
}

/// Main-thread handle for one asynchronous CPU-generated USD mesh build.
///
/// The task owns only Send-safe extracted data. The live OpenUSD stage remains
/// on the main thread and is never captured by the worker.
#[derive(Component)]
struct PendingUsdMesh {
    build: PendingUsdMeshBuild,
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    path: SdfPath,
    /// Composed geometry is read from the canonical stage and must be
    /// discarded if that stage changes before the worker result lands.
    canonical_generation: u64,
    profile: lunco_render::RenderQualityProfile,
}

enum PendingUsdMeshBuild {
    Primitive(PrimitiveMeshRequest),
    Nurbs(Task<Option<Mesh>>),
}

/// Last mesh inherited from a point-instance prototype. A different current
/// handle is an entity-specific edit and must not be replaced by prototype sync.
#[derive(Component)]
struct PointInstanceMeshBinding(AssetId<Mesh>);

/// Main-thread budget for USD structural projection.
///
/// Canonical OpenUSD stages are `!Send` and Bevy render assets are main-thread
/// resources, so projection cannot be moved wholesale to a worker. This
/// resource paces main-thread work in bounded batches until the scene is
/// admitted. Time is measured in wall clock because prim projection cost is
/// not uniform; a prim may overshoot the time budget because its USD read and
/// binding are atomic. The item limit also bounds the deferred command batch.
/// CPU geometry that can be detached from the `!Send` stage is dispatched to
/// the async compute pool instead of extending this main-thread slice.
#[derive(Resource, Debug, Clone, Copy)]
pub struct UsdVisualProjectionSettings {
    /// Maximum time the projector may start work in one `Update` pass.
    ///
    /// A zero budget is invalid and is reported by the projector rather than
    /// silently changing the pacing contract.
    pub frame_budget: std::time::Duration,
    /// Maximum number of queued prims bound in one `Update` pass.
    ///
    /// The time budget bounds the projector body, but Bevy applies the
    /// recorded structural commands after the system returns. This item cap
    /// keeps that deferred command batch bounded even when individual prims
    /// bind quickly.
    pub max_prim_work_items_per_update: usize,
    /// Maximum time spent admitting deferred direct children in one `Update`.
    pub child_spawn_budget: std::time::Duration,
    /// Maximum number of child entities admitted in one `Update`.
    pub max_child_spawns_per_update: usize,
    /// Multiplier for these limits during an admitted scene transition.
    pub loading_budget_scale: std::num::NonZeroU32,
}

impl Default for UsdVisualProjectionSettings {
    fn default() -> Self {
        Self {
            // Bound both prim binding time and the resulting deferred command
            // batch. The independent child cap bounds its own later command
            // flush after the admission system returns.
            frame_budget: std::time::Duration::from_millis(4),
            max_prim_work_items_per_update: 128,
            child_spawn_budget: std::time::Duration::from_millis(1),
            max_child_spawns_per_update: 128,
            loading_budget_scale: std::num::NonZeroU32::new(3).unwrap(),
        }
    }
}

#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct UsdProjectionPass;

/// Per-update accounting shared by every parent/child pass. It contains no
/// scene identity and resets before each admitted projection update.
#[derive(Resource, Default)]
struct UsdProjectionWorkBudget {
    limits: UsdVisualProjectionSettings,
    prim_work: usize,
    child_spawns: usize,
    prim_elapsed: std::time::Duration,
    child_elapsed: std::time::Duration,
    progress: usize,
}

/// Continue through committed parents while the same update's budgets permit.
/// Each pass flushes parent binding, child admission and reset-stack reparenting
/// before the next pass reads the hierarchy. The combined wall limit also
/// accounts for schedule and command-flush time between atomic batches.
fn drain_usd_projection(world: &mut World) {
    let _span = bevy::log::info_span!("usd_projection_update").entered();
    let settings = *world.resource::<UsdVisualProjectionSettings>();
    // Initial projection gates admission of the new scene. Spend a larger,
    // still bounded slice before returning to the host's status and input.
    let loading = world
        .get_resource::<lunco_core::SceneTransitionCoordinator>()
        .is_some_and(|coordinator| coordinator.active().is_some());
    let mut limits = settings;
    if loading {
        let scale = settings.loading_budget_scale.get();
        limits.frame_budget = settings.frame_budget.saturating_mul(scale);
        limits.child_spawn_budget = settings.child_spawn_budget.saturating_mul(scale);
        limits.max_prim_work_items_per_update = settings
            .max_prim_work_items_per_update
            .saturating_mul(scale as usize);
        limits.max_child_spawns_per_update = settings
            .max_child_spawns_per_update
            .saturating_mul(scale as usize);
    }
    if limits.frame_budget.is_zero()
        || limits.max_prim_work_items_per_update == 0
        || limits.child_spawn_budget.is_zero()
        || limits.max_child_spawns_per_update == 0
    {
        error!(
            "[usd-bevy] USD visual projection requires non-zero prim and child work budgets; refusing invalid configuration"
        );
        return;
    }
    *world.resource_mut::<UsdProjectionWorkBudget>() = UsdProjectionWorkBudget {
        limits,
        ..Default::default()
    };
    let started = web_time::Instant::now();
    loop {
        let before = world.resource::<UsdProjectionWorkBudget>().progress;
        world.run_schedule(UsdProjectionPass);
        if world.resource::<UsdProjectionWorkBudget>().progress == before
            || started.elapsed()
                >= limits
                    .frame_budget
                    .saturating_add(limits.child_spawn_budget)
        {
            break;
        }
    }
    let budget = world.resource::<UsdProjectionWorkBudget>();
    debug!(
        prim_work = budget.prim_work,
        child_spawns = budget.child_spawns,
        elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0,
        "[usd-bevy] completed bounded projection update"
    );
}

/// Stable continuation queue for a prim's direct children.
///
/// Admission runs after the projection system's deferred commands commit, so
/// newly discovered children can use their parent's projected identity in the
/// same update. A subsequent bounded pass can project those children.
#[derive(Resource, Default)]
struct UsdPendingChildAdmissions {
    ready: std::collections::BTreeSet<(String, Entity)>,
    counts_by_parent: std::collections::HashMap<Entity, usize>,
    live_child_keys_by_parent: std::collections::HashMap<Entity, PendingLiveChildKeys>,
}

#[derive(Default)]
struct PendingLiveChildKeys {
    keys: std::collections::HashSet<(AssetId<UsdStageAsset>, String)>,
    entities: std::collections::HashSet<Entity>,
}

impl UsdPendingChildAdmissions {
    fn enqueue(&mut self, parent: Entity, child_path: &SdfPath) -> bool {
        let key = (child_path.as_str().to_owned(), parent);
        if !self.ready.insert(key) {
            return false;
        }
        *self.counts_by_parent.entry(parent).or_default() += 1;
        true
    }

    fn pop_first_ready(&mut self) -> Option<(String, Entity)> {
        self.ready.pop_first()
    }

    fn has_parent(&self, parent: Entity) -> bool {
        self.counts_by_parent.contains_key(&parent)
    }

    /// Mark one child complete and return whether it was the parent's last.
    fn finish_child(&mut self, parent: Entity) -> bool {
        let Some(count) = self.counts_by_parent.get_mut(&parent) else {
            return false;
        };
        *count -= 1;
        if *count == 0 {
            self.counts_by_parent.remove(&parent);
            self.live_child_keys_by_parent.remove(&parent);
            true
        } else {
            false
        }
    }

    fn refresh_live_child_keys(
        &mut self,
        parent: Entity,
        keys: std::collections::HashSet<(AssetId<UsdStageAsset>, String)>,
        entities: std::collections::HashSet<Entity>,
    ) {
        self.live_child_keys_by_parent
            .insert(parent, PendingLiveChildKeys { keys, entities });
    }

    fn needs_live_child_key_refresh(
        &self,
        parent: Entity,
        children_changed: bool,
        children: Option<&Children>,
    ) -> bool {
        let Some(cache) = self.live_child_keys_by_parent.get(&parent) else {
            return true;
        };
        if !children_changed {
            return false;
        }
        let Some(children) = children else {
            return !cache.entities.is_empty();
        };
        children.len() != cache.entities.len()
            || children
                .iter()
                .any(|child| !cache.entities.contains(&child))
    }

    fn insert_live_child_key(
        &mut self,
        parent: Entity,
        stage_id: AssetId<UsdStageAsset>,
        path: String,
    ) -> bool {
        self.live_child_keys_by_parent
            .get_mut(&parent)
            .is_some_and(|cache| cache.keys.insert((stage_id, path)))
    }

    fn register_child_entity(&mut self, parent: Entity, child: Entity) {
        if let Some(cache) = self.live_child_keys_by_parent.get_mut(&parent) {
            cache.entities.insert(child);
        }
    }

    /// Discard all remaining child work for a parent that failed or went stale.
    fn discard_parent(&mut self, parent: Entity) {
        self.ready
            .retain(|(_, queued_parent)| *queued_parent != parent);
        self.counts_by_parent.remove(&parent);
        self.live_child_keys_by_parent.remove(&parent);
    }
}

/// A USD instance member's *role*: its prim path relative to the instance root.
/// `/SolarPanel` + `/SolarPanel/Frame/Bolt` → `Frame/Bolt`. Falls back to the
/// full (leading-slash-trimmed) path if the prefix doesn't match.
fn instance_role(root_path: &str, prim_path: &str) -> String {
    prim_path
        .strip_prefix(root_path)
        .map(|s| s.trim_start_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| prim_path.trim_start_matches('/').to_string())
}

/// Select the identity scope for one projected USD prim.
///
/// Render-only previews and descendants of runtime-spawned instances are local
/// entities. Authored live-scene prims derive deterministic content identity
/// only when the asset server can provide their stable source path.
fn usd_projection_provenance(
    preview_only: bool,
    inherited_member: bool,
    source: Option<String>,
    resolved_path: &str,
) -> Option<lunco_core::Provenance> {
    if preview_only || inherited_member {
        Some(lunco_core::Provenance::Local)
    } else {
        source.map(|source| lunco_core::Provenance::Content {
            namespace: "usd".into(),
            source,
            path: resolved_path.into(),
        })
    }
}

/// Translates a single USD prim into Bevy/big_space/avian components on
/// `entity`. The caller has already verified that the stage is loaded.
///
/// **Steady-state cost: zero** — this is invoked exactly once per projection
/// generation, by `process_queued_usd_visuals` after the entity's queue marker
/// has been admitted. The `Add<UsdPrimPath>` observer and the loaded-stage event
/// only publish that marker; they do not read or instantiate USD.
///
/// 1. Looks up the prim's attributes through the composed reader selected by
///    the stage generation: the worker-produced plan initially, then the live
///    canonical stage after an authored change.
/// 2. Creates a mesh based on prim type (Cube, Cylinder, Sphere), or schedules
///    detached CPU geometry through the async mesh phase. Procedural camera
///    backgrounds are the explicit exception: they are render intents only and
///    never create or schedule a mesh.
/// 3. Applies the prim's transform (position + rotation + scale).
/// 4. Spawns each prim child below its USD parent. A top-level child of the
///    nested scene Grid carries its own `CellCoord`; deeper descendants remain
///    ordinary children rooted in the prim's low-precision subtree.
/// 5. Marks the entity with `UsdSceneProjected` to prevent re-processing.
///
/// Custom shader looks (solar panels, blueprint grids, etc.) are applied by
/// the independent `lunco-usd-sim-shader` projector after this scene projection.
#[allow(clippy::too_many_arguments)]
fn instantiate_usd_prim(
    entity: Entity,
    prim_path: &UsdPrimPath,
    existing_vis: Option<&Visibility>,
    existing_tf: Option<&Transform>,
    placement: Option<Transform>,
    inherited_member: Option<&UsdInstanceMember>,
    parent_grid: Option<&Grid>,
    preview_only: bool,
    commands: &mut Commands,
    stages: &Assets<UsdStageAsset>,
    canonical: &CanonicalStages,
    asset_server: &AssetServer,
    twin_roots: Option<&lunco_assets_core::TwinRoots>,
    meshes: &mut Assets<Mesh>,
    primitives: &mut UsdMeshAssets,
    quality: lunco_render::RenderQualityProfile,
    presents_scene_assets: bool,
    presents_geometry: bool,
    live_child_keys: &mut std::collections::HashSet<(Entity, AssetId<UsdStageAsset>, String)>,
    pending_children: &mut UsdPendingChildAdmissions,
) {
    let id = prim_path.stage_handle.id();
    let Some(stage_asset) = stages.get(&prim_path.stage_handle) else {
        warn!(
            "[usd-bevy] no stage asset for {} — skipping visual instantiate",
            prim_path.path
        );
        return;
    };
    let (reader, stage_generation) = canonical.reader_for(id, stage_asset);
    instantiate_usd_prim_from_reader(
        &reader,
        entity,
        prim_path,
        existing_vis,
        existing_tf,
        placement,
        inherited_member,
        parent_grid,
        preview_only,
        commands,
        asset_server,
        twin_roots,
        meshes,
        primitives,
        quality,
        presents_scene_assets,
        presents_geometry,
        stage_generation,
        live_child_keys,
        pending_children,
    );
}

/// The visual extractor body over a composed [`UsdRead`] source.
/// Initial scene materialisation uses the worker-produced
/// [`UsdStageProjectionPlan`]; the canonical [`StageView`] is used explicitly
/// for later live edits. It maps one composed USD prim to its Bevy visual
/// components (mesh, material, light, camera, transform, and authored markers).
#[allow(clippy::too_many_arguments)]
fn instantiate_usd_prim_from_reader<R: UsdRead>(
    reader: &R,
    entity: Entity,
    prim_path: &UsdPrimPath,
    existing_vis: Option<&Visibility>,
    existing_tf: Option<&Transform>,
    placement: Option<Transform>,
    inherited_member: Option<&UsdInstanceMember>,
    parent_grid: Option<&Grid>,
    preview_only: bool,
    commands: &mut Commands,
    asset_server: &AssetServer,
    twin_roots: Option<&lunco_assets_core::TwinRoots>,
    meshes: &mut Assets<Mesh>,
    primitives: &mut UsdMeshAssets,
    quality: lunco_render::RenderQualityProfile,
    // Whether this app presents glTF scenes. A headless runtime is data-only:
    // it has no `WorldAsset` store, and a scene-mode asset is presentation
    // (hierarchy, materials, lights), so it keeps its placeholder there.
    // Mesh-mode assets, which colliders use, load in every runtime.
    presents_scene_assets: bool,
    presents_geometry: bool,
    stage_generation: u64,
    live_child_keys: &mut std::collections::HashSet<(Entity, AssetId<UsdStageAsset>, String)>,
    pending_children: &mut UsdPendingChildAdmissions,
) {
    let convention = match stage_convention(reader) {
        Ok(convention) => convention,
        Err(error) => {
            error!(
                "[usd-bevy] stage has invalid convention metadata: {error}; refusing visual projection"
            );
            fail_usd_projection(entity, error.to_string(), pending_children, commands);
            return;
        }
    };
    {
        // Resolve the empty scene-root sentinel against the live composed
        // stage, then publish the concrete path for every downstream projector.
        let resolved_path = match resolve_stage_prim_path(reader, &prim_path.path) {
            Some(path) => {
                if prim_path.path.is_empty() {
                    // `try_insert` (not `.insert`): one of these prims may have been
                    // despawned between sync's iterate (above) and ApplyDeferred — the
                    // moonbase autoload vs first-run scene race is the canonical case.
                    // See `sync_usd_visuals`'s panic-safe note below.
                    commands.entity(entity).try_insert(UsdPrimPath {
                        stage_handle: prim_path.stage_handle.clone(),
                        path: path.clone(),
                    });
                }
                path
            }
            None => {
                let message = format!(
                    "stage for {} has no `defaultPrim`; visual projection refused",
                    prim_path.stage_handle.id()
                );
                error!("[usd] {message}");
                commands.entity(entity).try_insert((
                    UsdSceneProjectionFailed(message.clone()),
                    Visibility::Hidden,
                ));
                lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
                return;
            }
        };
        let sdf_path = match SdfPath::new(&resolved_path) {
            Ok(path)
                if path.is_abs()
                    && !path.is_property()
                    && (path.is_abs_root() || reader.has_prim(&path)) =>
            {
                path
            }
            _ => {
                let message = format!(
                    "scene projection target `{resolved_path}` is not an existing absolute USD prim"
                );
                fail_usd_projection(entity, message, pending_children, commands);
                return;
            }
        };
        project_usd_prim_kind(reader, &sdf_path, entity, commands);
        project_part_merge(reader, &sdf_path, entity, commands);
        project_spawnable_selectable(reader, &sdf_path, entity, commands);

        // M1 identity (Ph1). Three projection scopes:
        //
        //  * **Presentation preview** (`preview_only`): a render-only view may
        //    project the same stage as the live scene, so it must never acquire
        //    the authored scene's deterministic identity. Local provenance is
        //    the core identity contract for non-networked presentation state.
        //  * **Descendant of a runtime-spawned instance** (`inherited_member`):
        //    a palette/API spawn of the same asset composes identical prim
        //    paths, so a `Content` id would collide across instances (gap
        //    G2/B.1). Park it as `Provenance::Local` now and let
        //    `resolve_usd_instance_identities` upgrade it to a deterministic
        //    `Derived` id (parent = the instance root's unique, replicated id;
        //    role = path relative to the root) once that root id is allocated.
        //    The root id isn't minted yet during this synchronous instantiation,
        //    so the upgrade must be deferred.
        //
        //  * **Authored scene prim** (and the instance root itself): stamp the
        //    deterministic `Provenance::Content`. The `source` is the stage's
        //    **stable logical asset path** (NOT the content-hash `AssetId` —
        //    D3b in DECISIONS.md), so the same prim derives the same
        //    `GlobalEntityId` on every peer. The instance root *also* takes a
        //    `Content` stamp here, but session identity admission ignores it
        //    (the root carries `SkipContentStamp` → authoritative id). A stage
        //    with no stable source path receives no content provenance and
        //    therefore no derived identity.
        let source = if preview_only || inherited_member.is_some() {
            None
        } else {
            match asset_server.get_path(prim_path.stage_handle.id()) {
                Some(path) => match lunco_assets_core::stable_source_path(&path, twin_roots) {
                    Ok(source) => Some(source),
                    Err(error) => {
                        fail_usd_projection(
                            entity,
                            format!("USD source identity is unavailable: {error}"),
                            pending_children,
                            commands,
                        );
                        return;
                    }
                },
                None => None,
            }
        };
        if let Some(provenance) = usd_projection_provenance(
            preview_only,
            inherited_member.is_some(),
            source,
            &resolved_path,
        ) {
            commands.entity(entity).try_insert(provenance);
        }

        // Skip inactive prims
        let active = match reader.is_active(&sdf_path) {
            Ok(active) => active,
            Err(error) => {
                let message = format!(
                    "{} cannot resolve native activity: {error}",
                    sdf_path.as_str()
                );
                commands.entity(entity).try_insert((
                    UsdSceneProjectionFailed(message.clone()),
                    Visibility::Hidden,
                ));
                lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
                return;
            }
        };
        if !active {
            commands
                .entity(entity)
                .try_insert((UsdSceneProjected, Visibility::Hidden));
            return;
        }

        let (animated, resets_stack) =
            match prim_is_animated(reader, &sdf_path).and_then(|animated| {
                reader
                    .resets_xform_stack(&sdf_path)
                    .map(|resets| (animated, resets))
                    .map_err(|error| error.to_string())
            }) {
                Ok(facts) => facts,
                Err(error) => {
                    let message = error.to_string();
                    commands.entity(entity).try_insert((
                        UsdSceneProjectionFailed(message.clone()),
                        Visibility::Hidden,
                    ));
                    lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
                    return;
                }
            };

        // Get prim type (Cube, Cylinder, Sphere, etc.)
        let prim_type = reader.type_name(&sdf_path);
        if prim_type.as_deref() == Some("SkelRoot") {
            commands
                .entity(entity)
                .try_insert(lunco_usd_bevy_scene::UsdSkelRoot);
        } else {
            commands
                .entity(entity)
                .try_remove::<lunco_usd_bevy_scene::UsdSkelRoot>();
        }

        // `UsdGeomPointInstancer` is an aggregate, not a Gprim. Its required
        // arrays and prototype relationship are decoded by the shared USD
        // reader, then projected into render-free instance children. The
        // children receive their prototype mesh/material handles after the
        // normal prototype prim has finished loading, which lets Bevy's
        // automatic instancing batch equal copies without changing authored
        // prototype-local coordinates.
        if prim_type.as_deref() == Some("PointInstancer") {
            if let Some(attribute) = point_instancer_array_time_samples(reader, &sdf_path) {
                let message = format!(
                    "{} has time-sampled {attribute}; animated PointInstancer arrays are not yet supported by the visual projection",
                    sdf_path.as_str()
                );
                error!("[usd-bevy] {message}");
                commands.entity(entity).try_insert((
                    UsdSceneProjectionFailed(message.clone()),
                    Visibility::Hidden,
                ));
                lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
                return;
            }
            let instances = match read_point_instancer(reader, &sdf_path, 0.0) {
                Ok(instances) => instances,
                Err(error) => {
                    let message = format!(
                        "{} has malformed UsdGeomPointInstancer data: {error}",
                        sdf_path.as_str()
                    );
                    error!("[usd-bevy] {message}");
                    commands.entity(entity).try_insert((
                        UsdSceneProjectionFailed(message.clone()),
                        Visibility::Hidden,
                    ));
                    lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
                    return;
                }
            };
            if let Err(error) = project_point_instancer(
                reader,
                entity,
                &sdf_path,
                &prim_path.stage_handle,
                instances,
                commands,
            ) {
                let message = format!(
                    "{} cannot project its UsdGeomPointInstancer prototypes: {error}",
                    sdf_path.as_str()
                );
                error!("[usd-bevy] {message}");
                commands.entity(entity).try_insert((
                    UsdSceneProjectionFailed(message.clone()),
                    Visibility::Hidden,
                ));
                lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
                return;
            }
        }

        // A procedural camera background is an Xform-level appearance intent,
        // not a USD gprim. Read the authored contract once at the USD
        // projection boundary and let the existing render-free marker carry it
        // to the shader binder. Geometry dispatch below is therefore never
        // entered for the background owner.
        let procedural_skybox = reader.has_api_schema(&sdf_path, "LunCoProceduralSkyAPI");
        if procedural_skybox && prim_type.as_deref() != Some("Xform") {
            let message = format!(
                "{} applies `LunCoProceduralSkyAPI` to `{}`; the intent must be on an Xform",
                sdf_path.as_str(),
                prim_type.as_deref().unwrap_or("untyped prim")
            );
            error!("[usd-bevy] {message}");
            commands.entity(entity).try_insert((
                UsdSceneProjectionFailed(message.clone()),
                Visibility::Hidden,
            ));
            lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
            return;
        }
        if procedural_skybox && !preview_only {
            commands.entity(entity).try_insert(ProceduralSkybox);
        } else {
            commands.entity(entity).try_remove::<ProceduralSkybox>();
        }

        // UsdLux light prims (`DistantLight` sun / `DomeLight` sky — see
        // `light.rs`, and `dome.rs` for a DomeLight that carries an HDRI). A
        // light produces no mesh; the shared transform path below still
        // applies, which is how a DistantLight gets its orientation from
        // `xformOp:rotateXYZ` — and how a DomeLight gets the rotation that
        // spins its environment.
        light::instantiate_light_prim(
            reader,
            &sdf_path,
            prim_type.as_deref(),
            commands,
            entity,
            asset_server,
            prim_path.stage_handle.id(),
            quality,
            if preview_only {
                light::LightProjectionScope::Preview
            } else {
                light::LightProjectionScope::Scene
            },
            twin_roots,
        );

        // UsdGeomCamera (`def Camera`) → camera intent (see `camera.rs`). The
        // render binding turns viewport intent into an inactive Bevy `Camera3d`
        // with a complete render graph; which one renders is Bevy's
        // `Camera::is_active`, chosen by the switch mechanism in `lunco-avatar`.
        // A camera nested under a moving prim rides it via the shared transform
        // path below + `ChildOf` propagation ("camera on a rover").
        // Browser previews use their dedicated off-screen camera. Translating
        // an authored preview camera here would register a live SceneCamera
        // and let the avatar arbiter switch the main window to it on reload.
        if !preview_only {
            let camera_outcome = lunco_usd_bevy_camera::camera::instantiate_camera_prim(
                reader,
                &sdf_path,
                prim_type.as_deref(),
                commands,
                entity,
                quality,
            );
            if matches!(
                camera_outcome,
                lunco_usd_bevy_camera::camera::CameraProjectionOutcome::Rejected
            ) {
                // The camera adapter has already published the terminal
                // failure marker and hidden the prim. Stop this projection
                // transaction before the shared transform/visibility commit
                // can overwrite that diagnostic or revive the invalid camera.
                return;
            }
        }

        // Horizon-map terrain self-shadowing (consumed by
        // `lunco-environment`'s horizon system). Authors opt a terrain prim
        // in with `custom bool lunco:terrain:horizonShadows = true`; the
        // bake grid is tunable via `int lunco:terrain:horizonMapResolution`.
        //
        // `lunco:terrain:horizonMapAzimuths` is deliberately NOT read: the
        // shadow path ray-marches a heightfield and has no azimuth slices.
        // It was parsed into a field nothing ever read — see
        // `lunco_core::HorizonShadowTerrain`.
        if reader
            .boolean(&sdf_path, "lunco:terrain:horizonShadows")
            .unwrap_or(false)
        {
            let mut cfg = lunco_core::HorizonShadowTerrain::default();
            let valid_resolution = match reader
                .scalar::<i32>(&sdf_path, "lunco:terrain:horizonMapResolution")
            {
                Some(0) => true,
                Some(r) if (2..=4096).contains(&r) => {
                    cfg.resolution = r as u32;
                    true
                }
                Some(r) => {
                    error!(
                        "[usd-bevy] {} has invalid horizonMapResolution = {r}; expected 0 or an integer in [2, 4096]",
                        sdf_path.as_str()
                    );
                    false
                }
                None if reader
                    .has_authored_attribute(&sdf_path, "lunco:terrain:horizonMapResolution") =>
                {
                    error!(
                        "[usd-bevy] {} has authored horizonMapResolution with an unsupported value type",
                        sdf_path.as_str()
                    );
                    false
                }
                None => true,
            };
            if valid_resolution {
                commands.entity(entity).try_insert(cfg);
            }
        }

        // Native effective visibility combines overall subtree pruning with
        // VisibilityAPI opinions for the prim's resolved purpose.
        let visibility = match reader.effective_visibility(&sdf_path) {
            Ok(visibility) => visibility,
            Err(error) => {
                let message = format!(
                    "{} cannot resolve native effective visibility: {error}",
                    sdf_path.as_str()
                );
                error!("[usd-bevy] {message}");
                commands.entity(entity).try_insert((
                    UsdSceneProjectionFailed(message.clone()),
                    Visibility::Hidden,
                ));
                lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
                return;
            }
        };
        let invisible = visibility == openusd_schemas::geom::PurposeVisibility::Invisible;

        // Placeholder for an async-loading glTF payload. Authors set
        // `bool lunco:placeholder = true` on a Cube prim that lives as
        // a sibling of an `Xform "Visual" (payload = @lunco://...@)`.
        // Third-party USD tools render it (they don't know our
        // attribute or the `lunco://` scheme); our pipeline starts
        // it `Visibility::Hidden` so the user doesn't see a brief
        // tan-cube flash before the photoreal glTF replaces it. Mesh
        // is still built — visibility is the toggle. (Future: reveal
        // on `AssetServer::load_state(...).is_failed()`.)
        let is_placeholder = reader
            .boolean(&sdf_path, "lunco:placeholder")
            .unwrap_or(false);
        if is_placeholder {
            commands.entity(entity).try_insert(AuthoredPlaceholder);
        } else {
            commands.entity(entity).try_remove::<AuthoredPlaceholder>();
        }

        // **Placeholder + payload pattern**: when a binary payload/reference
        // is present, we still build the primitive Cube/Sphere/Cylinder
        // mesh so the prim has a fallback visual until the glTF Scene
        // finishes loading. Once Bevy reports the Scene asset loaded,
        // the diagnostics plugin hides the primitive
        // Mesh3d so the photoreal glTF replaces it cleanly.
        //
        // Authors size the placeholder Cube ≈ glTF bbox; mismatched
        // scales briefly show a tan border around the rover during
        // loading and as fallback when the asset is missing.

        // Create mesh based on prim type and **spec-compliant** USD
        // attributes:
        //   * `Cube`     : `double size` (default 2.0) — UsdGeomCube
        //   * `Sphere`   : `double radius` (default 1.0) — UsdGeomSphere
        //   * `Cylinder` : `double radius`, `double height` — UsdGeomCylinder
        // Authors compose non-uniform dimensions via `xformOp:scale`
        // — exactly how Pixar USD / Houdini / Blender expect it.
        //
        // A Cube reads `size` and NOTHING else — `width`/`height`/`depth`
        // are not accepted on it (they are UsdGeomPlane's attributes, not
        // UsdGeomCube's). Non-uniform dimensions go through `xformOp:scale`.
        // Shape dimensions (+ their USD schema defaults) come from the
        // canonical `read_shape_dims` so the visual mesh and the avian
        // collider can't desync. Mesh-quality parameters come from the
        // Graphics profile — they're rendering-only and don't affect physics.
        // Visibility is presentation state, not geometry admission. Retain
        // initially hidden geometry so a live reveal never cooks a mesh.
        let primitive_shape = if !procedural_skybox
            && !matches!(
                prim_type.as_deref(),
                Some("Mesh") | Some("NurbsPatch") | Some("BasisCurves") | Some("NurbsCurves")
            ) {
            prim_type
                .as_deref()
                .and_then(|ty| read_shape_dims(reader, &sdf_path, ty))
        } else {
            None
        };
        let mut mesh_pending = false;
        let mut mesh_is_shared = false;
        let mesh_handle: Option<Handle<Mesh>> = if procedural_skybox {
            None
        } else if !presents_geometry {
            // A host without `UsdVisualPlugin` builds no meshes. A patch keeps
            // its editable definition, which scripts read and write through
            // reflection in every host.
            if prim_type.as_deref() == Some("NurbsPatch")
                && let Some((surface, lathe_params)) = read_nurbs_patch_surface(reader, &sdf_path)
            {
                let mut e = commands.entity(entity);
                e.try_insert(surface);
                if let Some(l) = lathe_params {
                    e.try_insert(l);
                }
            }
            None
        } else if prim_type.as_deref() == Some("Mesh") {
            // Native UsdGeomMesh: decode points/faceVertexIndices/normals/st
            // into a Bevy mesh. (Falls through to `None` — no fallback
            // primitive — if the topology attrs are missing/malformed.)
            let mesh = build_usd_mesh(reader, &sdf_path);
            if mesh.is_none()
                && authors_mesh_topology(reader, &sdf_path)
                && !is_procedural_terrain_visual_owner(reader, &sdf_path)
            {
                warn!(
                    "[usd-bevy] {}: the authored points and faces give no triangle, so nothing is \
                     drawn; author its geometry or remove it",
                    sdf_path.as_str()
                );
            }
            mesh_is_shared = mesh.is_some();
            mesh.map(|m| primitives.share(m, meshes))
        } else if prim_type.as_deref() == Some("NurbsPatch") {
            // Tensor-product rational surface — how USD spells a lathe, and the
            // only way to express a PARTIAL revolution (the gprims are complete
            // revolutions with no sweep-angle). `trimCurve:*` IS honoured; see the
            // fn doc.
            //
            // The patch's DEFINITION is retained on the entity rather than being
            // consumed and thrown away, which is what makes the surface editable at
            // all — `NurbsSurface` and `UsdLathe` are reflected components, so the
            // existing scripting bridge writes them with no new verb, and
            // `lunco-usd-bevy-lathe`'s `Changed`-filtered systems rebuild the mesh once per
            // edit instead of once per frame.
            if !has_authored_nurbs_trim(reader, &sdf_path) {
                if let Some((surface, lathe_params)) = read_nurbs_patch_surface(reader, &sdf_path) {
                    let task_surface = surface.clone();
                    let task = AsyncComputeTaskPool::get()
                        .spawn(async move { task_surface.mesh(quality) });
                    let mut e = commands.entity(entity);
                    // Publish the definition before the mesh arrives. The
                    // change-filtered lathe systems then retain their normal
                    // editable state, but have no Mesh3d yet and cannot repeat
                    // the worker's tessellation on the load frame.
                    e.try_insert((
                        surface,
                        PendingUsdMesh {
                            build: PendingUsdMeshBuild::Nurbs(task),
                            stage_id: prim_path.stage_handle.id(),
                            path: sdf_path.clone(),
                            canonical_generation: stage_generation,
                            profile: quality,
                        },
                        UsdSceneGeometryPending,
                    ));
                    mesh_pending = true;
                    if let Some(l) = lathe_params {
                        e.try_insert(l);
                    }
                }
                None
            } else {
                build_usd_nurbs_patch_mesh(reader, &sdf_path, quality).map(|(mesh, def)| {
                    if let Some((surface, lathe_params)) = def {
                        let mut e = commands.entity(entity);
                        e.try_insert(surface);
                        if let Some(l) = lathe_params {
                            e.try_insert(l);
                        }
                    }
                    meshes.add(mesh)
                })
            }
        } else if matches!(
            prim_type.as_deref(),
            Some("BasisCurves") | Some("NurbsCurves")
        ) {
            // A curve prim with `widths` is a renderable surface: an unoriented
            // curve is a swept tube, while a curve with standard normals is a
            // flat ribbon. A pure path (for example a camera rail carrying
            // `lunco:path:camera`) authors no `widths` and remains non-rendered.
            build_usd_curve_mesh(reader, &sdf_path, quality).map(|m| {
                commands.entity(entity).try_insert(UsdCurveMesh);
                meshes.add(m)
            })
        } else {
            match primitive_shape {
                // `xformOp:scale` handles non-uniform dimensions (applied to the
                // Transform below) — that is how UsdGeomCube spells a box.
                Some(shape) => {
                    let request = primitives.request(shape, quality);
                    commands.entity(entity).try_insert((
                        UsdPrimitiveMesh(shape),
                        PendingUsdMesh {
                            build: PendingUsdMeshBuild::Primitive(request),
                            stage_id: prim_path.stage_handle.id(),
                            path: sdf_path.clone(),
                            canonical_generation: stage_generation,
                            profile: quality,
                        },
                        UsdSceneGeometryPending,
                    ));
                    mesh_pending = true;
                    None
                }
                None => None,
            }
        };

        if primitive_shape.is_none() && mesh_handle.is_none() && !mesh_pending {
            commands.entity(entity).try_remove::<(
                Mesh3d,
                SharedMeshAsset,
                UsdPrimitiveMesh,
                UsdCurveMesh,
                PendingUsdMesh,
                UsdSceneGeometryPending,
            )>();
        }

        // The generated primitive runs along +Y; the basis turns it onto the
        // authored `axis` of the stage's frame (an `axis = "Z"` cylinder on a
        // Z-up stage stands along canonical +Y). Prim children inherit this
        // entity's frame, and a body or wheel is posed in it, so a shared frame
        // stays the authored pose and a child carries the basis and the mesh.
        // Shaders address an axial primitive by its mesh-local +Y either way.
        let geometry_basis = primitive_shape
            .and_then(|_| read_geometry_orientation(reader, &sdf_path))
            .map(|basis| basis.as_quat())
            .filter(|basis| !basis.abs_diff_eq(Quat::IDENTITY, 1e-6));
        let frame_is_shared =
            geometry_basis.is_some() && primitive_frame_is_shared(reader, &sdf_path);
        // Projecting a prim again despawns its children, a mounted mesh
        // included, so the previous target names no live child.
        commands.entity(entity).try_remove::<UsdVisualMeshTarget>();
        let mesh_mount = match geometry_basis {
            Some(basis) if frame_is_shared && mesh_pending => {
                let mount = commands
                    .spawn((
                        Name::new(format!("{}_visual", sdf_path.name().unwrap_or("primitive"))),
                        Transform::from_rotation(basis),
                        Visibility::Inherited,
                        InheritedVisibility::default(),
                        ViewVisibility::default(),
                        ChildOf(entity),
                    ))
                    .id();
                commands
                    .entity(entity)
                    .try_remove::<(Mesh3d, SharedMeshAsset, PbrLook)>()
                    .try_insert(UsdVisualMeshTarget(mount));
                Some(mount)
            }
            _ => None,
        };

        // Author the PBR appearance intent (`PbrLook`) with the USD
        // colour/textures. The intent is render-free scene state, independent
        // of mesh readiness: a worker-built mesh receives its authored
        // appearance before the task completes, and a host without
        // `UsdVisualPlugin` still projects it so simulation-clock policy can
        // read and write appearance it does not render.
        let appearance_without_mesh = !presents_geometry
            && (primitive_shape.is_some()
                || matches!(prim_type.as_deref(), Some("Mesh") | Some("NurbsPatch")));
        let material_result = if let Some(ref m) = mesh_handle {
            if mesh_is_shared {
                commands.entity(entity).try_insert(SharedMeshAsset);
            } else {
                commands.entity(entity).try_remove::<SharedMeshAsset>();
            }
            apply_standard_material(
                reader,
                &sdf_path,
                m,
                &mut commands.entity(entity),
                asset_server,
                prim_path.stage_handle.id(),
                twin_roots,
                presents_geometry,
            )
        } else if mesh_pending
            || appearance_without_mesh
            || is_procedural_terrain_visual_owner(reader, &sdf_path)
        {
            // DEM terrain is projected as an Xform and receives its mesh later from
            // lunco-terrain-surface. Preserve the authored USD appearance contract
            // across that asynchronous geometry boundary; the terrain assembler is
            // render-free and must not choose a second material itself.
            apply_standard_material_intent(
                reader,
                &sdf_path,
                &mut commands.entity(mesh_mount.unwrap_or(entity)),
                asset_server,
                prim_path.stage_handle.id(),
                twin_roots,
                presents_geometry,
            )
        } else {
            Ok(())
        };
        if let Err(err) = material_result {
            let message = format!(
                "{} has malformed authored material attribute `{}`",
                sdf_path.as_str(),
                err.attribute
            );
            error!("[usd-bevy] {message}");
            if let Some(mount) = mesh_mount {
                commands.entity(mount).try_despawn();
            }
            commands
                .entity(entity)
                .try_remove::<(
                    Mesh3d,
                    PbrLook,
                    PendingUsdMesh,
                    UsdSceneGeometryPending,
                    UsdVisualMeshTarget,
                )>()
                .try_insert((
                    UsdSceneProjectionFailed(message.clone()),
                    LiveSurfaceProjectionFailure(message.clone()),
                    Visibility::Hidden,
                ));
            lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
            return;
        }

        // There is deliberately NO "possessable" tag read here. The generic command
        // surface is authored by `Controls` and projected by the USD runtime; the
        // avatar domain owns the semantic vessel boundary and rejects its own
        // `Embodiment` endpoint before authority arbitration. No vehicle-class branch
        // belongs in this visual translator.

        // `ui:displayName` — the STANDARD UsdUI attribute for a prim's human
        // name (SceneGraphPrimAPI), the field every DCC shows in its outliner.
        // Deliberately not a `lunco:*` invention: USD already has a word for
        // "what this thing is called", so we read that word. Ingested as
        // [`Callsign`]; driver-facing UI (HUD title) prefers it over `Name`,
        // which carries the prim PATH and reads as plumbing on camera. Read on
        // ANY prim — habitats and trailers deserve names too.
        if let Some(display) = reader.text(&sdf_path, "ui:displayName") {
            let trimmed = display.trim();
            if !trimmed.is_empty() {
                commands
                    .entity(entity)
                    .try_insert(lunco_core::markers::Callsign(trimmed.to_string()));
            }
        }

        project_catalog_entry_id(reader, &sdf_path, entity, commands);

        // glTF / external-mesh branch.
        //
        // Read the authored binary `payload`/`references` directly from the
        // live composed prim stack. This render projection hands their
        // canonical URI to Bevy's `AssetServer` — the registered asset sources
        // (`lunco://` for library assets, `twin://` for Twin-local ones,
        // default `assets://` for
        // in-tree paths) handle the lookup.
        //
        // - `lunco:assetMode = "mesh"` (default `"scene"`): pull a
        //   single primitive out of the glTF and attach as `Mesh3d`.
        //   Used when the prim should also drive a physics collider —
        //   stays compatible with `lunco-usd-avian` mesh-collider
        //   pipelines.
        // - `lunco:assetMode = "scene"`: load the full glTF scene and
        //   attach as a `WorldAssetRoot` child. Preserves hierarchy,
        //   materials, and lights at the cost of being opaque to the
        //   USD prim-path tree.
        if let Some(asset_uri) = reader.binary_asset_uri(&sdf_path) {
            let asset_path = match lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
                asset_server,
                prim_path.stage_handle.id(),
                &asset_uri,
                twin_roots,
                UsdRead::native_asset_paths(reader),
            ) {
                Ok(path) => path,
                Err(error) => {
                    let message = format!("{} binary asset rejected: {error}", sdf_path.as_str());
                    commands.entity(entity).try_insert((
                        UsdSceneProjectionFailed(message.clone()),
                        Visibility::Hidden,
                    ));
                    lunco_core::trigger_runtime_error(
                        commands,
                        "usd-visual-asset-resolution-failed",
                        message,
                    );
                    return;
                }
            };
            let mode = reader
                .text(&sdf_path, "lunco:assetMode")
                .unwrap_or_else(|| "scene".to_string());
            let label = reader.text(&sdf_path, "lunco:assetLabel");

            match mode.as_str() {
                "mesh" => {
                    let label = label.unwrap_or_else(|| "Mesh0/Primitive0".to_string());
                    let path = asset_path.clone().with_label(label);
                    let mesh_h: Handle<Mesh> = asset_server.load(path.clone());
                    // Single-mesh path keeps `lunco-usd-avian` collider
                    // construction unchanged — the entity ends up with
                    // a `Mesh3d` exactly like the Cube/Sphere branches.
                    if let Err(err) = apply_standard_material(
                        reader,
                        &sdf_path,
                        &mesh_h,
                        &mut commands.entity(entity),
                        asset_server,
                        prim_path.stage_handle.id(),
                        twin_roots,
                        presents_geometry,
                    ) {
                        error!(
                            "[usd-bevy] {} has malformed authored material attribute `{}`; no PbrLook was created",
                            sdf_path.as_str(),
                            err.attribute
                        );
                    }
                }
                _ if !presents_scene_assets => {}
                _ => {
                    let label = label.unwrap_or_else(|| "Scene0".to_string());
                    let path = asset_path.clone().with_label(label);
                    let scene_h: Handle<WorldAsset> = asset_server.load(path.clone());
                    // Mark the entity so the diagnostics plugin can drop the
                    // placeholder Mesh3d once this Scene
                    // finishes loading. The marker is harmless if the
                    // entity has no Mesh3d (e.g. `def Xform` without a
                    // primitive fallback).
                    commands
                        .entity(entity)
                        .try_insert(WorldAssetRoot(scene_h))
                        .try_insert(GlbPlaceholder)
                        .try_insert(PlaceholderAssetUri(path.to_string()));
                }
            }
        }

        // Full local transform: the authoritative USD `xformOpOrder` stack. An
        // omitted stack is the USD identity and preserves the code-set spawn
        // pose; malformed authored data rejects this prim instead of being guessed.
        let usd_tf = match local_transform_at(reader, &sdf_path, 0.0) {
            Ok(transform) => transform,
            Err(error) => {
                error!(
                    "[usd-bevy] {} has malformed authored transform; visual projection rejected: {}",
                    sdf_path.as_str(),
                    error
                );
                commands.entity(entity).try_insert((
                    UsdSceneProjectionFailed(error.to_string()),
                    Visibility::Hidden,
                ));
                return;
            }
        };
        // An authored stack owns the complete pose, including zero translation,
        // identity rotation and authored scale. The root of a spawned instance is
        // the exception: whoever spawned it owns its place, as a scene's own
        // translation and rotation of a referenced asset override the asset's, and
        // the asset keeps its scale. A primitive that alone uses its frame composes
        // its geometry basis exactly once onto that pose, not onto the previous
        // visual projection.
        let mut transform = match placement {
            Some(placement) => Transform {
                scale: usd_tf.map_or(placement.scale, |authored| authored.scale),
                ..placement
            },
            None => usd_tf.unwrap_or_else(|| existing_tf.cloned().unwrap_or_default()),
        };
        match geometry_basis.filter(|_| !frame_is_shared) {
            Some(basis) => {
                transform.rotation *= basis;
                commands
                    .entity(entity)
                    .try_insert(UsdPoseGeometryBasis(basis));
            }
            None => {
                commands.entity(entity).try_remove::<UsdPoseGeometryBasis>();
            }
        }
        lunco_usd_bevy_camera::camera::apply_camera_look_at(
            reader,
            &sdf_path,
            prim_type.as_deref(),
            &convention,
            &mut transform,
        );
        // Honour `token visibility = "invisible"` and the
        // `lunco:placeholder = true` author flag — both apply as
        // `Visibility::Hidden`.
        //
        // `invisible` is the ANCESTOR-RESOLVED answer (see where it is computed),
        // and that is load-bearing rather than redundant with Bevy's propagation.
        // Bevy lets a child holding `Visibility::Visible` override a hidden parent;
        // USD does not — an `invisible` ancestor PRUNES the subtree and no
        // descendant can re-reveal itself. Because every descendant re-walks and
        // reaches `Hidden` on its own, USD's rule holds no matter what Bevy's
        // propagation would have done.
        let final_vis = if invisible || is_placeholder {
            Visibility::Hidden
        } else {
            existing_vis.cloned().unwrap_or(Visibility::Inherited)
        };

        if !is_placeholder && !procedural_skybox {
            commands.entity(entity).try_insert(UsdVisualVisibility {
                authored: if invisible {
                    Visibility::Hidden
                } else {
                    Visibility::Visible
                },
                animated: attr_has_time_samples(reader, &sdf_path, "visibility"),
                failure: None,
            });
        }

        // The authored f64 translation is rounded here, once, into the stored
        // pair. Physics starts the body at the value kept beside that pair.
        let exact_translation = match grid_translation_d_at(reader, &sdf_path, 0.0) {
            Ok(translation) => translation,
            Err(error) => {
                error!(
                    "[usd-bevy] {} has a double-precision translation that cannot be represented by its authored xform stack: {}",
                    sdf_path.as_str(),
                    error
                );
                commands.entity(entity).try_insert((
                    UsdSceneProjectionFailed(error.to_string()),
                    Visibility::Hidden,
                ));
                return;
            }
        };
        let mut cell = None;
        if let Some(position) = exact_translation.filter(|_| placement.is_none()) {
            transform.translation = match parent_grid {
                Some(grid) => {
                    let (coordinate, local) = grid.translation_to_grid(position);
                    cell = Some(coordinate);
                    local
                }
                None => position.as_vec3(),
            };
            commands
                .entity(entity)
                .try_insert(lunco_spatial::ExactTranslation(position));
        }
        let spatial_projection = (
            transform,
            UsdSceneProjected,
            final_vis,
            InheritedVisibility::default(),
            ViewVisibility::default(),
        );
        let mut projected = commands.entity(entity);
        projected.try_insert(spatial_projection);
        match cell {
            Some(cell) => {
                projected.try_insert(cell);
            }
            // Without an authored translation the entity stays in its cell.
            None if parent_grid.is_some() => {
                projected.try_insert_if_new(CellCoord::default());
            }
            None => {}
        }

        // Tag entities carrying any authored animated channel (xform, visibility,
        // or a bound-shader/displayColor material input) for the animation adapter.
        // Unbound scene animation samples the interpolated physical timeline; an
        // explicit TimeBinding remains available to editor-owned playback.
        if animated {
            commands.entity(entity).try_insert(UsdAnimated::default());
        } else {
            commands.entity(entity).remove::<UsdAnimated>();
        }

        // UsdGeomXformable's `!resetXformStack!`: composition above already
        // yielded the sentinel-honouring LOCAL transform, but "ignores its
        // ancestors" is a statement about parentage, which only
        // `detach_reset_xform_stack_prims` can act on. Tag now, while the reader
        // is in hand — the ancestry it needs may not exist yet this frame.
        if resets_stack {
            commands.entity(entity).try_insert(UsdResetXformStack);
        } else {
            commands.entity(entity).remove::<UsdResetXformStack>();
        }

        // Tag a prim authoring `lunco:activeCamera` timeSamples as an editorial
        // camera track (doc 35): its keys drive `SetActiveCamera` cuts over time.
        // `bind_camera_tracks_to_preview` then binds it to the animation-preview
        // domain so the transport scrubs the cuts.
        if lunco_usd_bevy_camera::camera_track::prim_is_camera_track(reader, &sdf_path) {
            commands
                .entity(entity)
                .try_insert(lunco_usd_bevy_camera::camera_track::CameraTrack);
        }

        // Commit the direct-child portion of the hierarchy plan prepared by
        // the asset loader. Each child is itself admitted to the projection
        // queue and commits its own children when its turn arrives; walking
        // the whole subtree here would enqueue the same descendants once per
        // ancestor.
        commit_usd_children(
            entity,
            &prim_path.stage_handle,
            reader,
            &sdf_path,
            live_child_keys,
            pending_children,
            commands,
        );
    }
}

/// The initial visual projection is deliberately static. Reject time-sampled
/// PointInstancer arrays instead of sampling their default/initial value and
/// silently freezing a standards-valid animated asset.
fn point_instancer_array_time_samples<R: UsdRead>(
    reader: &R,
    path: &SdfPath,
) -> Option<&'static str> {
    [
        "positions",
        "protoIndices",
        "orientations",
        "orientationsf",
        "scales",
        "ids",
        "invisibleIds",
    ]
    .into_iter()
    .find(|attribute| reader.has_time_samples(path, attribute))
}

/// Project a standard point instancer into render-free children.
///
/// The first production renderer supported by this crate can share one mesh
/// and one material across direct-Gprim prototypes. A prototype subtree is
/// valid OpenUSD, but needs a flattened multi-mesh render batch and is rejected
/// here with an explicit projection failure until that renderer boundary is
/// implemented. This keeps unsupported authored structure visible instead of
/// silently drawing only part of a prototype.
fn project_point_instancer<R: UsdRead>(
    reader: &R,
    parent: Entity,
    path: &SdfPath,
    stage_handle: &Handle<UsdStageAsset>,
    instances: Vec<lunco_usd_bevy_core::point_instancer::UsdPointInstancePlan>,
    commands: &mut Commands,
) -> Result<(), String> {
    let prototype_paths = reader
        .rel_targets(path, "prototypes")
        .into_iter()
        .map(|prototype| prototype.to_string())
        .collect::<Vec<_>>();
    let convention = stage_convention(reader as &dyn UsdReadObject)
        .map_err(|error| format!("invalid stage convention: {error}"))?;

    for prototype in &prototype_paths {
        let prototype_path = SdfPath::new(prototype)
            .map_err(|error| format!("invalid prototype target {prototype}: {error}"))?;
        let prototype_type = reader.type_name(&prototype_path).unwrap_or_default();
        if !matches!(
            prototype_type.as_str(),
            "Mesh"
                | "Cube"
                | "Sphere"
                | "Cylinder"
                | "Cone"
                | "Capsule"
                | "Plane"
                | "NurbsPatch"
                | "BasisCurves"
                | "NurbsCurves"
        ) {
            return Err(format!(
                "prototype {prototype} has type `{prototype_type}`; only direct renderable Gprims are currently supported"
            ));
        }
        if prim_is_animated(reader, &prototype_path).map_err(|error| error.to_string())? {
            return Err(format!(
                "prototype {prototype} is animated; animated PointInstancer prototypes are not yet supported by the visual projection"
            ));
        }
        if let Some(child) = reader.children(&prototype_path).into_iter().next() {
            return Err(format!(
                "prototype {prototype} has child {child}; arbitrary prototype subtrees require a multi-mesh instancing batch"
            ));
        }
    }

    commands.entity(parent).try_insert(UsdPointInstancer {
        stage_handle: stage_handle.clone(),
        prototype_paths,
    });
    for instance in instances {
        let prototype_path = SdfPath::new(&instance.prototype_path).map_err(|error| {
            format!(
                "invalid prototype path {}: {error}",
                instance.prototype_path
            )
        })?;
        let prototype_type = reader.type_name(&prototype_path).unwrap_or_default();
        let mut transform = instance.transform;
        if matches!(
            prototype_type.as_str(),
            "Cylinder" | "Cone" | "Capsule" | "Plane"
        ) {
            if let Some(axis) = read_primitive_axis(reader, &prototype_path, &prototype_type) {
                transform.rotation *= convention.orient(usd_axis_to_quat(axis));
            }
        }
        commands.spawn((
            Name::new(format!("{}[{}]", path.as_str(), instance.index)),
            ChildOf(parent),
            transform,
            GlobalTransform::default(),
            if instance.visible {
                Visibility::Visible
            } else {
                Visibility::Hidden
            },
            InheritedVisibility::VISIBLE,
            ViewVisibility::default(),
            UsdPointInstance {
                stage_id: stage_handle.id(),
                index: instance.index,
                id: instance.id,
                prototype_path: instance.prototype_path,
            },
        ));
    }
    Ok(())
}

/// Copy a ready prototype mesh and appearance intent onto point-instancer
/// children. Handles are deliberately shared: Bevy's automatic instancing
/// requires equal `Handle<Mesh>` and `Handle<Material>` values, while the
/// authored `UsdPointInstance` id remains independent of unstable GPU batch
/// ordering.
fn resolve_point_instancer_meshes(
    mut commands: Commands,
    prototypes: Query<(
        &UsdPrimPath,
        Option<&UsdVisualMeshTarget>,
        Option<&Mesh3d>,
        Option<&PbrLook>,
        Has<SharedMeshAsset>,
    )>,
    mounts: Query<(Option<&Mesh3d>, Option<&PbrLook>, Has<SharedMeshAsset>), Without<UsdPrimPath>>,
    instances: Query<(
        Entity,
        &UsdPointInstance,
        Option<&Mesh3d>,
        Option<&PointInstanceMeshBinding>,
        Has<SharedMeshAsset>,
    )>,
) {
    let mut ready = std::collections::HashMap::new();
    for (path, target, mesh, look, shared) in &prototypes {
        // A prototype whose own frame is shared draws from a mounted child.
        let (mesh, look, shared) = target
            .and_then(|target| mounts.get(target.0).ok())
            .unwrap_or((mesh, look, shared));
        if let (Some(mesh), Some(look)) = (mesh, look) {
            ready.insert(
                (path.stage_handle.id(), path.path.clone()),
                (mesh.0.clone(), look.clone(), shared),
            );
        }
    }
    for (entity, instance, current, binding, current_shared) in &instances {
        let Some((mesh, look, shared)) =
            ready.get(&(instance.stage_id, instance.prototype_path.clone()))
        else {
            continue;
        };
        if current.is_none() {
            commands.entity(entity).try_insert((
                Mesh3d(mesh.clone()),
                look.clone(),
                PointInstanceMeshBinding(mesh.id()),
            ));
        } else if current
            .is_some_and(|current| binding.is_none_or(|binding| current.0.id() != binding.0))
        {
            continue;
        } else if current.is_some_and(|current| current.0.id() != mesh.id()) {
            commands
                .entity(entity)
                .try_insert((Mesh3d(mesh.clone()), PointInstanceMeshBinding(mesh.id())));
        }
        if *shared != current_shared {
            if *shared {
                commands.entity(entity).try_insert(SharedMeshAsset);
            } else {
                commands.entity(entity).try_remove::<SharedMeshAsset>();
            }
        }
    }
}

/// Reconcile shared point-instance render handles only after an instance or
/// one of its possible prototype render inputs changes. Stable frames must not
/// rebuild a scene-wide prototype lookup or clone material handles.
fn point_instance_render_inputs_changed(
    instances: Query<(), Changed<UsdPointInstance>>,
    live_instances: Query<(), With<UsdPointInstance>>,
    changed: Query<Entity, Or<(Changed<Mesh3d>, Changed<PbrLook>)>>,
    prims: Query<(), With<UsdPrimPath>>,
    parents: Query<&ChildOf>,
) -> bool {
    // A prototype draws from its own entity or from its mounted child.
    let is_prototype_input = |entity: Entity| {
        prims.contains(entity)
            || parents
                .get(entity)
                .is_ok_and(|parent| prims.contains(parent.parent()))
    };
    !instances.is_empty() || (!live_instances.is_empty() && changed.iter().any(is_prototype_input))
}

/// Keep prototype source prims out of the visible scene traversal. OpenUSD
/// permits prototypes anywhere in the scenegraph, so this is relationship-
/// driven rather than a name/path convention. Descendants inherit the hidden
/// prototype root's visibility in Bevy.
fn hide_point_instancer_prototypes(
    instancers: Query<&UsdPointInstancer>,
    mut prims: Query<(&UsdPrimPath, &mut Visibility)>,
) {
    for instancer in &instancers {
        for prototype in &instancer.prototype_paths {
            for (path, mut visibility) in &mut prims {
                if (path.path == *prototype
                    || path
                        .path
                        .strip_prefix(prototype)
                        .is_some_and(|suffix| suffix.starts_with('/')))
                    && *visibility != Visibility::Hidden
                {
                    *visibility = Visibility::Hidden;
                }
            }
        }
    }
}

/// Reapply authored prototype visibility only after scene topology, an
/// instancer relationship, or a prim's visibility changes.
fn point_instancer_visibility_inputs_changed(
    instancers: Query<(), Changed<UsdPointInstancer>>,
    live_instancers: Query<(), With<UsdPointInstancer>>,
    prims: Query<(), Changed<UsdPrimPath>>,
    visibility: Query<(), (With<UsdPrimPath>, Changed<Visibility>)>,
) -> bool {
    !instancers.is_empty()
        || (!live_instancers.is_empty() && (!prims.is_empty() || !visibility.is_empty()))
}

/// Materialize a hidden source projection when a relationship targets a prim
/// outside the currently mounted traversal subtree. OpenUSD permits prototype
/// roots anywhere in the scenegraph; this keeps that legal arrangement working
/// without fabricating a second mesh or altering the authored path.
fn ensure_point_instancer_prototypes(
    instancers: Query<(Entity, &UsdPointInstancer)>,
    prims: Query<&UsdPrimPath>,
    mut commands: Commands,
) {
    let mut existing = prims
        .iter()
        .map(|path| (path.stage_handle.id(), path.path.clone()))
        .collect::<std::collections::HashSet<_>>();
    for (parent, instancer) in &instancers {
        for prototype in &instancer.prototype_paths {
            let key = (instancer.stage_handle.id(), prototype.clone());
            if !existing.insert(key) {
                continue;
            }
            queue_usd_child_spawn(
                &mut commands,
                parent,
                (
                    Name::new(prototype.clone()),
                    UsdPrimPath {
                        stage_handle: instancer.stage_handle.clone(),
                        path: prototype.clone(),
                    },
                    Transform::default(),
                    GlobalTransform::default(),
                    Visibility::Visible,
                    InheritedVisibility::VISIBLE,
                    ViewVisibility::default(),
                    UsdSceneAwaitingStage,
                    UsdSceneProjectionQueued,
                ),
                (),
                prototype.clone(),
            );
        }
    }
}

/// A new or edited prim path can materialize a previously absent prototype;
/// relationship edits can introduce a different target. No topology work is
/// needed while both inputs remain stable.
fn point_instancer_structure_changed(
    instancers: Query<(), Changed<UsdPointInstancer>>,
    live_instancers: Query<(), With<UsdPointInstancer>>,
    prims: Query<(), Changed<UsdPrimPath>>,
) -> bool {
    !instancers.is_empty() || (!live_instancers.is_empty() && !prims.is_empty())
}

/// Project the authored catalog identity from one USD prim onto its ECS owner.
///
/// The same USD attribute is valid on an instance root and on a child prim;
/// both are projected through this one boundary so identity ownership does not
/// depend on which part of the composed asset owns the authored opinion.
fn project_catalog_entry_id(
    reader: &impl UsdRead,
    path: &SdfPath,
    entity: Entity,
    commands: &mut Commands,
) {
    if let Some(entry_id) = reader
        .text(path, "lunco:catalogId")
        .filter(|id| !id.trim().is_empty())
    {
        commands
            .entity(entity)
            .try_insert(lunco_core::CatalogEntryId(entry_id));
    }
}

/// Project the standard USD kind token used for identity/category reporting.
/// This read stays on the composed stage and follows references and variants
/// exactly like the visual projection.
fn project_usd_prim_kind<R: UsdRead>(
    reader: &R,
    path: &SdfPath,
    entity: Entity,
    commands: &mut Commands,
) {
    if let Some(kind) = reader.kind(path).filter(|kind| !kind.is_empty()) {
        commands
            .entity(entity)
            .try_insert(lunco_core::UsdPrimKind(kind));
    }
}

/// Project the author's choice whether the parts below a prim are drawn
/// together. The linter reports another value; here it is an error of the scene
/// and the default applies.
fn project_part_merge(
    reader: &impl UsdRead,
    path: &SdfPath,
    entity: Entity,
    commands: &mut Commands,
) {
    use lunco_render::PartMerge;
    let choice = match reader.attr_value(path, PartMerge::PROPERTY) {
        None => None,
        Some(openusd::sdf::Value::Token(token)) => {
            let choice = PartMerge::from_token(token.as_str());
            if choice.is_none() {
                let message = format!(
                    "{path}: `{}` must be auto, never or together, not `{}`",
                    PartMerge::PROPERTY,
                    token.as_str()
                );
                warn!("[usd-bevy] {message}");
                lunco_core::trigger_runtime_error(commands, "usd-part-merge-invalid", message);
            }
            choice
        }
        Some(_) => {
            let message = format!("{path}: `{}` must be a token", PartMerge::PROPERTY);
            warn!("[usd-bevy] {message}");
            lunco_core::trigger_runtime_error(commands, "usd-part-merge-invalid", message);
            None
        }
    };
    match choice {
        Some(choice) => {
            commands.entity(entity).try_insert(choice);
        }
        None => {
            commands.entity(entity).try_remove::<PartMerge>();
        }
    }
}

/// Project the authored spawnable marker onto the prim's selectable root.
///
/// `lunco:spawnable` is the authored identity boundary for selectable asset
/// roots.  It applies equally to a stage root and to a nested child, so both
/// projection paths use this helper rather than maintaining separate policy.
fn project_spawnable_selectable(
    reader: &impl UsdRead,
    path: &SdfPath,
    entity: Entity,
    commands: &mut Commands,
) {
    if reader.boolean(path, "lunco:spawnable").unwrap_or(false) {
        commands
            .entity(entity)
            .try_insert(lunco_core::SelectableRoot);
    }
}

/// Record direct children for bounded admission after the parent projection commits.
///
/// Initial loads use the worker-produced [`UsdStageProjectionPlan`]. This pass
/// stores stable child paths only; transform reads and ECS command recording
/// happen in bounded batches after parent projection commits. Live structural
/// edits use the same queue with the canonical [`StageView`].
fn commit_usd_children<R: UsdRead>(
    parent: Entity,
    stage_handle: &Handle<UsdStageAsset>,
    reader: &R,
    parent_path: &SdfPath,
    live_child_keys: &mut std::collections::HashSet<(Entity, AssetId<UsdStageAsset>, String)>,
    pending_children: &mut UsdPendingChildAdmissions,
    commands: &mut Commands,
) {
    // Child order is part of the structural admission contract.  Readers may
    // be backed by different composition/index implementations, and their
    // iteration order is not an identity guarantee.  Sort by the fully
    // composed authored path before queuing entities so referenced components
    // enter ECS/Avian in the same order on every load.
    let mut children = reader.children(parent_path);
    children.sort_by_key(|path| path.to_string());
    let children = children
        .into_iter()
        .map(|path| {
            reader
                .is_active(&path)
                .map(|active| (path.clone(), active))
                .map_err(|error| format!("{path} cannot resolve native activity: {error}"))
        })
        .collect::<Result<Vec<_>, _>>();
    let children = match children {
        Ok(children) => children,
        Err(message) => {
            commands.entity(parent).try_insert((
                UsdSceneProjectionFailed(message.clone()),
                Visibility::Hidden,
            ));
            lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
            return;
        }
    };
    for (child_path, active) in children {
        if !active {
            continue;
        }
        // A structural sink batch can contain both a newly-added parent and
        // one of its descendants. The incremental bridge creates the
        // descendant immediately, while the parent's normal projection also
        // queues it. Keep one child identity per parent/stage/path so that
        // the same USD prim cannot acquire two live ECS projections.
        let child_key = (parent, stage_handle.id(), child_path.to_string());
        if !live_child_keys.insert(child_key) {
            continue;
        }
        pending_children.enqueue(parent, &child_path);
    }
}

/// Queue a USD child spawn with a final parent-liveness check.
///
/// A scene replacement can invalidate a parent after the visual extractor has
/// queued work but before Bevy applies that work.  `Commands::spawn((..., ChildOf
/// (parent)))` would still create an unparented orphan when the parent is gone;
/// worse, its `UsdPrimPath` observer would continue projecting the orphan.  The
/// empty allocation is harmlessly reclaimed when the check fails, and the
/// authored bundle is inserted only while the parent is live. Projection
/// uniqueness comes from the queue marker and USD parent/child traversal; this
/// command deliberately does not scan the world for a path that may be valid in
/// another scene mount or runtime instance.
fn queue_usd_child_spawn<Base: Bundle, Extra: Bundle>(
    commands: &mut Commands,
    parent: Entity,
    base: Base,
    extra: Extra,
    prim_path: String,
) -> Entity {
    let child = commands.spawn_empty().id();
    commands.queue(move |world: &mut World| {
        let _spawn_span =
            bevy::log::info_span!("scene_runtime_spawn_commit", prim_path = %prim_path).entered();
        if world.get_entity(parent).is_err() || !scene_mount_entity_is_live(world, parent) {
            let _ = world.despawn(child);
            return;
        }
        let Ok(mut entity) = world.get_entity_mut(child) else {
            return;
        };
        entity.insert((base, ChildOf(parent), extra));
    });
    child
}

/// Check the scene ownership fence from inside a deferred command.
///
/// The command is the last point before a child bundle would trigger its USD
/// observers. A replacement may have invalidated the root while the parent
/// entity is still present in the deferred-despawn window, so a parent-liveness
/// check alone is insufficient.
fn scene_mount_entity_is_live(world: &World, entity: Entity) -> bool {
    let Some(state) = world.get_resource::<lunco_core::SceneMountState>() else {
        return true;
    };
    let mut current = entity;
    for _ in 0..1024 {
        if world.get::<UsdSceneRoot>(current).is_some() {
            return state.contains_root(current);
        }
        let Some(parent) = world.get::<ChildOf>(current).map(ChildOf::parent) else {
            return true;
        };
        if world.get_entity(parent).is_err() {
            return false;
        }
        current = parent;
    }
    false
}

/// Observer: fires the moment a new `UsdPrimPath` is added to an entity.
/// If the referenced `UsdStageAsset` is already loaded, the prim is queued for
/// bounded projection. Otherwise the entity is tagged `UsdSceneAwaitingStage` and
/// waits for `sync_usd_visuals` to move it once the asset becomes ready.
///
/// This is the **happy path** in steady state — once a scene is loaded,
/// any newly-spawned `UsdPrimPath` entity (API command, attach
/// operation, recursive child spawn) enters the same bounded queue. The queue
/// is dormant when no prim is waiting.
fn on_usd_prim_added(
    trigger: On<Add<UsdPrimPath>>,
    q: Query<
        (&UsdPrimPath, Has<UsdSceneAwaitingStage>),
        (
            Without<UsdSceneProjected>,
            Without<UsdSceneProjectionFailed>,
        ),
    >,
    mut commands: Commands,
    stages: Res<Assets<UsdStageAsset>>,
) {
    let entity = trigger.entity;
    let Ok((prim_path, awaiting_stage)) = q.get(entity) else {
        return;
    };

    if awaiting_stage {
        return;
    }
    if stages.get(&prim_path.stage_handle).is_none() {
        commands.entity(entity).try_insert(UsdSceneAwaitingStage);
        return;
    }

    // Do not perform USD reads, mesh generation, or recursive child spawning
    // from an Add observer. Child observers run while Bevy applies the
    // previous projection's command buffer; doing the work here made one
    // heavy scene occupy the entire update before the window could repaint.
    // The bounded queue below owns the same projection path for both authored
    // scene children and runtime-added prims.
    commands
        .entity(entity)
        .try_insert((UsdSceneAwaitingStage, UsdSceneProjectionQueued));
}

/// A prim that is retired or reset for reprojection gives up its unfinished
/// child admission. A reset despawns the children already admitted, and the
/// next projection of the prim queues every child again.
fn on_usd_prim_removed(
    trigger: On<Remove<UsdPrimPath>>,
    mut pending_children: ResMut<UsdPendingChildAdmissions>,
) {
    if pending_children.has_parent(trigger.entity) {
        pending_children.discard_parent(trigger.entity);
    }
}

/// Observer: fires when `CellCoord` is added to an entity.
/// Stamping `LowPrecisionRoot` on its direct spatial children ensures that when an
/// entity receives a `CellCoord` (e.g. site anchor or DEM placement), its children
/// immediately satisfy big_space's hierarchy validation rules (`ChildRootSpatialLowPrecision`).
fn on_cell_coord_added(
    trigger: On<Add<big_space::prelude::CellCoord>>,
    q_children: Query<&Children>,
    q_spatial_child: Query<
        (),
        (
            With<Transform>,
            With<GlobalTransform>,
            Without<big_space::prelude::CellCoord>,
            Without<big_space::grid::propagation::LowPrecisionRoot>,
        ),
    >,
    mut commands: Commands,
) {
    let entity = trigger.entity;
    if let Ok(children) = q_children.get(entity) {
        for child in children.iter() {
            if q_spatial_child.contains(child) {
                commands
                    .entity(child)
                    .try_insert(big_space::grid::propagation::LowPrecisionRoot);
            }
        }
    }
}

/// Moves the `UsdSceneAwaitingStage` queue into bounded visual projection when a
/// stage finishes loading. Each matching entity remains marked as awaiting
/// until `process_queued_usd_visuals` commits it.
pub fn sync_usd_visuals(
    mut ev: MessageReader<AssetEvent<UsdStageAsset>>,
    q: Query<
        (Entity, &UsdPrimPath),
        (
            With<UsdSceneAwaitingStage>,
            Without<UsdSceneProjectionQueued>,
            Without<UsdSceneProjected>,
            Without<UsdSceneProjectionFailed>,
        ),
    >,
    q_child_of: Query<&ChildOf>,
    q_entities: lunco_usd_bevy_scene::SceneMembers,
    q_scene_root: Query<(), With<UsdSceneRoot>>,
    q_preview_only: Query<(), With<UsdPreviewOnly>>,
    mount_state: Res<lunco_core::SceneMountState>,
    mut commands: Commands,
) {
    use bevy::asset::AssetId;
    let mut loaded: Vec<AssetId<UsdStageAsset>> = Vec::new();
    for event in ev.read() {
        if let AssetEvent::LoadedWithDependencies { id } = event {
            loaded.push(*id);
        }
    }
    if loaded.is_empty() {
        return;
    }

    for (entity, prim_path) in q.iter() {
        if !loaded.iter().any(|id| prim_path.stage_handle.id() == *id) {
            continue;
        }

        let preview_only = is_preview_only(entity, &q_child_of, &q_preview_only);
        let stale_mount = match scene_root_ancestor(entity, &q_scene_root, &q_child_of, &q_entities)
        {
            Ok(Some(root)) => !mount_state.contains_root(root),
            Ok(None) => false,
            Err(_) => true,
        };
        if !preview_only && stale_mount {
            // The stage event is real, but this entity belongs to a root that
            // was invalidated by a newer load.  Do not enqueue even one
            // deferred command against it: teardown is intentionally deferred
            // too, and this is the window that previously produced Bevy's
            // invalid-entity panic in `sync_usd_visuals`.
            continue;
        }

        // Keep the stage marker until the bounded projection pass commits the
        // prim. This is what prevents the scene transaction from reporting
        // success while descendants are still waiting for a frame.
        commands.entity(entity).try_insert(UsdSceneProjectionQueued);
    }
}

fn any_queued_usd_visuals(q: Query<(), With<UsdSceneProjectionQueued>>) -> bool {
    !q.is_empty()
}

fn any_pending_usd_meshes(q: Query<(), With<PendingUsdMesh>>) -> bool {
    !q.is_empty()
}

#[derive(SystemParam)]
struct UsdVisualProjectionState<'w, 's> {
    budget: ResMut<'w, UsdProjectionWorkBudget>,
    twin_roots: Option<Res<'w, lunco_assets_core::TwinRoots>>,
    ready_queued: Query<
        'w,
        's,
        (Entity, &'static UsdPrimPath),
        (
            With<UsdSceneProjectionQueued>,
            Without<UsdSceneProjected>,
            Without<UsdSceneProjectionFailed>,
            Without<PendingUsdMesh>,
        ),
    >,
    children: Query<'w, 's, &'static Children>,
    paths: Query<'w, 's, &'static UsdPrimPath>,
    child_keys: Local<'s, std::collections::HashSet<(Entity, AssetId<UsdStageAsset>, String)>>,
    queued: Local<'s, std::collections::BTreeSet<(String, Entity)>>,
    queued_entities: Local<'s, std::collections::HashSet<Entity>>,
    last_active_root: Local<'s, Option<Entity>>,
    pending_children: ResMut<'w, UsdPendingChildAdmissions>,
}

/// Project USD prims until the configured wall-clock budget is exhausted.
///
/// The queue is the only structural projection boundary: each admitted prim is
/// bound once, its prepared direct children are queued, and the next bounded
/// pass continues from that ownership fence. Initial reads use the worker-produced
/// plan; later generations use the canonical live reader. CPU geometry retains
/// the existing async compute path, while ECS and Bevy asset mutation stay on
/// the main thread.
#[allow(clippy::too_many_arguments)]
fn process_queued_usd_visuals(
    q: Query<
        (
            Entity,
            &UsdPrimPath,
            Option<&Visibility>,
            Option<&Transform>,
            Option<&UsdInstanceMember>,
            Has<UsdInstanceRoot>,
            Option<&UsdPoseGeometryBasis>,
        ),
        (
            With<UsdSceneProjectionQueued>,
            Without<UsdSceneProjected>,
            Without<UsdSceneProjectionFailed>,
            Without<PendingUsdMesh>,
        ),
    >,
    q_grid: Query<&Grid>,
    mut visual_state: UsdVisualProjectionState,
    q_child_of: Query<&ChildOf>,
    q_scene_root: Query<(), With<UsdSceneRoot>>,
    q_entities: lunco_usd_bevy_scene::SceneMembers,
    q_preview_only: Query<(), With<UsdPreviewOnly>>,
    mount_state: Res<lunco_core::SceneMountState>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
    asset_server: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut primitives: ResMut<UsdMeshAssets>,
    quality: Res<lunco_render::RenderingQualitySettings>,
    presentation: (
        Option<Res<Assets<WorldAsset>>>,
        Option<Res<UsdGeometryPresentation>>,
    ),
    mut commands: Commands,
) {
    let _span = bevy::log::info_span!("usd_visual_projection_batch").entered();
    let presents_scene_assets = presentation.0.is_some();
    let presents_geometry = presentation.1.is_some();
    let active_root = mount_state.active_root();
    if *visual_state.last_active_root != active_root {
        visual_state.queued.clear();
        visual_state.queued_entities.clear();
        for (entity, prim_path, ..) in q.iter() {
            if visual_state.queued_entities.insert(entity) {
                visual_state.queued.insert((prim_path.path.clone(), entity));
            }
        }
        *visual_state.last_active_root = active_root;
    } else {
        // The marker owns pending work across async mesh completion and stage edits.
        // An Added-only reader can miss a prim while PendingUsdMesh filters it out.
        for (entity, prim_path) in &visual_state.ready_queued {
            if visual_state.queued_entities.insert(entity) {
                visual_state.queued.insert((prim_path.path.clone(), entity));
            }
        }
    }
    let requested_profile = match quality.validated_profile() {
        Ok(profile) => profile,
        Err(reason) => {
            warn!("[usd-bevy] invalid Graphics quality; deferring USD visual projection: {reason}");
            return;
        }
    };
    let budget = &mut visual_state.budget;
    let started = web_time::Instant::now();
    let mut projected = 0usize;
    let mut visited = 0usize;
    let mut native_deferred = Vec::new();

    while !visual_state.queued.is_empty() {
        if (visited != 0 || budget.prim_work != 0)
            && budget.prim_elapsed.saturating_add(started.elapsed()) >= budget.limits.frame_budget
        {
            break;
        }
        if budget.prim_work + visited >= budget.limits.max_prim_work_items_per_update {
            break;
        }
        let Some((_, entity)) = visual_state.queued.pop_first() else {
            break;
        };
        visual_state.queued_entities.remove(&entity);
        visited += 1;
        let Ok((entity, prim_path, vis, tf, member, instance_root, basis)) = q.get(entity) else {
            continue;
        };
        // The stored rotation of an earlier projection includes the geometry
        // basis, which this projection composes again.
        let placement = tf.filter(|_| instance_root).map(|tf| Transform {
            rotation: basis.map_or(tf.rotation, |basis| tf.rotation * basis.0.inverse()),
            ..*tf
        });
        if stages.get(&prim_path.stage_handle).is_none() {
            continue;
        }

        let preview_only = is_preview_only(entity, &q_child_of, &q_preview_only);
        if !preview_only {
            let stale_mount =
                match scene_root_ancestor(entity, &q_scene_root, &q_child_of, &q_entities) {
                    Ok(Some(root)) => !mount_state.contains_root(root),
                    Ok(None) => false,
                    Err(_) => true,
                };
            if stale_mount {
                // The replacement already invalidated this root. Reclaim the
                // queued entity instead of allowing it to instantiate after the
                // new scene has mounted.
                commands.entity(entity).try_despawn();
                projected += 1;
                continue;
            }
        }

        if canonical
            .get(prim_path.stage_handle.id())
            .is_some_and(|stage| !stage.native_asset_paths_ready())
        {
            native_deferred.push((prim_path.path.clone(), entity));
            visual_state.queued_entities.insert(entity);
            continue;
        }

        commands
            .entity(entity)
            .try_remove::<(UsdSceneProjectionQueued, UsdSceneAwaitingStage)>();
        let parent_grid = q_child_of
            .get(entity)
            .ok()
            .and_then(|c| q_grid.get(c.parent()).ok());
        // Keep the scratch allocation across updates, but seed it only for the
        // parent admitted below. Preparing keys for every queued parent before
        // checking the frame budget made a small slice pay for the whole queue.
        visual_state.child_keys.clear();
        {
            let _span = bevy::log::info_span!("usd_visual_existing_child_keys").entered();
            if let Ok(children) = visual_state.children.get(entity) {
                for child in children.iter() {
                    let Ok(path) = visual_state.paths.get(child) else {
                        continue;
                    };
                    visual_state.child_keys.insert((
                        entity,
                        path.stage_handle.id(),
                        path.path.clone(),
                    ));
                }
            }
        }
        instantiate_usd_prim(
            entity,
            prim_path,
            vis,
            tf,
            placement,
            member,
            parent_grid,
            preview_only,
            &mut commands,
            &stages,
            &canonical,
            &asset_server,
            visual_state.twin_roots.as_deref(),
            &mut meshes,
            &mut primitives,
            requested_profile,
            presents_scene_assets,
            presents_geometry,
            &mut visual_state.child_keys,
            &mut visual_state.pending_children,
        );
        if visual_state.pending_children.has_parent(entity) {
            // Keep the existing readiness and workbench projection fences on
            // the parent until every direct child has entered the ECS queue.
            commands
                .entity(entity)
                .try_insert((UsdSceneAwaitingStage, UsdSceneProjectionQueued));
        }
        projected += 1;
    }
    visual_state.queued.extend(native_deferred);
    budget.prim_work += visited;
    budget.prim_elapsed += started.elapsed();
    budget.progress += projected;
    if projected > 0 {
        debug!(
            "[usd-bevy] projected {projected} prim(s) in {:.2} ms",
            started.elapsed().as_secs_f64() * 1_000.0
        );
    }
}

fn has_pending_usd_children(pending: Res<UsdPendingChildAdmissions>) -> bool {
    !pending.ready.is_empty()
}

#[derive(SystemParam)]
struct UsdChildAdmissionContext<'w, 's> {
    parent: Query<
        'w,
        's,
        (
            &'static UsdPrimPath,
            Has<UsdInstanceRoot>,
            Option<&'static UsdInstanceMember>,
        ),
        (With<UsdSceneProjected>, With<UsdSceneProjectionQueued>),
    >,
    children: Query<'w, 's, &'static Children>,
    children_changed: Query<'w, 's, (), Changed<Children>>,
    paths: Query<'w, 's, &'static UsdPrimPath>,
    high_precision: Query<
        'w,
        's,
        (),
        Or<(
            With<big_space::prelude::Grid>,
            With<big_space::prelude::CellCoord>,
        )>,
    >,
    grid: Query<'w, 's, &'static Grid>,
    child_of: Query<'w, 's, &'static ChildOf>,
    scene_root: Query<'w, 's, (), With<UsdSceneRoot>>,
    entities: lunco_usd_bevy_scene::SceneMembers<'w, 's>,
    preview_only: Query<'w, 's, (), With<UsdPreviewOnly>>,
    mount_state: Res<'w, lunco_core::SceneMountState>,
    stages: Res<'w, Assets<UsdStageAsset>>,
    canonical: NonSend<'w, CanonicalStages>,
}

/// Admit a bounded batch of direct children from the stable projection queue.
///
/// Parents remain marked awaiting/projecting until all their direct children
/// have either been admitted or rejected by the current composed stage. This
/// keeps scene readiness behind the same authoritative projection boundary
/// while capping the deferred command flush after this system.
fn admit_pending_usd_children(
    mut pending_children: ResMut<UsdPendingChildAdmissions>,
    context: UsdChildAdmissionContext,
    mut budget: ResMut<UsdProjectionWorkBudget>,
    mut commands: Commands,
) {
    let started = web_time::Instant::now();
    let mut admitted = 0usize;
    let mut visited = 0usize;

    while !pending_children.ready.is_empty() {
        if (visited != 0 || !budget.child_elapsed.is_zero())
            && budget.child_elapsed.saturating_add(started.elapsed())
                >= budget.limits.child_spawn_budget
        {
            break;
        }
        if budget.child_spawns + admitted >= budget.limits.max_child_spawns_per_update {
            break;
        }
        let Some((child_path_text, parent)) = pending_children.pop_first_ready() else {
            break;
        };
        visited += 1;

        let Ok((parent_prim_path, is_instance_root, inherited_member)) = context.parent.get(parent)
        else {
            pending_children.discard_parent(parent);
            continue;
        };
        let preview_only = is_preview_only(parent, &context.child_of, &context.preview_only);
        if !preview_only {
            let stale_mount = match scene_root_ancestor(
                parent,
                &context.scene_root,
                &context.child_of,
                &context.entities,
            ) {
                Ok(Some(root)) => !context.mount_state.contains_root(root),
                Ok(None) => false,
                Err(_) => true,
            };
            if stale_mount {
                commands.entity(parent).try_despawn();
                pending_children.discard_parent(parent);
                continue;
            }
        }

        let Some(stage_asset) = context.stages.get(&parent_prim_path.stage_handle) else {
            fail_usd_projection(
                parent,
                format!("stage asset disappeared while admitting child `{child_path_text}`"),
                &mut pending_children,
                &mut commands,
            );
            continue;
        };
        let (reader, _) = context
            .canonical
            .reader_for(parent_prim_path.stage_handle.id(), stage_asset);
        let Ok(child_path) = SdfPath::new(&child_path_text) else {
            fail_usd_projection(
                parent,
                format!("queued child path `{child_path_text}` is invalid"),
                &mut pending_children,
                &mut commands,
            );
            continue;
        };
        let active = match UsdRead::is_active(&reader, &child_path) {
            Ok(active) => active,
            Err(error) => {
                fail_usd_projection(
                    parent,
                    format!("{child_path} cannot resolve native activity: {error}"),
                    &mut pending_children,
                    &mut commands,
                );
                continue;
            }
        };
        if !active {
            finish_pending_usd_child(parent, &mut pending_children, &mut commands);
            continue;
        }

        let live_children = context.children.get(parent).ok();
        if pending_children.needs_live_child_key_refresh(
            parent,
            context.children_changed.contains(parent),
            live_children,
        ) {
            let mut live_keys = std::collections::HashSet::new();
            let mut live_entities = std::collections::HashSet::new();
            if let Some(children) = live_children {
                for child in children.iter() {
                    live_entities.insert(child);
                    if let Ok(path) = context.paths.get(child) {
                        live_keys.insert((path.stage_handle.id(), path.path.clone()));
                    }
                }
            }
            pending_children.refresh_live_child_keys(parent, live_keys, live_entities);
        }
        let stage_id = parent_prim_path.stage_handle.id();
        if !pending_children.insert_live_child_key(parent, stage_id, child_path_text.clone()) {
            finish_pending_usd_child(parent, &mut pending_children, &mut commands);
            continue;
        }

        let child_tf = match read_transform_from_usd(&reader, &child_path) {
            Ok(transform) => transform,
            Err(error) => {
                fail_usd_projection(
                    parent,
                    format!(
                        "{} has malformed authored transform; visual projection rejected: {error}",
                        child_path.as_str()
                    ),
                    &mut pending_children,
                    &mut commands,
                );
                continue;
            }
        };

        let child_member = if let Some(member) = inherited_member {
            Some(member.clone())
        } else if is_instance_root {
            let Some(root_path) = resolve_stage_prim_path(&reader, &parent_prim_path.path) else {
                fail_usd_projection(
                    parent,
                    format!(
                        "instance root `{}` could not be resolved while admitting its children",
                        parent_prim_path.path
                    ),
                    &mut pending_children,
                    &mut commands,
                );
                continue;
            };
            Some(UsdInstanceMember {
                root: parent,
                root_path,
            })
        } else {
            None
        };
        let base_components = (
            Name::new(child_path_text.clone()),
            UsdPrimPath {
                stage_handle: parent_prim_path.stage_handle.clone(),
                path: child_path_text.clone(),
            },
            child_tf,
            GlobalTransform::default(),
            Visibility::Visible,
            InheritedVisibility::VISIBLE,
            ViewVisibility::default(),
            UsdSceneAwaitingStage,
            UsdSceneProjectionQueued,
        );
        let child_path_for_span = child_path_text;
        let is_high_precision_parent = context.high_precision.contains(parent)
            || context
                .child_of
                .get(parent)
                .ok()
                .is_some_and(|c| context.high_precision.contains(c.parent()));
        let is_grid_entity = context.grid.contains(parent);
        let is_low_precision_root_target = is_high_precision_parent && !is_grid_entity;
        let child_entity = match child_member {
            Some(member) if is_low_precision_root_target => queue_usd_child_spawn(
                &mut commands,
                parent,
                base_components,
                (member, big_space::grid::propagation::LowPrecisionRoot),
                child_path_for_span.clone(),
            ),
            Some(member) if is_grid_entity => queue_usd_child_spawn(
                &mut commands,
                parent,
                base_components,
                (member, CellCoord::default()),
                child_path_for_span.clone(),
            ),
            Some(member) => queue_usd_child_spawn(
                &mut commands,
                parent,
                base_components,
                (member,),
                child_path_for_span.clone(),
            ),
            None if is_low_precision_root_target => queue_usd_child_spawn(
                &mut commands,
                parent,
                base_components,
                (big_space::grid::propagation::LowPrecisionRoot,),
                child_path_for_span.clone(),
            ),
            None if is_grid_entity => queue_usd_child_spawn(
                &mut commands,
                parent,
                base_components,
                (CellCoord::default(),),
                child_path_for_span.clone(),
            ),
            None => queue_usd_child_spawn(
                &mut commands,
                parent,
                base_components,
                (),
                child_path_for_span,
            ),
        };
        project_spawnable_selectable(&reader, &child_path, child_entity, &mut commands);
        project_catalog_entry_id(&reader, &child_path, child_entity, &mut commands);
        pending_children.register_child_entity(parent, child_entity);
        admitted += 1;
        finish_pending_usd_child(parent, &mut pending_children, &mut commands);
    }
    budget.child_spawns += admitted;
    budget.child_elapsed += started.elapsed();
    budget.progress += visited;
}

fn finish_pending_usd_child(
    parent: Entity,
    pending_children: &mut UsdPendingChildAdmissions,
    commands: &mut Commands,
) {
    if pending_children.finish_child(parent) {
        commands
            .entity(parent)
            .try_remove::<(UsdSceneAwaitingStage, UsdSceneProjectionQueued)>();
    }
}

fn fail_usd_projection(
    parent: Entity,
    message: String,
    pending_children: &mut UsdPendingChildAdmissions,
    commands: &mut Commands,
) {
    error!("[usd-bevy] {message}");
    pending_children.discard_parent(parent);
    commands
        .entity(parent)
        .try_insert((UsdSceneProjectionFailed(message), Visibility::Hidden))
        .try_remove::<(UsdSceneAwaitingStage, UsdSceneProjectionQueued)>();
}

/// Refresh a live analytic primitive whose dimensions changed without a
/// structural reset. The bounded primitive cache prepares the replacement
/// once per distinct shape/quality; existing material and physics stay live.
fn refresh_primitive_dimensions(
    mut changes: MessageReader<UsdSceneChangeBatch>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
    index: Res<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    prims: Query<(&UsdPrimitiveMesh, Option<&UsdVisualMeshTarget>), With<UsdSceneProjected>>,
    quality: Res<lunco_render::RenderingQualitySettings>,
    mut primitives: ResMut<UsdMeshAssets>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut commands: Commands,
) {
    let Ok(profile) = quality.validated_profile() else {
        return;
    };
    let mut seen = std::collections::BTreeSet::new();
    for change in changes.read() {
        let Some(asset) = stages.get(change.stage_id) else {
            continue;
        };
        let (reader, _) = canonical.reader_for(change.stage_id, asset);
        for path in &change.info_prim_paths {
            if change.transform_only_prim_paths.contains(path) {
                continue;
            }
            let Ok(prim) = SdfPath::new(path) else {
                continue;
            };
            for &entity in index.in_stage(change.stage_id, path) {
                if !seen.insert(entity) {
                    continue;
                }
                let Ok((current, target)) = prims.get(entity) else {
                    continue;
                };
                let next = UsdRead::type_name(&reader, &prim)
                    .and_then(|kind| read_shape_dims(&reader, &prim, &kind));
                if next == Some(current.0) {
                    continue;
                }
                if let Some(shape) = next
                    && let Some(handle) =
                        primitives.resolve_quality_edit(shape, profile, &mut meshes)
                {
                    commands
                        .entity(target.map_or(entity, |target| target.0))
                        .try_insert((Mesh3d(handle), SharedMeshAsset));
                    commands
                        .entity(entity)
                        .try_insert(UsdPrimitiveMesh(shape))
                        .try_remove::<(PendingUsdMesh, UsdSceneGeometryPending)>();
                } else {
                    let message = format!("{path} has invalid primitive dimensions");
                    commands.entity(entity).try_insert((
                        UsdSceneProjectionFailed(message.clone()),
                        Visibility::Hidden,
                    ));
                    lunco_core::trigger_runtime_error(
                        &mut commands,
                        "usd-visual-sync-failed",
                        message,
                    );
                }
            }
        }
    }
}

/// Commit completed CPU-generated USD meshes without reading USD again.
///
/// The extraction side owns the live-stage read and publishes the editable
/// definition. This side only validates the stage identity, the applicable
/// geometry-generation fence, and the quality snapshot, then inserts the
/// worker-produced Bevy mesh and binds the already authored appearance intent.
/// A live edit or scene replacement cancels work from the outgoing canonical
/// stage generation.
fn poll_pending_usd_meshes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut primitives: ResMut<UsdMeshAssets>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
    quality: Res<lunco_render::RenderingQualitySettings>,
    mut q: Query<(
        Entity,
        &UsdPrimPath,
        Has<UsdSceneProjected>,
        Option<&UsdVisualMeshTarget>,
        &mut PendingUsdMesh,
    )>,
) {
    let current_profile = match quality.validated_profile() {
        Ok(profile) => profile,
        Err(reason) => {
            warn!("[usd-bevy] invalid Graphics quality; retaining pending USD meshes: {reason}");
            return;
        }
    };

    for (entity, prim_path, visual_synced, visual_target, mut pending) in &mut q {
        let Some(_stage_asset) = stages.get(pending.stage_id) else {
            continue;
        };
        let stage_generation = canonical.generation_for(pending.stage_id);
        let stale = !visual_synced
            || prim_path.stage_handle.id() != pending.stage_id
            || SdfPath::new(&prim_path.path).ok().as_ref() != Some(&pending.path)
            || stage_generation != pending.canonical_generation
            || current_profile != pending.profile;
        if stale {
            // The projection queue admits only unprojected prims, so a stale
            // build re-enters it as an unprojected prim and is rebuilt from the
            // current stage generation and profile.
            commands
                .entity(entity)
                .try_remove::<(PendingUsdMesh, UsdSceneGeometryPending, UsdSceneProjected)>()
                .try_insert(UsdSceneProjectionQueued);
            continue;
        }

        let result = match &mut pending.build {
            PendingUsdMeshBuild::Primitive(request) => {
                match primitives.poll(request, &mut meshes) {
                    PrimitiveMeshResult::Pending => continue,
                    PrimitiveMeshResult::Ready(handle) => Some(handle),
                    PrimitiveMeshResult::Rejected => None,
                }
            }
            PendingUsdMeshBuild::Nurbs(task) => {
                let Some(result) = block_on(future::poll_once(task)) else {
                    continue;
                };
                result.map(|mesh| primitives.share(mesh, &mut meshes))
            }
        };
        let Some(mesh_handle) = result else {
            warn!(
                "[usd-bevy] {} CPU mesh build produced no geometry; visual mesh was not created",
                pending.path.as_str()
            );
            commands.entity(entity).try_remove::<(
                PendingUsdMesh,
                UsdSceneGeometryPending,
                UsdPrimitiveMesh,
                UsdCurveMesh,
                lathe::NurbsSurface,
                lathe::UsdLathe,
            )>();
            continue;
        };

        let render_entity = visual_target.map_or(entity, |target| target.0);
        commands
            .entity(render_entity)
            .try_insert((Mesh3d(mesh_handle.clone()), SharedMeshAsset));
        commands
            .entity(entity)
            .try_remove::<(PendingUsdMesh, UsdSceneGeometryPending)>();
    }
}

fn prune_primitive_mesh_requests(
    mut removed: RemovedComponents<PendingUsdMesh>,
    mut assets: MessageReader<AssetEvent<Mesh>>,
    mut primitives: ResMut<UsdMeshAssets>,
) {
    let retired_readers = removed.read().count() > 0;
    let retired_assets = assets
        .read()
        .filter(|event| {
            matches!(
                event,
                AssetEvent::Removed { .. } | AssetEvent::Unused { .. }
            )
        })
        .count()
        > 0;
    if retired_readers || retired_assets {
        primitives.prune();
    }
}

/// The member stays parked (`Local` is a no-op in session identity admission,
/// so it is never given a colliding auto-allocated id) until this runs, after
/// which the identity-admission system derives the real id.
/// `UsdInstanceMember` is removed on upgrade so each member resolves once.
///
/// A member is upgraded only after its bounded projection has finished: its own
/// instantiation has parked it as `Local`, and every direct child has been
/// admitted with the inherited membership (`UsdSceneAwaitingStage` cleared).
/// Upgrading earlier would let that instantiation, which reads the membership
/// to choose the provenance scope, overwrite `Derived` with a scene-level
/// identity, and would leave later-admitted children without membership.
fn resolve_usd_instance_identities(
    mut commands: Commands,
    members: Query<
        (Entity, &UsdInstanceMember, &UsdPrimPath),
        (
            With<UsdSceneProjected>,
            Without<UsdSceneAwaitingStage>,
            Without<lunco_core::GlobalEntityId>,
        ),
    >,
    roots: Query<&lunco_core::GlobalEntityId>,
) {
    for (entity, member, prim_path) in members.iter() {
        let Ok(root_gid) = roots.get(member.root) else {
            continue;
        };
        let role = instance_role(&member.root_path, &prim_path.path);
        commands
            .entity(entity)
            .try_insert(lunco_core::Provenance::Derived {
                parent: root_gid.get(),
                role,
            })
            .remove::<UsdInstanceMember>();
    }
}

/// Maps a `UsdUVTexture` `inputs:wrapS`/`inputs:wrapT` token to a Bevy sampler
/// address mode. USD's `"useMetadata"` (and absent) use the documented
/// projection default `Repeat` because the image-header metadata is not part
/// of the material intent reader. An authored token outside the USD schema is
/// rejected instead of becoming a repeat sampler by accident.
fn usd_wrap_to_address(
    wrap: Option<&str>,
    attribute: &str,
) -> Result<bevy::image::ImageAddressMode, MaterialReadError> {
    use bevy::image::ImageAddressMode;
    match wrap.unwrap_or("useMetadata") {
        "useMetadata" | "repeat" => Ok(ImageAddressMode::Repeat),
        "clamp" => Ok(ImageAddressMode::ClampToEdge),
        "mirror" => Ok(ImageAddressMode::MirrorRepeat),
        "black" => Ok(ImageAddressMode::ClampToBorder),
        _ => Err(MaterialReadError::new(attribute)),
    }
}

/// Identifies an authored material property that cannot be represented by the
/// render intent.  The caller must reject the whole look: substituting a
/// plausible value would make a typo or a wrong USD type look like a valid
/// material and would leave the ECS projection disagreeing with the stage.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MaterialReadError {
    attribute: String,
}

impl MaterialReadError {
    fn new(attribute: &str) -> Self {
        Self {
            attribute: attribute.to_string(),
        }
    }
}

/// Read a schema-declared USD token without treating a wrong value type as an
/// omitted token.  Texture controls use this rather than `text`, whose broad
/// textual coercion is appropriate for display labels but not for enum inputs.
fn read_material_token(
    reader: &dyn read::UsdReadObject,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<String>, MaterialReadError> {
    match reader.attr_value(path, attribute) {
        Some(Value::Token(value)) => Ok(Some(value.to_string())),
        Some(_) => Err(MaterialReadError::new(attribute)),
        None if reader.has_authored_attribute(path, attribute) => {
            Err(MaterialReadError::new(attribute))
        }
        None => Ok(None),
    }
}

/// Read one authored real material input while preserving omission as a
/// semantic default.  Connections are deliberately rejected here because the
/// scalar PBR path has no graph evaluator; texture-capable inputs go through
/// `load_tex` first and scalar-only inputs must be authored values.
fn read_material_real(
    reader: &dyn read::UsdReadObject,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<f32>, MaterialReadError> {
    if !reader.connections(path, attribute).is_empty() {
        return Err(MaterialReadError::new(attribute));
    }
    match reader.real_f32_at(path, attribute, 0.0) {
        Some(value) if value.is_finite() => Ok(Some(value)),
        Some(_) => Err(MaterialReadError::new(attribute)),
        None if reader.has_authored_attribute(path, attribute) => {
            Err(MaterialReadError::new(attribute))
        }
        None => Ok(None),
    }
}

/// Read one authored scalar USD color input.  `UsdPreviewSurface` declares
/// these as scalar `color3f`/`color3d`, not array primvars; accepting an array
/// here would reintroduce the type confusion that the display-primvar reader
/// intentionally avoids.
fn read_material_vec3(
    reader: &dyn read::UsdReadObject,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<Vec3>, MaterialReadError> {
    if !reader.connections(path, attribute).is_empty() {
        return Err(MaterialReadError::new(attribute));
    }
    let value = reader
        .attr_value_at(path, attribute, 0.0)
        .and_then(|value| {
            value
                .clone()
                .get::<[f32; 3]>()
                .map(|v| Vec3::new(v[0], v[1], v[2]))
                .or_else(|| {
                    value
                        .get::<[f64; 3]>()
                        .map(|v| Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32))
                })
        });
    match value {
        Some(value) if value.is_finite() => Ok(Some(value)),
        Some(_) => Err(MaterialReadError::new(attribute)),
        None if reader.has_authored_attribute(path, attribute) => {
            Err(MaterialReadError::new(attribute))
        }
        None => Ok(None),
    }
}

/// Read an authored boolean surface flag.  The shared USD boolean reader keeps
/// its documented integer spelling support, while malformed strings/arrays are
/// refused instead of becoming `false`.
fn read_material_bool(
    reader: &dyn read::UsdReadObject,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<bool>, MaterialReadError> {
    read_authored_bool_strict(reader, path, attribute)
        .map_err(|_| MaterialReadError::new(attribute))
}

/// Validate a `UsdPreviewSurface` value whose schema meaning is a unit
/// interval.  The USD default remains available through `None`; an authored
/// value outside the interval is malformed and is never clamped.
fn material_unit_interval(
    value: Option<f32>,
    attribute: &str,
) -> Result<Option<f32>, MaterialReadError> {
    match value {
        Some(value) if (0.0..=1.0).contains(&value) => Ok(Some(value)),
        Some(_) => Err(MaterialReadError::new(attribute)),
        None => Ok(None),
    }
}

/// Record the forwarding path as well as its endpoint. UsdShade owns terminal
/// resolution; this walk identifies which edits can invalidate its answer,
/// including repairs to a broken or cyclic connection.
fn surface_dependencies(
    reader: &dyn read::UsdReadObject,
    prim: &SdfPath,
) -> Result<UsdSurfaceDependencies, MaterialReadError> {
    let mut deps = UsdSurfaceDependencies::default();
    if let Some(material) = reader
        .bound_material(prim, lunco_usd_bevy_stage::MaterialPurpose::Render)
        .map_err(|_| MaterialReadError::new("material:binding"))?
    {
        let mut pending = vec![
            format!("{material}.outputs:surface"),
            format!("{material}.outputs:volume"),
        ];
        let mut visited = std::collections::HashSet::new();
        while let Some(property) = pending.pop() {
            if !visited.insert(property.clone()) {
                continue;
            }
            let (owner, name) = property
                .split_once('.')
                .ok_or(MaterialReadError::new("outputs:surface"))?;
            let path =
                SdfPath::new(owner).map_err(|_| MaterialReadError::new("outputs:surface"))?;
            pending.extend(reader.connections(&path, name));
            deps.0.insert(path);
        }
    }
    Ok(deps)
}

/// A live standard-surface read withheld an already admitted appearance. The
/// owner can recover on a later valid edit without clearing another domain's
/// projection diagnostic or rematerializing the geometry.
#[derive(Component)]
struct LiveSurfaceProjectionFailure(String);

fn withhold_live_surface(commands: &mut Commands, entity: Entity, message: String) {
    lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message.clone());
    commands.queue(move |world: &mut World| {
        let Ok(mut target) = world.get_entity_mut(entity) else {
            return;
        };
        let owns_failure = target
            .get::<UsdSceneProjectionFailed>()
            .is_none_or(|failure| {
                target
                    .get::<LiveSurfaceProjectionFailure>()
                    .is_some_and(|prior| prior.0 == failure.0)
            });
        if owns_failure {
            target.insert(UsdSceneProjectionFailed(message.clone()));
        }
        target.insert((LiveSurfaceProjectionFailure(message), Visibility::Hidden));
    });
}

/// How a shader input's `UsdUVTexture` connection resolved in this host.
enum TextureInput {
    /// Nothing is connected: the authored value (or baseline) applies.
    Unconnected,
    /// A valid texture is connected but this host cannot decode images. The
    /// channel stays texture-driven, so its constant value is not read.
    Withheld,
    /// The requested image.
    Image(Handle<Image>),
}

impl TextureInput {
    fn is_unconnected(&self) -> bool {
        matches!(self, Self::Unconnected)
    }
    fn handle(&self) -> Option<Handle<Image>> {
        match self {
            Self::Image(handle) => Some(handle.clone()),
            Self::Unconnected | Self::Withheld => None,
        }
    }
}

/// Authors the PBR appearance **intent** ([`lunco_render::PbrLook`]) for an
/// entity, resolving material bindings and shader networks if present, or
/// falling back to direct prim attributes.
///
/// This crate never names `StandardMaterial` — `lunco-render-bevy` observes the
/// `PbrLook` and binds the real material (see
/// `docs/architecture/render-decoupling.md`). Texture *loading* stays here: it
/// is `AssetServer` + `bevy_image` (sRGB per channel, `wrapS`/`wrapT` sampler
/// address modes), all render-free.
///
/// **Textures load only where images can be decoded** (`loads_textures`, the
/// presentation-host capability). A headless or server host installs no image
/// loader, so asking its `AssetServer` for an `Image` can only fail with a
/// missing-loader error per texture. Such a host still validates every authored
/// texture connection, colour space and wrap mode, and keeps the authored
/// colour and scalar channels of untextured inputs; a textured input holds no
/// handle (and no constant) there, because the host has nothing that could
/// ever decode or render it.
///
/// **Animated prims get an `unshared` look**: the material sampler
/// (`lunco-usd-bevy-animation::sample_usd_material_animation`) mutates the `PbrLook` every frame, and a
/// shared (content-keyed) look would mint a fresh material per frame and free
/// none. `unshared` gives it a private material the binder mutates in place.
fn read_standard_material(
    reader: &dyn read::UsdReadObject,
    sdf_path: &SdfPath,
    asset_server: &AssetServer,
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    twin_roots: Option<&lunco_assets_core::TwinRoots>,
    loads_textures: bool,
    dependencies: &mut UsdSurfaceDependencies,
) -> Result<PbrLook, MaterialReadError> {
    let mut base_color_texture = None;
    let mut emissive_texture = None;
    let mut metallic_roughness_texture = None;
    let mut normal_map_texture = None;
    let mut occlusion_texture = None;

    // Direct geometry attributes form the baseline. USD `color3f` values are
    // linear scene-referred, and the inspector writes `displayColor` from
    // `base_color.to_linear()`, so read them back as linear (not sRGB) to keep
    // the edit/save/reload round-trip stable.
    //
    // ARRAY-valued: `UsdGeomGprim` declares `color3f[] primvars:displayColor`, so
    // this reads `Vec3fVec`, not a scalar `color3f`. See `read_primvar_vec3`.
    let mut base_color = read_primvar_vec3_strict(reader, sdf_path, "primvars:displayColor")
        .map_err(|_| MaterialReadError::new("primvars:displayColor"))?
        .map(|v| Color::linear_rgb(v[0] as f32, v[1] as f32, v[2] as f32))
        .unwrap_or(Color::WHITE);

    // Emissive, metallic and roughness are **shader** inputs. They are NOT read from
    // the geometry, deliberately.
    //
    // This used to accept `inputs:metallic` (and bare `metallic`, `roughness`,
    // `reflectance`, `emissiveColor`, `inputs:perceptual_roughness`) authored
    // straight onto the Gprim. That is not valid USD — `inputs:*` is the
    // UsdShade namespace, and a `float inputs:metallic` on a Sphere is a value no
    // other DCC will ever read. The Inspector happily authored it, this read it
    // back, and the two bugs hid each other: scenes looked correct here and lost
    // their materials the moment they were opened anywhere else.
    //
    // Now there is exactly ONE way to have a material — bind one
    // (`lunco_usd_core::material::ensure_preview_surface_ops` builds it) — and exactly
    // one place these values come from: the bound `UsdPreviewSurface` below.
    // Deleting the fallback is the point: with it, nothing forces the correct
    // form; without it, the wrong form visibly does nothing.
    let mut emissive = LinearRgba::BLACK;
    let mut metallic = 0.0f32;
    let mut roughness = 0.5f32;

    // UsdPreviewSurface transparency + refraction. Default opaque (alpha 1) and
    // the glass-ish `ior` 1.5 USD uses; overridden only when a bound shader
    // authors `inputs:opacity` / `inputs:opacityThreshold` / `inputs:ior`.
    //
    // Geometry-baseline transparency: the standard UsdGeomGprim
    // `primvars:displayOpacity` lets a simple prim be translucent WITHOUT a
    // bound shader network. A bound shader's `inputs:opacity` still wins below.
    // A sub-1 value flips `AlphaMode::Blend` via the rule further down; opaque
    // marker assets omit this optional primvar.
    // `primvars:displayOpacity` ONLY — the bare `displayOpacity` alias is gone.
    // It is not a UsdGeomGprim attribute, and accepting it meant a typo'd primvar
    // still worked here and nowhere else. ARRAY-valued (`float[]`) by schema.
    let mut alpha = material_unit_interval(
        read_primvar_f32_strict(reader, sdf_path, "primvars:displayOpacity")
            .map_err(|_| MaterialReadError::new("primvars:displayOpacity"))?,
        "primvars:displayOpacity",
    )?
    .unwrap_or(1.0);
    let mut ior = 1.5f32;
    let mut opacity_threshold = 0.0f32;

    // Clearcoat layer.
    let mut clearcoat = 0.0f32;
    let mut clearcoat_roughness = 0.0f32;

    // Specular tint — only meaningful under `useSpecularWorkflow = 1`. White (untinted)
    // unless the shader says otherwise, matching `StandardMaterial`'s default.
    let mut specular_tint = LinearRgba::WHITE;

    // A bound material shader network overrides individual channels where it
    // authors them. Channels the shader omits — or whose texture connection
    // fails to resolve — keep the geometry baseline above rather than reverting
    // to a flat-white default.
    if let Some(shader_path) = reader.bound_shader(sdf_path).map_err(|error| {
        error!(
            "[usd-bevy] {} surface resolution failed: {error}",
            sdf_path.as_str()
        );
        MaterialReadError::new("material:binding")
    })? {
        dependencies.0.insert(shader_path.clone());
        use bevy::image::{ImageLoaderSettings, ImageSampler, ImageSamplerDescriptor};

        // Resolve a shader input's connected `UsdUVTexture` to a loadable image
        // handle, or `None` if it has no connection / file / resolvable path.
        // `is_color` is the channel's default color space (true = sRGB for
        // albedo/emissive, false = linear data for metallic/roughness/normal/AO);
        // a `UsdUVTexture inputs:sourceColorSpace` of `raw`/`sRGB` overrides it.
        // `inputs:wrapS`/`wrapT` drive the sampler address modes at load time.
        let mut load_tex =
            |input: &str, is_color: bool| -> Result<TextureInput, MaterialReadError> {
                let conn = match reader.connection_source(&shader_path, input) {
                    Some(conn) => conn,
                    None if reader.connections(&shader_path, input).is_empty() => {
                        return Ok(TextureInput::Unconnected);
                    }
                    None => return Err(MaterialReadError::new(input)),
                };
                let texture_path =
                    parent_prim_path(&conn).ok_or_else(|| MaterialReadError::new(input))?;
                dependencies.0.insert(texture_path.clone());
                let asset_path = reader
                    .asset_identifier(&texture_path, "inputs:file")
                    .map_err(|error| {
                        error!(
                            "[usd-bevy] {} texture `{input}` rejected: {error}",
                            sdf_path.as_str()
                        );
                        MaterialReadError::new(input)
                    })?
                    .ok_or_else(|| MaterialReadError::new(input))?;
                let resolved = lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
                    asset_server,
                    stage_id,
                    &asset_path,
                    twin_roots,
                    reader.native_asset_paths(),
                )
                .map_err(|error| {
                    error!(
                        "[usd-bevy] {} texture `{input}` rejected: {error}",
                        sdf_path.as_str()
                    );
                    MaterialReadError::new(input)
                })?;

                let is_srgb =
                    match read_material_token(reader, &texture_path, "inputs:sourceColorSpace")?
                        .as_deref()
                    {
                        Some("sRGB") => true,
                        Some("raw") => false,
                        Some("auto") | None => is_color,
                        Some(_) => {
                            return Err(MaterialReadError::new("inputs:sourceColorSpace"));
                        }
                    };
                let addr_u = usd_wrap_to_address(
                    read_material_token(reader, &texture_path, "inputs:wrapS")?.as_deref(),
                    "inputs:wrapS",
                )?;
                let addr_v = usd_wrap_to_address(
                    read_material_token(reader, &texture_path, "inputs:wrapT")?.as_deref(),
                    "inputs:wrapT",
                )?;

                if !loads_textures {
                    return Ok(TextureInput::Withheld);
                }

                Ok(TextureInput::Image(
                    asset_server
                        .load_builder()
                        .with_settings(move |s: &mut ImageLoaderSettings| {
                            s.is_srgb = is_srgb;
                            let mut d = ImageSamplerDescriptor::linear();
                            d.address_mode_u = addr_u;
                            d.address_mode_v = addr_v;
                            s.sampler = ImageSampler::Descriptor(d);
                        })
                        .load::<Image>(resolved),
                ))
            };

        // diffuseColor: texture, else authored value, else geometry baseline.
        let base_color_input = load_tex("inputs:diffuseColor", true)?;
        base_color_texture = base_color_input.handle();
        if base_color_input.is_unconnected() {
            if let Some(c) = read_material_vec3(reader, &shader_path, "inputs:diffuseColor")? {
                base_color = Color::linear_rgb(c.x, c.y, c.z);
            }
        }

        // emissiveColor
        let emissive_input = load_tex("inputs:emissiveColor", true)?;
        emissive_texture = emissive_input.handle();
        if emissive_input.is_unconnected() {
            if let Some(c) = read_material_vec3(reader, &shader_path, "inputs:emissiveColor")? {
                emissive = LinearRgba::new(c.x, c.y, c.z, 1.0);
            }
        }

        // metallic. A connected picture gives the value; the factor it is
        // multiplied by is then 1, not the value of an unconnected input.
        let metallic_input = load_tex("inputs:metallic", false)?;
        let metallic_texture = metallic_input.handle();
        if metallic_input.is_unconnected() {
            if let Some(m) = material_unit_interval(
                read_material_real(reader, &shader_path, "inputs:metallic")?,
                "inputs:metallic",
            )? {
                metallic = m;
            }
        } else {
            metallic = 1.0;
        }

        // roughness. `inputs:roughness` ONLY — `inputs:perceptual_roughness` is
        // Bevy's field name, not a UsdPreviewSurface input, and accepting it here
        // just taught callers to author a value usdview will never read.
        let roughness_input = load_tex("inputs:roughness", false)?;
        let roughness_texture = roughness_input.handle();
        if roughness_input.is_unconnected() {
            if let Some(r) = material_unit_interval(
                read_material_real(reader, &shader_path, "inputs:roughness")?,
                "inputs:roughness",
            )? {
                roughness = r;
            }
        } else {
            roughness = 1.0;
        }

        // The renderer reads both from one picture, packed as glTF packs them:
        // roughness in green, metallic in blue. Any other wiring would draw a
        // different channel than the one authored, so it is refused.
        let wired = |input: &str| {
            reader
                .connection_source(&shader_path, input)
                .and_then(|source| {
                    source
                        .rsplit_once('.')
                        .map(|(prim, output)| (prim.to_owned(), output.to_owned()))
                })
        };
        let roughness_wire = wired("inputs:roughness");
        let metallic_wire = wired("inputs:metallic");
        for (input, wire, channel) in [
            ("inputs:roughness", &roughness_wire, "outputs:g"),
            ("inputs:metallic", &metallic_wire, "outputs:b"),
        ] {
            if wire.as_ref().is_some_and(|(_, output)| output != channel) {
                error!(
                    "[usd-bevy] {} texture `{input}` rejected: it must read `{channel}` of a picture with roughness in green and metallic in blue",
                    sdf_path.as_str()
                );
                return Err(MaterialReadError::new(input));
            }
        }
        if let (Some((rough, _)), Some((metal, _))) = (&roughness_wire, &metallic_wire) {
            if rough != metal {
                error!(
                    "[usd-bevy] {} texture `inputs:metallic` rejected: roughness and metallic must read one picture",
                    sdf_path.as_str()
                );
                return Err(MaterialReadError::new("inputs:metallic"));
            }
        }

        metallic_roughness_texture = roughness_texture.or(metallic_texture);

        normal_map_texture = load_tex("inputs:normal", false)?.handle();
        occlusion_texture = load_tex("inputs:occlusion", false)?.handle();

        // NOTE: there is no `inputs:reflectance`. `UsdPreviewSurface` has no such
        // input — its specular strength is `inputs:ior` (read below), and Bevy's
        // `reflectance` is derived from it in `lunco-render-bevy`. We used to author
        // and read a private `inputs:reflectance` inside UsdShade's reserved `inputs:`
        // namespace: writer and reader agreed with each other and with nothing else,
        // so scenes looked right here and lost the value everywhere else. Same bug as
        // the bare `metallic`/`roughness` on the Gprim, described above.

        // Specular workflow: `useSpecularWorkflow = 1` describes a dielectric by
        // `specularColor` instead of metalness → force metallic 0 (USD's specular
        // workflow has no metalness channel), and carry the tint.
        if read_material_real(reader, &shader_path, "inputs:useSpecularWorkflow")?.unwrap_or(0.0)
            >= 0.5
        {
            metallic = 0.0;
            if let Some(c) = read_material_vec3(reader, &shader_path, "inputs:specularColor")? {
                specular_tint = LinearRgba::rgb(c[0], c[1], c[2]);
            }
        }

        // Clearcoat layer (UsdPreviewSurface ↔ StandardMaterial 1:1).
        if let Some(c) = material_unit_interval(
            read_material_real(reader, &shader_path, "inputs:clearcoat")?,
            "inputs:clearcoat",
        )? {
            clearcoat = c;
        }
        if let Some(cr) = material_unit_interval(
            read_material_real(reader, &shader_path, "inputs:clearcoatRoughness")?,
            "inputs:clearcoatRoughness",
        )? {
            clearcoat_roughness = cr;
        }

        // Transparency: scalar `inputs:opacity` drives base-color alpha; a
        // connected opacity cannot be represented by the PBR intent because it
        // has no separate opacity texture slot. Reject it rather than claiming
        // Blend while retaining an unrelated opaque alpha.
        if let Some(o) = material_unit_interval(
            read_material_real(reader, &shader_path, "inputs:opacity")?,
            "inputs:opacity",
        )? {
            alpha = o;
        }
        opacity_threshold = material_unit_interval(
            read_material_real(reader, &shader_path, "inputs:opacityThreshold")?,
            "inputs:opacityThreshold",
        )?
        .unwrap_or(0.0);

        if let Some(i) = read_material_real(reader, &shader_path, "inputs:ior")? {
            if i <= 0.0 {
                return Err(MaterialReadError::new("inputs:ior"));
            }
            ior = i;
        }
    }

    // UsdPreviewSurface alpha semantics → `SurfaceAlpha`: a non-zero
    // `opacityThreshold` is a cutout (`Mask`); otherwise any sub-1 opacity is
    // alpha-blended; fully-opaque stays `Opaque` so
    // the depth-sorted transparent pass is only paid for when needed.
    //
    // `lunco:surface:additive` is a gprim-level USD surface policy, not a
    // shader opacity. It is the standard authored meaning of an emissive volume
    // such as an engine plume: add radiance without occluding the terrain behind
    // it. Read it here, at the USD material boundary, so every additive surface
    // (not only this episode's plume) gets the same render semantics.
    let additive = read_material_bool(reader, sdf_path, "lunco:surface:additive")?.unwrap_or(false);
    // `UsdPreviewSurface` has no standard unlit switch. The registered
    // LunCoSurfaceAPI property is the project-level spelling for a scene
    // annotation that must bypass light, normal, and shadow evaluation; it
    // maps directly to the generic PbrLook render intent.
    let unlit = read_material_bool(reader, sdf_path, "lunco:surface:unlit")?.unwrap_or(false);
    let alpha_mode = if additive {
        SurfaceAlpha::Add
    } else if opacity_threshold > 0.0 {
        SurfaceAlpha::Mask(opacity_threshold)
    } else if alpha < 1.0 {
        SurfaceAlpha::Blend
    } else {
        SurfaceAlpha::Opaque
    };
    // Entity-level cast intent is authored on the gprim, beside the standard
    // material network. It remains outside material sharing: two prims may use
    // the same UsdPreviewSurface while differing in shadow casting.
    let no_shadow_cast =
        read_material_bool(reader, sdf_path, "primvars:doNotCastShadows")?.unwrap_or(false);

    let draw_order = match read_material_token(reader, sdf_path, SurfaceDrawOrder::PROPERTY)? {
        Some(token) => SurfaceDrawOrder::from_token(&token)
            .ok_or_else(|| MaterialReadError::new(SurfaceDrawOrder::PROPERTY))?,
        None => SurfaceDrawOrder::Normal,
    };

    // An animated material channel means the sampler rewrites this look every
    // frame → it MUST NOT share a content-keyed material (that leaks one material
    // per distinct value, forever). `unshared` = a private material the binder
    // mutates in place.
    let animated = read::attr_has_time_samples(reader, sdf_path, "primvars:displayColor")
        || attr_has_time_samples(reader, sdf_path, "primvars:displayOpacity")
        || reader
            .bound_shader(sdf_path)
            .map_err(|error| {
                error!(
                    "[usd-bevy] {} surface resolution failed: {error}",
                    sdf_path.as_str()
                );
                MaterialReadError::new("material:binding")
            })?
            .is_some_and(|shader| {
                ANIMATED_SHADER_INPUTS
                    .iter()
                    .any(|i| attr_has_time_samples(reader, &shader, i))
            });

    Ok(PbrLook {
        base_color: base_color.with_alpha(alpha).to_linear(),
        emissive,
        perceptual_roughness: roughness,
        metallic,
        ior,
        clearcoat,
        clearcoat_perceptual_roughness: clearcoat_roughness,
        specular_tint,
        alpha: alpha_mode,
        draw_order,
        textures: PbrTextures {
            base_color: base_color_texture,
            emissive: emissive_texture,
            metallic_roughness: metallic_roughness_texture,
            normal_map: normal_map_texture,
            occlusion: occlusion_texture,
        },
        unlit,
        unshared: animated,
        // `doubleSided` — core `UsdGeomGprim`, and it was not being read at all.
        //
        // It matters most for TRIMMED surfaces. A trim cuts a genuine hole, and
        // the moment there is a hole you can see the far side of the shell
        // through it. Single-sided, those backfaces are culled and the opening
        // reads as a hole from outside but as nothing at all from within — which
        // is exactly how HAB-1's arched doorway presented: visible from one side
        // only, with a black interior.
        //
        // USD's fallback is `false`, and that is kept: back-face culling is the
        // right default for closed solids and halves the fragment work. An asset
        // that opens itself up asks for the other behaviour explicitly.
        double_sided: read_material_bool(reader, sdf_path, "doubleSided")?.unwrap_or(false),
        // `primvars:doNotCastShadows` — OMNIVERSE'S name, not one of ours. RTX
        // reads it on the gprim and Composer surfaces it as the mesh's "Cast
        // Shadows" toggle, so a scene authored there arrives here with its shadow
        // intent intact. Its polarity already matches `no_shadow_cast`.
        //
        // Alpha does NOT answer this question: a blended surface is still
        // rasterised opaquely into the shadow map, so a translucent plume throws a
        // hard shadow until this says otherwise. Read on the GPRIM, not the shader
        // — two prims sharing one material can disagree about casting, and
        // `material:binding` is not the place to say so.
        no_shadow_cast,
        ..default()
    })
}

/// A DEM terrain owns a procedural mesh even when the initial USD projection has
/// no `UsdGeomGprim` shape to queue. Keep its standard USD appearance intent on
/// the owner so the later static mesh assembly is immediately renderable. This is
/// deliberately restricted to the explicit terrain API plus DEM asset modes; an
/// arbitrary Xform must not acquire a material merely because it may gain geometry
/// from another subsystem.
fn is_procedural_terrain_visual_owner(
    reader: &dyn read::UsdReadObject,
    sdf_path: &SdfPath,
) -> bool {
    reader.has_api_schema(sdf_path, "LunCoTerrainAPI")
        && matches!(
            reader.text(sdf_path, "lunco:assetMode").as_deref(),
            Some("dem") | Some("layered")
        )
}

/// UsdGeom visibility changes never invalidate geometry or physics ownership.
fn claims_visibility_edit(reader: &dyn UsdReadObject, path: &SdfPath, attribute: &str) -> bool {
    matches!(
        attribute,
        "visibility" | "guideVisibility" | "proxyVisibility" | "renderVisibility"
    ) && !attr_has_time_samples(reader, path, "visibility")
}

/// Apply the current native visibility to the affected composed descendants.
/// Traverse the composed subtree, not the entire ECS scene, and keep existing
/// mesh, collider, and script identities intact.
fn refresh_visibility(
    world: &mut World,
    stage_id: AssetId<UsdStageAsset>,
    paths: &lunco_usd_bevy_core::live_edit::UsdPropertyChanges,
) {
    let facts = {
        let Some(stage) = world
            .get_non_send::<CanonicalStages>()
            .and_then(|stages| stages.get(stage_id))
        else {
            return;
        };
        let view = stage.view();
        let index = world.resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        let mut pending = paths.keys().cloned().collect::<Vec<_>>();
        let mut visited = std::collections::BTreeSet::new();
        let mut facts = Vec::new();
        while let Some(path) = pending.pop() {
            if !visited.insert(path.clone()) {
                continue;
            }
            pending.extend(UsdRead::children(&view, &path));
            let entities: Vec<_> = index
                .in_stage(stage_id, path.as_str())
                .iter()
                .copied()
                .filter(|entity| world.get::<UsdVisualVisibility>(*entity).is_some())
                .collect();
            if !entities.is_empty() {
                facts.push((
                    UsdRead::effective_visibility(&view, &path),
                    attr_has_time_samples(&view, &path, "visibility"),
                    entities,
                ));
            }
        }
        facts
    };
    let roots = {
        let index = world.resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        paths
            .keys()
            .flat_map(|path| index.in_stage(stage_id, path.as_str()).iter().copied())
            .collect::<Vec<_>>()
    };
    for (result, animated, entities) in facts {
        for entity in entities {
            let Ok(mut target) = world.get_entity_mut(entity) else {
                continue;
            };
            match &result {
                Ok(value) => {
                    let authored = if *value == openusd_schemas::geom::PurposeVisibility::Invisible
                    {
                        Visibility::Hidden
                    } else {
                        Visibility::Visible
                    };
                    let Some(mut state) = target.get_mut::<UsdVisualVisibility>() else {
                        continue;
                    };
                    let previous_failure = state.failure.take();
                    state.authored = authored;
                    state.animated = animated;
                    if !animated {
                        target.remove::<lunco_usd_bevy_scene::UsdSampledVisibility>();
                    }
                    if previous_failure.as_ref().is_some_and(|message| {
                        target
                            .get::<UsdSceneProjectionFailed>()
                            .is_some_and(|failure| &failure.0 == message)
                    }) {
                        target.remove::<UsdSceneProjectionFailed>();
                    }
                }
                Err(error) => {
                    let message = format!("cannot resolve native effective visibility: {error}");
                    let previous_failure = target
                        .get_mut::<UsdVisualVisibility>()
                        .and_then(|mut state| state.failure.replace(message.clone()));
                    if target
                        .get::<UsdSceneProjectionFailed>()
                        .is_none_or(|failure| previous_failure.as_ref() == Some(&failure.0))
                    {
                        target.insert(UsdSceneProjectionFailed(message.clone()));
                    }
                    target.insert(Visibility::Hidden);
                    error!("[usd-bevy] {message}");
                    world.trigger(lunco_core::RuntimeError {
                        name: "usd-visual-sync-failed".to_owned(),
                        message,
                    });
                }
            }
        }
    }
    lunco_usd_bevy_scene::visibility::reconcile_runtime_visibility(world, &roots);
}

/// Attach one prepared PBR intent together with a ready mesh.
fn apply_standard_material(
    reader: &dyn read::UsdReadObject,
    sdf_path: &SdfPath,
    mesh_handle: &Handle<Mesh>,
    entity_cmd: &mut EntityCommands,
    asset_server: &AssetServer,
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    twin_roots: Option<&lunco_assets_core::TwinRoots>,
    loads_textures: bool,
) -> Result<(), MaterialReadError> {
    apply_standard_material_intent(
        reader,
        sdf_path,
        entity_cmd,
        asset_server,
        stage_id,
        twin_roots,
        loads_textures,
    )?;
    entity_cmd.try_insert(Mesh3d(mesh_handle.clone()));
    Ok(())
}

/// Attach the authored PBR intent before its CPU mesh is available.
///
/// `PbrLook` is an appearance contract independent of geometry. Keeping it on
/// the USD entity during mesh preparation lets render binding and simulation
/// observe the authored look without waiting for a worker result.
fn apply_standard_material_intent(
    reader: &dyn read::UsdReadObject,
    sdf_path: &SdfPath,
    entity_cmd: &mut EntityCommands,
    asset_server: &AssetServer,
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    twin_roots: Option<&lunco_assets_core::TwinRoots>,
    loads_textures: bool,
) -> Result<(), MaterialReadError> {
    let mut dependencies = surface_dependencies(reader, sdf_path)?;
    let look = read_standard_material(
        reader,
        sdf_path,
        asset_server,
        stage_id,
        twin_roots,
        loads_textures,
        &mut dependencies,
    );
    entity_cmd.try_insert(dependencies);
    entity_cmd.try_insert(look?);
    Ok(())
}

/// Refresh standard PBR appearance on geometry bound to an edited
/// `UsdPreviewSurface`. The authored stage and geometry entities stay live;
/// the render owner recomputes only the appearance intent that the renderer
/// binds to `StandardMaterial`.
fn refresh_standard_surface_material_intents(
    mut changes: MessageReader<UsdSceneChangeBatch>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
    asset_server: Res<AssetServer>,
    twin_roots: Option<Res<lunco_assets_core::TwinRoots>>,
    index: Res<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    prims: Query<(
        &UsdPrimPath,
        Option<&UsdVisualMeshTarget>,
        Option<&UsdSurfaceDependencies>,
        Has<LiveSurfaceProjectionFailure>,
    )>,
    looks: Query<&PbrLook>,
    custom_shaders: Query<(), With<lunco_usd_bevy_scene::UsdVisualShaderBound>>,
    presentation: Option<Res<UsdGeometryPresentation>>,
    mut commands: Commands,
) {
    let loads_textures = presentation.is_some();
    let mut edited_prims = std::collections::HashMap::new();
    let mut changed_bindings = std::collections::HashMap::new();
    let mut resynced = std::collections::HashMap::new();
    let mut edited_producers = std::collections::HashMap::new();
    for change in changes.read() {
        let Some(stage_asset) = stages.get(change.stage_id) else {
            continue;
        };
        let (reader, _) = canonical.reader_for(change.stage_id, stage_asset);
        resynced
            .entry(change.stage_id)
            .or_insert_with(std::collections::BTreeSet::new)
            .extend(
                change
                    .resynced_prim_paths
                    .iter()
                    .filter_map(|p| SdfPath::new(p).ok()),
            );
        for info in &change.info_paths {
            let Some((path, property)) = info.split_once('.') else {
                continue;
            };
            let Ok(prim) = SdfPath::new(path) else {
                continue;
            };
            if property == "material:binding" || property == "apiSchemas" {
                changed_bindings
                    .entry(change.stage_id)
                    .or_insert_with(std::collections::BTreeSet::new)
                    .insert(prim);
                continue;
            }
            match UsdRead::type_name(&reader, &prim).as_deref() {
                Some("Shader" | "NodeGraph" | "Material") => {
                    if lunco_usd_bevy_stage::is_shading_network_property(property) {
                        edited_producers
                            .entry(change.stage_id)
                            .or_insert_with(std::collections::BTreeSet::new)
                            .insert(prim);
                    }
                }
                // The look of a medium holds the size of the geometry it fills.
                _ if matches!(property, "size" | "radius" | "height")
                    && UsdRead::bound_terminal(&reader, &prim).is_ok_and(|bound| {
                        bound.is_some_and(|bound| {
                            bound.terminal == lunco_usd_bevy_stage::MaterialTerminal::Volume
                        })
                    }) =>
                {
                    edited_prims
                        .entry(change.stage_id)
                        .or_insert_with(std::collections::HashSet::new)
                        .insert(path.to_owned());
                }
                _ if property == "doubleSided"
                    || matches!(
                        property,
                        "primvars:displayColor"
                            | "primvars:displayOpacity"
                            | "primvars:doNotCastShadows"
                    )
                    || property.starts_with("lunco:surface:") =>
                {
                    edited_prims
                        .entry(change.stage_id)
                        .or_insert_with(std::collections::HashSet::new)
                        .insert(path.to_owned());
                }
                _ => {}
            }
        }
    }
    if edited_prims.is_empty()
        && edited_producers.is_empty()
        && changed_bindings.is_empty()
        && resynced.values().all(|paths| paths.is_empty())
    {
        return;
    }

    // A producer value edit refreshes only actual bound consumers, including
    // texture nodes outside the material's namespace. The dependency set is
    // recorded by the same reader that resolved the material.
    let edited_stages: std::collections::BTreeSet<_> = edited_prims
        .keys()
        .chain(edited_producers.keys())
        .chain(changed_bindings.keys())
        .chain(resynced.keys())
        .copied()
        .collect();
    let members = edited_stages
        .iter()
        .flat_map(|stage| index.stage_prims(*stage));
    for (_, entity) in members {
        let Ok((prim_path, visual_target, dependencies, was_failed)) = prims.get(entity) else {
            continue;
        };
        let stage_id = prim_path.stage_handle.id();
        let Some(stage_asset) = stages.get(stage_id) else {
            continue;
        };
        let Ok(sdf_path) = SdfPath::new(&prim_path.path) else {
            continue;
        };
        let changed_binding = changed_bindings
            .get(&stage_id)
            .is_some_and(|roots| roots.iter().any(|root| sdf_path.has_prefix(root)))
            || resynced
                .get(&stage_id)
                .is_some_and(|roots| roots.iter().any(|root| sdf_path.has_prefix(root)));
        let changed_network = dependencies.is_some_and(|deps| {
            edited_producers
                .get(&stage_id)
                .is_some_and(|paths| !deps.0.is_disjoint(paths))
                || resynced.get(&stage_id).is_some_and(|roots| {
                    roots
                        .iter()
                        .any(|root| deps.0.iter().any(|producer| producer.has_prefix(root)))
                })
        });
        if !changed_binding
            && !changed_network
            && !edited_prims
                .get(&stage_id)
                .is_some_and(|paths| paths.contains(&prim_path.path))
        {
            continue;
        }
        let (reader, _) = canonical.reader_for(stage_id, stage_asset);
        let target = visual_target.map_or(entity, |target| target.0);
        let was_custom = custom_shaders.contains(target);
        if dependencies.is_none() && !was_custom && !looks.contains(target) {
            continue;
        }
        let mut next_dependencies = match surface_dependencies(&reader, &sdf_path) {
            Ok(deps) => deps,
            Err(error) => {
                withhold_live_surface(
                    &mut commands,
                    entity,
                    format!("{sdf_path}: invalid {}", error.attribute),
                );
                continue;
            }
        };
        let appearance = UsdRead::bound_shader(&reader, &sdf_path).and_then(|shader| {
            let custom = shader.as_ref().is_some_and(|shader| {
                UsdRead::has_authored_attribute(&reader, shader, "info:wesl:sourceAsset")
            });
            if custom || was_custom {
                commands.trigger(lunco_usd_bevy_scene::UsdSurfaceShaderEdit {
                    prim: entity,
                    target,
                    custom,
                });
            }
            if custom {
                return Ok(None);
            }
            read_standard_material(
                &reader,
                &sdf_path,
                &asset_server,
                stage_id,
                twin_roots.as_deref(),
                loads_textures,
                &mut next_dependencies,
            )
            .map(Some)
            .map_err(|error| {
                format!(
                    "{sdf_path} has malformed material attribute `{}`",
                    error.attribute
                )
            })
        });
        // Keep dependencies discovered during a failed read so fixing a newly
        // connected producer can recover the same geometry.
        if dependencies != Some(&next_dependencies) {
            commands.entity(entity).insert(next_dependencies);
        }
        match appearance {
            Ok(look) => {
                if let Some(look) = look
                    && !looks.get(target).is_ok_and(|current| *current == look)
                {
                    commands.entity(target).insert(look);
                }
                if was_failed {
                    commands.queue(move |world: &mut World| {
                        let Ok(mut target) = world.get_entity_mut(entity) else {
                            return;
                        };
                        if let Some(prior) = target.take::<LiveSurfaceProjectionFailure>() {
                            if target
                                .get::<UsdSceneProjectionFailed>()
                                .is_some_and(|failure| failure.0 == prior.0)
                            {
                                target.remove::<UsdSceneProjectionFailed>();
                                if !target.contains::<UsdSceneProjected>() {
                                    target.insert(UsdSceneProjectionQueued);
                                }
                            }
                        }
                        lunco_usd_bevy_scene::visibility::reconcile_runtime_visibility(
                            world,
                            &[entity],
                        );
                    });
                }
            }
            Err(message) => {
                withhold_live_surface(&mut commands, entity, message);
            }
        }
    }
}

type PendingResetXformStack = (
    With<UsdResetXformStack>,
    Or<(
        Without<UsdResetXformStackApplied>,
        Changed<UsdResetXformStack>,
    )>,
);

fn has_reset_xform_stack_work(
    pending: Query<(), PendingResetXformStack>,
    restore: Query<(), (With<UsdResetXformStackApplied>, Without<UsdResetXformStack>)>,
) -> bool {
    !pending.is_empty() || !restore.is_empty()
}

/// Re-anchor every `!resetXformStack!` prim onto its stage's world frame.
///
/// Native USD reset semantics discard the ancestor stack and operations
/// preceding the sentinel. The remaining local-to-world is its own op
/// stack and nothing else. A projection that leaves it parented under its USD
/// parent silently multiplies the ancestor chain back in, which is the exact
/// value the author asked to drop (the canonical use is a prop authored
/// underneath a moving rig that must nonetheless stay put in the world).
///
/// The anchor is the topmost ancestor still belonging to the SAME stage: the
/// entity that carries this stage's world frame in the projection. Reparenting
/// to that entity rather than to nothing keeps the stage's own placement — a
/// twin mounted into a grid at a spawn pose stays inside its twin, and the
/// grid/`big_space` frame contract is preserved: a prim directly below the
/// nested scene Grid remains grid-direct, while deeper descendants remain
/// ordinary children. What the sentinel drops
/// is everything USD-authored between the prim and that root, which is the whole
/// of the ancestor chain the stage itself defines.
///
/// The applied state retains the authored parent for reset retirement. A
/// changed reset fact re-expresses a freshly projected local matrix once;
/// continuous frames retain the corrected pose without applying it again.
fn detach_reset_xform_stack_prims(
    mut commands: Commands,
    q_reset: Query<
        (
            Entity,
            &UsdPrimPath,
            &ChildOf,
            &Transform,
            Option<&UsdResetXformStackApplied>,
        ),
        PendingResetXformStack,
    >,
    q_restore: Query<
        (Entity, &UsdPrimPath, &UsdResetXformStackApplied),
        Without<UsdResetXformStack>,
    >,
    q_prims: Query<(&UsdPrimPath, Option<&ChildOf>, &Transform)>,
    q_grids: Query<&big_space::prelude::Grid>,
    q_entities: Query<()>,
) {
    for (entity, prim, applied) in &q_restore {
        let parent = applied.authored_parent;
        if !q_entities.contains(parent) {
            let message = format!(
                "{} cannot restore its retired authored parent {parent}",
                prim.path
            );
            commands
                .entity(entity)
                .try_insert((
                    UsdSceneProjectionFailed(message.clone()),
                    Visibility::Hidden,
                ))
                .remove::<UsdResetXformStackApplied>();
            lunco_core::trigger_runtime_error(&mut commands, "usd-visual-sync-failed", message);
            continue;
        }
        let mut restored = commands.entity(entity);
        restored
            .try_insert(ChildOf(parent))
            .remove::<UsdResetXformStackApplied>();
        if q_grids.get(parent).is_err() {
            restored.try_remove::<CellCoord>();
        }
    }
    for (entity, prim, child_of, local, applied) in q_reset.iter() {
        let authored_parent = applied.map_or(child_of.parent(), |applied| applied.authored_parent);
        let mut anchor = None;
        let mut node = authored_parent;
        let mut seen = std::collections::HashSet::new();
        let mut failed = false;
        loop {
            if !seen.insert(node) {
                let message = format!("{} has a cyclic ECS ancestor chain at {node}", prim.path);
                commands
                    .entity(entity)
                    .try_insert((
                        UsdSceneProjectionFailed(message.clone()),
                        Visibility::Hidden,
                    ))
                    .remove::<UsdResetXformStack>()
                    .remove::<UsdResetXformStackApplied>();
                lunco_core::trigger_runtime_error(&mut commands, "usd-visual-sync-failed", message);
                failed = true;
                break;
            }
            let Ok((ancestor, ancestor_parent, _)) = q_prims.get(node) else {
                // Above the stage's own prims — the grid/mount anchor. Whatever
                // we found last is the stage root.
                break;
            };
            if ancestor.stage_handle != prim.stage_handle {
                // A different stage mounted above this one; its frame is the
                // mount, not this stage's world.
                break;
            }
            anchor = Some(node);
            match ancestor_parent {
                Some(p) => node = p.parent(),
                None => break,
            }
        }
        if failed {
            continue;
        }
        let Some(anchor) = anchor else {
            // No same-stage ancestor contributes a transform at this boundary.
            commands
                .entity(entity)
                .try_insert(UsdResetXformStackApplied { authored_parent });
            continue;
        };
        let Ok((_, _, stage_root_local)) = q_prims.get(anchor) else {
            continue;
        };
        // The stage root entity carries the authored transform of the root
        // prim.  Reparenting below it would therefore still apply that
        // transform, even though USD's reset sentinel drops *the entire* USD
        // ancestor stack.  Keep the entity under the stage root (so its mount
        // and big-space frame remain intact), but express this prim's local
        // matrix in the root entity's frame.
        // A projected quaternion retains f32 norm roundoff. Normalize it in
        // f64 before matrix composition so rotation cannot invent scale.
        let matrix_d = |transform: &Transform| {
            bevy::math::DMat4::from_scale_rotation_translation(
                transform.scale.as_dvec3(),
                transform.rotation.as_dquat().normalize(),
                transform.translation.as_dvec3(),
            )
        };
        let reset_matrix = matrix_d(stage_root_local).inverse() * matrix_d(local);
        let path = SdfPath::new(&prim.path).expect("projected USD prim has a valid path");
        let reset_local =
            match lunco_usd_bevy_stage::project_transform_matrix_d(reset_matrix, &path) {
                Ok(transform) => transform,
                Err(error) => {
                    let message = error.to_string();
                    commands.entity(entity).try_insert((
                        UsdSceneProjectionFailed(message.clone()),
                        Visibility::Hidden,
                    ));
                    lunco_core::trigger_runtime_error(
                        &mut commands,
                        "usd-visual-sync-failed",
                        message,
                    );
                    continue;
                }
            };
        info!(
            "[usd-bevy] {} resets its transform stack — projecting onto the stage world frame ({anchor:?})",
            prim.path,
        );
        let mut entity_commands = commands.entity(entity);
        if let Ok(grid) = q_grids.get(anchor) {
            let (cell, local_translation) =
                grid.translation_to_grid(reset_local.translation.as_dvec3());
            entity_commands.try_insert((
                ChildOf(anchor),
                Transform {
                    translation: local_translation,
                    ..reset_local
                },
                cell,
                UsdResetXformStackApplied { authored_parent },
            ));
        } else {
            entity_commands.try_insert((
                ChildOf(anchor),
                reset_local,
                UsdResetXformStackApplied { authored_parent },
            ));
            entity_commands.try_remove::<CellCoord>();
        }
    }
}

#[cfg(test)]
mod point_instance_mesh_binding_tests {
    use super::*;

    #[test]
    fn point_instance_binding_follows_prototype_and_preserves_private_edits() {
        let mut app = App::new();
        let mut meshes = Assets::<Mesh>::default();
        let original = meshes.add(Mesh::from(Cuboid::new(1.0, 1.0, 1.0)));
        let replacement = meshes.add(Mesh::from(Cuboid::new(2.0, 2.0, 2.0)));
        let private = meshes.add(Mesh::from(Cuboid::new(3.0, 3.0, 3.0)));
        app.insert_resource(meshes)
            .add_systems(Update, resolve_point_instancer_meshes);
        let stage = Handle::<UsdStageAsset>::default();
        let prototype = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Prototype".into(),
                },
                Mesh3d(original.clone()),
                PbrLook::default(),
                SharedMeshAsset,
            ))
            .id();
        let instances = (0..2)
            .map(|index| {
                app.world_mut()
                    .spawn(UsdPointInstance {
                        stage_id: stage.id(),
                        index,
                        id: index as i64,
                        prototype_path: "/Prototype".into(),
                    })
                    .id()
            })
            .collect::<Vec<_>>();
        app.update();
        for entity in &instances {
            assert_eq!(
                app.world().get::<Mesh3d>(*entity).unwrap().0.id(),
                original.id()
            );
            assert!(app.world().get::<SharedMeshAsset>(*entity).is_some());
        }
        app.world_mut()
            .get_mut::<PbrLook>(instances[0])
            .unwrap()
            .perceptual_roughness = 0.17;
        app.world_mut()
            .entity_mut(instances[1])
            .insert(Mesh3d(private.clone()))
            .remove::<SharedMeshAsset>();
        app.world_mut()
            .entity_mut(prototype)
            .insert(Mesh3d(replacement.clone()));
        app.update();
        assert_eq!(
            app.world().get::<Mesh3d>(instances[0]).unwrap().0.id(),
            replacement.id()
        );
        assert_eq!(
            app.world()
                .get::<PbrLook>(instances[0])
                .unwrap()
                .perceptual_roughness,
            0.17
        );
        assert_eq!(
            app.world().get::<Mesh3d>(instances[1]).unwrap().0.id(),
            private.id()
        );
        assert!(app.world().get::<SharedMeshAsset>(instances[1]).is_none());
        app.world_mut()
            .entity_mut(prototype)
            .insert(Mesh3d(original.clone()))
            .remove::<SharedMeshAsset>();
        app.update();
        assert_eq!(
            app.world().get::<Mesh3d>(instances[0]).unwrap().0.id(),
            original.id()
        );
        assert!(app.world().get::<SharedMeshAsset>(instances[0]).is_none());
        app.world_mut()
            .entity_mut(prototype)
            .insert((Mesh3d(replacement.clone()), SharedMeshAsset));
        app.update();
        assert_eq!(
            app.world().get::<Mesh3d>(instances[0]).unwrap().0.id(),
            replacement.id()
        );
        assert!(app.world().get::<SharedMeshAsset>(instances[0]).is_some());
        assert_eq!(
            app.world().get::<Mesh3d>(instances[1]).unwrap().0.id(),
            private.id()
        );
        assert!(app.world().get::<SharedMeshAsset>(instances[1]).is_none());
    }
}

#[cfg(test)]
mod reset_xform_stack_tests {
    use super::*;

    #[test]
    fn reset_rotation_does_not_invent_nonuniform_collider_scale() {
        let mut app = App::new();
        app.add_systems(Update, detach_reset_xform_stack_prims);
        let stage = Handle::<UsdStageAsset>::default();
        let root = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Root".into(),
                },
                Transform::IDENTITY,
            ))
            .id();
        let mut bodies = Vec::new();
        for i in 0..50 {
            bodies.push(
                app.world_mut()
                    .spawn((
                        UsdPrimPath {
                            stage_handle: stage.clone(),
                            path: format!("/Root/Body{i}"),
                        },
                        Transform::from_rotation(Quat::from_euler(
                            EulerRot::XYZ,
                            i as f32 * 0.13,
                            i as f32 * 0.27,
                            i as f32 * 0.43,
                        )),
                        UsdResetXformStack,
                        ChildOf(root),
                    ))
                    .id(),
            );
        }
        app.update();
        for body in bodies {
            assert_eq!(app.world().get::<Transform>(body).unwrap().scale, Vec3::ONE);
        }
    }

    #[test]
    fn reset_ignores_stage_root_authored_transform_but_keeps_mount() {
        let mut app = App::new();
        app.add_systems(Update, detach_reset_xform_stack_prims);

        let mount = app.world_mut().spawn((Transform::default(),)).id();
        let stage = Handle::<UsdStageAsset>::default();
        let root = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Root".into(),
                },
                Transform::from_xyz(10.0, 0.0, 0.0),
                ChildOf(mount),
            ))
            .id();
        let parent = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Root/Parent".into(),
                },
                Transform::from_xyz(20.0, 0.0, 0.0),
                ChildOf(root),
            ))
            .id();
        let reset = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage,
                    path: "/Root/Parent/Reset".into(),
                },
                Transform::from_xyz(3.0, 0.0, 0.0),
                UsdResetXformStack,
                ChildOf(parent),
            ))
            .id();

        app.update();

        assert_eq!(app.world().get::<ChildOf>(reset).unwrap().parent(), root);
        let local = app.world().get::<Transform>(reset).unwrap();
        assert!((local.translation.x + 7.0).abs() < 1e-5);
    }

    #[test]
    fn reset_corrects_a_direct_stage_root_child_once() {
        let mut app = App::new();
        app.add_systems(Update, detach_reset_xform_stack_prims);

        let mount = app.world_mut().spawn((Transform::default(),)).id();
        let stage = Handle::<UsdStageAsset>::default();
        let root = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Root".into(),
                },
                Transform::from_xyz(10.0, 0.0, 0.0),
                ChildOf(mount),
            ))
            .id();
        let reset = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage,
                    path: "/Root/Reset".into(),
                },
                Transform::from_xyz(3.0, 0.0, 0.0),
                UsdResetXformStack,
                ChildOf(root),
            ))
            .id();

        app.update();
        let first = app.world().get::<Transform>(reset).unwrap().translation.x;
        assert!((first + 7.0).abs() < 1e-5);
        assert!(
            app.world()
                .get::<UsdResetXformStackApplied>(reset)
                .is_some()
        );

        app.update();
        let second = app.world().get::<Transform>(reset).unwrap().translation.x;
        assert!((second - first).abs() < 1e-5);
    }
}

#[cfg(test)]
mod child_admission_tests {
    use super::*;

    /// Two stage rebuilds in a row reset a prim between two batches of its
    /// children. Every child is admitted again, including the ones the first
    /// rebuild had already spawned.
    #[test]
    fn reset_between_child_batches_admits_every_child_again() {
        let mut app = App::new();
        app.init_resource::<UsdPendingChildAdmissions>()
            .add_observer(on_usd_prim_removed);
        let stage = Handle::<UsdStageAsset>::default();
        let parent = app
            .world_mut()
            .spawn(UsdPrimPath {
                stage_handle: stage.clone(),
                path: "/Scene".into(),
            })
            .id();
        let paths = ["/Scene/Ground", "/Scene/Route"];
        let enqueue = |pending: &mut UsdPendingChildAdmissions| {
            for path in paths {
                pending.enqueue(parent, &SdfPath::new(path).unwrap());
            }
        };

        let admitted = app.world_mut().spawn_empty().id();
        let mut pending = app.world_mut().resource_mut::<UsdPendingChildAdmissions>();
        enqueue(&mut pending);
        assert_eq!(pending.pop_first_ready().unwrap().0, paths[0]);
        pending.refresh_live_child_keys(parent, Default::default(), Default::default());
        assert!(pending.insert_live_child_key(parent, stage.id(), paths[0].into()));
        pending.register_child_entity(parent, admitted);
        assert!(!pending.finish_child(parent));

        let prim = app
            .world_mut()
            .entity_mut(parent)
            .take::<UsdPrimPath>()
            .unwrap();
        app.world_mut().entity_mut(parent).insert(prim);

        let mut pending = app.world_mut().resource_mut::<UsdPendingChildAdmissions>();
        assert!(!pending.has_parent(parent));
        enqueue(&mut pending);
        for path in paths {
            assert_eq!(pending.pop_first_ready().unwrap().0, path);
            if pending.needs_live_child_key_refresh(parent, false, None) {
                pending.refresh_live_child_keys(parent, Default::default(), Default::default());
            }
            assert!(
                pending.insert_live_child_key(parent, stage.id(), path.into()),
                "{path} was skipped after the reset"
            );
            pending.finish_child(parent);
        }
        assert!(!pending.has_parent(parent));
    }
}

#[cfg(test)]
mod instance_identity_tests {
    //! Gap G2/B.1: descendants of a runtime-spawned USD instance must derive a
    //! hierarchical identity from the instance root, so two spawns of the same
    //! asset (identical composed prim paths) don't collide.
    use super::*;
    use lunco_core::{GlobalEntityId, Provenance, identity::derive_id};

    #[test]
    fn preview_projection_is_local_even_when_source_has_a_content_path() {
        assert_eq!(
            usd_projection_provenance(
                true,
                false,
                Some("assets/scenes/parts.usda".into()),
                "/Parts",
            ),
            Some(Provenance::Local)
        );
        assert_eq!(
            usd_projection_provenance(
                false,
                true,
                Some("assets/scenes/parts.usda".into()),
                "/Parts/Wheel",
            ),
            Some(Provenance::Local)
        );
        assert_eq!(
            usd_projection_provenance(
                false,
                false,
                Some("assets/scenes/parts.usda".into()),
                "/Parts/Wheel",
            ),
            Some(Provenance::Content {
                namespace: "usd".into(),
                source: "assets/scenes/parts.usda".into(),
                path: "/Parts/Wheel".into(),
            })
        );
    }

    #[test]
    fn role_is_path_relative_to_root() {
        assert_eq!(instance_role("/SolarPanel", "/SolarPanel/Frame"), "Frame");
        assert_eq!(
            instance_role("/SolarPanel", "/SolarPanel/Frame/Bolt"),
            "Frame/Bolt"
        );
        // Prefix mismatch → fall back to the full (slash-trimmed) path.
        assert_eq!(instance_role("/SolarPanel", "/Other/Frame"), "Other/Frame");
        // Root itself (degenerate) → non-empty fallback, never "".
        assert_eq!(instance_role("/SolarPanel", "/SolarPanel"), "SolarPanel");
    }

    /// The core regression: two instances of the SAME asset compose identical
    /// prim paths, so the same role string — yet distinct root ids must yield
    /// distinct descendant ids. Drives the real resolver system.
    #[test]
    fn two_instances_of_same_asset_get_distinct_descendant_ids() {
        let mut app = App::new();

        // Two instance roots, each pinned to a unique (replicated) id.
        let root_a = app.world_mut().spawn(GlobalEntityId::from_raw(1001)).id();
        let root_b = app.world_mut().spawn(GlobalEntityId::from_raw(2002)).id();

        // A descendant of each — identical asset-local path "/Rover/Wheel_FL".
        let spawn_member = |app: &mut App, root: Entity| {
            app.world_mut()
                .spawn((
                    UsdInstanceMember {
                        root,
                        root_path: "/Rover".into(),
                    },
                    UsdPrimPath {
                        stage_handle: Handle::default(),
                        path: "/Rover/Wheel_FL".into(),
                    },
                    UsdSceneProjected,
                ))
                .id()
        };
        let wheel_a = spawn_member(&mut app, root_a);
        let wheel_b = spawn_member(&mut app, root_b);

        app.world_mut()
            .run_system_cached(resolve_usd_instance_identities)
            .unwrap();

        let pa = app.world().get::<Provenance>(wheel_a).cloned().unwrap();
        let pb = app.world().get::<Provenance>(wheel_b).cloned().unwrap();

        // Hierarchical: same role, different parent.
        assert_eq!(
            pa,
            Provenance::Derived {
                parent: 1001,
                role: "Wheel_FL".into()
            }
        );
        assert_eq!(
            pb,
            Provenance::Derived {
                parent: 2002,
                role: "Wheel_FL".into()
            }
        );

        // The whole point: the derived ids are distinct (no collision) and
        // deterministic.
        let id_a = derive_id(&pa).unwrap();
        let id_b = derive_id(&pb).unwrap();
        assert_ne!(id_a, id_b, "two instances must not collide");
        assert_eq!(derive_id(&pa).unwrap(), id_a, "derive_id is deterministic");

        // Membership consumed → each member resolves exactly once.
        assert!(app.world().get::<UsdInstanceMember>(wheel_a).is_none());
    }

    /// A member whose root has no id yet stays parked (no premature/colliding
    /// id), so the upgrade is correctly deferred to a later frame.
    #[test]
    fn member_waits_for_root_id() {
        let mut app = App::new();
        let root = app.world_mut().spawn_empty().id(); // no GlobalEntityId yet
        let member = app
            .world_mut()
            .spawn((
                UsdInstanceMember {
                    root,
                    root_path: "/Rover".into(),
                },
                UsdPrimPath {
                    stage_handle: Handle::default(),
                    path: "/Rover/Wheel_FL".into(),
                },
                UsdSceneProjected,
            ))
            .id();

        app.world_mut()
            .run_system_cached(resolve_usd_instance_identities)
            .unwrap();

        // Still parked: no Derived stamped, membership retained for retry.
        assert!(app.world().get::<Provenance>(member).is_none());
        assert!(app.world().get::<UsdInstanceMember>(member).is_some());
    }

    /// A member whose bounded projection is unfinished keeps its membership:
    /// its own instantiation and its children's admission still read it. An
    /// upgrade before then would be overwritten by that instantiation's scope.
    #[test]
    fn member_waits_for_its_projection_to_finish() {
        let mut app = App::new();
        let root = app.world_mut().spawn(GlobalEntityId::from_raw(1001)).id();
        let spawn_member = |app: &mut App| {
            app.world_mut()
                .spawn((
                    UsdInstanceMember {
                        root,
                        root_path: "/Rover".into(),
                    },
                    UsdPrimPath {
                        stage_handle: Handle::default(),
                        path: "/Rover/Wheel_FL".into(),
                    },
                ))
                .id()
        };
        let queued = spawn_member(&mut app);
        app.world_mut()
            .entity_mut(queued)
            .insert(UsdSceneAwaitingStage);
        let admitting_children = spawn_member(&mut app);
        app.world_mut()
            .entity_mut(admitting_children)
            .insert((UsdSceneProjected, UsdSceneAwaitingStage));

        app.world_mut()
            .run_system_cached(resolve_usd_instance_identities)
            .unwrap();

        for member in [queued, admitting_children] {
            assert!(app.world().get::<Provenance>(member).is_none());
            assert!(app.world().get::<UsdInstanceMember>(member).is_some());
        }

        app.world_mut()
            .entity_mut(admitting_children)
            .remove::<UsdSceneAwaitingStage>();
        app.world_mut()
            .run_system_cached(resolve_usd_instance_identities)
            .unwrap();
        assert!(matches!(
            app.world().get::<Provenance>(admitting_children),
            Some(Provenance::Derived { parent: 1001, .. })
        ));
    }
}

#[cfg(test)]
mod wrap_tests {
    //! `UsdUVTexture` wrap-token → Bevy sampler address-mode mapping.
    use super::*;
    use bevy::image::ImageAddressMode;

    #[test]
    fn usd_wrap_tokens_map_to_address_modes() {
        assert_eq!(
            usd_wrap_to_address(Some("clamp"), "inputs:wrapS").expect("clamp"),
            ImageAddressMode::ClampToEdge
        );
        assert_eq!(
            usd_wrap_to_address(Some("mirror"), "inputs:wrapS").expect("mirror"),
            ImageAddressMode::MirrorRepeat
        );
        assert_eq!(
            usd_wrap_to_address(Some("black"), "inputs:wrapS").expect("black"),
            ImageAddressMode::ClampToBorder
        );
        assert_eq!(
            usd_wrap_to_address(Some("repeat"), "inputs:wrapS").expect("repeat"),
            ImageAddressMode::Repeat
        );
        // "useMetadata" and absent both fall back to Repeat.
        assert_eq!(
            usd_wrap_to_address(Some("useMetadata"), "inputs:wrapS").expect("metadata"),
            ImageAddressMode::Repeat
        );
        assert_eq!(
            usd_wrap_to_address(None, "inputs:wrapS").expect("absent"),
            ImageAddressMode::Repeat
        );
        assert!(usd_wrap_to_address(Some("invalid"), "inputs:wrapS").is_err());
    }
}
