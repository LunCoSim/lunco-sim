//! Render-free USD scene contracts for Bevy.
//!
//! This package owns the ECS identity and lifecycle facts shared by USD
//! projection consumers. It intentionally contains no meshes, materials,
//! cameras, lights, windows, or render queue. The visual adapter inserts
//! [`UsdSceneProjected`] after it has committed the structural USD hierarchy;
//! physics, simulation, tools, and UI can consume that fact without importing
//! the visual implementation. It also owns the shared composed collision
//! envelopes used for placement and read-only scene inspection.

pub mod billboard;
pub mod collision;
mod geometry;
pub mod prim_fact_cache;
pub mod prim_index;
pub mod signals;
pub mod visibility;

use bevy::asset::{AssetEvent, AssetId, AssetLoadFailedEvent};
use bevy::ecs::hierarchy::ChildOf;
use bevy::prelude::*;
use lunco_core::{ComponentChanges, ComponentChangesAppExt, ReflectReplaceOnWrite};
use lunco_usd_bevy_stage::{UsdInstanceRoot, UsdStageAsset};

pub use geometry::{
    MeshCollisionApproximationError, ShapeDims, UsdGeomAxis, UsdMeshTopology,
    primitive_dimension_attribute, primitive_frame_is_shared, read_geometry_orientation,
    read_mesh_collision_approximation, read_primitive_axis, read_shape_dims, read_usd_mesh_indexed,
    read_usd_mesh_points, read_usd_mesh_topology, usd_axis_to_dquat, usd_axis_to_quat,
    usd_plane_surface_vertices,
};

/// Installs render-free USD scene lifecycle bookkeeping.
///
/// The scene contract owns stage-load failure cleanup and revision invalidation;
/// visual, physics, and simulation projections consume the resulting facts.
pub struct UsdScenePlugin;

impl Plugin for UsdScenePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<prim_index::UsdPrimIndex>();
        app.register_type::<UsdSceneProjectionFailed>();
        app.add_message::<visibility::VisibilityProjectionChanged>()
            .add_observer(visibility::queue_visibility_projection)
            .add_systems(
                PostUpdate,
                visibility::reconcile_new_visibility_projections
                    .run_if(
                        bevy::ecs::schedule::common_conditions::on_message::<
                            visibility::VisibilityProjectionChanged,
                        >,
                    )
                    .in_set(visibility::UsdVisibilityReconcileSet)
                    .before(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate),
            );
        app.register_type::<billboard::UsdBillboard>();
        app.register_type::<billboard::BillboardViewText>();
        app.add_observer(retire_billboard_view_text);
        app.track_component_changes::<UsdPrimPath>()
            .init_resource::<UsdStageRevision>()
            .add_systems(PreUpdate, bump_usd_stage_revision)
            .add_systems(
                Update,
                fail_awaiting_stage_prims.run_if(
                    bevy::ecs::schedule::common_conditions::on_message::<
                        AssetLoadFailedEvent<UsdStageAsset>,
                    >,
                ),
            );
    }
}

fn retire_billboard_view_text(
    removed: On<Remove<billboard::UsdBillboard>>,
    mut commands: Commands,
) {
    commands
        .entity(removed.entity)
        .try_remove::<billboard::BillboardViewText>();
}

/// The USD prim represented by a Bevy entity.
///
/// This is scene identity, not a visual component. Every domain projection
/// that needs to associate an ECS entity with composed USD reads uses this
/// component and the stage asset handle it carries.
#[derive(Component, Reflect, Debug, Clone)]
#[component(
    immutable,
    on_insert = prim_index::index_prim,
    on_discard = prim_index::unindex_prim
)]
#[reflect(Component, Clone, ReplaceOnWrite)]
pub struct UsdPrimPath {
    /// Handle to the loaded composed USD stage asset.
    pub stage_handle: Handle<UsdStageAsset>,
    /// Absolute USD prim path within the stage.
    pub path: String,
}

/// A render-free projection of one entry in a standard
/// [`UsdGeomPointInstancer`]. It is not a USD prim and therefore intentionally
/// has no [`UsdPrimPath`]; the parent instancer owns the authored identity while
/// this component carries the ordered array index and prototype target needed
/// by the visual adapter.
#[derive(Component, Debug, Clone)]
pub struct UsdPointInstance {
    /// Stage containing the prototype target.
    pub stage_id: AssetId<UsdStageAsset>,
    /// Zero-based position in the authored `positions`/`protoIndices` arrays.
    pub index: usize,
    /// Stable authored id, or the array index when `ids` is omitted.
    pub id: i64,
    /// Ordered `prototypes` relationship target.
    pub prototype_path: String,
}

/// The aggregate visual projection of a standard `UsdGeomPointInstancer`.
///
/// The prototype paths are retained only as a lookup key for the renderer;
/// authored positions, ids, and transforms remain on the child
/// [`UsdPointInstance`] projections.
#[derive(Component, Debug, Clone)]
pub struct UsdPointInstancer {
    /// Stage containing the relationship targets.
    pub stage_handle: Handle<UsdStageAsset>,
    /// Ordered targets from the authored `prototypes` relationship.
    pub prototype_paths: Vec<String>,
}

impl Default for UsdPrimPath {
    fn default() -> Self {
        Self {
            stage_handle: Handle::default(),
            path: "/".to_owned(),
        }
    }
}

/// Whether this exact stage owns the current authoritative scene mount.
/// Preview and inactive document stages do not hold the simulation clock.
pub fn is_authoritative_scene_stage(world: &World, scene_id: AssetId<UsdStageAsset>) -> bool {
    let Some(root) = world
        .get_resource::<lunco_core::SceneMountState>()
        .and_then(lunco_core::SceneMountState::active_root)
    else {
        return false;
    };
    world
        .get::<UsdPrimPath>(root)
        .is_some_and(|path| path.stage_handle.id() == scene_id)
}

/// Whether this stage belongs to a live scene mount, including additive imports.
/// Independent document previews have their document's lifetime instead.
pub fn is_mounted_scene_stage(world: &World, stage: AssetId<UsdStageAsset>) -> bool {
    world
        .get_resource::<lunco_core::SceneMountState>()
        .is_some_and(|mounts| {
            mounts.roots().any(|root| {
                world
                    .get::<UsdPrimPath>(root)
                    .is_some_and(|path| path.stage_handle.id() == stage)
            })
        })
}

/// Monotonic signal that a USD-to-ECS scene projection may have changed.
///
/// Consumers use this resource as an invalidation signal for derived indexes;
/// it is deliberately a counter rather than a hash of derived state.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsdStageRevision(pub u64);

impl UsdStageRevision {
    /// Publish one scene projection change.
    pub fn bump(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }
}

/// Raise [`UsdStageRevision`] when scene identity or the loaded stage changes.
pub fn bump_usd_stage_revision(
    mut revision: ResMut<UsdStageRevision>,
    identities: Res<ComponentChanges<UsdPrimPath>>,
    mut stage_events: MessageReader<AssetEvent<UsdStageAsset>>,
) {
    let stage_changed = stage_events.read().any(|event| {
        matches!(
            event,
            AssetEvent::Modified { .. } | AssetEvent::LoadedWithDependencies { .. }
        )
    });
    if identities.is_changed() || stage_changed {
        revision.bump();
    }
}

/// Marks the entity whose structural USD projection has been committed.
///
/// The name is intentionally independent of presentation: physics and
/// simulation may consume the committed USD hierarchy even while a visual mesh
/// is still streaming or no renderer is present.
#[derive(Component, Debug, Clone, Copy)]
pub struct UsdSceneProjected;

/// Requests that domain projections discard derived state for an entity before
/// its USD subtree is projected again.
///
/// The scene runtime publishes this lifecycle boundary without naming any
/// domain implementation. Each projection owns its derived components and
/// consumes the message when it needs to invalidate them.
#[derive(Message, Debug, Clone, Copy)]
pub struct UsdSceneProjectionReset {
    /// Entity whose derived projection state must be invalidated.
    pub entity: Entity,
}

/// Composed material producers read by this surface, including unresolved terminal targets.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct UsdSurfaceDependencies(pub std::collections::BTreeSet<openusd::sdf::Path>);

/// A projected prim's effective contact material changed without altering its mass or geometry.
#[derive(Event)]
pub struct UsdContactMaterialChanged(pub Entity);

/// Publishes one coalesced live-stage change batch after its ECS projection.
///
/// Consumers use the owning prim paths to invalidate only derived facts that
/// depend on those paths. The generation identifies the canonical composed
/// view that the batch reconciled; it is not itself a request for a whole-stage
/// scan.
#[derive(Message, Debug, Clone)]
pub struct UsdSceneChangeBatch {
    /// Stage whose composed view was reconciled.
    pub stage_id: AssetId<UsdStageAsset>,
    /// Canonical stage generation projected by this batch.
    pub stage_generation: u64,
    /// Structurally resynced prim paths, including composed dependents.
    pub resynced_prim_paths: Vec<String>,
    /// Properties whose authored connection targets changed.
    pub connection_paths: std::collections::BTreeSet<String>,
    /// Properties whose sample topology may need to be re-planned.
    pub sample_paths: std::collections::BTreeSet<String>,
    /// Exact property or prim paths from the coalesced non-structural notices.
    pub info_paths: Vec<String>,
    /// Owning prim paths for authored, non-structural property changes.
    pub info_prim_paths: Vec<String>,
    /// Info-only prim paths whose changed properties are exclusively USD
    /// transform opinions. A structural resync on the same path remains a
    /// separate invalidation signal.
    pub transform_only_prim_paths: Vec<String>,
}

/// Boundary after the USD asset has been synchronized into the live ECS scene.
///
/// The visual projector owns the producer system, while headless projections
/// use this set for ordering without depending on the visual implementation.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UsdSceneSyncSet;

/// Admitted USD prim identities, hierarchy and authored transforms. Consumers
/// that only need composed facts can start source I/O here.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UsdPrimProjectionSet;

/// Boundary after bounded USD scene and geometry projection has committed.
///
/// Simulation, shader intent, and presentation readiness consume this shared
/// contract instead of naming the visual projector's systems directly.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UsdVisualProjectionSet;

/// Per-frame authored USD samples admitted before spatial and light consumers.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UsdAnimationSampleSet;

/// The child that draws this prim's mesh when the prim's own frame has other
/// users.
///
/// The visual projection mounts an axial primitive this way, and wheel setup
/// mounts a wheel mesh that rolls apart from its owner. The USD entity keeps
/// the identity and the authored pose. The target remains render-free so
/// shader and simulation projections do not depend on the visual crate.
#[derive(Component, Debug, Clone, Copy)]
pub struct UsdVisualMeshTarget(pub Entity);

/// Marker: native USD composition reports a `!resetXformStack!`
/// sentinel, so UsdGeomXformable defines its local-to-world as its OWN op stack
/// alone — the ancestor chain is not part of it.
///
/// Composition of the prim's local transform already honours the sentinel
/// ([`lunco_usd_bevy_stage::local_transform_at`]); the marker is what carries that fact into the
/// ECS, where "world" is an accumulated `GlobalTransform` and the only way to
/// ignore ancestors is to stop being their descendant.
/// The visual projection does the reparent.
#[derive(Component, Reflect, Debug, Clone, Copy, Default)]
#[reflect(Component)]
pub struct UsdResetXformStack;

/// The projection expressed this resetting prim in the world frame of its stage.
///
/// A reset prim may already be directly under the stage root, so its parent alone
/// cannot tell "already corrected" from "still carrying the root's authored
/// transform".
#[derive(Component, Debug, Clone, Copy)]
pub struct UsdResetXformStackApplied {
    /// The parent to return to when the prim stops resetting its stack.
    pub authored_parent: Entity,
}

/// Primitive geometry basis that this entity's `Transform` includes.
///
/// The visual projection composes the `axis` rotation into the pose of a
/// primitive whose frame has no other user. A writer that replaces the
/// authored rotation of such a prim applies this basis to the new value.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct UsdPoseGeometryBasis(pub Quat);

/// Composed visibility and the optional scene-local presentation override.
/// Geometry remains admitted independently of visibility. The authored value
/// is refreshed by the USD visual owner; the runtime value is owned by the
/// publishing script (or the local application).
#[derive(Component, Debug, Clone)]
pub struct UsdVisualVisibility {
    /// Current effective authored visibility, including ancestor opinions:
    /// `Hidden` or `Visible`, never `Inherited`. The purpose of a prim hides the
    /// prim alone, so the drawn child of a hidden collision proxy is shown.
    pub authored: Visibility,
    /// Whether the authored animation sampler owns the visibility channel.
    pub animated: bool,
    /// A rejected visibility update withholds this presentation until corrected.
    pub failure: Option<String>,
}

/// Scene-local visibility opinion on a single composed namespace root.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeVisibilityOverride {
    pub visible: bool,
    pub script: Option<lunco_core::GlobalEntityId>,
}

/// Initial visibility of a native runtime presentation entity with no USD
/// prim. The shared visibility owner restores this value on Clear.
#[derive(Component, Debug, Clone, Copy)]
pub struct NativeViewVisibility(pub bool);

/// Current sampled ordinary visibility; animation publishes this fact, never
/// writes Bevy Visibility directly. The namespace visibility owner consumes it.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsdSampledVisibility(pub bool);

/// Marks a render target whose appearance is owned by a custom shader.
///
/// This is an intent marker only. The render binder consumes it together with
/// `ShaderLook`; the scene contract must not depend on `bevy_pbr`.
#[derive(Component, Debug, Clone, Copy)]
pub struct UsdVisualShaderBound;

/// A bound geometry changed shader ownership or needs its custom shader re-read.
#[derive(Event, Debug, Clone, Copy)]
pub struct UsdSurfaceShaderEdit {
    pub prim: Entity,
    pub target: Entity,
    pub custom: bool,
}

/// Presentation override for one USD prim in an editor preview.
///
/// This is transient viewport intent. It does not author USD `visibility` and
/// is absent when the prim should use its composed authored presentation.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsdPrimDisplayMode {
    /// Force the prim's render target to draw normally.
    Visible,
    /// Hide the prim's render target.
    Invisible,
    /// Draw the render target as a wire contour without its surface material.
    Contour,
}

/// Holds scene admission while a prim awaits its stage or direct-child queue.
///
/// This is a scene-lifecycle fact rather than a visual implementation detail:
/// camera presentation, readiness, tools, and simulation use it to distinguish
/// an incomplete scene from one that has no authored content. A projected
/// parent keeps the marker until its bounded child continuation is admitted.
#[derive(Component, Debug, Clone, Copy)]
pub struct UsdSceneAwaitingStage;

/// Marks a scene prim or projected parent with work in the bounded structural
/// projection queue.
#[derive(Component, Debug, Clone, Copy)]
pub struct UsdSceneProjectionQueued;

/// Marks a scene prim whose detached geometry projection is still running.
/// Structural scene projection is complete, but presentation readiness may
/// still wait for the geometry and its bounds.
#[derive(Component, Debug, Clone, Copy)]
pub struct UsdSceneGeometryPending;

/// Terminal failure produced while projecting a composed USD prim.
#[derive(Component, Reflect, Debug, Clone, PartialEq, Eq)]
#[reflect(Component)]
pub struct UsdSceneProjectionFailed(pub String);

/// Terminal asset failure recorded until the scene transaction consumes it.
///
/// This is a scene-lifecycle fact, not a visual diagnostic. Keeping it in the
/// render-free scene package lets headless simulation and document commands
/// close a failed mount without depending on placeholder presentation.
#[derive(Resource, Debug, Clone)]
pub struct FailedSceneLoad {
    pub stage_id: bevy::asset::AssetId<UsdStageAsset>,
    pub error: String,
}

/// Makes a failed stage load terminal for prims parked on it.
fn fail_awaiting_stage_prims(
    mut ev: MessageReader<AssetLoadFailedEvent<UsdStageAsset>>,
    q: Query<(Entity, &UsdPrimPath), With<UsdSceneAwaitingStage>>,
    mut commands: Commands,
) {
    for failure in ev.read() {
        let parked: Vec<Entity> = q
            .iter()
            .filter(|(_, prim_path)| prim_path.stage_handle.id() == failure.id)
            .map(|(entity, _)| entity)
            .collect();
        if parked.is_empty() {
            continue;
        }
        error!(
            "[usd-scene] stage {} failed to load ({}) — {} prim(s) waiting on it will never instantiate and are being dropped",
            failure.path,
            failure.error,
            parked.len()
        );
        for entity in parked {
            commands.entity(entity).try_despawn();
        }
        commands.insert_resource(FailedSceneLoad {
            stage_id: failure.id,
            error: failure.error.to_string(),
        });
    }
}

/// Marks a USD prim that owns a primitive fallback while a glTF scene payload
/// is loading. The visual projector inserts this scene fact; the optional
/// diagnostics plugin consumes it to hide or replace the fallback.
#[derive(Component, Debug, Clone, Copy)]
pub struct GlbPlaceholder;

/// Marks a prim with `lunco:placeholder = true`: a hidden shape that stands for the
/// glTF scene of a sibling prim in tools that cannot load the scene.
#[derive(Component, Debug, Clone, Copy)]
pub struct AuthoredPlaceholder;

/// Asset URI associated with a [`GlbPlaceholder`].
#[derive(Component, Debug, Clone)]
pub struct PlaceholderAssetUri(pub String);

/// Marks an entity whose USD xform or appearance contains time-sampled data.
///
/// The visual adapter plans and samples the channels, while physics and other
/// consumers can use the marker to distinguish authored animation from static
/// scene state without depending on the visual crate.
#[derive(Component, Reflect, Debug, Clone, Copy, Default)]
#[reflect(Component)]
pub struct UsdAnimated {
    /// USD time code of the last transform admitted to the presentation.
    pub pose_time_code: f64,
}

/// The native sampler currently drives this prim's ordered transform stack.
#[derive(Component)]
pub struct UsdAnimatedTransform;

/// Another owner supplies this prim's pose: in a presentation World, the
/// simulation snapshot of its body; for a part of a skeleton, its joints. The animation sampler leaves its transform
/// to that owner and samples only its visibility and appearance.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct UsdPoseExternal;

/// A `SkelRoot` prim: the skeletons and the prims they move are below it. The
/// projection inserts it again each time it projects the prim.
#[derive(Component, Debug, Clone, Copy)]
pub struct UsdSkelRoot;

/// Root of a live, scene-owned USD mount.
#[derive(Component, Debug, Clone, Copy)]
pub struct UsdSceneRoot;

/// Root marker for a render-only USD preview hierarchy.
#[derive(Component, Default, Debug, Clone, Copy)]
pub struct UsdPreviewOnly;

/// Maximum number of parent links inspected by scene hierarchy queries.
pub const MAX_SCENE_HIERARCHY_DEPTH: usize = 1024;

/// Returns whether an entity belongs to a preview hierarchy.
pub fn is_preview_only(
    entity: Entity,
    child_of: &Query<&ChildOf>,
    preview_roots: &Query<(), With<UsdPreviewOnly>>,
) -> bool {
    // Passes over a whole scene ask this for every prim, mostly with no preview open.
    if preview_roots.is_empty() {
        return false;
    }
    let mut current = entity;
    for _ in 0..MAX_SCENE_HIERARCHY_DEPTH {
        if preview_roots.contains(current) {
            return true;
        }
        let Ok(parent) = child_of.get(current) else {
            return false;
        };
        current = parent.parent();
    }
    warn!(
        "[usd-scene] preview hierarchy exceeded 1024 ancestors at {:?}",
        entity
    );
    false
}

/// World-query variant of [`is_preview_only`].
pub fn is_preview_only_entity(world: &World, entity: Entity) -> bool {
    let mut current = entity;
    for _ in 0..MAX_SCENE_HIERARCHY_DEPTH {
        if world.get::<UsdPreviewOnly>(current).is_some() {
            return true;
        }
        let Some(parent) = world.get::<ChildOf>(current).map(ChildOf::parent) else {
            return false;
        };
        current = parent;
    }
    warn!(
        "[usd-scene] preview hierarchy exceeded 1024 ancestors at {:?}",
        entity
    );
    false
}

/// Return whether an entity belongs to a preview's authoritative hierarchy.
///
/// The preview root itself is included. The bounded walk prevents malformed
/// ECS hierarchies from turning a selection or readiness query into an
/// unbounded loop.
pub fn is_preview_entity(entity: Entity, root: Entity, parents: &Query<&ChildOf>) -> bool {
    if entity == root {
        return true;
    }
    let mut current = entity;
    for _ in 0..MAX_SCENE_HIERARCHY_DEPTH {
        let Ok(parent) = parents.get(current) else {
            return false;
        };
        current = parent.parent();
        if current == root {
            return true;
        }
    }
    warn!(
        "[usd-scene] preview hierarchy exceeded 1024 ancestors at {:?}",
        entity
    );
    false
}

/// Resolve the live scene root above an entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneRootAncestorError {
    /// A parent relationship points to an entity that no longer exists.
    MissingParentEntity,
    /// The hierarchy exceeded the bounded traversal depth.
    DepthExceeded,
}

/// Live entities with their authored scene parent, when a runtime owner moved
/// them out of the scene hierarchy ([`lunco_core::SceneParent`]).
pub type SceneMembers<'w, 's> = Query<'w, 's, (Entity, Option<&'static lunco_core::SceneParent>)>;

pub fn scene_root_ancestor(
    entity: Entity,
    scene_roots: &Query<(), With<UsdSceneRoot>>,
    child_of: &Query<&ChildOf>,
    members: &SceneMembers,
) -> Result<Option<Entity>, SceneRootAncestorError> {
    walk_scene_root(
        entity,
        |e| scene_roots.contains(e),
        |e| {
            members
                .get(e)
                .ok()
                .and_then(|(_, parent)| parent.map(|parent| parent.0))
                .or_else(|| child_of.get(e).ok().map(ChildOf::parent))
        },
        |e| members.contains(e),
    )
}

/// Resolve a mounted hierarchy from an exclusive-system or scripting world read.
pub fn scene_root_in_world(
    world: &World,
    entity: Entity,
) -> Result<Option<Entity>, SceneRootAncestorError> {
    walk_scene_root(
        entity,
        |e| world.get::<UsdSceneRoot>(e).is_some(),
        |e| {
            world
                .get::<lunco_core::SceneParent>(e)
                .map(|parent| parent.0)
                .or_else(|| world.get::<ChildOf>(e).map(ChildOf::parent))
        },
        |e| world.entities().contains(e),
    )
}

fn walk_scene_root(
    entity: Entity,
    is_root: impl Fn(Entity) -> bool,
    parent_of: impl Fn(Entity) -> Option<Entity>,
    exists: impl Fn(Entity) -> bool,
) -> Result<Option<Entity>, SceneRootAncestorError> {
    let mut current = entity;
    for _ in 0..MAX_SCENE_HIERARCHY_DEPTH {
        if is_root(current) {
            return Ok(Some(current));
        }
        let Some(parent) = parent_of(current) else {
            return Ok(None);
        };
        current = parent;
        if !exists(current) {
            return Err(SceneRootAncestorError::MissingParentEntity);
        }
    }
    warn!(
        "[usd-scene] scene hierarchy exceeded 1024 ancestors at {:?}",
        entity
    );
    Err(SceneRootAncestorError::DepthExceeded)
}

/// Resolve the instance namespace from authoritative entity provenance.
pub fn instance_key(
    entity: Entity,
    provenance: &Query<&lunco_core::Provenance>,
    global_ids: &Query<&lunco_core::GlobalEntityId>,
    instance_roots: &Query<(), With<UsdInstanceRoot>>,
) -> Option<u64> {
    match provenance.get(entity) {
        Ok(lunco_core::Provenance::Derived { parent, .. }) => Some(*parent),
        _ => instance_roots
            .contains(entity)
            .then(|| global_ids.get(entity).map(|id| id.get()).ok())
            .flatten(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authoritative_scene_stage_follows_the_exact_live_mount() {
        let mut world = World::new();
        let old = Handle::<UsdStageAsset>::default();
        let replacement: Handle<UsdStageAsset> =
            bevy::asset::uuid_handle!("5ce7e000-0000-4000-8000-000000000002");
        assert!(!is_authoritative_scene_stage(&world, old.id()));
        let old_root = world
            .spawn(UsdPrimPath {
                stage_handle: old.clone(),
                path: "/World".into(),
                ..Default::default()
            })
            .id();
        let new_root = world
            .spawn(UsdPrimPath {
                stage_handle: replacement.clone(),
                path: "/World".into(),
                ..Default::default()
            })
            .id();
        let mut mounts = lunco_core::SceneMountState::default();
        mounts.register_root(old_root, true);
        mounts.register_root(new_root, false);
        world.insert_resource(mounts);
        assert!(is_mounted_scene_stage(&world, old.id()));
        assert!(
            is_mounted_scene_stage(&world, replacement.id()),
            "additive imports have the scene lifetime"
        );
        let preview: Handle<UsdStageAsset> =
            bevy::asset::uuid_handle!("5ce7e000-0000-4000-8000-000000000003");
        world.spawn(UsdPrimPath {
            stage_handle: preview.clone(),
            path: "/World".into(),
            ..Default::default()
        });
        assert!(
            !is_mounted_scene_stage(&world, preview.id()),
            "unregistered previews keep their document lifetime"
        );
        assert!(is_authoritative_scene_stage(&world, old.id()));
        assert!(
            !is_authoritative_scene_stage(&world, replacement.id()),
            "a separate preview/import cannot hold the active simulation"
        );
        world
            .resource_mut::<lunco_core::SceneMountState>()
            .begin_replacement();
        assert!(!is_mounted_scene_stage(&world, old.id()));
        assert!(!is_mounted_scene_stage(&world, replacement.id()));
        assert!(
            !is_authoritative_scene_stage(&world, old.id()),
            "a retired root is invalid before its deferred despawn"
        );
        world
            .resource_mut::<lunco_core::SceneMountState>()
            .register_root(new_root, true);
        assert!(is_authoritative_scene_stage(&world, replacement.id()));
        assert!(
            !is_authoritative_scene_stage(&world, old.id()),
            "reused prim names do not transfer a stage lease"
        );
    }
    use bevy::ecs::system::SystemState;

    #[test]
    fn scene_root_ancestor_finds_root_and_rejects_detached_entity() {
        let mut world = World::new();
        let root = world.spawn(UsdSceneRoot).id();
        let child = world.spawn(ChildOf(root)).id();
        let detached = world.spawn_empty().id();
        let missing_parent = world
            .spawn_empty()
            .insert_with_relationship_hook_mode(
                ChildOf(Entity::from_raw_u32(999_999).unwrap()),
                bevy::ecs::relationship::RelationshipHookMode::Skip,
            )
            .id();
        // A prim moved onto an unrelated grid keeps its scene through SceneParent.
        let grid = world.spawn_empty().id();
        let moved = world
            .spawn((ChildOf(grid), lunco_core::SceneParent(child)))
            .id();
        let mut state: SystemState<(Query<(), With<UsdSceneRoot>>, Query<&ChildOf>, SceneMembers)> =
            SystemState::new(&mut world);
        let (scene_roots, child_of, entities) = state.get(&world).expect("valid queries");

        assert_eq!(
            scene_root_ancestor(child, &scene_roots, &child_of, &entities,),
            Ok(Some(root))
        );
        assert_eq!(
            scene_root_ancestor(detached, &scene_roots, &child_of, &entities,),
            Ok(None)
        );
        assert_eq!(
            scene_root_ancestor(missing_parent, &scene_roots, &child_of, &entities,),
            Err(SceneRootAncestorError::MissingParentEntity)
        );
        assert_eq!(
            scene_root_ancestor(moved, &scene_roots, &child_of, &entities,),
            Ok(Some(root))
        );
        assert_eq!(scene_root_in_world(&world, moved), Ok(Some(root)));
        assert_eq!(scene_root_in_world(&world, grid), Ok(None));
    }

    #[test]
    fn preview_state_walks_ancestors_but_not_detached_entities() {
        let mut world = World::new();
        let root = world.spawn(UsdPreviewOnly).id();
        let child = world.spawn(ChildOf(root)).id();
        let detached = world.spawn_empty().id();
        let mut state: SystemState<(Query<&ChildOf>, Query<(), With<UsdPreviewOnly>>)> =
            SystemState::new(&mut world);
        let (child_of, preview_roots) = state.get(&world).expect("valid queries");

        assert!(is_preview_only(child, &child_of, &preview_roots));
        assert!(!is_preview_only(detached, &child_of, &preview_roots));
        assert!(is_preview_only_entity(&world, child));
        assert!(!is_preview_only_entity(&world, detached));
    }
}

#[cfg(test)]
mod stage_failure_tests {
    use super::*;
    use bevy::asset::{AssetLoadError, AssetLoadFailedEvent, AssetPath};

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(UsdScenePlugin)
            .add_message::<AssetEvent<UsdStageAsset>>()
            .add_message::<AssetLoadFailedEvent<UsdStageAsset>>();
        app
    }

    fn parked(app: &mut App, handle: Handle<UsdStageAsset>) -> Entity {
        app.world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: handle,
                    path: "/Scene".into(),
                },
                UsdSceneAwaitingStage,
            ))
            .id()
    }

    fn fail(app: &mut App, handle: &Handle<UsdStageAsset>, path: &str) {
        app.world_mut()
            .resource_mut::<Messages<AssetLoadFailedEvent<UsdStageAsset>>>()
            .write(AssetLoadFailedEvent {
                id: handle.id(),
                path: AssetPath::from(path.to_string()),
                error: AssetLoadError::EmptyPath(AssetPath::from(path.to_string())),
            });
    }

    #[test]
    fn a_failed_stage_drops_the_prims_parked_on_it() {
        let mut app = app();
        let handle = Handle::<UsdStageAsset>::default();
        let entity = parked(&mut app, handle.clone());

        app.update();
        assert!(app.world().get_entity(entity).is_ok());

        fail(&mut app, &handle, "missing.usda");
        app.update();
        assert!(app.world().get_entity(entity).is_err());
        assert!(app.world().contains_resource::<FailedSceneLoad>());
    }

    #[test]
    fn a_different_stages_failure_leaves_this_prim_waiting() {
        let mut app = app();
        let mine = Handle::<UsdStageAsset>::default();
        let entity = parked(&mut app, mine);

        let other: Handle<UsdStageAsset> =
            bevy::asset::uuid_handle!("5ce7e000-0000-4000-8000-000000000001");
        fail(&mut app, &other, "someone_elses.usda");
        app.update();

        assert!(app.world().get_entity(entity).is_ok());
        assert!(!app.world().contains_resource::<FailedSceneLoad>());
    }
}
