//! Incremental change consumption (E2): apply `UsdChange` deltas to the live
//! world entity-by-entity instead of full-reloading the scene on every edit.
//!
//! `UsdDocument` records granular deltas (`document::UsdChange`): a transform
//! edit is an `InfoOnly` change for one standard `xformOp:*` channel (cheap —
//! just an entity transform), while spawns/removes/renames are `Resync` and a
//! wholesale replace is `FullReload`. The doc-backed projector routes each
//! delta to the smallest live-stage or ECS update that can express it.
//!
//! The document projector replays typed edits onto the live canonical stage.
//! This read-side bridge drains the stage sink, applies transform and other
//! attribute edits in place, and reconciles structural resyncs incrementally.
//! Coarse document operations use the explicit full-rebuild path in
//! `twin_projection`; ordinary authored route edits use the incremental path.

use bevy::prelude::*;
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneChangeBatch, prim_index::UsdPrimIndex};
use lunco_usd_bevy_stage::{UsdInstanceRoot, UsdRead, UsdStageAsset};
use openusd::sdf::Path as SdfPath;
use openusd_schemas::lux::tokens as ltok;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The attribute a move edit (`UsdOp::SetTranslate`) records as `InfoOnly`.
const TRANSLATE_ATTR: &str = "xformOp:translate";

/// The attribute a rotate edit (`UsdOp::SetRotate`) records as `InfoOnly`.
const ROTATE_ATTR: &str = "xformOp:rotateXYZ";
/// The attribute a scale edit (`UsdOp::SetScale`) records as `InfoOnly`.
const SCALE_ATTR: &str = "xformOp:scale";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TransformEditChannels {
    pub(crate) translate: bool,
    pub(crate) rotate: bool,
    pub(crate) scale: bool,
}

/// A document generation whose typed operations have been applied to a live
/// canonical stage and is waiting for the read-side projection boundary.
///
/// Some valid stage edits do not produce a structural/info-only sink notice:
/// a rebuilt stage starts with an empty sink, and an idempotent authored value
/// can be absorbed by the stage without a visible delta. The document sync
/// owner records those stages here so the live projector can close the
/// document-to-ECS handoff after the stage and the references added by that
/// edit are ready. Sink paths accumulate until that complete boundary is
/// reached.
#[derive(Clone)]
struct PendingStageProjection {
    doc: lunco_doc::DocumentId,
    stage_id: AssetId<UsdStageAsset>,
    generation: u64,
    changed_prim_paths: BTreeSet<String>,
    required_reference_paths: BTreeSet<String>,
}

/// Actual work admitted by the USD projection owner, not an inference from
/// the set of changed property paths. Coalesce to the most invasive work in
/// one document generation. Runtime actions never enter this seam.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ProjectionWork {
    #[default]
    InPlace,
    Subtree,
    FullStage,
}
impl ProjectionWork {
    fn name(self) -> &'static str {
        match self {
            Self::InPlace => "in_place",
            Self::Subtree => "subtree",
            Self::FullStage => "full_stage",
        }
    }
    fn progress_reason(self) -> &'static str {
        match self {
            Self::InPlace => "Applying authored USD edits",
            Self::Subtree => "Rebuilding affected USD subtree",
            Self::FullStage => "Rebuilding entire USD stage",
        }
    }
}

/// Namespace roots submitted to the bounded visual projector in a document edit.
#[derive(Debug, Default)]
struct VisualScope {
    work: ProjectionWork,
    roots: BTreeSet<String>,
}

impl VisualScope {
    fn include(&mut self, work: ProjectionWork, path: &str) {
        self.work = self.work.max(work);
        if self.work == ProjectionWork::FullStage {
            self.roots.clear();
        } else {
            self.roots.insert(path.to_owned());
        }
    }

    fn contains(&self, path: &str) -> bool {
        self.work == ProjectionWork::FullStage
            || self.roots.contains(path)
            || path
                .match_indices('/')
                .any(|(end, _)| self.roots.contains(&path[..end]))
    }
}

struct VisualRevision {
    doc: lunco_doc::DocumentId,
    generation: u64,
    scope: VisualScope,
}

/// Presentation work that continues after a document revision is available to scripts.
#[derive(Resource, Default)]
pub struct UsdProjectionVisuals {
    stages: BTreeMap<AssetId<UsdStageAsset>, VisualRevision>,
}

impl lunco_core::SceneResource for UsdProjectionVisuals {}

impl UsdProjectionVisuals {
    /// Most extensive outstanding visual update across the active stage leases.
    pub fn progress(&self) -> Option<&'static str> {
        self.stages
            .values()
            .map(|revision| revision.scope.work)
            .max()
            .map(ProjectionWork::progress_reason)
    }

    fn submit(&mut self, stage: AssetId<UsdStageAsset>, mut next: VisualRevision) {
        if let Some(prior) = self.stages.remove(&stage)
            && prior.doc == next.doc
        {
            next.scope.work = next.scope.work.max(prior.scope.work);
            if next.scope.work != ProjectionWork::FullStage {
                next.scope.roots.extend(prior.scope.roots);
            } else {
                next.scope.roots.clear();
            }
        }
        self.stages.insert(stage, next);
    }
}

/// Observe the visual owner's queued prims, deferred children and detached mesh work.
/// This boundary never holds the document cursor or the simulation clock.
pub(crate) fn settle_projection_visuals(
    mut visuals: ResMut<UsdProjectionVisuals>,
    backed: Option<Res<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    pending: Query<
        &UsdPrimPath,
        Or<(
            With<lunco_usd_bevy_scene::UsdSceneAwaitingStage>,
            With<lunco_usd_bevy_scene::UsdSceneProjectionQueued>,
            With<lunco_usd_bevy_scene::UsdSceneGeometryPending>,
        )>,
    >,
    failures: Query<(
        &UsdPrimPath,
        &lunco_usd_bevy_scene::UsdSceneProjectionFailed,
        Option<&lunco_usd_bevy_scene::UsdSurfaceDependencies>,
    )>,
    materials: Query<
        (Entity, Option<&lunco_render::FailedPbrLook>),
        Or<(
            With<lunco_render::PendingPbrLook>,
            With<lunco_render::FailedPbrLook>,
        )>,
    >,
    prims: Query<(
        &UsdPrimPath,
        Option<&lunco_usd_bevy_scene::UsdSurfaceDependencies>,
    )>,
    parents: Query<&ChildOf>,
    mut commands: Commands,
) {
    use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};
    if visuals.stages.is_empty() {
        return;
    }
    visuals.stages.retain(|stage, revision| {
        let Some(backed) = backed.as_deref() else {
            return false;
        };
        let Some(applied) = backed.applied_stage_generation(revision.doc, *stage) else {
            return false;
        };
        if backed.synced_generation(revision.doc) != Some(applied) {
            return true;
        }
        if applied != revision.generation {
            return false;
        }
        let affected = |prim: &UsdPrimPath| {
            prim.stage_handle.id() == *stage && revision.scope.contains(&prim.path)
        };
        let affected_surface =
            |prim: &UsdPrimPath, deps: Option<&lunco_usd_bevy_scene::UsdSurfaceDependencies>| {
                affected(prim)
                    || (prim.stage_handle.id() == *stage
                        && deps.is_some_and(|deps| {
                            deps.0
                                .iter()
                                .any(|path| revision.scope.contains(path.as_str()))
                        }))
            };
        let mut waiting = pending.iter().any(affected);
        let mut failure = failures
            .iter()
            .find(|(prim, _, deps)| affected_surface(prim, *deps))
            .map(|(prim, detail, _)| format!("{}: {}", prim.path, detail.0));
        for (target, material_failure) in &materials {
            // A mesh split retains the prim identity on its physical parent.
            let owner = std::iter::once(target)
                .chain(parents.iter_ancestors(target))
                .find_map(|entity| prims.get(entity).ok());
            if let Some((prim, deps)) = owner
                && affected_surface(prim, deps)
            {
                if let Some(detail) = material_failure {
                    failure = Some(format!("{}: {}", prim.path, detail.0));
                    break;
                }
                waiting = true;
            }
        }
        if waiting && failure.is_none() {
            return true;
        }
        let mut data = BTreeMap::from([
            ("doc_id".into(), TelemetryValue::U64(revision.doc.raw())),
            (
                "generation".into(),
                TelemetryValue::U64(revision.generation),
            ),
            (
                "projection_mode".into(),
                TelemetryValue::String(revision.scope.work.name().into()),
            ),
        ]);
        let (name, severity) = if let Some(message) = failure {
            data.insert("detail".into(), TelemetryValue::String(message));
            ("usd.projection.visuals_failed", Severity::Error)
        } else {
            ("usd.projection.visuals_ready", Severity::Info)
        };
        commands.trigger(TelemetryEvent {
            name: name.into(),
            source: 0,
            severity,
            data: TelemetryValue::Map(data),
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        });
        false
    });
}

/// Record the actual affected scope at the structural owner, and update the
/// existing edition hold rather than starting another lifecycle state machine.
pub(crate) fn note_projection_work(
    world: &mut World,
    stage: AssetId<UsdStageAsset>,
    work: ProjectionWork,
    path: &str,
) {
    let Some(doc) = world
        .get_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
        .and_then(|backed| lunco_usd_bevy_twin::scene_document_for(backed, stage))
    else {
        return;
    };
    let Some(mut pending) = world.get_resource_mut::<PendingStageProjections>() else {
        return;
    };
    let current = pending.work.entry(stage).or_default();
    let previous = current.work;
    current.include(work, path);
    if previous >= work {
        return;
    }
    if let Some(mut progress) = world.get_resource_mut::<lunco_core_runtime::SimulationProgress>() {
        progress.update_reason(
            lunco_core_runtime::SimulationProgressKey::usd_document_projection(doc.raw()),
            format!("{}: {path}", work.progress_reason()),
        );
    }
    use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};
    world.trigger(TelemetryEvent {
        name: "usd.projection.work".into(),
        source: 0,
        severity: Severity::Info,
        data: TelemetryValue::Map(BTreeMap::from([
            ("doc_id".into(), TelemetryValue::U64(doc.raw())),
            ("mode".into(), TelemetryValue::String(work.name().into())),
            ("path".into(), TelemetryValue::String(path.into())),
        ])),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
}

#[derive(Resource, Default)]
pub(crate) struct PendingStageProjections {
    stages: HashMap<AssetId<UsdStageAsset>, PendingStageProjection>,
    work: HashMap<AssetId<UsdStageAsset>, VisualScope>,
}

impl PendingStageProjections {
    pub(crate) fn clear(&mut self) {
        self.stages.clear();
        self.work.clear();
    }
}

pub(crate) fn queue_stage_projection(
    world: &mut World,
    doc: lunco_doc::DocumentId,
    stage_id: AssetId<UsdStageAsset>,
    generation: u64,
    required_reference_paths: impl IntoIterator<Item = String>,
) {
    let mut pending = world.resource_mut::<PendingStageProjections>();
    let previous = pending.stages.remove(&stage_id);
    let (generation, changed_prim_paths, mut required_paths) = match previous {
        Some(previous) if previous.doc == doc => (
            generation.max(previous.generation),
            previous.changed_prim_paths,
            previous.required_reference_paths,
        ),
        Some(previous) => {
            warn!(
                "[usd-projection] stage {:?} changed document owner from {} to {}; replacing its pending projection",
                stage_id, previous.doc, doc
            );
            (generation, BTreeSet::new(), BTreeSet::new())
        }
        None => (generation, BTreeSet::new(), BTreeSet::new()),
    };
    required_paths.extend(required_reference_paths);
    pending.stages.insert(
        stage_id,
        PendingStageProjection {
            doc,
            stage_id,
            generation,
            changed_prim_paths,
            required_reference_paths: required_paths,
        },
    );
}

pub(crate) fn accumulate_pending_stage_changes(
    world: &mut World,
    stage_id: AssetId<UsdStageAsset>,
    paths: impl IntoIterator<Item = String>,
) -> bool {
    let Some(mut pending) = world.get_resource_mut::<PendingStageProjections>() else {
        return false;
    };
    let Some(projection) = pending.stages.get_mut(&stage_id) else {
        return false;
    };
    projection.changed_prim_paths.extend(paths);
    true
}

fn remove_pending_stage_projection(world: &mut World, stage_id: AssetId<UsdStageAsset>) {
    if let Some(mut pending) = world.get_resource_mut::<PendingStageProjections>() {
        pending.stages.remove(&stage_id);
        pending.work.remove(&stage_id);
    }
}

fn publish_scene_change_batch(
    world: &mut World,
    stage_id: AssetId<UsdStageAsset>,
    resynced_prim_paths: Vec<String>,
    info_paths: Vec<String>,
    info_prim_paths: Vec<String>,
    transform_only_prim_paths: Vec<String>,
    connection_paths: BTreeSet<String>,
    sample_paths: BTreeSet<String>,
) {
    let generation = world
        .get_non_send::<lunco_usd_bevy_stage::canonical::CanonicalStages>()
        .and_then(|stages| stages.get(stage_id))
        .map(|stage| stage.generation());
    if let Some(stage_generation) = generation {
        world.write_message(UsdSceneChangeBatch {
            stage_id,
            stage_generation,
            connection_paths,
            sample_paths,
            resynced_prim_paths,
            info_paths,
            info_prim_paths,
            transform_only_prim_paths,
        });
    }
}

impl TransformEditChannels {
    pub(crate) const fn translate() -> Self {
        Self {
            translate: true,
            rotate: false,
            scale: false,
        }
    }

    pub(crate) const fn rotate() -> Self {
        Self {
            translate: false,
            rotate: true,
            scale: false,
        }
    }

    pub(crate) const fn scale() -> Self {
        Self {
            translate: false,
            rotate: false,
            scale: true,
        }
    }

    pub(crate) fn for_attribute(attribute: &str) -> Option<Self> {
        let mut channels = Self::default();
        match attribute {
            TRANSLATE_ATTR => channels.translate = true,
            ROTATE_ATTR => channels.rotate = true,
            SCALE_ATTR => channels.scale = true,
            // A matrix, pivot, rotation axis or stack reorder can affect more
            // than one TRS channel. Sample the composed local transform once.
            name if is_transform_attribute(name) => {
                return Some(Self {
                    translate: true,
                    rotate: true,
                    scale: true,
                });
            }
            _ => return None,
        }
        Some(channels)
    }

    /// Property edits to a mixed stack may affect several channels. Compare
    /// authored poses so a rotation commit keeps a simulation-owned translation.
    pub(crate) fn changed(before: bevy::math::DMat4, after: bevy::math::DMat4) -> Self {
        if before == after {
            return Self::default();
        }
        if !before.determinant().is_finite()
            || before.determinant() == 0.0
            || !after.determinant().is_finite()
            || after.determinant() == 0.0
        {
            return Self {
                translate: true,
                rotate: true,
                scale: true,
            };
        }
        let (s0, r0, t0) = before.to_scale_rotation_translation();
        let (s1, mut r1, t1) = after.to_scale_rotation_translation();
        if r0.dot(r1) < 0.0 {
            r1 = -r1;
        }
        let differs = |a: bevy::math::DVec3, b: bevy::math::DVec3| {
            let tolerance =
                a.abs().max(b.abs()).max(bevy::math::DVec3::ONE) * (16.0 * f64::EPSILON);
            (a - b).abs().cmpgt(tolerance).any()
        };
        Self {
            translate: differs(t0, t1),
            rotate: !r0.abs_diff_eq(r1, 16.0 * f64::EPSILON),
            scale: differs(s0, s1),
        }
    }

    pub(crate) fn merge(&mut self, other: Self) {
        self.translate |= other.translate;
        self.rotate |= other.rotate;
        self.scale |= other.scale;
    }
}

fn transform_edits(info_only: &[String]) -> HashMap<String, TransformEditChannels> {
    let mut edits: HashMap<String, TransformEditChannels> = HashMap::new();
    for path in info_only {
        let Some((prim, attribute)) = path.split_once('.') else {
            continue;
        };
        let Some(channels) = TransformEditChannels::for_attribute(attribute) else {
            continue;
        };
        edits.entry(prim.to_string()).or_default().merge(channels);
    }
    edits
}

fn transform_only_prim_paths(info_only: &[String]) -> Vec<String> {
    let mut paths = BTreeMap::<String, bool>::new();
    for path in info_only {
        let (prim, attribute) = path
            .split_once('.')
            .map_or((path.as_str(), ""), |(prim, attribute)| (prim, attribute));
        let transform_only = is_transform_attribute(attribute);
        paths
            .entry(prim.to_string())
            .and_modify(|only_transforms| *only_transforms &= transform_only)
            .or_insert(transform_only);
    }
    paths
        .into_iter()
        .filter_map(|(path, transform_only)| transform_only.then_some(path))
        .collect()
}

pub(crate) fn is_transform_attribute(attribute: &str) -> bool {
    attribute.starts_with("xformOp:") || matches!(attribute, "xformOpOrder" | "resetXformStack")
}

/// Transform paths explicitly authored by the typed live-stage projector.
///
/// OpenUSD can report a transform author as a resync of an already-live prim,
/// because authoring `xformOpOrder` changes a uniform field. A resync of a
/// descendant can also include its existing ancestors, though. The latter is
/// structural bookkeeping, not a request to overwrite a moving physics body
/// with its authored spawn pose. Keep the typed transform intent beside the
/// sink notice so the structural bridge can distinguish those two cases.
#[derive(Resource, Default)]
pub(crate) struct LiveTransformEditHints {
    paths: HashMap<AssetId<UsdStageAsset>, HashMap<String, TransformEditChannels>>,
}

impl LiveTransformEditHints {
    pub(crate) fn mark(
        &mut self,
        stage: AssetId<UsdStageAsset>,
        path: String,
        channels: TransformEditChannels,
    ) {
        self.paths
            .entry(stage)
            .or_default()
            .entry(path)
            .or_default()
            .merge(channels);
    }

    fn take(&mut self, stage: AssetId<UsdStageAsset>) -> HashMap<String, TransformEditChannels> {
        self.paths.remove(&stage).unwrap_or_default()
    }
}

/// Record a successful typed transform authoring operation. The resource
/// is optional for small headless projection tests that construct only the sink
/// bridge; production installs it with this package's `UsdSceneRuntimePlugin`.
pub(crate) fn mark_live_transform(
    world: &mut World,
    stage: AssetId<UsdStageAsset>,
    path: impl Into<String>,
    channels: TransformEditChannels,
) {
    if let Some(mut hints) = world.get_resource_mut::<LiveTransformEditHints>() {
        hints.mark(stage, path.into(), channels);
    }
}

// Edit → live-stage projection is **op-driven** (author-once): the twin
// projection (`twin_projection::sync_twin_overlays`) replays the document's
// typed ops directly onto the `CanonicalStage`. This module is the read-side
// of that bridge: it drains the OpenUSD sink and projects the committed stage
// changes into ECS.

pub(crate) fn find_live_entity(
    world: &World,
    stage_handle_id: AssetId<UsdStageAsset>,
    path: &str,
) -> Option<Entity> {
    world
        .resource::<UsdPrimIndex>()
        .in_stage(stage_handle_id, path)
        .iter()
        .copied()
        .find(|entity| !lunco_usd_bevy_scene::is_preview_only_entity(world, *entity))
}

#[derive(Clone, Copy)]
enum ProjectionScope {
    Live,
    Preview(Entity),
}

fn find_projection_entity(
    world: &World,
    stage: AssetId<UsdStageAsset>,
    path: &str,
    scope: ProjectionScope,
    parents: &mut bevy::ecs::query::QueryState<&ChildOf>,
) -> Option<Entity> {
    match scope {
        ProjectionScope::Live => find_live_entity(world, stage, path),
        ProjectionScope::Preview(root) => {
            let parents = parents.query(world);
            world
                .resource::<UsdPrimIndex>()
                .in_stage(stage, path)
                .iter()
                .copied()
                .find(|entity| lunco_usd_bevy_scene::is_preview_entity(*entity, root, &parents))
        }
    }
}

fn find_program_owner(
    world: &mut World,
    stage_id: AssetId<UsdStageAsset>,
    source_path: &str,
) -> Option<Entity> {
    let candidates = {
        let mut query = world.query::<(Entity, &UsdPrimPath, &lunco_core::ScenarioProgramPrim)>();
        query
            .iter(world)
            .filter(|(_, prim, source)| {
                prim.stage_handle.id() == stage_id && source.0 == source_path
            })
            .map(|(entity, _, _)| entity)
            .collect::<Vec<_>>()
    };
    candidates
        .into_iter()
        .find(|entity| !lunco_usd_bevy_scene::is_preview_only_entity(world, *entity))
}

fn mark_stage_projected(
    world: &mut World,
    stage_id: AssetId<UsdStageAsset>,
) -> Option<(lunco_doc::DocumentId, u64)> {
    if let Some(mut backed) = world.get_resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>() {
        return backed.mark_stage_projected(stage_id);
    }
    None
}

/// Publish the generic document-to-ECS projection boundary after the stage
/// cursor has been advanced. Authored policies use this event to invalidate
/// cached composed topology when an edit was committed in the same frame that
/// its live entities were still being reconciled.
fn publish_stage_projected(
    world: &mut World,
    stage_id: AssetId<UsdStageAsset>,
    doc: lunco_doc::DocumentId,
    generation: u64,
    changed_prim_paths: &[String],
) {
    crate::twin_projection::release_document_projection_progress(world, doc, generation);
    let scope = world
        .get_resource_mut::<PendingStageProjections>()
        .and_then(|mut pending| pending.work.remove(&stage_id))
        .unwrap_or_default();
    let work = scope.work;
    if work != ProjectionWork::InPlace || !scope.roots.is_empty() {
        world.resource_mut::<UsdProjectionVisuals>().submit(
            stage_id,
            VisualRevision {
                doc,
                generation,
                scope,
            },
        );
    } else if let Some(mut visuals) = world.get_resource_mut::<UsdProjectionVisuals>()
        && let Some(revision) = visuals.stages.get_mut(&stage_id)
        && revision.doc == doc
    {
        revision.generation = generation;
    }
    let mode =
        if work == ProjectionWork::InPlace && generation == 0 && changed_prim_paths.is_empty() {
            "initial_load"
        } else {
            work.name()
        };
    let mut data = BTreeMap::new();
    data.insert(
        "projection_mode".into(),
        lunco_telemetry_core::TelemetryValue::String(mode.into()),
    );
    data.insert(
        "doc_id".to_string(),
        lunco_telemetry_core::TelemetryValue::U64(doc.raw()),
    );
    data.insert(
        "generation".to_string(),
        lunco_telemetry_core::TelemetryValue::U64(generation),
    );
    data.insert(
        "changed_prim_paths".to_string(),
        lunco_telemetry_core::TelemetryValue::Array(
            changed_prim_paths
                .iter()
                .cloned()
                .map(lunco_telemetry_core::TelemetryValue::String)
                .collect(),
        ),
    );
    world.trigger(lunco_telemetry_core::TelemetryEvent {
        name: "usd.document.projected".to_string(),
        source: 0,
        severity: lunco_telemetry_core::Severity::Info,
        data: lunco_telemetry_core::TelemetryValue::Map(data),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
}

pub(crate) fn publish_pending_stage_projections(world: &mut World) {
    let mut activity_errors = Vec::new();
    let ready = world
        .get_resource::<PendingStageProjections>()
        .map(|pending| {
            pending
                .stages
                .iter()
                .filter(|(stage_id, projection)| {
                    world
                        .get_non_send::<lunco_usd_bevy_stage::canonical::CanonicalStages>()
                        .and_then(|stages| stages.get(**stage_id))
                        .is_none_or(|stage| {
                            stage.native_asset_paths_ready() && !stage.root_projection_pending()
                        })
                        && !world
                            .get_resource::<crate::native_assets::PendingNativeAssetPaths>()
                            .is_some_and(|pending| pending.contains(**stage_id))
                        && projection.required_reference_paths.iter().all(|path| {
                            let Some(stage) = world
                                .get_non_send::<lunco_usd_bevy_stage::canonical::CanonicalStages>()
                                .and_then(|stages| stages.get(**stage_id))
                            else {
                                return false;
                            };
                            let Ok(prim) = openusd::sdf::Path::new(path) else {
                                return false;
                            };
                            let native_active = match stage.view().is_active(&prim) {
                                Ok(active) => active,
                                Err(error) => {
                                    activity_errors.push((
                                        **stage_id,
                                        format!("{prim} cannot resolve native activity: {error}"),
                                    ));
                                    return false;
                                }
                            };
                            !native_active
                                || find_live_entity(world, **stage_id, path).is_some_and(|entity| {
                                    world
                                        .get::<lunco_usd_bevy_scene::UsdSceneProjected>(entity)
                                        .is_some()
                                })
                        })
                })
                .map(|(stage_id, _)| *stage_id)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for (stage_id, message) in activity_errors {
        remove_pending_stage_projection(world, stage_id);
        crate::twin_projection::report_stage_projection_reset_failure(world, stage_id, message);
    }
    for stage_id in ready {
        let Some(projection) = world
            .resource_mut::<PendingStageProjections>()
            .stages
            .remove(&stage_id)
        else {
            continue;
        };
        let projected = world
            .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
            .mark_document_projected(projection.doc, projection.stage_id, projection.generation);
        if let Some((doc, generation)) = projected {
            let changed_prim_paths = projection
                .changed_prim_paths
                .into_iter()
                .collect::<Vec<_>>();
            publish_stage_projected(world, stage_id, doc, generation, &changed_prim_paths);
        } else {
            remove_pending_stage_projection(world, stage_id);
            warn!(
                "[usd-projection] document {} generation {} no longer owns stage {:?}; refusing to publish a stale projection event",
                projection.doc, projection.generation, projection.stage_id
            );
        }
    }
}

/// Re-project a live prim when a structural edit adds its simulation schemas.
///
/// A referenced instance may first appear as a typeless root while its layer
/// closure is loading. When the closure lands, the root's composed schema is
/// updated in place and the ordinary child resync does not necessarily include
/// the already-existing root. Keep the schema transition at this bridge, where
/// the live stage, ECS entity, and physics owner meet.
pub(crate) fn reproject_physics_if_needed(
    world: &mut World,
    stage_id: AssetId<UsdStageAsset>,
    path: &str,
) -> bool {
    let Ok(sdf_path) = SdfPath::new(path) else {
        return false;
    };
    let (has_rigid_body_api, has_vehicle_context_api) = world
        .get_non_send::<lunco_usd_bevy_stage::canonical::CanonicalStages>()
        .and_then(|stages| stages.get(stage_id))
        .map(|stage| {
            let view = stage.view();
            (
                view.has_api_schema(
                    &sdf_path,
                    openusd_schemas::physics::tokens::PHYSICS_RIGID_BODY_API,
                ),
                view.has_api_schema(&sdf_path, "PhysxVehicleContextAPI"),
            )
        })
        .unwrap_or_default();
    let Some(entity) = find_live_entity(world, stage_id, path) else {
        return false;
    };

    // OpenUSD reports a descendant AddPrim as a resync of already-existing
    // ancestors. That is structural context, not a schema transition. The
    // one-shot markers are therefore invalidated only when the corresponding
    // projection is actually missing: Avian owns the rigid-body admission,
    // while the sim owner identifies a vehicle context by MobilityRoot.
    let physics_invalidated = has_rigid_body_api
        && lunco_usd_avian_contracts::invalidate_usd_physics_projection(world, entity);
    let live_edit_owners = world
        .get_resource::<lunco_usd_bevy_core::live_edit::UsdLiveEditRegistry>()
        .map(|registry| registry.snapshot())
        .unwrap_or_default();
    let sim_invalidated = has_vehicle_context_api
        && live_edit_owners
            .iter()
            .any(|owner| owner.invalidates_projection(world, entity));
    if !physics_invalidated && !sim_invalidated {
        return false;
    }
    crate::twin_projection::refresh_prim_subtree(world, stage_id, path);
    true
}

/// Projection bridge (Step 1): drain every live [`CanonicalStage`]'s change-sink
/// inbox and reconcile the ECS scene off the **live composed stage** — the read
/// counterpart to authoring onto the stage. This is what turns the openusd
/// `StageSink` into the world's projection engine: each committed edit's
/// `resynced` paths spawn/despawn subtrees and its `info_only` paths update
/// transforms in place — no flatten, no whole-scene reload.
///
/// Exclusive: reconcile mutates arbitrary entities and the `!Send` stage lives
/// as a `NonSend` resource. The stage can't be *held* across the ECS mutation
/// (it aliases the world), so each delta is read under a **short** immutable
/// borrow — prim existence for the structural pass, the composed translate for
/// transforms — and then applied. The spawn path re-reads the stage through the
/// `on_usd_prim_added` observer, which finds it still present in
/// [`CanonicalStages`] (we never remove it).
///
/// [`CanonicalStage`]: lunco_usd_bevy_stage::canonical::CanonicalStage
/// [`CanonicalStages`]: lunco_usd_bevy_stage::canonical::CanonicalStages
pub(crate) fn project_stage_changes(world: &mut World) {
    use lunco_usd_bevy_stage::canonical::CanonicalStages;

    if world.get_non_send::<CanonicalStages>().is_none() {
        return;
    }
    // Phase 1: drain the sink inboxes (owned + `Send`), releasing the borrow.
    let drained = world.non_send_mut::<CanonicalStages>().drain_all_changes();
    let incoming = drained
        .into_iter()
        .map(|(id, changes)| {
            let hints = world
                .get_resource_mut::<LiveTransformEditHints>()
                .map(|mut hints| hints.take(id))
                .unwrap_or_default();
            (id, changes, hints)
        })
        .collect();
    let batches = crate::native_assets::admit_stage_changes(world, incoming);
    if batches.is_empty() {
        publish_pending_stage_projections(world);
        return;
    }

    let mut projected_anything = false;

    for (id, changes, authored_transform_edits) in batches {
        #[cfg(not(target_arch = "wasm32"))]
        crate::dataset_requirements::stage_changed(world, id, &changes);
        // Merge this stage's committed changes into one resync / info-only set.
        let mut resynced: Vec<String> = Vec::new();
        let mut info_only: Vec<String> = Vec::new();
        let mut connection_paths = BTreeSet::new();
        let mut sample_paths = BTreeSet::new();
        for c in changes {
            connection_paths.extend(c.connection_paths.iter().map(ToString::to_string));
            sample_paths.extend(c.sample_paths.iter().map(ToString::to_string));
            sample_paths.extend(
                c.resynced
                    .iter()
                    .filter(|path| path.is_property())
                    .map(ToString::to_string),
            );
            resynced.extend(
                c.resynced
                    .iter()
                    .filter(|path| !path.is_property())
                    .map(|path| path.to_string()),
            );
            info_only.extend(
                c.resynced
                    .iter()
                    .filter(|path| path.is_property())
                    .map(|path| path.to_string()),
            );
            info_only.extend(c.info_only.iter().map(|p| p.to_string()));
        }
        resynced.sort();
        resynced.dedup();
        info_only.sort();
        info_only.dedup();
        debug!(stage = ?id, ?resynced, ?info_only, "projecting native USD changes");
        let mut info_prim_paths: Vec<String> = info_only
            .iter()
            .map(|path| {
                path.split_once('.')
                    .map_or(path.as_str(), |(prim, _)| prim)
                    .to_string()
            })
            .collect();
        info_prim_paths.sort();
        info_prim_paths.dedup();
        let transform_only_prim_paths = transform_only_prim_paths(&info_only);
        let mut changed_prim_paths = resynced.clone();
        changed_prim_paths.extend(info_prim_paths.iter().cloned());
        changed_prim_paths.extend(authored_transform_edits.keys().cloned());
        changed_prim_paths.sort();
        changed_prim_paths.dedup();
        if resynced.is_empty() && info_only.is_empty() && authored_transform_edits.is_empty() {
            crate::native_assets::finish_stage_projection(world, id);
            publish_scene_change_batch(
                world,
                id,
                resynced,
                info_only,
                info_prim_paths,
                transform_only_prim_paths,
                connection_paths,
                sample_paths,
            );
            if !accumulate_pending_stage_changes(world, id, changed_prim_paths.clone()) {
                if let Some((doc, generation)) = mark_stage_projected(world, id) {
                    publish_stage_projected(world, id, doc, generation, &changed_prim_paths);
                    remove_pending_stage_projection(world, id);
                }
            }
            continue;
        }
        projected_anything = true;

        let mut transform_edits = transform_edits(&info_only);
        // The authoring batch knows which composed channels actually changed,
        // even when USD also emits a broad xformOpOrder notice.
        transform_edits.extend(authored_transform_edits);
        apply_transform_edits_live(world, id, &transform_edits);
        // EVERYTHING ELSE. Any other authored attribute — a colour, a material
        // input, a light's intensity, a radius, `visibility` — re-projects here,
        // so a live edit shows up without reloading the scene.
        refresh_edited_prims_live(world, id, &info_only);
        reconcile_structural_live(world, id, &resynced);
        crate::native_assets::finish_stage_projection(world, id);
        publish_scene_change_batch(
            world,
            id,
            resynced,
            info_only,
            info_prim_paths,
            transform_only_prim_paths,
            connection_paths,
            sample_paths,
        );
        // The write-side projector has already authored this batch onto the
        // canonical stage. Publish the read-side generation only after this
        // sink batch has been reconciled into the live ECS projection. A query
        // that runs before this boundary receives an explicit "projection is
        // not current" result instead of stale composed data.
        if !accumulate_pending_stage_changes(world, id, changed_prim_paths.clone()) {
            if let Some((doc, generation)) = mark_stage_projected(world, id) {
                publish_stage_projected(world, id, doc, generation, &changed_prim_paths);
                remove_pending_stage_projection(world, id);
            }
        }
    }

    // A rebuild has already reconciled its full scene, while an idempotent
    // author may have no sink delta at all. Close a document handoff only once
    // referenced roots and their instance projections have also been admitted.
    publish_pending_stage_projections(world);

    // Connections are derived from native `connectionPaths` by
    // Same reason, one level up: a live edit to an already-spawned prim changes
    // the composed stage without spawning or despawning anything, so it raises no
    // ECS-structural signal. Every USD-derived view-model gates on this revision
    // (`lunco_usd_bevy_scene::UsdStageRevision`), so without the bump an edit would
    // never reach the connection canvas or the prim tree.
    if projected_anything {
        if let Some(mut rev) = world.get_resource_mut::<lunco_usd_bevy_scene::UsdStageRevision>() {
            rev.bump();
        }
    }
}

/// Apply the changed composed transform channels to matching live entities,
/// reading from the **live [`CanonicalStage`]** (not the flatten) under one
/// short immutable borrow. The sink bridge applies this before structural
/// reconciliation so every transform channel has one reader and one live
/// projection owner.
///
/// [`CanonicalStage`]: lunco_usd_bevy_stage::canonical::CanonicalStage
pub(crate) fn apply_transform_edits_live(
    world: &mut World,
    id: AssetId<UsdStageAsset>,
    edits: &HashMap<String, TransformEditChannels>,
) {
    use lunco_usd_bevy_stage::canonical::CanonicalStages;
    if edits.is_empty() {
        return;
    }
    // Read every changed transform under one short borrow of the `!Send` stage,
    // then release it before mutating the world.
    let mut failures = Vec::new();
    let mut transforms = Vec::new();
    {
        let Some(stage) = world
            .get_non_send::<CanonicalStages>()
            .and_then(|stages| stages.get(id))
        else {
            return;
        };
        let view = stage.view();
        let mut ordered: Vec<_> = edits.iter().collect();
        ordered.sort_unstable_by_key(|(path, _)| *path);
        for (path, channels) in ordered {
            let Ok(sp) = SdfPath::new(path) else { continue };
            if !view.has_prim(&sp) {
                continue;
            }
            for &entity in world.resource::<UsdPrimIndex>().in_stage(id, path) {
                let time = world
                    .get::<lunco_usd_bevy_scene::UsdAnimated>(entity)
                    .map_or(0.0, |animation| animation.pose_time_code);
                let resets = match UsdRead::resets_xform_stack(&view, &sp) {
                    Ok(resets) => resets,
                    Err(error) => {
                        failures.push((path.clone(), error.to_string()));
                        continue;
                    }
                };
                match (
                    lunco_usd_bevy_stage::local_transform_at(&view, &sp, time),
                    lunco_usd_bevy_stage::local_transform_matrix_d_at(&view, &sp, time),
                ) {
                    (Ok(Some(transform)), Ok(Some(matrix))) => transforms.push((
                        entity,
                        *channels,
                        resets,
                        transform,
                        matrix.w_axis.truncate(),
                    )),
                    (Ok(None), Ok(None)) => transforms.push((
                        entity,
                        *channels,
                        resets,
                        Transform::IDENTITY,
                        bevy::math::DVec3::ZERO,
                    )),
                    (Err(error), _) | (_, Err(error)) => {
                        failures.push((path.clone(), error.to_string()))
                    }
                    _ => failures.push((
                        path.clone(),
                        "native render and canonical transform facts disagree".to_owned(),
                    )),
                }
            }
        }
    }
    for (path, detail) in failures {
        let message = format!("{path}: live USD transform could not be projected: {detail}");
        let first = world
            .get_resource_or_insert_with(lunco_core::RuntimeFaults::default)
            .raise(
                "usd-transform-projection-invalid",
                None,
                path,
                message.clone(),
            );
        if first {
            world.trigger(lunco_core::RuntimeError {
                name: "usd-transform-projection-invalid".into(),
                message,
            });
        }
    }
    for (entity, mut channels, resets, transform, translation) in transforms {
        // Whoever spawned an instance owns the place of its root.
        if world.get::<UsdInstanceRoot>(entity).is_some() {
            channels.translate = false;
            channels.rotate = false;
        }
        let geometry_basis = world
            .get::<lunco_usd_bevy_scene::UsdPoseGeometryBasis>(entity)
            .map_or(Quat::IDENTITY, |basis| basis.0);
        if update_reset_xform_stack(world, entity, resets) {
            world.entity_mut(entity).insert((
                Transform {
                    rotation: transform.rotation * geometry_basis,
                    ..transform
                },
                lunco_spatial::ExactTranslation(translation),
            ));
            continue;
        }
        if channels.translate {
            seat_authored_translate(world, entity, translation);
        }
        let preview_only =
            channels.scale && lunco_usd_bevy_scene::is_preview_only_entity(world, entity);
        if let Some(mut tf) = world.entity_mut(entity).get_mut::<Transform>() {
            if channels.rotate {
                tf.rotation = transform.rotation * geometry_basis;
            }
            // Scale is admitted only by preview ownership; changing a live
            // body's render scale requires its physics topology to change.
            if preview_only {
                tf.scale = transform.scale;
            }
        }
    }
}

/// Make a live prim follow the composed `!resetXformStack!` state of its stage,
/// before its edited local transform is written.
///
/// A prim that no longer resets returns to its authored parent at once, so the
/// write lands in the right frame. For a prim that resets this answers `true`: the
/// caller then writes the complete authored local transform, and the visual
/// projection expresses it in the world frame of the stage.
fn update_reset_xform_stack(world: &mut World, entity: Entity, resets: bool) -> bool {
    use lunco_usd_bevy_scene::{UsdResetXformStack, UsdResetXformStackApplied};
    if resets {
        world.entity_mut(entity).insert(UsdResetXformStack);
        return true;
    }
    if world
        .entity_mut(entity)
        .take::<UsdResetXformStack>()
        .is_none()
    {
        return false;
    }
    let Some(parent) = world
        .get::<UsdResetXformStackApplied>(entity)
        .map(|applied| applied.authored_parent)
        .filter(|parent| world.get_entity(*parent).is_ok())
    else {
        // The visual projection reports a parent that is gone.
        return false;
    };
    let in_grid = world.get::<big_space::prelude::Grid>(parent).is_some();
    let mut prim = world.entity_mut(entity);
    prim.insert(ChildOf(parent))
        .remove::<UsdResetXformStackApplied>();
    if !in_grid {
        prim.remove::<big_space::prelude::CellCoord>();
    }
    false
}

/// Seat one authored `xformOp:translate` onto a live entity.
///
/// An authored translate on a GRID-DIRECT prim is **grid-absolute**: the spawn
/// path plants the whole value at cell 0 and lets big_space re-split it into
/// `(cell, remainder)`. Writing it straight into `Transform` — as this did — left
/// the entity's existing `CellCoord` standing, so the prim landed at
/// `authored + cell × edge`: a live edit to anything outside the origin cell
/// threw it 2 km per cell across the moonbase. Re-splitting the same way spawn's
/// value gets re-split makes re-applying an unchanged translate a no-op instead
/// of a jump.
///
/// A prim with no parent `Grid` (nested under a referenced scene) has no cell,
/// and its authored value IS the parent-local transform.
fn seat_authored_translate(world: &mut World, entity: Entity, v: bevy::math::DVec3) {
    let parent_grid = world
        .get::<bevy::prelude::ChildOf>(entity)
        .map(|c| c.parent())
        .and_then(|p| world.get::<big_space::prelude::Grid>(p))
        .cloned();
    match parent_grid {
        Some(grid) => {
            let (cell, local) = grid.translation_to_grid(v);
            let mut e = world.entity_mut(entity);
            if let Some(mut tf) = e.get_mut::<Transform>() {
                tf.translation = local;
            }
            e.insert((cell, lunco_spatial::ExactTranslation(v)));
            // NOTE: a prim that carries a rigid body owns its pose in avian's
            // `Position`, and avian syncs `Position` → `Transform`, not the reverse —
            // so for those prims this seat is overwritten on the next physics tick.
            // Re-seating an admitted body remains owned by the USD physics
            // projection, next to the rest of its Avian mapping. Non-body
            // visuals are updated here; a scripted move of a rigid body keeps
            // its pose authority beside that mapping.
        }
        None => {
            let mut e = world.entity_mut(entity);
            if let Some(mut tf) = e.get_mut::<Transform>() {
                // This is the explicit parent-local render boundary. Grid-direct
                // positions retain f64 until their cell/remainder split above.
                tf.translation = v.as_vec3();
            }
            e.insert(lunco_spatial::ExactTranslation(v));
        }
    }
}

#[cfg(test)]
mod translate_seat_tests {
    use super::*;
    use big_space::prelude::{CellCoord, Grid};

    const EDGE: f32 = 2000.0;

    fn grid_world() -> (World, Entity) {
        let mut world = World::new();
        let grid = world
            .spawn((Grid::new(EDGE, 0.0), CellCoord::ZERO, Transform::default()))
            .id();
        (world, grid)
    }

    /// The authored value is grid-absolute, so seating it must reassemble to that
    /// value — cell AND remainder both written. Pinned outside cell 0, where the
    /// bug was invisible.
    #[test]
    fn authored_translate_is_split_across_cells() {
        let (mut world, grid) = grid_world();
        // Sitting at grid-absolute y = 3947 (cell 2, local -53).
        let prim = world
            .spawn((
                CellCoord::new(0, 2, 0),
                Transform::from_translation(Vec3::new(0.0, -53.0, 0.0)),
                ChildOf(grid),
            ))
            .id();

        seat_authored_translate(&mut world, prim, bevy::math::DVec3::new(0.0, 4047.0, 0.0));

        let cell = world.get::<CellCoord>(prim).copied().unwrap();
        let tf = world.get::<Transform>(prim).copied().unwrap();
        let landed = cell.y as f32 * EDGE + tf.translation.y;
        assert!(
            (landed - 4047.0).abs() < 1e-2,
            "reassembled {landed} != 4047"
        );
        assert!(
            tf.translation.y.abs() < EDGE,
            "local {} must be a remainder, not the absolute",
            tf.translation.y
        );
    }

    /// Re-applying the translate the prim is ALREADY at must not move it. This is
    /// the round-trip that matters in practice: the gizmo authors grid-absolute on
    /// drag-end and this path immediately re-consumes it. Before the fix that
    /// round-trip was a `cell × edge` jump — the disappearing solar panel.
    #[test]
    fn re_seating_the_current_position_does_not_move_the_prim() {
        let (mut world, grid) = grid_world();
        let prim = world
            .spawn((
                CellCoord::new(1, 2, -1),
                Transform::from_translation(Vec3::new(10.0, -53.0, 4.0)),
                ChildOf(grid),
            ))
            .id();
        // What the gizmo would author for this prim: cell × edge + local.
        let authored = Vec3::new(1.0 * EDGE + 10.0, 2.0 * EDGE - 53.0, -EDGE + 4.0);

        seat_authored_translate(&mut world, prim, authored.as_dvec3());

        let cell = world.get::<CellCoord>(prim).copied().unwrap();
        let tf = world.get::<Transform>(prim).copied().unwrap();
        let reassembled = Vec3::new(
            cell.x as f32 * EDGE + tf.translation.x,
            cell.y as f32 * EDGE + tf.translation.y,
            cell.z as f32 * EDGE + tf.translation.z,
        );
        assert!(
            (reassembled - authored).length() < 1e-2,
            "prim moved: {reassembled:?} != {authored:?}"
        );
    }

    /// No parent grid ⇒ no cell to write, and the authored value is already local.
    #[test]
    fn a_nested_prim_keeps_its_parent_local_translate() {
        let mut world = World::new();
        let parent = world.spawn(Transform::default()).id();
        let nested = world.spawn((Transform::default(), ChildOf(parent))).id();

        seat_authored_translate(&mut world, nested, bevy::math::DVec3::new(1.0, 2.0, 3.0));

        assert_eq!(
            world.get::<Transform>(nested).unwrap().translation,
            Vec3::new(1.0, 2.0, 3.0)
        );
        assert!(world.get::<CellCoord>(nested).is_none());
    }
}

/// Re-project every prim whose attributes were edited — the general live-edit
/// path, so **an edit shows up without reloading the scene**.
///
/// `info_only` carries full changed property paths. This owner uses their
/// property names to choose the smallest live projection update, while the
/// coalesced [`UsdSceneChangeBatch`] exposes owning prim paths to downstream
/// projectors:
///
/// - **`xformOp:*`** — skipped. [`apply_transform_edits_live`] already wrote the
///   changed channels in place. Re-instantiating on a transform edit
///   would rebuild the mesh and re-run the physics observers on every frame of a
///   gizmo drag.
/// - **live curve geometry** — skipped. The generic USD visual projector rebuilds
///   the existing curve mesh from the canonical stage revision in place, so a
///   point/topology/width edit does not tear down the entity or its render binding.
/// - **standard display color/opacity and `UsdPreviewSurface` inputs** — the render owner re-reads the
///   affected bound `PbrLook` values from `UsdSceneChangeBatch`; scene entities
///   and unrelated behavior owners stay live.
/// - **unclaimed annotations** — document-only on any prim. Shading network
///   properties invalidate their bound appearance consumers.
/// - **anything else** — re-instantiate just that prim's subtree.
///
/// `DomeLight`s are excluded: the light projection consumes
/// [`UsdSceneChangeBatch`] and handles them in place, which keeps the projected
/// cubemap when only the intensity or skybox flag moved instead of re-projecting
/// a 1024² cubemap per edit.
pub(crate) fn refresh_edited_prims_live(
    world: &mut World,
    id: AssetId<UsdStageAsset>,
    info_only: &[String],
) {
    use lunco_usd_bevy_stage::canonical::CanonicalStages;
    if info_only.is_empty() {
        return;
    }

    // Split the property paths into (prim, attr). A prim path carries no `.`,
    // so the ones that do not split are the prim-path half of the same change and
    // are simply skipped here.
    let mut prims: Vec<String> = Vec::new();
    let mut program_updates: Vec<(
        Entity,
        Option<lunco_usd_bevy_core::program::ResolvedProgram>,
    )> = Vec::new();
    // Domain-owned in-place edits are excluded from the subtree refresh — which
    // can corrupt a synthesized runtime entity — and folded into one refresh
    // call per claiming owner after the loop.
    let live_edit_owners = world
        .get_resource::<lunco_usd_bevy_core::live_edit::UsdLiveEditRegistry>()
        .map(|registry| registry.snapshot())
        .unwrap_or_default();
    let mut claimed_live_edit_owners: BTreeMap<
        usize,
        lunco_usd_bevy_core::live_edit::UsdPropertyChanges,
    > = BTreeMap::new();
    for p in info_only {
        let Some((prim, attr)) = p.split_once('.') else {
            continue;
        };
        {
            let claimed_owner = world
                .get_non_send::<CanonicalStages>()
                .and_then(|s| s.get(id))
                .zip(SdfPath::new(prim).ok())
                .and_then(|(cs, sp)| {
                    live_edit_owners
                        .iter()
                        .position(|owner| owner.claims_edit(&cs.view(), &sp, attr))
                        .map(|owner| (owner, sp))
                });
            if let Some((owner, prim)) = claimed_owner {
                claimed_live_edit_owners
                    .entry(owner)
                    .or_default()
                    .entry(prim)
                    .or_default()
                    .insert(attr.to_owned());
                continue;
            }
        }
        // Connectable shading properties are consumed by the appearance owners from
        // this same notice. Domain-specific live-edit owners have first claim.
        if lunco_usd_bevy_stage::is_shading_network_property(attr)
            && world
                .get_non_send::<CanonicalStages>()
                .and_then(|stages| stages.get(id))
                .zip(SdfPath::new(prim).ok())
                .is_some_and(|(stage, path)| {
                    matches!(
                        stage.view().type_name(&path).as_deref(),
                        Some("Material" | "Shader" | "NodeGraph")
                    )
                })
        {
            note_projection_work(world, id, ProjectionWork::InPlace, prim);
            continue;
        }
        // A mission tree is a `LunCoProgramAPI` child. The shared resolver owns
        // the selected source arm and backend; a live edit to either arm or to
        // the selector re-reads the tree from the prim that owns it.
        if matches!(
            attr,
            "info:implementationSource" | "info:sourceCode" | "info:sourceAsset"
        ) {
            let projected_owner = find_program_owner(world, id, prim);
            let Some(projected_owner) = projected_owner else {
                // Continuous programs have no ScenarioProgramPrim owner. Reproject
                // their source prim so its existing teardown boundary retires the
                // installed worker before the replacement source is admitted.
                if !prims.iter().any(|path| path == prim) {
                    prims.push(prim.to_string());
                }
                continue;
            };
            let Ok(sp) = SdfPath::new(prim) else {
                continue;
            };
            let resolved = world
                .get_non_send::<CanonicalStages>()
                .and_then(|stages| stages.get(id))
                .and_then(|stage| {
                    let view = stage.view();
                    match lunco_usd_bevy_core::program::resolve_program(&view, &sp) {
                        Ok(program) => Some(program),
                        Err(issue) => {
                            warn!(
                                "[usd-live] program {} is unresolved at {}: {}",
                                prim, issue.property, issue.message
                            );
                            None
                        }
                    }
                });
            program_updates.push((projected_owner, resolved));
            continue;
        }
        if is_transform_attribute(attr) {
            continue;
        }
        if attr == "material:binding:physics" {
            continue;
        }
        if attr == "material:binding" {
            note_projection_work(world, id, ProjectionWork::InPlace, prim);
            continue;
        }
        // Standard display primvars are appearance, even when authored on a
        // structural parent for a policy to consume. The visual owner reads
        // the batch in place; rebuilding this subtree can retire live programs
        // or physical bodies for a color-only edit.
        if matches!(attr, "primvars:displayColor" | "primvars:displayOpacity") {
            note_projection_work(world, id, ProjectionWork::InPlace, prim);
            continue;
        }
        if authored_ui_metadata_attribute(world, id, prim, attr) {
            continue;
        }
        if curve_geometry_edit(world, id, prim, attr) {
            continue;
        }
        // Extensible USD interfaces (ports and primvars) can have projected
        // consumers without a schema-defined property. Other undeclared
        // properties remain available to document and stage-revision readers.
        if !lunco_usd_bevy_stage::is_shading_network_property(attr)
            && !attr.starts_with("primvars:")
            && !attr.starts_with("material:binding")
            && let Some(stage) = world
                .get_non_send::<CanonicalStages>()
                .and_then(|s| s.get(id))
            && let Ok(path) = SdfPath::new(prim)
        {
            match stage
                .view()
                .stage()
                .prim(path)
                .map_err(openusd::Error::from)
                .and_then(|prim| prim.prim_definition())
            {
                Ok(definition) if !definition.has_property(&openusd::tf::Token::from(attr)) => {
                    continue;
                }
                Err(error) => {
                    crate::twin_projection::report_stage_projection_reset_failure(
                        world,
                        id,
                        error.to_string(),
                    );
                    return;
                }
                _ => {}
            }
        }
        if !prims.iter().any(|s| s == prim) {
            prims.push(prim.to_string());
        }
    }

    for (owner, prims) in claimed_live_edit_owners {
        for path in prims.keys() {
            note_projection_work(world, id, ProjectionWork::InPlace, path.as_str());
        }
        live_edit_owners[owner].refresh_prims(world, id, &prims);
    }

    for (owner, resolved) in program_updates {
        lunco_usd_bevy_core::program::apply_program_resolution(world, owner, id, resolved);
    }

    prims.retain(|prim| !edit_confined_to_exempt_subtree(world, id, prim));
    if prims.is_empty() {
        return;
    }

    // Classify under one short borrow of the `!Send` stage, then release it —
    // the refreshes below mutate the world.
    let mut scene_wide = false;
    let mut subtrees: Vec<String> = Vec::new();
    {
        let Some(stages) = world.get_non_send::<CanonicalStages>() else {
            return;
        };
        let Some(cs) = stages.get(id) else { return };
        let view = cs.view();
        for prim in prims {
            let Ok(sp) = SdfPath::new(&prim) else {
                continue;
            };
            // Structural reconciliation owns a prim removed later in this batch.
            if !view.has_prim(&sp) {
                continue;
            }
            match view.type_name(&sp).as_deref() {
                // Already handled in place by the light projection.
                Some(ltok::DOME_LIGHT) => {}
                // Material network edits fan out to every prim bound to them.
                Some("Shader") | Some("Material") | Some("NodeGraph") | None => scene_wide = true,
                _ => subtrees.push(prim),
            }
        }
    }

    if scene_wide {
        crate::twin_projection::refresh_scene_visuals(world, id);
        return;
    }
    for prim in subtrees {
        crate::twin_projection::refresh_prim_subtree(world, id, &prim);
    }
}

/// Whether an edit at `path` lands inside a [`lunco_usd_bevy_twin::LiveRebuildExempt`] prim's subtree of
/// `scene_id` — a live prim that refreshes its own content in place (the DEM
/// terrain: it re-bakes off the registry document, so a whole-scene reload would
/// re-bridge the terrain + re-spawn the avatar camera per edit). Matches the
/// exempt prim itself or any descendant. Its owning projection consumes the edit.
fn edit_confined_to_exempt_subtree(
    world: &mut World,
    scene_id: AssetId<UsdStageAsset>,
    path: &str,
) -> bool {
    let mut q =
        world.query_filtered::<&UsdPrimPath, With<lunco_usd_bevy_twin::LiveRebuildExempt>>();
    q.iter(world).any(|upp| {
        upp.stage_handle.id() == scene_id
            && (upp.path == path
                || path.starts_with(&format!("{}/", upp.path.trim_end_matches('/'))))
    })
}

/// UI metadata is consumed from the composed stage by the authored-surface
/// exposure owner. The stage revision published after this batch invalidates
/// that view, so rebuilding scene entities here would only disrupt unrelated
/// simulation owners beneath the same prim.
fn authored_ui_metadata_attribute(
    world: &World,
    stage_id: AssetId<UsdStageAsset>,
    prim: &str,
    attribute: &str,
) -> bool {
    if !attribute.starts_with("lunco:ui:") {
        return false;
    }
    let Ok(path) = SdfPath::new(prim) else {
        return false;
    };
    world
        .get_non_send::<lunco_usd_bevy_stage::canonical::CanonicalStages>()
        .and_then(|stages| stages.get(stage_id))
        .is_some_and(|stage| stage.view().has_api_schema(&path, "LunCoUiSchemaAPI"))
}

/// Whether an info-only edit changes the tessellated geometry of a USD curve.
/// Curve entities stay live so the renderer can replace their mesh asset in
/// place; material, visibility, and other appearance edits still use the normal
/// prim refresh path.
fn curve_geometry_edit(
    world: &mut World,
    stage_id: AssetId<UsdStageAsset>,
    prim: &str,
    attribute: &str,
) -> bool {
    const CURVE_GEOMETRY_ATTRIBUTES: &[&str] = &[
        "points",
        "curveVertexCounts",
        "widths",
        "type",
        "wrap",
        "basis",
        "order",
        "knots",
        "pointWeights",
    ];
    if !CURVE_GEOMETRY_ATTRIBUTES.contains(&attribute) {
        return false;
    }
    let Ok(path) = SdfPath::new(prim) else {
        return false;
    };
    world
        .get_non_send::<lunco_usd_bevy_stage::canonical::CanonicalStages>()
        .and_then(|stages| stages.get(stage_id))
        .is_some_and(|stage| {
            matches!(
                stage.view().type_name(&path).as_deref(),
                Some("BasisCurves") | Some("NurbsCurves")
            )
        })
}

/// Reconcile the live entities of the scene scoped to `id` against the **live
/// [`CanonicalStage`]** for the structurally-changed `resync_paths`: spawn the
/// added (present in the stage, no live entity), despawn the removed (absent,
/// but a live entity survives). Reads the live stage via short borrows (the
/// `!Send` stage can't be held across the ECS mutation), so the sink bridge and
/// the doc-diff twin refresh share one reconciler and one source.
///
/// `resync_paths` is applied in caller order; the caller sorts parent-before-
/// child so a subtree root spawns first and its `on_usd_prim_added` observer
/// builds the descendants. The normalized change set and the live-path check
/// are the only admission gates; the child constructor receives its resolved
/// parent and does not perform another duplicate lookup.
///
/// [`CanonicalStage`]: lunco_usd_bevy_stage::canonical::CanonicalStage
pub(crate) fn reconcile_structural_live(
    world: &mut World,
    id: AssetId<UsdStageAsset>,
    resync_paths: &[String],
) {
    let _span = bevy::log::info_span!(
        "usd_live_structural_reconcile",
        resynced_prim_count = resync_paths.len(),
    )
    .entered();
    if resync_paths.iter().any(|path| path == "/") {
        crate::twin_projection::refresh_scene_visuals(world, id);
        return;
    }
    let mut roots: Vec<_> = world
        .query_filtered::<(Entity, &UsdPrimPath), With<lunco_usd_bevy_scene::UsdPreviewOnly>>()
        .iter(world)
        .filter(|(_, path)| path.stage_handle.id() == id)
        .map(|(entity, _)| entity)
        .collect();
    roots.sort_unstable_by_key(|entity| entity.to_bits());
    let mut parents = world.query::<&ChildOf>();
    reconcile_structural_projection(world, id, resync_paths, ProjectionScope::Live, &mut parents);
    for root in roots {
        reconcile_structural_projection(
            world,
            id,
            resync_paths,
            ProjectionScope::Preview(root),
            &mut parents,
        );
    }
}

fn reconcile_structural_projection(
    world: &mut World,
    id: AssetId<UsdStageAsset>,
    resync_paths: &[String],
    scope: ProjectionScope,
    parents: &mut bevy::ecs::query::QueryState<&ChildOf>,
) {
    use lunco_usd_bevy_stage::canonical::CanonicalStages;
    let mut visited = BTreeSet::new();
    for path in resync_paths {
        let Ok(sp) = SdfPath::new(path) else {
            crate::twin_projection::report_stage_projection_reset_failure(
                world,
                id,
                format!("invalid structural prim path `{path}`"),
            );
            continue;
        };
        let sp = sp.prim_path();
        if !visited.insert(sp.clone()) {
            continue;
        }
        let path = sp.as_str();
        // Program source is projected onto the existing owner, while the
        // program prim itself still follows the normal USD structural path.
        if matches!(scope, ProjectionScope::Live) {
            let program_owner = if let Some(owner) = find_program_owner(world, id, path) {
                Some(owner)
            } else {
                sp.parent()
                    .and_then(|parent| find_live_entity(world, id, parent.as_str()))
                    .filter(|_| {
                        world
                            .get_non_send::<CanonicalStages>()
                            .and_then(|stages| stages.get(id))
                            .is_some_and(|stage| {
                                stage.view().has_api_schema(&sp, "LunCoProgramAPI")
                            })
                    })
            };
            if let Some(owner) = program_owner {
                lunco_usd_bevy_authored_runtime::refresh_program_owner(world, id, owner);
            }
        }
        let exists = {
            let Some(stages) = world.get_non_send::<CanonicalStages>() else {
                return;
            };
            match stages.get(id) {
                Some(cs) => cs.view().is_active(&sp),
                None => return,
            }
        };
        let exists = match exists {
            Ok(exists) => exists,
            Err(error) => {
                crate::twin_projection::report_stage_projection_reset_failure(
                    world,
                    id,
                    format!("{sp} cannot resolve native activity: {error}"),
                );
                return;
            }
        };
        let live = find_projection_entity(world, id, path, scope, parents);
        match (exists, live) {
            (false, Some(entity)) => {
                note_projection_work(world, id, ProjectionWork::Subtree, path);
                crate::scene::despawn_usd_subtree(world, entity);
            }
            (true, None) => {
                let parent_path = path
                    .rsplit_once('/')
                    .map(|(prefix, _)| if prefix.is_empty() { "/" } else { prefix });
                let Some(parent_path) = parent_path else {
                    continue;
                };
                let Some(parent_entity) =
                    find_projection_entity(world, id, parent_path, scope, parents)
                else {
                    // The parent is not projected yet. The next structural
                    // reconcile receives the normalized USD change set and
                    // retries once the parent exists.
                    continue;
                };
                // A first child inherits the parent's frame, so a primitive
                // that composed its geometry basis into that frame is projected
                // again with the basis on a mounted mesh. The projection admits
                // the new child with the rest of the subtree.
                if world
                    .get::<lunco_usd_bevy_scene::UsdPoseGeometryBasis>(parent_entity)
                    .is_some()
                {
                    crate::twin_projection::refresh_prim_subtree(world, id, parent_path);
                    continue;
                }
                // Pre-read the child's translate under a short borrow; the
                // observer builds the subtree from the still-present stage.
                let tf = {
                    let stages = world.non_send::<CanonicalStages>();
                    let Some(cs) = stages.get(id) else {
                        continue;
                    };
                    match lunco_usd_bevy_stage::local_transform_at(&cs.view(), &sp, 0.0) {
                        Ok(Some(transform)) => transform,
                        Ok(None) => Transform::IDENTITY,
                        Err(error) => {
                            crate::twin_projection::report_stage_projection_reset_failure(
                                world,
                                id,
                                format!(
                                    "live prim transform could not be read at `{path}`: {error}"
                                ),
                            );
                            continue;
                        }
                    }
                };
                if crate::scene::spawn_usd_child_under_parent(world, parent_entity, path, tf)
                    .is_none()
                {
                    crate::twin_projection::report_stage_projection_reset_failure(
                        world,
                        id,
                        format!("native prim `{path}` could not be inserted into its live parent"),
                    );
                } else {
                    note_projection_work(world, id, ProjectionWork::Subtree, path);
                }
            }
            // ALREADY LIVE, AND RESYNCED — not "nothing to do".
            //
            // A descendant edit (for example adding `/Rover/Mission`) can report
            // `/Rover` as resynced even though no transform was authored. The
            // typed transform hint was applied above, so this structural pass
            // never overwrites a moving body with its authored spawn pose. The
            // physics bridge below likewise refreshes only a missing schema
            // projection, never an already admitted vehicle.
            (true, Some(_)) => {
                if matches!(scope, ProjectionScope::Live) {
                    reproject_physics_if_needed(world, id, path);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINY: &str = "#usda 1.0\n(\n    defaultPrim = \"World\"\n)\ndef Xform \"World\"\n{\n}\n";

    #[test]
    fn live_prim_path_index_tracks_component_lifecycle_and_preview_duplicates() {
        let mut app = App::new();
        let stage_handle = Handle::<UsdStageAsset>::default();
        let stage_id = stage_handle.id();
        let live = app
            .world_mut()
            .spawn(UsdPrimPath {
                stage_handle: stage_handle.clone(),
                path: "/World/Marker".into(),
            })
            .id();
        app.add_plugins(lunco_usd_bevy_scene::prim_index::UsdPrimIndexPlugin);
        let preview = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle,
                    path: "/World/Marker".into(),
                },
                lunco_usd_bevy_scene::UsdPreviewOnly,
            ))
            .id();

        let other_stage = Assets::<UsdStageAsset>::default().reserve_handle();
        let other = app
            .world_mut()
            .spawn(UsdPrimPath {
                stage_handle: other_stage.clone(),
                path: "/World/Marker".into(),
            })
            .id();
        let index = app.world().resource::<UsdPrimIndex>();
        assert_eq!(
            index
                .at_path("/World/Marker")
                .collect::<std::collections::HashSet<_>>(),
            [live, preview, other].into_iter().collect()
        );
        assert_eq!(index.in_stage(other_stage.id(), "/World/Marker"), &[other]);
        app.world_mut().despawn(other);
        assert_eq!(
            app.world()
                .resource::<UsdPrimIndex>()
                .at_path("/World/Marker")
                .count(),
            2
        );

        assert_eq!(
            find_live_entity(app.world(), stage_id, "/World/Marker"),
            Some(live),
            "path lookup must select the mounted projection over a preview duplicate"
        );

        app.world_mut().entity_mut(live).insert(UsdPrimPath {
            stage_handle: Handle::<UsdStageAsset>::default(),
            path: "/World/Renamed".into(),
        });
        assert_eq!(
            find_live_entity(app.world(), stage_id, "/World/Marker"),
            None,
            "replacing path identity must remove its prior index entry"
        );

        app.world_mut().entity_mut(preview).remove::<UsdPrimPath>();
        assert!(
            app.world()
                .resource::<UsdPrimIndex>()
                .in_stage(stage_id, "/World/Marker")
                .is_empty()
        );
        assert_eq!(
            find_live_entity(app.world(), stage_id, "/World/Marker"),
            None,
            "removed prim paths must leave no live lookup candidate"
        );
    }

    #[test]
    fn transform_edits_extract_only_authored_channels() {
        let info_only = vec![
            "/World".to_string(),
            "/World/Rover".to_string(),
            "/World/Route/W0".to_string(),
            "/World/Route/W0.xformOp:translate".to_string(),
            "/World/Route/W0.xformOp:scale".to_string(),
            "/World/Rover/Mission.info:sourceCode".to_string(),
        ];

        assert_eq!(
            transform_edits(&info_only),
            HashMap::from([(
                "/World/Route/W0".to_string(),
                TransformEditChannels {
                    translate: true,
                    rotate: false,
                    scale: true,
                },
            )])
        );
    }

    /// **Moving an ALREADY-LIVE prim must move its entity.** Authoring
    /// `xformOp:translate` onto the live stage — the exact call
    /// `twin_projection::apply_incremental_op_to_stage` makes when it replays a
    /// `UsdOp::SetTranslate` — has to reach the projected `Transform`.
    ///
    /// Pinned because the failure is silent and looks like nothing happened: the
    /// op journals, saves and replicates while the object stays put. It is what
    /// the waypoint menu's `Move` hit, and it is invisible to the gizmo (whose
    /// drag moves the ECS first and authors afterwards, so its visual never came
    /// from this path at all).
    ///
    /// Whichever half of the sink reports the edit — `info_only` (attribute
    /// value) or `resynced` (the uniform `xformOpOrder` the same call appends
    /// to) — [`project_stage_changes`] must land the new value.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn authoring_a_translate_moves_an_already_live_entity() {
        use bevy::asset::AssetApp;
        use bevy::prelude::*;
        use lunco_usd_bevy_stage::canonical::CanonicalStages;
        use lunco_usd_compose::recipe::StageRecipe;

        let mut app = App::new();
        app.add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<UsdStageAsset>()
            .init_non_send::<CanonicalStages>();
        app.add_plugins(lunco_usd_bevy_scene::prim_index::UsdPrimIndexPlugin);

        let recipe = StageRecipe::from_source("scene.usda", TINY);
        let handle = app
            .world_mut()
            .resource_mut::<Assets<UsdStageAsset>>()
            .add(UsdStageAsset::from_recipe(recipe.clone()).expect("prepare stage asset"));
        let id = handle.id();
        let admitted_asset = app
            .world()
            .resource::<Assets<UsdStageAsset>>()
            .get(id)
            .unwrap()
            .clone();
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .get_or_build(id, &admitted_asset)
            .expect("stage builds");

        // A prim that is already on the stage AND already projected — the state a
        // second `SetTranslate` finds (the first one placed it at spawn).
        {
            let stages = app.world().non_send::<CanonicalStages>();
            let cs = stages.get(id).unwrap();
            cs.stage()
                .define_prim("/World/Pin")
                .unwrap()
                .set_type_name("Xform")
                .unwrap();
            cs.projector()
                .author_translate(&SdfPath::new("/World/Pin").unwrap(), [1.0, 0.0, 2.0])
                .expect("initial translate authors");
        }
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .drain_all_changes();

        let pin = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: handle,
                    path: "/World/Pin".into(),
                },
                Transform::from_translation(Vec3::new(1.0, 0.0, 2.0)),
            ))
            .id();

        // THE MOVE.
        {
            let stages = app.world().non_send::<CanonicalStages>();
            stages
                .get(id)
                .unwrap()
                .projector()
                .author_translate(&SdfPath::new("/World/Pin").unwrap(), [5.0, 0.0, 7.0])
                .expect("move authors");
        }
        project_stage_changes(app.world_mut());

        let landed = app.world().get::<Transform>(pin).unwrap().translation;
        assert!(
            (landed - Vec3::new(5.0, 0.0, 7.0)).length() < 1e-4,
            "authored move must reach the live entity: Transform is {landed:?}, \
             authored (5, 0, 7)"
        );
    }

    /// **Scaling an ALREADY-LIVE USD preview must update its entity.** The
    /// document and canonical stage can advance independently of the render
    /// projection; this pins the sink bridge that keeps the preview's
    /// Inspector and geometry on the same composed transform.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn authoring_a_scale_updates_an_already_live_preview_entity() {
        use bevy::asset::AssetApp;
        use bevy::prelude::*;
        use lunco_usd_bevy_scene::UsdPreviewOnly;
        use lunco_usd_bevy_stage::canonical::CanonicalStages;
        use lunco_usd_compose::recipe::StageRecipe;

        let mut app = App::new();
        app.add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<UsdStageAsset>()
            .init_non_send::<CanonicalStages>();
        app.add_plugins(lunco_usd_bevy_scene::prim_index::UsdPrimIndexPlugin);

        let recipe = StageRecipe::from_source("scene.usda", TINY);
        let handle = app
            .world_mut()
            .resource_mut::<Assets<UsdStageAsset>>()
            .add(UsdStageAsset::from_recipe(recipe.clone()).expect("prepare stage asset"));
        let id = handle.id();
        let admitted_asset = app
            .world()
            .resource::<Assets<UsdStageAsset>>()
            .get(id)
            .unwrap()
            .clone();
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .get_or_build(id, &admitted_asset)
            .expect("stage builds");

        {
            let stages = app.world().non_send::<CanonicalStages>();
            let cs = stages.get(id).unwrap();
            cs.stage()
                .define_prim("/World/Panel")
                .unwrap()
                .set_type_name("Xform")
                .unwrap();
            cs.projector()
                .author_scale(&SdfPath::new("/World/Panel").unwrap(), [1.0, 2.0, 3.0])
                .expect("initial scale authors");
        }
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .drain_all_changes();

        let live_scale = Vec3::new(1.0, 2.0, 3.0);
        let live = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: handle.clone(),
                    path: "/World/Panel".into(),
                },
                Transform::from_scale(live_scale),
                avian3d::prelude::RigidBody::Dynamic,
            ))
            .id();
        let preview_root = app.world_mut().spawn(UsdPreviewOnly).id();
        let panel = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: handle.clone(),
                    path: "/World/Panel".into(),
                },
                Transform::from_scale(Vec3::ONE),
                ChildOf(preview_root),
            ))
            .id();

        let second_preview = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: handle,
                    path: "/World/Panel".into(),
                },
                Transform::from_scale(Vec3::ONE),
                ChildOf(preview_root),
            ))
            .id();

        {
            let stages = app.world().non_send::<CanonicalStages>();
            stages
                .get(id)
                .unwrap()
                .projector()
                .author_scale(&SdfPath::new("/World/Panel").unwrap(), [4.0, 5.0, 6.0])
                .expect("preview scale authors");
            stages
                .get(id)
                .unwrap()
                .projector()
                .author_translate(&SdfPath::new("/World/Panel").unwrap(), [7.0, 8.0, 9.0])
                .expect("shared translation authors");
        }
        project_stage_changes(app.world_mut());

        assert_eq!(
            app.world().get::<Transform>(panel).unwrap().scale,
            Vec3::new(4.0, 5.0, 6.0),
            "a composed SetScale must reach the already-live USD preview entity"
        );
        assert_eq!(
            app.world().get::<Transform>(second_preview).unwrap().scale,
            Vec3::new(4.0, 5.0, 6.0)
        );
        assert_eq!(
            app.world().get::<Transform>(live).unwrap().scale,
            live_scale,
            "a composed scale edit must preserve the live body's physics scale"
        );
        for entity in [live, panel, second_preview] {
            assert_eq!(
                app.world().get::<Transform>(entity).unwrap().translation,
                Vec3::new(7.0, 8.0, 9.0),
                "shared authored translation reaches every stage/path projection"
            );
        }
    }

    /// A descendant structural edit may resync an existing ancestor in the
    /// OpenUSD sink. That notice is not a transform edit: re-seating the live
    /// entity from its authored spawn pose would teleport a moving physics body.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn unrelated_resync_preserves_an_already_live_pose() {
        use bevy::asset::AssetApp;
        use bevy::prelude::*;
        use lunco_usd_bevy_stage::canonical::CanonicalStages;
        use lunco_usd_compose::recipe::StageRecipe;

        const SCENE: &str = "#usda 1.0\n(\n    defaultPrim = \"World\"\n    metersPerUnit = 1.0\n    upAxis = \"Y\"\n)\ndef Xform \"World\"\n{\n    def Xform \"Rover\"\n    {\n        double3 xformOp:translate = (0, -1900, 0)\n        uniform token[] xformOpOrder = [\"xformOp:translate\"]\n    }\n}\n";

        let mut app = App::new();
        app.add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<UsdStageAsset>()
            .init_non_send::<CanonicalStages>();
        app.add_plugins(lunco_usd_bevy_scene::prim_index::UsdPrimIndexPlugin);
        let recipe = StageRecipe::from_source("scene.usda", SCENE);
        let handle = app
            .world_mut()
            .resource_mut::<Assets<UsdStageAsset>>()
            .add(UsdStageAsset::from_recipe(recipe.clone()).expect("prepare stage asset"));
        let id = handle.id();
        let admitted_asset = app
            .world()
            .resource::<Assets<UsdStageAsset>>()
            .get(id)
            .unwrap()
            .clone();
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .get_or_build(id, &admitted_asset)
            .expect("stage builds");
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .drain_all_changes();

        let rover = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: handle,
                    path: "/World/Rover".into(),
                },
                Transform::from_translation(Vec3::new(10.0, -1901.0, 10.0)),
            ))
            .id();

        reconcile_structural_live(app.world_mut(), id, &["/World/Rover".to_string()]);
        assert_eq!(
            app.world().get::<Transform>(rover).unwrap().translation,
            Vec3::new(10.0, -1901.0, 10.0),
            "a descendant resync must not restore the authored spawn pose"
        );

        let authored_translate = HashMap::from([(
            "/World/Rover".to_string(),
            TransformEditChannels::translate(),
        )]);
        apply_transform_edits_live(app.world_mut(), id, &authored_translate);
        reconcile_structural_live(app.world_mut(), id, &["/World/Rover".to_string()]);
        assert_eq!(
            app.world().get::<Transform>(rover).unwrap().translation,
            Vec3::new(0.0, -1900.0, 0.0),
            "an explicit SetTranslate resync must still seat the authored pose"
        );
    }

    /// A structural notice for a child can include its already-admitted vehicle
    /// ancestor. That ancestor must keep the live simulation projection: clearing
    /// `UsdSimProcessed` here would refresh the rover and restart its wheels and
    /// Modelica participants even though no vehicle schema changed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn descendant_resync_does_not_reproject_an_admitted_vehicle() {
        use bevy::asset::AssetApp;
        use bevy::prelude::*;
        use lunco_usd_bevy_stage::canonical::CanonicalStages;
        use lunco_usd_compose::recipe::StageRecipe;

        const SCENE: &str = "#usda 1.0\n(\n    defaultPrim = \"World\"\n)\ndef Xform \"World\"\n{\n    def Xform \"Rover\" (\n        prepend apiSchemas = [\"PhysicsRigidBodyAPI\", \"PhysxVehicleContextAPI\"]\n    )\n    {\n    }\n}\n";

        let mut app = App::new();
        app.add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<UsdStageAsset>()
            .init_non_send::<CanonicalStages>();
        app.add_plugins(lunco_usd_bevy_scene::prim_index::UsdPrimIndexPlugin);
        let recipe = StageRecipe::from_source("vehicle.usda", SCENE);
        let handle = app
            .world_mut()
            .resource_mut::<Assets<UsdStageAsset>>()
            .add(UsdStageAsset::from_recipe(recipe.clone()).expect("prepare stage asset"));
        let id = handle.id();
        let admitted_asset = app
            .world()
            .resource::<Assets<UsdStageAsset>>()
            .get(id)
            .unwrap()
            .clone();
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .get_or_build(id, &admitted_asset)
            .expect("stage builds");
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .drain_all_changes();

        let rover = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: handle,
                    path: "/World/Rover".into(),
                },
                avian3d::prelude::RigidBody::Dynamic,
                lunco_core::MobilityRoot,
                lunco_usd_sim_core::UsdSimProcessed,
            ))
            .id();

        assert!(
            !reproject_physics_if_needed(app.world_mut(), id, "/World/Rover"),
            "a descendant-only resync must not refresh an admitted vehicle"
        );
        assert!(
            app.world()
                .get::<lunco_usd_sim_core::UsdSimProcessed>(rover)
                .is_some(),
            "the admitted sim projection marker must remain live"
        );
    }

    /// Step-1 projection bridge, end to end: authoring a prim **onto the live
    /// `CanonicalStage`** fires its openusd change sink, and
    /// [`project_stage_changes`] drains that and spawns the matching ECS entity
    /// off the live stage — no flatten, no whole-scene reload. Removing the prim
    /// despawns it again. This is the read half of "journal → stage → projection".
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn sink_drain_projects_spawn_and_despawn() {
        use bevy::asset::AssetApp;
        use bevy::prelude::*;
        use lunco_usd_bevy_stage::canonical::CanonicalStages;
        use lunco_usd_compose::recipe::StageRecipe;

        const SCENE: &str =
            "#usda 1.0\n(\n    defaultPrim = \"World\"\n)\ndef Xform \"World\"\n{\n}\n";

        let mut app = App::new();
        app.add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<UsdStageAsset>()
            .init_non_send::<CanonicalStages>();
        app.add_plugins(lunco_usd_bevy_scene::prim_index::UsdPrimIndexPlugin);

        // An asset carrying the ref-less in-memory scene + its build recipe.
        let recipe = StageRecipe::from_source("scene.usda", SCENE);
        let handle = app
            .world_mut()
            .resource_mut::<Assets<UsdStageAsset>>()
            .add(UsdStageAsset::from_recipe(recipe.clone()).expect("prepare stage asset"));
        let id = handle.id();

        // Build the live stage on demand, then drain its initial change set so
        // the only deltas we observe are the ones we author below.
        let admitted_asset = app
            .world()
            .resource::<Assets<UsdStageAsset>>()
            .get(id)
            .unwrap()
            .clone();
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .get_or_build(id, &admitted_asset)
            .expect("canonical stage builds from the recipe");
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .drain_all_changes();

        // The live `/World` scene-root entity the reconcile spawns children under.
        app.world_mut().spawn((
            Name::new("/World"),
            UsdPrimPath {
                stage_handle: handle,
                path: "/World".into(),
            },
            Transform::default(),
        ));

        // Author a child prim ONTO THE LIVE STAGE → its sink records a resync.
        app.world()
            .non_send::<CanonicalStages>()
            .get(id)
            .unwrap()
            .stage()
            .define_prim("/World/rover")
            .unwrap()
            .set_type_name("Xform")
            .unwrap();

        // Drain + reconcile: the authored prim projects into a live entity.
        project_stage_changes(app.world_mut());
        let live = |world: &mut World| {
            let mut q = world.query::<&UsdPrimPath>();
            q.iter(world)
                .any(|p| p.stage_handle.id() == id && p.path == "/World/rover")
        };
        assert!(
            live(app.world_mut()),
            "authoring /World/rover onto the live stage must spawn its entity via the sink bridge"
        );

        // Remove it → the sink records a resync for the vanished prim → despawn.
        app.world()
            .non_send::<CanonicalStages>()
            .get(id)
            .unwrap()
            .stage()
            .remove_prim("/World/rover")
            .unwrap();
        project_stage_changes(app.world_mut());
        assert!(
            !live(app.world_mut()),
            "removing the prim from the live stage must despawn its entity"
        );
    }

    /// Pin the typed scene-change boundary to the live canonical generation and
    /// owning prim path after the stage edit has been reconciled.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn scene_change_batch_carries_reconciled_generation_and_info_prim_paths() {
        use bevy::asset::AssetApp;
        use bevy::prelude::*;
        use lunco_usd_bevy_stage::canonical::CanonicalStages;
        use lunco_usd_compose::recipe::StageRecipe;

        let mut app = App::new();
        app.add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<UsdStageAsset>()
            .init_non_send::<CanonicalStages>()
            .add_message::<UsdSceneChangeBatch>();
        app.add_plugins(lunco_usd_bevy_scene::prim_index::UsdPrimIndexPlugin);

        let recipe = StageRecipe::from_source("scene.usda", TINY);
        let handle = app
            .world_mut()
            .resource_mut::<Assets<UsdStageAsset>>()
            .add(UsdStageAsset::from_recipe(recipe.clone()).expect("prepare stage asset"));
        let id = handle.id();
        let admitted_asset = app
            .world()
            .resource::<Assets<UsdStageAsset>>()
            .get(id)
            .unwrap()
            .clone();
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .get_or_build(id, &admitted_asset)
            .expect("stage builds");

        // Define the prim, then drain so only the ATTRIBUTE edit is observed.
        {
            let stages = app.world().non_send::<CanonicalStages>();
            let stage = stages.get(id).unwrap().stage();
            stage
                .define_prim("/World/Ball")
                .unwrap()
                .set_type_name("Sphere")
                .unwrap();
        }
        app.world_mut()
            .non_send_mut::<CanonicalStages>()
            .drain_all_changes();

        // Author an attribute value — an "info only" change, no restructuring.
        {
            let stages = app.world().non_send::<CanonicalStages>();
            let stage = stages.get(id).unwrap().stage();
            stage
                .create_attribute("/World/Ball.primvars:displayColor", "color3f[]")
                .unwrap();
        }

        project_stage_changes(app.world_mut());
        let batch = app
            .world()
            .resource::<Messages<UsdSceneChangeBatch>>()
            .iter_current_update_messages()
            .next()
            .expect("live projection publishes one scene-change batch");

        assert!(
            batch.info_prim_paths.iter().any(|p| p == "/World/Ball"),
            "scene-change batch must carry the owning prim path. got: {:?}",
            batch.info_prim_paths
        );
        assert!(
            batch.stage_generation > 0,
            "scene-change batch must identify the reconciled canonical generation"
        );
    }
}
