//! Render runtime for USD preview sessions and views.
//!
//! A session owns one projected composed USD stage. Views are presentation
//! surfaces over that stage: each has its own camera, light, orbit pose, and
//! render target, while all views of one session share the same scene root and
//! render layer. This keeps multi-view editing cheap and prevents hidden dock
//! tabs from consuming a render pass.
//!
//! This package owns the Bevy cameras, lights, render targets, lifecycle, and
//! command/query boundary. The workbench panels that display those targets are
//! installed by `lunco-usd-viewport-ui`.
//!
//! ## Pipeline
//!
//! ```text
//! UsdDocument source text
//!         │
//!         ▼  (on OpenUsdPreview for an explicit doc and preview id)
//! authored layer → canonical composition → UsdStageAsset
//!         │
//!         ▼  (one session owns one stage handle)
//! Handle<UsdStageAsset>
//!         │  (UsdPrimPath { stage_handle, path: "" } on that session root)
//! sync_usd_visuals  →  child entities with meshes / transforms
//!         │
//!         ▼  (each view Camera3d targets its own render-to-texture Image)
//! Image  →  EguiUserTextures  →  egui::TextureId
//! ```
//!
//! ## Lifecycle (observers)
//!
//! - [`OpenUsdPreview`] opens one explicit document/edit target session and its
//!   primary view.
//! - [`OpenUsdPreviewView`] allocates another camera/render target over the
//!   existing session projection; it never duplicates the USD stage.
//! - [`FocusUsdPreview`] and [`FocusUsdPreviewView`] select the dock focus.
//! - [`CloseUsdPreviewView`] releases one view; [`CloseUsdPreview`] releases
//!   the shared session projection and all its remaining views.
//! - [`lunco_doc_bevy::DocumentChanged`] wakes the shared
//!   `twin_projection` owner. It authors the typed edit to the live
//!   canonical stage and the normal USD projection refreshes the preview;
//!   the runtime does not re-parse or mutate an asset in-place.
//! - [`DocumentClosed`] → close every preview session for that document and
//!   release its render resources.
//!
//! ## What this plugin does *not* do
//!
//! - The viewport does not compose source text itself. The canonical stage
//!   projection owns sublayers, references, payloads, and variants; this
//!   runtime only binds the selected document's live stage to render resources.

use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::image::Image;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureFormat};
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use bevy_egui::egui;
use bevy_egui::{EguiTextureHandle, EguiUserTextures};
use lunco_api::executor::finish_command_result;
use lunco_api_core::ApiErrorCode;
use lunco_assets_core::twin_source::TwinRoots;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::PendingApiRequest;
use lunco_core::{ActiveCommandId, on_command, register_commands};
use lunco_doc::{Document, DocumentId, DocumentOrigin};
use lunco_doc_bevy::{DocumentChanged, DocumentClosed};
use lunco_render::{
    EditorPreviewLight, GraphicsCameraDefaults, RenderQualityProfile, RenderingQualitySettings,
    scene_camera_look_with_profile,
};
use lunco_settings::AppSettingsExt;
use lunco_usd_bevy_scene::{
    UsdPreviewOnly, UsdPrimDisplayMode, UsdPrimPath, UsdSceneAwaitingStage,
    UsdSceneGeometryPending, UsdSceneProjected, UsdSceneProjectionFailed, UsdSceneProjectionQueued,
    UsdStageRevision, UsdVisualMeshTarget, is_preview_entity,
};
use lunco_usd_bevy_stage::{UsdStageAsset, canonical::CanonicalStages, is_descendant_or_self};
#[cfg(test)]
use lunco_usd_viewport_core::UsdPreviewTextLayer;
use lunco_usd_viewport_core::{
    ApplyUsdInspectionPreset, CloseUsdPreview, CloseUsdPreviewView, DeleteUsdInspectionPreset,
    ExplodeUsdPreview, FocusUsdPreview, FocusUsdPreviewView, FrameUsdPreviewSelection,
    FrameUsdPreviewView, OpenUsdPreview, OpenUsdPreviewView, OrbitCamera, PanUsdPreviewView,
    ResetUsdPreviewView, SaveUsdInspectionPreset, SetUsdPreviewProjection, SetUsdPreviewTextLayer,
    SetUsdPreviewViewMode, SetUsdPrimDisplayMode, USD_PREVIEW_VIEW_PANEL_KIND, UsdInspectionPreset,
    UsdInspectionSettings, UsdPreviewExplodeAction, UsdPreviewExplodeState, UsdPreviewExplodedPart,
    UsdPreviewId, UsdPreviewProjection, UsdPreviewSession, UsdPreviewStage, UsdPreviewView,
    UsdPreviewViewId, UsdPreviewViewMeasured, UsdPreviewViewMode, UsdPreviewViewPresented,
    UsdPrimDisplayModes, UsdViewportMeasured, UsdViewportOrbitInput, UsdViewportState,
    ZoomUsdPreviewView,
};
use lunco_workbench_core::scene_pick::{ScenePickGate, SceneTarget};
use lunco_workbench_core::viewport::PanelRects;
use lunco_workbench_core::{
    PanelId, TabId, WorkbenchSnapshot, WorkbenchSnapshotPublishSet,
    commands::{CloseTab, OpenTab},
    source::OpenTwinSource,
    tabs::PendingTabCloses,
};
use lunco_workspace::{DocumentRuntimeOwner, TwinClosed, WorkspaceResource};
use openusd::sdf::Path as SdfPath;

use lunco_doc_bevy::DocumentRegistry;
use lunco_usd_document::document::{LayerId, UsdDocument};

use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Stable id of the workbench tab the viewport renders into.
pub const USD_VIEWPORT_PANEL_ID: PanelId = PanelId("usd::viewport");

/// Instance-panel kind for additional views over an existing USD preview
/// session. The instance value is [`UsdPreviewViewId::0`].
pub const USD_PREVIEW_VIEW_PANEL_ID: PanelId = PanelId(USD_PREVIEW_VIEW_PANEL_KIND);

/// Initial placeholder dimensions for the offscreen render target.
/// Tiny on purpose: `resize_viewport_image` resizes the asset to the
/// actual panel rect on the first frame after the panel has been
/// drawn, so a small placeholder avoids allocating a multi-megabyte
/// texture that we'll throw away one frame later. If no preview panel
/// renders, the wasted buffer stays at this tiny size.
const PLACEHOLDER_WIDTH: u32 = 16;
const PLACEHOLDER_HEIGHT: u32 = 16;

/// Minimum panel-rect delta (in physical pixels, either axis) before
/// `resize_viewport_image` reallocates the Image. Smaller deltas are
/// ignored so sub-pixel drift / single-pixel layout jitter doesn't
/// thrash the wgpu texture allocator.
const RESIZE_DELTA_PX: u32 = 4;

/// Render policy for USD presentation views. This is a runtime rendering
/// budget, not authored USD state: a large dock or several split views must
/// not allocate unbounded render targets.
#[derive(Resource, Clone, Copy, Debug)]
pub struct UsdPreviewRenderBudget {
    /// Maximum width or height of one preview target.
    pub max_view_dimension: u32,
    /// Maximum pixels allocated to one preview target.
    pub max_view_pixels: u64,
    /// Maximum pixels submitted by visible preview views in one frame.
    pub max_total_pixels: u64,
}

impl Default for UsdPreviewRenderBudget {
    fn default() -> Self {
        Self {
            max_view_dimension: 2048,
            max_view_pixels: 4_194_304,
            max_total_pixels: 8_388_608,
        }
    }
}

#[derive(Resource, Default)]
struct UsdPreviewFrameVisibility {
    views: HashSet<UsdPreviewViewId>,
    pixels: u64,
}

/// Render-only resources for one preview view. The session and presentation
/// state live in `lunco-usd-viewport-core`; this map keeps GPU/egui handles at
/// the render boundary so editor consumers do not depend on them.
struct UsdPreviewRenderTarget {
    image: Handle<Image>,
    tex_id: Option<egui::TextureId>,
}

#[derive(Resource, Default)]
pub struct UsdPreviewRenderTargets {
    views: HashMap<UsdPreviewViewId, UsdPreviewRenderTarget>,
}

impl UsdPreviewRenderTargets {
    fn insert(&mut self, view: UsdPreviewViewId, target: UsdPreviewRenderTarget) {
        self.views.insert(view, target);
    }

    fn remove(&mut self, view: UsdPreviewViewId) -> Option<UsdPreviewRenderTarget> {
        self.views.remove(&view)
    }

    fn get(&self, view: UsdPreviewViewId) -> Option<&UsdPreviewRenderTarget> {
        self.views.get(&view)
    }

    /// Return the egui texture registered for one preview view.
    pub fn texture_id(&self, view: UsdPreviewViewId) -> Option<egui::TextureId> {
        self.views.get(&view).and_then(|target| target.tex_id)
    }
}

#[derive(Resource, Default)]
struct PendingUsdPreviewTextReads {
    next_request: u64,
    tasks: Vec<PendingUsdPreviewTextRead>,
}

struct PendingUsdPreviewTextRead {
    stage_id: bevy::asset::AssetId<UsdStageAsset>,
    stage_plan: std::sync::Arc<lunco_usd_bevy_stage::UsdStageProjectionPlan>,
    preview: UsdPreviewId,
    doc: DocumentId,
    generation: u64,
    request: u64,
    #[cfg(not(target_arch = "wasm32"))]
    task: Task<Result<(String, String), String>>,
    #[cfg(target_arch = "wasm32")]
    result: crossbeam_channel::Receiver<Result<(String, String), String>>,
}

/// `RenderLayers` channel used to isolate USD preview rendering from
/// the main simulation world. Every entity in the preview scene
/// (camera, light, scene_root, and propagated descendants) lives on
/// this layer; the live workbench window camera stays on the default
/// layer 0, so its rendered output never includes preview meshes and
/// the preview camera never sees the live scene. Layer 0 is Bevy's
/// default; using layer 1 here keeps us clear of any third-party
/// systems that might assume layer 0.
#[cfg(test)]
const FIRST_PREVIEW_RENDER_LAYER: usize = 1;

/// Plugin that wires the USD preview render runtime. Must be added together
/// with `DefaultPlugins` (or any plugin set that ships
/// `Assets<Image>` + the rendering schedule) — gated checks make the
/// observers no-op when those resources are absent so headless tests
/// still link cleanly. Workbench panels are installed by the separate
/// `lunco-usd-viewport-ui` package.
///
/// Previews show USD documents, so the World must hold a
/// `DocumentRegistry<UsdDocument>`: the documents' owner
/// (`lunco_usd_commands::UsdCommandsPlugin`) or a replica of them. This plugin
/// does not create one.
pub struct UsdViewportPlugin;

impl Plugin for UsdViewportPlugin {
    fn build(&self, app: &mut App) {
        lunco_core::ComponentChangesAppExt::track_component_changes::<ChildOf>(app);
        lunco_core::ComponentChangesAppExt::track_component_changes::<UsdPrimPath>(app);
        app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        app.init_resource::<UsdViewportState>();
        app.init_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>();
        // A preview mount wakes the document projection (wake_twin_projection),
        // also in a World that presents a scene it does not simulate.
        app.init_resource::<lunco_usd_bevy_twin::TwinProjectionWake>();
        app.init_resource::<UsdPrimDisplayModes>();
        app.register_settings_section::<UsdInspectionSettings>();
        app.init_resource::<PendingUsdPreviewTextReads>();
        app.init_resource::<UsdPreviewRenderTargets>();
        app.init_resource::<UsdPreviewRenderBudget>();
        app.init_resource::<UsdPreviewFrameVisibility>();
        app.init_resource::<RenderingQualitySettings>();
        app.add_observer(on_twin_closed_for_viewport);
        app.add_observer(on_doc_closed_for_viewport);
        app.add_observer(on_set_usd_prim_display_mode);
        app.add_observer(on_doc_changed_for_preview_text);
        app.add_observer(on_usd_document_ready);
        app.add_observer(on_preview_view_presented);
        app.add_observer(on_viewport_measured);
        app.add_observer(on_preview_view_measured);
        app.add_observer(on_viewport_orbit_input);
        app.add_systems(PostUpdate, sync_preview_lighting);
        app.add_systems(
            Update,
            (
                reset_preview_view_visibility.after(WorkbenchSnapshotPublishSet),
                drain_preview_view_closes,
                apply_restored_preview_view_settings,
                propagate_preview_render_layer,
                sync_usd_prim_display_mode_intents
                    .run_if(prim_display_mode_inputs_changed)
                    .after(lunco_usd_bevy_scene::UsdVisualProjectionSet),
                frame_preview_views,
                resize_viewport_image,
                drain_pending_usd_preview_text_reads,
                reconcile_preview_projection_state
                    .run_if(preview_projection_inputs_changed)
                    .after(lunco_usd_bevy_scene::UsdVisualProjectionSet),
            ),
        );
        register_all_commands(app);
    }
}

/// Admit a transient display override only for an open preview and a valid
/// absolute prim path. The UI sends this typed event; no authored USD layer is
/// touched because the modes are editor presentation state.
fn on_set_usd_prim_display_mode(
    trigger: On<SetUsdPrimDisplayMode>,
    viewport: Res<UsdViewportState>,
    mut modes: ResMut<UsdPrimDisplayModes>,
) {
    let request = trigger.event();
    if viewport.session(request.preview).is_none() {
        warn!(
            "ignoring display mode for closed USD preview {}",
            request.preview.0
        );
        return;
    }
    let valid_prim_path = request.path.trim() == request.path
        && !request.path.is_empty()
        && request.path.starts_with('/')
        && SdfPath::new(&request.path).is_ok_and(|path| {
            !path.is_abs_root() && !path.is_property() && !path.is_variant_selection()
        });
    if !valid_prim_path {
        warn!("ignoring invalid USD prim display path `{}`", request.path);
        return;
    }
    modes.set(request.preview, request.path.clone(), request.mode);
}

/// Wake the intent projector when a mode changes or a preview prim/visual
/// target appears. It remains idle while the camera or unrelated scene state
/// changes.
fn prim_display_mode_inputs_changed(
    modes: Res<UsdPrimDisplayModes>,
    changed_paths: Query<(), Or<(Added<UsdPrimPath>, Changed<UsdPrimPath>)>>,
    changed_targets: Query<(), Or<(Added<UsdVisualMeshTarget>, Changed<UsdVisualMeshTarget>)>>,
) -> bool {
    modes.is_changed() || !changed_paths.is_empty() || !changed_targets.is_empty()
}

/// Project the nearest preview display override onto each prim's actual render
/// target. The logical prim may own a detached visual child, so the intent must
/// follow [`UsdVisualMeshTarget`] rather than hiding the physics/authoring node.
fn sync_usd_prim_display_mode_intents(
    modes: Res<UsdPrimDisplayModes>,
    viewport: Res<UsdViewportState>,
    parents: Query<&ChildOf>,
    target_modes: Query<Option<&UsdPrimDisplayMode>>,
    prims: Res<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    visual_targets: Query<&UsdVisualMeshTarget>,
    mut commands: Commands,
) {
    let projected = viewport.sessions().flat_map(|session| {
        session
            .stage_handle()
            .into_iter()
            .flat_map(|stage| prims.stage_prims(stage.id()))
            .filter(|(_, entity)| is_preview_entity(*entity, session.scene_root(), &parents))
            .map(|(path, entity)| (session.id(), path, entity))
    });
    for (preview, path, entity) in projected {
        let target = visual_targets.get(entity).map_or(entity, |target| target.0);
        let desired = modes.effective(preview, path);
        let current = target_modes.get(target).ok().flatten().copied();
        if current == desired {
            continue;
        }
        let mut entity_commands = commands.entity(target);
        match desired {
            Some(mode) => {
                entity_commands.try_insert(mode);
            }
            None => {
                entity_commands.try_remove::<UsdPrimDisplayMode>();
            }
        }
    }
}

fn prepare_native_preview_text(
    document: UsdDocument,
    snapshot: lunco_usd_bevy_stage::canonical::CanonicalStageRecipeSnapshot,
) -> Result<(String, String), String> {
    if let Some(error) = document.parse_error() {
        return Err(error.to_owned());
    }
    let source = document.source().map_err(|error| error.to_string())?;
    let recipe = snapshot.into_recipe().map_err(|error| error.to_string())?;
    let stage = document
        .open_composed_stage_with_recipe(&recipe)
        .map_err(|error| error.to_string())?;
    let flattened = stage.flatten().map_err(|error| error.to_string())?;
    let composed = flattened
        .export_to_string()
        .map_err(|error| error.to_string())?;
    Ok((source, composed))
}

/// Queue one authored/composed text snapshot for a preview session. The
/// document is cloned at the generation boundary and serialized on the async
/// worker, so egui never performs USDA serialization. A second request while
/// one is running only advances `requested_generation`; the completion drain
/// starts the newest generation once, which keeps rapid edits coalesced.
fn request_preview_text_read(world: &mut World, preview: UsdPreviewId) {
    let Some((doc, generation, document)) = world
        .get_resource::<DocumentRegistry<UsdDocument>>()
        .and_then(|registry| {
            let session_doc = world
                .get_resource::<UsdViewportState>()
                .and_then(|state| state.session(preview))
                .map(UsdPreviewSession::doc)?;
            let host = registry.host(session_doc)?;
            Some((session_doc, host.generation(), host.document().clone()))
        })
    else {
        return;
    };

    let Some(stage_id) = world
        .resource::<UsdViewportState>()
        .session(preview)
        .and_then(UsdPreviewSession::stage_handle)
        .map(Handle::id)
    else {
        return;
    };
    let assets = world.resource::<Assets<UsdStageAsset>>();
    let Some(asset) = assets.get(stage_id) else {
        return;
    };
    let stage_plan = std::sync::Arc::clone(&asset.projection_plan);
    let snapshot = match world
        .non_send::<CanonicalStages>()
        .recipe_snapshot_for(stage_id, assets)
    {
        Ok(snapshot) => snapshot,
        Err(error) => {
            if let Some(session) = world
                .resource_mut::<UsdViewportState>()
                .session_mut(preview)
            {
                session.text.error = Some(error.to_string());
            }
            return;
        }
    };

    let request = {
        let mut pending = world.resource_mut::<PendingUsdPreviewTextReads>();
        pending.next_request = pending.next_request.wrapping_add(1);
        pending.next_request
    };
    let should_spawn = {
        let mut state = world.resource_mut::<UsdViewportState>();
        let Some(session) = state.session_mut(preview) else {
            return;
        };
        if session.doc != doc {
            return;
        }
        session.text.requested_generation = Some(generation);
        if session.text.loading
            || (session.text.displayed_generation == Some(generation)
                && session.text.authored.is_some()
                && session.text.composed.is_some())
        {
            false
        } else {
            session.text.loading = true;
            session.text.error = None;
            session.text.request = request;
            true
        }
    };
    if !should_spawn {
        return;
    }

    #[cfg(not(target_arch = "wasm32"))]
    let task = AsyncComputeTaskPool::get()
        .spawn(async move { prepare_native_preview_text(document, snapshot) });
    #[cfg(not(target_arch = "wasm32"))]
    world
        .resource_mut::<PendingUsdPreviewTextReads>()
        .tasks
        .push(PendingUsdPreviewTextRead {
            stage_id,
            stage_plan,
            preview,
            doc,
            generation,
            request,
            task,
        });

    #[cfg(target_arch = "wasm32")]
    {
        let (tx, result) = crossbeam_channel::bounded(1);
        wasm_bindgen_futures::spawn_local(async move {
            let _ = tx.send(prepare_native_preview_text(document, snapshot));
        });
        world
            .resource_mut::<PendingUsdPreviewTextReads>()
            .tasks
            .push(PendingUsdPreviewTextRead {
                stage_id,
                stage_plan,
                preview,
                doc,
                generation,
                request,
                result,
            });
    }
}

/// Document edits invalidate the text snapshot for every view over that
/// document. The observer queues a single session read; the helper coalesces
/// further edits behind its in-flight generation.
fn on_doc_changed_for_preview_text(trigger: On<DocumentChanged>, mut commands: Commands) {
    let doc = trigger.event().doc;
    commands.queue(move |world: &mut World| {
        // Document generation is not visual readiness. Invalidate every
        // preview lease before the canonical stage applies this generation;
        // transient explode transforms must not leak into the rebuilt stage.
        let restores = world
            .resource_mut::<UsdViewportState>()
            .invalidate_projection(doc);
        for (entity, transform) in restores {
            if let Ok(mut entity) = world.get_entity_mut(entity) {
                if let Some(mut current) = entity.get_mut::<Transform>() {
                    *current = transform;
                }
            }
        }
        let previews = world
            .resource::<UsdViewportState>()
            .session_ids_for_doc(doc);
        for preview in previews {
            request_preview_text_read(world, preview);
        }
    });
}

/// Apply completed text snapshots only when both the request and document
/// generation still match. A stale completion is discarded and immediately
/// replaced by the newest requested generation.
fn drain_pending_usd_preview_text_reads(world: &mut World) {
    let tasks = std::mem::take(&mut world.resource_mut::<PendingUsdPreviewTextReads>().tasks);
    let mut pending = Vec::new();
    for mut read in tasks {
        #[cfg(not(target_arch = "wasm32"))]
        let result = block_on(future::poll_once(&mut read.task));
        #[cfg(target_arch = "wasm32")]
        let result = read.result.try_recv().ok();
        let Some(result) = result else {
            pending.push(read);
            continue;
        };

        let current_generation = world
            .resource::<DocumentRegistry<UsdDocument>>()
            .host(read.doc)
            .map(|host| host.generation());
        let stage_current = world
            .resource::<Assets<UsdStageAsset>>()
            .get(read.stage_id)
            .is_some_and(|asset| std::sync::Arc::ptr_eq(&asset.projection_plan, &read.stage_plan));
        let mut retry = false;
        {
            let mut state = world.resource_mut::<UsdViewportState>();
            let Some(session) = state.session_mut(read.preview) else {
                continue;
            };
            if session.doc != read.doc || session.text.request != read.request {
                continue;
            }
            let current = stage_current
                && session.stage_handle().map(Handle::id) == Some(read.stage_id)
                && current_generation == Some(read.generation)
                && session.text.requested_generation == Some(read.generation);
            session.text.loading = false;
            if !current {
                retry = true;
            } else {
                match result {
                    Ok((authored, composed)) => {
                        session.text.authored = Some(authored);
                        session.text.composed = Some(composed);
                        session.text.displayed_generation = Some(read.generation);
                        session.text.error = None;
                    }
                    Err(error) => session.text.error = Some(error),
                }
            }
        }
        if retry {
            request_preview_text_read(world, read.preview);
        }
    }
    world.resource_mut::<PendingUsdPreviewTextReads>().tasks = pending;
}

/// Bind a browser-admitted document to its document-scoped preview lease and
/// focus its identifiable USD view tab. The document and root edit target
/// remain explicit, while repeated clicks reuse the same document and view.
fn on_usd_document_ready(
    trigger: On<lunco_usd_core::commands::UsdDocumentReady>,
    registry: Res<DocumentRegistry<UsdDocument>>,
    mut viewport: ResMut<UsdViewportState>,
    workspace: Option<Res<WorkspaceResource>>,
    mut commands: Commands,
) {
    let doc = trigger.event().doc;
    let preview = viewport
        .preview_for_document(doc)
        .unwrap_or_else(|| UsdPreviewId::for_document(doc));
    let suppressed = viewport.take_auto_preview_suppression(doc);
    let open_preview = !suppressed && !viewport.preview_was_explicitly_closed(doc);
    // Keep USD's two editor surfaces paired: the native 3D preview is the
    // composed/edit-target view, while the source tab is the lossless USDA
    // text view used for inspection and explicit text edits. Resolve the
    // source tab from the document's canonical origin instead of from a tab
    // title or the active scene path.
    if let (Some(path), Some(workspace)) = (
        registry
            .host(doc)
            .and_then(|host| host.document().origin().canonical_path())
            .map(std::path::Path::to_path_buf),
        workspace.as_deref(),
    ) {
        if let Some(root) = workspace
            .twins()
            .map(|(_, twin)| &twin.root)
            .filter(|root| path.strip_prefix(root).is_ok())
            .max_by_key(|root| root.components().count())
        {
            if let Ok(relative) = path.strip_prefix(root) {
                commands.trigger(OpenTwinSource {
                    twin_root: root.to_string_lossy().into_owned(),
                    relative_path: relative.to_string_lossy().into_owned(),
                    pinned: false,
                    focus: Some(false),
                    line: None,
                });
            }
        }
    }
    if open_preview {
        commands.trigger(OpenUsdPreview {
            preview,
            doc_id: doc,
            edit_target: LayerId::root(),
        });
    }
}

/// Return true when a preview's authoritative USD projection inputs changed.
///
/// The readiness reconciler is not a render-loop scan. It wakes for session
/// lifecycle changes and for the same USD queue/mesh markers owned by
/// `lunco-usd-bevy`; removal readers are drained here so a completed async mesh
/// also wakes the state transition.
fn preview_projection_inputs_changed(
    revision: Option<Res<UsdStageRevision>>,
    registry: Res<DocumentRegistry<UsdDocument>>,
    backed: Res<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    changed: Query<
        (),
        Or<(
            Added<UsdSceneProjected>,
            Changed<UsdSceneProjected>,
            Added<UsdSceneAwaitingStage>,
            Changed<UsdSceneAwaitingStage>,
            Added<UsdSceneProjectionQueued>,
            Changed<UsdSceneProjectionQueued>,
            Added<UsdSceneGeometryPending>,
            Changed<UsdSceneGeometryPending>,
            Added<UsdSceneProjectionFailed>,
            Changed<UsdSceneProjectionFailed>,
        )>,
    >,
    paths: Res<lunco_core::ComponentChanges<UsdPrimPath>>,
    mut removed_awaiting: RemovedComponents<UsdSceneAwaitingStage>,
    mut removed_queued: RemovedComponents<UsdSceneProjectionQueued>,
    mut removed_meshes: RemovedComponents<UsdSceneGeometryPending>,
    mut removed_failures: RemovedComponents<UsdSceneProjectionFailed>,
) -> bool {
    // `UsdViewportState` also stores camera orbit/focus data. Its change tick
    // must not wake this structural scan when a user merely navigates a view.
    // The existing USD projection revision is the event-like signal for live
    // stage edits; marker changes cover the bounded queue and async mesh fence.
    let removed_awaiting = removed_awaiting.read().next().is_some();
    let removed_queued = removed_queued.read().next().is_some();
    let removed_meshes = removed_meshes.read().next().is_some();
    let removed_failures = removed_failures.read().next().is_some();
    revision.is_some_and(|revision| revision.is_changed())
        || registry.is_changed()
        || backed.is_changed()
        || !changed.is_empty()
        || paths.is_changed()
        || removed_awaiting
        || removed_queued
        || removed_meshes
        || removed_failures
}

/// Reconcile each preview lease's generation against the completed USD visual
/// projection. Document sync owns generation changes; this UI owner only marks
/// a generation ready after the preview root and every projected descendant
/// have cleared the USD visual queue and CPU mesh phase.
fn reconcile_preview_projection_state(
    mut state: ResMut<UsdViewportState>,
    mut commands: Commands,
    registry: Res<DocumentRegistry<UsdDocument>>,
    backed: Res<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    roots: Query<
        (
            Entity,
            &UsdPrimPath,
            Has<UsdSceneProjected>,
            Has<UsdSceneProjectionFailed>,
            Has<UsdSceneAwaitingStage>,
            Has<UsdSceneProjectionQueued>,
            Has<UsdSceneGeometryPending>,
        ),
        With<UsdPreviewOnly>,
    >,
    index: Res<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    prims: Query<(
        Has<UsdSceneProjected>,
        Has<UsdSceneAwaitingStage>,
        Has<UsdSceneProjectionQueued>,
        Has<UsdSceneGeometryPending>,
        Has<UsdSceneProjectionFailed>,
    )>,
    parents: Query<&ChildOf>,
) {
    let sessions: Vec<_> = state
        .sessions()
        .filter_map(|session| {
            Some((
                session.id(),
                session.doc(),
                session.scene_root(),
                session.stage_handle()?.id(),
            ))
        })
        .collect();

    for (preview, doc, root, stage_id) in sessions {
        let root_ready = roots.get(root).is_ok_and(
            |(_, path, synced, failed, awaiting, queued, mesh_pending)| {
                path.stage_handle.id() == stage_id
                    && synced
                    && !failed
                    && !awaiting
                    && !queued
                    && !mesh_pending
            },
        );
        let descendants_ready = root_ready
            && index
                .stage_prims(stage_id)
                // A preview normally reuses the active Twin's deduplicated
                // stage asset. Restrict the fence to this preview root before
                // checking readiness; entities from the live Twin have the
                // same stage id but are outside this session's ownership.
                .filter(|(_, entity)| is_preview_entity(*entity, root, &parents))
                .filter_map(|(_, entity)| prims.get(entity).ok())
                .all(|(synced, awaiting, queued, mesh_pending, failed)| {
                    synced && !awaiting && !queued && !mesh_pending && !failed
                });
        let generation = registry
            .host(doc)
            .map(|host| host.document().generation())
            .filter(|generation| {
                backed.applied_stage_generation(doc, stage_id) == Some(*generation)
                    && backed.synced_generation(doc) == Some(*generation)
            });
        let Some(session) = state.session_mut(preview) else {
            continue;
        };
        if let Some(generation) = generation.filter(|_| descendants_ready) {
            if !session.projection_ready || session.projected_generation != generation {
                session.projected_generation = generation;
                session.projection_ready = true;
                commands.queue(move |world: &mut World| request_preview_text_read(world, preview));
            }
        } else {
            session.projection_ready = false;
            session.projected_generation = 0;
        }
    }
}

fn on_viewport_measured(
    trigger: On<UsdViewportMeasured>,
    rects: Res<PanelRects>,
    mut gate: ResMut<ScenePickGate>,
    mut state: ResMut<UsdViewportState>,
    mut visibility: ResMut<UsdPreviewFrameVisibility>,
    budget: Res<UsdPreviewRenderBudget>,
    mut cameras: Query<&mut Camera>,
) {
    let event = trigger.event();
    gate.record_scene_leaf(
        SceneTarget::Offscreen(USD_VIEWPORT_PANEL_ID),
        event.over_scene,
    );
    let interactive_rect = event.visible.then_some(event.image_rect).flatten();
    if state
        .view(event.view)
        .is_some_and(|view| view.interactive_rect() != interactive_rect)
    {
        if let Some(view) = state.view_mut(event.view) {
            view.interactive_rect = interactive_rect;
        }
    }
    if event.visible {
        if let Some(rect) = event
            .image_rect
            .or_else(|| rects.get(USD_VIEWPORT_PANEL_ID))
        {
            mark_view_visible(
                &state,
                event.view,
                rect.size,
                &mut visibility,
                &budget,
                &mut cameras,
            );
        }
    }
}

fn on_preview_view_measured(
    trigger: On<UsdPreviewViewMeasured>,
    rects: Res<PanelRects>,
    mut state: ResMut<UsdViewportState>,
    mut gate: ResMut<ScenePickGate>,
    mut visibility: ResMut<UsdPreviewFrameVisibility>,
    budget: Res<UsdPreviewRenderBudget>,
    mut cameras: Query<&mut Camera>,
) {
    let event = trigger.event();
    gate.record_scene_leaf(
        SceneTarget::Offscreen(USD_VIEWPORT_PANEL_ID),
        event.over_scene,
    );
    let interactive_rect = event.visible.then_some(event.image_rect).flatten();
    if state
        .view(event.view)
        .is_some_and(|view| view.interactive_rect() != interactive_rect)
    {
        if let Some(view) = state.view_mut(event.view) {
            view.interactive_rect = interactive_rect;
        }
    }
    if event.visible {
        if let Some(rect) = event
            .image_rect
            .or_else(|| rects.get_instance(USD_PREVIEW_VIEW_PANEL_ID, event.view.0))
        {
            mark_view_visible(
                &state,
                event.view,
                rect.size,
                &mut visibility,
                &budget,
                &mut cameras,
            );
        }
    }
}

fn mark_view_visible(
    state: &UsdViewportState,
    id: UsdPreviewViewId,
    requested: UVec2,
    visibility: &mut UsdPreviewFrameVisibility,
    budget: &UsdPreviewRenderBudget,
    cameras: &mut Query<&mut Camera>,
) {
    if visibility.views.contains(&id) {
        return;
    }
    let Some(view) = state.view(id) else {
        return;
    };
    let Ok(mut camera) = cameras.get_mut(view.camera()) else {
        return;
    };
    let Some(target) = bounded_view_size(requested, budget) else {
        if camera.is_active {
            camera.is_active = false;
        }
        return;
    };
    let pixels = u64::from(target.x) * u64::from(target.y);
    if visibility.pixels.saturating_add(pixels) > budget.max_total_pixels {
        if camera.is_active {
            camera.is_active = false;
        }
        return;
    }
    if !camera.is_active {
        camera.is_active = true;
    }
    visibility.views.insert(id);
    visibility.pixels = visibility.pixels.saturating_add(pixels);
}

fn on_viewport_orbit_input(
    trigger: On<UsdViewportOrbitInput>,
    mut state: ResMut<UsdViewportState>,
    mut cameras: Query<(&mut Transform, &mut Projection)>,
) {
    let input = trigger.event();
    if input.drag == Vec2::ZERO && input.pan == Vec2::ZERO && input.scroll_y == 0.0 {
        return;
    }
    let Some(camera) = state.view(input.view).map(|view| view.camera) else {
        return;
    };
    let Ok((mut transform, mut projection)) = cameras.get_mut(camera) else {
        return;
    };
    let Some(view) = state.view_mut(input.view) else {
        return;
    };
    let perspective_fov = match &*projection {
        Projection::Perspective(projection) => Some(projection.fov),
        Projection::Orthographic(_) => None,
        Projection::Custom(_) => None,
    };
    if input.pan != Vec2::ZERO
        && !view.orbit.apply_pan(
            [input.pan.x, input.pan.y],
            Vec2::new(input.viewport_size.x, input.viewport_size.y),
            perspective_fov,
            view.projection,
            view.orthographic_scale,
        )
    {
        return;
    }
    if input.drag != Vec2::ZERO {
        view.orbit.apply_drag([input.drag.x, input.drag.y]);
    }
    if input.scroll_y != 0.0 {
        match view.projection {
            UsdPreviewProjection::Perspective => view.orbit.apply_zoom(input.scroll_y),
            UsdPreviewProjection::Orthographic => {
                let factor = view.orbit.zoom_factor(input.scroll_y);
                view.orthographic_scale = (view.orthographic_scale * factor).clamp(
                    view.orbit.min_orthographic_scale,
                    view.orbit.max_orthographic_scale,
                );
            }
        }
    }
    view.auto_frame = false;
    *transform = view.orbit.transform();
    if let Projection::Orthographic(projection) = &mut *projection {
        projection.scale = view.orthographic_scale;
    }
}

// ─────────────────────────────────────────────────────────────────────
// Session render resources
// ─────────────────────────────────────────────────────────────────────

/// Allocate one isolated preview session. OpenUSD stage loading and composition
/// remain in the existing asset/projection pipeline; this function owns only
/// Bevy presentation resources and is called after the document coordinates
/// have been admitted by `viewport_twin_coords`.
fn create_preview_session(
    world: &mut World,
    id: UsdPreviewId,
    doc: DocumentId,
    edit_target: LayerId,
    stage: UsdPreviewStage,
    render_layer: usize,
    primary_view: UsdPreviewViewId,
) -> Option<UsdPreviewSession> {
    if !world.contains_resource::<Assets<Image>>() {
        return None;
    }

    let preview_layers = RenderLayers::layer(render_layer);

    let scene_root = world
        .commands()
        .spawn((
            Transform::default(),
            Visibility::default(),
            Name::new(format!("UsdPreviewRoot-{}", id.0)),
            // Preview-only: usd-sim/usd-avian walk ChildOf up from each
            // candidate prim and bail when they reach this marker, so
            // the preview stage never spawns an Embodiment Camera3d into
            // the workbench window (which would cause camera-order
            // ambiguity + gizmo warnings every frame) or activate
            // wheel physics / FSW.
            UsdPreviewOnly,
            // Render-layer seed — `propagate_preview_render_layer` copies it
            // down to every descendant so newly spawned USD prims join this
            // session and cannot leak into another preview or the mission.
            preview_layers,
        ))
        .id();

    world.flush();

    Some(UsdPreviewSession::new(
        id,
        doc,
        edit_target,
        scene_root,
        stage,
        render_layer,
        primary_view,
    ))
}

/// Allocate one presentation view over an existing session. This function
/// never creates a scene root or stage handle: those belong to the session and
/// are deliberately shared by every view.
fn create_preview_view(
    world: &mut World,
    preview: UsdPreviewId,
    view: UsdPreviewViewId,
    render_layer: usize,
    profile: RenderQualityProfile,
) -> Option<(UsdPreviewView, UsdPreviewRenderTarget)> {
    if view.0 == 0 || !world.contains_resource::<Assets<Image>>() {
        return None;
    }

    let image = {
        let image = make_target_image(PLACEHOLDER_WIDTH, PLACEHOLDER_HEIGHT);
        world.resource_mut::<Assets<Image>>().add(image)
    };
    let tex_id = world
        .get_resource_mut::<EguiUserTextures>()
        .map(|mut tex| tex.add_image(EguiTextureHandle::Strong(image.clone())));
    let preview_layers = RenderLayers::layer(render_layer);
    // Preview cameras use the same renderer-owned look as an unauthored scene
    // camera. The explicit profile supplies the exposure that matches the
    // graphics light; relying on Bevy's implicit exposure against the canonical
    // lunar sun overexposes the USD assembly before any authored camera opinion.
    let (mut camera_intent, exposure) = scene_camera_look_with_profile(None, profile);
    if !profile.editor_camera_bloom_enabled {
        camera_intent.bloom = None;
        camera_intent.hdr = false;
    }
    let mut commands = world.commands();
    let camera = commands
        .spawn((
            camera_intent,
            exposure,
            GraphicsCameraDefaults,
            lunco_render::EditorPreviewCamera,
            AmbientLight {
                color: Color::WHITE,
                brightness: profile.editor_preview_illuminance * 0.18,
                ..default()
            },
            Camera3d::default(),
            Camera {
                clear_color: ClearColorConfig::Custom(Color::srgb(0.10, 0.10, 0.12)),
                order: render_layer as isize,
                // A view becomes active only when its panel paints. This
                // avoids rendering parked/hidden tabs and gives the dock one
                // authoritative visibility boundary.
                is_active: false,
                ..default()
            },
            RenderTarget::Image(ImageRenderTarget::from(image.clone())),
            OrbitCamera::default().transform(),
            preview_layers.clone(),
            Name::new(format!("UsdPreviewCamera-{}-{}", preview.0, view.0)),
        ))
        .id();
    commands
        .entity(camera)
        .insert(lunco_render::camera::SceneViewDemand {
            source: camera,
            output: lunco_render::camera::SceneViewOutput::Preview { id: view.0 },
        });
    let light = commands
        .spawn((
            DirectionalLight {
                illuminance: profile.editor_preview_illuminance,
                shadow_maps_enabled: false,
                ..default()
            },
            EditorPreviewLight {
                illuminance_scale: 1.0,
            },
            bevy::light::CascadeShadowConfigBuilder {
                num_cascades: 1,
                minimum_distance: 0.001,
                maximum_distance: OrbitCamera::default().distance * 3.0,
                ..default()
            }
            .build(),
            Transform::from_xyz(5.0, 10.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
            preview_layers,
            Name::new(format!("UsdPreviewSun-{}-{}", preview.0, view.0)),
        ))
        .id();
    // A physical lunar scene can legitimately have near-black shadow cores,
    // but an editor preview must still expose the shape of an assembly. This
    // presentation-only, shadow-free fill is scoped to this view's render
    // layer and tracked in the view state so its lifecycle is deterministic.
    let fill_light = commands
        .spawn((
            DirectionalLight {
                color: Color::WHITE,
                illuminance: profile.editor_preview_illuminance * 0.4,
                shadow_maps_enabled: false,
                ..default()
            },
            EditorPreviewLight {
                illuminance_scale: 0.4,
            },
            Transform::from_xyz(-5.0, -4.0, -5.0).looking_at(Vec3::ZERO, Vec3::Y),
            RenderLayers::layer(render_layer),
            Name::new(format!("UsdPreviewFill-{}-{}", preview.0, view.0)),
        ))
        .id();
    world.flush();
    Some((
        UsdPreviewView::new(view, preview, camera, light, fill_light),
        UsdPreviewRenderTarget { image, tex_id },
    ))
}

/// Camera-local ambient fill exposes every face without changing the mission's
/// environment. One view-sized key shadow gives depth without a lunar scene's
/// cascade range; parked tabs retain no shadow pass.
fn sync_preview_lighting(
    state: Res<UsdViewportState>,
    settings: Res<RenderingQualitySettings>,
    mut cameras: Query<(&Camera, &mut AmbientLight)>,
    mut lights: Query<(&mut DirectionalLight, &mut bevy::light::CascadeShadowConfig)>,
) {
    let Ok(profile) = settings.validated_profile() else {
        return;
    };
    for view in state.views() {
        let Ok((camera, mut ambient)) = cameras.get_mut(view.camera) else {
            continue;
        };
        let brightness = profile.editor_preview_illuminance * 0.18;
        if ambient.brightness != brightness {
            ambient.brightness = brightness;
        }
        let Ok((mut light, mut cascades)) = lights.get_mut(view.light) else {
            continue;
        };
        if light.shadow_maps_enabled != camera.is_active {
            light.shadow_maps_enabled = camera.is_active;
        }
        // CAD detail needs millimetre bias rather than the terrain profile's
        // metre-scale bias. These values are presentation, not USD physics.
        if light.shadow_depth_bias != 0.02 {
            light.shadow_depth_bias = 0.02;
        }
        if light.shadow_normal_bias != 2.0 {
            light.shadow_normal_bias = 2.0;
        }
        let far = (view.orbit.distance + view.orthographic_scale) * 3.0;
        if cascades.bounds.len() != 1 || cascades.bounds[0] != far {
            *cascades = bevy::light::CascadeShadowConfigBuilder {
                num_cascades: 1,
                minimum_distance: 0.001,
                maximum_distance: far,
                ..default()
            }
            .build();
        }
    }
}

/// Frame a newly projected view around the actual visual bounds of its USD
/// subtree. The bounds are Bevy's computed [`Aabb`]s, so this uses the same
/// render geometry that the camera will draw rather than re-reading USD or
/// inventing per-asset camera poses.
fn frame_preview_views(
    mut state: ResMut<UsdViewportState>,
    q_children: Query<&Children>,
    q_added_bounds: Query<Entity, Or<(Added<Aabb>, Added<Mesh3d>)>>,
    q_bounds: Query<(
        &GlobalTransform,
        &Aabb,
        Option<&InheritedVisibility>,
        Option<&Visibility>,
    )>,
    prims: Res<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    mut q_cameras: Query<(&mut Transform, &mut Projection)>,
) {
    let scan_all = state.is_changed();
    if !scan_all && q_added_bounds.is_empty() {
        return;
    }

    let pending: Vec<_> = state
        .views()
        .filter(|view| view.auto_frame)
        .filter_map(|view| {
            state.session(view.preview()).map(|session| {
                (
                    view.id,
                    view.camera,
                    session.scene_root(),
                    view.frame_target.clone(),
                )
            })
        })
        .collect();

    for (view_id, camera, root, frame_target) in pending {
        if !scan_all
            && !q_added_bounds
                .iter()
                .any(|entity| is_descendant_of(entity, root, &q_children))
        {
            continue;
        }
        let bounds_root = if let Some(path) = frame_target.as_deref() {
            let Some(stage_id) = state
                .view(view_id)
                .and_then(|view| state.session(view.preview()))
                .and_then(UsdPreviewSession::stage_handle)
                .map(Handle::id)
            else {
                continue;
            };
            let Some(entity) = prims
                .in_stage(stage_id, path)
                .iter()
                .copied()
                .find(|entity| is_descendant_of(*entity, root, &q_children))
            else {
                // Keep the target pending until the exact prim is projected;
                // framing the whole assembly here would hide a stale path.
                continue;
            };
            entity
        } else {
            root
        };
        let Some((center, radius)) = preview_visual_bounds(bounds_root, &q_children, &q_bounds)
        else {
            continue;
        };
        let Ok((mut transform, mut projection)) = q_cameras.get_mut(camera) else {
            continue;
        };
        let Some(view) = state.view_mut(view_id) else {
            continue;
        };
        let distance = match (&mut *projection, view.projection) {
            (Projection::Perspective(projection), UsdPreviewProjection::Perspective) => {
                let vertical = (projection.fov * 0.5).tan();
                let horizontal = vertical * projection.aspect_ratio.max(f32::EPSILON);
                let half_fov_tangent = vertical.min(horizontal).max(f32::EPSILON);
                (radius / half_fov_tangent * 1.2)
                    .clamp(view.orbit.min_distance, view.orbit.max_distance)
            }
            (Projection::Orthographic(projection), UsdPreviewProjection::Orthographic) => {
                projection.scaling_mode = bevy::camera::ScalingMode::FixedVertical {
                    viewport_height: 2.0,
                };
                view.orthographic_scale = (radius * 1.2).max(0.01);
                projection.scale = view.orthographic_scale;
                (radius * 3.0).clamp(view.orbit.min_distance, view.orbit.max_distance)
            }
            _ => continue,
        };
        view.orbit.target = center;
        view.orbit.distance = distance;
        *transform = view.orbit.transform();
        view.auto_frame = false;
        view.frame_target = None;
    }
}

fn is_descendant_of(entity: Entity, ancestor: Entity, q_children: &Query<&Children>) -> bool {
    let mut stack = vec![ancestor];
    while let Some(parent) = stack.pop() {
        let Ok(children) = q_children.get(parent) else {
            continue;
        };
        for child in children.iter() {
            if child == entity {
                return true;
            }
            stack.push(child);
        }
    }
    false
}

fn preview_visual_bounds(
    root: Entity,
    q_children: &Query<&Children>,
    q_bounds: &Query<(
        &GlobalTransform,
        &Aabb,
        Option<&InheritedVisibility>,
        Option<&Visibility>,
    )>,
) -> Option<(Vec3, f32)> {
    let mut stack = vec![root];
    let mut min = Vec3A::splat(f32::INFINITY);
    let mut max = Vec3A::splat(f32::NEG_INFINITY);
    let mut found = false;

    while let Some(entity) = stack.pop() {
        if let Ok((global, aabb, inherited, visibility)) = q_bounds.get(entity)
            && inherited.is_none_or(|visible| visible.get())
            && !matches!(visibility, Some(Visibility::Hidden))
        {
            for x in [-1.0, 1.0] {
                for y in [-1.0, 1.0] {
                    for z in [-1.0, 1.0] {
                        let local = aabb.center + aabb.half_extents * Vec3A::new(x, y, z);
                        let world = global.affine().transform_point3a(local);
                        if world.is_finite() {
                            min = min.min(world);
                            max = max.max(world);
                            found = true;
                        }
                    }
                }
            }
        }
        if let Ok(children) = q_children.get(entity) {
            stack.extend(children.iter());
        }
    }

    if !found {
        return None;
    }
    let center = Vec3::from((min + max) * 0.5);
    let radius = (Vec3::from(max - min) * 0.5).length().max(0.5);
    Some((center, radius))
}

/// Push each session's render layer onto every descendant of its root that
/// doesn't yet have a `RenderLayers` component.
///
/// `sync_usd_visuals` (in `lunco-usd-bevy`) spawns child prim entities
/// without `RenderLayers`, which means they default to layer 0 and
/// would otherwise show up in the live workbench window. Walking from
/// each root and inserting that session's layer on missing-RenderLayers
/// descendants gives us hierarchical scoping without modifying USD.
///
/// Entities that already have a `RenderLayers` (e.g. the camera, the
/// light, anything explicitly tagged elsewhere) are left alone — we
/// only seed the default-layer ones to prevent leakage.
fn propagate_preview_render_layer(
    state: Res<UsdViewportState>,
    q_children: Query<&Children>,
    q_has_layers: Query<(), With<RenderLayers>>,
    hierarchy: Res<lunco_core::ComponentChanges<ChildOf>>,
    mut commands: Commands,
) {
    // Only re-walk the preview subtree when there's something new to seed:
    // either a session was opened/closed/focused (`state` changed this frame) or
    // some entity was newly parented (USD prims spawn incrementally as the
    // stage loads). Once the scene is static this DFS does no work.
    if !state.is_changed() && !hierarchy.is_changed() {
        return;
    }
    let _span = bevy::log::info_span!(
        "usd_preview_render_layer_propagation",
        previews = state.session_count()
    )
    .entered();

    for session in state.sessions() {
        let preview_layers = RenderLayers::layer(session.render_layer);
        // Iterative DFS over one preview session. USD scenes are shallow
        // (tens-to-hundreds of prims), so a small local stack is sufficient.
        let mut stack: Vec<Entity> = Vec::with_capacity(32);
        if let Ok(children) = q_children.get(session.scene_root) {
            for child in children.iter() {
                stack.push(child);
            }
        }
        while let Some(entity) = stack.pop() {
            if q_has_layers.get(entity).is_err() {
                commands.entity(entity).try_insert(preview_layers.clone());
            }
            if let Ok(children) = q_children.get(entity) {
                for child in children.iter() {
                    stack.push(child);
                }
            }
        }
    }
}

/// Park preview cameras whose exact Visual tab is not visible. Visible cameras
/// stay active across frames; panel measurements admit each into the per-frame
/// pixel budget without toggling Bevy change detection on every frame.
fn reset_preview_view_visibility(
    snapshot: Option<Res<WorkbenchSnapshot>>,
    state: Res<UsdViewportState>,
    mut visibility: ResMut<UsdPreviewFrameVisibility>,
    mut cameras: Query<&mut Camera>,
) {
    visibility.views.clear();
    visibility.pixels = 0;
    for view in state.views() {
        let visible = snapshot
            .as_deref()
            .is_some_and(|snapshot| preview_view_is_visible(snapshot, &state, view.id()));
        if !visible {
            if let Ok(mut camera) = cameras.get_mut(view.camera()) {
                if camera.is_active {
                    camera.is_active = false;
                }
            }
        }
    }
}

fn preview_view_is_visible(
    snapshot: &WorkbenchSnapshot,
    state: &UsdViewportState,
    view_id: UsdPreviewViewId,
) -> bool {
    let Some(view) = state.view(view_id) else {
        return false;
    };
    if view.mode() != UsdPreviewViewMode::Visual {
        return false;
    }
    (state.focused_view_id() == Some(view_id) && snapshot.is_panel_visible(USD_VIEWPORT_PANEL_ID))
        || snapshot.is_tab_visible(TabId::instance(USD_PREVIEW_VIEW_PANEL_ID, view_id.0))
}

/// Use panel demand to mount a restored preview.
fn on_preview_view_presented(trigger: On<UsdPreviewViewPresented>, mut commands: Commands) {
    let view = trigger.event().view;
    commands.queue(move |world: &mut World| {
        let state = world.resource::<UsdViewportState>();
        let Some(session) = state
            .view(view)
            .and_then(|view| state.session(view.preview()))
        else {
            return;
        };
        if matches!(session.stage, UsdPreviewStage::WaitingForView) {
            let preview = session.id();
            mount_preview_session(world, preview);
        }
    });
}

/// Apply persisted presentation settings after the requested preview camera
/// and view state have both been created.
fn apply_restored_preview_view_settings(
    mut state: ResMut<UsdViewportState>,
    mut cameras: Query<(&mut Transform, &mut Projection)>,
) {
    let pending = state.pending_restore_views();
    for id in pending {
        let Some(camera) = state.view(id).map(UsdPreviewView::camera) else {
            continue;
        };
        let Ok((mut transform, mut projection)) = cameras.get_mut(camera) else {
            continue;
        };
        let Some(settings) = state.take_restore_settings(id) else {
            continue;
        };
        let Some(view) = state.view_mut(id) else {
            continue;
        };
        if let Err(error) = settings.apply(view) {
            bevy::log::warn!("[UsdPreviewRestore] view {}: {error}", id.0);
            continue;
        }
        *transform = view.orbit.transform();
        *projection = preview_projection(view.projection, view.orthographic_scale);
    }
}

/// Resize visible offscreen render Images to match their panel rects.
///
/// Each active panel writes its view-specific rect during the egui pass. This
/// system reads the previous pass and resizes only those visible views. The
/// Image handle stays valid, so texture registration and render targets remain
/// stable while only the wgpu texture dimensions change.
fn resize_viewport_image(
    // `Option` so the system is headless-safe — `PanelRects` is owned by
    // the workbench UI plugin, absent in lifecycle / headless tests.
    rects: Option<Res<PanelRects>>,
    state: Res<UsdViewportState>,
    render_targets: Res<UsdPreviewRenderTargets>,
    budget: Res<UsdPreviewRenderBudget>,
    snapshot: Option<Res<WorkbenchSnapshot>>,
    images: Option<ResMut<Assets<Image>>>,
    mut last_applied: Local<HashMap<UsdPreviewViewId, UVec2>>,
) {
    let (Some(rects), Some(mut images)) = (rects, images) else {
        return;
    };
    for view in state.views() {
        if !snapshot
            .as_deref()
            .is_some_and(|snapshot| preview_view_is_visible(snapshot, &state, view.id()))
        {
            continue;
        }
        let rect = if state.focused_view_id() == Some(view.id()) {
            rects
                .get(USD_VIEWPORT_PANEL_ID)
                .or_else(|| rects.get_instance(USD_PREVIEW_VIEW_PANEL_ID, view.id().0))
        } else {
            rects.get_instance(USD_PREVIEW_VIEW_PANEL_ID, view.id().0)
        };
        let Some(requested) = view.interactive_rect.or(rect).map(|rect| rect.size) else {
            continue;
        };
        let Some(target) = bounded_view_size(requested, &budget) else {
            continue;
        };
        let previous = last_applied.get(&view.id()).copied().unwrap_or(UVec2::ZERO);
        let first_apply = previous.x == 0 || previous.y == 0;
        let dx = target.x.abs_diff(previous.x);
        let dy = target.y.abs_diff(previous.y);
        if !first_apply && dx < RESIZE_DELTA_PX && dy < RESIZE_DELTA_PX {
            continue;
        }
        let Some(render_target) = render_targets.get(view.id()) else {
            continue;
        };
        if let Some(mut image) = images.get_mut(&render_target.image) {
            image.resize(Extent3d {
                width: target.x.max(1),
                height: target.y.max(1),
                depth_or_array_layers: 1,
            });
            last_applied.insert(view.id(), target);
        }
    }
}

/// Bound one visible view's render target by the presentation budget while
/// preserving its aspect ratio as closely as integer dimensions allow.
/// Invalid zero-valued limits produce no target; they are configuration errors,
/// not a reason to allocate an unbounded image.
fn bounded_view_size(requested: UVec2, budget: &UsdPreviewRenderBudget) -> Option<UVec2> {
    if budget.max_view_dimension == 0 || budget.max_view_pixels == 0 || budget.max_total_pixels == 0
    {
        return None;
    }

    let mut size = UVec2::new(
        requested.x.max(1).min(budget.max_view_dimension),
        requested.y.max(1).min(budget.max_view_dimension),
    );
    let pixels = u64::from(size.x) * u64::from(size.y);
    if pixels <= budget.max_view_pixels {
        return Some(size);
    }

    let scale = (budget.max_view_pixels as f64 / pixels as f64).sqrt();
    size.x = ((size.x as f64 * scale).floor() as u32).max(1);
    size.y = ((size.y as f64 * scale).floor() as u32).max(1);
    while u64::from(size.x) * u64::from(size.y) > budget.max_view_pixels {
        if size.x >= size.y && size.x > 1 {
            size.x -= 1;
        } else if size.y > 1 {
            size.y -= 1;
        } else {
            break;
        }
    }
    Some(size)
}

/// Construct a render-target image with sensible defaults
/// (Bgra8UnormSrgb, RENDER_ATTACHMENT).
fn make_target_image(width: u32, height: u32) -> Image {
    // `Image::new_target_texture` sets all three usage flags (incl.
    // RENDER_ATTACHMENT) and fills with zeros in 0.18, using
    // RenderAssetUsages::default(). We want a simple linear-RGBA
    // target — egui displays sRGB so Bgra8UnormSrgb keeps colours
    // right without an extra conversion pass.
    Image::new_target_texture(width, height, TextureFormat::Bgra8UnormSrgb, None)
}

fn preview_projection(mode: UsdPreviewProjection, orthographic_scale: f32) -> Projection {
    match mode {
        UsdPreviewProjection::Perspective => lunco_render::usd_default_perspective_projection(),
        UsdPreviewProjection::Orthographic => {
            Projection::Orthographic(bevy::camera::OrthographicProjection {
                near: 0.1,
                far: 1.0e6,
                scaling_mode: bevy::camera::ScalingMode::FixedVertical {
                    viewport_height: 2.0,
                },
                scale: orthographic_scale,
                ..bevy::camera::OrthographicProjection::default_3d()
            })
        }
    }
}

fn validated_preview_profile(world: &World) -> Result<RenderQualityProfile, String> {
    if !world.contains_resource::<Assets<Image>>() {
        return Err("USD preview rendering is unavailable in this host".to_string());
    }
    let settings = world
        .get_resource::<RenderingQualitySettings>()
        .ok_or_else(|| "Graphics quality settings are unavailable in this host".to_string())?;
    settings
        .validated_profile()
        .map_err(|reason| format!("invalid Graphics quality: {reason}"))
}

// ─────────────────────────────────────────────────────────────────────
// Preview session commands
// ─────────────────────────────────────────────────────────────────────

/// Open one explicit document and authored edit target in an isolated preview
/// session. Reopening the same `preview` id for its current document focuses
/// and updates that lease in place; another document replaces only that
/// explicit lease. Other sessions keep their roots, cameras, and stages
/// untouched.
#[on_command(OpenUsdPreview)]
fn on_open_usd_preview(trigger: On<OpenUsdPreview>, mut commands: Commands) {
    let command = trigger.event();
    let preview = command.preview;
    let doc = command.doc_id;
    let edit_target = command.edit_target.clone();
    commands.queue(move |world: &mut World| {
        if !world
            .resource::<DocumentRegistry<UsdDocument>>()
            .contains(doc)
        {
            report_preview_error(
                world,
                "usd-preview-open-failed",
                format!("document {doc} is not open"),
            );
            return;
        }
        if let Err(error) = preview_runtime_owner(world, doc) {
            report_preview_error(world, "usd-preview-open-failed", error);
            return;
        }
        let requested_view = world
            .resource_mut::<UsdViewportState>()
            .take_restore_primary_view(preview);
        let target_valid = world
            .resource::<DocumentRegistry<UsdDocument>>()
            .host(doc)
            .and_then(|host| host.document().authored_prim_exists(&edit_target, "/").ok())
            .is_some();
        if !target_valid {
            report_preview_error(
                world,
                "usd-preview-open-failed",
                format!(
                    "unknown edit target `{}` for document {doc}",
                    edit_target.as_str()
                ),
            );
        }
        if world
            .resource::<UsdViewportState>()
            .session(preview)
            .is_some_and(|session| session.doc() == doc)
        {
            let primary_view = {
                let mut state = world.resource_mut::<UsdViewportState>();
                if let Some(session) = state.session_mut(preview) {
                    session.edit_target = edit_target;
                }
                state.clear_preview_closed(doc);
                state.focus(preview);
                state.session(preview).map(UsdPreviewSession::primary_view)
            };
            focus_preview_document(world);
            if let Some(view) = primary_view {
                world.trigger(OpenTab {
                    kind: USD_PREVIEW_VIEW_PANEL_ID.as_str().to_owned(),
                    instance: view.0,
                });
            }
            if requested_view.is_none()
                && world
                    .resource::<UsdViewportState>()
                    .session(preview)
                    .is_some_and(|session| session.stage_handle().is_none())
            {
                mount_preview_session(world, preview);
            }
            return;
        }
        let preview_profile = match validated_preview_profile(world) {
            Ok(profile) => profile,
            Err(detail) => {
                report_preview_error(world, "usd-preview-open-failed", detail);
                return;
            }
        };
        let Some(render_layer) = world
            .resource::<UsdViewportState>()
            .render_layer_available_for(Some(preview))
        else {
            report_preview_error(
                world,
                "usd-preview-open-failed",
                "all preview render layers are in use".to_string(),
            );
            return;
        };
        let primary_view = if let Some(view) = requested_view {
            if view.0 == 0 || world.resource::<UsdViewportState>().view(view).is_some() {
                report_preview_error(
                    world,
                    "usd-preview-open-failed",
                    format!("USD preview view identity {} is unavailable", view.0),
                );
                return;
            }
            view
        } else if let Some(view) = world.resource_mut::<UsdViewportState>().reserve_view_id() {
            view
        } else {
            report_preview_error(
                world,
                "usd-preview-open-failed",
                "USD preview view identity space is exhausted".to_string(),
            );
            return;
        };
        remove_preview_session(world, preview);
        let stage = if requested_view.is_some() {
            UsdPreviewStage::WaitingForView
        } else {
            UsdPreviewStage::Unmounted
        };
        let Some(session) = create_preview_session(
            world,
            preview,
            doc,
            edit_target,
            stage,
            render_layer,
            primary_view,
        ) else {
            report_preview_error(
                world,
                "usd-preview-open-failed",
                "USD preview render resources could not be allocated".to_string(),
            );
            return;
        };
        world.resource_mut::<UsdViewportState>().insert(session);
        let Some((view, render_target)) =
            create_preview_view(world, preview, primary_view, render_layer, preview_profile)
        else {
            let _ = remove_preview_session(world, preview);
            report_preview_error(
                world,
                "usd-preview-open-failed",
                "USD preview view resources could not be allocated".to_string(),
            );
            return;
        };
        world
            .resource_mut::<UsdPreviewRenderTargets>()
            .insert(primary_view, render_target);
        if let Err(view) = world.resource_mut::<UsdViewportState>().insert_view(view) {
            despawn_preview_view(world, *view);
            let _ = remove_preview_session(world, preview);
            report_preview_error(
                world,
                "usd-preview-open-failed",
                format!("primary view {} could not be registered", primary_view.0),
            );
            return;
        }
        world
            .resource_mut::<UsdViewportState>()
            .clear_preview_closed(doc);
        focus_preview_document(world);
        world.trigger(OpenTab {
            kind: USD_PREVIEW_VIEW_PANEL_ID.as_str().to_owned(),
            instance: primary_view.0,
        });
        let claimed = world
            .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
            .claim_user(doc);
        if claimed {
            world.trigger(lunco_usd_bevy_twin::UsdDocumentUserOwned { doc });
        }
        if requested_view.is_none() {
            mount_preview_session(world, preview);
        }
    });
}

#[on_command(OpenUsdPreviewView)]
fn on_open_usd_preview_view(
    trigger: On<OpenUsdPreviewView>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event().clone();
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let outcome = (|| {
            let Some(render_layer) = world
                .resource::<UsdViewportState>()
                .session(command.preview)
                .map(UsdPreviewSession::render_layer)
            else {
                return Err(format!("preview {} is not open", command.preview.0));
            };
            if command.view.0 == 0
                || world
                    .resource::<UsdViewportState>()
                    .view(command.view)
                    .is_some()
            {
                return Err(format!(
                    "view {} is invalid or already open",
                    command.view.0
                ));
            }
            let profile = validated_preview_profile(world)?;
            let Some((view_state, render_target)) =
                create_preview_view(world, command.preview, command.view, render_layer, profile)
            else {
                return Err("USD preview view resources could not be allocated".to_string());
            };
            world
                .resource_mut::<UsdPreviewRenderTargets>()
                .insert(command.view, render_target);
            if let Err(view_state) = world
                .resource_mut::<UsdViewportState>()
                .insert_view(view_state)
            {
                despawn_preview_view(world, *view_state);
                return Err(format!("view {} could not be registered", command.view.0));
            }
            if let Some(doc) = world
                .resource::<UsdViewportState>()
                .session(command.preview)
                .map(UsdPreviewSession::doc)
            {
                world
                    .resource_mut::<UsdViewportState>()
                    .clear_preview_closed(doc);
            }
            world.trigger(OpenTab {
                kind: USD_PREVIEW_VIEW_PANEL_ID.as_str().to_owned(),
                instance: command.view.0,
            });
            Ok(Ack::with_data(
                OpId::new(),
                lunco_api_core::api_value!({
                    "preview": command.preview.0,
                    "view": command.view.0,
                    "action": "opened",
                }),
            ))
        })();
        if let Err(detail) = &outcome {
            report_preview_error(world, "usd-preview-view-open-failed", detail.clone());
        }
        finish_command_result(
            world,
            command_id,
            correlation_id,
            outcome,
            ApiErrorCode::CommandRejected,
        );
    });
}

#[on_command(FocusUsdPreview)]
fn on_focus_usd_preview(trigger: On<FocusUsdPreview>, mut commands: Commands) {
    let preview = trigger.event().preview;
    commands.queue(move |world: &mut World| {
        let primary_view = {
            let mut state = world.resource_mut::<UsdViewportState>();
            if !state.focus(preview) {
                None
            } else {
                state.session(preview).map(UsdPreviewSession::primary_view)
            }
        };
        if let Some(view) = primary_view {
            focus_preview_document(world);
            world.trigger(OpenTab {
                kind: USD_PREVIEW_VIEW_PANEL_ID.as_str().to_owned(),
                instance: view.0,
            });
        } else {
            report_preview_error(
                world,
                "usd-preview-focus-failed",
                format!("preview {} is not open", preview.0),
            );
        }
    });
}

/// Preview focus is document focus too: history, Save and Undo consume the
/// shared workspace cursor rather than a private USD-document selection.
fn focus_preview_document(world: &mut World) {
    let Some(doc) = world.resource::<UsdViewportState>().focused_doc() else {
        return;
    };
    if let Some(mut workspace) = world.get_resource_mut::<lunco_workspace::WorkspaceResource>()
        && workspace.active_document != Some(doc)
    {
        workspace.active_document = Some(doc);
    }
}

#[on_command(FocusUsdPreviewView)]
fn on_focus_usd_preview_view(
    trigger: On<FocusUsdPreviewView>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let view = trigger.event().view;
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let preview = world
            .resource::<UsdViewportState>()
            .view(view)
            .map(UsdPreviewView::preview);
        let outcome = match preview {
            Some(preview) if world.resource_mut::<UsdViewportState>().focus_view(view) => {
                focus_preview_document(world);
                world.trigger(OpenTab {
                    kind: USD_PREVIEW_VIEW_PANEL_ID.as_str().to_owned(),
                    instance: view.0,
                });
                Ok(Ack::with_data(
                    OpId::new(),
                    lunco_api_core::api_value!({
                        "preview": preview.0,
                        "view": view.0,
                        "action": "focused",
                    }),
                ))
            }
            _ => Err(format!("view {} is not open", view.0)),
        };
        if let Err(detail) = &outcome {
            report_preview_error(world, "usd-preview-view-focus-failed", detail.clone());
        }
        finish_command_result(
            world,
            command_id,
            correlation_id,
            outcome,
            ApiErrorCode::CommandRejected,
        );
    });
}

#[on_command(CloseUsdPreviewView)]
fn on_close_usd_preview_view(trigger: On<CloseUsdPreviewView>, mut commands: Commands) {
    let view = trigger.event().view;
    commands.queue(move |world: &mut World| {
        close_preview_view(world, view);
    });
}

#[on_command(CloseUsdPreview)]
fn on_close_usd_preview(trigger: On<CloseUsdPreview>, mut commands: Commands) {
    let preview = trigger.event().preview;
    commands.queue(move |world: &mut World| {
        let Some(doc) = remove_preview_session(world, preview) else {
            report_preview_error(
                world,
                "usd-preview-close-failed",
                format!("preview {} is not open", preview.0),
            );
            return;
        };
        if world
            .resource::<UsdViewportState>()
            .preview_for_document(doc)
            .is_none()
        {
            world
                .resource_mut::<UsdViewportState>()
                .mark_preview_closed(doc);
        }
    });
}

#[on_command(SetUsdPreviewViewMode)]
fn on_set_usd_preview_view_mode(trigger: On<SetUsdPreviewViewMode>, mut commands: Commands) {
    let command = trigger.event();
    let view = command.view;
    let mode = command.mode;
    commands.queue(move |world: &mut World| {
        let missing = {
            let mut state = world.resource_mut::<UsdViewportState>();
            if let Some(view_state) = state.view_mut(view) {
                view_state.mode = mode;
                false
            } else {
                true
            }
        };
        if missing {
            report_preview_error(
                world,
                "usd-preview-mode-failed",
                format!("view {} is not open", view.0),
            );
        }
    });
}

#[on_command(SetUsdPreviewTextLayer)]
fn on_set_usd_preview_text_layer(trigger: On<SetUsdPreviewTextLayer>, mut commands: Commands) {
    let command = trigger.event();
    let view = command.view;
    let layer = command.layer;
    commands.queue(move |world: &mut World| {
        let missing = {
            let mut state = world.resource_mut::<UsdViewportState>();
            if let Some(view_state) = state.view_mut(view) {
                view_state.text_layer = layer;
                false
            } else {
                true
            }
        };
        if missing {
            report_preview_error(
                world,
                "usd-preview-text-layer-failed",
                format!("view {} is not open", view.0),
            );
        }
    });
}

#[on_command(SetUsdPreviewProjection)]
fn on_set_usd_preview_projection(trigger: On<SetUsdPreviewProjection>, mut commands: Commands) {
    let command = trigger.event();
    let view = command.view;
    let projection = command.projection;
    commands.queue(move |world: &mut World| {
        let view_data = {
            let mut viewport = world.resource_mut::<UsdViewportState>();
            if let Some(view_state) = viewport.view_mut(view) {
                view_state.projection = projection;
                view_state.auto_frame = true;
                Some((view_state.camera, view_state.orthographic_scale))
            } else {
                None
            }
        };
        let Some((camera, scale)) = view_data else {
            report_preview_error(
                world,
                "usd-preview-projection-failed",
                format!("view {} is not open", view.0),
            );
            return;
        };
        let Some(mut camera_projection) = world.get_mut::<Projection>(camera) else {
            report_preview_error(
                world,
                "usd-preview-projection-failed",
                format!("view {} camera is unavailable", view.0),
            );
            return;
        };
        *camera_projection = preview_projection(projection, scale);
    });
}

#[on_command(FrameUsdPreviewView)]
fn on_frame_usd_preview_view(trigger: On<FrameUsdPreviewView>, mut commands: Commands) {
    let view = trigger.event().view;
    commands.queue(move |world: &mut World| {
        let missing = {
            let mut viewport = world.resource_mut::<UsdViewportState>();
            if let Some(view_state) = viewport.view_mut(view) {
                view_state.auto_frame = true;
                false
            } else {
                true
            }
        };
        if missing {
            report_preview_error(
                world,
                "usd-preview-frame-failed",
                format!("view {} is not open", view.0),
            );
        }
    });
}

#[on_command(FrameUsdPreviewSelection)]
fn on_frame_usd_preview_selection(trigger: On<FrameUsdPreviewSelection>, mut commands: Commands) {
    let command = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        let valid = world
            .resource::<UsdViewportState>()
            .view(command.view)
            .is_some_and(|view| view.preview() == command.preview);
        if !valid {
            report_preview_error(
                world,
                "usd-preview-frame-selection-failed",
                format!(
                    "view {} is not open for preview {}",
                    command.view.0, command.preview.0
                ),
            );
            return;
        }
        if command.path.is_empty() || !command.path.starts_with('/') {
            report_preview_error(
                world,
                "usd-preview-frame-selection-failed",
                "frame target must be an absolute USD prim path".to_string(),
            );
            return;
        }
        let mut viewport = world.resource_mut::<UsdViewportState>();
        let view = viewport
            .view_mut(command.view)
            .expect("preview view was validated above");
        view.frame_target = Some(command.path);
        view.auto_frame = true;
    });
}

fn preset_from_view(view: &UsdPreviewView, name: String) -> UsdInspectionPreset {
    UsdInspectionPreset {
        name,
        projection: view.projection,
        target: view.orbit.target.to_array(),
        yaw: view.orbit.yaw,
        pitch: view.orbit.pitch,
        distance: view.orbit.distance,
        orthographic_scale: view.orthographic_scale,
    }
}

fn apply_preset_to_view(view: &mut UsdPreviewView, preset: &UsdInspectionPreset) {
    view.projection = preset.projection;
    view.orbit.target = Vec3::from_array(preset.target);
    view.orbit.yaw = preset.yaw;
    view.orbit.pitch = preset
        .pitch
        .clamp(-view.orbit.pitch_clamp, view.orbit.pitch_clamp);
    view.orbit.distance = preset
        .distance
        .clamp(view.orbit.min_distance, view.orbit.max_distance);
    view.orthographic_scale = preset.orthographic_scale.clamp(
        view.orbit.min_orthographic_scale,
        view.orbit.max_orthographic_scale,
    );
    view.active_preset = Some(preset.name.clone());
}

#[on_command(SaveUsdInspectionPreset)]
fn on_save_usd_inspection_preset(trigger: On<SaveUsdInspectionPreset>, mut commands: Commands) {
    let command = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        let name = command.name.trim();
        if name.is_empty() || name.len() > 96 {
            report_preview_error(
                world,
                "usd-inspection-preset-save-failed",
                "preset name must be 1..=96 characters".to_string(),
            );
            return;
        }
        let Some(preset) = world
            .resource::<UsdViewportState>()
            .view(command.view)
            .map(|view| preset_from_view(view, name.to_string()))
        else {
            report_preview_error(
                world,
                "usd-inspection-preset-save-failed",
                format!("view {} is not open", command.view.0),
            );
            return;
        };
        let mut settings = world.resource_mut::<UsdInspectionSettings>();
        if let Some(existing) = settings
            .presets
            .iter_mut()
            .find(|existing| existing.name == preset.name)
        {
            *existing = preset.clone();
        } else if settings.presets.len() < 32 {
            settings.presets.push(preset.clone());
        } else {
            report_preview_error(
                world,
                "usd-inspection-preset-save-failed",
                "the persisted USD inspection preset limit (32) is reached".to_string(),
            );
            return;
        }
        if let Some(view) = world
            .resource_mut::<UsdViewportState>()
            .view_mut(command.view)
        {
            view.active_preset = Some(preset.name);
        }
    });
}

#[on_command(ApplyUsdInspectionPreset)]
fn on_apply_usd_inspection_preset(trigger: On<ApplyUsdInspectionPreset>, mut commands: Commands) {
    let command = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        let Some(preset) = world
            .resource::<UsdInspectionSettings>()
            .presets
            .iter()
            .find(|preset| preset.name == command.name)
            .cloned()
        else {
            report_preview_error(
                world,
                "usd-inspection-preset-apply-failed",
                format!("preset '{}' is not persisted", command.name),
            );
            return;
        };
        let Some(camera) = world
            .resource::<UsdViewportState>()
            .view(command.view)
            .map(UsdPreviewView::camera)
        else {
            report_preview_error(
                world,
                "usd-inspection-preset-apply-failed",
                format!("view {} is not open", command.view.0),
            );
            return;
        };
        {
            let mut viewport = world.resource_mut::<UsdViewportState>();
            let view = viewport
                .view_mut(command.view)
                .expect("preview view was validated above");
            apply_preset_to_view(view, &preset);
        }
        let orbit_transform = world
            .resource::<UsdViewportState>()
            .view(command.view)
            .map(|view| view.orbit.transform());
        if let Some(orbit_transform) = orbit_transform {
            if let Some(mut transform) = world.get_mut::<Transform>(camera) {
                *transform = orbit_transform;
            }
        }
        if let Some(view) = world.resource::<UsdViewportState>().view(command.view) {
            let projection = view.projection;
            let scale = view.orthographic_scale;
            if let Some(mut camera_projection) = world.get_mut::<Projection>(camera) {
                *camera_projection = preview_projection(projection, scale);
            }
        }
    });
}

#[on_command(DeleteUsdInspectionPreset)]
fn on_delete_usd_inspection_preset(trigger: On<DeleteUsdInspectionPreset>, mut commands: Commands) {
    let name = trigger.event().name.clone();
    commands.queue(move |world: &mut World| {
        let before = {
            let mut settings = world.resource_mut::<UsdInspectionSettings>();
            let before = settings.presets.len();
            settings.presets.retain(|preset| preset.name != name);
            before
        };
        let removed = before != world.resource::<UsdInspectionSettings>().presets.len();
        if !removed {
            report_preview_error(
                world,
                "usd-inspection-preset-delete-failed",
                format!("preset '{}' is not persisted", name),
            );
            return;
        }
        for view in world.resource_mut::<UsdViewportState>().views_mut() {
            if view.active_preset.as_deref() == Some(name.as_str()) {
                view.active_preset = None;
            }
        }
    });
}

#[on_command(ResetUsdPreviewView)]
fn on_reset_usd_preview_view(trigger: On<ResetUsdPreviewView>, mut commands: Commands) {
    let view = trigger.event().view;
    commands.queue(move |world: &mut World| {
        let view_data = {
            let mut viewport = world.resource_mut::<UsdViewportState>();
            if let Some(view_state) = viewport.view_mut(view) {
                view_state.orbit = OrbitCamera::default();
                view_state.orthographic_scale = 1.0;
                view_state.auto_frame = true;
                Some((
                    view_state.camera,
                    view_state.projection,
                    view_state.orthographic_scale,
                ))
            } else {
                None
            }
        };
        let Some((camera, mode, scale)) = view_data else {
            report_preview_error(
                world,
                "usd-preview-reset-failed",
                format!("view {} is not open", view.0),
            );
            return;
        };
        if let Some(mut transform) = world.get_mut::<Transform>(camera) {
            *transform = OrbitCamera::default().transform();
        }
        if let Some(mut camera_projection) = world.get_mut::<Projection>(camera) {
            *camera_projection = preview_projection(mode, scale);
        }
    });
}

#[on_command(PanUsdPreviewView)]
fn on_pan_usd_preview_view(trigger: On<PanUsdPreviewView>, mut commands: Commands) {
    let command = trigger.event();
    let view = command.view;
    let delta = command.delta;
    commands.queue(move |world: &mut World| {
        if !delta.iter().all(|value| value.is_finite()) {
            report_preview_error(
                world,
                "usd-preview-pan-failed",
                format!("view {} received a non-finite pan delta", view.0),
            );
            return;
        }
        let Some((camera, mode, orthographic_scale)) = world
            .resource::<UsdViewportState>()
            .view(view)
            .map(|view_state| {
                (
                    view_state.camera,
                    view_state.projection,
                    view_state.orthographic_scale,
                )
            })
        else {
            report_preview_error(
                world,
                "usd-preview-pan-failed",
                format!("view {} is not open", view.0),
            );
            return;
        };
        let Some(viewport_size) = world
            .get::<Camera>(camera)
            .and_then(|camera| camera.logical_viewport_size())
        else {
            report_preview_error(
                world,
                "usd-preview-pan-failed",
                format!("view {} camera viewport is unavailable", view.0),
            );
            return;
        };
        let Some(projection) = world.get::<Projection>(camera).cloned() else {
            report_preview_error(
                world,
                "usd-preview-pan-failed",
                format!("view {} camera projection is unavailable", view.0),
            );
            return;
        };
        let applied = {
            let mut viewport = world.resource_mut::<UsdViewportState>();
            let view_state = viewport
                .view_mut(view)
                .expect("preview view remains registered");
            let perspective_fov = match &projection {
                Projection::Perspective(projection) => Some(projection.fov),
                Projection::Orthographic(_) => None,
                Projection::Custom(_) => None,
            };
            let applied = view_state.orbit.apply_pan(
                delta,
                viewport_size,
                perspective_fov,
                mode,
                orthographic_scale,
            );
            if applied {
                view_state.auto_frame = false;
            }
            applied
        };
        if !applied {
            report_preview_error(
                world,
                "usd-preview-pan-failed",
                format!("view {} received an invalid pan geometry", view.0),
            );
            return;
        };
        let transform = world
            .resource::<UsdViewportState>()
            .view(view)
            .expect("preview view remains registered")
            .orbit()
            .transform();
        if let Some(mut target_transform) = world.get_mut::<Transform>(camera) {
            *target_transform = transform;
        } else {
            report_preview_error(
                world,
                "usd-preview-pan-failed",
                format!("view {} camera is unavailable", view.0),
            );
        }
    });
}

#[on_command(ZoomUsdPreviewView)]
fn on_zoom_usd_preview_view(trigger: On<ZoomUsdPreviewView>, mut commands: Commands) {
    let command = trigger.event();
    let view = command.view;
    let factor = command.factor;
    commands.queue(move |world: &mut World| {
        if !factor.is_finite() || factor <= 0.0 {
            report_preview_error(
                world,
                "usd-preview-zoom-failed",
                format!("view {} received an invalid zoom factor", view.0),
            );
            return;
        }
        let view_data = {
            let mut viewport = world.resource_mut::<UsdViewportState>();
            if let Some(view_state) = viewport.view_mut(view) {
                match view_state.projection {
                    UsdPreviewProjection::Perspective => {
                        view_state.orbit.distance = (view_state.orbit.distance * factor)
                            .clamp(view_state.orbit.min_distance, view_state.orbit.max_distance);
                    }
                    UsdPreviewProjection::Orthographic => {
                        view_state.orthographic_scale = (view_state.orthographic_scale * factor)
                            .clamp(
                                view_state.orbit.min_orthographic_scale,
                                view_state.orbit.max_orthographic_scale,
                            );
                    }
                }
                view_state.auto_frame = false;
                Some((view_state.camera, view_state.orthographic_scale))
            } else {
                None
            }
        };
        let Some((camera, scale)) = view_data else {
            report_preview_error(
                world,
                "usd-preview-zoom-failed",
                format!("view {} is not open", view.0),
            );
            return;
        };
        let transform = world
            .resource::<UsdViewportState>()
            .view(view)
            .expect("preview view remains registered")
            .orbit()
            .transform();
        if let Some(mut target_transform) = world.get_mut::<Transform>(camera) {
            *target_transform = transform;
        } else {
            report_preview_error(
                world,
                "usd-preview-zoom-failed",
                format!("view {} camera is unavailable", view.0),
            );
            return;
        }
        if let Some(mut projection) = world.get_mut::<Projection>(camera) {
            if let Projection::Orthographic(projection) = &mut *projection {
                projection.scale = scale;
            }
        }
    });
}

#[derive(Clone)]
struct PreviewPrimSnapshot {
    entity: Entity,
    path: String,
    parent: Option<Entity>,
    local: Transform,
    kind: Option<String>,
    synced: bool,
}

fn preview_entity_reaches_root(
    entity: Entity,
    root: Entity,
    parents: &HashMap<Entity, Entity>,
) -> bool {
    let mut current = entity;
    for _ in 0..64 {
        if current == root {
            return true;
        }
        let Some(parent) = parents.get(&current) else {
            return false;
        };
        current = *parent;
    }
    false
}

fn preview_local_to_root(
    entity: Entity,
    root: Entity,
    parents: &HashMap<Entity, Entity>,
    locals: &HashMap<Entity, Transform>,
) -> Option<Mat4> {
    let mut chain = Vec::new();
    let mut current = entity;
    for _ in 0..64 {
        chain.push(locals.get(&current)?.to_matrix());
        if current == root {
            let mut result = Mat4::IDENTITY;
            for local in chain.into_iter().rev() {
                result *= local;
            }
            return Some(result);
        }
        current = *parents.get(&current)?;
    }
    None
}

fn finite_transform(transform: &Transform) -> bool {
    transform.translation.is_finite()
        && transform.rotation.is_finite()
        && transform.scale.is_finite()
}

fn finite_matrix(matrix: Mat4) -> bool {
    matrix.to_cols_array().iter().all(|value| value.is_finite())
}

fn canonical_explode_parts(parts: &[String]) -> Result<Vec<String>, String> {
    if parts.is_empty() {
        return Err("USD preview explode requires at least one part path".to_string());
    }
    let mut canonical = parts.to_vec();
    if canonical.iter().any(|path| {
        path.trim() != path || path.is_empty() || !path.starts_with('/') || path.ends_with('/')
    }) {
        return Err("USD preview explode part paths must be absolute prim paths".to_string());
    }
    canonical.sort();
    if canonical.windows(2).any(|paths| paths[0] == paths[1]) {
        return Err("USD preview explode part paths must be unique".to_string());
    }
    for path in &canonical {
        SdfPath::new(path)
            .map_err(|error| format!("invalid explode part path `{path}`: {error}"))?;
    }
    Ok(canonical)
}

fn collect_preview_explode_targets(
    world: &mut World,
    command: &ExplodeUsdPreview,
) -> Result<
    (
        Entity,
        Entity,
        String,
        Vec<PreviewPrimSnapshot>,
        HashMap<Entity, Transform>,
        HashMap<Entity, Entity>,
    ),
    String,
> {
    let (root, stage_id) = {
        let viewport = world
            .get_resource::<UsdViewportState>()
            .ok_or_else(|| "USD preview viewport state is unavailable".to_string())?;
        let session = viewport
            .session(command.preview)
            .ok_or_else(|| format!("USD preview {} is not open", command.preview.0))?;
        if session.doc() != command.doc_id {
            return Err(format!(
                "USD preview {} belongs to document {}, not document {}",
                command.preview.0,
                session.doc(),
                command.doc_id
            ));
        }
        let stage_id = session
            .stage_handle()
            .filter(|_| session.projection_ready())
            .map(Handle::id)
            .ok_or_else(|| {
                format!(
                    "USD preview {} has no ready composed projection",
                    command.preview.0
                )
            })?;
        (session.scene_root(), stage_id)
    };

    if command.assembly.trim() != command.assembly
        || command.assembly.is_empty()
        || !command.assembly.starts_with('/')
        || command.assembly.ends_with('/')
    {
        return Err("USD preview explode assembly must be an absolute prim path".to_string());
    }
    SdfPath::new(&command.assembly).map_err(|error| {
        format!(
            "invalid explode assembly path `{}`: {error}",
            command.assembly
        )
    })?;
    let part_paths = canonical_explode_parts(&command.parts)?;

    let mut query = world.query::<(
        &UsdPrimPath,
        &Transform,
        Option<&ChildOf>,
        Option<&lunco_core::UsdPrimKind>,
        Has<UsdSceneProjected>,
    )>();
    let mut snapshots = HashMap::new();
    let mut parents = HashMap::new();
    let members = world
        .resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>()
        .stage_prims(stage_id);
    for (_, entity) in members {
        let Ok((prim, local, parent, kind, synced)) = query.get(world, entity) else {
            continue;
        };
        if !finite_transform(local) {
            return Err(format!(
                "USD preview explode target `{}` has a non-finite transform",
                prim.path
            ));
        }
        if let Some(parent) = parent {
            parents.insert(entity, parent.parent());
        }
        snapshots.insert(
            entity,
            PreviewPrimSnapshot {
                entity,
                path: prim.path.clone(),
                parent: parent.map(ChildOf::parent),
                local: *local,
                kind: kind.map(|kind| kind.0.clone()),
                synced,
            },
        );
    }

    let Some(root_snapshot) = snapshots.get(&root) else {
        return Err(format!(
            "USD preview {} has no projected scene root",
            command.preview.0
        ));
    };
    if !root_snapshot.synced || !preview_entity_reaches_root(root, root, &parents) {
        return Err(format!(
            "USD preview {} scene root is stale",
            command.preview.0
        ));
    }

    let mut by_path: HashMap<String, Vec<PreviewPrimSnapshot>> = HashMap::new();
    for snapshot in snapshots.values() {
        if snapshot.synced && preview_entity_reaches_root(snapshot.entity, root, &parents) {
            by_path
                .entry(snapshot.path.clone())
                .or_default()
                .push(snapshot.clone());
        }
    }

    let assembly = match by_path.get(&command.assembly) {
        Some(matches) if matches.len() == 1 => &matches[0],
        Some(matches) => {
            return Err(format!(
                "USD preview explode assembly `{}` is ambiguous ({} projected entities)",
                command.assembly,
                matches.len()
            ));
        }
        None => {
            return Err(format!(
                "USD preview explode assembly `{}` is stale or missing",
                command.assembly
            ));
        }
    };
    if !assembly
        .kind
        .as_deref()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("assembly"))
    {
        return Err(format!(
            "USD preview explode target `{}` is not an authored assembly",
            command.assembly
        ));
    }

    let mut targets = Vec::with_capacity(part_paths.len());
    for path in &part_paths {
        let sdf_path = SdfPath::new(path).expect("part paths were validated");
        if !is_descendant_or_self(&sdf_path, &command.assembly) || path == &command.assembly {
            return Err(format!(
                "USD preview explode part `{path}` is not below assembly `{}`",
                command.assembly
            ));
        }
        let matches = by_path.get(path).map(Vec::as_slice).unwrap_or_default();
        let Some(target) = matches.first() else {
            return Err(format!(
                "USD preview explode part `{path}` is stale or missing"
            ));
        };
        if matches.len() != 1 {
            return Err(format!(
                "USD preview explode part `{path}` is ambiguous ({} projected entities)",
                matches.len()
            ));
        }
        if target.parent.is_none() {
            return Err(format!(
                "USD preview explode part `{path}` has no projected parent frame"
            ));
        }
        targets.push(target.clone());
    }

    let mut locals = HashMap::with_capacity(snapshots.len());
    for snapshot in snapshots.values() {
        locals.insert(snapshot.entity, snapshot.local);
    }
    if preview_local_to_root(root, root, &parents, &locals).is_none() {
        return Err(format!(
            "USD preview {} has an invalid projected hierarchy",
            command.preview.0
        ));
    }
    Ok((
        root,
        assembly.entity,
        assembly.path.clone(),
        targets,
        locals,
        parents,
    ))
}

fn execute_explode_usd_preview(
    world: &mut World,
    command: ExplodeUsdPreview,
) -> Result<Ack, String> {
    let (root, assembly_entity, assembly_path, targets, locals, parents) =
        collect_preview_explode_targets(world, &command)?;
    let part_paths: Vec<_> = targets.iter().map(|target| target.path.clone()).collect();
    let existing = world
        .resource::<UsdViewportState>()
        .session(command.preview)
        .and_then(|session| session.explode.as_ref())
        .cloned();
    if let Some(existing) = &existing {
        if existing.assembly != assembly_path
            || existing
                .parts
                .iter()
                .map(|part| part.path.as_str())
                .ne(part_paths.iter().map(String::as_str))
        {
            return Err(format!(
                "USD preview {} already has an explode target; reset it before changing assembly or parts",
                command.preview.0
            ));
        }
        if existing.parts.iter().any(|part| {
            targets
                .iter()
                .find(|target| target.path == part.path)
                .is_none_or(|target| target.entity != part.entity)
        }) {
            return Err(format!(
                "USD preview {} explode state is stale after reprojection",
                command.preview.0
            ));
        }
    }

    let (axis, spacing) = match command.action {
        UsdPreviewExplodeAction::Reset => (None, None),
        UsdPreviewExplodeAction::Enable | UsdPreviewExplodeAction::Update => {
            let axis = command
                .axis
                .ok_or_else(|| "USD preview explode enable/update requires an axis".to_string())?;
            let spacing = command.spacing.ok_or_else(|| {
                "USD preview explode enable/update requires positive spacing".to_string()
            })?;
            if !spacing.is_finite() || spacing <= 0.0 {
                return Err("USD preview explode spacing must be finite and positive".to_string());
            }
            (Some(axis), Some(spacing))
        }
    };

    if command.action == UsdPreviewExplodeAction::Update && existing.is_none() {
        return Err(format!(
            "USD preview {} has no explode state to update",
            command.preview.0
        ));
    }

    if command.action == UsdPreviewExplodeAction::Reset {
        let changed = if let Some(existing) = existing {
            for part in &existing.parts {
                let Some(mut entity) = world.get_entity_mut(part.entity).ok() else {
                    return Err(format!(
                        "USD preview {} explode part `{}` disappeared before reset",
                        command.preview.0, part.path
                    ));
                };
                let Some(mut transform) = entity.get_mut::<Transform>() else {
                    return Err(format!(
                        "USD preview explode part `{}` has no transform",
                        part.path
                    ));
                };
                *transform = part.baseline;
            }
            true
        } else {
            false
        };
        if let Some(session) = world
            .resource_mut::<UsdViewportState>()
            .session_mut(command.preview)
        {
            session.explode = None;
        }
        return Ok(Ack::with_data(
            OpId::new(),
            lunco_api_core::api_value!({
                "preview": command.preview.0,
                "doc_id": command.doc_id.raw(),
                "action": command.action.as_str(),
                "assembly": assembly_path,
                "parts": part_paths,
                "changed": changed,
                "preview_only": true,
                "authored": false,
            }),
        ));
    }

    let (baseline_parts, assembly_to_root) = if let Some(existing) = existing {
        (existing.parts, existing.assembly_to_root)
    } else {
        let assembly_to_root = preview_local_to_root(assembly_entity, root, &parents, &locals)
            .ok_or_else(|| "USD preview explode assembly has an invalid hierarchy".to_string())?;
        if !finite_matrix(assembly_to_root) {
            return Err("USD preview explode assembly frame is non-finite".to_string());
        }
        (
            targets
                .iter()
                .map(|target| {
                    let parent = target.parent.expect("target parent validated");
                    let parent_to_root = preview_local_to_root(parent, root, &parents, &locals)
                        .ok_or_else(|| {
                            format!(
                                "USD preview explode part `{}` has an invalid parent hierarchy",
                                target.path
                            )
                        })?;
                    if !finite_matrix(parent_to_root) {
                        return Err(format!(
                            "USD preview explode part `{}` has a non-finite parent frame",
                            target.path
                        ));
                    }
                    Ok(UsdPreviewExplodedPart {
                        path: target.path.clone(),
                        entity: target.entity,
                        baseline: target.local,
                        parent_to_root,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?,
            assembly_to_root,
        )
    };

    let axis = axis.expect("enable/update axis validated");
    let spacing = spacing.expect("enable/update spacing validated");
    let mut applied = Vec::with_capacity(baseline_parts.len());
    let mut offsets = Vec::with_capacity(baseline_parts.len());
    for (index, part) in baseline_parts.iter().enumerate() {
        let assembly_delta = axis.vector() * spacing * (index as f32 + 1.0);
        let root_delta = assembly_to_root.transform_vector3(assembly_delta);
        let local_delta = part.parent_to_root.inverse().transform_vector3(root_delta);
        if !root_delta.is_finite() || !local_delta.is_finite() {
            return Err(format!(
                "USD preview explode part `{}` produced a non-finite offset",
                part.path
            ));
        }
        let mut transform = part.baseline;
        transform.translation += local_delta;
        if !finite_transform(&transform) {
            return Err(format!(
                "USD preview explode part `{}` produced a non-finite transform",
                part.path
            ));
        }
        applied.push((part.entity, transform));
        offsets.push(lunco_api_core::api_value!({
            "path": part.path.clone(),
            "assembly_delta": assembly_delta.to_array(),
            "parent_local_delta": local_delta.to_array(),
            "order": index + 1,
        }));
    }
    for (entity, transform) in applied {
        let Some(mut entity) = world.get_entity_mut(entity).ok() else {
            return Err(format!(
                "USD preview {} explode target disappeared before apply",
                command.preview.0
            ));
        };
        let Some(mut current) = entity.get_mut::<Transform>() else {
            return Err("USD preview explode target has no transform".to_string());
        };
        *current = transform;
    }

    let state = UsdPreviewExplodeState {
        assembly: assembly_path.clone(),
        parts: baseline_parts,
        axis,
        spacing,
        assembly_to_root,
    };
    if let Some(session) = world
        .resource_mut::<UsdViewportState>()
        .session_mut(command.preview)
    {
        session.explode = Some(state);
    }
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({
            "preview": command.preview.0,
            "doc_id": command.doc_id.raw(),
            "action": command.action.as_str(),
            "assembly": assembly_path,
            "parts": part_paths,
            "axis": axis.as_str(),
            "spacing": spacing,
            "offsets": offsets,
            "preview_only": true,
            "authored": false,
        }),
    ))
}

#[on_command(ExplodeUsdPreview)]
fn on_explode_usd_preview(
    trigger: On<ExplodeUsdPreview>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event().clone();
    let command_id = active_id.and_then(|id| id.get());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let outcome = execute_explode_usd_preview(world, command);
        finish_command_result(
            world,
            command_id,
            correlation_id,
            outcome,
            ApiErrorCode::CommandRejected,
        );
    });
}

register_commands!(
    on_open_usd_preview,
    on_open_usd_preview_view,
    on_focus_usd_preview,
    on_focus_usd_preview_view,
    on_close_usd_preview_view,
    on_close_usd_preview,
    on_set_usd_preview_view_mode,
    on_set_usd_preview_text_layer,
    on_set_usd_preview_projection,
    on_frame_usd_preview_view,
    on_frame_usd_preview_selection,
    on_reset_usd_preview_view,
    on_pan_usd_preview_view,
    on_zoom_usd_preview_view,
    on_save_usd_inspection_preset,
    on_apply_usd_inspection_preset,
    on_delete_usd_inspection_preset,
    on_explode_usd_preview,
);

// ─────────────────────────────────────────────────────────────────────
// Document lifecycle observers
// ─────────────────────────────────────────────────────────────────────

/// Retire previews whose documents belonged to the closed Twin. A preview is
/// a user-facing document session, so preserving it after its source Twin has
/// closed would keep the old project's stage visible in the replacement Twin.
/// Previews backed by another still-open Twin remain mounted; only those whose
/// authority disappeared are closed.
fn on_twin_closed_for_viewport(
    trigger: On<TwinClosed>,
    workspace: Option<Res<WorkspaceResource>>,
    mut commands: Commands,
) {
    let event = trigger.event();
    let closed_twin = event.twin;
    // Snapshot ownership at the close edge: workspace teardown closes these
    // documents in a deferred command that may run before this one.
    let closed_docs: HashSet<DocumentId> = workspace
        .as_deref()
        .map(|workspace| {
            workspace
                .documents()
                .iter()
                .filter(|entry| {
                    entry.runtime_context == DocumentRuntimeOwner::LocalTwin(closed_twin)
                })
                .map(|entry| entry.id)
                .collect()
        })
        .unwrap_or_default();
    commands.queue(move |world: &mut World| {
        world
            .resource_mut::<UsdViewportState>()
            .clear_restore_settings();
        world
            .resource_mut::<UsdViewportState>()
            .clear_restore_primary_views();
        world
            .resource_mut::<UsdViewportState>()
            .clear_auto_preview_suppressions();
        let docs: Vec<_> = world
            .resource::<UsdViewportState>()
            .preview_docs()
            .collect();
        for doc in docs {
            if closed_docs.contains(&doc) {
                let sessions = world
                    .resource::<UsdViewportState>()
                    .session_ids_for_doc(doc);
                for preview in sessions {
                    let _ = remove_preview_session(world, preview);
                }
                continue;
            }
            let needs_rehome = world
                .resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
                .coords_of(doc)
                .map(|(name, _)| matches!(world.resource::<TwinRoots>().root_for(&name), Ok(None)))
                .unwrap_or(true);
            if !needs_rehome {
                continue;
            }
            world
                .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
                .detach_projection(doc);
            let sessions = world
                .resource::<UsdViewportState>()
                .session_ids_for_doc(doc);
            for preview in sessions {
                if world
                    .resource::<UsdViewportState>()
                    .session(preview)
                    .is_some_and(|session| session.stage_handle().is_some())
                {
                    mount_preview_session(world, preview);
                }
            }
        }
    });
}

fn on_doc_closed_for_viewport(trigger: On<DocumentClosed>, mut commands: Commands) {
    let doc = trigger.event().doc;
    commands.queue(move |world: &mut World| {
        let sessions = world
            .resource::<UsdViewportState>()
            .session_ids_for_doc(doc);
        for preview in sessions {
            let _ = remove_preview_session(world, preview);
        }
    });
}

/// Claim close requests for USD preview-view tabs. A view is presentation-only
/// and never dirty, so its tab close can immediately release the camera,
/// target, and (when final) the shared preview session.
fn drain_preview_view_closes(pending: Option<ResMut<PendingTabCloses>>, mut commands: Commands) {
    let Some(mut pending) = pending else {
        return;
    };
    let requested = pending.drain();
    let mut unclaimed = Vec::new();
    for tab in requested {
        let TabId::Instance { kind, instance } = tab else {
            unclaimed.push(tab);
            continue;
        };
        if kind != USD_PREVIEW_VIEW_PANEL_ID {
            unclaimed.push(tab);
            continue;
        }
        commands.trigger(CloseUsdPreviewView {
            view: UsdPreviewViewId(instance),
        });
        commands.trigger(CloseTab {
            kind: kind.as_str().to_owned(),
            instance,
        });
    }
    for tab in unclaimed {
        pending.push(tab);
    }
}

// ─────────────────────────────────────────────────────────────────────
// Asset install / rebuild
// ─────────────────────────────────────────────────────────────────────

/// Validate the admitted document lifetime before allocating a preview mount.
fn preview_runtime_owner(
    world: &World,
    doc: DocumentId,
) -> Result<lunco_workspace::PinnedDocumentRuntimeOwner, String> {
    let replication = lunco_core_session::current_replication_owner_in(world);
    let workspace = world.get_resource::<WorkspaceResource>();
    let owner = lunco_workspace::PinnedDocumentRuntimeOwner::for_document(
        doc,
        workspace.map(|workspace| &workspace.0),
    )?;
    if !owner.is_current(
        workspace.map(|workspace| &workspace.0),
        replication.as_ref(),
    ) {
        return Err(format!("document {doc} belongs to a retired runtime owner"));
    }
    Ok(owner)
}

/// Mount the document selected by one existing preview session. This is the
/// only viewport-side stage binding; all ordinary and structural edits are
/// still consumed by `sync_twin_overlays` and the canonical stage sink.
fn mount_preview_session(world: &mut World, preview: UsdPreviewId) {
    let (doc, scene_root, has_lease) = {
        let mut state = world.resource_mut::<UsdViewportState>();
        let Some(session) = state.session_mut(preview) else {
            return;
        };
        let has_lease = session.stage_handle().is_some();
        if !has_lease {
            session.stage = UsdPreviewStage::Unmounted;
        }
        (session.doc(), session.scene_root(), has_lease)
    };
    let owner = match preview_runtime_owner(world, doc) {
        Ok(owner) => owner,
        Err(error) => {
            report_preview_error(world, "usd-preview-open-failed", error);
            return;
        }
    };
    let Some((name, rel)) = viewport_twin_coords(world, doc) else {
        report_preview_error(
            world,
            "usd-preview-open-failed",
            format!("document {doc} has no loadable composed USD source"),
        );
        return;
    };
    let address = lunco_assets_core::twin_uri(&name, &rel);
    let path = match lunco_assets_core::asset_path::load_asset_path(&address, None, None, None) {
        Ok(path) => path,
        Err(error) => {
            report_preview_error(
                world,
                "usd-preview-open-failed",
                format!("invalid preview source `{address}`: {error}"),
            );
            return;
        }
    };
    let handle = world.resource::<AssetServer>().load::<UsdStageAsset>(path);
    {
        let mut backed = world.resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>();
        if let Some(twin) = owner.runtime.local_twin() {
            backed.track(doc, twin, name, rel);
        } else {
            backed.track_preview(doc, name, rel);
        }
        if !has_lease {
            backed.acquire_preview(doc);
        }
    }
    if let Err(error) = lunco_usd_bevy_twin::wake_twin_projection(world) {
        report_preview_error(world, "usd-preview-open-failed", error);
        return;
    }
    if let Ok(mut entity) = world.get_entity_mut(scene_root) {
        entity.remove::<UsdSceneProjected>();
        entity.despawn_related::<Children>();
        entity.insert(UsdPrimPath {
            stage_handle: handle.clone(),
            // The empty path is the scene-root sentinel. The visual projector
            // resolves it through the composed defaultPrim.
            path: String::new(),
        });
    }
    if let Some(session) = world
        .resource_mut::<UsdViewportState>()
        .session_mut(preview)
    {
        session.stage = UsdPreviewStage::Mounted(handle);
        session.projected_generation = 0;
        session.projection_ready = false;
        session.explode = None;
    }
}

fn report_preview_error(world: &mut World, name: &str, detail: String) {
    world.trigger(lunco_telemetry_core::TelemetryEvent {
        name: name.to_string(),
        source: 0,
        severity: lunco_telemetry_core::Severity::Error,
        data: lunco_telemetry_core::TelemetryValue::String(detail),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
}

/// Remove the Bevy resources owned by one preview session. The document
/// projection is released separately so shared coordinates survive until
/// the final session closes.
fn remove_preview_session(world: &mut World, preview: UsdPreviewId) -> Option<DocumentId> {
    if let Some(mut pending) = world.get_resource_mut::<PendingUsdPreviewTextReads>() {
        pending.tasks.retain(|read| read.preview != preview);
    }
    let (session, views) = world.resource_mut::<UsdViewportState>().remove(preview)?;
    world
        .resource_mut::<UsdPrimDisplayModes>()
        .remove_preview(preview);
    let doc = session.doc;
    if session.stage_handle().is_some() {
        release_preview_projection(world, doc);
    }
    if let Ok(mut entity) = world.get_entity_mut(session.scene_root) {
        entity.despawn_related::<Children>();
        entity.despawn();
    }
    for view in views {
        world.trigger(CloseTab {
            kind: USD_PREVIEW_VIEW_PANEL_ID.as_str().to_owned(),
            instance: view.id().0,
        });
        despawn_preview_view(world, view);
    }
    Some(doc)
}

fn despawn_preview_view(world: &mut World, view: UsdPreviewView) {
    if let Ok(entity) = world.get_entity_mut(view.camera) {
        entity.despawn();
    }
    if let Ok(entity) = world.get_entity_mut(view.light) {
        entity.despawn();
    }
    if let Ok(entity) = world.get_entity_mut(view.fill_light) {
        entity.despawn();
    }
    let Some(render_target) = world
        .resource_mut::<UsdPreviewRenderTargets>()
        .remove(view.id)
    else {
        return;
    };
    if let Some(mut textures) = world.get_resource_mut::<EguiUserTextures>() {
        textures.remove_image(render_target.image.id());
    }
    if let Some(mut images) = world.get_resource_mut::<Assets<Image>>() {
        images.remove(render_target.image.id());
    }
}

fn close_preview_view(world: &mut World, view: UsdPreviewViewId) {
    let Some(view_state) = world.resource_mut::<UsdViewportState>().remove_view(view) else {
        report_preview_error(
            world,
            "usd-preview-view-close-failed",
            format!("view {} is not open", view.0),
        );
        return;
    };
    let preview = view_state.preview;
    despawn_preview_view(world, view_state);
    let has_remaining = world
        .resource::<UsdViewportState>()
        .views()
        .any(|candidate| candidate.preview() == preview);
    if !has_remaining {
        if let Some(doc) = remove_preview_session(world, preview) {
            if world
                .resource::<UsdViewportState>()
                .preview_for_document(doc)
                .is_none()
            {
                world
                    .resource_mut::<UsdViewportState>()
                    .mark_preview_closed(doc);
            }
        }
    }
}

fn release_preview_projection(world: &mut World, doc: DocumentId) {
    let Some(name) = world
        .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
        .release_preview(doc)
    else {
        return;
    };
    if let Err(error) = world.resource::<TwinRoots>().unregister_authority(&name) {
        report_preview_error(
            world,
            "twin-asset-unmount-failed",
            format!("could not unregister preview Twin `{name}`: {error}"),
        );
    }
}

/// Resolve the document's mounted source identity, publish its native authored
/// stack including view opinions, and retain that input under the preview lease.
/// Native composition resolves references at the document's source anchor.
fn viewport_twin_coords(world: &mut World, doc: DocumentId) -> Option<(String, String)> {
    let coords = resolve_viewport_twin_coords(world, doc)?;
    let root_id = lunco_assets_core::twin_uri(&coords.0, &coords.1);
    let document = world
        .resource::<DocumentRegistry<UsdDocument>>()
        .host(doc)?
        .document();
    let generation = document.generation();
    let input = document.capture_stage_input(&root_id, false);
    let input = match input {
        Ok(input) => input,
        Err(error) => {
            report_preview_error(world, "usd-source-preparation-failed", error.to_string());
            return None;
        }
    };
    let roots = world.resource::<TwinRoots>().clone();
    let server = world.resource::<AssetServer>().clone();
    let mut backed = world.resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>();
    backed.track_preview(doc, coords.0.clone(), coords.1.clone());
    let result = backed.publish_stage_input(doc, &roots, &server, input);
    if result.is_ok() {
        backed.mark_overlay_synced(doc, generation);
    }
    if let Err(error) = result {
        report_preview_error(world, "usd-source-preparation-failed", error);
        return None;
    }
    Some(coords)
}

fn resolve_viewport_twin_coords(world: &mut World, doc: DocumentId) -> Option<(String, String)> {
    // An admitted document shares its source identity and native input lease.
    if let Some(coords) = world
        .resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
        .coords_of(doc)
    {
        match world.resource::<TwinRoots>().root_for(&coords.0) {
            Ok(Some(_)) => return Some(coords),
            Ok(None) => {}
            Err(error) => {
                error!(
                    "cannot inspect viewport Twin authority `{}`: {error}",
                    coords.0
                );
                return None;
            }
        }
        world
            .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
            .detach_projection(doc);
    }
    let host = world
        .resource::<DocumentRegistry<UsdDocument>>()
        .host(doc)?;
    let (base, rel) = match host.document().origin() {
        DocumentOrigin::File { path, .. } => (
            path.parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| std::path::PathBuf::from(".")),
            path.file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| "scene.usda".to_string()),
        ),
        // Untitled / in-memory: publish native layer input through a private
        // transport identity with the asset registry's absolute directory contract.
        _ => match std::env::current_dir() {
            Ok(base) => (base, "scene.usda".to_string()),
            Err(error) => {
                report_preview_error(
                    world,
                    "usd-preview-source-unavailable",
                    format!(
                        "cannot resolve the untitled preview's absolute transport directory: {error}"
                    ),
                );
                return None;
            }
        },
    };

    // Resolve file-backed documents against the workspace first. The workspace
    // owns which Twin contains a file; the asset-root registry is a separate
    // projection and can briefly lag a Twin open/replacement. Ensure the exact
    // owning Twin is mounted before asking AssetServer to compose the preview.
    // Otherwise the synthetic viewport authority below makes every authored
    // `twin://<twin>/components/...` reference in the document unresolved.
    if matches!(host.document().origin(), DocumentOrigin::File { .. }) {
        let file_path = base.join(&rel);
        let workspace_result = world.get_resource::<WorkspaceResource>().map(|workspace| {
            workspace_twin_coordinates(workspace, world.resource::<TwinRoots>(), &file_path)
        });
        if let Some(result) = workspace_result {
            match result {
                Ok(Some(coords)) => return Some(coords),
                Ok(None) => {}
                Err(error) => {
                    report_preview_error(
                        world,
                        "twin-asset-mount-failed",
                        format!("could not mount the document's workspace Twin: {error}"),
                    );
                    return None;
                }
            }
        }

        // Preserve compatibility for a Twin authority mounted by a host that
        // does not install WorkspacePlugin. Among matching roots, choose the
        // deepest one so nested authorities remain deterministic.
        let roots = world.resource::<TwinRoots>();
        if let Ok(names) = roots.authorities() {
            let mut matches = names
                .into_iter()
                .filter_map(|name| {
                    let root = roots.root_for(&name).ok().flatten()?;
                    let relative = base.join(&rel).strip_prefix(&root).ok()?.to_path_buf();
                    Some((root, name, relative))
                })
                .collect::<Vec<_>>();
            matches.sort_by(|left, right| {
                right
                    .0
                    .components()
                    .count()
                    .cmp(&left.0.components().count())
                    .then_with(|| left.1.cmp(&right.1))
            });
            if let Some((_, name, relative)) = matches.into_iter().next() {
                return Some((name, relative.to_string_lossy().replace('\\', "/")));
            }
        }
    }

    // A stable, URI-safe synthetic twin name for this document.
    let name =
        format!("__viewport_{doc}").replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', "_");
    // Use the ASSIGNED name: if this synthetic name is already bound to a
    // different base (same doc re-registered from a new location), the registry
    // hands back a disambiguated one — and the overlay must be keyed to that,
    // or the viewport serves its composed source under a name nobody reads.
    let name = match world
        .resource::<TwinRoots>()
        .register_authority(&name, base)
    {
        Ok(name) => name,
        Err(error) => {
            world.trigger(lunco_telemetry_core::TelemetryEvent {
                name: "twin-asset-mount-failed".into(),
                source: 0,
                severity: lunco_telemetry_core::Severity::Error,
                data: lunco_telemetry_core::TelemetryValue::String(error.to_string()),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            });
            return None;
        }
    };
    world
        .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
        .track_private_mount(doc, name.clone());
    Some((name, rel))
}

/// Return the canonical Twin authority and Twin-relative source path for a
/// file owned by the open workspace. Registering here is idempotent for an
/// already-mounted root and closes the ordering gap between workspace admission
/// and isolated preview creation.
fn workspace_twin_coordinates(
    workspace: &WorkspaceResource,
    roots: &TwinRoots,
    file_path: &Path,
) -> Result<Option<(String, String)>, lunco_assets_core::TwinRootsError> {
    let Some((twin, relative)) = workspace
        .twins()
        .filter_map(|(_, twin)| {
            let relative = file_path.strip_prefix(&twin.root).ok()?.to_path_buf();
            Some((twin, relative))
        })
        .max_by_key(|(twin, _)| twin.root.components().count())
    else {
        return Ok(None);
    };

    let name = roots.register_twin(twin)?;
    let relative = relative.to_string_lossy().replace('\\', "/");
    Ok(Some((name, relative)))
}

#[cfg(test)]
#[path = "../tests/support/quality.rs"]
mod test_quality;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_quality::preview_quality;
    use lunco_render::SceneCamera;
    use lunco_usd_commands::UsdCommandsPlugin;
    use lunco_usd_document::document::UsdOp;
    use lunco_usd_viewport_core::UsdPreviewExplodeAxis;

    #[test]
    fn workspace_owned_preview_uses_the_mounted_twin_authority() {
        let temp_dir = if Path::new("/tmp").is_dir() {
            Path::new("/tmp").to_path_buf()
        } else {
            std::env::temp_dir()
        };
        let root = tempfile::Builder::new()
            .prefix("luncosim-preview-twin-")
            .tempdir_in(temp_dir)
            .expect("temporary Twin root");
        let twin = match lunco_twin::TwinMode::open(root.path()).expect("open Twin folder") {
            lunco_twin::TwinMode::Folder(twin) | lunco_twin::TwinMode::Twin(twin) => twin,
            lunco_twin::TwinMode::Orphan(_) => panic!("a folder must open as a Twin"),
        };
        let twin_root = twin.root.clone();
        let expected_name = twin_root
            .file_name()
            .expect("temporary folder has a name")
            .to_string_lossy()
            .into_owned();
        let file_path = twin_root.join("vehicles/griffin_1_visual.usda");

        let mut workspace = WorkspaceResource::new();
        workspace.add_twin(twin);
        let roots = TwinRoots::default();

        let (name, relative) = workspace_twin_coordinates(&workspace, &roots, &file_path)
            .expect("workspace Twin should mount")
            .expect("document path belongs to the workspace Twin");

        // A mount's authority is opaque (TwinRoots::register_authority): the
        // preview loads through the authority the mount returned, which
        // resolves to the Twin's root and carries the Twin's display name.
        assert_eq!(relative, "vehicles/griffin_1_visual.usda");
        assert_eq!(
            roots.root_for(&name).expect("read mounted root"),
            Some(twin_root.canonicalize().expect("canonical Twin root"))
        );
        assert_eq!(
            roots
                .display_name_for_authority(&name)
                .expect("mounted authority has a display name"),
            expected_name
        );
        // The same workspace Twin keeps its authority for every document.
        let (again, _) = workspace_twin_coordinates(&workspace, &roots, &file_path)
            .expect("workspace Twin stays mounted")
            .expect("document path still belongs to the workspace Twin");
        assert_eq!(again, name);
    }

    /// Without any rendering plugins (`Assets<Image>` absent), opening a
    /// document does not allocate a preview session or panic.
    #[test]
    fn lifecycle_is_headless_safe() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(UsdCommandsPlugin);
        app.add_plugins(UsdViewportPlugin);
        app.update();

        let _doc = {
            let mut reg = app
                .world_mut()
                .resource_mut::<DocumentRegistry<UsdDocument>>();
            reg.open_file("/tmp/x.usda", "#usda 1.0\n".to_string()).0
        };
        // Drain pending events twice to settle the document lifecycle.
        app.update();
        app.update();

        let state = app.world().resource::<UsdViewportState>();
        assert_eq!(state.session_count(), 0);
        assert_eq!(state.focused_doc(), None);
    }

    /// Opening a USD document registers it for authoring, but does not create
    /// a preview session until an explicit `OpenUsdPreview` command arrives.
    #[test]
    fn document_open_requires_explicit_preview_selection() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        app.init_asset::<UsdStageAsset>();
        app.add_plugins(UsdCommandsPlugin);
        app.add_plugins(UsdViewportPlugin);

        let doc = {
            let mut registry = app
                .world_mut()
                .resource_mut::<DocumentRegistry<UsdDocument>>();
            registry
                .open_file("/tmp/assembly.usda", "#usda 1.0\n".to_string())
                .0
        };
        app.update();
        app.update();

        let state = app.world().resource::<UsdViewportState>();
        assert_eq!(state.session_count(), 0);
        assert_eq!(state.focused_doc(), None);
        assert!(
            app.world()
                .resource::<DocumentRegistry<UsdDocument>>()
                .contains(doc)
        );
    }

    fn explode_fixture() -> (App, UsdPreviewId, DocumentId, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        app.init_resource::<Assets<Image>>();
        let preview = UsdPreviewId(77);
        let doc = DocumentId::new(9);
        let stage = Handle::<UsdStageAsset>::default();
        let session = create_preview_session(
            app.world_mut(),
            preview,
            doc,
            LayerId::root(),
            UsdPreviewStage::Mounted(stage.clone()),
            FIRST_PREVIEW_RENDER_LAYER,
            UsdPreviewViewId(1),
        )
        .expect("fixture session resources are available");
        let root = session.scene_root();
        app.world_mut().entity_mut(root).insert((
            UsdPrimPath {
                stage_handle: stage.clone(),
                path: "/Scene".into(),
            },
            UsdSceneProjected,
        ));
        let assembly = app
            .world_mut()
            .spawn((
                Name::new("Assembly"),
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Scene/Assembly".into(),
                },
                Transform::from_xyz(5.0, 0.0, 0.0),
                UsdSceneProjected,
                lunco_core::UsdPrimKind("assembly".into()),
                ChildOf(root),
            ))
            .id();
        let part_a = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Scene/Assembly/PartA".into(),
                },
                Transform::from_xyz(1.0, 0.0, 0.0),
                UsdSceneProjected,
                ChildOf(assembly),
            ))
            .id();
        let group = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/Scene/Assembly/Group".into(),
                },
                Transform::from_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)),
                UsdSceneProjected,
                ChildOf(assembly),
            ))
            .id();
        let part_b = app
            .world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: stage,
                    path: "/Scene/Assembly/Group/PartB".into(),
                },
                Transform::from_xyz(0.0, 0.0, 3.0),
                UsdSceneProjected,
                ChildOf(group),
            ))
            .id();
        let mut state = UsdViewportState::default();
        state.insert(session);
        state.session_mut(preview).unwrap().projected_generation = 1;
        state.session_mut(preview).unwrap().projection_ready = true;
        app.insert_resource(state);
        (app, preview, doc, part_a, part_b)
    }

    fn explode_command(
        preview: UsdPreviewId,
        doc: DocumentId,
        assembly: &str,
        parts: &[&str],
        action: UsdPreviewExplodeAction,
        axis: Option<UsdPreviewExplodeAxis>,
        spacing: Option<f32>,
    ) -> ExplodeUsdPreview {
        ExplodeUsdPreview {
            preview,
            doc_id: doc,
            assembly: assembly.into(),
            parts: parts.iter().map(|part| (*part).into()).collect(),
            action,
            axis,
            spacing,
        }
    }

    #[test]
    fn explode_enable_update_reset_is_hierarchical_and_idempotent() {
        let (mut app, preview, doc, part_a, part_b) = explode_fixture();
        let assembly = "/Scene/Assembly";
        let parts = ["/Scene/Assembly/Group/PartB", "/Scene/Assembly/PartA"];
        let baseline_a = *app.world().get::<Transform>(part_a).unwrap();
        let baseline_b = *app.world().get::<Transform>(part_b).unwrap();

        let enabled = execute_explode_usd_preview(
            app.world_mut(),
            explode_command(
                preview,
                doc,
                assembly,
                &parts,
                UsdPreviewExplodeAction::Enable,
                Some(UsdPreviewExplodeAxis::X),
                Some(2.0),
            ),
        )
        .expect("valid assembly explode enables");
        let expected_parts =
            lunco_api_core::api_value!(["/Scene/Assembly/Group/PartB", "/Scene/Assembly/PartA",]);
        assert_eq!(
            enabled.data.as_ref().and_then(|data| data.get("parts")),
            Some(&expected_parts)
        );
        assert_eq!(
            app.world().get::<Transform>(part_a).unwrap().translation,
            baseline_a.translation + Vec3::new(4.0, 0.0, 0.0)
        );
        assert!(
            (app.world().get::<Transform>(part_b).unwrap().translation
                - (baseline_b.translation + Vec3::new(0.0, -2.0, 0.0)))
            .length()
                < 1.0e-5
        );

        execute_explode_usd_preview(
            app.world_mut(),
            explode_command(
                preview,
                doc,
                assembly,
                &parts,
                UsdPreviewExplodeAction::Enable,
                Some(UsdPreviewExplodeAxis::Y),
                Some(1.0),
            ),
        )
        .expect("repeated enable reuses the original baseline");
        assert_eq!(
            app.world().get::<Transform>(part_a).unwrap().translation,
            baseline_a.translation + Vec3::Y * 2.0
        );
        assert!(
            (app.world().get::<Transform>(part_b).unwrap().translation
                - (baseline_b.translation + Vec3::X))
                .length()
                < 1.0e-5
        );

        execute_explode_usd_preview(
            app.world_mut(),
            explode_command(
                preview,
                doc,
                assembly,
                &parts,
                UsdPreviewExplodeAction::Reset,
                None,
                None,
            ),
        )
        .expect("valid assembly explode resets");
        assert_eq!(app.world().get::<Transform>(part_a).unwrap(), &baseline_a);
        assert_eq!(app.world().get::<Transform>(part_b).unwrap(), &baseline_b);
        assert!(
            app.world()
                .resource::<UsdViewportState>()
                .session(preview)
                .unwrap()
                .explode
                .is_none()
        );
    }

    #[test]
    fn explode_rejects_non_assembly_and_stale_targets_without_mutation() {
        let (mut app, preview, doc, part_a, _) = explode_fixture();
        let before = *app.world().get::<Transform>(part_a).unwrap();
        let error = execute_explode_usd_preview(
            app.world_mut(),
            explode_command(
                preview,
                doc,
                "/Scene/Assembly/PartA",
                &["/Scene/Assembly/Group/PartB"],
                UsdPreviewExplodeAction::Enable,
                Some(UsdPreviewExplodeAxis::X),
                Some(1.0),
            ),
        )
        .expect_err("a component is not an assembly target");
        assert!(error.contains("not an authored assembly"));
        assert_eq!(app.world().get::<Transform>(part_a).unwrap(), &before);

        let error = execute_explode_usd_preview(
            app.world_mut(),
            explode_command(
                preview,
                doc,
                "/Scene/Assembly",
                &["/Scene/Assembly/Missing"],
                UsdPreviewExplodeAction::Enable,
                Some(UsdPreviewExplodeAxis::X),
                Some(1.0),
            ),
        )
        .expect_err("a missing part is stale");
        assert!(error.contains("stale or missing"));
        assert_eq!(app.world().get::<Transform>(part_a).unwrap(), &before);
    }

    #[test]
    fn reprojection_invalidates_explode_and_returns_captured_baselines() {
        let (mut app, preview, doc, part_a, part_b) = explode_fixture();
        let baseline_a = *app.world().get::<Transform>(part_a).unwrap();
        let baseline_b = *app.world().get::<Transform>(part_b).unwrap();
        execute_explode_usd_preview(
            app.world_mut(),
            explode_command(
                preview,
                doc,
                "/Scene/Assembly",
                &["/Scene/Assembly/PartA", "/Scene/Assembly/Group/PartB"],
                UsdPreviewExplodeAction::Enable,
                Some(UsdPreviewExplodeAxis::Z),
                Some(3.0),
            ),
        )
        .expect("valid assembly explode enables");

        let restores = app
            .world_mut()
            .resource_mut::<UsdViewportState>()
            .invalidate_projection(doc);
        assert_eq!(restores.len(), 2);
        for (entity, transform) in restores {
            *app.world_mut()
                .get_mut::<Transform>(entity)
                .expect("projected explode target remains during reprojection") = transform;
        }

        assert_eq!(app.world().get::<Transform>(part_a).unwrap(), &baseline_a);
        assert_eq!(app.world().get::<Transform>(part_b).unwrap(), &baseline_b);
        let session = app
            .world()
            .resource::<UsdViewportState>()
            .session(preview)
            .expect("preview session remains open while reprojection starts");
        assert!(session.explode.is_none());
        assert!(!session.projection_ready());
        assert_eq!(session.projected_generation(), 0);
    }

    #[test]
    fn explode_command_is_discoverable_with_explicit_lifecycle_fields() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(UsdViewportPlugin);
        let registry = app.world().resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let schema = lunco_api::discovery::discover_commands(&registry, None);
        let command = schema
            .iter()
            .find(|command| command.name == "ExplodeUsdPreview")
            .expect("explode command is registered by the viewport plugin");
        assert!(!command.defaulted);
        for field in [
            "preview", "doc_id", "assembly", "parts", "action", "axis", "spacing",
        ] {
            assert!(
                command
                    .fields
                    .iter()
                    .any(|candidate| candidate.name == field),
                "explode schema must expose `{field}`"
            );
        }
    }

    #[test]
    fn preview_mode_commands_preserve_the_session_and_view_state() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<Assets<Image>>();
        app.init_resource::<DocumentRegistry<UsdDocument>>();
        app.add_plugins(UsdViewportPlugin);

        let preview = UsdPreviewId(3);
        let view_id = UsdPreviewViewId(9);
        let session = create_preview_session(
            app.world_mut(),
            preview,
            DocumentId::new(4),
            LayerId::root(),
            UsdPreviewStage::Mounted(Handle::default()),
            FIRST_PREVIEW_RENDER_LAYER,
            view_id,
        )
        .expect("preview session resources are available");
        let (view, _) = create_preview_view(
            app.world_mut(),
            preview,
            view_id,
            session.render_layer(),
            preview_quality(),
        )
        .expect("preview view resources are available");
        let orbit = view.orbit().clone();
        let scene_root = session.scene_root();
        let mut state = UsdViewportState::default();
        state.insert(session);
        assert!(state.insert_view(view).is_ok());
        app.insert_resource(state);

        app.world_mut().trigger(SetUsdPreviewViewMode {
            view: view_id,
            mode: UsdPreviewViewMode::Text,
        });
        app.world_mut().trigger(SetUsdPreviewTextLayer {
            view: view_id,
            layer: UsdPreviewTextLayer::Composed,
        });
        app.update();

        let state = app.world().resource::<UsdViewportState>();
        assert_eq!(state.session_count(), 1);
        assert_eq!(state.view_count(), 1);
        assert_eq!(state.session(preview).unwrap().scene_root(), scene_root);
        let view = state.view(view_id).expect("preview view remains open");
        assert_eq!(view.mode(), UsdPreviewViewMode::Text);
        assert_eq!(view.text_layer(), UsdPreviewTextLayer::Composed);
        assert_eq!(view.projection(), UsdPreviewProjection::Perspective);
        assert_eq!(view.orbit().yaw, orbit.yaw);
        assert_eq!(view.orbit().pitch, orbit.pitch);
        assert_eq!(view.orbit().distance, orbit.distance);
        assert_eq!(view.orbit().target, orbit.target);

        let registry = app.world().resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let schema = lunco_api::discovery::discover_commands(&registry, None);
        for (name, fields) in [
            ("SetUsdPreviewViewMode", ["view", "mode"].as_slice()),
            ("SetUsdPreviewTextLayer", ["view", "layer"].as_slice()),
        ] {
            let command = schema
                .iter()
                .find(|command| command.name == name)
                .unwrap_or_else(|| panic!("{name} command is registered"));
            assert!(!command.defaulted);
            for field in fields {
                assert!(
                    command
                        .fields
                        .iter()
                        .any(|candidate| candidate.name == *field),
                    "{name} schema must expose `{field}`"
                );
            }
        }
    }

    #[test]
    fn preview_rendering_requires_the_exact_visible_visual_tab() {
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let camera = world.spawn_empty().id();
        let light = world.spawn_empty().id();
        let fill_light = world.spawn_empty().id();
        let preview = UsdPreviewId(21);
        let view_id = UsdPreviewViewId(34);
        let mut state = UsdViewportState::default();
        state.insert(UsdPreviewSession::new(
            preview,
            DocumentId::new(21),
            LayerId::root(),
            root,
            UsdPreviewStage::Mounted(Handle::default()),
            FIRST_PREVIEW_RENDER_LAYER,
            view_id,
        ));
        assert!(
            state
                .insert_view(UsdPreviewView::new(
                    view_id, preview, camera, light, fill_light,
                ))
                .is_ok()
        );

        let mut snapshot = WorkbenchSnapshot::default();
        let tab = TabId::instance(USD_PREVIEW_VIEW_PANEL_ID, view_id.0);
        snapshot.replace(
            None,
            None,
            vec![tab],
            vec![tab],
            vec![USD_PREVIEW_VIEW_PANEL_ID],
            Vec::new(),
            vec![USD_PREVIEW_VIEW_PANEL_ID],
        );
        assert!(preview_view_is_visible(&snapshot, &state, view_id));

        let sibling_tab = TabId::instance(USD_PREVIEW_VIEW_PANEL_ID, view_id.0 + 1);
        snapshot.replace(
            None,
            None,
            vec![tab, sibling_tab],
            vec![sibling_tab],
            vec![USD_PREVIEW_VIEW_PANEL_ID],
            Vec::new(),
            vec![USD_PREVIEW_VIEW_PANEL_ID],
        );
        assert!(!preview_view_is_visible(&snapshot, &state, view_id));

        let singleton = TabId::singleton(USD_VIEWPORT_PANEL_ID);
        snapshot.replace(
            None,
            None,
            vec![singleton],
            vec![singleton],
            vec![USD_VIEWPORT_PANEL_ID],
            Vec::new(),
            vec![USD_VIEWPORT_PANEL_ID],
        );
        assert!(preview_view_is_visible(&snapshot, &state, view_id));

        state.view_mut(view_id).expect("view exists").mode = UsdPreviewViewMode::Text;
        assert!(!preview_view_is_visible(&snapshot, &state, view_id));
    }

    #[test]
    fn repeated_preview_measurement_does_not_mark_view_state_changed() {
        let mut app = App::new();
        app.init_resource::<PanelRects>();
        app.init_resource::<ScenePickGate>();
        app.init_resource::<UsdPreviewFrameVisibility>();
        app.init_resource::<UsdPreviewRenderBudget>();
        app.add_observer(on_viewport_measured);

        let root = app.world_mut().spawn_empty().id();
        let camera = app
            .world_mut()
            .spawn(Camera {
                is_active: true,
                ..default()
            })
            .id();
        let light = app.world_mut().spawn_empty().id();
        let fill_light = app.world_mut().spawn_empty().id();
        let preview = UsdPreviewId(41);
        let view_id = UsdPreviewViewId(42);
        let rect = lunco_viewport_core::PanelRect {
            origin: UVec2::ZERO,
            size: UVec2::splat(640),
        };
        let mut state = UsdViewportState::default();
        state.insert(UsdPreviewSession::new(
            preview,
            DocumentId::new(41),
            LayerId::root(),
            root,
            UsdPreviewStage::Mounted(Handle::default()),
            FIRST_PREVIEW_RENDER_LAYER,
            view_id,
        ));
        let mut view = UsdPreviewView::new(view_id, preview, camera, light, fill_light);
        view.interactive_rect = Some(rect);
        assert!(state.insert_view(view).is_ok());
        app.insert_resource(state);
        app.world_mut().clear_trackers();

        app.world_mut().trigger(UsdViewportMeasured {
            view: view_id,
            over_scene: false,
            visible: true,
            image_rect: Some(rect),
        });

        let state = app
            .world()
            .get_resource_ref::<UsdViewportState>()
            .expect("preview state remains installed");
        assert!(!state.is_changed());
    }

    #[test]
    fn preview_text_reads_are_generation_matched_and_coalesced() {
        let mut app = App::new();
        app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<Assets<Image>>();
        app.init_resource::<DocumentRegistry<UsdDocument>>();
        app.init_resource::<UsdViewportState>();
        app.init_resource::<PendingUsdPreviewTextReads>();
        app.add_systems(Update, drain_pending_usd_preview_text_reads);

        app.init_resource::<Assets<UsdStageAsset>>();
        app.world_mut().insert_non_send(CanonicalStages::default());
        let source = "#usda 1.0\ndef Xform \"Initial\" {}\n";
        let doc = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .open_file("/tmp/usd_preview_text_generation.usda", source.to_string())
            .0;
        let recipe = app
            .world()
            .resource::<DocumentRegistry<UsdDocument>>()
            .host(doc)
            .unwrap()
            .document()
            .stage_recipe("file:///tmp/usd_preview_text_generation.usda", true)
            .unwrap();
        let stage = app
            .world_mut()
            .resource_mut::<Assets<UsdStageAsset>>()
            .add(UsdStageAsset::from_recipe(recipe).unwrap());
        let preview = UsdPreviewId(8);
        let view_id = UsdPreviewViewId(12);
        let session = create_preview_session(
            app.world_mut(),
            preview,
            doc,
            LayerId::root(),
            UsdPreviewStage::Mounted(stage),
            FIRST_PREVIEW_RENDER_LAYER,
            view_id,
        )
        .expect("preview session resources are available");
        let (view, _) = create_preview_view(
            app.world_mut(),
            preview,
            view_id,
            session.render_layer(),
            preview_quality(),
        )
        .expect("preview view resources are available");
        let mut state = UsdViewportState::default();
        state.insert(session);
        assert!(state.insert_view(view).is_ok());
        app.insert_resource(state);

        request_preview_text_read(app.world_mut(), preview);
        assert_eq!(
            app.world()
                .resource::<PendingUsdPreviewTextReads>()
                .tasks
                .len(),
            1
        );
        for _ in 0..100 {
            app.update();
            if app
                .world()
                .resource::<UsdViewportState>()
                .session(preview)
                .unwrap()
                .text_ready()
            {
                break;
            }
            std::thread::yield_now();
        }
        let session = app
            .world()
            .resource::<UsdViewportState>()
            .session(preview)
            .unwrap();
        assert!(session.text_ready());
        assert!(
            session
                .text
                .authored
                .as_deref()
                .unwrap()
                .contains("Initial")
        );
        assert!(
            session
                .text
                .composed
                .as_deref()
                .unwrap()
                .contains("Initial")
        );

        let updated = "#usda 1.0\ndef Xform \"Second\" {}\n";
        let latest = "#usda 1.0\ndef Xform \"Latest\" {}\n";
        {
            let mut registry = app
                .world_mut()
                .resource_mut::<DocumentRegistry<UsdDocument>>();
            registry
                .apply(
                    doc,
                    UsdOp::ReplaceSource {
                        edit_target: LayerId::root(),
                        text: updated.to_string(),
                    },
                )
                .expect("first replacement applies");
            registry
                .apply(
                    doc,
                    UsdOp::ReplaceSource {
                        edit_target: LayerId::root(),
                        text: latest.to_string(),
                    },
                )
                .expect("second replacement applies");
        }
        request_preview_text_read(app.world_mut(), preview);
        request_preview_text_read(app.world_mut(), preview);
        assert_eq!(
            app.world()
                .resource::<PendingUsdPreviewTextReads>()
                .tasks
                .len(),
            1,
            "rapid document edits remain behind one text read"
        );

        for _ in 0..100 {
            app.update();
            let session = app
                .world()
                .resource::<UsdViewportState>()
                .session(preview)
                .unwrap();
            if session.text_ready()
                && session
                    .text
                    .authored
                    .as_deref()
                    .is_some_and(|text| text.contains("Latest"))
            {
                break;
            }
            std::thread::yield_now();
        }
        let session = app
            .world()
            .resource::<UsdViewportState>()
            .session(preview)
            .unwrap();
        assert!(session.text_ready());
        assert!(session.text.authored.as_deref().unwrap().contains("Latest"));
        assert!(session.text.composed.as_deref().unwrap().contains("Latest"));
        assert!(!session.text.authored.as_deref().unwrap().contains("Second"));
    }

    #[test]
    fn preview_readiness_requires_own_projection_and_consumed_source_generation() {
        let mut app = App::new();
        app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<Assets<Image>>();
        app.init_resource::<Assets<UsdStageAsset>>();
        app.init_resource::<DocumentRegistry<UsdDocument>>();
        app.init_resource::<UsdViewportState>();
        app.init_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>();
        app.add_systems(Update, reconcile_preview_projection_state);

        let doc = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .open_file("/tmp/shared_preview_stage.usda", "#usda 1.0\n".to_string())
            .0;
        let stage = Handle::<UsdStageAsset>::default();
        let stage_id = stage.id();
        {
            let mut backed = app
                .world_mut()
                .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>();
            backed.track_preview(doc, "shared".into(), "scene.usda".into());
            backed.mark_applied(doc, stage_id, 0);
            backed.mark_stage_projected(stage_id);
        }
        let session = create_preview_session(
            app.world_mut(),
            UsdPreviewId(1),
            doc,
            LayerId::root(),
            UsdPreviewStage::Mounted(stage.clone()),
            FIRST_PREVIEW_RENDER_LAYER,
            UsdPreviewViewId(1),
        )
        .expect("preview session resources are available");
        let preview_root = session.scene_root();
        app.world_mut().entity_mut(preview_root).insert((
            UsdPrimPath {
                stage_handle: stage.clone(),
                path: "/World".into(),
            },
            UsdSceneProjected,
        ));
        app.world_mut().spawn((
            UsdPrimPath {
                stage_handle: stage.clone(),
                path: "/World/Rover".into(),
            },
            UsdSceneProjected,
            ChildOf(preview_root),
        ));

        // The active Twin intentionally shares the deduplicated stage handle
        // with its editor preview. Its entities must not participate in the
        // preview's readiness fence.
        let live_root = app
            .world_mut()
            .spawn((
                lunco_usd_bevy_scene::UsdSceneRoot,
                UsdPrimPath {
                    stage_handle: stage.clone(),
                    path: "/World".into(),
                },
                UsdSceneProjected,
            ))
            .id();
        app.world_mut().spawn((
            UsdPrimPath {
                stage_handle: stage,
                path: "/World/Rover".into(),
            },
            UsdSceneProjected,
            ChildOf(live_root),
        ));

        app.world_mut()
            .resource_mut::<UsdViewportState>()
            .insert(session);
        app.update();

        let session = app
            .world()
            .resource::<UsdViewportState>()
            .session(UsdPreviewId(1))
            .expect("preview session remains registered");
        assert!(session.projection_ready());
        assert_eq!(
            session.projected_generation(),
            app.world()
                .resource::<DocumentRegistry<UsdDocument>>()
                .host(doc)
                .expect("document remains open")
                .document()
                .generation()
        );
        let generation = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .apply(
                doc,
                UsdOp::AddPrim {
                    edit_target: LayerId::root(),
                    parent_path: "/".into(),
                    name: "Changed".into(),
                    type_name: Some("Scope".into()),
                    reference: None,
                    reference_prim_path: None,
                },
            )
            .expect("document edit succeeds")
            .new_gen
            .unwrap();
        app.update();
        assert!(
            !app.world()
                .resource::<UsdViewportState>()
                .session(UsdPreviewId(1))
                .unwrap()
                .projection_ready()
        );
        app.world_mut()
            .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
            .mark_applied(doc, stage_id, generation);
        app.update();
        assert!(
            !app.world()
                .resource::<UsdViewportState>()
                .session(UsdPreviewId(1))
                .unwrap()
                .projection_ready(),
            "application is not consumption"
        );
        let other_stage: AssetId<UsdStageAsset> = bevy::asset::AssetIndex::from_bits(11).into();
        {
            let mut backed = app
                .world_mut()
                .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>();
            backed.mark_applied(doc, other_stage, generation);
            backed.mark_stage_projected(other_stage);
        }
        app.update();
        assert!(
            !app.world()
                .resource::<UsdViewportState>()
                .session(UsdPreviewId(1))
                .unwrap()
                .projection_ready(),
            "another stage cannot authorize this lease"
        );
        {
            let mut backed = app
                .world_mut()
                .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>();
            backed.mark_applied(doc, stage_id, generation);
            backed.mark_stage_projected(stage_id);
        }
        app.update();
        let session = app
            .world()
            .resource::<UsdViewportState>()
            .session(UsdPreviewId(1))
            .unwrap();
        assert!(session.projection_ready());
        assert_eq!(session.projected_generation(), generation);
    }

    #[test]
    fn document_preview_ids_follow_document_instance_identity() {
        assert_eq!(
            UsdPreviewId::for_document(DocumentId::new(1)),
            UsdPreviewId(1)
        );
        assert_ne!(
            UsdPreviewId::for_document(DocumentId::new(1)),
            UsdPreviewId::for_document(DocumentId::new(2))
        );
    }

    #[test]
    fn preview_light_uses_its_owned_graphics_illuminance() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>();
        let mut settings = RenderingQualitySettings::default();
        settings.apply_profile(preview_quality());
        settings.editor_preview_illuminance = 42_000.0;
        app.insert_resource(settings);

        let profile = validated_preview_profile(app.world()).expect("quality is valid");
        let _session = create_preview_session(
            app.world_mut(),
            UsdPreviewId(1),
            DocumentId::new(1),
            LayerId::root(),
            UsdPreviewStage::Mounted(Handle::default()),
            FIRST_PREVIEW_RENDER_LAYER,
            UsdPreviewViewId(1),
        )
        .expect("preview resources are available");
        let (view, _) = create_preview_view(
            app.world_mut(),
            UsdPreviewId(1),
            UsdPreviewViewId(1),
            FIRST_PREVIEW_RENDER_LAYER,
            profile,
        )
        .expect("preview view resources are available");

        let mut lights = app
            .world_mut()
            .query::<(&DirectionalLight, &EditorPreviewLight)>();
        let mut illumination = lights
            .iter(app.world())
            .map(|(light, preview)| (preview.illuminance_scale, light.illuminance))
            .collect::<Vec<_>>();
        illumination.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(illumination, vec![(0.4, 42_000.0 * 0.4), (1.0, 42_000.0)]);
        let camera = app
            .world()
            .get_entity(view.camera())
            .expect("preview session creates its camera");
        assert!(camera.contains::<SceneCamera>());
        assert!(camera.contains::<GraphicsCameraDefaults>());
        assert_eq!(
            camera.get::<AmbientLight>().unwrap().brightness,
            42_000.0 * 0.18
        );
        assert_eq!(
            camera
                .get::<bevy::camera::Exposure>()
                .expect("preview camera uses the graphics exposure")
                .ev100,
            profile.camera_exposure_ev100
        );
    }

    #[test]
    fn preview_budget_bounds_dimensions_and_pixels() {
        let budget = UsdPreviewRenderBudget::default();
        let target = bounded_view_size(UVec2::new(8192, 4096), &budget)
            .expect("default presentation budget is valid");
        assert!(target.x <= budget.max_view_dimension);
        assert!(target.y <= budget.max_view_dimension);
        assert!(u64::from(target.x) * u64::from(target.y) <= budget.max_view_pixels);
        assert!(
            bounded_view_size(
                UVec2::new(800, 600),
                &UsdPreviewRenderBudget {
                    max_view_dimension: 0,
                    max_view_pixels: 1,
                    max_total_pixels: 1,
                },
            )
            .is_none()
        );
    }

    #[test]
    fn preview_pointer_buttons_match_view_navigation_contract() {
        use lunco_usd_viewport_core::preview_drag_channels;

        assert_eq!(
            preview_drag_channels(true, false, false, false, false),
            (false, true)
        );
        assert_eq!(
            preview_drag_channels(false, true, false, false, false),
            (false, true)
        );
        assert_eq!(
            preview_drag_channels(false, false, true, false, false),
            (true, false)
        );
        assert_eq!(
            preview_drag_channels(false, false, true, true, false),
            (false, true)
        );
        assert_eq!(
            preview_drag_channels(true, false, false, true, false),
            (false, true)
        );
        assert_eq!(
            preview_drag_channels(true, false, false, false, true),
            (false, false),
            "a primary drag captured by a gizmo must not pan the preview"
        );
    }

    #[test]
    fn preview_projection_modes_use_explicit_presentation_contract() {
        let perspective = preview_projection(UsdPreviewProjection::Perspective, 3.0);
        assert!(matches!(perspective, Projection::Perspective(_)));

        let orthographic = preview_projection(UsdPreviewProjection::Orthographic, 3.0);
        let Projection::Orthographic(orthographic) = orthographic else {
            panic!("orthographic preview mode must create an orthographic camera");
        };
        assert_eq!(orthographic.scale, 3.0);
        assert!(matches!(
            orthographic.scaling_mode,
            bevy::camera::ScalingMode::FixedVertical {
                viewport_height: 2.0
            }
        ));
    }

    #[test]
    fn views_share_projection_and_keep_presentation_isolated() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>();
        let first = create_preview_session(
            app.world_mut(),
            UsdPreviewId(1),
            DocumentId::new(1),
            LayerId::root(),
            UsdPreviewStage::Mounted(Handle::default()),
            FIRST_PREVIEW_RENDER_LAYER,
            UsdPreviewViewId(1),
        )
        .expect("session resources are available");
        let root = first.scene_root();
        let layer = first.render_layer();
        let mut state = UsdViewportState::default();
        state.insert(first);
        let profile = preview_quality();
        let (first_view, first_render_target) = create_preview_view(
            app.world_mut(),
            UsdPreviewId(1),
            UsdPreviewViewId(1),
            layer,
            profile,
        )
        .expect("first view resources are available");
        let (second_view, second_render_target) = create_preview_view(
            app.world_mut(),
            UsdPreviewId(1),
            UsdPreviewViewId(2),
            layer,
            profile,
        )
        .expect("second view resources are available");
        let first_camera = first_view.camera();
        let second_camera = second_view.camera();
        let first_image = first_render_target.image.clone();
        let second_image = second_render_target.image.clone();
        assert!(state.insert_view(first_view).is_ok());
        assert!(state.insert_view(second_view).is_ok());

        let session = state.session(UsdPreviewId(1)).expect("session is retained");
        assert_eq!(session.scene_root(), root);
        assert_eq!(session.render_layer(), layer);
        assert_ne!(first_camera, second_camera);
        assert_ne!(first_image, second_image);
        assert_eq!(state.view_count(), 2);
        assert_eq!(state.focused_view_id(), Some(UsdPreviewViewId(1)));
        assert!(state.focus_view(UsdPreviewViewId(2)));
        assert_eq!(state.focused_view_id(), Some(UsdPreviewViewId(2)));

        let (_session, views) = state.remove(UsdPreviewId(1)).expect("session can close");
        assert_eq!(views.len(), 2);
        assert_eq!(state.session_count(), 0);
        assert_eq!(state.view_count(), 0);
        assert_eq!(state.focused_view_id(), None);
    }
}
