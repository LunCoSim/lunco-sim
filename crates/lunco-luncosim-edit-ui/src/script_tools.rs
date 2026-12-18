//! Script-authored CLICK TOOLS — the editor half of the `lunco_tools` registry.
//!
//! A tool library that exposes `on_click(context)` becomes an armable tool in
//! the Tools palette. Arm it, click in the scene, and the tool's own Rhai
//! handler receives the canonical click context, including whether the click
//! used the primary, secondary, or middle button. Nothing else is required:
//! there is no registration call, no palette edit, no Rust per tool. Drop
//! `assets/scripting/tools/<name>.rhai` with an `on_click` in it and the button
//! is there next launch.
//!
//! ```rhai
//! // assets/scripting/tools/recover.rhai
//! fn ui_label() { "Recover" }
//! fn ui_hint()  { "Click a stuck vessel to right it" }
//! fn on_click(context) { vessel(context.target_entity_id); }
//! ```
//!
//! WHY DISCOVERY BY SIGNATURE. `Tool::functions()` already reports `name/arity`
//! for every registered tool (for rhai tools it comes from parsing the source),
//! so "can this be clicked?" is answerable from what the tool actually
//! implements. A separate list of palette entries could disagree with the code —
//! a button with no handler, or a handler nobody can reach. This cannot.
//!
//! The click is handed over as a typed tool-hook command. It is queued and run
//! by `drain_world_scripts` with the prelude and every tool in scope, so an
//! authored interaction policy can do anything a scenario can.

mod view_objects;
use bevy::math::DVec3;
use bevy::picking::hover::PreviousHoverMap;
use bevy::picking::pointer::{PointerButton, PointerId};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, futures_lite::future};
use big_space::prelude::{CellCoord, Grid};
use lunco_api::queries::{ApiQueryProvider, SimulationQueryReadScope, api_param_u64};
use lunco_api::{ApiQueryError, ApiQueryResult};
use lunco_api_core::{ApiErrorCode, ApiQueryParameterSchema, ApiQuerySchema, ApiValue, api_value};
use lunco_command_contracts::{Ack, OpId};
use lunco_control_core::ControlLink;
use lunco_core::{Command, on_command, register_commands};
use lunco_doc::DocumentId;
use lunco_doc_bevy::DocumentRegistry;
use lunco_embodiment_core::roles::TheLocalEmbodiment;
use lunco_input_core::InputBindingsSettings;
use lunco_scene_selection::SelectedEntities;
use lunco_scripting_bridge_core::{ToolHookBinding, ToolHookBindingRetention};
use lunco_spatial::coords::{
    ACTIVE_FRAME_NAME, ActiveFrameCoordinates, RENDER_FRAME_NAME, RenderPos,
};
use lunco_spatial::world::ActivePhysicsFrame;
use lunco_telemetry_core::{TelemetryEvent, TelemetryValue};
use lunco_terrain_surface::annotations::{SurfaceAnnotationImages, SurfaceCurveAnnotation};
use lunco_terrain_surface::{GridSurfaceQuery, TerrainSurfaceSnapshot};
use lunco_usd_bevy_mesh::{TransientUsdCurveView, UsdCurveMesh};
use lunco_usd_document::document::UsdDocument;
use lunco_usd_geometry::ribbon::{RibbonPoint, build_ribbon_mesh};
use std::collections::{BTreeMap, HashMap, HashSet};
use view_objects::SceneViewObject;
pub use view_objects::{SceneViewShape, SetSceneViewObject};

/// Shared curve and terrain-annotation presentation for every rendering host.
/// It does not install pointer tools, egui panels, or a workbench.
pub struct UsdCurveViewPlugin;

impl Plugin for UsdCurveViewPlugin {
    fn build(&self, app: &mut App) {
        use lunco_core::AppSceneExt;
        app.register_type::<UsdCurveViewProjection>();
        app.init_scene_resource::<PendingUsdCurveViews>();
        app.world_mut()
            .resource_mut::<lunco_api::queries::ApiQueryRegistry>()
            .register(InspectUsdCurveViewProvider);
        app.add_systems(
            Update,
            (
                poll_pending_usd_curve_views,
                prepare_pending_usd_curve_views,
            )
                .chain(),
        );
        view_objects::install(app);
        __register_on_set_scene_view_object_position(app);
        __register_on_update_usd_curve_view(app);
    }
}

/// Build the language-neutral map passed to a script tool. The map is an
/// interaction contract, not an API serialization format; the scripting
/// backend converts it directly to the target runtime's native value.
pub(crate) fn tool_map(entries: Vec<(String, TelemetryValue)>) -> TelemetryValue {
    TelemetryValue::Map(entries.into_iter().collect())
}

/// Keep one dispatch key for the duration of the frame so the Rhai interaction
/// policy sees one button-resolved, depth-ordered scene hit.
#[derive(Resource, Default)]
pub struct ScenePointerDispatch {
    seen: HashSet<ScenePointerKey>,
    seen_moves: HashSet<ScenePointerMoveKey>,
    pending_moves: Vec<(PointerId, ScenePointerMoveSample)>,
    move_hooks: HashMap<DocumentId, ScenePointerMoveHook>,
}

impl lunco_core::SceneResource for ScenePointerDispatch {}

#[derive(Clone)]
struct ScenePointerMoveHook {
    interaction_id: String,
    binding: Entity,
    context: BTreeMap<String, String>,
    owner_twin_id: Option<u64>,
}

impl ScenePointerDispatch {
    /// Whether an armed pointer-move interaction owns the pointer.
    pub(crate) fn has_move_hooks(&self) -> bool {
        !self.move_hooks.is_empty()
    }

    fn remove_hooks(
        &mut self,
        mut remove: impl FnMut(DocumentId, &ScenePointerMoveHook) -> bool,
        commands: &mut Commands,
    ) {
        self.move_hooks.retain(|doc, subscription| {
            if remove(*doc, subscription) {
                commands.entity(subscription.binding).try_despawn();
                false
            } else {
                true
            }
        });
    }
}

const MAX_PENDING_CURVE_VIEW_REQUESTS: usize = 64;
const MAX_ACTIVE_CURVE_VIEW_BUILDS: usize = 2;

#[derive(Resource, Default)]
pub(crate) struct PendingUsdCurveViews {
    next_revision: u64,
    requests: HashMap<Entity, UsdCurveViewRequest>,
    sources: HashMap<Entity, UsdCurveViewRequest>,
    terrain_owners: Vec<Entity>,
    tasks: HashMap<Entity, Task<UsdCurveViewBuild>>,
    latest_revision: HashMap<Entity, u64>,
    status: HashMap<Entity, UsdCurveViewStatus>,
}

impl lunco_core::SceneResource for PendingUsdCurveViews {}

#[derive(Clone, Debug)]
struct UsdCurveViewStatus {
    requested_revision: u64,
    completed_revision: u64,
    segment_count: usize,
    error: Option<String>,
}

#[derive(Clone)]
struct UsdCurveViewRequest {
    revision: u64,
    root: Entity,
    curve: Entity,
    parent: Entity,
    stage_id: bevy::asset::AssetId<lunco_usd_bevy_stage::UsdStageAsset>,
    points: Vec<[f64; 3]>,
    normals: Vec<[f64; 3]>,
    projection: UsdCurveViewProjection,
    width_m: f64,
    color: LinearRgba,
}

struct UsdCurveViewBuild {
    parent: Entity,
    revision: u64,
    root: Entity,
    curve: Entity,
    stage_id: bevy::asset::AssetId<lunco_usd_bevy_stage::UsdStageAsset>,
    result: Result<Option<CurveViewProduct>, String>,
}

enum CurveViewProduct {
    /// A scene without terrain uses its authored three-dimensional curve.
    Authored(Mesh, Option<DVec3>, usize),
    Surface(SurfaceCurveAnnotation),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ScenePointerKey {
    pointer: PointerId,
    button: PointerButton,
    click_count: u8,
    screen_position: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ScenePointerMoveKey {
    pointer: PointerId,
    screen_position: [u32; 2],
}

#[derive(Clone, Copy, Debug)]
struct ScenePointerMoveSample {
    entity: Entity,
    position: Vec2,
    hit_position: Option<Vec3>,
    surface_hit: Option<lunco_terrain_surface::SurfaceHit>,
}

pub fn clear_scene_pointer_dispatch(mut dispatch: ResMut<ScenePointerDispatch>) {
    dispatch.seen.clear();
    dispatch.seen_moves.clear();
    dispatch.pending_moves.clear();
}

/// Move a keyed presentation object within its mounted document.
#[Command(default, window)]
pub struct SetSceneViewObjectPosition {
    /// Mounted USD document.
    pub doc_id: u64,
    /// Stable presentation object identity.
    #[reflect(@lunco_core::AuthzTarget)]
    pub entity_id: u64,
    /// Target translation in the active physics frame.
    pub translation: [f64; 3],
}

/// Subscribe one document to a typed Rhai pointer-move hook while an
/// interaction is active. Only one interaction owns movement updates per
/// document, and the scene-pointer adapter drops passive samples before scene
/// or terrain resolution when no subscription matches.
#[Command(default, window)]
pub struct SetScenePointerMoveHook {
    /// USD document whose pointer movement should reach the hook.
    pub doc_id: u64,
    /// Caller-owned identity used to prevent stale cleanup from ending a newer interaction.
    pub interaction_id: String,
    /// Registered Rhai tool namespace.
    pub tool: String,
    /// One-argument pointer-move hook name.
    pub hook: String,
    /// Stable context merged with each live pointer sample.
    pub context: BTreeMap<String, String>,
}

/// End the active scene-pointer movement subscription for one document.
#[Command(default, window)]
pub struct ClearScenePointerMoveHook {
    /// USD document whose pointer movement should stop reaching a hook.
    pub doc_id: u64,
    /// Identity supplied when the active interaction subscribed.
    pub interaction_id: String,
}

#[on_command(SetScenePointerMoveHook)]
fn on_set_scene_pointer_move_hook(
    trigger: On<SetScenePointerMoveHook>,
    mut dispatch: ResMut<ScenePointerDispatch>,
    documents: Res<DocumentRegistry<UsdDocument>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    scene: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    active: Res<lunco_core::ActiveCommandId>,
    bindings: Query<&ToolHookBinding>,
    tools: Res<lunco_tools::ToolRegistry>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let command = trigger.event();
    if matches!(active.origin(), Some(lunco_core::CommandOrigin::Rhai { context, .. })
        if context.phase == lunco_core::RuntimePhase::Stop)
    {
        return Err("pointer-move subscriptions are unavailable during scenario teardown".into());
    }
    let doc = DocumentId::new(command.doc_id);
    if doc.is_unassigned() {
        return Err("pointer-move hook requires an assigned USD document".to_string());
    }
    if documents.host(doc).is_none() {
        return Err(format!("USD document {doc} is not open"));
    }
    if command.interaction_id.is_empty() {
        return Err("pointer-move hook requires an interaction identity".to_string());
    }
    if let Some(subscription) = dispatch.move_hooks.get(&doc) {
        let endpoint = bindings
            .get(subscription.binding)
            .map_err(|_| "pointer-move subscription binding has been retired".to_owned())?;
        if subscription.interaction_id != command.interaction_id
            || endpoint.tool != command.tool
            || endpoint.hook != command.hook
        {
            return Err(format!(
                "USD document {doc} already has an active pointer-move interaction"
            ));
        }
    }
    let owner_twin_id = workspace.as_deref().and_then(|workspace| {
        workspace
            .0
            .document(doc)
            .and_then(|entry| workspace.0.twin_for(entry))
            .map(|twin| twin.raw())
    });
    let binding = ToolHookBinding::for_scene(
        &tools,
        command.tool.clone(),
        command.hook.clone(),
        owner_twin_id,
        ToolHookBindingRetention::Surface,
        scene.as_deref(),
    )?;
    dispatch.remove_hooks(|id, _| id == doc, &mut commands);
    dispatch.move_hooks.insert(
        doc,
        ScenePointerMoveHook {
            interaction_id: command.interaction_id.clone(),
            binding: commands.spawn((binding, lunco_core::SceneOwned)).id(),
            context: command.context.clone(),
            owner_twin_id,
        },
    );
    Ok(Ack::with_data(
        OpId::new(),
        api_value!({ "status": "registered" }),
    ))
}

#[on_command(ClearScenePointerMoveHook)]
fn on_clear_scene_pointer_move_hook(
    trigger: On<ClearScenePointerMoveHook>,
    mut dispatch: ResMut<ScenePointerDispatch>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let doc = DocumentId::new(trigger.event().doc_id);
    if doc.is_unassigned() {
        return Err("pointer-move hook requires an assigned USD document".to_string());
    }
    let command = trigger.event();
    if command.interaction_id.is_empty() {
        return Err("pointer-move hook cleanup requires its interaction identity".to_string());
    }
    if dispatch
        .move_hooks
        .get(&doc)
        .is_some_and(|active| active.interaction_id != command.interaction_id)
    {
        return Err(format!(
            "USD document {doc} has a different active pointer-move interaction"
        ));
    }
    dispatch.remove_hooks(|id, _| id == doc, &mut commands);
    Ok(Ack::with_data(
        OpId::new(),
        api_value!({ "status": "cleared" }),
    ))
}

pub(crate) fn clear_scene_pointer_move_hook_on_document_closed(
    trigger: On<lunco_doc_bevy::DocumentClosed>,
    mut dispatch: ResMut<ScenePointerDispatch>,
    mut commands: Commands,
) {
    dispatch.remove_hooks(|doc, _| doc == trigger.event().doc, &mut commands);
}

pub(crate) fn clear_scene_pointer_move_hooks_on_twin_closed(
    trigger: On<lunco_workspace::TwinClosed>,
    mut dispatch: ResMut<ScenePointerDispatch>,
    mut commands: Commands,
) {
    dispatch.remove_hooks(
        |_, subscription| subscription.owner_twin_id == Some(trigger.event().twin.raw()),
        &mut commands,
    );
}

pub(crate) fn reset_scene_pointer_move_hooks(
    mut dispatch: ResMut<ScenePointerDispatch>,
    mut commands: Commands,
) {
    dispatch.remove_hooks(|_, _| true, &mut commands);
    dispatch.pending_moves.clear();
}

#[on_command(SetSceneViewObjectPosition)]
fn on_set_scene_view_object_position(
    trigger: On<SetSceneViewObjectPosition>,
    views: Query<&SceneViewObject, With<view_objects::PreviewOf>>,
    backed: Res<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    entities: Res<lunco_api::registry::ApiEntityRegistry>,
    q_prim: Query<&lunco_usd_bevy_scene::UsdPrimPath>,
    mut spatial: ParamSet<(
        (
            lunco_physics::SimulationPoseQuery,
            Query<Option<&CellCoord>>,
        ),
        Query<&mut Transform>,
    )>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let command = trigger.event();
    let doc = DocumentId::new(command.doc_id);
    if doc.is_unassigned() {
        return Err("preview transform requires an assigned USD document".to_string());
    }
    let entity_id = lunco_core::GlobalEntityId::from_raw(command.entity_id);
    let entity = entities
        .resolve(&entity_id)
        .ok_or_else(|| "preview transform target is not live".to_string())?;
    let view = views
        .get(entity)
        .map_err(|_| "Position target must be a scene mesh preview")?;
    let prim = q_prim
        .get(view.owner)
        .map_err(|_| "Scene view owner is no longer live")?;
    if lunco_usd_bevy_twin::scene_document_for(&backed, prim.stage_handle.id()) != Some(doc) {
        return Err("Presentation target belongs to another document".into());
    }
    let position = DVec3::from_array(command.translation);
    if !position.is_finite() {
        return Err("preview transform position must be finite".to_string());
    }

    // Preview geometry is a render-only entity. Convert from the stable active
    // frame through its real parent hierarchy, using BigSpace's canonical cell
    // split before narrowing into Bevy's local render transform.
    let (old_cell, new_cell, local_translation) = {
        let (poses, cells) = spatial.p0();
        let old_cell = cells
            .get(entity)
            .map_err(|_| "preview transform target is no longer live".to_string())?;
        let (new_cell, local_translation, _) = poses
            .child_storage(
                entity,
                lunco_spatial::coords::GridPos(position),
                lunco_spatial::coords::GridRot(bevy::math::DQuat::IDENTITY),
            )
            .ok_or_else(|| {
                "preview transform target is disconnected from the active frame".to_string()
            })?;
        (old_cell.copied(), new_cell, local_translation)
    };
    {
        let mut transforms = spatial.p1();
        let mut transform = transforms
            .get_mut(entity)
            .map_err(|_| "preview transform target has no mutable transform".to_string())?;
        if transform.translation != local_translation {
            transform.translation = local_translation;
        }
    }
    match (new_cell, old_cell) {
        (Some(cell), previous) if previous != Some(cell) => {
            commands.entity(entity).try_insert(cell);
        }
        (None, Some(_)) => {
            commands.entity(entity).try_remove::<CellCoord>();
        }
        _ => {}
    }
    Ok(Ack::new(OpId::new()))
}

/// Whether a transient curve is a ground annotation or spatial geometry.
#[derive(
    Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub enum UsdCurveViewProjection {
    /// Project onto declared terrain, with the existing 3D fallback in flat scenes.
    #[default]
    Surface,
    /// Keep curve-local control points in space, retaining the authored material and pose.
    Spatial,
}

/// Coalesced geometry update for a projected USD curve or keyed scene view.
/// Spatial geometry is not projected onto terrain and does not move its anchor.
/// No USD layer, document generation or physical geometry is changed.
#[Command(default, window)]
pub struct UpdateUsdCurveView {
    /// Mounted document owning the curve and anchor.
    pub doc_id: u64,
    /// Anchor identity. A keyed curve uses its own entity here.
    pub root_entity_id: u64,
    /// Stable identity of the curve geometry.
    pub curve_entity_id: u64,
    /// Ordered centerline points in the route parent's local USD coordinates.
    pub points: Vec<[f64; 3]>,
    /// Spatial points are curve-local; surface points retain route-parent coordinates.
    pub projection: UsdCurveViewProjection,
    /// Optional per-point ribbon normals. An empty array selects local Y.
    pub normals: Vec<[f64; 3]>,
    /// Full ribbon width in metres.
    pub width_m: f64,
}

/// Read the latest requested USD curve-view result, including terrain-image publication.
///
/// The result is presentation state: it does not read or mutate a USD layer.
/// Callers use the revision fields to distinguish a committed mesh or hidden
/// no-geometry state from an older mesh still displayed during preparation.
pub struct InspectUsdCurveViewProvider;

impl ApiQueryProvider for InspectUsdCurveViewProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "InspectUsdCurveView"
    }

    fn schema(&self) -> ApiQuerySchema {
        ApiQuerySchema {
            name: self.name().to_owned(),
            description: Some(
                "Inspect the latest Bevy presentation result for one document-backed USD curve view."
                    .to_owned(),
            ),
            parameters: Some(vec![
                ApiQueryParameterSchema {
                    name: "doc_id".to_owned(),
                    type_name: "u64".to_owned(),
                    required: true,
                    description: "Owning USD document identity.".to_owned(),
                    allowed_values: None,
                },
                ApiQueryParameterSchema {
                    name: "entity_id".to_owned(),
                    type_name: "u64".to_owned(),
                    required: true,
                    description: "Stable API identity of the presented curve.".to_owned(),
                    allowed_values: None,
                },
            ]),
            exactly_one_of: Vec::new(),
            response: Some(
                "{ doc_id, entity_id, path, view_key, width_m, state, requested_revision, completed_revision, applied_revision, local_visibility, result_segment_count, projection, requested_surface_rgb, surface_binding_count, displayed_surface_binding_count, surface_texture, index_updated_segments, index_touched_nodes, index_patch_bytes, index_full_uploads, uploaded_patch_bytes, uploaded_patch_batches, index_upload_sequence, uploaded_patch_sequence, error }"
                    .to_owned(),
            ),
        }
    }

    fn simulation_read_scope(&self, _params: &ApiValue) -> SimulationQueryReadScope {
        SimulationQueryReadScope::ScenarioDeclared
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(raw_doc) = api_param_u64(params, "doc_id") else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "InspectUsdCurveView requires a numeric `doc_id`",
            ));
        };
        let Some(raw_entity) = api_param_u64(params, "entity_id") else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "InspectUsdCurveView requires a numeric `entity_id`",
            ));
        };
        let entity_id = lunco_core::GlobalEntityId::from_raw(raw_entity);
        let Some(entity) = world
            .get_resource::<lunco_api::registry::ApiEntityRegistry>()
            .and_then(|registry| registry.resolve(&entity_id))
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("InspectUsdCurveView entity {raw_entity} is not live"),
            ));
        };
        let owner = world
            .get::<SceneViewObject>(entity)
            .map_or(entity, |view| view.owner);
        let Some(prim) = world.get::<lunco_usd_bevy_scene::UsdPrimPath>(owner) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "InspectUsdCurveView target has no mounted USD owner",
            ));
        };
        if world.get::<UsdCurveMesh>(entity).is_none() {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "InspectUsdCurveView target is not a projected USD curve mesh",
            ));
        }
        let Some(backed) = world.get_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "InspectUsdCurveView document ownership is unavailable",
            ));
        };
        let target_doc = lunco_usd_bevy_twin::scene_document_for(backed, prim.stage_handle.id())
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::EntityNotFound,
                    "InspectUsdCurveView target has no document-backed scene",
                )
            })?;
        if target_doc.raw() != raw_doc {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "InspectUsdCurveView target belongs to another USD document",
            ));
        }
        let status = world
            .get_resource::<PendingUsdCurveViews>()
            .and_then(|views| views.status.get(&entity))
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::EntityNotFound,
                    "InspectUsdCurveView has no build result for this curve",
                )
            })?;
        let displayed_publication =
            world
                .get::<SurfaceCurveAnnotation>(entity)
                .and_then(|annotation| {
                    world
                        .get_resource::<SurfaceAnnotationImages>()
                        .and_then(|images| images.published.get(&annotation.terrain))
                });
        let publication = displayed_publication.filter(|published| {
            published
                .sources
                .contains(&(entity, status.requested_revision))
        });
        let surface_pending =
            world.get::<SurfaceCurveAnnotation>(entity).is_some() && publication.is_none();
        let error = status
            .error
            .as_ref()
            .or_else(|| publication.and_then(|p| p.error.as_ref()));
        let state = if status.completed_revision != status.requested_revision || surface_pending {
            "pending"
        } else if error.is_some() {
            "failed"
        } else {
            "ready"
        };
        let applied_revision = if state == "ready" {
            status.requested_revision
        } else {
            0
        };
        let visibility = match world.get::<Visibility>(entity) {
            Some(Visibility::Hidden) => "hidden",
            Some(Visibility::Visible) => "visible",
            Some(Visibility::Inherited) => "inherited",
            None => {
                return Err(ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    "InspectUsdCurveView target has no visibility state",
                ));
            }
        };
        let annotation = world.get::<SurfaceCurveAnnotation>(entity);
        let displayed_surface_binding_count = if let (Some(annotation), Some(image)) = (
            annotation,
            displayed_publication.and_then(|p| p.image.as_ref()),
        ) {
            world
                .iter_entities()
                .filter(|candidate| {
                    let owner = candidate
                        .get::<lunco_terrain_surface::LodTileOf>()
                        .map(|tile| tile.0);
                    (candidate.id() == annotation.terrain || owner == Some(annotation.terrain))
                        && candidate
                            .get::<lunco_materials::ShaderLook>()
                            .is_some_and(|look| {
                                look.textures
                                    .get(&lunco_materials::TextureLayer::SurfaceAnnotations)
                                    .and_then(lunco_materials::ShaderTexture::image)
                                    == Some(image)
                            })
                })
                .count()
        } else {
            0
        };
        let surface_binding_count = if publication.and_then(|p| p.image.as_ref()).is_some() {
            displayed_surface_binding_count
        } else {
            0
        };
        let uploaded = displayed_publication
            .and_then(|p| p.image.as_ref())
            .and_then(|image| {
                world
                    .get_resource::<lunco_render::data_texture::DataTextureUpdates>()
                    .and_then(|updates| updates.uploaded.get(&image.id()))
            });
        Ok(Some(api_value!({
            "doc_id": raw_doc,
            "entity_id": raw_entity,
            "path": prim.path.clone(),
            "view_key": world.get::<SceneViewObject>(entity).map(|view|view.key.clone()),
            "width_m": world.get_resource::<PendingUsdCurveViews>().and_then(|views|views.sources.get(&entity)).map(|source|source.width_m),
            "state": state,
            "requested_revision": status.requested_revision,
            "completed_revision": status.completed_revision,
            "applied_revision": applied_revision,
            "local_visibility": visibility,
            "result_segment_count": status.segment_count as u64,
            "projection": if annotation.is_some() { "terrain_surface" }
                else if world.get_resource::<PendingUsdCurveViews>()
                    .and_then(|views| views.sources.get(&entity))
                    .is_some_and(|source| source.projection == UsdCurveViewProjection::Spatial) { "spatial_curve" }
                else { "authored_curve" },
            "requested_surface_rgb": world.get_resource::<PendingUsdCurveViews>()
                .and_then(|views| views.sources.get(&entity))
                .filter(|source| source.projection == UsdCurveViewProjection::Surface)
                .map(|source| [source.color.red, source.color.green, source.color.blue]),
            "surface_binding_count": surface_binding_count as u64,
            "displayed_surface_binding_count": displayed_surface_binding_count as u64,
            "surface_texture": displayed_publication.and_then(|p| p.image.as_ref()).map(|image| format!("{:?}", image.id())),
            "index_updated_segments": displayed_publication.and_then(|p|p.source_work.get(&entity)).map(|w|w.updated_segments),
            "index_touched_nodes": displayed_publication.and_then(|p|p.source_work.get(&entity)).map(|w|w.touched_nodes),
            "index_patch_bytes": displayed_publication.and_then(|p|p.source_work.get(&entity)).map(|w|w.patch_bytes),
            "index_full_uploads": displayed_publication.map(|p|p.work.full_uploads),
            "uploaded_patch_bytes": uploaded.map(|s|s.last_patch_bytes),
            "uploaded_patch_batches": uploaded.map(|s|s.batches),
            "index_upload_sequence": displayed_publication.and_then(|p|p.source_work.get(&entity)).map(|w|w.upload_sequence),
            "uploaded_patch_sequence": uploaded.map(|s|s.sequence),
            "error": error.cloned().unwrap_or_default(),
        })))
    }
}

#[on_command(UpdateUsdCurveView)]
fn on_update_usd_curve_view(
    trigger: On<UpdateUsdCurveView>,
    backed: Res<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    entities: Res<lunco_api::registry::ApiEntityRegistry>,
    q_root: Query<&lunco_usd_bevy_scene::UsdPrimPath>,
    views: Query<&SceneViewObject>,
    q_look: Query<(&lunco_render::PbrLook, Option<&lunco_render::PbrViewColor>)>,
    q_parents: Query<&ChildOf>,
    mut q_curve: Query<(&Mesh3d, &mut Visibility), With<UsdCurveMesh>>,
    mut pending: ResMut<PendingUsdCurveViews>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let command = trigger.event();
    let doc = DocumentId::new(command.doc_id);
    if doc.is_unassigned() {
        return Err("curve view update requires an assigned USD document".to_string());
    }
    if command.points.len() > 4096 {
        return Err("curve view update accepts at most 4096 centerline points".to_string());
    }
    if !command.width_m.is_finite() || command.width_m <= 0.0 {
        return Err("curve view width must be finite and positive".to_string());
    }
    if command
        .points
        .iter()
        .flatten()
        .any(|coordinate| !coordinate.is_finite())
    {
        return Err("curve view centerline contains a non-finite coordinate".to_string());
    }
    if !command.normals.is_empty()
        && (command.projection != UsdCurveViewProjection::Spatial
            || command.normals.len() != command.points.len()
            || command.normals.iter().any(|n| {
                let n = DVec3::from_array(*n);
                !n.is_finite() || n.length_squared() <= f64::EPSILON
            }))
    {
        return Err("spatial curve normals must be finite, nonzero and match its points".into());
    }

    let root = entities
        .resolve(&lunco_core::GlobalEntityId::from_raw(
            command.root_entity_id,
        ))
        .ok_or_else(|| "curve view anchor is not live".to_string())?;
    let curve = entities
        .resolve(&lunco_core::GlobalEntityId::from_raw(
            command.curve_entity_id,
        ))
        .ok_or_else(|| "curve view geometry is not live".to_string())?;
    let (_, mut visibility) = q_curve
        .get_mut(curve)
        .map_err(|_| "Curve view target has no curve mesh")?;
    let parent = q_parents
        .get(root)
        .map_err(|_| "Curve anchor has no parent")?
        .parent();
    let parent_prim = q_root
        .get(parent)
        .map_err(|_| "Curve owner is not a USD prim")?;
    let stage_id = parent_prim.stage_handle.id();
    if let Ok(view) = views.get(curve) {
        if curve != root || view.owner != parent {
            return Err("Runtime curve must use its own anchor and mounted owner".into());
        }
    } else {
        let root_prim = q_root
            .get(root)
            .map_err(|_| "Curve anchor is not a USD prim")?;
        let curve_prim = q_root
            .get(curve)
            .map_err(|_| "Curve geometry is not a USD prim")?;
        if root_prim.stage_handle.id() != stage_id
            || curve_prim.stage_handle.id() != stage_id
            || !curve_prim.path.starts_with(&(root_prim.path.clone() + "/"))
            || root_prim.path.rsplit_once('/').map(|(p, _)| p) != Some(parent_prim.path.as_str())
        {
            return Err("Curve geometry and anchor must belong to the requested USD owner".into());
        }
    }
    if lunco_usd_bevy_twin::scene_document_for(&backed, stage_id) != Some(doc) {
        return Err("Curve view belongs to another document".into());
    }
    // Spatial meshes retain either their authored shader or PBR material.
    // Only terrain annotations need a PBR colour to publish into the ground.
    let color = if command.projection == UsdCurveViewProjection::Spatial {
        LinearRgba::WHITE
    } else {
        let (look, view) = q_look
            .get(curve)
            .map_err(|_| "curve view material is not projected".to_string())?;
        let look = look.with_view_color(view);
        LinearRgba::new(
            look.base_color.red + look.emissive.red,
            look.base_color.green + look.emissive.green,
            look.base_color.blue + look.emissive.blue,
            look.base_color.alpha,
        )
    };
    if command.points.len() >= 2
        && pending.sources.len() >= MAX_PENDING_CURVE_VIEW_REQUESTS
        && !pending.sources.contains_key(&curve)
    {
        return Err("curve view source budget exceeded".into());
    }
    if command.points.len() >= 2
        && pending.requests.len() + pending.tasks.len() >= MAX_PENDING_CURVE_VIEW_REQUESTS
        && !pending.requests.contains_key(&curve)
        && !pending.tasks.contains_key(&curve)
    {
        return Err("curve view preparation queue is full".to_string());
    }
    let revision = pending
        .next_revision
        .checked_add(1)
        .ok_or_else(|| "curve view operation revision is exhausted".to_string())?;
    pending.next_revision = revision;
    pending.latest_revision.insert(curve, revision);
    let completed_revision = pending
        .status
        .get(&curve)
        .map_or(0, |status| status.completed_revision);
    let segment_count = pending
        .status
        .get(&curve)
        .map_or(0, |status| status.segment_count);
    pending.status.insert(
        curve,
        UsdCurveViewStatus {
            requested_revision: revision,
            completed_revision,
            segment_count,
            error: None,
        },
    );
    if command.points.len() < 2 {
        *visibility = Visibility::Hidden;
        pending.requests.remove(&curve);
        pending.sources.remove(&curve);
        pending.latest_revision.remove(&curve);
        pending.status.insert(
            curve,
            UsdCurveViewStatus {
                requested_revision: revision,
                completed_revision: revision,
                segment_count: 0,
                error: None,
            },
        );
        commands
            .entity(curve)
            .try_remove::<SurfaceCurveAnnotation>();
        commands.entity(curve).try_insert(TransientUsdCurveView);
        return Ok(Ack::new(OpId::new()));
    }
    pending.requests.insert(
        curve,
        UsdCurveViewRequest {
            revision,
            root,
            curve,
            parent,
            stage_id,
            points: command.points.clone(),
            normals: command.normals.clone(),
            projection: command.projection,
            width_m: command.width_m,
            color,
        },
    );
    if let Some(request) = pending.requests.get(&curve).cloned() {
        pending.sources.insert(curve, request);
    }
    // Registered curve sources own subsequent geometry updates.
    commands.entity(curve).try_insert(TransientUsdCurveView);
    Ok(Ack::new(OpId::new()))
}

/// Start coalesced route-curve builds from the latest immutable request. Only
/// two builds run at once; repeated edits to one curve replace its pending
/// request and stale worker completions are discarded by revision.
pub(crate) fn prepare_pending_usd_curve_views(
    mut pending: ResMut<PendingUsdCurveViews>,
    surface: GridSurfaceQuery,
    active_frame: Option<Res<ActivePhysicsFrame>>,
    mut removed_curves: RemovedComponents<UsdCurveMesh>,
    declared_terrains: Query<Entity, With<lunco_terrain_surface::DemTerrainSurface>>,
    added_terrains: Query<(), Added<lunco_terrain_surface::DemTerrainSurface>>,
    mut removed_terrains: RemovedComponents<lunco_terrain_surface::DemTerrainSurface>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform)>,
    q_root: Query<&lunco_usd_bevy_scene::UsdPrimPath>,
    annotations: Query<&SurfaceCurveAnnotation>,
    mut q_curve: Query<(&Mesh3d, &mut Visibility), With<UsdCurveMesh>>,
) {
    for entity in removed_curves.read() {
        pending.sources.remove(&entity);
        pending.requests.remove(&entity);
        pending.latest_revision.remove(&entity);
        pending.status.remove(&entity);
    }
    let terrain_removed = removed_terrains.read().count() > 0;
    let terrain_owners_changed = !added_terrains.is_empty() || terrain_removed;
    if terrain_owners_changed {
        pending.terrain_owners = declared_terrains.iter().collect();
        pending.terrain_owners.sort();
        let sources: Vec<_> = pending
            .sources
            .values()
            .filter(|source| {
                source.projection == UsdCurveViewProjection::Surface
                    && q_spatial.contains(source.root)
                    && q_curve.contains(source.curve)
            })
            .cloned()
            .collect();
        for mut source in sources {
            pending.next_revision += 1;
            source.revision = pending.next_revision;
            pending
                .latest_revision
                .insert(source.curve, source.revision);
            if let Some(status) = pending.status.get_mut(&source.curve) {
                status.requested_revision = source.revision;
                status.error = None;
            }
            pending.sources.insert(source.curve, source.clone());
            pending.requests.insert(source.curve, source);
        }
        pending
            .sources
            .retain(|_, source| q_spatial.contains(source.root) && q_curve.contains(source.curve));
    }
    if pending.tasks.len() >= MAX_ACTIVE_CURVE_VIEW_BUILDS || pending.requests.is_empty() {
        return;
    }
    let has_surface_curve = pending.requests.values().any(|request| {
        request.projection == UsdCurveViewProjection::Surface && request.points.len() >= 2
    });
    let terrain = if !pending.terrain_owners.is_empty() && has_surface_curve {
        surface.snapshot()
    } else {
        None
    };
    let frame = active_frame.as_deref().map(|frame| frame.0);
    let mut entities: Vec<_> = pending.requests.keys().copied().collect();
    entities.sort_unstable_by_key(|entity| entity.to_bits());
    for entity in entities {
        if pending.tasks.len() >= MAX_ACTIVE_CURVE_VIEW_BUILDS {
            break;
        }
        if pending
            .requests
            .get(&entity)
            .is_some_and(|request| request.projection == UsdCurveViewProjection::Surface)
            && !pending.terrain_owners.is_empty()
            && !surface.has_terrain()
        {
            continue;
        }
        // Keep each target's latest request queued behind its active build.
        // Dropping a Bevy task detaches its worker; replacing it here would
        // make rapid pointer updates exceed the explicit concurrency bound.
        if pending.tasks.contains_key(&entity) {
            continue;
        }
        let Some(queued) = pending.requests.get(&entity) else {
            continue;
        };
        let needs_surface = queued.projection == UsdCurveViewProjection::Surface
            && queued.points.len() >= 2
            && !pending.terrain_owners.is_empty();
        if needs_surface && terrain.is_none() {
            continue;
        }
        let Some(request) = pending.requests.remove(&entity) else {
            continue;
        };
        let Ok((_, mut visibility)) = q_curve.get_mut(entity) else {
            pending.latest_revision.remove(&entity);
            pending.status.remove(&entity);
            continue;
        };
        let Ok(parent) = q_root.get(request.parent) else {
            pending.latest_revision.remove(&entity);
            *visibility = Visibility::Hidden;
            complete_curve_view_status(
                &mut pending,
                entity,
                request.revision,
                0,
                Some("curve view anchor is no longer live".to_owned()),
            );
            warn!("[usd-curve-view] queued anchor is no longer live");
            continue;
        };
        if parent.stage_handle.id() != request.stage_id
            || !q_spatial.contains(request.root)
            || request.curve != entity
        {
            pending.latest_revision.remove(&entity);
            *visibility = Visibility::Hidden;
            complete_curve_view_status(
                &mut pending,
                entity,
                request.revision,
                0,
                Some("queued curve view target changed before preparation".to_owned()),
            );
            warn!("[usd-curve-view] queued target changed before mesh preparation");
            continue;
        }
        let Some(frame) = frame else {
            pending.requests.insert(entity, request);
            warn!("[usd-curve-view] no active physics frame is available for route geometry");
            continue;
        };
        let Some((parent_position, parent_rotation)) = lunco_spatial::coords::pose_in_grid(
            request.parent,
            frame,
            &q_parents,
            &q_grids,
            &q_spatial,
        ) else {
            pending.requests.insert(entity, request);
            warn!("[usd-curve-view] route parent is disconnected from the active physics frame");
            continue;
        };
        let terrain = terrain.clone();
        let previous = annotations
            .get(entity)
            .map(SurfaceCurveAnnotation::snapshot_for_edit)
            .ok();
        let task_request = request;
        let task = AsyncComputeTaskPool::get().spawn(async move {
            let result = prepare_usd_curve_view_product(
                &task_request,
                terrain.as_ref(),
                parent_position,
                parent_rotation,
            )
            .map(|product| {
                product.map(|product| match product {
                    CurveViewProduct::Surface(annotation) => {
                        if let Some(mut previous) = previous
                            && previous.terrain == annotation.terrain
                        {
                            previous.replace_snapshot(annotation);
                            CurveViewProduct::Surface(previous)
                        } else {
                            CurveViewProduct::Surface(annotation)
                        }
                    }
                    product => product,
                })
            });
            UsdCurveViewBuild {
                parent: task_request.parent,
                revision: task_request.revision,
                root: task_request.root,
                curve: task_request.curve,
                stage_id: task_request.stage_id,
                result,
            }
        });
        pending.tasks.insert(entity, task);
    }
}

/// Commit only the newest current result to the existing renderer entity. This
/// presentation update does not touch USD documents, stage revisions, or the
/// structural scene projector.
pub(crate) fn poll_pending_usd_curve_views(
    mut pending: ResMut<PendingUsdCurveViews>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut commands: Commands,
    owners: Query<&lunco_usd_bevy_scene::UsdPrimPath>,
    mut q_root: Query<&mut Transform>,
    mut q_curve: Query<(&Mesh3d, &mut Visibility), With<UsdCurveMesh>>,
) {
    let mut completed = Vec::new();
    for (&entity, task) in &mut pending.tasks {
        if let Some(result) = future::block_on(future::poll_once(task)) {
            completed.push((entity, result));
        }
    }
    for (entity, result) in completed {
        pending.tasks.remove(&entity);
        if pending.latest_revision.get(&entity) != Some(&result.revision) {
            continue;
        }
        let Ok((mesh_handle, mut visibility)) = q_curve.get_mut(result.curve) else {
            pending.latest_revision.remove(&entity);
            continue;
        };
        let Ok(mut root_transform) = q_root.get_mut(result.root) else {
            pending.latest_revision.remove(&entity);
            *visibility = Visibility::Hidden;
            complete_curve_view_status(
                &mut pending,
                entity,
                result.revision,
                0,
                Some("curve view anchor is no longer live".to_owned()),
            );
            warn!("[usd-curve-view] completed anchor is no longer live");
            continue;
        };
        if !owners
            .get(result.parent)
            .is_ok_and(|prim| prim.stage_handle.id() == result.stage_id)
        {
            pending.latest_revision.remove(&entity);
            *visibility = Visibility::Hidden;
            complete_curve_view_status(
                &mut pending,
                entity,
                result.revision,
                0,
                Some("completed target belongs to a replaced stage".to_owned()),
            );
            warn!("[usd-curve-view] completed target belongs to a replaced stage");
            continue;
        }
        let revision = result.revision;
        let build_result = match result.result {
            Ok(result) => result,
            Err(error) => {
                pending.latest_revision.remove(&entity);
                *visibility = Visibility::Hidden;
                complete_curve_view_status(&mut pending, entity, revision, 0, Some(error.clone()));
                commands
                    .entity(entity)
                    .try_remove::<SurfaceCurveAnnotation>();
                warn!("[usd-curve-view] preparation failed: {error}");
                continue;
            }
        };
        match build_result {
            Some(CurveViewProduct::Surface(annotation)) => {
                let count = annotation.len();
                *visibility = Visibility::Hidden;
                commands.queue(move |world: &mut World| {
                    if let Some(mut current) = world.get_mut::<SurfaceCurveAnnotation>(entity)
                        && current.terrain == annotation.terrain
                    {
                        current.commit_snapshot_edit(annotation);
                    } else if let Ok(mut target) = world.get_entity_mut(entity) {
                        target.insert(annotation);
                    }
                });
                complete_curve_view_status(&mut pending, entity, revision, count, None);
            }
            Some(CurveViewProduct::Authored(mesh, anchor, count)) => {
                if anchor.is_some_and(|anchor| !anchor.as_vec3().is_finite()) {
                    *visibility = Visibility::Hidden;
                    complete_curve_view_status(
                        &mut pending,
                        entity,
                        revision,
                        0,
                        Some("computed anchor exceeds render-space range".into()),
                    );
                    continue;
                }
                if let Err(error) = meshes.insert(mesh_handle.id(), mesh) {
                    *visibility = Visibility::Hidden;
                    complete_curve_view_status(
                        &mut pending,
                        entity,
                        revision,
                        0,
                        Some(format!("Curve mesh handle is no longer current: {error}")),
                    );
                    continue;
                }
                if let Some(anchor) = anchor {
                    root_transform.translation = anchor.as_vec3();
                }
                *visibility = Visibility::Inherited;
                commands
                    .entity(entity)
                    .try_remove::<bevy::camera::primitives::Aabb>();
                commands
                    .entity(entity)
                    .try_remove::<SurfaceCurveAnnotation>();
                complete_curve_view_status(&mut pending, entity, revision, count, None);
            }
            None => {
                *visibility = Visibility::Hidden;
                commands
                    .entity(entity)
                    .try_remove::<SurfaceCurveAnnotation>();
                complete_curve_view_status(&mut pending, entity, revision, 0, None);
            }
        }
        if !pending.requests.contains_key(&entity) {
            pending.latest_revision.remove(&entity);
        }
    }
}

fn complete_curve_view_status(
    pending: &mut PendingUsdCurveViews,
    entity: Entity,
    revision: u64,
    segment_count: usize,
    error: Option<String>,
) {
    let Some(status) = pending.status.get_mut(&entity) else {
        return;
    };
    if status.requested_revision != revision {
        return;
    }
    status.completed_revision = revision;
    status.segment_count = segment_count;
    status.error = error;
}

fn prepare_usd_curve_view_product(
    request: &UsdCurveViewRequest,
    terrain: Option<&TerrainSurfaceSnapshot>,
    parent_position: DVec3,
    parent_rotation: bevy::math::DQuat,
) -> Result<Option<CurveViewProduct>, String> {
    if request.points.len() < 2 {
        return Ok(None);
    }
    let local: Vec<_> = request
        .points
        .iter()
        .map(|point| DVec3::from_array(*point))
        .collect();
    if let Some(terrain) = terrain.filter(|_| request.projection == UsdCurveViewProjection::Surface)
    {
        let world: Vec<_> = local
            .iter()
            .map(|point| parent_position + parent_rotation * *point)
            .collect();
        let (owner, points) = terrain.project_curve(&world, request.width_m)?;
        return Ok(Some(CurveViewProduct::Surface(
            SurfaceCurveAnnotation::snapshot(
                owner,
                request.revision,
                points.windows(2).map(|pair| [pair[0], pair[1]]).collect(),
                request.width_m,
                request.color,
            ),
        )));
    }
    let anchor = if request.projection == UsdCurveViewProjection::Spatial {
        DVec3::ZERO
    } else {
        local[0]
    };
    let points: Vec<_> = local
        .iter()
        .enumerate()
        .map(|(index, point)| RibbonPoint {
            position: *point,
            normal: request
                .normals
                .get(index)
                .map_or(DVec3::Y, |normal| DVec3::from_array(*normal).normalize()),
        })
        .collect();
    let half_width = (request.width_m * 0.5) as f32;
    if !half_width.is_finite() || half_width <= 0.0 {
        return Err("curve width exceeds render-space range".into());
    }
    let mesh = build_ribbon_mesh(&points, anchor, &[half_width], 0.0, false)
        .ok_or_else(|| "curve cannot form a finite authored mesh".to_string())?;
    Ok(Some(CurveViewProduct::Authored(
        mesh,
        if request.projection == UsdCurveViewProjection::Spatial {
            None
        } else {
            Some(anchor)
        },
        points.len() - 1,
    )))
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SceneToolWorld<'w, 's> {
    q_hook_bindings: Query<'w, 's, &'static ToolHookBinding>,
    possession: lunco_avatar::PossessionTargetQuery<'w, 's>,
    q_selectable: Query<'w, 's, Entity, With<lunco_core::SelectableRoot>>,
    q_mobility: Query<'w, 's, Entity, With<lunco_core::MobilityRoot>>,
    q_ids: Query<'w, 's, &'static lunco_core::GlobalEntityId>,
    q_prim: Query<'w, 's, &'static lunco_usd_bevy_scene::UsdPrimPath>,
    q_views: Query<'w, 's, &'static SceneViewObject>,
    q_pointer_policy: Query<'w, 's, &'static lunco_interaction_core::ScenePointerPolicy>,
    q_scene_roots: Query<
        'w,
        's,
        &'static lunco_usd_bevy_scene::UsdPrimPath,
        With<lunco_usd_bevy_scene::UsdSceneRoot>,
    >,
    q_parents: Query<'w, 's, &'static ChildOf>,
    selected: Res<'w, SelectedEntities>,
    local_avatar: Res<'w, TheLocalEmbodiment>,
    q_links: Query<'w, 's, &'static ControlLink>,
    q_scene_cameras: Query<
        'w,
        's,
        (&'static Camera, &'static GlobalTransform),
        (With<Camera3d>, With<lunco_render::SceneCamera>),
    >,
    q_lod_tiles: Query<'w, 's, &'static lunco_terrain_surface::stream_viz::LodTileOf>,
    viewport: Res<'w, lunco_viewport_core::SceneViewport>,
    surface: lunco_terrain_surface::GridSurfaceQuery<'w, 's>,
    input_bindings: Res<'w, lunco_input_core::ActiveInputBindings>,
    scene_interaction: Res<'w, lunco_interaction_core::SceneInteractionMode>,
    backed: Res<'w, lunco_usd_bevy_twin::DocBackedTwinScenes>,
    usd_viewport: Option<Res<'w, lunco_usd_viewport_core::UsdViewportState>>,
    coordinates: ActiveFrameCoordinates<'w, 's>,
    q_annotations: Query<'w, 's, (Entity, &'static SurfaceCurveAnnotation)>,
    annotation_images: Option<Res<'w, SurfaceAnnotationImages>>,
}

/// Disarm the armed script tool on Cancel (Esc), like every other cursor mode.
///
/// Arming is done by the palette (a click writes the tool name); this only
/// handles the keyboard exit, so that every mode backs out on the same key —
/// which is the whole point of `CancelIntent` being a shared intent rather than
/// a `KeyCode::Escape` test per tool.
pub fn disarm_script_tool_on_cancel(
    mut armed: ResMut<lunco_interaction_core::ArmedScriptTool>,
    cancel: lunco_control_core::CancelIntent,
) {
    if armed.armed() && cancel.just_pressed() {
        armed.0 = None;
    }
}

/// Forget an armed tool that is no longer registered.
///
/// Tool libraries are hot-replaceable (`RegisterToolLibrary`, and the Twin scan
/// on open), so the armed name can outlive the tool it names. Without this the
/// palette would show nothing armed while clicks still went to a dead namespace
/// and failed one snippet at a time.
pub fn forget_missing_script_tool(
    mut armed: ResMut<lunco_interaction_core::ArmedScriptTool>,
    tools: Res<lunco_tools::ToolRegistry>,
) {
    let Some(name) = armed.0.clone() else { return };
    if !tools.has_function(&name, lunco_tools::UI_CLICK_FN) {
        warn!("[script-tool] '{name}' is no longer registered — disarming");
        armed.0 = None;
    }
}

/// Scene click while a script tool is armed: hand a generic, structured context
/// to the tool's `on_click`. Target resolution is semantic where possible, but
/// an empty-space/terrain click is still a valid context for tools that operate
/// on positions rather than entities.
pub(crate) fn on_scene_click_script_tool(
    mut click: On<PointerClick>,
    armed: Res<lunco_interaction_core::ArmedScriptTool>,
    keys: Res<ButtonInput<KeyCode>>,
    egui_focus: Res<lunco_control_core::EguiFocus>,
    world: SceneToolWorld,
    mut commands: Commands,
) {
    let Some(tool) = armed.0.clone() else { return };
    // Shared egui-vs-scene guard, as used by selection and placement: a click on
    // panel chrome is not a click on the world.
    if egui_focus.wants_pointer {
        return;
    }
    // `PointerClick` bubbles leaf→parent→…→window. We resolve the target
    // ourselves, so stop the bubble here (this runs target-first, i.e. at the
    // picked leaf) rather than firing the tool once per ancestor.
    click.propagate(false);

    let context = scene_tool_context(
        &click,
        &keys,
        &world.q_selectable,
        &world.q_mobility,
        &world.q_ids,
        &world.q_prim,
        &world.q_views,
        &world.q_pointer_policy,
        &world.q_scene_roots,
        &world.q_parents,
        &world.selected,
        &world.local_avatar,
        &world.q_links,
        &world.backed,
        &world.coordinates,
        &world.input_bindings,
        &world.scene_interaction,
        &world.q_scene_cameras,
        &world.q_lod_tiles,
        &world.viewport,
        &world.surface,
        &world.q_annotations,
        world.annotation_images.as_deref(),
        world.usd_viewport.as_deref(),
    );
    commands.trigger(lunco_scripting_rhai_runtime::commands::RunRhaiTool {
        tool,
        args: context,
    });
}

/// Build the shared typed pointer context for every scene-tool gesture. The
/// editor resolves identity and document ownership; the Rhai handler owns the
/// meaning of the gesture.
#[allow(clippy::too_many_arguments)]
fn scene_tool_context(
    click: &PointerClick,
    keys: &ButtonInput<KeyCode>,
    q_selectable: &Query<Entity, With<lunco_core::SelectableRoot>>,
    q_mobility: &Query<Entity, With<lunco_core::MobilityRoot>>,
    q_ids: &Query<&lunco_core::GlobalEntityId>,
    q_prim: &Query<&lunco_usd_bevy_scene::UsdPrimPath>,
    q_views: &Query<&SceneViewObject>,
    q_pointer_policy: &Query<&lunco_interaction_core::ScenePointerPolicy>,
    q_scene_roots: &Query<
        &lunco_usd_bevy_scene::UsdPrimPath,
        With<lunco_usd_bevy_scene::UsdSceneRoot>,
    >,
    q_parents: &Query<&ChildOf>,
    selected: &SelectedEntities,
    local_avatar: &TheLocalEmbodiment,
    q_links: &Query<&ControlLink>,
    backed: &lunco_usd_bevy_twin::DocBackedTwinScenes,
    coordinates: &ActiveFrameCoordinates<'_, '_>,
    input_bindings: &InputBindingsSettings,
    scene_interaction: &lunco_interaction_core::SceneInteractionMode,
    q_scene_cameras: &Query<
        (&Camera, &GlobalTransform),
        (With<Camera3d>, With<lunco_render::SceneCamera>),
    >,
    q_lod_tiles: &Query<&lunco_terrain_surface::stream_viz::LodTileOf>,
    viewport: &lunco_viewport_core::SceneViewport,
    surface: &lunco_terrain_surface::GridSurfaceQuery<'_, '_>,
    annotations: &Query<(Entity, &SurfaceCurveAnnotation)>,
    annotation_images: Option<&SurfaceAnnotationImages>,
    usd_viewport: Option<&lunco_usd_viewport_core::UsdViewportState>,
) -> TelemetryValue {
    let root = crate::selection::find_selectable(click.entity, q_selectable, q_mobility, q_parents);

    let mut prim_paths = Vec::new();
    let mut hit_view = None;
    let mut hit_prim = None;
    let mut hit_id = None;
    let mut hit_identity = None;
    let mut inspector_part = None;
    let mut below_selection_root = true;
    let mut pointer_policy = None;
    let mut ancestor = Some(click.entity);
    for _ in 0..32 {
        let Some(entity) = ancestor else { break };
        below_selection_root &= root != entity;
        if hit_id.is_none() {
            hit_id = q_ids.get(entity).ok();
        }
        if hit_view.is_none() {
            hit_view = q_views.get(entity).ok();
        }
        if pointer_policy.is_none() {
            pointer_policy = q_pointer_policy.get(entity).ok().copied();
        }
        if let Ok(path) = q_prim.get(entity) {
            hit_prim.get_or_insert(path);
            if hit_identity.is_none() {
                hit_identity = q_ids.get(entity).ok().map(|id| (id, path));
            }
            prim_paths.push(TelemetryValue::String(path.path.clone()));
            if below_selection_root && inspector_part.is_none() {
                inspector_part = Some(entity);
            }
        }
        ancestor = q_parents.get(entity).ok().map(|parent| parent.0);
    }

    let target_prim = hit_view
        .and_then(|view| q_prim.get(view.owner).ok())
        .or_else(|| q_prim.get(root).ok())
        .or_else(|| q_prim.get(click.entity).ok());
    let selected_entity = selected.primary();
    let controlled_entity = local_avatar
        .0
        .and_then(|avatar| q_links.get(avatar).ok().map(|link| link.target));
    let context_prim = hit_prim.or_else(|| {
        controlled_entity
            .and_then(|entity| q_prim.get(entity).ok())
            .or_else(|| selected_entity.and_then(|entity| q_prim.get(entity).ok()))
            .or(target_prim)
    });

    let modifiers = tool_map(vec![
        (
            "alt".to_string(),
            TelemetryValue::Bool(keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight])),
        ),
        (
            "shift".to_string(),
            TelemetryValue::Bool(keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight])),
        ),
        (
            "ctrl".to_string(),
            TelemetryValue::Bool(keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight])),
        ),
    ]);
    let button = match click.button {
        PointerButton::Primary => "primary",
        PointerButton::Secondary => "secondary",
        PointerButton::Middle => "middle",
    };
    let pointer_intents = input_bindings.pointer_intents(
        button,
        keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]),
        keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
        keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]),
    );
    let mut context = vec![
        (
            "button".to_string(),
            TelemetryValue::String(button.to_string()),
        ),
        // Consecutive clicks of this button: 2 is a double-click.
        (
            "click_count".to_string(),
            TelemetryValue::U64(u64::from(click.count)),
        ),
        (
            "scene_interaction_mode".to_string(),
            TelemetryValue::String(scene_interaction.as_str().to_string()),
        ),
        (
            "pointer_intents".to_string(),
            TelemetryValue::Array(
                pointer_intents
                    .into_iter()
                    .map(TelemetryValue::String)
                    .collect(),
            ),
        ),
        (
            "screen_position".to_string(),
            TelemetryValue::Array(
                click
                    .pointer
                    .position
                    .to_array()
                    .into_iter()
                    .map(|value| TelemetryValue::F64(value as f64))
                    .collect(),
            ),
        ),
        ("prim_paths".to_string(), TelemetryValue::Array(prim_paths)),
        ("modifiers".to_string(), modifiers),
    ];
    if let Some(view) = hit_view {
        context.push(("view_key".into(), TelemetryValue::String(view.key.clone())));
    }
    if let Some(policy) = pointer_policy {
        context.push((
            "pointer_policy".to_string(),
            tool_map(vec![
                (
                    "left".to_string(),
                    TelemetryValue::String(policy.left.name().to_string()),
                ),
                (
                    "right".to_string(),
                    TelemetryValue::String(policy.right.name().to_string()),
                ),
            ]),
        ));
    }
    if let Some(id) = hit_identity.map(|(id, _)| id).or(hit_id) {
        context.push((
            "hit_entity_id".to_string(),
            TelemetryValue::I64(id.get() as i64),
        ));
    }
    if let Some(part) = inspector_part.and_then(|entity| q_ids.get(entity).ok()) {
        context.push((
            "inspector_part_entity_id".to_string(),
            TelemetryValue::I64(part.get() as i64),
        ));
    }
    if let Ok(id) = q_ids.get(root) {
        context.push((
            "target_entity_id".to_string(),
            TelemetryValue::I64(id.get() as i64),
        ));
    }
    if let Some((_, path)) = hit_identity {
        context.push((
            "hit_path".to_string(),
            TelemetryValue::String(path.path.clone()),
        ));
    }
    if let Some(path) = target_prim {
        context.push((
            "target_path".to_string(),
            TelemetryValue::String(path.path.clone()),
        ));
    }
    if let Some(entity) = selected_entity {
        if let Ok(id) = q_ids.get(entity) {
            context.push((
                "selected_entity_id".to_string(),
                TelemetryValue::I64(id.get() as i64),
            ));
        }
        if let Ok(path) = q_prim.get(entity) {
            context.push((
                "selected_path".to_string(),
                TelemetryValue::String(path.path.clone()),
            ));
        }
    }
    if let Some(entity) = controlled_entity {
        if let Ok(id) = q_ids.get(entity) {
            context.push((
                "controlled_entity_id".to_string(),
                TelemetryValue::I64(id.get() as i64),
            ));
        }
        if let Ok(path) = q_prim.get(entity) {
            context.push((
                "controlled_path".to_string(),
                TelemetryValue::String(path.path.clone()),
            ));
        }
    }
    // The focused USD Editor preview travels with the gesture, so a tool
    // hook can address its selection.
    if let Some(session) = usd_viewport.and_then(|viewport| {
        viewport
            .focused_projected_preview()
            .and_then(|preview| viewport.session(preview))
    }) {
        context.push((
            "editor_preview".to_string(),
            TelemetryValue::U64(session.id().0),
        ));
        context.push((
            "editor_preview_doc".to_string(),
            TelemetryValue::U64(session.doc().raw()),
        ));
    }
    if let Some(path) = context_prim {
        if let Some(doc) = lunco_usd_bevy_twin::scene_document_for(backed, path.stage_handle.id()) {
            if !context.iter().any(|(name, _)| name == "doc_id") {
                context.push(("doc_id".to_string(), TelemetryValue::U64(doc.raw())));
            }
        }
        if let Some(scene_root) = q_scene_roots
            .iter()
            .find(|root| root.stage_handle.id() == path.stage_handle.id())
        {
            context.push((
                "scene_root_path".to_string(),
                TelemetryValue::String(scene_root.path.clone()),
            ));
        }
    }
    let surface_position = pointer_surface_render_position(
        click,
        q_prim,
        q_parents,
        q_lod_tiles,
        q_scene_cameras,
        viewport,
        surface,
    );
    if let Some(surface_position) = surface_position {
        let surface_position = RenderPos(surface_position);
        context.push((
            "surface_render_position".to_string(),
            coordinate_point(surface_position.0, RENDER_FRAME_NAME, "terrain_surface"),
        ));
        if let Some(surface_world_position) = coordinates.render_to_active(surface_position) {
            context.push((
                "surface_world_position".to_string(),
                coordinate_point(
                    surface_world_position.0,
                    ACTIVE_FRAME_NAME,
                    "terrain_surface",
                ),
            ));
        }
    }
    if let Some(position) =
        surface_position.or_else(|| click.hit.position.map(|point| point.as_dvec3()))
    {
        let render_position = RenderPos(position);
        context.push((
            "render_position".to_string(),
            coordinate_point(render_position.0, RENDER_FRAME_NAME, "pointer_hit"),
        ));
        if let Some(world_position) = coordinates.render_to_active(render_position) {
            context.push((
                "world_position".to_string(),
                coordinate_point(world_position.0, ACTIVE_FRAME_NAME, "pointer_hit"),
            ));
        } else {
            context.push((
                "position_error".to_string(),
                TelemetryValue::String("active scene coordinate frame is unavailable".to_string()),
            ));
        }
    }
    // Surface drapes have no independently rendered/picked mesh. Resolve their
    // identity only after the foreground hit was proved to be terrain; a prop
    // or rover in front of the ground must retain the ordinary hit context.
    if let Some(render) = surface_position
        && let Some(point) = coordinates.render_to_active(RenderPos(render))
        && let Some(images) = annotation_images
    {
        let mut hits = Vec::new();
        for (entity, annotation) in annotations {
            let owner = q_views.get(entity).map_or(entity, |view| view.owner);
            let (Ok(id), Ok(prim)) = (q_ids.get(entity), q_prim.get(owner)) else {
                continue;
            };
            if !images.published.get(&annotation.terrain).is_some_and(|p| {
                p.error.is_none()
                    && p.image.is_some()
                    && p.sources.contains(&(entity, annotation.revision))
            }) {
                continue;
            }
            let Some(local) = surface.terrain_local_point(annotation.terrain, point) else {
                continue;
            };
            let distance = annotation.distance(local);
            if distance <= annotation.width_m * 0.5 {
                hits.push((distance, id.get(), entity, prim));
            }
        }
        hits.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        if let Some((_, id, entity, prim)) = hits.first() {
            context.retain(|(key, _)| key != "view_key");
            if let Ok(view) = q_views.get(*entity) {
                context.push(("view_key".into(), TelemetryValue::String(view.key.clone())));
            }
            let replacements = [
                ("hit_entity_id", TelemetryValue::I64(*id as i64)),
                ("target_entity_id", TelemetryValue::I64(*id as i64)),
                ("hit_path", TelemetryValue::String(prim.path.clone())),
                ("target_path", TelemetryValue::String(prim.path.clone())),
                (
                    "prim_paths",
                    TelemetryValue::Array(vec![TelemetryValue::String(prim.path.clone())]),
                ),
            ];
            for (name, value) in replacements {
                context.retain(|(key, _)| key != name);
                context.push((name.into(), value));
            }
            if let Some(doc) =
                lunco_usd_bevy_twin::scene_document_for(backed, prim.stage_handle.id())
            {
                context.retain(|(key, _)| key != "doc_id");
                context.push(("doc_id".into(), TelemetryValue::U64(doc.raw())));
            }
            if let Ok(policy) = q_pointer_policy.get(*entity) {
                context.retain(|(key, _)| key != "pointer_policy");
                context.push((
                    "pointer_policy".into(),
                    tool_map(vec![
                        (
                            "left".into(),
                            TelemetryValue::String(policy.left.name().into()),
                        ),
                        (
                            "right".into(),
                            TelemetryValue::String(policy.right.name().into()),
                        ),
                    ]),
                ));
            }
        }
    }
    tool_map(context)
}

fn inherited_pointer_interaction(
    target: Entity,
    button: PointerButton,
    policies: &Query<&lunco_interaction_core::ScenePointerPolicy>,
    parents: &Query<&ChildOf>,
) -> Option<lunco_interaction_core::PointerInteraction> {
    let mut ancestor = Some(target);
    for _ in 0..32 {
        let entity = ancestor?;
        if let Ok(policy) = policies.get(entity) {
            return Some(crate::ui::scene_context::interaction_for_button(
                *policy, button,
            ));
        }
        ancestor = parents.get(entity).ok().map(|parent| parent.0);
    }
    None
}

/// Resolve the analytic terrain point below a scene pointer in the renderer's
/// floating-origin frame. This is a second, explicitly named coordinate fact:
/// the ordinary mesh hit may be local to a streamed tile, while this value is
/// suitable for terrain-aware authored tools.
fn pointer_surface_render_position(
    click: &PointerClick,
    q_prim: &Query<&lunco_usd_bevy_scene::UsdPrimPath>,
    q_parents: &Query<&ChildOf>,
    q_lod_tiles: &Query<&lunco_terrain_surface::stream_viz::LodTileOf>,
    q_scene_cameras: &Query<
        (&Camera, &GlobalTransform),
        (With<Camera3d>, With<lunco_render::SceneCamera>),
    >,
    viewport: &lunco_viewport_core::SceneViewport,
    surface: &lunco_terrain_surface::GridSurfaceQuery<'_, '_>,
) -> Option<bevy::math::DVec3> {
    let camera_entity = viewport.exposed_camera()?;
    if let Some(terrain_hit) = click.hit.extra_as::<lunco_terrain_surface::SurfaceHit>() {
        return surface.to_render(terrain_hit.point).map(|point| point.0);
    }
    let hit_has_authored_prim = std::iter::successors(Some(click.entity), |entity| {
        q_parents.get(*entity).ok().map(|parent| parent.0)
    })
    .any(|entity| q_prim.get(entity).is_ok());
    let hit_has_terrain_tile = std::iter::successors(Some(click.entity), |entity| {
        q_parents.get(*entity).ok().map(|parent| parent.0)
    })
    .any(|entity| q_lod_tiles.get(entity).is_ok() || surface.is_native_terrain_collider(entity));
    // An authored prop cannot supply a terrain hit. The analytic picker provides
    // SurfaceHit for terrain roots; streamed mesh children carry LodTileOf.
    if hit_has_authored_prim && !hit_has_terrain_tile {
        return None;
    }
    let (camera, camera_transform) = q_scene_cameras.get(camera_entity).ok()?;
    let ray = lunco_viewport_core::scene_click_ray(
        false,
        camera,
        camera_transform,
        click.pointer.position,
    )?;
    let terrain_hit = match surface.raycast_render(
        RenderPos(ray.origin.as_dvec3()),
        ray.direction,
        f64::INFINITY,
    ) {
        Ok(Some(hit)) => hit,
        Ok(None) => return None,
        Err(error) => {
            warn_once!("terrain-aware pointer click could not resolve its ray: {error}");
            return None;
        }
    };
    let hit_is_terrain = std::iter::successors(Some(click.entity), |entity| {
        q_parents.get(*entity).ok().map(|parent| parent.0)
    })
    .any(|entity| {
        entity == terrain_hit.terrain
            || q_lod_tiles
                .get(entity)
                .is_ok_and(|tile| tile.0 == terrain_hit.terrain)
    });
    if !hit_is_terrain && hit_has_authored_prim {
        return None;
    }
    // Streamed DEM tiles are render-only entities: they intentionally have no
    // USD prim identity, while the analytic surface query is the authoritative
    // terrain owner. If the winning render hit has no authored prim, the ray
    // intersection above is sufficient to classify it as terrain. An authored
    // prop/vehicle/ribbon remains a hard boundary, so a terrain point behind it
    // is never silently substituted for the clicked object.
    surface.to_render(terrain_hit.point).map(|point| point.0)
}

/// Encode a point for the Rhai coordinate contract. The values stay native
/// `TelemetryValue` data; this is not a JSON transport or an untagged vector.
fn coordinate_point(position: bevy::math::DVec3, frame: &str, source: &str) -> TelemetryValue {
    tool_map(vec![
        (
            "kind".to_string(),
            TelemetryValue::String("point3".to_string()),
        ),
        (
            "values".to_string(),
            TelemetryValue::Array(
                position
                    .to_array()
                    .into_iter()
                    .map(TelemetryValue::F64)
                    .collect(),
            ),
        ),
        (
            "frame".to_string(),
            TelemetryValue::String(frame.to_string()),
        ),
        (
            "source".to_string(),
            TelemetryValue::String(source.to_string()),
        ),
    ])
}

/// Publish one typed scene-pointer event for Rhai policy programs. The event
/// contains the same context as an armed tool, including all modifier flags;
/// no Rust code assigns meaning to Alt, Shift, or Ctrl.
#[allow(clippy::too_many_arguments)]
pub(crate) fn on_scene_pointer_event(
    mut click: On<PointerClick>,
    drag: Res<crate::scene_drag::ScenePointerDrag>,
    keys: Res<ButtonInput<KeyCode>>,
    previous_hover_map: Res<PreviousHoverMap>,
    armed: Res<lunco_interaction_core::ArmedScriptTool>,
    spawn_state: Res<lunco_luncosim_edit_core::SpawnState>,
    terrain_active: Res<lunco_interaction_core::TerrainToolActive>,
    drag_active: Res<lunco_interaction_core::DragModeActive>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    scene: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    mut dispatch: ResMut<ScenePointerDispatch>,
    world: SceneToolWorld,
    tools: Res<lunco_tools::ToolRegistry>,
    mut commands: Commands,
) {
    // ScenePickGate emits a foreground capture hit for UI chrome. Resolve the
    // actual scene target from the previous hover map used to emit this Click.
    // EguiFocus is published after picking and can still describe the previous
    // cursor location when the pointer has just left a menu.
    if armed.armed()
        || !matches!(
            spawn_state.as_ref(),
            lunco_luncosim_edit_core::SpawnState::Idle
        )
        || terrain_active.0
        || drag_active.active
        || world.viewport.exposed_camera().is_none()
        // The release of a primary drag ends the drag; it is not a click.
        || (click.button == PointerButton::Primary
            && drag.suppresses_click(click.pointer.position))
    {
        return;
    }
    let Some(target) = ordered_scene_pointer_target(
        &previous_hover_map,
        click.pointer.id,
        click.button,
        &world.q_ids,
        &world.q_prim,
        &world.q_pointer_policy,
        &world.q_parents,
    ) else {
        return;
    };
    // Bevy dispatches hovered entities from a hash map, so observer order is
    // unrelated to hit depth. Only the entity selected from the ordered hit
    // set may publish this gesture; a lower terrain event cannot win merely
    // because its observer ran first.
    if click.entity != target {
        click.propagate(false);
        return;
    }
    click.propagate(false);
    let key = ScenePointerKey {
        pointer: click.pointer.id,
        button: click.button,
        click_count: click.count,
        screen_position: [
            click.pointer.position.x.to_bits(),
            click.pointer.position.y.to_bits(),
        ],
    };
    if !dispatch.seen.insert(key) {
        return;
    }
    let mut context = scene_tool_context(
        &click,
        &keys,
        &world.q_selectable,
        &world.q_mobility,
        &world.q_ids,
        &world.q_prim,
        &world.q_views,
        &world.q_pointer_policy,
        &world.q_scene_roots,
        &world.q_parents,
        &world.selected,
        &world.local_avatar,
        &world.q_links,
        &world.backed,
        &world.coordinates,
        &world.input_bindings,
        &world.scene_interaction,
        &world.q_scene_cameras,
        &world.q_lod_tiles,
        &world.viewport,
        &world.surface,
        &world.q_annotations,
        world.annotation_images.as_deref(),
        world.usd_viewport.as_deref(),
    );
    if let TelemetryValue::Map(fields) = &mut context {
        if let Some(target) = world.possession.resolve(click.entity) {
            match world.q_ids.get(target) {
                Ok(id) => {
                    fields.insert(
                        "possession_target_id".into(),
                        TelemetryValue::I64(id.get() as i64),
                    );
                }
                Err(_) => {
                    fields.insert(
                        "possession_target_unavailable".into(),
                        TelemetryValue::Bool(true),
                    );
                }
            }
        }
        if let Some(TelemetryValue::U64(doc)) = fields.get("doc_id") {
            if let Some(active) = dispatch.move_hooks.get(&DocumentId::new(*doc)) {
                let Ok(binding) = world.q_hook_bindings.get(active.binding) else {
                    warn!("[scene-pointer] pointer-move subscription binding has been retired");
                    return;
                };
                fields.insert(
                    "active_pointer_move".to_string(),
                    tool_map(vec![
                        (
                            "interaction_id".to_string(),
                            TelemetryValue::String(active.interaction_id.clone()),
                        ),
                        (
                            "tool".to_string(),
                            TelemetryValue::String(binding.tool.clone()),
                        ),
                        (
                            "hook".to_string(),
                            TelemetryValue::String(binding.hook.clone()),
                        ),
                        (
                            "context".to_string(),
                            TelemetryValue::Map(
                                active
                                    .context
                                    .iter()
                                    .map(|(key, value)| {
                                        (key.clone(), TelemetryValue::String(value.clone()))
                                    })
                                    .collect(),
                            ),
                        ),
                    ]),
                );
            }
        }
    }
    let (source, owner_twin_id) = match &context {
        TelemetryValue::Map(fields) => {
            let source = match fields.get("hit_entity_id") {
                Some(TelemetryValue::I64(id)) if *id > 0 => *id as u64,
                _ => 0,
            };
            let owner = match fields.get("doc_id") {
                Some(TelemetryValue::U64(doc)) => workspace.as_deref().and_then(|workspace| {
                    workspace
                        .0
                        .document(DocumentId::new(*doc))
                        .and_then(|entry| workspace.0.twin_for(entry))
                        .map(|twin| twin.raw())
                }),
                _ => None,
            };
            (source, owner)
        }
        _ => (0, None),
    };
    // The queued hook owns this scene generation. It cannot act on a new Twin
    // or mount if a scene transition retires the picked source before delivery.
    let binding = match ToolHookBinding::for_scene(
        &tools,
        "scene_interaction".to_owned(),
        "on_pointer".to_owned(),
        owner_twin_id,
        ToolHookBindingRetention::Invocation,
        scene.as_deref(),
    ) {
        Ok(binding) => binding,
        Err(error) => {
            warn!("[scene-pointer] interaction rejected: {error}");
            return;
        }
    };
    commands.trigger(lunco_scripting_rhai_runtime::commands::RunRhaiToolHook {
        binding: Some(binding),
        tool: "scene_interaction".to_string(),
        hook: "on_pointer".to_string(),
        args: context.clone(),
        owner_twin_id,
    });
    commands.trigger(lunco_telemetry_core::OrderedTelemetryEvent(
        TelemetryEvent {
            name: "scene.pointer".to_string(),
            source,
            severity: lunco_telemetry_core::Severity::Info,
            data: context,
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        },
    ));
}

fn ordered_scene_pointer_target<'w, 's>(
    previous_hover_map: &PreviousHoverMap,
    pointer: PointerId,
    button: PointerButton,
    ids: &Query<'w, 's, &'static lunco_core::GlobalEntityId>,
    prims: &Query<'w, 's, &'static lunco_usd_bevy_scene::UsdPrimPath>,
    policies: &Query<'w, 's, &'static lunco_interaction_core::ScenePointerPolicy>,
    parents: &Query<'w, 's, &'static ChildOf>,
) -> Option<Entity> {
    let hits = previous_hover_map.get(&pointer)?;
    let mut candidates = Vec::with_capacity(hits.len());
    for (&entity, hit) in hits {
        let scene_hit =
            nearest_scene_prim(entity, prims, parents).is_some() || ids.get(entity).is_ok();
        if scene_hit {
            candidates.push((entity, hit.depth));
        }
    }
    ordered_scene_hit_target(candidates, |entity| {
        inherited_pointer_interaction(entity, button, policies, parents)
            .unwrap_or(lunco_interaction_core::PointerInteraction::Block)
    })
}

fn ordered_scene_hit_target(
    hits: impl IntoIterator<Item = (Entity, f32)>,
    mut interaction: impl FnMut(Entity) -> lunco_interaction_core::PointerInteraction,
) -> Option<Entity> {
    let mut hits: Vec<_> = hits
        .into_iter()
        .filter(|(_, depth)| depth.is_finite())
        .collect();
    hits.sort_by(|(left_entity, left_depth), (right_entity, right_depth)| {
        left_depth
            .total_cmp(right_depth)
            .then_with(|| left_entity.to_bits().cmp(&right_entity.to_bits()))
    });
    hits.into_iter().find_map(|(entity, _)| {
        (interaction(entity) != lunco_interaction_core::PointerInteraction::PassThrough)
            .then_some(entity)
    })
}

/// Feed one coalesced scene-hover position to the authored interaction policy.
/// Pointer movement is presentation input: it only updates a disposable view
/// ghost and never waits for a physics event or rebuilds route geometry.
pub(crate) fn on_scene_pointer_move_event(
    mut pointer_move: On<PointerMove>,
    armed: Res<lunco_interaction_core::ArmedScriptTool>,
    spawn_state: Res<lunco_luncosim_edit_core::SpawnState>,
    terrain_active: Res<lunco_interaction_core::TerrainToolActive>,
    mut dispatch: ResMut<ScenePointerDispatch>,
    world: SceneToolWorld,
) {
    if dispatch.move_hooks.is_empty() {
        return;
    }
    // Like clicks, movement is admitted from the picked scene hit below. The
    // EguiFocus snapshot is published after picking, so it can reject the only
    // movement sample when a cursor leaves a popup for the viewport.
    if armed.armed()
        || !matches!(
            spawn_state.as_ref(),
            lunco_luncosim_edit_core::SpawnState::Idle
        )
        || terrain_active.0
    {
        return;
    }
    if pointer_move.hit.position.is_none()
        && nearest_scene_prim(pointer_move.entity, &world.q_prim, &world.q_parents).is_none()
    {
        return;
    }
    // A pass-through preview still appears in Bevy's ordered hit stream. If
    // it wins scene-pointer deduplication, the terrain beneath it never gets
    // a chance to provide the placement point. Apply the same authored policy
    // used by click routing before inserting the pointer into that stream.
    if inherited_pointer_interaction(
        pointer_move.entity,
        PointerButton::Primary,
        &world.q_pointer_policy,
        &world.q_parents,
    ) == Some(lunco_interaction_core::PointerInteraction::PassThrough)
    {
        pointer_move.propagate(false);
        return;
    }
    queue_scene_pointer_move(
        pointer_move.pointer.id,
        pointer_move.entity,
        pointer_move.pointer.position,
        pointer_move.hit.position,
        pointer_move
            .hit
            .extra_as::<lunco_terrain_surface::SurfaceHit>()
            .copied(),
        &mut dispatch,
    );
}

pub(crate) fn on_scene_pointer_enter_event(
    mut pointer_enter: On<PointerEnter>,
    armed: Res<lunco_interaction_core::ArmedScriptTool>,
    spawn_state: Res<lunco_luncosim_edit_core::SpawnState>,
    terrain_active: Res<lunco_interaction_core::TerrainToolActive>,
    mut dispatch: ResMut<ScenePointerDispatch>,
    world: SceneToolWorld,
) {
    if dispatch.move_hooks.is_empty() {
        return;
    }
    // A cursor can cross from UI chrome into the viewport while the previous
    // frame's capture hit is still being retired. The refreshed scene hit emits
    // Enter even when the cursor did not move again; use that current hit as
    // the first preview sample.
    if armed.armed()
        || !matches!(
            spawn_state.as_ref(),
            lunco_luncosim_edit_core::SpawnState::Idle
        )
        || terrain_active.0
        || (pointer_enter.hit.position.is_none()
            && nearest_scene_prim(pointer_enter.entity, &world.q_prim, &world.q_parents).is_none())
    {
        return;
    }
    if inherited_pointer_interaction(
        pointer_enter.entity,
        PointerButton::Primary,
        &world.q_pointer_policy,
        &world.q_parents,
    ) == Some(lunco_interaction_core::PointerInteraction::PassThrough)
    {
        pointer_enter.propagate(false);
        return;
    }
    queue_scene_pointer_move(
        pointer_enter.pointer.id,
        pointer_enter.entity,
        pointer_enter.pointer.position,
        pointer_enter.hit.position,
        pointer_enter
            .hit
            .extra_as::<lunco_terrain_surface::SurfaceHit>()
            .copied(),
        &mut dispatch,
    );
}

fn queue_scene_pointer_move(
    pointer: PointerId,
    entity: Entity,
    position: Vec2,
    hit_position: Option<Vec3>,
    surface_hit: Option<lunco_terrain_surface::SurfaceHit>,
    dispatch: &mut ScenePointerDispatch,
) {
    let key = ScenePointerMoveKey {
        pointer,
        screen_position: [position.x.to_bits(), position.y.to_bits()],
    };
    if !dispatch.seen_moves.insert(key) {
        return;
    }
    coalesce_scene_pointer_move(
        dispatch,
        pointer,
        ScenePointerMoveSample {
            entity,
            position,
            hit_position,
            surface_hit,
        },
    );
}

fn coalesce_scene_pointer_move(
    dispatch: &mut ScenePointerDispatch,
    pointer: PointerId,
    sample: ScenePointerMoveSample,
) {
    if let Some((_, pending)) = dispatch
        .pending_moves
        .iter_mut()
        .find(|(pending_pointer, _)| *pending_pointer == pointer)
    {
        *pending = sample;
    } else {
        dispatch.pending_moves.push((pointer, sample));
    }
}

struct ScenePointerMoveContext {
    doc: DocumentId,
    args: TelemetryValue,
}

fn scene_pointer_move_args(
    sample: ScenePointerMoveSample,
    world: &SceneToolWorld,
    move_hooks: &HashMap<DocumentId, ScenePointerMoveHook>,
) -> Option<ScenePointerMoveContext> {
    let camera_entity = world.viewport.exposed_camera()?;
    let ScenePointerMoveSample {
        entity,
        position,
        hit_position,
        surface_hit,
    } = sample;
    // Picking can target a collider or terrain LOD child that has no prim
    // component of its own. Resolve the closest authored scene identity just
    // as click routing does before scoping the hover to its document.
    let hit_prim = nearest_scene_prim(entity, &world.q_prim, &world.q_parents)?;
    let Some(doc) =
        lunco_usd_bevy_twin::scene_document_for(&world.backed, hit_prim.stage_handle.id())
    else {
        return None;
    };
    if !move_hooks.contains_key(&doc) {
        return None;
    }
    let hit_is_terrain = std::iter::successors(Some(entity), |entity| {
        world.q_parents.get(*entity).ok().map(|parent| parent.0)
    })
    .any(|entity| world.q_lod_tiles.get(entity).is_ok());
    let surface_render_position = surface_hit
        .and_then(|hit| world.surface.to_render(hit.point))
        .or_else(|| {
            if !hit_is_terrain {
                return None;
            }
            let (camera, camera_transform) = world.q_scene_cameras.get(camera_entity).ok()?;
            let ray =
                lunco_viewport_core::scene_click_ray(false, camera, camera_transform, position)?;
            let _span = bevy::log::info_span!("scene_pointer_move_terrain_raycast").entered();
            let hit = match world.surface.raycast_render(
                RenderPos(ray.origin.as_dvec3()),
                ray.direction,
                f64::INFINITY,
            ) {
                Ok(Some(hit)) => hit,
                Ok(None) => return None,
                Err(error) => {
                    warn_once!("terrain-aware pointer move could not resolve its ray: {error}");
                    return None;
                }
            };
            world.surface.to_render(hit.point)
        });
    let is_surface_hit = surface_render_position.is_some();
    let render_position = if let Some(surface_position) = surface_render_position {
        surface_position
    } else if !hit_is_terrain {
        let position = hit_position?;
        RenderPos(position.as_dvec3())
    } else {
        return None;
    };
    let world_position = world.coordinates.render_to_active(render_position)?;
    let scene_root = world
        .q_scene_roots
        .iter()
        .find(|root| root.stage_handle.id() == hit_prim.stage_handle.id());
    let mut entries = vec![
        ("doc_id".to_string(), TelemetryValue::U64(doc.raw())),
        (
            "screen_position".to_string(),
            TelemetryValue::Array(vec![
                TelemetryValue::F64(position.x as f64),
                TelemetryValue::F64(position.y as f64),
            ]),
        ),
        (
            "world_position".to_string(),
            coordinate_point(
                world_position.0,
                ACTIVE_FRAME_NAME,
                if is_surface_hit {
                    "terrain_surface"
                } else {
                    "pointer_hit"
                },
            ),
        ),
    ];
    if let Some(selected) = world.selected.primary()
        && let Ok(selected_path) = world.q_prim.get(selected)
        && selected_path.stage_handle.id() == hit_prim.stage_handle.id()
    {
        entries.push((
            "selected_path".to_string(),
            TelemetryValue::String(selected_path.path.clone()),
        ));
    }
    if let Some(avatar) = world.local_avatar.0
        && let Ok(link) = world.q_links.get(avatar)
        && let Ok(controlled_path) = world.q_prim.get(link.target)
        && controlled_path.stage_handle.id() == hit_prim.stage_handle.id()
    {
        entries.push((
            "controlled_path".to_string(),
            TelemetryValue::String(controlled_path.path.clone()),
        ));
    }
    if is_surface_hit {
        entries.push((
            "surface_world_position".to_string(),
            coordinate_point(world_position.0, ACTIVE_FRAME_NAME, "terrain_surface"),
        ));
    }
    if let Some(scene_root) = scene_root {
        entries.push((
            "scene_root_path".to_string(),
            TelemetryValue::String(scene_root.path.clone()),
        ));
    }
    Some(ScenePointerMoveContext {
        doc,
        args: tool_map(entries),
    })
}

fn nearest_scene_prim<'q, 'w, 's>(
    entity: Entity,
    prims: &'q Query<'w, 's, &'static lunco_usd_bevy_scene::UsdPrimPath>,
    parents: &'q Query<'w, 's, &'static ChildOf>,
) -> Option<&'q lunco_usd_bevy_scene::UsdPrimPath> {
    let mut current = Some(entity);
    while let Some(candidate) = current {
        if let Ok(prim) = prims.get(candidate) {
            return Some(prim);
        }
        current = parents.get(candidate).ok().map(|parent| parent.0);
    }
    None
}

/// Dispatch only the latest pointer sample collected during this picking
/// pass. The UI-hook queue is intentionally bounded, so enqueuing every mouse
/// sample would make a visual preview replay an ever older cursor trail.
pub(crate) fn flush_scene_pointer_moves(
    mut dispatch: ResMut<ScenePointerDispatch>,
    mut commands: Commands,
    world: SceneToolWorld,
) {
    if dispatch.move_hooks.is_empty() {
        dispatch.pending_moves.clear();
        return;
    }
    let pending_moves = std::mem::take(&mut dispatch.pending_moves);
    for (_, sample) in pending_moves {
        // Resolve the retained raw hit once, after the picking pass has
        // coalesced all samples for this pointer. Terrain fallback raycasts
        // therefore run at most once per pointer per picking frame.
        let Some(context) = scene_pointer_move_args(sample, &world, &dispatch.move_hooks) else {
            continue;
        };
        let Some(subscription) = dispatch.move_hooks.get(&context.doc) else {
            continue;
        };
        let Ok(binding) = world.q_hook_bindings.get(subscription.binding) else {
            warn!("[scene-pointer] pointer-move subscription binding has been retired");
            continue;
        };
        let args = merge_pointer_move_context(context.args, &subscription.context);
        commands.trigger(lunco_scripting_rhai_runtime::commands::RunRhaiToolHook {
            binding: Some(binding.clone()),
            tool: binding.tool.clone(),
            hook: binding.hook.clone(),
            args,
            owner_twin_id: subscription.owner_twin_id,
        });
    }
}

fn merge_pointer_move_context(
    event: TelemetryValue,
    stable: &BTreeMap<String, String>,
) -> TelemetryValue {
    let TelemetryValue::Map(mut event) = event else {
        return event;
    };
    for (key, value) in stable {
        event
            .entry(key.clone())
            .or_insert_with(|| TelemetryValue::String(value.clone()));
    }
    TelemetryValue::Map(event)
}

register_commands!(
    on_set_scene_pointer_move_hook,
    on_clear_scene_pointer_move_hook
);

#[cfg(test)]
mod pointer_hook_lifecycle_tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use lunco_core::InteractionLifetime;

    fn install(app: &mut App, doc: u64, twin: Option<u64>) -> Entity {
        let binding = app
            .world_mut()
            .spawn(ToolHookBinding {
                tool: "pointer_probe".into(),
                hook: "on_move".into(),
                owner_twin_id: twin,
                retention: ToolHookBindingRetention::Surface,
                lifetime: InteractionLifetime::Scene(None),
                tool_scope: lunco_tools::ToolScope::Application,
            })
            .id();
        app.world_mut()
            .resource_mut::<ScenePointerDispatch>()
            .move_hooks
            .insert(
                DocumentId::new(doc),
                ScenePointerMoveHook {
                    interaction_id: format!("interaction-{doc}"),
                    binding,
                    context: BTreeMap::new(),
                    owner_twin_id: twin,
                },
            );
        binding
    }

    #[test]
    fn pointer_hook_retirement_releases_only_owned_leases() {
        let mut app = App::new();
        lunco_api::ensure_command_core(&mut app);
        app.init_resource::<ScenePointerDispatch>()
            .add_observer(clear_scene_pointer_move_hook_on_document_closed)
            .add_observer(clear_scene_pointer_move_hooks_on_twin_closed);
        register_all_commands(&mut app);
        let cleared = install(&mut app, 1, Some(7));
        let closed_document = install(&mut app, 2, Some(7));
        let closed_twin = install(&mut app, 3, Some(7));
        let retained = install(&mut app, 4, Some(8));

        app.world_mut().trigger(ClearScenePointerMoveHook {
            doc_id: 1,
            interaction_id: "different-interaction".into(),
        });
        app.world_mut().flush();
        assert!(app.world().get::<ToolHookBinding>(cleared).is_some());
        app.world_mut().trigger(ClearScenePointerMoveHook {
            doc_id: 1,
            interaction_id: "interaction-1".into(),
        });
        app.world_mut().flush();
        assert!(app.world().get::<ToolHookBinding>(cleared).is_none());
        app.world_mut()
            .trigger(lunco_doc_bevy::DocumentClosed::local(DocumentId::new(2)));
        app.world_mut().flush();
        assert!(
            app.world()
                .get::<ToolHookBinding>(closed_document)
                .is_none()
        );
        // TwinClosed arrives after workspace membership may have been removed.
        // The subscription's admitted owner is sufficient for retirement.
        app.world_mut().trigger(lunco_workspace::TwinClosed {
            twin: lunco_workspace::TwinId::new(7),
            root: Default::default(),
            was_active: true,
        });
        app.world_mut().flush();
        assert!(app.world().get::<ToolHookBinding>(closed_twin).is_none());
        assert!(app.world().get::<ToolHookBinding>(retained).is_some());
        assert_eq!(
            app.world()
                .resource::<ScenePointerDispatch>()
                .move_hooks
                .len(),
            1
        );

        app.world_mut()
            .run_system_once(reset_scene_pointer_move_hooks)
            .unwrap();
        assert!(app.world().get::<ToolHookBinding>(retained).is_none());
        assert!(
            app.world()
                .resource::<ScenePointerDispatch>()
                .move_hooks
                .is_empty()
        );
        app.world_mut()
            .run_system_once(reset_scene_pointer_move_hooks)
            .unwrap();
    }
}

#[cfg(test)]
mod usd_curve_view_tests {
    use super::*;
    use bevy::math::DQuat;

    fn request(points: Vec<[f64; 3]>) -> UsdCurveViewRequest {
        UsdCurveViewRequest {
            revision: 1,
            root: Entity::PLACEHOLDER,
            curve: Entity::PLACEHOLDER,
            parent: Entity::PLACEHOLDER,
            stage_id: bevy::asset::AssetId::default(),
            points,
            normals: Vec::new(),
            projection: UsdCurveViewProjection::Surface,
            width_m: 0.12,
            color: LinearRgba::WHITE,
        }
    }

    #[test]
    fn curve_view_mesh_uses_parent_local_route_frame_and_preserves_endpoints() {
        let points = vec![[1.0, 2.0, 3.0], [1.0, 2.0, -7.0]];
        let request = request(points.clone());
        let parent_position = DVec3::new(100.0, -20.0, 300.0);
        let parent_rotation = DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2);
        let Some(CurveViewProduct::Authored(mesh, anchor, _)) =
            prepare_usd_curve_view_product(&request, None, parent_position, parent_rotation)
                .unwrap()
        else {
            panic!("authored mesh");
        };

        assert!(
            anchor
                .unwrap()
                .abs_diff_eq(DVec3::from_array(points[0]), 1.0e-9)
        );
        assert!(mesh.count_vertices() >= 4);
        let bevy::mesh::VertexAttributeValues::Float32x3(vertices) = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .expect("ribbon mesh must contain vertex positions")
        else {
            panic!("ribbon mesh positions must use the renderer vertex format");
        };
        assert!(vertices.iter().flatten().all(|value| value.is_finite()));
    }

    #[test]
    fn authored_curve_has_only_endpoint_vertices_regardless_of_length() {
        let request = request(vec![[0.0, 0.0, 0.0], [0.0, 0.0, -10_000.0]]);
        let Some(CurveViewProduct::Authored(mesh, _, count)) =
            prepare_usd_curve_view_product(&request, None, DVec3::ZERO, DQuat::IDENTITY).unwrap()
        else {
            panic!("authored mesh");
        };
        assert_eq!(count, 1);

        assert_eq!(mesh.count_vertices(), 4);
    }

    #[test]
    fn spatial_vertical_ribbon_preserves_local_height_and_anchor_pose() {
        let mut request = request(vec![[2.0, 3.0, 1.0], [2.0, 7.0, 1.0]]);
        request.projection = UsdCurveViewProjection::Spatial;
        request.normals = vec![[1.0, 0.0, 0.0]; 2];
        let Some(CurveViewProduct::Authored(mesh, anchor, count)) = prepare_usd_curve_view_product(
            &request,
            None,
            DVec3::splat(100.0),
            DQuat::from_rotation_z(1.0),
        )
        .unwrap() else {
            panic!("spatial mesh");
        };
        assert!(
            anchor.is_none(),
            "spatial updates must preserve the authored anchor"
        );
        assert_eq!(count, 1);
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(vertices)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("spatial positions");
        };
        assert!(
            vertices
                .iter()
                .all(|p| p[0] == 2.0 && (p[1] == 3.0 || p[1] == 7.0))
        );
        assert!(vertices.iter().any(|p| p[2] < 1.0));
        assert!(vertices.iter().any(|p| p[2] > 1.0));
    }

    #[test]
    fn short_curve_views_have_no_mesh_to_render() {
        let request = request(vec![[1.0, 2.0, 3.0]]);
        assert!(
            prepare_usd_curve_view_product(&request, None, DVec3::ZERO, DQuat::IDENTITY,)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn failed_current_curve_view_completes_with_its_terminal_error() {
        let entity = Entity::PLACEHOLDER;
        let mut pending = PendingUsdCurveViews::default();
        pending.status.insert(
            entity,
            UsdCurveViewStatus {
                requested_revision: 8,
                completed_revision: 7,
                segment_count: 2,
                error: None,
            },
        );

        complete_curve_view_status(
            &mut pending,
            entity,
            8,
            0,
            Some("test mesh failure".to_owned()),
        );

        let status = pending.status.get(&entity).unwrap();
        assert_eq!(status.completed_revision, 8);
        assert_eq!(status.segment_count, 0);
        assert_eq!(status.error.as_deref(), Some("test mesh failure"));
    }

    #[test]
    fn stale_curve_view_completion_cannot_replace_newer_status() {
        let entity = Entity::PLACEHOLDER;
        let mut pending = PendingUsdCurveViews::default();
        pending.status.insert(
            entity,
            UsdCurveViewStatus {
                requested_revision: 9,
                completed_revision: 7,
                segment_count: 2,
                error: None,
            },
        );

        complete_curve_view_status(&mut pending, entity, 8, 4, None);

        let status = pending.status.get(&entity).unwrap();
        assert_eq!(status.requested_revision, 9);
        assert_eq!(status.completed_revision, 7);
        assert_eq!(status.segment_count, 2);
        assert_eq!(status.error, None);
    }

    #[test]
    fn scene_click_target_uses_depth_and_button_policy_not_event_order() {
        use lunco_interaction_core::PointerInteraction;

        let marker = Entity::from_raw_u32(1).unwrap();
        let terrain = Entity::from_raw_u32(2).unwrap();
        let hits = [(terrain, 8.0), (marker, 2.0)];

        assert_eq!(
            ordered_scene_hit_target(hits, |entity| {
                if entity == marker {
                    PointerInteraction::Context
                } else {
                    PointerInteraction::Block
                }
            }),
            Some(marker),
        );
        assert_eq!(
            ordered_scene_hit_target(hits, |entity| {
                if entity == marker {
                    PointerInteraction::PassThrough
                } else {
                    PointerInteraction::Block
                }
            }),
            Some(terrain),
        );
    }
}
