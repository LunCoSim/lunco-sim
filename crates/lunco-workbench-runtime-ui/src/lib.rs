//! Generic retained exposure boundary for runtime-authored HTML UI.
//!
//! This crate is deliberately domain-free. Engine systems publish named,
//! already-sampled values into [`EngineExposures`]; HUI/Flair consume that
//! snapshot and own the retained tree, layout, and styling. A template does not
//! know whether a value came from a port, telemetry, physics, a script, or a
//! derived engine capability.
//!
//! Twin-authored forms use the same retained HUI tree: put `tag:ui_form` and
//! `tag:ui_field` on an `<input type="text">` or `<input type="number">`.
//! Legacy `<text>` fields can opt in with `tag:ui_input="text|number"`.
//! Use `tag:ui_value` for labels projected from the form state,
//! `tag:ui_status="true"` for status text, and
//! `tag:ui_scroll_area="vertical|horizontal|both"` on a scrollable `<node>`.
//! A button tagged with `ui_form` receives its current form snapshot as
//! `parameters.fields` alongside its authored action tags. Values remain
//! strings here so each Twin can own its validation and domain rules. Set
//! `tag:ui_tab_index` on an input to add it to the surface's keyboard tab order.
//! Use `tag:class` for Flair CSS classes; the runtime maps it to Flair's
//! `ClassList` component. A draggable window moves only when a pointer drag
//! starts on a descendant tagged `tag:ui_drag_handle="true"`. A resizable
//! window changes size only from a descendant tagged
//! `tag:ui_resize_handle="true"`.
mod accessibility;
mod chart;
mod choice;
mod diagnostics;
mod dock_panels;
mod select;
mod table;
mod ui_probe;
mod values;
pub use diagnostics::{RuntimeUiDiagnostic, RuntimeUiDiagnosticKind, RuntimeUiDiagnostics};
pub use values::{
    ClearRuntimeUiValues, InspectRuntimeUiValues, RuntimeUiValue, RuntimeUiValues,
    SetRuntimeUiValues,
};

use bevy::ecs::entity::EntityHashSet;
use bevy::input::mouse::MouseScrollPixelsPerLine;
use bevy::picking::Pickable;
use bevy::picking::events::{PointerClick, PointerDrag, PointerScroll};
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::render::{ExtractSchedule, MainWorld, Render, RenderApp, RenderSystems};
use bevy::text::{EditableText, EditableTextFilter, EditableTextSystems, RemSize};
use bevy::ui::picking_backend::{UiPickingCamera, UiPickingSettings};
use bevy::window::PrimaryWindow;
use bevy_egui::{PrimaryEguiContext, egui};
use bevy_flair::prelude::{ClassList, InlineStyle, StyleSheet, Styled};
use bevy_hui::prelude::{
    CompileContextEvent, CompileNodeEvent, FunctionBindings, HtmlFunctions, HtmlNode, HtmlStyle,
    HtmlTemplate, OnUiPress, Tags, TemplateProperties, UiId,
};
use lunco_assets_runtime::JsonAssetScopeChanged;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::AppSceneExt;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_hooks::HookValue;
use lunco_render::SceneCamera;
use lunco_viewport_core::SceneViewport;
use lunco_workbench_core::presentation::WorkbenchOverlayCamera;
use lunco_workbench_core::scene_pick::ScenePickGate;
use lunco_workbench_core::viewport::PanelRects;
use lunco_workbench_core::{PanelId, PanelMenuGroup, PanelSlot, WorkbenchSnapshot};
use lunco_workbench_state::{RuntimeSurfaceLayout, RuntimeSurfaceLayouts};
use lunco_workspace::{TwinClosed, TwinId, WorkspaceResource};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};

lunco_hooks::declare_hook! {
    id: "runtime.ui.recording",
    owner: "lunco-workbench-runtime-ui",
    description: "Select visible runtime UI surface ids for an active recording.",
    signature: [facts: Map],
    output: ArrayOfString,
    deterministic: false,
    required: false,
    installable: true,
}

/// A semantic action emitted by an authored runtime surface.
///
/// The runtime transports the authored identifier without interpreting its
/// domain meaning. The host or Rhai policy owns the resulting command/event.
#[derive(Event, Clone, Debug, PartialEq)]
pub struct RuntimeUiAction {
    /// Owner captured when input emitted the action, before deferred delivery.
    pub scope: RuntimeUiActionScope,
    /// Twin-authored semantic action identifier.
    pub action: String,
    /// Typed parameter map attached by the authored node's tags. The runtime
    /// transports this generic value without assigning domain meaning.
    pub parameters: HookValue,
    /// HUI node that emitted the action.
    pub source: Entity,
}

/// Values and operator status for a Twin-authored form embedded in HUI markup.
/// Forms are keyed by the Twin that published them so a delayed action cannot
/// read values from a different active Twin.
#[derive(Resource, Default)]
pub struct RuntimeUiForms {
    owner_twin_id: Option<u64>,
    forms: BTreeMap<String, RuntimeUiFormState>,
    published_data_sources: HashMap<(String, String), Vec<ExposureValue>>,
}

impl RuntimeUiForms {
    /// The rows last published for one Twin data source. They outlive a surface
    /// policy replacing the surface's exposure properties.
    pub fn published_rows(&self, namespace: &str, source: &str) -> Option<&[ExposureValue]> {
        self.published_data_sources
            .get(&(namespace.to_owned(), source.to_owned()))
            .map(Vec::as_slice)
    }
}

#[derive(Default)]
struct RuntimeUiFormState {
    values: BTreeMap<String, String>,
    status: String,
    pending_fields: HashSet<String>,
}

#[derive(Component, Clone, Debug)]
struct RuntimeUiTextInput {
    owner_twin_id: u64,
    form_id: String,
    field_id: String,
}

#[derive(Component)]
struct RuntimeUiHtmlInput;

#[derive(Component)]
struct RuntimeUiHtmlInputAttributesCompiled;

#[derive(Component)]
struct RuntimeUiScrollArea {
    horizontal: bool,
    vertical: bool,
}

fn runtime_ui_scroll_axes(value: &str) -> Option<(bool, bool)> {
    match value {
        "vertical" => Some((false, true)),
        "horizontal" => Some((true, false)),
        "both" => Some((true, true)),
        _ => None,
    }
}

#[cfg(test)]
mod runtime_ui_scroll_axis_tests {
    use super::runtime_ui_scroll_axes;
    use super::{RuntimeUiScrollArea, scroll_runtime_ui_horizontal_area_with_vertical_wheel};
    use bevy::camera::NormalizedRenderTarget;
    use bevy::input::mouse::{MouseScrollPixelsPerLine, MouseScrollUnit};
    use bevy::input::touch::TouchPhase;
    use bevy::picking::backend::HitData;
    use bevy::picking::events::{Pointer, PointerScroll};
    use bevy::picking::pointer::{Location, PointerId};
    use bevy::prelude::*;

    #[test]
    fn authored_scroll_area_declares_its_supported_axes() {
        assert_eq!(runtime_ui_scroll_axes("vertical"), Some((false, true)));
        assert_eq!(runtime_ui_scroll_axes("horizontal"), Some((true, false)));
        assert_eq!(runtime_ui_scroll_axes("both"), Some((true, true)));
        assert_eq!(runtime_ui_scroll_axes("diagonal"), None);
    }

    #[test]
    fn horizontal_area_maps_vertical_wheel_to_clamped_x_scroll() {
        let mut app = App::new();
        app.insert_resource(MouseScrollPixelsPerLine::default())
            .add_observer(scroll_runtime_ui_horizontal_area_with_vertical_wheel);
        let area = app
            .world_mut()
            .spawn((
                Node {
                    overflow: Overflow {
                        x: OverflowAxis::Scroll,
                        y: OverflowAxis::Visible,
                    },
                    ..default()
                },
                ComputedNode {
                    size: Vec2::new(100.0, 40.0),
                    content_size: Vec2::new(300.0, 40.0),
                    inverse_scale_factor: 1.0,
                    ..default()
                },
                ScrollPosition::default(),
                RuntimeUiScrollArea {
                    horizontal: true,
                    vertical: false,
                },
            ))
            .id();
        let pointer = Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 0,
                    height: 0,
                },
                position: Vec2::ZERO,
            },
        );
        let wheel = |y| PointerScroll {
            entity: area,
            pointer: pointer.clone(),
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y,
            hit: HitData {
                camera: Entity::PLACEHOLDER,
                depth: 0.0,
                position: None,
                normal: None,
                extra: None,
            },
            phase: TouchPhase::Moved,
        };

        app.world_mut().trigger(wheel(-3.0));
        assert_eq!(app.world().get::<ScrollPosition>(area).unwrap().x, 200.0);
        app.world_mut().trigger(wheel(3.0));
        assert_eq!(app.world().get::<ScrollPosition>(area).unwrap().x, 0.0);
    }
}

/// Set or patch a Twin-authored HTML form's current values. Values are strings
/// at the form boundary; Twin policy owns domain parsing and validation.
#[lunco_core::Command(default, window)]
pub struct SetRuntimeUiFormValues {
    pub form_id: String,
    pub values: BTreeMap<String, String>,
}

/// Publish keyed rows from the active Twin's presentation policy. A declared
/// data source can feed a native dropdown without creating a hidden HUI list;
/// collection sources use the same rows for their authored HUI host.
#[lunco_core::Command(default, window)]
pub struct SetRuntimeUiDataSource {
    pub namespace: String,
    pub source: String,
    pub items: Vec<BTreeMap<String, String>>,
}

/// Set the inline status text for a Twin-authored HTML form.
#[lunco_core::Command(default, window)]
pub struct SetRuntimeUiFormStatus {
    pub form_id: String,
    pub status: String,
}

/// Read Twin-scoped form values for runtime integration tests and diagnostics.
#[lunco_core::Command(default, window)]
pub struct InspectRuntimeUiForm {
    pub form_id: String,
}

/// Set whether a dismissible HUD in the current scene may be displayed.
#[lunco_core::Command(default, window)]
pub struct SetRuntimeHudVisibility {
    /// Surface id from InspectRuntimeHuds.
    pub id: String,
    /// True or false overrides the authored visibility setting; omission resets to automatic.
    pub visible: Option<bool>,
}

/// Inspect user permission, current eligibility and actual retained HUD visibility.
#[lunco_core::Command(default, window)]
pub struct InspectRuntimeHuds {}

/// Origin lifetime of semantic UI input. A deferred event cannot acquire the
/// next Twin or scene merely because its handler runs after a reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeUiActionScope {
    /// Workspace Twin active when input occurred, including no active Twin.
    pub owner_twin_id: Option<u64>,
    /// Optional scene target, independent of the UI's execution cadence.
    pub lifetime: lunco_core::InteractionLifetime,
    application: bool,
}

impl RuntimeUiActionScope {
    /// Capture the authoritative workspace and scene publications at input time.
    pub fn capture(
        workspace: Option<&lunco_workspace::WorkspaceResource>,
        scene: Option<&lunco_core::SceneTransitionCoordinator>,
    ) -> Self {
        Self {
            owner_twin_id: workspace.and_then(|w| w.active_twin).map(|id| id.raw()),
            lifetime: lunco_core::InteractionLifetime::capture_scene(scene),
            application: false,
        }
    }

    /// Capture an application/Twin/provider action without a scene target.
    pub fn capture_owner(workspace: Option<&lunco_workspace::WorkspaceResource>) -> Self {
        Self {
            owner_twin_id: workspace.and_then(|w| w.active_twin).map(|id| id.raw()),
            lifetime: lunco_core::InteractionLifetime::Owner,
            application: false,
        }
    }

    /// An application action has no active-Twin target.
    fn application() -> Self {
        Self {
            owner_twin_id: None,
            lifetime: lunco_core::InteractionLifetime::Owner,
            application: true,
        }
    }

    /// The presentation layer entitled to interpret this action.
    pub fn surface_owner(self) -> RuntimeUiSurfaceOwner {
        if self.application {
            RuntimeUiSurfaceOwner::Application
        } else {
            RuntimeUiSurfaceOwner::Workspace
        }
    }

    /// Reject stale input before interpreting any semantic action.
    pub fn validate(
        &self,
        workspace: Option<&lunco_workspace::WorkspaceResource>,
        scene: Option<&lunco_core::SceneTransitionCoordinator>,
    ) -> Result<(), String> {
        if !self.application
            && self.owner_twin_id != workspace.and_then(|w| w.active_twin).map(|id| id.raw())
        {
            return Err("UI action belongs to a retired Twin".into());
        }
        self.lifetime.validate(scene)
    }
}

fn authored_action_scope(
    world: &bevy::ecs::world::DeferredWorld,
    source: Entity,
) -> Option<RuntimeUiActionScope> {
    let mut entity = source;
    loop {
        if let Some(surface) = world.get::<RuntimeUiSurface>(entity) {
            return Some(surface.action_scope(
                world.get_resource::<WorkspaceResource>(),
                world.get_resource::<lunco_core::SceneTransitionCoordinator>(),
                world.get_resource::<EngineExposures>(),
            ));
        }
        let parent = world.get::<ChildOf>(entity)?;
        entity = parent.parent();
    }
}

#[derive(Message, Clone, Copy, Debug)]
struct RuntimeUiSurfaceDragged {
    entity: Entity,
    delta: Vec2,
}

#[derive(Message, Clone, Copy, Debug)]
struct RuntimeUiSurfaceReset {
    entity: Entity,
}

#[derive(Message, Clone, Copy, Debug)]
struct RuntimeUiSurfaceResized {
    entity: Entity,
    delta: Vec2,
}

fn emit_runtime_ui_surface_drag(
    mut trigger: On<PointerDrag>,
    mut drags: MessageWriter<RuntimeUiSurfaceDragged>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    tags: Query<&Tags>,
) {
    if trigger.button != PointerButton::Primary {
        return;
    }
    // This observer is scoped to the surface root. During event bubbling,
    // `trigger.entity` is that root; preserve the original HUI hit target to
    // determine whether the drag began on the authored handle.
    let root = trigger.entity;
    let hit = trigger.trigger().original_event_target;
    if !roots.get(root).is_ok_and(|(_, surface)| surface.draggable)
        || !is_runtime_ui_drag_handle(hit, root, &parents, &tags)
    {
        return;
    }
    drags.write(RuntimeUiSurfaceDragged {
        entity: root,
        delta: trigger.delta,
    });
    trigger.propagate(false);
}

fn emit_runtime_ui_surface_resize(
    mut trigger: On<PointerDrag>,
    mut resizes: MessageWriter<RuntimeUiSurfaceResized>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    tags: Query<&Tags>,
) {
    if trigger.button != PointerButton::Primary {
        return;
    }
    let root = trigger.entity;
    let hit = trigger.trigger().original_event_target;
    if !roots.get(root).is_ok_and(|(_, surface)| surface.resizable)
        || !is_runtime_ui_handle(hit, root, "ui_resize_handle", &parents, &tags)
    {
        return;
    }
    resizes.write(RuntimeUiSurfaceResized {
        entity: root,
        delta: trigger.delta,
    });
    trigger.propagate(false);
}

/// Only authored drag handles move a window surface. Without this boundary,
/// pointer drags bubble from every HUI child and make ordinary form controls
/// move the entire panel while the user tries to edit or activate them.
fn is_runtime_ui_drag_handle(
    hit: Entity,
    root: Entity,
    parents: &Query<&ChildOf>,
    tags: &Query<&Tags>,
) -> bool {
    is_runtime_ui_handle(hit, root, "ui_drag_handle", parents, tags)
}

fn is_runtime_ui_handle(
    hit: Entity,
    root: Entity,
    tag: &str,
    parents: &Query<&ChildOf>,
    tags: &Query<&Tags>,
) -> bool {
    let mut current = hit;
    for _ in 0..64 {
        if current == root {
            return false;
        }
        if tags
            .get(current)
            .ok()
            .and_then(|tags| tags.tags().get(tag))
            .is_some_and(|value| value == "true")
        {
            return true;
        }
        let Ok(parent) = parents.get(current) else {
            return false;
        };
        current = parent.parent();
    }
    false
}

/// Reset a draggable or resizable runtime surface from a primary-button double click.
///
/// This is global because the picked entity is usually a retained HUI child.
/// Other global click observers may intentionally stop propagation at that leaf,
/// so a root-scoped observer cannot reliably receive the event. The authored
/// surface root remains the only entity that owns the reset message; this
/// traversal only resolves that owner from the picked child.
fn emit_runtime_ui_surface_reset(
    mut trigger: On<PointerClick>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    tags: Query<&Tags>,
    mut resets: MessageWriter<RuntimeUiSurfaceReset>,
) {
    if trigger.button != PointerButton::Primary || trigger.count < 2 {
        return;
    }
    let hit = trigger.trigger().original_event_target;
    let Some(entity) = runtime_ui_surface_ancestor(hit, &roots, &parents) else {
        return;
    };
    let Ok((_, surface)) = roots.get(entity) else {
        return;
    };
    let drag_handle = surface.draggable && is_runtime_ui_drag_handle(hit, entity, &parents, &tags);
    let resize_handle =
        surface.resizable && is_runtime_ui_handle(hit, entity, "ui_resize_handle", &parents, &tags);
    if !drag_handle && !resize_handle {
        return;
    }
    resets.write(RuntimeUiSurfaceReset { entity });
    trigger.propagate(false);
}

/// Bind one HUI callback name to a semantic runtime action.
fn register_action(functions: &mut HtmlFunctions, callback: impl Into<String>, action: String) {
    functions.register(
        callback,
        move |In(source): In<Entity>, mut world: bevy::ecs::world::DeferredWorld| {
            let Some(scope) = authored_action_scope(&world, source) else {
                return;
            };
            world.trigger(RuntimeUiAction {
                scope,
                action: action.clone(),
                source,
                parameters: HookValue::Map(Vec::new()),
            });
        },
    );
}

/// Bind the HUI `tag:action` convention once. The action value is a
/// dynamic template property, so Twin/Rhai can choose it without adding a
/// manifest callback or a Rust enum arm.
const DYNAMIC_ACTION_CALLBACK: &str = "runtime_ui_authored_action";

fn register_dynamic_action(functions: &mut HtmlFunctions) {
    functions.register(
        DYNAMIC_ACTION_CALLBACK,
        |In(source): In<Entity>, mut world: bevy::ecs::world::DeferredWorld| {
            let Some(tags) = world.get::<Tags>(source) else {
                return;
            };
            let action = tags.tags().get("action").cloned().unwrap_or_default();
            let Some(scope) = authored_action_scope(&world, source) else {
                return;
            };
            let form_id = tags.tags().get("ui_form").map(String::as_str);
            let form_values = form_id.and_then(|form_id| {
                world
                    .get_resource::<RuntimeUiForms>()
                    .filter(|forms| forms.owner_twin_id == scope.owner_twin_id)
                    .and_then(|forms| forms.forms.get(form_id))
                    .map(|form| &form.values)
            });
            let parameters = runtime_ui_action_parameters(tags, form_values);
            world.trigger(RuntimeUiAction {
                scope,
                action,
                source,
                parameters,
            });
        },
    );
}

/// Bridge HUI's namespaced HTML class tag to Flair's retained class list.
/// Plain `class="..."` is parsed as a Flair style attribute by HUI, so
/// runtime-authored templates use `tag:class="..."` for CSS selectors.
fn sync_runtime_ui_html_classes(
    mut commands: Commands,
    nodes: Query<(Entity, &Tags), Changed<Tags>>,
) {
    for (entity, tags) in &nodes {
        // HUI may replace a template node before deferred styling is applied.
        // The replacement receives its own Tags change.
        if let Some(classes) = tags.tags().get("class") {
            commands.entity(entity).try_insert(ClassList::new(classes));
        } else {
            commands.entity(entity).try_remove::<ClassList>();
        }
    }
}

fn runtime_ui_action_parameters(
    tags: &Tags,
    form_values: Option<&BTreeMap<String, String>>,
) -> HookValue {
    let mut fields = tags
        .tags()
        .iter()
        .filter(|(key, _)| key.as_str() != "action")
        .map(|(key, value)| (key.clone(), HookValue::str(value.clone())))
        .collect::<Vec<_>>();
    if let Some(form_values) = form_values {
        fields.push((
            "fields".to_owned(),
            HookValue::map(
                form_values
                    .iter()
                    .map(|(key, value)| (key.clone(), HookValue::str(value.clone()))),
            ),
        ));
    }
    HookValue::Map(fields)
}

#[lunco_core::on_command(SetRuntimeUiFormValues)]
fn on_set_runtime_ui_form_values(
    trigger: On<SetRuntimeUiFormValues>,
    workspace: Option<Res<WorkspaceResource>>,
    mut forms: ResMut<RuntimeUiForms>,
    mut exposures: Option<ResMut<EngineExposures>>,
    diagnostics: Option<ResMut<RuntimeUiDiagnostics>>,
) -> Result<Ack, String> {
    let owner = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        .ok_or_else(|| "SetRuntimeUiFormValues requires an active Twin".to_owned())?;
    let event = trigger.event();
    if event.form_id.trim().is_empty() || event.form_id.len() > 64 {
        return Err("form_id must contain 1 to 64 characters".to_owned());
    }
    if event.values.len() > 64 {
        return Err("a runtime HTML form may contain at most 64 values".to_owned());
    }
    for (field, value) in &event.values {
        if field.trim().is_empty() || field.len() > 64 {
            return Err("form field ids must contain 1 to 64 characters".to_owned());
        }
        if value.len() > 2048 {
            return Err(format!("value for `{field}` exceeds 2048 characters"));
        }
    }
    if forms.owner_twin_id != Some(owner) {
        clear_runtime_ui_data_sources(&mut forms, exposures.as_deref_mut());
        forms.forms.clear();
        forms.owner_twin_id = Some(owner);
    }
    let form = forms.forms.entry(event.form_id.clone()).or_default();
    form.pending_fields.extend(event.values.keys().cloned());
    form.values.extend(event.values.clone());
    if let Some(mut diagnostics) = diagnostics {
        diagnostics.resolve_subject(
            RuntimeUiDiagnosticKind::FormMissing,
            &format!("form:{}", event.form_id),
        );
    }
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(SetRuntimeUiDataSource)]
fn on_set_runtime_ui_data_source(
    trigger: On<SetRuntimeUiDataSource>,
    workspace: Option<Res<WorkspaceResource>>,
    surfaces: Query<&RuntimeUiSurface>,
    manifest_state: Option<Res<RuntimeUiManifestState>>,
    mut forms: ResMut<RuntimeUiForms>,
    mut exposures: Option<ResMut<EngineExposures>>,
    diagnostics: Option<ResMut<RuntimeUiDiagnostics>>,
) -> Result<Ack, String> {
    let active_twin = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .ok_or_else(|| "SetRuntimeUiDataSource requires an active Twin".to_owned())?;
    let event = trigger.event();
    let result = publish_runtime_ui_data_source(
        active_twin,
        &event.namespace,
        &event.source,
        &event.items,
        &surfaces,
        manifest_state.as_deref(),
        &mut forms,
        exposures.as_deref_mut(),
    );
    // A rejected publication is also shown where an author looks: the
    // surface's diagnostics, until the source is published within its limits.
    let surface = manifest_state.as_deref().and_then(|state| {
        state
            .manifest()
            .into_iter()
            .flat_map(|manifest| &manifest.surfaces)
            .find(|surface| {
                surface.namespace == event.namespace
                    && surface
                        .data_sources
                        .iter()
                        .any(|source| source.source == event.source)
            })
            .map(|surface| (surface.id.clone(), surface.source.clone()))
    });
    if let (Some(mut diagnostics), Some((surface, file))) = (diagnostics, surface) {
        let subject = format!("data:{}", event.source);
        match &result {
            Ok(_) => diagnostics.resolve(&surface, RuntimeUiDiagnosticKind::DataRejected, &subject),
            Err(error) => diagnostics.report(RuntimeUiDiagnostic {
                surface,
                kind: RuntimeUiDiagnosticKind::DataRejected,
                file,
                subject,
                reason: format!(
                    "data source `{}` was not published and keeps its previous rows: {error}",
                    event.source
                ),
            }),
        }
    }
    result
}

fn publish_runtime_ui_data_source(
    active_twin: TwinId,
    namespace: &str,
    source: &str,
    items: &[BTreeMap<String, String>],
    surfaces: &Query<&RuntimeUiSurface>,
    manifest_state: Option<&RuntimeUiManifestState>,
    forms: &mut RuntimeUiForms,
    mut exposures: Option<&mut EngineExposures>,
) -> Result<Ack, String> {
    let owner = active_twin.raw();
    if namespace.trim().is_empty() || namespace.len() > 96 {
        return Err("namespace must contain 1 to 96 characters".to_owned());
    }
    if source.trim().is_empty() || source.len() > 64 {
        return Err("source must contain 1 to 64 characters".to_owned());
    }
    // Resolve standalone data sources from the active manifest before HUI
    // mounts. The mounted-root fallback only supports collection declarations
    // when a manifest state is not available. A known manifest that omits a
    // source must reject it instead of accepting stale mounted metadata.
    let mounted_collection_source = || {
        surfaces.iter().find_map(|surface| {
            (surface.namespace == namespace && surface.owner == RuntimeUiSurfaceOwner::Workspace)
                .then(|| {
                    surface
                        .collections
                        .iter()
                        .find(|collection| collection.source == source)
                        .map(|collection| collection.key.clone())
                })
                .flatten()
        })
    };
    let source_key = match manifest_state {
        Some(state) => match state.find_data_source(Some(active_twin), namespace, source)? {
            Some(Some(key)) => Some(key),
            Some(None) => None,
            None => mounted_collection_source(),
        },
        None => mounted_collection_source(),
    };
    let Some(source_key) = source_key else {
        return Err(format!(
            "`{source}` is not a declared data source on runtime surface `{namespace}`"
        ));
    };
    let rows = runtime_ui_data_source_value(&source_key, items)?;
    let ExposureValue::Array(rows) = rows else {
        unreachable!("validated runtime UI data source rows are always an array")
    };
    let Some(exposures) = exposures.as_deref_mut() else {
        return Err("EngineExposures is not available for runtime UI data sources".to_owned());
    };
    if forms.owner_twin_id != Some(owner) {
        clear_runtime_ui_data_sources(forms, Some(exposures));
        forms.forms.clear();
        forms.owner_twin_id = Some(owner);
    }
    exposures
        .writer(namespace)
        .property(source, ExposureValue::Array(rows.clone()));
    forms
        .published_data_sources
        .insert((namespace.to_owned(), source.to_owned()), rows);
    Ok(Ack::new(OpId::new()))
}

fn runtime_ui_data_source_value(
    key_field: &str,
    items: &[BTreeMap<String, String>],
) -> Result<ExposureValue, String> {
    const MAX_ITEMS: usize = 128;
    const MAX_FIELDS_PER_ITEM: usize = 32;
    const MAX_TOTAL_BYTES: usize = 262_144;
    if items.len() > MAX_ITEMS {
        return Err(format!(
            "a runtime UI data source may contain at most {MAX_ITEMS} rows"
        ));
    }
    let mut seen = HashSet::with_capacity(items.len());
    let mut total_bytes = 0usize;
    let mut rows = Vec::with_capacity(items.len());
    for (row_index, item) in items.iter().enumerate() {
        if item.is_empty() || item.len() > MAX_FIELDS_PER_ITEM {
            return Err(format!(
                "data source row {} must contain 1 to {MAX_FIELDS_PER_ITEM} fields",
                row_index + 1
            ));
        }
        let Some(key) = item.get(key_field).filter(|key| !key.trim().is_empty()) else {
            return Err(format!(
                "data source row {} is missing its non-empty `{key_field}` key",
                row_index + 1
            ));
        };
        if !seen.insert(key.as_str()) {
            return Err(format!("data source key `{key}` appears more than once"));
        }
        let mut fields = Vec::with_capacity(item.len());
        for (name, value) in item {
            if name.trim().is_empty() || name.len() > 64 {
                return Err(format!(
                    "data source row {} contains an invalid field name",
                    row_index + 1
                ));
            }
            if value.len() > 2048 {
                return Err(format!(
                    "data source value `{name}` exceeds 2048 characters"
                ));
            }
            total_bytes = total_bytes
                .saturating_add(name.len())
                .saturating_add(value.len());
            if total_bytes > MAX_TOTAL_BYTES {
                return Err(format!(
                    "runtime UI data source exceeds {MAX_TOTAL_BYTES} bytes"
                ));
            }
            fields.push((name.clone(), ExposureValue::Text(value.clone())));
        }
        rows.push(ExposureValue::Map(fields));
    }
    Ok(ExposureValue::Array(rows))
}

fn clear_runtime_ui_data_sources(
    forms: &mut RuntimeUiForms,
    exposures: Option<&mut EngineExposures>,
) {
    let Some(exposures) = exposures else {
        forms.published_data_sources.clear();
        return;
    };
    for ((namespace, source), _) in forms.published_data_sources.drain() {
        if exposures.surfaces.contains_key(&namespace) {
            exposures.writer(&namespace).remove_property(&source);
        }
    }
}

#[lunco_core::on_command(SetRuntimeUiFormStatus)]
fn on_set_runtime_ui_form_status(
    trigger: On<SetRuntimeUiFormStatus>,
    workspace: Option<Res<WorkspaceResource>>,
    mut forms: ResMut<RuntimeUiForms>,
) -> Result<Ack, String> {
    let owner = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        .ok_or_else(|| "SetRuntimeUiFormStatus requires an active Twin".to_owned())?;
    if forms.owner_twin_id != Some(owner) {
        return Err("SetRuntimeUiFormStatus does not own the active Twin form".to_owned());
    }
    let form = forms
        .forms
        .get_mut(&trigger.event().form_id)
        .ok_or_else(|| "the requested runtime HTML form is not initialized".to_owned())?;
    form.status = trigger.event().status.chars().take(500).collect();
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(InspectRuntimeUiForm)]
fn on_inspect_runtime_ui_form(
    trigger: On<InspectRuntimeUiForm>,
    workspace: Option<Res<WorkspaceResource>>,
    forms: Res<RuntimeUiForms>,
    surfaces: Query<(Entity, &RuntimeUiSurface)>,
    workspace_pages: Query<&RuntimeUiWorkspacePageRoot>,
    rows: Query<&RuntimeUiCollectionRow>,
) -> Result<Ack, String> {
    let owner = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        .ok_or_else(|| "InspectRuntimeUiForm requires an active Twin".to_owned())?;
    if forms.owner_twin_id != Some(owner) {
        return Err("the active Twin has not initialized this HTML form".to_owned());
    }
    let form = forms
        .forms
        .get(&trigger.event().form_id)
        .ok_or_else(|| "the requested runtime HTML form is not initialized".to_owned())?;
    let mounted_workspace_pages = surfaces.iter().filter_map(|(entity, surface)| {
        let active = surface.active_workspace_page.as_ref()?;
        workspace_pages
            .iter()
            .any(|page| page.owner == entity && page.page_id == *active)
            .then(|| (surface.layout_id.clone(), HookValue::str(active.clone())))
    });
    let published_rows = forms
        .published_data_sources
        .iter()
        .map(|((namespace, source), rows)| {
            (
                format!("{namespace}/{source}"),
                HookValue::UInt(rows.len() as u64),
            )
        })
        .collect::<Vec<_>>();
    Ok(Ack::with_data(
        OpId::new(),
        lunco_hooks::HookValue::map([
            ("form_id", HookValue::str(trigger.event().form_id.clone())),
            ("field_count", HookValue::UInt(form.values.len() as u64)),
            ("status", HookValue::str(form.status.clone())),
            ("owner_twin_id", HookValue::UInt(owner)),
            ("data_sources", HookValue::map(published_rows)),
            (
                "surfaces",
                HookValue::map(surfaces.iter().map(|(_, surface)| {
                    (surface.layout_id.clone(), HookValue::Bool(surface.mounted))
                })),
            ),
            (
                "mounted_workspace_pages",
                HookValue::map(mounted_workspace_pages),
            ),
            (
                "rendered_row_count",
                HookValue::UInt(rows.iter().count() as u64),
            ),
            (
                "fields",
                HookValue::map(
                    form.values
                        .iter()
                        .map(|(key, value)| (key.clone(), HookValue::str(value.clone()))),
                ),
            ),
        ]),
    ))
}

fn on_runtime_ui_form_owner_closed(
    trigger: On<TwinClosed>,
    mut forms: ResMut<RuntimeUiForms>,
    mut exposures: Option<ResMut<EngineExposures>>,
) {
    if forms.owner_twin_id == Some(trigger.event().twin.raw()) {
        clear_runtime_ui_data_sources(&mut forms, exposures.as_deref_mut());
        *forms = RuntimeUiForms::default();
    }
}

fn attach_runtime_ui_text_inputs(
    theme: Option<Res<lunco_theme::Theme>>,
    mut commands: Commands,
    candidates: Query<
        (Entity, &Tags, Option<&Text>, Option<&TemplateProperties>),
        Without<RuntimeUiTextInput>,
    >,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    workspace: Option<Res<WorkspaceResource>>,
    forms: Res<RuntimeUiForms>,
) {
    let Some(owner) = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
    else {
        return;
    };
    if forms.owner_twin_id != Some(owner) {
        return;
    }
    for (entity, tags, text, properties) in &candidates {
        let tags = tags.tags();
        let (Some(form_id), Some(field_id)) = (tags.get("ui_form"), tags.get("ui_field")) else {
            continue;
        };
        let kind = tags.get("ui_input").map(String::as_str).or_else(|| {
            properties.and_then(|properties| properties.get("type").map(String::as_str))
        });
        let Some(kind) = kind else {
            continue;
        };
        if form_id.is_empty() || field_id.is_empty() || !matches!(kind, "text" | "number") {
            continue;
        }
        let Some(surface_root) = runtime_ui_surface_ancestor(entity, &roots, &parents) else {
            continue;
        };
        let Ok((_, surface)) = roots.get(surface_root) else {
            continue;
        };
        if !surface.mounted || !forms.forms.contains_key(form_id) {
            continue;
        }
        let initial = forms.forms[form_id]
            .values
            .get(field_id)
            .cloned()
            .or_else(|| properties.and_then(|properties| properties.get("value").cloned()))
            .or_else(|| text.map(|text| text.0.clone()))
            .unwrap_or_default();
        let mut editable = EditableText::new(initial);
        editable.max_characters = tags
            .get("ui_max_chars")
            .and_then(|value| value.parse::<usize>().ok())
            .or_else(|| match kind {
                "text" => Some(256),
                "number" => Some(32),
                _ => None,
            });
        let mut entity_commands = commands.entity(entity);
        // Older Twin templates used a Bevy `<text>` node as an editable input.
        // Remove its static text marker and renderer flags before attaching the
        // editable renderer; `TextLayout` still supplies the shared layout data.
        entity_commands
            .remove::<Text>()
            .remove::<bevy::ui::TextNodeFlags>();
        entity_commands.insert((
            RuntimeUiTextInput {
                owner_twin_id: owner,
                form_id: form_id.clone(),
                field_id: field_id.clone(),
            },
            bevy_ui_widgets::TextInput,
            bevy_ui_widgets::SelectAllOnFocus,
            editable,
            bevy::text::TextCursorStyle {
                color: bevy_color(theme.as_deref().map_or_else(
                    || lunco_theme::Theme::default().tokens.accent,
                    |t| t.tokens.accent,
                )),
                ..default()
            },
            Pickable::default(),
        ));
        // Pointer focus only lands on a `TabIndex` target, so every input has
        // one; `tag:ui_tab_index` orders it among the surface's controls.
        let tab_index = tags
            .get("ui_tab_index")
            .and_then(|value| value.parse::<i32>().ok());
        entity_commands.insert(bevy::input_focus::tab_navigation::TabIndex(
            tab_index.unwrap_or(0),
        ));
        if kind == "number" {
            entity_commands.insert(EditableTextFilter::new(|character| {
                character.is_ascii_digit() || matches!(character, '.' | '-')
            }));
        }
        drop(entity_commands);
        commands
            .entity(surface_root)
            .insert(bevy::input_focus::tab_navigation::TabGroup::default());
    }
}

/// Publish whether retained UI owns the keyboard. A pointer press focuses any
/// control with a `TabIndex`, including buttons; only an editable text field or
/// keyboard-navigated focus (the visible focus indicator) takes the keys away
/// from the scene and the controlled vehicle.
fn publish_retained_ui_keyboard(
    focus: Res<bevy::input_focus::InputFocus>,
    visible: Res<bevy::input_focus::InputFocusVisible>,
    text_inputs: Query<(), With<bevy_ui_widgets::TextInput>>,
    mut keyboard: ResMut<lunco_control_core::RetainedUiKeyboard>,
) {
    let captured = focus
        .get()
        .is_some_and(|entity| visible.0 || text_inputs.contains(entity));
    keyboard.set_if_neq(lunco_control_core::RetainedUiKeyboard { captured });
}

/// HUI 0.8 compiles template properties on custom nodes but leaves dynamic
/// `tag:*` attributes unresolved. Standard HTML `<input>` is a custom node in
/// HUI, so collection-backed field names and tab indices would otherwise stay
/// literal and never become editable form controls. Re-run HUI's normal node
/// compiler when an input mounts or its owning collection row changes.
fn resolve_runtime_ui_html_input_attributes(
    mut commands: Commands,
    inputs: Query<Entity, With<RuntimeUiHtmlInput>>,
    uncompiled_inputs: Query<
        Entity,
        (
            With<RuntimeUiHtmlInput>,
            Without<RuntimeUiHtmlInputAttributesCompiled>,
        ),
    >,
    changed_rows: Query<
        Entity,
        (
            With<RuntimeUiCollectionRow>,
            Or<(Added<TemplateProperties>, Changed<TemplateProperties>)>,
        ),
    >,
    row_entities: Query<Entity, With<RuntimeUiCollectionRow>>,
    parents: Query<&ChildOf>,
) {
    let changed_rows = changed_rows.iter().collect::<HashSet<_>>();
    let mut targets = uncompiled_inputs.iter().collect::<HashSet<_>>();
    if !changed_rows.is_empty() {
        for input in &inputs {
            let mut current = input;
            while let Ok(parent) = parents.get(current) {
                current = parent.parent();
                if row_entities.get(current).is_ok() {
                    if changed_rows.contains(&current) {
                        targets.insert(input);
                    }
                    break;
                }
            }
        }
    }

    for entity in targets {
        commands.queue(move |world: &mut World| {
            if let Some(style) = world
                .get::<RuntimeUiTemplateStyle>(entity)
                .map(|style| style.0.clone())
            {
                world
                    .entity_mut(entity)
                    .insert(style)
                    .remove::<RuntimeUiTemplateStyle>();
            }
            // HUI gives each custom `<input>` an isolated property map that
            // contains its own static attributes (such as `type`). Dynamic
            // field tags belong to the collection row's context, so compile
            // them against that scope and then restore the input's attributes.
            let own_properties = world.get::<TemplateProperties>(entity).cloned();
            world.entity_mut(entity).remove::<TemplateProperties>();
            world.trigger(CompileNodeEvent { entity });
            if let Some(own_properties) = own_properties {
                world.entity_mut(entity).insert(own_properties);
            }
            world
                .entity_mut(entity)
                .insert(RuntimeUiHtmlInputAttributesCompiled);
        });
    }
}

fn attach_runtime_ui_scroll_areas(
    mut commands: Commands,
    candidates: Query<(Entity, &Tags), (With<Node>, Without<RuntimeUiScrollArea>)>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
) {
    for (entity, tags) in &candidates {
        let Some((horizontal, vertical)) = tags
            .tags()
            .get("ui_scroll_area")
            .and_then(|axis| runtime_ui_scroll_axes(axis))
        else {
            continue;
        };
        let Some(surface_root) = runtime_ui_surface_ancestor(entity, &roots, &parents) else {
            continue;
        };
        if !roots
            .get(surface_root)
            .is_ok_and(|(_, surface)| surface.mounted)
        {
            continue;
        }
        commands.entity(entity).insert((
            RuntimeUiScrollArea {
                horizontal,
                vertical,
            },
            bevy_ui_widgets::ScrollArea,
            Pickable::default(),
        ));
    }
}

fn enable_runtime_ui_scroll_area_overflow(mut areas: Query<(&RuntimeUiScrollArea, &mut Node)>) {
    for (area, mut node) in &mut areas {
        node.overflow.x = if area.horizontal {
            bevy::ui::OverflowAxis::Scroll
        } else {
            bevy::ui::OverflowAxis::Visible
        };
        node.overflow.y = if area.vertical {
            bevy::ui::OverflowAxis::Scroll
        } else {
            bevy::ui::OverflowAxis::Visible
        };
    }
}

/// A horizontal-only surface should remain usable with a conventional vertical
/// mouse wheel as well as with horizontal trackpad gestures. Shift-wheel and
/// trackpad X deltas continue through Bevy's shared ScrollArea observer.
fn scroll_runtime_ui_horizontal_area_with_vertical_wheel(
    mut scroll: On<PointerScroll>,
    mut areas: Query<(&Node, &ComputedNode, &mut ScrollPosition), With<RuntimeUiScrollArea>>,
    pixels_per_line: Res<MouseScrollPixelsPerLine>,
) {
    let Ok((node, computed, mut position)) = areas.get_mut(scroll.entity) else {
        return;
    };
    if node.overflow.x != bevy::ui::OverflowAxis::Scroll
        || node.overflow.y == bevy::ui::OverflowAxis::Scroll
        || scroll.x.abs() > f32::EPSILON
        || scroll.y.abs() <= f32::EPSILON
    {
        return;
    }

    scroll.propagate(false);
    let delta = scroll.to_pixels(&pixels_per_line).y;
    let visible = computed.size() * computed.inverse_scale_factor;
    let content = computed.content_size() * computed.inverse_scale_factor;
    let max_range = (content - visible).max(Vec2::ZERO);
    position.x = (position.x - delta).clamp(0.0, max_range.x);
}

/// Collection hosts may clip and scroll themselves when their authored CSS
/// declares overflow. A non-scrolling collection host must not claim wheel
/// events; they need to reach an enclosing authored scroll area instead.
fn sync_runtime_ui_collection_scroll_areas(
    mut commands: Commands,
    hosts: Query<(Entity, &Node, Has<bevy_ui_widgets::ScrollArea>), With<RuntimeUiCollectionHost>>,
) {
    for (entity, node, has_scroll_area) in &hosts {
        let should_scroll = node.overflow.x == bevy::ui::OverflowAxis::Scroll
            || node.overflow.y == bevy::ui::OverflowAxis::Scroll;
        match (should_scroll, has_scroll_area) {
            (true, false) => {
                commands
                    .entity(entity)
                    .try_insert(bevy_ui_widgets::ScrollArea);
            }
            (false, true) => {
                commands
                    .entity(entity)
                    .try_remove::<bevy_ui_widgets::ScrollArea>();
            }
            _ => {}
        }
    }
}

/// Reveal the last row after HUI and Bevy have computed its layout. The
/// ScrollIntoView widget event finds the nearest real scroll area, so a list
/// host without its own overflow correctly scrolls its containing form.
fn scroll_runtime_ui_new_collection_rows_into_view(
    mut commands: Commands,
    hosts: Query<(Entity, &RuntimeUiScrollIntoViewPending)>,
    rows: Query<(&RuntimeUiCollectionRow, Option<&ComputedNode>)>,
) {
    for (host, pending) in &hosts {
        match rows.get(pending.target) {
            Ok((row, Some(computed))) if row.host == host && !computed.is_empty() => {
                commands.trigger(bevy_ui_widgets::ScrollIntoView {
                    entity: pending.target,
                });
                commands
                    .entity(host)
                    .try_remove::<RuntimeUiScrollIntoViewPending>();
            }
            Ok((row, _)) if row.host == host => {}
            _ => {
                commands
                    .entity(host)
                    .try_remove::<RuntimeUiScrollIntoViewPending>();
            }
        }
    }
}

fn apply_runtime_ui_form_values(
    mut forms: ResMut<RuntimeUiForms>,
    mut inputs: Query<(&RuntimeUiTextInput, &mut EditableText)>,
    workspace: Option<Res<WorkspaceResource>>,
) {
    let Some(owner) = forms.owner_twin_id else {
        return;
    };
    if workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        != Some(owner)
    {
        return;
    }
    for (form_id, form) in &mut forms.forms {
        if form.pending_fields.is_empty() {
            continue;
        }
        for (input, mut editable) in &mut inputs {
            if input.owner_twin_id != owner || &input.form_id != form_id {
                continue;
            }
            if form.pending_fields.contains(&input.field_id)
                && let Some(value) = form.values.get(&input.field_id)
            {
                editable.editor_mut().set_text(value);
            }
        }
        form.pending_fields.clear();
    }
}

fn store_runtime_ui_form_input_changes(
    mut forms: ResMut<RuntimeUiForms>,
    inputs: Query<(&RuntimeUiTextInput, &EditableText), Changed<EditableText>>,
    workspace: Option<Res<WorkspaceResource>>,
) {
    let Some(owner) = forms.owner_twin_id else {
        return;
    };
    if workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        != Some(owner)
    {
        return;
    }
    for (input, editable) in &inputs {
        if input.owner_twin_id != owner {
            continue;
        }
        let Some(form) = forms.forms.get_mut(&input.form_id) else {
            continue;
        };
        // The layout system can mark an editable field changed even when its
        // text is from the prior frame. Preserve the newly authored value
        // until the next Update has projected it into this widget.
        if !form.pending_fields.contains(&input.field_id) {
            form.values
                .insert(input.field_id.clone(), editable.value().to_string());
        }
    }
}

fn update_runtime_ui_form_text(
    forms: Res<RuntimeUiForms>,
    mut texts: Query<(&Tags, &mut Text)>,
    workspace: Option<Res<WorkspaceResource>>,
) {
    let Some(owner) = forms.owner_twin_id else {
        return;
    };
    if workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw)
        != Some(owner)
    {
        return;
    }
    for (tags, mut text) in &mut texts {
        let tags = tags.tags();
        let Some(form) = tags.get("ui_form").and_then(|id| forms.forms.get(id)) else {
            continue;
        };
        if tags.get("ui_status").map(String::as_str) == Some("true") {
            if text.0 != form.status {
                text.0.clone_from(&form.status);
            }
        } else if let Some(field) = tags.get("ui_value") {
            if let Some(value) = form.values.get(field)
                && text.0 != *value
            {
                text.0.clone_from(value);
            }
        }
    }
}

/// Authored registration for runtime UI surfaces.
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiManifest {
    #[serde(default, rename = "kind")]
    _kind: String,
    pub surfaces: Vec<RuntimeUiSurfaceDefinition>,
}

/// Ownership of the authored surface and its interaction context.
#[derive(Debug, Default, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeUiSurfaceOwner {
    #[default]
    Workspace,
    Application,
}

/// One authored perspective or a bounded set, using the same field and gate
/// for interactive rendering and capture readiness. Omission means unrestricted.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum RuntimeUiPerspectiveFilter {
    One(String),
    Many(Vec<String>),
}

impl RuntimeUiPerspectiveFilter {
    fn validates(&self) -> Result<(), String> {
        let values: &[String] = match self {
            Self::One(value) => std::slice::from_ref(value),
            Self::Many(values) => values,
        };
        if values.is_empty() || values.len() > 32 {
            return Err("visible_in_perspective must contain 1–32 perspective ids".into());
        }
        let mut seen = HashSet::new();
        for value in values {
            require_non_empty("visible_in_perspective", value)?;
            if !seen.insert(value) {
                return Err("visible_in_perspective repeats an id".into());
            }
        }
        Ok(())
    }

    fn allows(&self, layout: Option<&WorkbenchSnapshot>) -> bool {
        let Some(active) = layout.and_then(WorkbenchSnapshot::active_perspective) else {
            return false;
        };
        match self {
            Self::One(value) => active.as_str() == value,
            Self::Many(values) => values.iter().any(|value| active.as_str() == value),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiSurfaceDefinition {
    /// Stable identity used to validate and reconcile an authored surface.
    pub id: String,
    /// Built-in HUD catalog membership, declared by the application manifest.
    #[serde(default)]
    pub built_in_hud: bool,
    /// Human-readable title for the HUD menu, independent of its stable id.
    #[serde(default)]
    pub title: Option<String>,
    pub template: String,
    pub stylesheet: String,
    pub namespace: String,
    #[serde(default)]
    pub owner: RuntimeUiSurfaceOwner,
    /// Paint in the workbench overlay pass above docked panels.
    #[serde(default)]
    pub overlay: bool,
    #[serde(default)]
    pub bindings: HashMap<String, RuntimeUiBindingDefinition>,
    #[serde(default)]
    pub actions: Vec<RuntimeUiActionDefinition>,
    /// Generic ordered collection hosts. The source value is an exposure
    /// array of typed records; the runtime only reconciles rows by key.
    #[serde(default)]
    pub collections: Vec<RuntimeUiCollectionDefinition>,
    /// Twin-published typed rows that are consumed by native controls without
    /// requiring a retained HUI collection host.
    #[serde(default)]
    pub data_sources: Vec<RuntimeUiDataSourceDefinition>,
    /// Generic option dropdowns. Each dropdown reads an exposure array of
    /// typed records and uses authored field names for identity, display, and
    /// action dispatch. The runtime does not know what the options represent.
    #[serde(default)]
    pub dropdowns: Vec<RuntimeUiDropdownDefinition>,
    /// Signal charts; a `<chart tag:ui_chart="id">` element draws each one.
    #[serde(default)]
    pub charts: Vec<RuntimeUiChartDefinition>,
    /// Tables over the surface's data sources; a `<table tag:ui_table="id">`
    /// element draws each one.
    #[serde(default)]
    pub tables: Vec<RuntimeUiTableDefinition>,
    /// Compose one authored page at a time inside this stable surface root.
    /// The shell template owns the tab controls and must include a node with
    /// `id` equal to `workspace.host`; each page remains a separate Twin HTML
    /// template with its own namespace and stylesheet.
    #[serde(default)]
    pub workspace: Option<RuntimeUiWorkspaceDefinition>,
    #[serde(default)]
    pub visible_in_perspective: Option<RuntimeUiPerspectiveFilter>,
    #[serde(default)]
    pub gate: Option<String>,
    /// Optional boolean Twin setting that controls whether this surface mounts.
    #[serde(default)]
    pub setting: Option<String>,
    /// Default for the optional Twin setting when the key is absent. The
    /// authored surface declares this policy; Rust has no per-setting field.
    #[serde(default)]
    pub setting_default: bool,
    #[serde(default)]
    pub interactive: bool,
    /// Whether a free-standing surface can be suppressed through View → HUDs.
    /// Essential workflow overlays can explicitly opt out.
    #[serde(default = "default_user_dismissible")]
    pub user_dismissible: bool,
    /// Manifest file that declared this surface, named by diagnostics.
    #[serde(skip)]
    pub source: String,
    /// Declared by the selected Twin's manifest layer rather than the
    /// application manifest.
    #[serde(skip)]
    pub twin_authored: bool,
    /// A modal surface owns the full window while visible and may provide an
    /// authored semantic dismissal action for Escape.
    #[serde(default)]
    pub modal: bool,
    #[serde(default)]
    pub dismiss_action: Option<String>,
    /// Whether the surface root can be moved with a primary-button drag.
    /// Only window surfaces may opt in; viewport and dock-panel roots own a
    /// larger layout boundary and cannot be moved as a whole.
    #[serde(default)]
    pub draggable: bool,
    /// Whether the surface root can be resized from an authored resize handle.
    /// Only window surfaces may opt in.
    #[serde(default)]
    pub resizable: bool,
    /// Optional minimum logical size for a resizable window. Defaults to
    /// 320x200 logical pixels when omitted.
    #[serde(default)]
    pub resize_min_size: Option<[f32; 2]>,
    pub placement: RuntimeUiPlacementDefinition,
}

/// Authored mapping from an engine capability value to a template property.
/// The target key is the template property's name; the source is an engine
/// exposure property. `map` is optional for identity bindings and required for
/// authored state translations such as a boolean display or an active color.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiBindingDefinition {
    /// Property of the surface's exposure namespace. Exactly one of `source`
    /// and `port` is authored.
    #[serde(default)]
    pub source: String,
    /// Read the value straight from a port instead of a projected property.
    #[serde(default)]
    pub port: Option<RuntimeUiPortBinding>,
    /// Project this authored presentation value into a CSS custom property.
    /// Text-only template values must not enter the CSS token stream.
    #[serde(default)]
    pub css: bool,
    #[serde(default)]
    pub map: HashMap<String, String>,
}

/// A binding that reads one port of one prim. The application's port reader
/// publishes it once per simulation tick, formatted, with the unit from the
/// port's metadata; no projection policy or display model is needed.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiPortBinding {
    /// USD prim path of the entity that owns the port.
    pub prim: String,
    /// Port name, as `ListPorts` reports it.
    pub name: String,
    /// Fixed number of decimals; omitted prints the shortest exact form.
    #[serde(default)]
    pub decimals: Option<u8>,
    /// Append the port's unit. Defaults to true.
    #[serde(default = "default_true")]
    pub unit: bool,
}

fn default_true() -> bool {
    true
}

impl RuntimeUiBindingDefinition {
    /// The exposure property this binding reads: its `source`, or the
    /// property its port readout is published to.
    pub fn source_key(&self) -> std::borrow::Cow<'_, str> {
        match &self.port {
            Some(port) => format!(
                "port:{}#{}:{}:{}",
                port.prim,
                port.name,
                port.decimals
                    .map_or_else(|| "-".to_owned(), |d| d.to_string()),
                port.unit
            )
            .into(),
            None => self.source.as_str().into(),
        }
    }

    /// The port readout this binding needs, published to `namespace`.
    pub fn port_readout(&self, namespace: &str) -> Option<lunco_exposure_core::PortReadoutRequest> {
        let port = self.port.as_ref()?;
        Some(lunco_exposure_core::PortReadoutRequest {
            namespace: namespace.to_owned(),
            property: self.source_key().into_owned(),
            prim: port.prim.clone(),
            port: port.name.clone(),
            decimals: port.decimals,
            unit: port.unit,
        })
    }
}

/// A binding names exactly one source: a namespace property or a port.
fn validate_binding_source(
    label: &str,
    binding: &RuntimeUiBindingDefinition,
) -> Result<(), String> {
    match &binding.port {
        None => require_non_empty(&format!("{label} source"), &binding.source),
        Some(_) if !binding.source.is_empty() => Err(format!(
            "{label} names both `source` `{}` and a `port`; keep one",
            binding.source
        )),
        Some(port) => {
            if !port.prim.starts_with('/') {
                return Err(format!(
                    "{label} port prim `{}` must be an absolute USD prim path",
                    port.prim
                ));
            }
            require_non_empty(&format!("{label} port name"), &port.name)
        }
    }
}

/// Twin-authored pages composed inside one persistent runtime UI surface.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiWorkspaceDefinition {
    /// HUI `id` of the authored node that receives the selected page template.
    pub host: String,
    /// The page selected when the configured selection is absent or invalid.
    pub default_page: String,
    /// Optional Twin text setting containing the one selected page id. When
    /// present, pages must not also declare per-page boolean settings.
    #[serde(default)]
    pub selection_setting: Option<String>,
    pub pages: Vec<RuntimeUiWorkspacePageDefinition>,
}

/// One Twin-authored page in a composed runtime workspace.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiWorkspacePageDefinition {
    pub id: String,
    pub label: String,
    pub template: String,
    pub stylesheet: String,
    pub namespace: String,
    /// Legacy Twin boolean selecting this page. Rhai remains the route policy owner.
    #[serde(default)]
    pub setting: Option<String>,
    #[serde(default)]
    pub setting_default: bool,
    #[serde(default)]
    pub bindings: HashMap<String, RuntimeUiBindingDefinition>,
    #[serde(default)]
    pub collections: Vec<RuntimeUiCollectionDefinition>,
    #[serde(default)]
    pub data_sources: Vec<RuntimeUiDataSourceDefinition>,
    #[serde(default)]
    pub dropdowns: Vec<RuntimeUiDropdownDefinition>,
}

/// Authored callback-to-command mapping. HUI knows only the callback name;
/// the runtime bridge emits the semantic action without a widget-specific Rust
/// registration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiActionDefinition {
    pub callback: String,
    pub action: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiCollectionDefinition {
    pub source: String,
    pub container: String,
    pub template: String,
    pub key: String,
    /// Row fields explicitly admitted to Flair's CSS custom-property stream.
    #[serde(default)]
    pub css: Vec<String>,
    /// Optional authored vertical scrollbar track id, sharing this collection's scroll position.
    #[serde(default)]
    pub scrollbar: Option<String>,
}

/// An authored data source consumed by a generic runtime control such as a
/// searchable dropdown. Collection sources are data sources too, with their
/// retained HUI host declared separately by `collections`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiDataSourceDefinition {
    pub source: String,
    pub key: String,
}

/// A chart of recent signal history, drawn by `<chart tag:ui_chart="id">`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiChartDefinition {
    pub id: String,
    /// Seconds of simulation time shown, ending at the newest sample.
    pub window_s: f64,
    /// One to four series; they share the chart's unit.
    pub series: Vec<RuntimeUiChartSeriesDefinition>,
    /// A horizontal line at a fixed value, in the series' unit.
    #[serde(default)]
    pub reference: Option<RuntimeUiChartReference>,
    /// Telemetry event names drawn as vertical markers when they occur.
    #[serde(default)]
    pub markers: Vec<String>,
    /// Fixed axis limits; omitted limits follow the visible data.
    #[serde(default)]
    pub y_min: Option<f64>,
    #[serde(default)]
    pub y_max: Option<f64>,
}

/// One charted signal: the prim that records it and its signal path.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiChartSeriesDefinition {
    pub prim: String,
    pub signal: String,
    pub label: String,
    /// Theme colour: `accent`, `ok`, `caution`, `danger`, `text` or `muted`.
    /// Omitted, series take `accent`, `ok`, `caution` and `danger` in order.
    #[serde(default)]
    pub color: Option<String>,
}

/// A table of one data source's rows, drawn by `<table tag:ui_table="id">`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiTableDefinition {
    pub id: String,
    /// One of the surface's `data_sources`.
    pub source: String,
    pub columns: Vec<RuntimeUiTableColumn>,
    /// Text shown while the source has no rows.
    pub empty: String,
    /// Action emitted when a row is pressed or activated from the keyboard,
    /// with the row's `key` and the table id as parameters.
    #[serde(default)]
    pub row_action: Option<String>,
}

/// One table column: the row field it shows and its header.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiTableColumn {
    pub field: String,
    pub header: String,
    /// `px`, `rem` or `%`; omitted columns share the remaining width.
    #[serde(default)]
    pub width: Option<String>,
    /// `start` (default), `center` or `end`.
    #[serde(default)]
    pub align: Option<String>,
}

/// A labelled horizontal reference line.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiChartReference {
    pub value: f64,
    pub label: String,
}

/// Generic dropdown mechanics for an authored runtime surface.
///
/// `width_source` and `max_height_source` name text or numeric exposure
/// properties; `width_px` and `max_height_px` provide fixed logical pixels.
/// Rhai can size a dropdown without a camera-specific branch. The HTML surface
/// may bind the same properties to CSS custom properties for trigger styling.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiDropdownDefinition {
    pub id: String,
    pub trigger_action: String,
    pub source: String,
    pub key: String,
    pub label: String,
    pub action: String,
    #[serde(default)]
    pub width_source: Option<String>,
    #[serde(default)]
    pub width_px: Option<f32>,
    #[serde(default)]
    pub max_height_source: Option<String>,
    #[serde(default)]
    pub max_height_px: Option<f32>,
    #[serde(default)]
    pub selected_source: Option<String>,
    /// Optional record field for group headings in authored row order.
    #[serde(default)]
    pub group: Option<String>,
    /// Enables a local text filter over row labels, keys and groups.
    #[serde(default)]
    pub search_hint: Option<String>,
    /// Option record fields copied into the selected semantic action map.
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeUiPlacementDefinition {
    Viewport,
    /// The surface is a dock panel of its own: its id is the panel id and its
    /// title the tab title.
    Panel {
        /// Home slot, named as in perspective policies.
        slot: PanelSlot,
        /// View-menu group.
        #[serde(default)]
        group: PanelMenuGroup,
        /// Perspective that shows the panel without a policy placing it.
        #[serde(default)]
        perspective: Option<String>,
        #[serde(default = "default_panel_closable")]
        closable: bool,
        #[serde(default)]
        inset: f32,
    },
    /// Cover the body of a panel that another owner registers.
    DockPanel {
        panel: PanelId,
        #[serde(default)]
        inset: f32,
    },
    Window {
        anchor: RuntimeUiWindowAnchor,
        #[serde(default)]
        region: RuntimeUiWindowRegion,
        #[serde(default)]
        offset: [f32; 2],
        width: f32,
        height: f32,
    },
}

fn default_panel_closable() -> bool {
    true
}

/// Logical region in which an authored window is anchored and constrained.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeUiWindowRegion {
    /// The full application render target.
    #[default]
    Application,
    /// The measured main scene leaf, or the full target in a scene-only layout.
    SceneViewport,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeUiWindowAnchor {
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl RuntimeUiManifest {
    fn apply_workspace_layer(&mut self, layer: &Self) -> Result<(), String> {
        for surface in &layer.surfaces {
            if surface.owner == RuntimeUiSurfaceOwner::Application || surface.built_in_hud {
                return Err(format!(
                    "Twin runtime UI surface '{}' cannot declare application ownership or built-in HUD membership",
                    surface.id
                ));
            }
            if self.surfaces.iter().any(|existing| {
                existing.owner == RuntimeUiSurfaceOwner::Application
                    && (existing.id == surface.id || existing.namespace == surface.namespace)
            }) {
                return Err(format!(
                    "Twin runtime UI surface '{}' conflicts with an application surface",
                    surface.id
                ));
            }
            let mut surface = surface.clone();
            surface.twin_authored = true;
            if let Some(existing) = self.surfaces.iter_mut().find(|s| s.id == surface.id) {
                let built_in = existing.built_in_hud;
                *existing = surface;
                existing.built_in_hud = built_in;
            } else {
                self.surfaces.push(surface);
            }
        }
        self.validate()
    }

    fn dropdown_key_for_action(
        &self,
        action: &str,
        owner: RuntimeUiSurfaceOwner,
    ) -> Option<String> {
        self.surfaces
            .iter()
            .filter(|surface| surface.owner == owner)
            .find_map(|surface| {
                surface
                    .dropdowns
                    .iter()
                    .find(|dropdown| dropdown.trigger_action == action)
                    .map(|dropdown| runtime_ui_dropdown_key(&surface.id, &dropdown.id))
                    .or_else(|| {
                        surface.workspace.as_ref().and_then(|workspace| {
                            workspace.pages.iter().find_map(|page| {
                                page.dropdowns
                                    .iter()
                                    .find(|dropdown| dropdown.trigger_action == action)
                                    .map(|dropdown| {
                                        runtime_ui_workspace_dropdown_key(
                                            &surface.id,
                                            &page.id,
                                            &dropdown.id,
                                        )
                                    })
                            })
                        })
                    })
            })
    }

    pub fn dropdown_for_key(
        &self,
        key: &str,
    ) -> Option<(&RuntimeUiSurfaceDefinition, &RuntimeUiDropdownDefinition)> {
        self.surfaces.iter().find_map(|surface| {
            surface
                .dropdowns
                .iter()
                .find_map(|dropdown| {
                    (runtime_ui_dropdown_key(&surface.id, &dropdown.id) == key)
                        .then_some((surface, dropdown))
                })
                .or_else(|| {
                    surface.workspace.as_ref().and_then(|workspace| {
                        workspace.pages.iter().find_map(|page| {
                            page.dropdowns.iter().find_map(|dropdown| {
                                (runtime_ui_workspace_dropdown_key(
                                    &surface.id,
                                    &page.id,
                                    &dropdown.id,
                                ) == key)
                                    .then_some((surface, dropdown))
                            })
                        })
                    })
                })
        })
    }

    /// Validate the authored runtime UI contract before it reaches HUI or the
    /// semantic action bridge. Invalid manifests are rejected as data errors,
    /// so a typo cannot silently create an inert or globally overwritten UI.
    fn validate(&self) -> Result<(), String> {
        let mut ids = HashSet::new();
        let mut namespaces = HashSet::new();
        let mut callbacks = HashSet::new();
        let mut dropdown_triggers = HashSet::new();

        for surface in &self.surfaces {
            require_non_empty("surface id", &surface.id)?;
            if let Some(title) = &surface.title {
                require_non_empty("surface title", title)?;
            }
            require_non_empty("surface namespace", &surface.namespace)?;
            require_asset_path("surface template", &surface.template)?;
            require_asset_path("surface stylesheet", &surface.stylesheet)?;
            if !ids.insert(surface.id.as_str()) {
                return Err(format!("duplicate runtime UI surface id `{}`", surface.id));
            }
            if !namespaces.insert(surface.namespace.as_str()) {
                return Err(format!(
                    "duplicate runtime UI namespace `{}`",
                    surface.namespace
                ));
            }
            if let Some(workspace) = &surface.workspace {
                if !surface.bindings.is_empty()
                    || !surface.collections.is_empty()
                    || !surface.data_sources.is_empty()
                    || !surface.dropdowns.is_empty()
                    || !surface.charts.is_empty()
                    || !surface.tables.is_empty()
                {
                    return Err(format!(
                        "workspace `{}` must declare bindings, collections, data sources, and dropdowns on its pages; charts and tables belong to a surface without a workspace",
                        surface.id
                    ));
                }
                require_non_empty("workspace page host", &workspace.host)?;
                require_non_empty("workspace default page", &workspace.default_page)?;
                if let Some(setting) = &workspace.selection_setting {
                    if surface.owner == RuntimeUiSurfaceOwner::Application {
                        return Err(format!(
                            "application workspace `{}` cannot bind Twin page settings",
                            surface.id
                        ));
                    }
                    lunco_twin::TwinManifest::validate_setting_key(setting)?;
                    if workspace
                        .pages
                        .iter()
                        .any(|page| page.setting.is_some() || page.setting_default)
                    {
                        return Err(format!(
                            "workspace `{}` cannot combine a selection setting with per-page settings",
                            surface.id
                        ));
                    }
                }
                if workspace.pages.len() < 2 || workspace.pages.len() > 64 {
                    return Err(format!(
                        "runtime UI workspace `{}` must declare 2–64 pages",
                        surface.id
                    ));
                }
                let mut page_ids = HashSet::new();
                let mut page_namespaces = HashSet::new();
                let mut page_settings = HashSet::new();
                let mut default_found = false;
                let mut default_setting_count = 0usize;
                for page in &workspace.pages {
                    require_non_empty("workspace page id", &page.id)?;
                    require_non_empty("workspace page label", &page.label)?;
                    require_asset_path("workspace page template", &page.template)?;
                    require_asset_path("workspace page stylesheet", &page.stylesheet)?;
                    require_non_empty("workspace page namespace", &page.namespace)?;
                    if !page_ids.insert(page.id.as_str()) {
                        return Err(format!(
                            "duplicate workspace page id `{}` on `{}`",
                            page.id, surface.id
                        ));
                    }
                    if !page_namespaces.insert(page.namespace.as_str())
                        || !namespaces.insert(page.namespace.as_str())
                    {
                        return Err(format!(
                            "duplicate runtime UI namespace `{}`",
                            page.namespace
                        ));
                    }
                    if page.id == workspace.default_page {
                        default_found = true;
                    }
                    if let Some(setting) = &page.setting {
                        if surface.owner == RuntimeUiSurfaceOwner::Application {
                            return Err(format!(
                                "application workspace `{}` cannot bind Twin page settings",
                                surface.id
                            ));
                        }
                        lunco_twin::TwinManifest::validate_setting_key(setting)?;
                        if !page_settings.insert(setting.as_str()) {
                            return Err(format!(
                                "workspace `{}` repeats page setting `{setting}`",
                                surface.id
                            ));
                        }
                    }
                    if page.setting_default {
                        default_setting_count += 1;
                    }
                    for (target, binding) in &page.bindings {
                        require_non_empty("workspace page binding target", target)?;
                        validate_binding_source("workspace page binding", binding)?;
                        for (source_value, rendered_value) in &binding.map {
                            require_non_empty("workspace page binding map key", source_value)?;
                            require_non_empty("workspace page binding map value", rendered_value)?;
                        }
                    }
                    let mut sources = HashSet::new();
                    let mut hosts = HashSet::new();
                    for collection in &page.collections {
                        require_non_empty("workspace collection source", &collection.source)?;
                        require_non_empty("workspace collection container", &collection.container)?;
                        require_asset_path("workspace collection template", &collection.template)?;
                        require_non_empty("workspace collection key", &collection.key)?;
                        if let Some(scrollbar) = &collection.scrollbar {
                            require_non_empty("workspace collection scrollbar", scrollbar)?;
                        }
                        if !sources.insert(collection.source.as_str()) {
                            return Err(format!(
                                "duplicate workspace collection source `{}` on page `{}`",
                                collection.source, page.id
                            ));
                        }
                        if !hosts.insert(collection.container.as_str()) {
                            return Err(format!(
                                "duplicate workspace collection host `{}` on page `{}`",
                                collection.container, page.id
                            ));
                        }
                    }
                    for data_source in &page.data_sources {
                        require_non_empty("workspace data source", &data_source.source)?;
                        require_non_empty("workspace data source key", &data_source.key)?;
                        if !sources.insert(data_source.source.as_str()) {
                            return Err(format!(
                                "duplicate workspace data source `{}` on page `{}`",
                                data_source.source, page.id
                            ));
                        }
                    }
                    let mut dropdown_ids = HashSet::new();
                    let mut dropdown_sources = HashSet::new();
                    for dropdown in &page.dropdowns {
                        for (label, value) in [
                            ("workspace dropdown id", &dropdown.id),
                            (
                                "workspace dropdown trigger action",
                                &dropdown.trigger_action,
                            ),
                            ("workspace dropdown source", &dropdown.source),
                            ("workspace dropdown key", &dropdown.key),
                            ("workspace dropdown label", &dropdown.label),
                            ("workspace dropdown action", &dropdown.action),
                        ] {
                            require_non_empty(label, value)?;
                        }
                        validate_dropdown_dimension(
                            "workspace dropdown width",
                            dropdown.width_source.as_deref(),
                            dropdown.width_px,
                        )?;
                        validate_dropdown_dimension(
                            "workspace dropdown maximum height",
                            dropdown.max_height_source.as_deref(),
                            dropdown.max_height_px,
                        )?;
                        validate_dropdown_parameters(&dropdown.parameters)?;
                        if !dropdown_ids.insert(dropdown.id.as_str()) {
                            return Err(format!(
                                "duplicate workspace dropdown id `{}` on page `{}`",
                                dropdown.id, page.id
                            ));
                        }
                        if !dropdown_triggers.insert(dropdown.trigger_action.as_str()) {
                            return Err(format!(
                                "duplicate runtime UI dropdown trigger `{}`",
                                dropdown.trigger_action
                            ));
                        }
                        if !dropdown_sources.insert(dropdown.source.as_str()) {
                            return Err(format!(
                                "duplicate workspace dropdown source `{}` on page `{}`",
                                dropdown.source, page.id
                            ));
                        }
                        if let Some(selected_source) = &dropdown.selected_source {
                            require_non_empty(
                                "workspace dropdown selected source",
                                selected_source,
                            )?;
                        }
                    }
                }
                if !default_found {
                    return Err(format!(
                        "workspace `{}` default page `{}` is not declared",
                        surface.id, workspace.default_page
                    ));
                }
                if default_setting_count > 1 {
                    return Err(format!(
                        "workspace `{}` may have at most one page setting that defaults on",
                        surface.id
                    ));
                }
            }
            if let Some(perspective) = &surface.visible_in_perspective {
                perspective.validates()?;
            }
            if let Some(gate) = &surface.gate {
                require_non_empty("surface gate", gate)?;
            }
            if let Some(setting) = &surface.setting {
                if surface.owner == RuntimeUiSurfaceOwner::Application {
                    return Err(format!(
                        "application surface '{}' cannot bind a Twin setting",
                        surface.id
                    ));
                }
                lunco_twin::TwinManifest::validate_setting_key(setting)?;
            }
            if surface.draggable
                && !matches!(
                    surface.placement,
                    RuntimeUiPlacementDefinition::Window { .. }
                )
            {
                return Err(format!(
                    "draggable runtime UI surface `{}` must use window placement",
                    surface.id
                ));
            }
            if surface.resizable
                && !matches!(
                    surface.placement,
                    RuntimeUiPlacementDefinition::Window { .. }
                )
            {
                return Err(format!(
                    "resizable runtime UI surface `{}` must use window placement",
                    surface.id
                ));
            }
            if surface.resize_min_size.is_some() && !surface.resizable {
                return Err(format!(
                    "runtime UI surface `{}` declares resize_min_size without resizable",
                    surface.id
                ));
            }
            if surface.resizable {
                let minimum = surface.resize_min_size.unwrap_or([320.0, 200.0]);
                if minimum
                    .iter()
                    .any(|value| !value.is_finite() || *value <= 0.0)
                {
                    return Err(format!(
                        "runtime UI surface `{}` resize_min_size must be finite and positive",
                        surface.id
                    ));
                }
                if let RuntimeUiPlacementDefinition::Window { width, height, .. } =
                    &surface.placement
                {
                    if minimum[0] > *width || minimum[1] > *height {
                        return Err(format!(
                            "runtime UI surface `{}` resize_min_size cannot exceed its authored size",
                            surface.id
                        ));
                    }
                }
            }
            if surface.modal && !surface.interactive {
                return Err(format!(
                    "modal runtime UI surface `{}` must be interactive",
                    surface.id
                ));
            }
            if surface.modal
                && !matches!(&surface.placement, RuntimeUiPlacementDefinition::Viewport)
            {
                return Err(format!(
                    "modal runtime UI surface `{}` must use viewport placement",
                    surface.id
                ));
            }
            if let Some(action) = &surface.dismiss_action {
                require_non_empty("modal dismiss action", action)?;
            }
            validate_placement(&surface.placement)?;
            dock_panels::validate(surface)?;

            for (target, binding) in &surface.bindings {
                require_non_empty("binding target", target)?;
                validate_binding_source("binding", binding)?;
                for (source_value, rendered_value) in &binding.map {
                    require_non_empty("binding map key", source_value)?;
                    require_non_empty("binding map value", rendered_value)?;
                }
            }
            let mut sources = HashSet::new();
            let mut collection_hosts = HashSet::new();
            for collection in &surface.collections {
                require_non_empty("collection source", &collection.source)?;
                require_non_empty("collection container", &collection.container)?;
                require_non_empty("collection template", &collection.template)?;
                require_non_empty("collection key", &collection.key)?;
                require_asset_path("collection template", &collection.template)?;
                if let Some(scrollbar) = &collection.scrollbar {
                    require_non_empty("collection scrollbar", scrollbar)?;
                }
                if !sources.insert(collection.source.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI collection source `{}` on `{}`",
                        collection.source, surface.id
                    ));
                }
                if !collection_hosts.insert(collection.container.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI collection container `{}` on `{}`",
                        collection.container, surface.id
                    ));
                }
            }
            for data_source in &surface.data_sources {
                require_non_empty("data source", &data_source.source)?;
                require_non_empty("data source key", &data_source.key)?;
                if !sources.insert(data_source.source.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI data source `{}` on `{}`",
                        data_source.source, surface.id
                    ));
                }
            }
            chart::validate_charts(&surface.id, &surface.charts)?;
            table::validate_tables(surface)?;
            let mut dropdown_ids = HashSet::new();
            let mut dropdown_sources = HashSet::new();
            for dropdown in &surface.dropdowns {
                require_non_empty("dropdown id", &dropdown.id)?;
                require_non_empty("dropdown trigger action", &dropdown.trigger_action)?;
                require_non_empty("dropdown source", &dropdown.source)?;
                require_non_empty("dropdown key", &dropdown.key)?;
                require_non_empty("dropdown label", &dropdown.label)?;
                require_non_empty("dropdown action", &dropdown.action)?;
                validate_dropdown_dimension(
                    "dropdown width",
                    dropdown.width_source.as_deref(),
                    dropdown.width_px,
                )?;
                validate_dropdown_dimension(
                    "dropdown maximum height",
                    dropdown.max_height_source.as_deref(),
                    dropdown.max_height_px,
                )?;
                validate_dropdown_parameters(&dropdown.parameters)?;
                if !dropdown_ids.insert(dropdown.id.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI dropdown id `{}` on `{}`",
                        dropdown.id, surface.id
                    ));
                }
                if !dropdown_triggers.insert(dropdown.trigger_action.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI dropdown trigger `{}` on `{}`",
                        dropdown.trigger_action, surface.id
                    ));
                }
                if !dropdown_sources.insert(dropdown.source.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI dropdown source `{}` on `{}`",
                        dropdown.source, surface.id
                    ));
                }
                if let Some(selected_source) = &dropdown.selected_source {
                    require_non_empty("dropdown selected source", selected_source)?;
                }
            }
            for action in &surface.actions {
                require_non_empty("action callback", &action.callback)?;
                require_non_empty("action name", &action.action)?;
                if action.callback == DYNAMIC_ACTION_CALLBACK {
                    return Err(format!(
                        "runtime UI callback '{}' is reserved",
                        action.callback
                    ));
                }
                if !callbacks.insert(action.callback.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI callback `{}`",
                        action.callback
                    ));
                }
            }
        }
        Ok(())
    }
}

fn runtime_ui_dropdown_key(surface_id: &str, dropdown_id: &str) -> String {
    format!("{surface_id}::{dropdown_id}")
}

fn runtime_ui_workspace_dropdown_key(surface_id: &str, page_id: &str, dropdown_id: &str) -> String {
    format!("{surface_id}::{page_id}::{dropdown_id}")
}

fn validate_dropdown_dimension(
    label: &str,
    source: Option<&str>,
    pixels: Option<f32>,
) -> Result<(), String> {
    match (source, pixels) {
        (Some(source), None) => require_non_empty(label, source),
        (None, Some(pixels)) if pixels.is_finite() && pixels > 0.0 => Ok(()),
        (Some(_), Some(_)) => Err(format!(
            "{label} must use either an exposure source or a fixed pixel size"
        )),
        _ => Err(format!(
            "{label} must use an exposure source or a fixed positive pixel size"
        )),
    }
}

fn validate_dropdown_parameters(parameters: &BTreeMap<String, String>) -> Result<(), String> {
    for (name, field) in parameters {
        require_non_empty("dropdown action parameter", name)?;
        require_non_empty("dropdown option parameter field", field)?;
    }
    Ok(())
}

#[cfg(test)]
mod dropdown_dimension_tests {
    use super::validate_dropdown_dimension;

    #[test]
    fn dropdown_dimensions_use_one_finite_positive_source() {
        assert!(validate_dropdown_dimension("width", Some("popup_width"), None).is_ok());
        assert!(validate_dropdown_dimension("width", None, Some(360.0)).is_ok());
        assert!(validate_dropdown_dimension("width", None, None).is_err());
        assert!(validate_dropdown_dimension("width", Some("popup_width"), Some(360.0)).is_err());
        assert!(validate_dropdown_dimension("width", None, Some(0.0)).is_err());
        assert!(validate_dropdown_dimension("width", None, Some(f32::INFINITY)).is_err());
    }
}

fn require_non_empty(label: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        Err(format!("{label} must not be empty"))
    } else {
        Ok(())
    }
}

fn require_asset_path(label: &str, value: &str) -> Result<(), String> {
    require_non_empty(label, value)?;
    if lunco_assets_core::parse_lunco_uri(value).is_some()
        || lunco_assets_core::parse_twin_uri(value).is_some()
    {
        lunco_assets_core::asset_path::load_asset_path(value, None, None, None)
            .map_err(|error| format!("{label}: {error}"))?;
        return Ok(());
    }
    if lunco_assets_path::relative_path(value).is_none() {
        return Err(format!("{label} must be a relative asset path: `{value}`"));
    }
    Ok(())
}

fn validate_placement(placement: &RuntimeUiPlacementDefinition) -> Result<(), String> {
    match placement {
        RuntimeUiPlacementDefinition::Viewport => Ok(()),
        RuntimeUiPlacementDefinition::Panel { inset, .. }
        | RuntimeUiPlacementDefinition::DockPanel { inset, .. } => {
            if let RuntimeUiPlacementDefinition::DockPanel { panel, .. } = placement {
                require_non_empty("dock panel", panel.as_str())?;
            }
            if !inset.is_finite() || *inset < 0.0 {
                Err("dock panel inset must be finite and non-negative".to_string())
            } else {
                Ok(())
            }
        }
        RuntimeUiPlacementDefinition::Window {
            offset,
            width,
            height,
            ..
        } => {
            if offset.iter().any(|value| !value.is_finite()) {
                return Err("window offset must contain finite values".to_string());
            }
            if !width.is_finite() || *width <= 0.0 || !height.is_finite() || *height <= 0.0 {
                return Err("window width and height must be finite and positive".to_string());
            }
            Ok(())
        }
    }
}

struct RuntimeUiManifestPlugin;

impl Plugin for RuntimeUiManifestPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_assets_runtime::TextAssetPlugin>() {
            app.add_plugins(lunco_assets_runtime::TextAssetPlugin);
        }
        app.add_message::<RuntimeUiSurfaceDragged>()
            .add_message::<RuntimeUiSurfaceResized>()
            .add_message::<RuntimeUiSurfaceReset>()
            .add_observer(emit_runtime_ui_surface_reset);
    }
}

/// Generic HUI/Flair runtime-surface presentation plugin.
///
/// Hosts provide exposure values, workbench snapshots, Twin workspace state,
/// named gates, and capture mode; this crate owns manifest loading, retained
/// tree lifecycle, placement, styling, input regions, and render readiness.
pub struct RuntimeUiPlugin;

impl Plugin for RuntimeUiPlugin {
    fn build(&self, app: &mut App) {
        // Bevy UI nodes block scene picks by default, including decorative
        // retained nodes. Require explicit targets so transparent UI layout
        // does not intercept the scene pointer.
        app.init_resource::<UiPickingSettings>();
        app.world_mut()
            .resource_mut::<UiPickingSettings>()
            .require_markers = true;
        // Twins are checked for misspelled settings only after this owner
        // has published the keys their runtime UI manifests read.
        app.init_resource::<lunco_workspace::settings_check::TwinSettingDeclarations>();
        app.world_mut()
            .resource_mut::<lunco_workspace::settings_check::TwinSettingDeclarations>()
            .expect_provider(TWIN_SETTINGS_PROVIDER);
        // The operator's interface scale reaches Bevy UI as `UiScale` before
        // any placement or layout of this frame reads it.
        app.add_systems(PreUpdate, sync_ui_scale_from_interface_scale);
        if !app.is_plugin_added::<bevy_ui_widgets::ScrollbarPlugin>() {
            app.add_plugins(bevy_ui_widgets::ScrollbarPlugin);
        }
        if !app.is_plugin_added::<bevy_ui_widgets::ScrollAreaPlugin>() {
            app.add_plugins(bevy_ui_widgets::ScrollAreaPlugin);
        }
        if !app.is_plugin_added::<bevy_ui_widgets::TextInputPlugin>() {
            app.add_plugins(bevy_ui_widgets::TextInputPlugin);
        }
        if !app.is_plugin_added::<bevy::input_focus::InputFocusPlugin>() {
            app.add_plugins(bevy::input_focus::InputFocusPlugin);
        }
        if !app.is_plugin_added::<bevy::input_focus::tab_navigation::TabNavigationPlugin>() {
            app.add_plugins(bevy::input_focus::tab_navigation::TabNavigationPlugin);
        }
        if !app.is_plugin_added::<bevy::input_focus::InputDispatchPlugin>() {
            app.add_plugins(bevy::input_focus::InputDispatchPlugin);
        }
        if !app.is_plugin_added::<bevy::input_focus::pointer_focus::PointerFocusPlugin>() {
            app.add_plugins(bevy::input_focus::pointer_focus::PointerFocusPlugin);
        }
        app.init_resource::<lunco_control_core::RetainedUiKeyboard>()
            .add_systems(
                PreUpdate,
                publish_retained_ui_keyboard.after(bevy::input::InputSystems),
            );
        app.add_plugins((
            bevy_hui::HuiPlugin,
            bevy_flair::FlairPlugin,
            RuntimeUiManifestPlugin,
        ));
        app.add_observer(scroll_runtime_ui_horizontal_area_with_vertical_wheel);
        // HUI treats unsupported HTML tags as custom elements. Bind HTML
        // `<input>` to a UI node; attach `EditableText` separately once the
        // authored form is mounted. Do not add `Text` here: Bevy's static text
        // layout system would compete with the editable text layout and erase
        // the value glyphs from the shared `TextLayoutInfo` during rendering.
        app.world_mut()
            .resource_mut::<bevy_hui::prelude::ComponentBindings>()
            .register("input", |mut entity| {
                entity.insert((
                    Node::default(),
                    // HUI 0.8 stores `<input>` template attributes on the
                    // custom component and does not compile templated tags
                    // there. Keep a style context so the runtime can invoke
                    // HUI's normal dynamic-attribute compiler after the
                    // collection row properties have resolved.
                    HtmlStyle::default(),
                    RuntimeUiHtmlInput,
                ));
            });
        accessibility::install(app);
        select::install(app);
        choice::install(app);
        ui_probe::install(app);
        values::install(app);
        chart::install(app);
        table::install(app);
        app.init_resource::<RemSize>()
            .add_systems(Update, sync_runtime_rem_size);
        app.add_systems(Startup, register_runtime_hud_menu)
            .add_observer(set_runtime_hud_visibility)
            .add_observer(set_all_runtime_hud_visibility)
            .add_observer(dispatch_runtime_ui_press)
            .init_resource::<RuntimeSurfaceLayouts>()
            .init_resource::<RuntimeUiRenderState>()
            .init_resource::<RuntimeUiPresentationGeneration>()
            .init_resource::<RuntimeUiForms>()
            .init_resource::<RuntimeUiRecordingContract>()
            .init_resource::<RuntimeUiCaptureState>()
            .init_resource::<RuntimeUiGates>()
            .init_resource::<lunco_workbench_core::AuthoredPanels>()
            .init_resource::<RuntimeUiCursorMirror>()
            .init_scene_resource::<RuntimeUiDiagnostics>()
            .init_resource::<lunco_exposure_core::PortReadouts>()
            .init_resource::<diagnostics::RuntimeUiPortReadoutOwners>()
            .add_systems(
                Update,
                (
                    diagnostics::reconcile_runtime_ui_surface_diagnostics
                        .after(sync_runtime_ui_manifest),
                    diagnostics::report_runtime_ui_asset_failures,
                    dock_panels::publish_panel_bodies
                        .after(apply_runtime_ui_exposures)
                        .after(diagnostics::reconcile_runtime_ui_surface_diagnostics)
                        .after(diagnostics::report_runtime_ui_asset_failures),
                    diagnostics::sync_runtime_ui_port_readouts.after(sync_runtime_ui_manifest),
                    diagnostics::publish_runtime_ui_diagnostics
                        .after(diagnostics::sync_runtime_ui_port_readouts)
                        .after(diagnostics::reconcile_runtime_ui_surface_diagnostics)
                        .after(diagnostics::report_runtime_ui_asset_failures)
                        .after(apply_runtime_ui_exposures)
                        .after(reconcile_runtime_ui_collections),
                ),
            )
            .add_systems(
                PreUpdate,
                (
                    mirror_runtime_ui_cursor.before(bevy::ui::UiSystems::Focus),
                    restore_runtime_ui_cursor.after(bevy::ui::UiSystems::Focus),
                ),
            )
            // Asset-scope events publish validated source snapshots. Scene teardown
            // clears resolved presentation while open source scopes remain reusable.
            .init_scene_resource::<RuntimeUiManifestState>()
            .add_observer(admit_runtime_ui_manifest)
            .add_observer(retire_runtime_ui_manifest)
            .add_observer(on_runtime_ui_form_owner_closed)
            .add_systems(
                Update,
                (
                    attach_runtime_ui_text_inputs
                        .after(bevy_hui::HuiSystems::Build)
                        .after(apply_runtime_ui_exposures)
                        .after(resolve_runtime_ui_html_input_attributes),
                    attach_runtime_ui_scroll_areas
                        .after(bevy_hui::HuiSystems::Build)
                        .after(apply_runtime_ui_exposures),
                    apply_runtime_ui_form_values
                        .after(attach_runtime_ui_text_inputs)
                        .before(bevy_hui::HuiSystems::Style),
                    update_runtime_ui_form_text
                        .after(attach_runtime_ui_text_inputs)
                        .before(bevy_hui::HuiSystems::Style),
                    sync_runtime_ui_html_classes
                        .after(bevy_hui::HuiSystems::Build)
                        .after(sync_runtime_ui_workspace_tab_states)
                        .before(bevy_hui::HuiSystems::Style),
                ),
            )
            .add_systems(
                PostUpdate,
                store_runtime_ui_form_input_changes.after(EditableTextSystems),
            )
            .add_systems(
                Update,
                (
                    sync_runtime_ui_manifest,
                    sync_runtime_ui_workspace_selection.after(sync_runtime_ui_manifest),
                    mount_runtime_ui_surfaces
                        .after(sync_runtime_ui_workspace_selection)
                        .before(bevy_hui::HuiSystems::Build),
                    bind_runtime_ui_to_camera.after(apply_runtime_ui_exposures),
                    apply_runtime_ui_exposures
                        .after(sync_runtime_ui_manifest)
                        .after(sync_runtime_ui_workspace_selection)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(bevy_hui::HuiSystems::Style),
                    apply_runtime_ui_surface_interactions
                        .after(apply_runtime_ui_exposures)
                        .before(bevy_hui::HuiSystems::Style),
                    mount_runtime_ui_workspace_page
                        .after(apply_runtime_ui_exposures)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(bevy_hui::HuiSystems::Style),
                    apply_runtime_ui_workspace_page_exposures
                        .after(mount_runtime_ui_workspace_page)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(bevy_hui::HuiSystems::Style),
                    sync_runtime_ui_workspace_tab_states
                        .after(mount_runtime_ui_workspace_page)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(bevy_hui::HuiSystems::Style),
                    reconcile_runtime_ui_collections
                        .after(apply_runtime_ui_exposures)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(bevy_hui::HuiSystems::Style),
                    resolve_runtime_ui_html_input_attributes
                        .after(apply_runtime_ui_exposures)
                        .after(reconcile_runtime_ui_collections)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(hand_runtime_ui_styling_to_flair)
                        .before(bevy_hui::HuiSystems::Style),
                    register_runtime_ui_input_regions.after(apply_runtime_ui_exposures),
                    sync_runtime_ui_theme_colors,
                    dismiss_runtime_ui,
                )
                    .in_set(lunco_core::RuntimeCycleSet::Ui),
            )
            .add_systems(
                PostUpdate,
                (
                    enable_runtime_ui_scroll_area_overflow
                        .after(bevy_flair::style::StyleSystems::ApplyComputedProperties)
                        .before(bevy::ui::UiSystems::Content),
                    apply_runtime_ui_placement_after_style
                        .after(bevy_flair::style::StyleSystems::ApplyComputedProperties)
                        .after(bevy::ui::UiSystems::Propagate)
                        .before(bevy::ui::UiSystems::Content),
                    sync_runtime_ui_collection_scroll_areas
                        .after(bevy_flair::style::StyleSystems::ApplyComputedProperties)
                        .before(bevy::ui::UiSystems::Content),
                    update_runtime_ui_recording_contract
                        .after(apply_runtime_ui_placement_after_style),
                    scroll_runtime_ui_new_collection_rows_into_view
                        .after(bevy::ui::UiSystems::PostLayout)
                        .after(sync_runtime_ui_collection_scroll_areas),
                    report_runtime_ui_readiness
                        .after(update_runtime_ui_recording_contract)
                        .after(apply_runtime_ui_placement_after_style)
                        .after(bevy::ui::UiSystems::PostLayout),
                    report_runtime_ui_mount_readiness
                        .after(apply_runtime_ui_placement_after_style)
                        .after(bevy::ui::UiSystems::PostLayout),
                )
                    .in_set(lunco_core::RuntimeCycleSet::Ui),
            );
        install_runtime_ui_style_handoff(app);
        install_runtime_ui_render_readiness(app);
        register_runtime_ui_form_commands(app);
    }
}

fn install_runtime_ui_style_handoff(app: &mut App) {
    app.add_systems(
        Update,
        (attach_runtime_ui_names, hand_runtime_ui_styling_to_flair)
            .after(sync_runtime_ui_manifest)
            .after(bevy_hui::HuiSystems::Build)
            .after(apply_runtime_ui_exposures)
            .after(apply_runtime_ui_surface_interactions)
            .after(reconcile_runtime_ui_collections)
            .before(bevy_hui::HuiSystems::Style)
            .in_set(lunco_core::RuntimeCycleSet::Ui),
    );
}

#[derive(Resource, Default)]
pub struct RuntimeUiManifestState {
    // Application source survives scene teardown; Twin sources survive restart
    // and are retired by exact TwinClosed identity.
    scopes: HashMap<Option<TwinId>, Result<Option<RuntimeUiManifest>, String>>,
    revision: u64,
    application_revision: u64,
    applied_application: Option<u64>,
    /// Compiled panel ids the applied manifest was checked against.
    applied_compiled_panels: u64,
    selected: Option<TwinId>,
    manifest: Option<RuntimeUiManifest>,
    error: Option<String>,
    applied: Option<u64>,
    rebuild_pending: bool,
    hud_visibility_overrides: HashMap<String, bool>,
}
impl lunco_core::SceneResource for RuntimeUiManifestState {
    fn clear_scene(&mut self) {
        self.manifest = None;
        self.hud_visibility_overrides.clear();
        self.applied = None;
        self.error = None;
        self.rebuild_pending = true;
    }
}

/// Free-standing HUDs can be hidden without dismissing a modal or disabling
/// a docked workbench panel or an application-critical overlay.
fn default_user_dismissible() -> bool {
    true
}

fn dismissible_hud(surface: &RuntimeUiSurfaceDefinition) -> bool {
    surface.user_dismissible
        && !surface.modal
        && !matches!(
            &surface.placement,
            RuntimeUiPlacementDefinition::DockPanel { .. }
                | RuntimeUiPlacementDefinition::Panel { .. }
        )
}

#[derive(Event)]
struct RuntimeHudMenuSelection {
    id: String,
    visible: Option<bool>,
    revision: Option<u64>,
    twin: Option<TwinId>,
}

fn set_runtime_hud_visibility(
    event: On<RuntimeHudMenuSelection>,
    mut state: ResMut<RuntimeUiManifestState>,
) {
    if state.applied == event.revision && state.selected == event.twin {
        let _ = state.set_hud_visibility(&event.id, event.visible);
    }
}

#[lunco_core::on_command(SetRuntimeHudVisibility)]
fn on_set_runtime_hud_visibility(
    trigger: On<SetRuntimeHudVisibility>,
    mut state: ResMut<RuntimeUiManifestState>,
) -> Result<Ack, lunco_command_contracts::Reject> {
    state.set_hud_visibility(&trigger.event().id, trigger.event().visible)?;
    Ok(Ack::default())
}

fn set_all_runtime_hud_visibility(
    event: On<lunco_workbench_core::SetAllHudVisibility>,
    mut state: ResMut<RuntimeUiManifestState>,
) {
    state.hud_visibility_overrides = state
        .manifest()
        .into_iter()
        .flat_map(|manifest| manifest.surfaces.iter())
        .filter(|surface| dismissible_hud(surface))
        .map(|surface| (surface.id.clone(), event.0))
        .collect();
}

fn register_runtime_hud_menu(world: &mut World) {
    let Some(mut menus) = world.get_resource_mut::<lunco_workbench_core::WorkbenchMenuRegistry>()
    else {
        return;
    };
    for group in [
        lunco_workbench_core::HudMenuGroup::BuiltIn,
        lunco_workbench_core::HudMenuGroup::Twin,
    ] {
        menus.register_hud_menu(group, move |ui, ctx| {
            let Some(state) = ctx.resource::<RuntimeUiManifestState>() else {
                return;
            };
            let revision = state.applied;
            let twin = state.selected;
            let layout = ctx.resource::<WorkbenchSnapshot>();
            let gates = ctx.resource::<RuntimeUiGates>();
            let workspace = ctx.resource::<WorkspaceResource>();
            let exposures = ctx.resource::<EngineExposures>();
            let rows: Vec<_> = state
                .menu_surfaces(group, workspace)
                .map(|surface| {
                    let visibility = exposures
                        .filter(|_| state.hud_admitted(&surface.id))
                        .map_or(
                            lunco_workbench_core::HudVisibility {
                                enabled: state.hud_enabled(
                                    &surface.id,
                                    surface.setting.as_deref(),
                                    surface.setting_default,
                                    workspace,
                                ),
                                available: false,
                            },
                            |exposures| {
                                state.hud_visibility(surface, exposures, layout, gates, workspace)
                            },
                        );
                    (
                        surface.id.clone(),
                        surface.title.clone().unwrap_or_else(|| surface.id.clone()),
                        visibility,
                        state.hud_visibility_overrides.get(&surface.id).copied(),
                        state.hud_admitted(&surface.id),
                    )
                })
                .collect();
            for (id, title, visibility, preference, admitted) in rows {
                let row = ui.push_id(&id, |ui| {
                    ui.add_enabled_ui(admitted, |ui| visibility.menu_row(ui, title, preference))
                        .inner
                });
                let rect = row.response.rect.intersect(ui.clip_rect());
                if rect.is_positive() {
                    ctx.landmark(format!("hud.runtime.{id}"), rect);
                }
                for (key, rect) in [
                    ("auto", row.inner.automatic),
                    ("show", row.inner.show),
                    ("hide", row.inner.hide),
                ] {
                    let rect = rect.intersect(ui.clip_rect());
                    if rect.is_positive() {
                        ctx.landmark(format!("hud.runtime.{id}.{key}"), rect);
                    }
                }
                if let Some(visible) = row.inner.choice {
                    ctx.trigger(RuntimeHudMenuSelection {
                        id,
                        visible,
                        revision,
                        twin,
                    });
                }
            }
        });
    }
}

#[lunco_core::on_command(InspectRuntimeHuds)]
fn on_inspect_runtime_huds(
    _: On<InspectRuntimeHuds>,
    state: Res<RuntimeUiManifestState>,
    exposures: Res<EngineExposures>,
    layout: Option<Res<WorkbenchSnapshot>>,
    gates: Option<Res<RuntimeUiGates>>,
    workspace: Option<Res<WorkspaceResource>>,
    anchors: Option<Res<lunco_workbench_core::presentation::HelpAnchors>>,
    ui_scale: Option<Res<UiScale>>,
    roots: Query<(
        &RuntimeUiSurface,
        &Visibility,
        Option<&ComputedUiRenderTargetInfo>,
    )>,
) -> Result<Ack, String> {
    let ui_scale = live_ui_scale(ui_scale.as_deref());
    let rows = [
        lunco_workbench_core::HudMenuGroup::BuiltIn,
        lunco_workbench_core::HudMenuGroup::Twin,
    ]
    .into_iter()
    .flat_map(|group| state.menu_surfaces(group, workspace.as_deref()))
    .map(|surface| {
        let mut visibility = state.hud_visibility(
            surface,
            &exposures,
            layout.as_deref(),
            gates.as_deref(),
            workspace.as_deref(),
        );
        visibility.available &= state.hud_admitted(&surface.id);
        let visible_root = roots.iter().find(|(root, rendered, _)| {
            root.layout_id == surface.id && root.mounted && **rendered == Visibility::Visible
        });
        let rect_value = |rect: egui::Rect| {
            HookValue::Array(
                [rect.min.x, rect.min.y, rect.width(), rect.height()]
                    .into_iter()
                    .map(|value| HookValue::Float(f64::from(value)))
                    .collect(),
            )
        };
        let rect = visible_root
            .and_then(|(root, _, _)| root.applied_placement)
            .map_or(HookValue::Unit, |placement| rect_value(placement.rect));
        // Physical pixels per retained-UI point: window scale × UiScale. The
        // physical rectangle is what a CaptureScreenshot `region` expects.
        let scale = visible_root
            .and_then(|(_, _, target)| target)
            .map(ComputedUiRenderTargetInfo::scale_factor)
            .filter(|scale| scale.is_finite() && *scale > 0.0);
        let physical_rect = visible_root
            .and_then(|(root, _, _)| root.applied_placement)
            .zip(scale)
            .map_or(HookValue::Unit, |(placement, scale)| {
                rect_value(placement_physical_rect(placement.rect, scale))
            });
        let menu = anchors
            .as_ref()
            .and_then(|anchors| anchors.get(&format!("hud.runtime.{}", surface.id)))
            .map_or(HookValue::Unit, |rect| {
                HookValue::Array(
                    [rect.min.x, rect.min.y, rect.width(), rect.height()]
                        .into_iter()
                        .map(|value| HookValue::Float(f64::from(value)))
                        .collect(),
                )
            });
        let control = |suffix: &str| {
            anchors
                .as_ref()
                .and_then(|anchors| anchors.get(&format!("hud.runtime.{}.{suffix}", surface.id)))
                .map_or(HookValue::Unit, |rect| {
                    HookValue::Array(
                        [rect.min.x, rect.min.y, rect.width(), rect.height()]
                            .into_iter()
                            .map(|value| HookValue::Float(f64::from(value)))
                            .collect(),
                    )
                })
        };
        HookValue::map([
            ("id", HookValue::str(&surface.id)),
            (
                "group",
                HookValue::str(if surface.built_in_hud {
                    "builtin"
                } else {
                    "twin"
                }),
            ),
            ("menu_auto", control("auto")),
            ("menu_show", control("show")),
            ("menu_hide", control("hide")),
            (
                "title",
                HookValue::str(surface.title.as_deref().unwrap_or("Scene HUD")),
            ),
            ("enabled", HookValue::Bool(visibility.enabled)),
            (
                "override",
                state
                    .hud_visibility_overrides
                    .get(&surface.id)
                    .map_or(HookValue::Unit, |value| HookValue::Bool(*value)),
            ),
            ("available", HookValue::Bool(visibility.available)),
            ("rendered", HookValue::Bool(visible_root.is_some())),
            ("rect", rect),
            ("physical_rect", physical_rect),
            (
                "scale",
                scale.map_or(HookValue::Unit, |scale| HookValue::Float(f64::from(scale))),
            ),
            ("menu", menu),
        ])
    })
    .collect();
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([
            ("huds", HookValue::Array(rows)),
            ("ui_scale", HookValue::Float(f64::from(ui_scale))),
        ]),
    ))
}

impl RuntimeUiManifestState {
    /// Application declarations remain discoverable while scene composition is pending.
    fn menu_surfaces(
        &self,
        group: lunco_workbench_core::HudMenuGroup,
        workspace: Option<&WorkspaceResource>,
    ) -> impl Iterator<Item = &RuntimeUiSurfaceDefinition> {
        let application = self
            .scopes
            .get(&None)
            .and_then(|layer| layer.as_ref().ok())
            .and_then(Option::as_ref);
        let mut rows = Vec::new();
        match group {
            lunco_workbench_core::HudMenuGroup::BuiltIn => {
                if let Some(application) = application {
                    for definition in application
                        .surfaces
                        .iter()
                        .filter(|s| s.built_in_hud && dismissible_hud(s))
                    {
                        rows.push(
                            self.manifest()
                                .and_then(|manifest| {
                                    manifest.surfaces.iter().find(|s| s.id == definition.id)
                                })
                                .unwrap_or(definition),
                        );
                    }
                } else if let Some(manifest) = self.manifest() {
                    rows.extend(
                        manifest
                            .surfaces
                            .iter()
                            .filter(|s| s.built_in_hud && dismissible_hud(s)),
                    );
                }
            }
            lunco_workbench_core::HudMenuGroup::Twin => {
                if self.selected.is_some_and(|id| {
                    workspace
                        .and_then(|workspace| workspace.twin(id))
                        .is_some_and(|twin| twin.manifest.is_some())
                }) && let Some(manifest) = self.manifest()
                {
                    rows.extend(
                        manifest
                            .surfaces
                            .iter()
                            .filter(|s| !s.built_in_hud && dismissible_hud(s)),
                    );
                }
            }
        }
        rows.into_iter()
    }

    fn hud_admitted(&self, id: &str) -> bool {
        self.manifest().is_some_and(|manifest| {
            manifest
                .surfaces
                .iter()
                .any(|surface| surface.id == id && dismissible_hud(surface))
        })
    }

    fn set_hud_visibility(
        &mut self,
        id: &str,
        visible: Option<bool>,
    ) -> Result<(), lunco_command_contracts::Reject> {
        if !self.hud_admitted(id) {
            return Err(lunco_command_contracts::Reject::InvalidOp(format!(
                "no dismissible HUD named {id:?} in the active scene"
            )));
        }
        if let Some(visible) = visible {
            self.hud_visibility_overrides.insert(id.to_owned(), visible);
        } else {
            self.hud_visibility_overrides.remove(id);
        }
        Ok(())
    }

    fn hud_enabled(
        &self,
        id: &str,
        setting: Option<&str>,
        default: bool,
        workspace: Option<&WorkspaceResource>,
    ) -> bool {
        self.hud_visibility_overrides
            .get(id)
            .copied()
            .unwrap_or_else(|| {
                setting.is_none_or(|key| active_twin_setting_is_true(workspace, key, default))
            })
    }

    fn hud_visibility(
        &self,
        surface: &RuntimeUiSurfaceDefinition,
        exposures: &EngineExposures,
        layout: Option<&WorkbenchSnapshot>,
        gates: Option<&RuntimeUiGates>,
        workspace: Option<&lunco_workspace::WorkspaceResource>,
    ) -> lunco_workbench_core::HudVisibility {
        lunco_workbench_core::HudVisibility {
            enabled: self.hud_enabled(
                &surface.id,
                surface.setting.as_deref(),
                surface.setting_default,
                workspace,
            ),
            available: runtime_surface_available(surface, exposures, layout, gates, workspace),
        }
    }

    pub fn manifest(&self) -> Option<&RuntimeUiManifest> {
        self.manifest.as_ref()
    }

    fn workspace_layer(
        &self,
        selected: Option<TwinId>,
    ) -> Result<Option<&RuntimeUiManifest>, String> {
        selected
            .and_then(|id| self.scopes.get(&Some(id)))
            .map(|layer| layer.as_ref().map(Option::as_ref).map_err(Clone::clone))
            .transpose()
            .map(Option::flatten)
    }

    /// Whether a workspace surface or page of the composed manifest uses
    /// `namespace`; `None` before any manifest layer is known.
    fn declares_namespace(
        &self,
        selected: Option<TwinId>,
        namespace: &str,
    ) -> Result<Option<bool>, String> {
        self.resolve_manifest(selected, |manifest| {
            manifest.surfaces.iter().any(|surface| {
                surface.owner == RuntimeUiSurfaceOwner::Workspace
                    && (surface.namespace == namespace
                        || surface.workspace.as_ref().is_some_and(|workspace| {
                            workspace
                                .pages
                                .iter()
                                .any(|page| page.namespace == namespace)
                        }))
            })
        })
    }

    fn find_data_source(
        &self,
        selected: Option<TwinId>,
        namespace: &str,
        source: &str,
    ) -> Result<Option<Option<String>>, String> {
        self.resolve_manifest(selected, |manifest| {
            manifest.surfaces.iter().find_map(|surface| {
                if surface.owner != RuntimeUiSurfaceOwner::Workspace {
                    return None;
                }
                if surface.namespace == namespace {
                    if let Some(collection) = surface
                        .collections
                        .iter()
                        .find(|collection| collection.source == source)
                    {
                        return Some(collection.key.clone());
                    }
                    if let Some(data_source) = surface
                        .data_sources
                        .iter()
                        .find(|data_source| data_source.source == source)
                    {
                        return Some(data_source.key.clone());
                    }
                }
                surface.workspace.as_ref().and_then(|workspace| {
                    workspace.pages.iter().find_map(|page| {
                        if page.namespace != namespace {
                            return None;
                        }
                        page.collections
                            .iter()
                            .find(|collection| collection.source == source)
                            .map(|collection| collection.key.clone())
                            .or_else(|| {
                                page.data_sources
                                    .iter()
                                    .find(|data_source| data_source.source == source)
                                    .map(|data_source| data_source.key.clone())
                            })
                    })
                })
            })
        })
    }

    /// Answer `resolve` from the manifest composed for `selected`: the mounted
    /// one, or for early Twin publication the same composition as retained
    /// roots. `None` while no layer for it is known.
    fn resolve_manifest<T>(
        &self,
        selected: Option<TwinId>,
        resolve: impl Fn(&RuntimeUiManifest) -> T,
    ) -> Result<Option<T>, String> {
        if self.selected == selected
            && let Some(manifest) = &self.manifest
        {
            return Ok(Some(resolve(manifest)));
        }

        let app = self.scopes.get(&None);
        if app.is_none() && !selected.is_some_and(|id| self.scopes.contains_key(&Some(id))) {
            return Ok(None);
        }
        let mut manifest = app
            .map(|layer| layer.as_ref().map_err(Clone::clone))
            .transpose()?
            .and_then(Option::as_ref)
            .cloned()
            .unwrap_or_default();
        if let Some(layer) = self.workspace_layer(selected)? {
            manifest.apply_workspace_layer(layer)?;
        }
        Ok(Some(resolve(&manifest)))
    }

    pub fn dropdown_key_for_action(
        &self,
        action: &str,
        owner: RuntimeUiSurfaceOwner,
    ) -> Option<String> {
        self.manifest()?.dropdown_key_for_action(action, owner)
    }
}

/// Twin-authored capture contract for runtime surfaces.
///
/// The global UI manifest describes reusable presentation assets only. The
/// active Twin's `runtime.ui.recording` policy returns stable surface IDs for
/// the current capture. The recorder consumes the readiness status below; it
/// does not know what a surface represents.
#[derive(Resource, Debug, Default)]
struct RuntimeUiRecordingContract {
    required_namespaces: HashSet<String>,
    manifest_id: Option<u64>,
    exposure_revision: u64,
    hook_generation: u64,
    recording_active: bool,
    error: Option<String>,
}

/// Host-provided capture mode for the generic runtime UI layer.
///
/// The host mirrors its recorder's active state into this resource. Keeping the
/// recorder type out of this crate prevents the reusable UI mechanism from
/// depending on screenshot/video implementation details.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuntimeUiCaptureState {
    /// Whether the host is currently preparing an offline capture.
    pub active: bool,
}

/// Acknowledgement from the render extraction boundary. Main-world layout is
/// not enough to arm offline capture: the render world must have extracted at
/// least one visible UI node for every required surface in the current
/// presentation generation. This is the presentation event the recorder
/// consumes indirectly through [`StatusBus`].
#[derive(Resource, Clone, Copy, Debug, Default)]
struct RuntimeUiRenderState {
    pub extracted_generation: u64,
    pub extracted_surface_count: u32,
}

/// Monotonic identity for a required runtime UI presentation lifecycle.
///
/// Exposure revisions describe changing values inside an already-mounted
/// retained tree. They are deliberately not used as a render acknowledgement
/// key because a live surface can update every frame. This generation changes
/// only when a required surface becomes visible and ready, so a new render
/// submission can be matched to the presentation that needs to be captured.
#[derive(Resource, Debug, Default)]
struct RuntimeUiPresentationGeneration {
    next: u64,
}

impl RuntimeUiPresentationGeneration {
    fn start_if_visible(&mut self, surface: &mut RuntimeUiSurface, visible: bool) {
        if visible && !surface.presentation_visible {
            self.next = self
                .next
                .checked_add(1)
                .expect("runtime UI presentation generation exhausted");
            surface.presentation_generation = self.next;
        }
        surface.presentation_visible = visible;
    }
}

/// Render-world handoff for the presentation acknowledgement. The extraction
/// phase fills `extracted_generation`; the render schedule promotes it only
/// after the UI render set has submitted the frame. The next extraction copies
/// that submitted generation back to the simulation world.
#[derive(Resource, Debug, Default)]
struct RuntimeUiRenderAck {
    extracted_generation: u64,
    extracted_surface_count: u32,
    submitted_generation: u64,
    submitted_surface_count: u32,
    visible_exposure_revision: u64,
    visible_namespaces: HashSet<String>,
}

/// Generic named visibility gates supplied by the host application.
#[derive(Resource, Debug, Default)]
pub struct RuntimeUiGates {
    values: HashMap<String, bool>,
}

impl RuntimeUiGates {
    pub fn set(&mut self, name: impl Into<String>, value: bool) {
        self.values.insert(name.into(), value);
    }

    fn allows(&self, name: &str) -> bool {
        self.values.get(name).copied().unwrap_or(false)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum RuntimeUiPlacement {
    Viewport,
    DockPanel {
        panel: PanelId,
        inset: f32,
    },
    Window {
        anchor: RuntimeUiWindowAnchor,
        region: RuntimeUiWindowRegion,
        offset: Vec2,
        width: f32,
        height: f32,
    },
}

impl RuntimeUiPlacement {
    fn of(surface: &RuntimeUiSurfaceDefinition) -> Self {
        match &surface.placement {
            RuntimeUiPlacementDefinition::Viewport => Self::Viewport,
            RuntimeUiPlacementDefinition::Panel { inset, .. } => Self::DockPanel {
                panel: PanelId::intern(&surface.id),
                inset: *inset,
            },
            RuntimeUiPlacementDefinition::DockPanel { panel, inset } => Self::DockPanel {
                panel: *panel,
                inset: *inset,
            },
            RuntimeUiPlacementDefinition::Window {
                anchor,
                region,
                offset,
                width,
                height,
            } => Self::Window {
                anchor: *anchor,
                region: *region,
                offset: Vec2::from_array(*offset),
                width: *width,
                height: *height,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ResolvedRuntimeUiPlacement {
    rect: egui::Rect,
}

/// Root marker for a retained runtime-authored HTML surface. The namespace is
/// the only contract between an engine exposure producer and a template.
#[derive(Component, Debug)]
pub struct RuntimeUiSurface {
    layout_id: String,
    /// Authored surface title, shown where the surface is named to users.
    title: Option<String>,
    /// Manifest file that declared the surface, named by diagnostics.
    source: String,
    namespace: String,
    /// The manifest namespace is replaced by the selected page namespace while
    /// a composed workspace is mounted. `layout_id` remains the one stable
    /// geometry and persistence identity across every page change.
    workspace: Option<RuntimeUiWorkspace>,
    active_workspace_page: Option<String>,
    owner: RuntimeUiSurfaceOwner,
    overlay: bool,
    template: Handle<HtmlTemplate>,
    stylesheet: Handle<StyleSheet>,
    bindings: HashMap<String, RuntimeUiBindingDefinition>,
    base_collections: Vec<RuntimeUiCollection>,
    collections: Vec<RuntimeUiCollection>,
    visible_in_perspective: Option<RuntimeUiPerspectiveFilter>,
    gate: Option<String>,
    setting: Option<String>,
    setting_default: bool,
    interactive: bool,
    modal: bool,
    dismiss_action: Option<String>,
    draggable: bool,
    resizable: bool,
    resize_min_size: Vec2,
    mounted: bool,
    /// For a surface required by offline recording, set after the retained tree
    /// has a camera target, a computed non-zero render target, a computed
    /// layout, and an exposure snapshot projected into HUI. This is a
    /// presentation lifecycle state, not a frame counter: later exposure
    /// revisions update the mounted tree in place and must not hide it while
    /// live values change. Interactive surfaces do not wait for this
    /// render-world acknowledgement.
    presentation_ready: bool,
    /// Whether the required surface was visible in the last readiness pass.
    /// A visibility transition starts a new render acknowledgement lifecycle,
    /// including when a surface is shown again after a perspective or gate
    /// change.
    presentation_visible: bool,
    presentation_generation: u64,
    placement: RuntimeUiPlacement,
    /// The retained tree has consumed a real exposure snapshot. Its initial
    /// readiness must not race later global exposure revisions in PostUpdate.
    has_projected_exposure: bool,
    applied_revision: u64,
    applied_placement: Option<ResolvedRuntimeUiPlacement>,
}

/// A domain image provider has not yet published the exact image requested by
/// an authored runtime node. Recording must wait for this descendant too.
#[derive(Component, Debug)]
pub struct RuntimeUiImagePending(pub String);

impl RuntimeUiSurface {
    fn action_scope(
        &self,
        workspace: Option<&WorkspaceResource>,
        scene: Option<&lunco_core::SceneTransitionCoordinator>,
        exposures: Option<&EngineExposures>,
    ) -> RuntimeUiActionScope {
        if self.owner == RuntimeUiSurfaceOwner::Application {
            RuntimeUiActionScope::application()
        } else if exposures.is_some_and(|values| values.is_application_surface(&self.namespace)) {
            RuntimeUiActionScope::capture_owner(workspace)
        } else {
            RuntimeUiActionScope::capture(workspace, scene)
        }
    }

    /// Whether this retained surface covers scene labels in its layout rectangle.
    /// Modal roots cover their viewport. Other viewport roots are transparent
    /// containers; their visible controls cover labels individually.
    pub fn occludes_scene_labels(&self) -> bool {
        self.modal || !matches!(self.placement, RuntimeUiPlacement::Viewport)
    }
    fn from_definition(
        definition: &RuntimeUiSurfaceDefinition,
        template: Handle<HtmlTemplate>,
        stylesheet: Handle<StyleSheet>,
        server: Option<&AssetServer>,
    ) -> Result<Self, String> {
        let mut workspace_runtime = if let Some(workspace) = &definition.workspace {
            let pages = workspace
                .pages
                .iter()
                .map(|page| {
                    let template = match server {
                        Some(server) => server.load(
                            lunco_assets_core::asset_path::load_asset_path(
                                &page.template,
                                None,
                                None,
                                None,
                            )
                            .map_err(|error| error.to_string())?,
                        ),
                        None => Handle::default(),
                    };
                    let stylesheet = match server {
                        Some(server) => load_runtime_ui_stylesheet(
                            server,
                            lunco_assets_core::asset_path::load_asset_path(
                                &page.stylesheet,
                                None,
                                None,
                                None,
                            )
                            .map_err(|error| error.to_string())?,
                        ),
                        None => Handle::default(),
                    };
                    Ok(RuntimeUiWorkspacePage {
                        id: page.id.clone(),
                        namespace: page.namespace.clone(),
                        setting: page.setting.clone(),
                        setting_default: page.setting_default,
                        bindings: page.bindings.clone(),
                        template,
                        stylesheet,
                        collections: load_runtime_ui_collections(&page.collections, server)?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            Some(RuntimeUiWorkspace {
                host: workspace.host.clone(),
                default_page: workspace.default_page.clone(),
                selection_setting: workspace.selection_setting.clone(),
                pages,
            })
        } else {
            None
        };
        let initial_page = workspace_runtime.as_ref().and_then(|workspace| {
            workspace
                .pages
                .iter()
                .find(|page| page.id == workspace.default_page)
        });
        let initial_namespace = initial_page.map(|page| page.namespace.clone());
        let initial_page_id = initial_page.map(|page| page.id.clone());
        let initial_bindings = initial_page.map(|page| page.bindings.clone());
        let initial_collections = initial_page.map(|page| page.collections.clone());
        let base_collections = load_runtime_ui_collections(&definition.collections, server)?;
        let mut collections = initial_collections.unwrap_or_default();
        collections.extend(base_collections.iter().cloned());
        Ok(Self {
            layout_id: definition.id.clone(),
            title: definition.title.clone(),
            source: definition.source.clone(),
            namespace: initial_namespace.unwrap_or_else(|| definition.namespace.clone()),
            active_workspace_page: initial_page_id,
            workspace: workspace_runtime.take(),
            owner: definition.owner,
            overlay: definition.overlay,
            template,
            stylesheet,
            bindings: initial_bindings.unwrap_or_else(|| definition.bindings.clone()),
            base_collections,
            collections,
            visible_in_perspective: definition.visible_in_perspective.clone(),
            gate: definition.gate.clone(),
            setting: definition.setting.clone(),
            setting_default: definition.setting_default,
            interactive: definition.interactive,
            modal: definition.modal,
            dismiss_action: definition.dismiss_action.clone(),
            draggable: definition.draggable,
            resizable: definition.resizable,
            resize_min_size: definition
                .resize_min_size
                .map(Vec2::from_array)
                .unwrap_or(Vec2::new(320.0, 200.0)),
            mounted: false,
            presentation_ready: false,
            presentation_visible: false,
            presentation_generation: 0,
            placement: RuntimeUiPlacement::of(definition),
            has_projected_exposure: false,
            applied_revision: 0,
            applied_placement: None,
        })
    }

    /// Return the exposure namespace owned by this surface.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Stable authored identity and persisted geometry key.
    pub fn id(&self) -> &str {
        &self.layout_id
    }

    /// Return whether HUI has mounted the retained surface tree.
    pub fn is_mounted(&self) -> bool {
        self.mounted
    }

    /// Return the last resolved outer rectangle, if placement has completed.
    pub fn applied_rect(&self) -> Option<egui::Rect> {
        self.applied_placement.map(|placement| placement.rect)
    }
}

#[derive(Debug)]
struct RuntimeUiWorkspace {
    host: String,
    default_page: String,
    selection_setting: Option<String>,
    pages: Vec<RuntimeUiWorkspacePage>,
}

#[derive(Debug)]
struct RuntimeUiWorkspacePage {
    id: String,
    namespace: String,
    setting: Option<String>,
    setting_default: bool,
    bindings: HashMap<String, RuntimeUiBindingDefinition>,
    template: Handle<HtmlTemplate>,
    stylesheet: Handle<StyleSheet>,
    collections: Vec<RuntimeUiCollection>,
}

#[derive(Component, Debug)]
struct RuntimeUiWorkspacePageRoot {
    owner: Entity,
    page_id: String,
    namespace: String,
    bindings: HashMap<String, RuntimeUiBindingDefinition>,
    applied_revision: Option<u64>,
}

fn load_runtime_ui_collections(
    definitions: &[RuntimeUiCollectionDefinition],
    server: Option<&AssetServer>,
) -> Result<Vec<RuntimeUiCollection>, String> {
    definitions
        .iter()
        .map(|collection| {
            let template = match server {
                Some(server) => server.load(
                    lunco_assets_core::asset_path::load_asset_path(
                        &collection.template,
                        None,
                        None,
                        None,
                    )
                    .map_err(|error| error.to_string())?,
                ),
                None => Handle::default(),
            };
            Ok(RuntimeUiCollection {
                source: collection.source.clone(),
                container: collection.container.clone(),
                template,
                key: collection.key.clone(),
                css: collection.css.clone(),
                scrollbar: collection.scrollbar.clone(),
            })
        })
        .collect()
}

#[derive(Debug, Clone)]
struct RuntimeUiCollection {
    source: String,
    container: String,
    template: Handle<HtmlTemplate>,
    key: String,
    css: Vec<String>,
    scrollbar: Option<String>,
}

#[derive(Component)]
struct RuntimeUiScrollbarThumb;

#[derive(Component, Debug, PartialEq, Eq)]
struct RuntimeUiCollectionRow {
    host: Entity,
    key: String,
    property_names: Vec<String>,
}

#[derive(Component)]
struct RuntimeUiCollectionHost;

/// The first published snapshot establishes the authored collection's initial
/// contents. It may arrive after the HUI host mounts, so host mount alone is
/// not enough to distinguish startup rows from a user-added row.
#[derive(Component)]
struct RuntimeUiCollectionInitialSnapshotApplied;

#[derive(Component)]
struct RuntimeUiScrollIntoViewPending {
    target: Entity,
}

/// HUI's compiler requires its style context for dynamic attributes. Retain
/// that context outside the active style system so Flair owns rendered styles.
#[derive(Component)]
struct RuntimeUiTemplateStyle(HtmlStyle);

/// Bevy UI reads Window cursor state during focus. Keep this transient mirror
/// within that phase so winit's Last-stage synchronization sees native state.
#[derive(Resource, Default)]
struct RuntimeUiCursorMirror(Option<(Entity, Option<bevy::math::DVec2>)>);

fn mirror_runtime_ui_cursor(
    mut events: MessageReader<bevy::window::CursorMoved>,
    mut windows: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    mut mirror: ResMut<RuntimeUiCursorMirror>,
) {
    let Ok((entity, mut window)) = windows.single_mut() else {
        return;
    };
    let Some(event) = events.read().filter(|event| event.window == entity).last() else {
        return;
    };
    mirror.0 = Some((
        entity,
        window
            .physical_cursor_position()
            .map(|position| position.as_dvec2()),
    ));
    window.set_cursor_position(Some(event.position));
}

fn restore_runtime_ui_cursor(
    mut windows: Query<&mut Window>,
    mut mirror: ResMut<RuntimeUiCursorMirror>,
) {
    if let Some((entity, position)) = mirror.0.take() {
        if let Ok(mut window) = windows.get_mut(entity) {
            window.set_physical_cursor_position(position);
        }
    }
}

fn compile_runtime_ui_context(world: &mut World, root: Entity) {
    let mut nodes = vec![root];
    let mut index = 0;
    while index < nodes.len() {
        if let Some(children) = world.get::<Children>(nodes[index]) {
            nodes.extend(children.iter());
        }
        index += 1;
    }
    for entity in &nodes {
        if world.get::<HtmlStyle>(*entity).is_none() {
            if let Some(style) = world.get::<RuntimeUiTemplateStyle>(*entity) {
                let style = style.0.clone();
                world.entity_mut(*entity).insert(style);
            }
        }
    }
    world.trigger(CompileContextEvent { entity: root });
    world.flush();
    for entity in nodes {
        if let Some(style) = world.get::<HtmlStyle>(entity).cloned() {
            world
                .entity_mut(entity)
                .insert(RuntimeUiTemplateStyle(style))
                .remove::<HtmlStyle>();
        }
    }
}

/// Resolve the active Twin's typed capture contract once per exposure/policy
/// revision. A normal interactive session has no contract; when the recorder
/// becomes active the Twin policy may select any currently visible surfaces by
/// stable authored ID.
fn update_runtime_ui_recording_contract(
    time: Res<Time<Real>>,
    exposures: Res<EngineExposures>,
    manifest_state: Res<RuntimeUiManifestState>,
    recording: Option<Res<RuntimeUiCaptureState>>,
    layout: Option<Res<WorkbenchSnapshot>>,
    gates: Option<Res<RuntimeUiGates>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut contract: ResMut<RuntimeUiRecordingContract>,
    hooks: Res<lunco_hooks::HookRegistry>,
) {
    let recording_active = recording.is_some_and(|state| state.active);
    let manifest_id = manifest_state.applied;
    let hook_generation = hooks.generation();
    if contract.manifest_id == manifest_id
        && contract.exposure_revision == exposures.revision
        && contract.hook_generation == hook_generation
        && contract.recording_active == recording_active
        && !manifest_state.is_changed()
        && !layout.as_ref().is_some_and(|layout| layout.is_changed())
        && !gates.as_ref().is_some_and(|gates| gates.is_changed())
        && !workspace
            .as_ref()
            .is_some_and(|workspace| workspace.is_changed())
    {
        return;
    }

    contract.manifest_id = manifest_id;
    contract.exposure_revision = exposures.revision;
    contract.hook_generation = hook_generation;
    contract.recording_active = recording_active;
    contract.required_namespaces.clear();
    contract.error = None;
    if !recording_active {
        return;
    }

    let Some(manifest) = manifest_state.manifest() else {
        return;
    };
    let all_surface_ids = manifest
        .surfaces
        .iter()
        .map(|surface| HookValue::str(surface.id.clone()))
        .collect();
    let visible_surface_ids = manifest
        .surfaces
        .iter()
        .filter(|surface| {
            manifest_state
                .hud_visibility(
                    surface,
                    &exposures,
                    layout.as_deref(),
                    gates.as_deref(),
                    workspace.as_deref(),
                )
                .visible()
        })
        .map(|surface| HookValue::str(surface.id.clone()))
        .collect();
    let facts = HookValue::map([
        ("all_surface_ids", HookValue::Array(all_surface_ids)),
        ("visible_surface_ids", HookValue::Array(visible_surface_ids)),
        ("recording_active", HookValue::Bool(true)),
    ]);

    let result = hooks.invoke_with_context(
        "runtime.ui.recording",
        &[facts],
        runtime_ui_recording_context(&time),
    );
    let Some(result) = result else {
        return;
    };
    let ids = match result {
        Ok(HookValue::Array(ids)) => ids,
        Ok(value) => {
            contract.error = Some(format!(
                "recording policy returned {value:?}; expected an array of surface IDs"
            ));
            return;
        }
        Err(error) => {
            contract.error = Some(format!("recording policy failed: {error}"));
            return;
        }
    };

    let mut selected = HashSet::new();
    for id in ids {
        let Some(id) = id.as_str() else {
            contract.error = Some("recording policy returned a non-string surface ID".into());
            contract.required_namespaces.clear();
            return;
        };
        let Some(surface) = manifest.surfaces.iter().find(|surface| surface.id == id) else {
            contract.error = Some(format!("recording policy selected unknown surface `{id}`"));
            contract.required_namespaces.clear();
            return;
        };
        if !manifest_state
            .hud_visibility(
                surface,
                &exposures,
                layout.as_deref(),
                gates.as_deref(),
                workspace.as_deref(),
            )
            .visible()
        {
            contract.error = Some(format!("recording policy selected hidden surface `{id}`"));
            contract.required_namespaces.clear();
            return;
        }
        if !selected.insert(id.to_owned()) {
            contract.error = Some(format!("recording policy selected `{id}` more than once"));
            contract.required_namespaces.clear();
            return;
        }
        contract.required_namespaces.insert(
            surface
                .workspace
                .as_ref()
                .and_then(|workspace_definition| {
                    selected_workspace_page_definition(workspace_definition, workspace.as_deref())
                })
                .map(|page| page.namespace.clone())
                .unwrap_or_else(|| surface.namespace.clone()),
        );
    }
}

fn runtime_ui_recording_context(time: &Time<Real>) -> lunco_core::RuntimeExecutionContext {
    lunco_core::RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(lunco_core::RuntimeRoute::application(
            lunco_core::RuntimeCycle::Ui,
        )),
        phase: lunco_core::RuntimePhase::Preparation,
        clock: lunco_core::RuntimeClock::Application,
        time_seconds: Some(time.elapsed_secs_f64()),
        delta_seconds: Some(time.delta_secs_f64()),
        sequence: None,
        producer: None,
    }
}

/// Label of the runtime UI item in presentation readiness.
const RUNTIME_UI_READINESS_LABEL: &str = "runtime UI";

/// Report visible runtime UI surfaces that are not yet mounted and laid out as
/// a presentation-readiness fact. The mount pass mounts every surface whose
/// exposure is visible and which its setting, gates and placement allow, so an
/// unmounted surface is one presentation does not want now. A mounted surface
/// counts while the presentation system shows it and it has no layout yet.
fn report_runtime_ui_mount_readiness(
    manifest_state: Res<RuntimeUiManifestState>,
    exposures: Res<EngineExposures>,
    roots: Query<(&RuntimeUiSurface, &Visibility, Option<&ComputedNode>)>,
    readiness: Option<ResMut<lunco_readiness::presentation::PresentationReadiness>>,
    hooks: Res<lunco_hooks::HookRegistry>,
) {
    use lunco_readiness::presentation::kinds::UI_MOUNT;
    let Some(mut readiness) = readiness else {
        return;
    };
    let mut waiting = Vec::new();
    if manifest_state.rebuild_pending {
        waiting.push("applying the runtime UI manifest".to_owned());
    }
    for (surface, visibility, node) in &roots {
        let visible = exposures
            .surfaces
            .get(&surface.namespace)
            .is_some_and(|exposure| exposure.visible);
        let laid_out = node.is_some_and(|node| {
            node.size.x.is_finite()
                && node.size.y.is_finite()
                && node.size.x > 0.0
                && node.size.y > 0.0
        });
        if visible && surface.mounted && matches!(*visibility, Visibility::Visible) && !laid_out {
            waiting.push(surface.layout_id.clone());
        }
    }
    if waiting.is_empty() {
        if readiness.is_pending(UI_MOUNT, RUNTIME_UI_READINESS_LABEL) {
            readiness.resolve(UI_MOUNT, RUNTIME_UI_READINESS_LABEL);
        }
    } else {
        waiting.sort();
        readiness.report(
            &hooks,
            UI_MOUNT,
            RUNTIME_UI_READINESS_LABEL,
            &format!("not yet mounted: {}", waiting.join(", ")),
        );
    }
}

/// Mirror the Twin-owned recording contract onto the workbench status bus.
///
/// Readiness is evaluated at the end of Bevy's UI lifecycle. The root must have
/// passed target-camera propagation and layout, and the retained presentation
/// must have been submitted by the render world. The recorder can therefore
/// consume one semantic state transition instead of guessing how many render
/// passes a retained UI needs.
fn report_runtime_ui_readiness(
    exposures: Res<EngineExposures>,
    contract: Res<RuntimeUiRecordingContract>,
    mut presentation_generation: ResMut<RuntimeUiPresentationGeneration>,
    mut roots: Query<(
        Entity,
        &mut RuntimeUiSurface,
        &Visibility,
        Option<&TemplateProperties>,
        Option<&UiTargetCamera>,
        Option<&ComputedUiTargetCamera>,
        Option<&ComputedUiRenderTargetInfo>,
        Option<&ComputedNode>,
    )>,
    pending_images: Query<(Entity, &RuntimeUiImagePending)>,
    parents: Query<&ChildOf>,
    render_state: Option<Res<RuntimeUiRenderState>>,
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
) {
    let Some(mut bus) = bus else { return };

    if let Some(error) = &contract.error {
        bus.push(
            lunco_status_core::status_bus::RUNTIME_UI_SOURCE,
            lunco_status_core::status_bus::StatusLevel::Error,
            format!("runtime UI recording policy rejected: {error}"),
        );
        bus.remove_progress(lunco_status_core::status_bus::RUNTIME_UI_SOURCE);
        return;
    }

    let mut required = 0usize;
    let mut ready = 0usize;
    let mut current_generation = 0u64;
    let mut pending_details = Vec::new();
    let mut image_waits = HashMap::<Entity, Vec<String>>::new();
    for (entity, pending) in &pending_images {
        let mut current = entity;
        loop {
            if roots.contains(current) {
                image_waits
                    .entry(current)
                    .or_default()
                    .push(pending.0.clone());
                break;
            }
            let Ok(parent) = parents.get(current) else {
                break;
            };
            current = parent.parent();
        }
    }
    for (
        entity,
        mut surface,
        visibility,
        properties,
        target_camera,
        computed_camera,
        render_target,
        computed_node,
    ) in &mut roots
    {
        let exposure_visible = exposures
            .surfaces
            .get(&surface.namespace)
            .is_some_and(|exposure| exposure.visible);
        let capture_required = contract.required_namespaces.contains(&surface.namespace);
        if !capture_required || !exposure_visible {
            // Only write a real transition: an identical write marks every
            // ordinary surface changed on every frame.
            if surface.presentation_ready || surface.presentation_visible {
                surface.presentation_ready = false;
                surface.presentation_visible = false;
            }
            continue;
        }
        required += 1;
        let target_ready = target_camera.is_some()
            && computed_camera.is_some_and(|camera| camera.get().is_some())
            && render_target.is_some_and(|target| {
                let size = target.physical_size();
                size.x > 0 && size.y > 0
            });
        let layout_ready = computed_node.is_some_and(|node| {
            node.size.x.is_finite()
                && node.size.y.is_finite()
                && node.size.x > 0.0
                && node.size.y > 0.0
        });
        let initial_presentation_ready = surface.mounted
            && surface.applied_placement.is_some()
            && properties.is_some()
            && surface.has_projected_exposure
            && target_ready
            && layout_ready;
        let presentation_ready = !image_waits.contains_key(&entity)
            && (surface.presentation_ready || initial_presentation_ready);
        if surface.presentation_ready != presentation_ready {
            surface.presentation_ready = presentation_ready;
        }
        let surface_ready =
            surface.presentation_ready && matches!(*visibility, Visibility::Visible);
        if !surface_ready {
            if let Some(images) = image_waits.get(&entity) {
                pending_details.push(format!(
                    "{}: waiting for images {images:?}",
                    surface.layout_id
                ));
            }
            pending_details.push(format!(
                "{}: mounted={} placement={} properties={} projected={} target={} layout={}",
                surface.layout_id,
                surface.mounted,
                surface.applied_placement.is_some(),
                properties.is_some(),
                surface.has_projected_exposure,
                target_ready,
                layout_ready,
            ));
        }
        if surface.presentation_visible != surface_ready {
            presentation_generation.start_if_visible(&mut surface, surface_ready);
        }
        if surface_ready {
            ready += 1;
            current_generation = current_generation.max(surface.presentation_generation);
        }
    }

    let render_ready = required == 0
        || render_state.is_some_and(|state| {
            state.extracted_generation == current_generation
                && state.extracted_surface_count == required as u32
        });
    if required == 0 || (ready == required && render_ready) {
        bus.remove_progress(lunco_status_core::status_bus::RUNTIME_UI_SOURCE);
    } else {
        let message = if ready < required {
            format!(
                "mounting recorded UI surfaces {ready}/{required}: {}",
                pending_details.join("; ")
            )
        } else {
            "waiting for recorded UI render extraction".to_string()
        };
        bus.set_progress(
            lunco_status_core::status_bus::RUNTIME_UI_SOURCE,
            message,
            ready as u64,
            required as u64,
        );
    }
}

/// Observe the actual Bevy UI extraction boundary. `ExtractedUiNodes` is
/// populated only after target-camera propagation, layout, HUI/Flair styling,
/// and the UI extraction systems have all run. A positive acknowledgement here
/// lets the main-world readiness gate arm capture without a warm-up frame or a
/// discarded probe.
fn acknowledge_runtime_ui_render_extraction(
    mut main_world: ResMut<MainWorld>,
    extracted_nodes: Res<bevy::ui_render::ExtractedUiNodes>,
    mut render_ack: ResMut<RuntimeUiRenderAck>,
) {
    // EngineExposures already owns the invalidation boundary for visibility;
    // do not clone every visible namespace on every render extraction.
    let exposure_revision = main_world
        .get_resource::<EngineExposures>()
        .map_or(0, |exposures| exposures.revision);
    if render_ack.visible_exposure_revision != exposure_revision {
        render_ack.visible_namespaces = main_world
            .get_resource::<EngineExposures>()
            .map(|exposures| {
                exposures
                    .surfaces
                    .iter()
                    .filter(|(_, exposure)| exposure.visible)
                    .map(|(namespace, _)| namespace.clone())
                    .collect()
            })
            .unwrap_or_default();
        render_ack.visible_exposure_revision = exposure_revision;
    }
    let required_namespaces = main_world
        .get_resource::<RuntimeUiRecordingContract>()
        .map(|contract| contract.required_namespaces.clone())
        .unwrap_or_default();

    let (required_roots, presentation_ready_roots, presentation_generation) = {
        let mut roots = main_world.query::<(Entity, &RuntimeUiSurface)>();
        let mut required_roots = EntityHashSet::default();
        let mut presentation_ready_roots = 0;
        let mut presentation_generation = 0;
        for (entity, surface) in roots.iter(&main_world) {
            if required_namespaces.contains(&surface.namespace)
                && render_ack.visible_namespaces.contains(&surface.namespace)
            {
                required_roots.insert(entity);
                if surface.presentation_ready && surface.presentation_visible {
                    presentation_ready_roots += 1;
                    presentation_generation =
                        presentation_generation.max(surface.presentation_generation);
                }
            }
        }
        (
            required_roots,
            presentation_ready_roots,
            presentation_generation,
        )
    };

    // The acknowledgement exists only for authored surfaces that participate
    // in offline capture. Normal runtime HUDs are visible without this
    // cross-world proof, and scenes without an active recording surface have
    // no presentation contract to validate. Avoid traversing every extracted
    // UI node in those steady-state frames.
    if required_roots.is_empty() {
        render_ack.extracted_generation = 0;
        render_ack.extracted_surface_count = 0;
        return;
    }

    let mut extracted_roots = EntityHashSet::default();
    let mut parents = main_world.query::<&ChildOf>();
    for (main_entity, _) in &extracted_nodes.uinodes {
        let mut current = main_entity.id();
        loop {
            if required_roots.contains(&current) {
                extracted_roots.insert(current);
                break;
            }
            let Ok(child_of) = parents.get(&main_world, current) else {
                break;
            };
            current = child_of.parent();
        }
    }

    let all_extracted = presentation_ready_roots == required_roots.len()
        && extracted_roots.len() == required_roots.len();
    render_ack.extracted_generation = if all_extracted {
        presentation_generation
    } else {
        0
    };
    render_ack.extracted_surface_count = if all_extracted {
        required_roots.len() as u32
    } else {
        0
    };
}

/// Copy the previous render submission acknowledgement into the simulation
/// world. This runs in extraction before this frame's UI nodes are built, so a
/// recorder start can only observe a completed prior presentation.
fn publish_runtime_ui_render_ack(
    mut main_world: ResMut<MainWorld>,
    render_ack: Res<RuntimeUiRenderAck>,
) {
    if let Some(mut state) = main_world.get_resource_mut::<RuntimeUiRenderState>() {
        state.extracted_generation = render_ack.submitted_generation;
        state.extracted_surface_count = render_ack.submitted_surface_count;
    }
}

/// Mark the UI presentation generation submitted once Bevy's render schedule
/// has completed its render set.
fn acknowledge_runtime_ui_render_submission(mut render_ack: ResMut<RuntimeUiRenderAck>) {
    render_ack.submitted_generation = render_ack.extracted_generation;
    render_ack.submitted_surface_count = render_ack.extracted_surface_count;
}

/// Install the cross-world presentation acknowledgement after Bevy has
/// extracted all authored UI nodes for the current render frame.
fn install_runtime_ui_render_readiness(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app.init_resource::<RuntimeUiRenderAck>();
    render_app.add_systems(
        ExtractSchedule,
        publish_runtime_ui_render_ack.before(bevy::ui_render::RenderUiSystems::ExtractCameraViews),
    );
    render_app.add_systems(
        ExtractSchedule,
        acknowledge_runtime_ui_render_extraction
            .after(bevy::ui_render::RenderUiSystems::ExtractDebug),
    );
    render_app.add_systems(
        Render,
        acknowledge_runtime_ui_render_submission.after(RenderSystems::Render),
    );
}

/// Load an authored surface stylesheet so that a CSS error fails the load and
/// becomes a surface diagnostic, rather than a partly applied style.
fn load_runtime_ui_stylesheet(
    server: &AssetServer,
    path: bevy::asset::AssetPath<'static>,
) -> Handle<StyleSheet> {
    server
        .load_builder()
        .with_settings(|settings: &mut bevy_flair::parser::CssStyleLoaderSetting| {
            settings.error_mode = bevy_flair::parser::CssStyleLoaderErrorMode::ReturnError;
        })
        .load(path)
}

fn spawn_runtime_ui_surface(
    commands: &mut Commands,
    definition: &RuntimeUiSurfaceDefinition,
    server: &AssetServer,
) {
    let admitted = (|| -> Result<_, String> {
        let template = server.load(
            lunco_assets_core::asset_path::load_asset_path(&definition.template, None, None, None)
                .map_err(|error| error.to_string())?,
        );
        let stylesheet = load_runtime_ui_stylesheet(
            server,
            lunco_assets_core::asset_path::load_asset_path(
                &definition.stylesheet,
                None,
                None,
                None,
            )
            .map_err(|error| error.to_string())?,
        );
        RuntimeUiSurface::from_definition(definition, template, stylesheet, Some(server))
    })();
    let surface = match admitted {
        Ok(surface) => surface,
        Err(error) => {
            lunco_core::trigger_runtime_error(commands, "ui-asset-address-invalid", error);
            return;
        }
    };
    let mut entity = commands.spawn((Node::default(), surface, Visibility::Hidden));
    if definition.draggable {
        entity.observe(emit_runtime_ui_surface_drag);
    }
    if definition.resizable {
        entity.observe(emit_runtime_ui_surface_resize);
    }
}

fn admit_runtime_ui_manifest(
    event: On<JsonAssetScopeChanged>,
    workspace: Option<Res<WorkspaceResource>>,
    mut state: ResMut<RuntimeUiManifestState>,
    mut settings: ResMut<lunco_workspace::settings_check::TwinSettingDeclarations>,
) {
    let scope = event.event();
    if let Some(id) = scope.twin_id {
        if !workspace.as_ref().is_some_and(|w| w.twin(id).is_some()) {
            return;
        }
    }
    let result = (|| -> Result<Option<RuntimeUiManifest>, String> {
        let Some(document) = scope.document(lunco_twin::DocumentRole::RuntimeUi) else {
            if scope.twin_id.is_none() {
                return Err(format!(
                    "{} declares no {} document",
                    lunco_twin::ENGINE_DOCUMENTS_FILENAME,
                    lunco_twin::DocumentRole::RuntimeUi
                ));
            }
            return Ok(None);
        };
        let text = document.checked_text()?;
        let mut manifest = parse_runtime_ui_manifest(&document.asset_uri, text)?;
        for surface in &mut manifest.surfaces {
            for path in [&mut surface.template, &mut surface.stylesheet] {
                if !path.contains("://") {
                    *path = format!("{}{path}", scope.asset_root_uri);
                }
            }
            for collection in &mut surface.collections {
                if !collection.template.contains("://") {
                    collection.template =
                        format!("{}{}", scope.asset_root_uri, collection.template);
                }
            }
            if let Some(workspace) = &mut surface.workspace {
                for page in &mut workspace.pages {
                    for path in [&mut page.template, &mut page.stylesheet] {
                        if !path.contains("://") {
                            *path = format!("{}{path}", scope.asset_root_uri);
                        }
                    }
                    for collection in &mut page.collections {
                        if !collection.template.contains("://") {
                            collection.template =
                                format!("{}{}", scope.asset_root_uri, collection.template);
                        }
                    }
                }
            }
        }
        Ok(Some(manifest))
    })();
    // The Twin settings check needs the keys this manifest names.
    match &result {
        Ok(manifest) => settings.declare(
            TWIN_SETTINGS_PROVIDER,
            scope.twin_id,
            manifest
                .as_ref()
                .map(manifest_setting_keys)
                .unwrap_or_default(),
            true,
        ),
        Err(_) => settings.declare(TWIN_SETTINGS_PROVIDER, scope.twin_id, Vec::new(), false),
    }
    state.scopes.insert(scope.twin_id, result);
    state.revision += 1;
    if scope.twin_id.is_none() {
        state.application_revision = state.revision;
    }
}

/// Provider name of the runtime UI in the Twin settings check.
const TWIN_SETTINGS_PROVIDER: &str = "runtime-ui";

/// The `[settings]` keys a manifest reads: surface and page switches are
/// booleans, a workspace page selection is text.
fn manifest_setting_keys(
    manifest: &RuntimeUiManifest,
) -> Vec<(String, lunco_twin::TwinSettingKind)> {
    use lunco_twin::TwinSettingKind::{Bool, Text};
    let mut keys = Vec::new();
    for surface in &manifest.surfaces {
        keys.extend(surface.setting.iter().map(|key| (key.clone(), Bool)));
        if let Some(workspace) = &surface.workspace {
            keys.extend(
                workspace
                    .selection_setting
                    .iter()
                    .map(|key| (key.clone(), Text)),
            );
            for page in &workspace.pages {
                keys.extend(page.setting.iter().map(|key| (key.clone(), Bool)));
            }
        }
    }
    keys.sort();
    keys.dedup();
    keys
}

fn retire_runtime_ui_manifest(event: On<TwinClosed>, mut state: ResMut<RuntimeUiManifestState>) {
    state.scopes.remove(&Some(event.twin));
    state.revision += 1;
    if state.selected == Some(event.twin) {
        state.hud_visibility_overrides.clear();
        state.manifest = None;
        state.applied = None;
    }
}

fn sync_runtime_ui_manifest(
    mut commands: Commands,
    workspace: Option<Res<WorkspaceResource>>,
    mut state: ResMut<RuntimeUiManifestState>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    server: Res<AssetServer>,
    mut functions: HtmlFunctions,
    mut surface_layouts: ResMut<RuntimeSurfaceLayouts>,
    mut faults: ResMut<lunco_core::PresentationFaults>,
    mut panels: ResMut<lunco_workbench_core::AuthoredPanels>,
) {
    let selected = workspace.as_ref().and_then(|w| w.active_twin);
    if state.applied == Some(state.revision)
        && state.selected == selected
        && state.applied_compiled_panels == panels.compiled_revision()
    {
        return;
    }
    let Some(application) = state.scopes.get(&None) else {
        return;
    };
    let application = application
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|manifest| {
            manifest
                .clone()
                .ok_or_else(|| "application UI manifest is missing".to_string())
        })
        .and_then(|manifest| {
            dock_panels::refuse_compiled_ids(&manifest, &panels)?;
            Ok(manifest)
        });
    let resolved = application
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|application| {
            let mut manifest = application.clone();
            if let Some(layer) = state.workspace_layer(selected)? {
                manifest.apply_workspace_layer(layer)?;
                dock_panels::refuse_compiled_ids(&manifest, &panels)?;
            }
            Ok(manifest)
        });
    let keep_application = state.applied_application == Some(state.application_revision);
    if state.selected != selected {
        state.hud_visibility_overrides.clear();
    }
    state.selected = selected;
    state.applied_compiled_panels = panels.compiled_revision();
    state.applied = Some(state.revision);
    state.applied_application = application
        .as_ref()
        .ok()
        .map(|_| state.application_revision);
    state.rebuild_pending = true;
    let mut retained = HashSet::new();
    for (entity, surface) in &roots {
        if keep_application && surface.owner == RuntimeUiSurfaceOwner::Application {
            retained.insert(surface.layout_id.as_str());
        } else {
            commands.entity(entity).try_despawn();
        }
    }
    let manifest = match resolved {
        Ok(manifest) => {
            state.error = None;
            manifest
        }
        Err(error) => {
            state.error = Some(error.clone());
            faults.raise(
                "runtime-ui-manifest-invalid",
                None,
                "active runtime UI manifest",
                &error,
            );
            lunco_core::trigger_runtime_error(&mut commands, "runtime-ui-manifest-invalid", error);
            let Ok(mut application) = application else {
                state.manifest = None;
                panels.publish(selected.map(TwinId::raw), Vec::new());
                return;
            };
            // A rejected workspace layer cannot retire independent app controls.
            application
                .surfaces
                .retain(|surface| surface.owner == RuntimeUiSurfaceOwner::Application);
            application
        }
    };
    // The dock waits for a Twin's own document before it restores tabs. A folder
    // opened without a Twin manifest declares no documents and has no scope.
    if selected.is_none_or(|twin| {
        state.scopes.contains_key(&Some(twin))
            || workspace
                .as_ref()
                .and_then(|w| w.twin(twin))
                .is_some_and(|twin| twin.manifest.is_none())
    }) {
        panels.publish(
            selected.map(TwinId::raw),
            dock_panels::declarations(&manifest),
        );
    }
    state.manifest = Some(manifest.clone());
    register_dynamic_action(&mut functions);
    let ids = manifest
        .surfaces
        .iter()
        .map(|surface| surface.id.clone())
        .collect::<HashSet<_>>();
    surface_layouts.retain_ids(&ids);
    let dismissible_ids: HashSet<_> = manifest
        .surfaces
        .iter()
        .filter(|surface| dismissible_hud(surface))
        .map(|surface| surface.id.as_str())
        .collect();
    state
        .hud_visibility_overrides
        .retain(|id, _| dismissible_ids.contains(id.as_str()));
    for surface in &manifest.surfaces {
        for action in &surface.actions {
            register_action(
                &mut functions,
                action.callback.clone(),
                action.action.clone(),
            );
        }
        if !retained.contains(surface.id.as_str()) {
            spawn_runtime_ui_surface(&mut commands, surface, &server);
        }
    }
}

/// Parse a declared `runtime_ui` document whose `kind` its record checked.
fn parse_runtime_ui_manifest(path: &str, source: &str) -> Result<RuntimeUiManifest, String> {
    let manifest = serde_json::from_str::<RuntimeUiManifest>(source)
        .map_err(|error| format!("{path}: invalid runtime UI manifest: {error}"))?;
    manifest
        .validate()
        .map_err(|error| format!("{path}: {error}"))?;
    let mut manifest = manifest;
    for surface in &mut manifest.surfaces {
        surface.source = path.to_owned();
    }
    Ok(manifest)
}

/// Attach HUI/Flair only to surfaces that can currently be shown. Runtime
/// manifests may describe many optional overlays, but hidden trees still incur
/// HUI compilation, CSS matching, and Bevy UI layout cost if they are mounted.
/// A hidden surface has no presentation root. When its exposure becomes
/// visible again, this system creates a fresh root from the authoritative
/// manifest before HUI builds it. This keeps HUI's private build state and all
/// template-owned presentation components within one lifecycle.
pub fn mount_runtime_ui_surfaces(
    theme: Option<Res<lunco_theme::Theme>>,
    mut commands: Commands,
    manifest_state: Res<RuntimeUiManifestState>,
    server: Res<AssetServer>,
    exposures: Res<EngineExposures>,
    layout: Option<Res<WorkbenchSnapshot>>,
    gates: Option<Res<RuntimeUiGates>>,
    surface_layouts: Res<RuntimeSurfaceLayouts>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    rects: Option<Res<PanelRects>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_scale: Option<Res<UiScale>>,
    mut roots: Query<(
        Entity,
        &mut RuntimeUiSurface,
        Option<&ComputedUiRenderTargetInfo>,
    )>,
) {
    if manifest_state.rebuild_pending {
        return;
    }
    let ui_scale = live_ui_scale(ui_scale.as_deref());

    let Some(manifest) = manifest_state.manifest() else {
        return;
    };
    let existing_ids: HashSet<String> = roots
        .iter()
        .map(|(_, surface, _)| surface.layout_id.clone())
        .collect();
    for definition in &manifest.surfaces {
        if existing_ids.contains(&definition.id)
            || !manifest_state.hud_enabled(
                &definition.id,
                definition.setting.as_deref(),
                definition.setting_default,
                workspace.as_deref(),
            )
        {
            continue;
        }
        let namespace = definition
            .workspace
            .as_ref()
            .and_then(|workspace_definition| {
                selected_workspace_page_definition(workspace_definition, workspace.as_deref())
            })
            .map(|page| page.namespace.as_str())
            .unwrap_or(definition.namespace.as_str());
        if !exposures
            .surfaces
            .get(namespace)
            .is_some_and(|exposure| exposure.visible)
        {
            continue;
        }
        spawn_runtime_ui_surface(&mut commands, definition, &server);
    }

    let window = windows.iter().next();
    for (entity, mut surface, target) in &mut roots {
        if surface.mounted {
            continue;
        }
        let Some(exposure) = exposures.surfaces.get(&surface.namespace) else {
            continue;
        };
        if !exposure.visible
            || !manifest_state.hud_enabled(
                &surface.layout_id,
                surface.setting.as_deref(),
                surface.setting_default,
                workspace.as_deref(),
            )
            || !runtime_ui_is_allowed(&surface, layout.as_deref(), gates.as_deref())
            || resolve_surface_placement(
                &surface,
                &surface_layouts,
                rects.as_deref(),
                target,
                window,
                ui_scale,
            )
            .is_none()
        {
            continue;
        }

        commands.entity(entity).try_insert((
            HtmlNode(surface.template.clone()),
            Styled::new(surface.stylesheet.clone()),
            themed_inline_style(theme.as_deref()),
        ));
        surface.mounted = true;
    }
}

fn runtime_ui_is_allowed(
    surface: &RuntimeUiSurface,
    layout: Option<&WorkbenchSnapshot>,
    gates: Option<&RuntimeUiGates>,
) -> bool {
    runtime_ui_visibility_allows(
        surface.visible_in_perspective.as_ref(),
        surface.gate.as_deref(),
        layout,
        gates,
    )
}

/// One authored visibility predicate for mounting, retained rendering and the
/// recording hook's candidate facts. Eligibility deliberately does not depend
/// on mounting or render acknowledgement: required visible surfaces must still
/// pass those later readiness fences before capture.
fn runtime_ui_visibility_allows(
    perspective: Option<&RuntimeUiPerspectiveFilter>,
    gate: Option<&str>,
    layout: Option<&WorkbenchSnapshot>,
    gates: Option<&RuntimeUiGates>,
) -> bool {
    let perspective_visible = perspective.is_none_or(|required| required.allows(layout));
    let gate_visible = gate.is_none_or(|gate| gates.is_some_and(|gates| gates.allows(gate)));
    perspective_visible && gate_visible
}

fn runtime_surface_available(
    surface: &RuntimeUiSurfaceDefinition,
    exposures: &EngineExposures,
    layout: Option<&WorkbenchSnapshot>,
    gates: Option<&RuntimeUiGates>,
    workspace: Option<&lunco_workspace::WorkspaceResource>,
) -> bool {
    let namespace = surface
        .workspace
        .as_ref()
        .and_then(|workspace_definition| {
            selected_workspace_page_definition(workspace_definition, workspace)
        })
        .map(|page| page.namespace.as_str())
        .unwrap_or(surface.namespace.as_str());
    exposures
        .surfaces
        .get(namespace)
        .is_some_and(|exposure| exposure.visible)
        && runtime_ui_visibility_allows(
            surface.visible_in_perspective.as_ref(),
            surface.gate.as_deref(),
            layout,
            gates,
        )
}

fn active_twin_setting_is_true(
    workspace: Option<&lunco_workspace::WorkspaceResource>,
    key: &str,
    default: bool,
) -> bool {
    let Some(workspace) = workspace else {
        return default;
    };
    let Some(twin_id) = workspace.active_twin else {
        return default;
    };
    match workspace
        .twin(twin_id)
        .and_then(|twin| twin.manifest.as_ref())
        .and_then(|manifest| manifest.setting(key))
    {
        Some(lunco_twin::TwinSettingValue::Bool(value)) => *value,
        Some(_) => false,
        None => default,
    }
}

fn active_twin_setting_value(
    workspace: Option<&lunco_workspace::WorkspaceResource>,
    key: &str,
) -> Option<bool> {
    let workspace = workspace?;
    let twin_id = workspace.active_twin?;
    match workspace
        .twin(twin_id)
        .and_then(|twin| twin.manifest.as_ref())
        .and_then(|manifest| manifest.setting(key))
    {
        Some(lunco_twin::TwinSettingValue::Bool(value)) => Some(*value),
        _ => None,
    }
}

fn active_twin_setting_text(workspace: Option<&WorkspaceResource>, key: &str) -> Option<String> {
    let workspace = workspace?;
    let twin_id = workspace.active_twin?;
    match workspace
        .twin(twin_id)
        .and_then(|twin| twin.manifest.as_ref())
        .and_then(|manifest| manifest.setting(key))
    {
        Some(lunco_twin::TwinSettingValue::Text(value)) => Some(value.clone()),
        _ => None,
    }
}

fn selected_workspace_page_id<'a>(
    page_ids: impl Iterator<Item = &'a str> + Clone,
    selection: Option<&str>,
    default_page: &'a str,
) -> String {
    let selected = selection
        .and_then(|selection| page_ids.clone().find(|page_id| *page_id == selection))
        .unwrap_or(default_page);
    selected.to_owned()
}

fn selected_workspace_page<'a>(
    workspace: &'a RuntimeUiWorkspace,
    twin: Option<&WorkspaceResource>,
) -> Option<&'a RuntimeUiWorkspacePage> {
    if let Some(setting) = &workspace.selection_setting {
        let selection = active_twin_setting_text(twin, setting);
        let page_id = selected_workspace_page_id(
            workspace.pages.iter().map(|page| page.id.as_str()),
            selection.as_deref(),
            &workspace.default_page,
        );
        return workspace.pages.iter().find(|page| page.id == page_id);
    }
    workspace
        .pages
        .iter()
        .find(|page| {
            page.setting
                .as_deref()
                .is_some_and(|setting| active_twin_setting_value(twin, setting) == Some(true))
        })
        .or_else(|| {
            workspace.pages.iter().find(|page| {
                page.setting.as_deref().is_some_and(|setting| {
                    active_twin_setting_value(twin, setting).is_none() && page.setting_default
                })
            })
        })
        .or_else(|| {
            workspace
                .pages
                .iter()
                .find(|page| page.id == workspace.default_page)
        })
}

fn selected_workspace_page_definition<'a>(
    workspace: &'a RuntimeUiWorkspaceDefinition,
    twin: Option<&WorkspaceResource>,
) -> Option<&'a RuntimeUiWorkspacePageDefinition> {
    if let Some(setting) = &workspace.selection_setting {
        let selection = active_twin_setting_text(twin, setting);
        let page_id = selected_workspace_page_id(
            workspace.pages.iter().map(|page| page.id.as_str()),
            selection.as_deref(),
            &workspace.default_page,
        );
        return workspace.pages.iter().find(|page| page.id == page_id);
    }
    workspace
        .pages
        .iter()
        .find(|page| {
            page.setting
                .as_deref()
                .is_some_and(|setting| active_twin_setting_value(twin, setting) == Some(true))
        })
        .or_else(|| {
            workspace.pages.iter().find(|page| {
                page.setting.as_deref().is_some_and(|setting| {
                    active_twin_setting_value(twin, setting).is_none() && page.setting_default
                })
            })
        })
        .or_else(|| {
            workspace
                .pages
                .iter()
                .find(|page| page.id == workspace.default_page)
        })
}

/// Resolve the Twin's authored route setting to one page before the retained
/// surface projects its current exposure. Rhai owns the meaning and exclusivity
/// of settings; this generic adapter only mounts the matching template.
fn sync_runtime_ui_workspace_selection(
    workspace: Option<Res<WorkspaceResource>>,
    mut roots: Query<&mut RuntimeUiSurface>,
) {
    for mut surface in &mut roots {
        let selected = surface.workspace.as_ref().and_then(|workspace_definition| {
            selected_workspace_page(workspace_definition, workspace.as_deref()).map(|page| {
                (
                    page.id.clone(),
                    page.namespace.clone(),
                    page.bindings.clone(),
                    page.collections.clone(),
                )
            })
        });
        let Some((page_id, namespace, bindings, collections)) = selected else {
            continue;
        };
        if surface.active_workspace_page.as_deref() == Some(page_id.as_str()) {
            continue;
        }
        surface.active_workspace_page = Some(page_id);
        surface.namespace = namespace;
        surface.bindings = bindings;
        surface.collections = collections;
        let base_collections = surface.base_collections.clone();
        surface.collections.extend(base_collections);
        surface.has_projected_exposure = false;
        surface.applied_revision = 0;
        surface.presentation_ready = false;
    }
}

/// Replace the selected page beneath the authored shell's stable HUI host.
/// The page entity owns the ordinary HUI template lifecycle; the draggable,
/// resizable root and its persisted layout identity remain unchanged.
fn mount_runtime_ui_workspace_page(
    theme: Option<Res<lunco_theme::Theme>>,
    mut commands: Commands,
    roots: Query<(Entity, &RuntimeUiSurface, &Visibility)>,
    ids: Query<(Entity, &UiId)>,
    parents: Query<&ChildOf>,
    page_roots: Query<(Entity, &RuntimeUiWorkspacePageRoot)>,
) {
    for (root, surface, visibility) in &roots {
        let Some(workspace) = surface.workspace.as_ref() else {
            continue;
        };
        let Some(page) = surface
            .active_workspace_page
            .as_deref()
            .and_then(|active| workspace.pages.iter().find(|page| page.id == active))
        else {
            continue;
        };
        let existing = page_roots
            .iter()
            .find(|(_, page_root)| page_root.owner == root);
        if existing
            .as_ref()
            .is_some_and(|(_, page_root)| page_root.page_id == page.id)
        {
            continue;
        }
        if let Some((entity, _)) = existing {
            commands
                .entity(entity)
                .despawn_related::<Children>()
                .try_despawn();
        }
        if !surface.mounted || !matches!(*visibility, Visibility::Visible) {
            continue;
        }
        let Some(host) = ids.iter().find_map(|(entity, id)| {
            (id.id() == &workspace.host
                && is_descendant_of_runtime_surface(entity, &HashSet::from([root]), &parents))
            .then_some(entity)
        }) else {
            continue;
        };
        commands.spawn((
            Node::default(),
            HtmlNode(page.template.clone()),
            Styled::new(page.stylesheet.clone()),
            themed_inline_style(theme.as_deref()),
            TemplateProperties::default(),
            RuntimeUiWorkspacePageRoot {
                owner: root,
                page_id: page.id.clone(),
                namespace: page.namespace.clone(),
                bindings: page.bindings.clone(),
                applied_revision: None,
            },
            ChildOf(host),
        ));
    }
}

/// Keep the selected tab indicator in Twin CSS while its action and navigation
/// policy remain authored in the page's HTML and Rhai.
fn sync_runtime_ui_workspace_tab_states(
    roots: Query<(Entity, &RuntimeUiSurface)>,
    mut nodes: Query<(Entity, &mut Tags), With<Node>>,
    parents: Query<&ChildOf>,
) {
    for (root, surface) in &roots {
        if surface.workspace.is_none() {
            continue;
        }
        let Some(active_page) = surface.active_workspace_page.as_deref() else {
            continue;
        };
        for (entity, mut tags) in &mut nodes {
            let belongs_to_workspace =
                runtime_ui_surface_ancestor(entity, &roots, &parents) == Some(root);
            if !belongs_to_workspace {
                continue;
            }
            let Some(tab_id) = tags.get("ui_tab_id").cloned() else {
                continue;
            };
            let current = tags.get("class").cloned().unwrap_or_default();
            let mut classes = current
                .split_whitespace()
                .filter(|class| *class != "is-active")
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if tab_id == active_page {
                classes.push("is-active".to_owned());
            }
            let next = classes.join(" ");
            if next != current {
                if next.is_empty() {
                    tags.remove("class");
                } else {
                    tags.insert("class".to_owned(), next);
                }
            }
        }
    }
}

/// Keep retained HTML surfaces on the presentation camera.
///
/// Windowed runs have a `PrimaryEguiContext` camera. Windowless recording does
/// not create a window or egui host, so the same authored surface is bound to
/// the active authored `SceneCamera` instead. This is what makes a runtime HUD
/// part of the captured render target rather than editor chrome.
fn bind_runtime_ui_to_camera(
    mut commands: Commands,
    viewport: Option<Res<SceneViewport>>,
    cameras: Query<
        (Entity, &Camera, Has<PrimaryEguiContext>, Has<SceneCamera>),
        Without<WorkbenchOverlayCamera>,
    >,
    mut overlay: Query<(Entity, &mut Camera), With<WorkbenchOverlayCamera>>,
    ui_picking_cameras: Query<(), With<UiPickingCamera>>,
    roots: Query<(
        Entity,
        &RuntimeUiSurface,
        &Visibility,
        Option<&UiTargetCamera>,
    )>,
) {
    // Windowed runtime UI is owned by the single egui host. Windowless
    // recording has no host and therefore uses the viewport's explicitly
    // resolved authored scene camera. Neither branch selects by ECS order.
    let mut egui_cameras = cameras
        .iter()
        .filter(|(_, _, is_egui, _)| *is_egui)
        .map(|(entity, _, _, _)| entity);
    let egui_camera = match (egui_cameras.next(), egui_cameras.next()) {
        (None, None) => None,
        (Some(camera), None) => Some(camera),
        (Some(_), Some(_)) => {
            error!("runtime UI binding refused: multiple PrimaryEguiContext cameras");
            return;
        }
        (None, Some(_)) => unreachable!("an iterator cannot yield a second item without a first"),
    };
    let camera = egui_camera.or_else(|| {
        let entity = viewport.as_deref()?.active_camera?;
        cameras
            .get(entity)
            .ok()
            .filter(|(_, camera, _, is_scene)| *is_scene && camera.is_active)
            .map(|(entity, _, _, _)| entity)
    });
    let Some(camera) = camera else {
        return;
    };
    if ui_picking_cameras.get(camera).is_err() {
        commands.entity(camera).insert(UiPickingCamera);
    }

    let overlay_active = egui_camera.is_some()
        && roots.iter().any(|(_, surface, visibility, _)| {
            surface.overlay && *visibility == Visibility::Visible
        });
    let overlay_camera = if let Ok((entity, mut overlay)) = overlay.single_mut() {
        if overlay.is_active != overlay_active {
            overlay.is_active = overlay_active;
        }
        egui_camera.map(|_| entity)
    } else if overlay_active {
        Some(
            commands
                .spawn((
                    Camera2d,
                    Camera {
                        order: lunco_workbench_core::presentation::RETAINED_OVERLAY_CAMERA_ORDER,
                        clear_color: bevy::camera::ClearColorConfig::None,
                        ..default()
                    },
                    bevy::camera::visibility::RenderLayers::none(),
                    UiPickingCamera,
                    WorkbenchOverlayCamera,
                    Name::new("WorkbenchOverlayCamera"),
                ))
                .id(),
        )
    } else {
        None
    };

    for (entity, surface, _, target) in &roots {
        let camera = if surface.overlay {
            overlay_camera.unwrap_or(camera)
        } else {
            camera
        };
        if target.is_none_or(|target| target.entity() != camera) {
            commands.entity(entity).try_insert(UiTargetCamera(camera));
        }
    }
}

/// Bridge HUI's stable IDs to Bevy names, which is the selector identity used
/// by Flair. This is shared by all runtime-authored templates.
fn attach_runtime_ui_names(
    mut commands: Commands,
    ids: Query<(Entity, &UiId), (With<Node>, Or<(Added<UiId>, Changed<UiId>)>)>,
) {
    for (entity, id) in &ids {
        commands
            .entity(entity)
            .try_insert(Name::new(id.id().clone()));
    }
}

/// HUI's inline-style cache is not the style authority for runtime surfaces;
/// Flair's stylesheet is. Remove only HUI style components below a runtime
/// surface, leaving unrelated HUI templates untouched.
fn hand_runtime_ui_styling_to_flair(
    mut commands: Commands,
    roots: Query<Entity, With<RuntimeUiSurface>>,
    nodes: Query<(Entity, &HtmlStyle), Or<(Added<HtmlStyle>, Changed<HtmlStyle>)>>,
    parents: Query<&ChildOf>,
) {
    for (entity, style) in &nodes {
        let mut current = entity;
        let mut belongs_to_runtime_surface = false;
        loop {
            if roots.get(current).is_ok() {
                belongs_to_runtime_surface = true;
                break;
            }
            let Ok(child_of) = parents.get(current) else {
                break;
            };
            current = child_of.parent();
        }

        if belongs_to_runtime_surface {
            if let Some(pickable) = style.computed.pickable {
                commands.entity(entity).try_insert(pickable);
            }
            commands
                .entity(entity)
                .insert(RuntimeUiTemplateStyle(style.clone()))
                .remove::<HtmlStyle>();
        }
    }
}

/// Apply only changed exposure snapshots to retained HUI properties and Flair
/// custom properties. Parsing, entity creation, and style writes therefore do
/// not run on idle render frames.
fn apply_runtime_ui_exposures(
    mut commands: Commands,
    exposures: Res<EngineExposures>,
    mut manifest_state: ResMut<RuntimeUiManifestState>,
    layout: Option<Res<WorkbenchSnapshot>>,
    gates: Option<Res<RuntimeUiGates>>,
    surface_layouts: Res<RuntimeSurfaceLayouts>,
    recording_contract: Option<Res<RuntimeUiRecordingContract>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    rects: Option<Res<PanelRects>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_scale: Option<Res<UiScale>>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
    mut roots: Query<(
        Entity,
        &mut RuntimeUiSurface,
        &mut Node,
        &mut Visibility,
        Option<&mut TemplateProperties>,
        Option<&InlineStyle>,
        Option<&ComputedUiRenderTargetInfo>,
    )>,
) {
    // Manifest replacement despawns the previous retained roots and queues new
    // ones. Bevy applies those commands after the schedule; skip this one
    // presentation pass so no system queues a style command for a root that is
    // already scheduled for despawn.
    if manifest_state.rebuild_pending {
        manifest_state.rebuild_pending = false;
        return;
    }

    let layout_changed = layout.as_ref().is_some_and(|layout| layout.is_changed());
    let gates_changed = gates.as_ref().is_some_and(|gates| gates.is_changed());
    let surface_layouts_changed = surface_layouts.is_changed();
    let workspace_changed = workspace
        .as_ref()
        .is_some_and(|workspace| workspace.is_changed());
    let theme_changed = theme.as_ref().is_some_and(|theme| theme.is_changed());
    let window = windows.iter().next();
    let ui_scale = live_ui_scale(ui_scale.as_deref());

    for (entity, mut surface, mut node, mut visibility, properties, existing_style, target) in
        &mut roots
    {
        let placement = resolve_surface_placement(
            &surface,
            &surface_layouts,
            rects.as_deref(),
            target,
            window,
            ui_scale,
        );
        let placement_changed = surface.applied_placement != placement;
        let exposure = exposures.surfaces.get(&surface.namespace);
        let visibility_state = lunco_workbench_core::HudVisibility {
            enabled: manifest_state.hud_enabled(
                &surface.layout_id,
                surface.setting.as_deref(),
                surface.setting_default,
                workspace.as_deref(),
            ),
            available: exposure.is_some_and(|exposure| exposure.visible)
                && runtime_ui_is_allowed(&surface, layout.as_deref(), gates.as_deref())
                && placement.is_some(),
        };
        let should_be_visible = visibility_state.visible();
        // Only recording surfaces need to wait for the cross-world render
        // acknowledgement. Ordinary runtime UI remains a live presentation
        // surface once its exposure, placement, and authored visibility rules
        // allow it. `presentation_ready` is intentionally maintained only for
        // the recording contract; applying it to every surface leaves normal
        // HUDs hidden forever because `report_runtime_ui_readiness` does not
        // arm non-recording surfaces.
        let capture_required = recording_contract
            .as_deref()
            .is_some_and(|contract| contract.required_namespaces.contains(&surface.namespace));
        let presentation_visible =
            should_be_visible && (!capture_required || surface.presentation_ready);
        // Scene teardown and HUI template rebuilds can reset the root's Bevy
        // visibility without changing the engine exposure revision. The
        // revision remains the property/style fast path, but visibility is a
        // presentation lifecycle invariant and must be repaired independently.
        let visibility_matches = if presentation_visible {
            matches!(*visibility, Visibility::Visible)
        } else {
            matches!(*visibility, Visibility::Hidden)
        };
        let visibility_changed = !visibility_matches;
        let has_retained_presentation =
            surface.mounted || properties.is_some() || existing_style.is_some();
        if !should_be_visible && has_retained_presentation {
            // HUI builds the template root on this entity itself and keeps
            // private build-state components on it. Despawn the complete
            // presentation root whenever any retained HUI state exists, not
            // only when our lifecycle flag says it is mounted. The latter can
            // be false after a scene teardown or a deferred HUI rebuild while
            // the root is still present; leaving that tree alive is how a
            // completed terrain overlay remained visible after its exposure
            // had become false.
            //
            // Visibility is changed in the main world before the deferred
            // despawn is applied. Render extraction runs after Update, so a
            // root that is already in the render world's previous frame
            // cannot leak one more visible frame while the command queue is
            // being flushed.
            *visibility = Visibility::Hidden;
            commands.entity(entity).try_despawn();
            continue;
        }
        if surface.applied_revision == exposures.revision
            && !layout_changed
            && !gates_changed
            && !surface_layouts_changed
            && !workspace_changed
            && !theme_changed
            && !placement_changed
            && !visibility_changed
        {
            continue;
        }

        if let Some(placement) = placement {
            if placement_changed {
                apply_placement(&mut node, placement.rect);
            }
        }
        // Writes below go through equality checks: a live HUD advances the
        // global exposure revision every frame, and an identical write would
        // still mark every surface and its visibility changed for downstream
        // change-driven consumers (visibility propagation, accessibility).
        if placement_changed {
            surface.applied_placement = placement;
        }

        let Some(exposure) = exposure else {
            visibility.set_if_neq(Visibility::Hidden);
            // `applied_revision` is this system's private projection cache key.
            surface.bypass_change_detection().applied_revision = exposures.revision;
            continue;
        };

        visibility.set_if_neq(if presentation_visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        });

        let Some(mut properties) = properties else {
            // The root is intentionally unmounted until its exposure becomes
            // visible. Do not advance the exposure revision before HUI has
            // supplied TemplateProperties, or the first mounted frame would
            // skip its initial projection.
            continue;
        };

        let mut properties_changed = false;
        let mut style = existing_style.as_deref().cloned().unwrap_or_default();
        let mut style_changed = false;
        let default_theme;
        let theme = if let Some(theme) = theme.as_deref() {
            theme
        } else {
            default_theme = lunco_theme::Theme::default();
            &default_theme
        };
        apply_runtime_theme(theme, &mut style, &mut style_changed);
        if surface.bindings.is_empty() {
            for (name, value) in &exposure.properties {
                if let Some(rendered) = value.scalar_render() {
                    apply_runtime_ui_property(
                        name,
                        rendered,
                        false,
                        &mut properties,
                        &mut style,
                        &mut properties_changed,
                        &mut style_changed,
                    );
                }
            }
        } else {
            for (target, binding) in &surface.bindings {
                let source = binding.source_key();
                let Some(value) = exposure.properties.get(source.as_ref()) else {
                    continue;
                };
                let dropped = |reason: String| RuntimeUiDiagnostic {
                    surface: surface.layout_id.clone(),
                    kind: RuntimeUiDiagnosticKind::ValueDropped,
                    file: surface.source.clone(),
                    subject: target.clone(),
                    reason,
                };
                let Some(source_value) = value.scalar_render() else {
                    diagnostics.report(dropped(format!(
                        "binding `{target}` reads `{source}`, a {}; bind a scalar value",
                        diagnostics::value_shape(value)
                    )));
                    continue;
                };
                let rendered = if binding.map.is_empty() {
                    source_value
                } else {
                    let Some(mapped) = binding.map.get(&source_value) else {
                        diagnostics.report(dropped(format!(
                            "binding `{target}` has no map entry for `{source_value}` from `{source}`"
                        )));
                        continue;
                    };
                    mapped.clone()
                };
                diagnostics.resolve(
                    &surface.layout_id,
                    RuntimeUiDiagnosticKind::ValueDropped,
                    target,
                );
                apply_runtime_ui_property(
                    target,
                    rendered,
                    binding.css,
                    &mut properties,
                    &mut style,
                    &mut properties_changed,
                    &mut style_changed,
                );
            }
        }

        if style_changed {
            commands.entity(entity).try_insert(style);
        }
        if properties_changed {
            commands.queue(move |world: &mut World| compile_runtime_ui_context(world, entity));
        }
        if !surface.has_projected_exposure {
            surface.has_projected_exposure = true;
        }
        surface.bypass_change_detection().applied_revision = exposures.revision;
    }
}

/// Reconcile every authored collection host against its Twin-scoped published
/// snapshot, with typed exposures as the fallback for non-form producers. This
/// is the only collection mechanic: it knows neither programs nor cameras,
/// and it never serializes rows through JSON. Rhai supplies ordered records
/// and semantic action strings; HUI supplies the row template.
fn reconcile_runtime_ui_collections(
    mut commands: Commands,
    exposures: Res<EngineExposures>,
    forms: Res<RuntimeUiForms>,
    workspace: Option<Res<WorkspaceResource>>,
    roots: Query<(Entity, &RuntimeUiSurface, &Visibility)>,
    ids: Query<(Entity, &UiId), With<Node>>,
    parents: Query<&ChildOf>,
    rows: Query<(Entity, &RuntimeUiCollectionRow)>,
    hosts: Query<(), With<RuntimeUiCollectionHost>>,
    initial_snapshots: Query<(), With<RuntimeUiCollectionInitialSnapshotApplied>>,
    mut properties: Query<&mut TemplateProperties>,
    styles: Query<&InlineStyle>,
    scrollbars: Query<(), With<bevy_ui_widgets::Scrollbar>>,
    host_children: Query<&Children>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
) {
    let collections_belong_to_active_twin = forms.owner_twin_id
        == workspace
            .as_deref()
            .and_then(|workspace| workspace.active_twin)
            .map(TwinId::raw);
    for (surface_entity, surface, visibility) in &roots {
        if !surface.mounted || !matches!(*visibility, Visibility::Visible) {
            continue;
        }
        let Some(exposure) = exposures.surfaces.get(&surface.namespace) else {
            continue;
        };
        for collection in &surface.collections {
            let Some(host) = ids.iter().find_map(|(entity, id)| {
                (id.id() == &collection.container
                    && is_descendant_of_runtime_surface(
                        entity,
                        &HashSet::from([surface_entity]),
                        &parents,
                    ))
                .then_some(entity)
            }) else {
                continue;
            };
            let host_was_reconciled = hosts.get(host).is_ok();
            if !host_was_reconciled {
                commands
                    .entity(host)
                    .insert((RuntimeUiCollectionHost, Pickable::default()));
            }

            if let Some(track_id) = &collection.scrollbar {
                if let Some(track) = ids.iter().find_map(|(entity, id)| {
                    (id.id() == track_id
                        && is_descendant_of_runtime_surface(
                            entity,
                            &HashSet::from([surface_entity]),
                            &parents,
                        ))
                    .then_some(entity)
                }) && scrollbars.get(track).is_err()
                {
                    let default_theme;
                    let theme = match theme.as_deref() {
                        Some(theme) => theme,
                        None => {
                            default_theme = lunco_theme::Theme::default();
                            &default_theme
                        }
                    };
                    let color = theme.tokens.accent;
                    commands.entity(track).try_insert((
                        bevy_ui_widgets::Scrollbar {
                            target: host,
                            orientation: bevy_ui_widgets::ControlOrientation::Vertical,
                            min_thumb_length: theme.spacing.titlebar_control_size.y,
                        },
                        Pickable::default(),
                    ));
                    commands.spawn((
                        RuntimeUiScrollbarThumb,
                        bevy_ui_widgets::ScrollbarThumb {
                            border_radius: BorderRadius::all(px(theme.rounding.button)),
                            ..default()
                        },
                        BackgroundColor(Color::srgba_u8(
                            color.r(),
                            color.g(),
                            color.b(),
                            color.a(),
                        )),
                        Pickable::default(),
                        ChildOf(track),
                    ));
                }
            }

            let cached_values = collections_belong_to_active_twin
                .then(|| {
                    forms
                        .published_data_sources
                        .get(&(surface.namespace.clone(), collection.source.clone()))
                        .map(Vec::as_slice)
                })
                .flatten();
            let exposed_values = match exposure.properties.get(&collection.source) {
                Some(lunco_exposure_core::ExposureValue::Array(values)) => Some(values.as_slice()),
                Some(value) => {
                    diagnostics.report(RuntimeUiDiagnostic {
                        surface: surface.layout_id.clone(),
                        kind: RuntimeUiDiagnosticKind::ValueDropped,
                        file: surface.source.clone(),
                        subject: format!("collection:{}", collection.source),
                        reason: format!(
                            "collection `{}` reads a {}, not a list of rows",
                            collection.source,
                            diagnostics::value_shape(value)
                        ),
                    });
                    None
                }
                None => None,
            };
            // Twin form policy can publish rows before the retained HUI surface
            // mounts. Keep that Twin-owned collection snapshot authoritative
            // across scene/exposure rebuilds so the first mount sees the same
            // rows as a later edit action.
            let has_snapshot = cached_values.is_some() || exposed_values.is_some();
            let values = cached_values.or(exposed_values).unwrap_or(&[]);
            let initial_snapshot_applied = initial_snapshots.get(host).is_ok();

            let mut existing = HashMap::new();
            for (entity, row) in &rows {
                if row.host == host {
                    existing.insert(row.key.clone(), entity);
                }
            }

            let mut ordered = Vec::with_capacity(values.len());
            let mut seen = HashSet::new();
            let mut added_row = false;
            let mut dropped = Vec::new();
            for value in values {
                if let ExposureValue::Map(fields) = value {
                    dropped.extend(
                        fields
                            .iter()
                            .filter(|(_, field)| field.scalar_render().is_none())
                            .map(|(name, field)| {
                                format!("`{name}` ({})", diagnostics::value_shape(field))
                            }),
                    );
                }
                let Some(fields) = collection_item_fields(value, &collection.key) else {
                    dropped.push(format!(
                        "a {} row without a non-empty `{}` key",
                        diagnostics::value_shape(value),
                        collection.key
                    ));
                    continue;
                };
                let Some(key) = fields
                    .iter()
                    .find(|(name, _)| name == &collection.key)
                    .map(|(_, value)| value.clone())
                else {
                    continue;
                };
                if !seen.insert(key.clone()) {
                    warn!(
                        surface = surface.namespace,
                        source = collection.source,
                        key,
                        "[runtime-ui] collection contains a duplicate key; skipped"
                    );
                    continue;
                }

                let entity = if let Some(entity) = existing.remove(&key) {
                    if let Ok(mut state) = properties.get_mut(entity) {
                        let previous = rows
                            .get(entity)
                            .ok()
                            .map(|(_, row)| row.property_names.clone())
                            .unwrap_or_default();
                        let mut changed = false;
                        for name in previous {
                            if !fields.iter().any(|(field, _)| field == &name) {
                                changed |= state.remove(&name).is_some();
                            }
                        }
                        for (name, value) in &fields {
                            if state.get(name).map(String::as_str) != Some(value.as_str()) {
                                state.set(name, value);
                                changed = true;
                            }
                        }
                        if changed {
                            commands.queue(move |world: &mut World| {
                                compile_runtime_ui_context(world, entity)
                            });
                        }
                    }
                    // Rewriting an identical row marks it changed every frame and
                    // reopens every change-driven UI consumer downstream.
                    let row = RuntimeUiCollectionRow {
                        host,
                        key: key.clone(),
                        property_names: fields.iter().map(|(name, _)| name.clone()).collect(),
                    };
                    if rows.get(entity).ok().map(|(_, current)| current) != Some(&row) {
                        commands.entity(entity).insert(row);
                    }
                    entity
                } else {
                    added_row = true;
                    let mut state = TemplateProperties::default();
                    for (name, value) in &fields {
                        state.set(name, value);
                    }
                    commands
                        .spawn((
                            Node::default(),
                            HtmlNode(collection.template.clone()),
                            state,
                            RuntimeUiCollectionRow {
                                host,
                                key: key.clone(),
                                property_names: fields
                                    .iter()
                                    .map(|(name, _)| name.clone())
                                    .collect(),
                            },
                        ))
                        .id()
                };
                let mut style = styles.get(entity).cloned().unwrap_or_default();
                let mut style_changed = false;
                for name in &collection.css {
                    let css_name = format!("--ui-{}", name.replace('_', "-"));
                    match fields.iter().find(|(field, _)| field == name) {
                        Some((_, value)) if !value.trim().is_empty() => {
                            if style.get(&css_name) != Some(value.as_str()) {
                                style.set(css_name, value.clone());
                                style_changed = true;
                            }
                        }
                        _ => {
                            if style.get(&css_name).is_some() {
                                style.remove(&css_name);
                                style_changed = true;
                            }
                        }
                    }
                }
                if style_changed {
                    commands.entity(entity).try_insert(style);
                }
                ordered.push(entity);
            }
            let subject = format!("collection:{}", collection.source);
            if dropped.is_empty() {
                diagnostics.resolve(
                    &surface.layout_id,
                    RuntimeUiDiagnosticKind::ValueDropped,
                    &subject,
                );
            } else {
                dropped.sort();
                dropped.dedup();
                diagnostics.report(RuntimeUiDiagnostic {
                    surface: surface.layout_id.clone(),
                    kind: RuntimeUiDiagnosticKind::ValueDropped,
                    file: surface.source.clone(),
                    subject,
                    reason: format!(
                        "collection `{}` rows dropped non-scalar values: {}",
                        collection.source,
                        dropped.join(", ")
                    ),
                });
            }

            if has_snapshot && !initial_snapshot_applied {
                commands
                    .entity(host)
                    .try_insert(RuntimeUiCollectionInitialSnapshotApplied);
            }

            if host_was_reconciled
                && initial_snapshot_applied
                && added_row
                && let Some(target) = ordered.last().copied()
            {
                commands
                    .entity(host)
                    .try_insert(RuntimeUiScrollIntoViewPending { target });
            }

            for (_, entity) in existing {
                commands
                    .entity(entity)
                    .despawn_related::<Children>()
                    .try_despawn();
            }
            // Replacing an unchanged child list still marks `Children` changed,
            // which reopens hierarchy validation, transform propagation and UI
            // layout for the whole tree on every frame.
            let current_children = host_children
                .get(host)
                .map(|children| &children[..])
                .unwrap_or(&[]);
            if current_children != ordered.as_slice() {
                commands.entity(host).replace_children(&ordered);
            }
        }
    }
}

fn bevy_color(color: egui::Color32) -> Color {
    Color::srgba_u8(color.r(), color.g(), color.b(), color.a())
}

/// Native thumb and caret styling follow the same theme as authored CSS.
fn sync_runtime_ui_theme_colors(
    theme: Option<Res<lunco_theme::Theme>>,
    mut thumbs: Query<&mut BackgroundColor, With<RuntimeUiScrollbarThumb>>,
    mut carets: Query<&mut bevy::text::TextCursorStyle, With<RuntimeUiTextInput>>,
) {
    let Some(theme) = theme else {
        return;
    };
    if !theme.is_changed() {
        return;
    }
    let color = bevy_color(theme.tokens.accent);
    for mut background in &mut thumbs {
        background.0 = color;
    }
    for mut caret in &mut carets {
        caret.color = color;
    }
}

pub fn collection_item_fields(
    value: &lunco_exposure_core::ExposureValue,
    key: &str,
) -> Option<Vec<(String, String)>> {
    let lunco_exposure_core::ExposureValue::Map(fields) = value else {
        return None;
    };
    let fields = fields
        .iter()
        .filter_map(|(name, value)| value.scalar_render().map(|value| (name.clone(), value)))
        .collect::<Vec<_>>();
    fields
        .iter()
        .any(|(name, value)| name == key && !value.is_empty())
        .then_some(fields)
}

/// The inline style a retained root mounts with: every theme variable its
/// stylesheets read.
fn themed_inline_style(theme: Option<&lunco_theme::Theme>) -> InlineStyle {
    let mut style = InlineStyle::default();
    let mut changed = false;
    let default_theme;
    let theme = match theme {
        Some(theme) => theme,
        None => {
            default_theme = lunco_theme::Theme::default();
            &default_theme
        }
    };
    apply_runtime_theme(theme, &mut style, &mut changed);
    style
}

fn apply_runtime_theme(theme: &lunco_theme::Theme, style: &mut InlineStyle, changed: &mut bool) {
    let tokens = &theme.tokens;
    let values = [
        ("--panel-background", css_color(tokens.overlay_backdrop)),
        ("--panel-border", css_color(tokens.overlay_border)),
        ("--panel-inner", css_color(tokens.surface_sunken)),
        ("--button-background", css_color(tokens.surface_raised)),
        ("--button-border", css_color(tokens.surface_raised_border)),
        ("--text-color", css_color(tokens.text)),
        ("--muted-color", css_color(tokens.text_subdued)),
        ("--accent-color", css_color(tokens.accent)),
        ("--active-text-color", css_color(tokens.surface_sunken)),
        ("--ok-color", css_color(tokens.success)),
        ("--caution-color", css_color(tokens.warning)),
        ("--warm-color", css_color(tokens.warning)),
        ("--danger-color", css_color(tokens.error)),
        ("--highlight-color", css_color(tokens.selection_fill)),
    ];
    let spacing = &theme.spacing;
    let rounding = &theme.rounding;
    let typography = &theme.typography;
    let sizes = [
        ("--space-item", spacing.item_spacing),
        ("--space-panel", spacing.window_padding),
        ("--button-padding-x", spacing.button_padding.x),
        ("--button-padding-y", spacing.button_padding.y),
        ("--radius-window", rounding.window),
        ("--radius-button", rounding.button),
        ("--radius-panel", rounding.panel),
        ("--font-display", typography.display),
        ("--font-title", typography.title),
        ("--font-section", typography.section),
        ("--font-body", typography.body),
        ("--font-button", typography.button),
        ("--font-label", typography.label),
        ("--font-tree", typography.tree),
        ("--font-caption", typography.caption),
        ("--font-dense", typography.dense_data),
        ("--font-dense-code", typography.dense_code),
        ("--font-code", typography.code),
    ]
    .map(|(name, size)| (name, format!("{size}px")));
    for (name, value) in values.into_iter().chain(sizes) {
        if style.get(name) != Some(value.as_str()) {
            style.set(name, value);
            *changed = true;
        }
    }
}

/// `rem` in every runtime stylesheet is the theme's body text size, so a
/// surface sized in `rem` follows the theme's type scale.
fn sync_runtime_rem_size(theme: Option<Res<lunco_theme::Theme>>, mut rem: ResMut<RemSize>) {
    let Some(theme) = theme.filter(|theme| theme.is_changed()) else {
        return;
    };
    let body = theme.typography.body;
    if !(body.is_finite() && body > 0.0) {
        warn!(
            "[runtime-ui] the theme's body text size {body} is not a positive size; rem keeps {}px",
            rem.0
        );
        return;
    }
    if rem.0 != body {
        rem.0 = body;
    }
}

fn css_color(color: egui::Color32) -> String {
    format!(
        "rgba({}, {}, {}, {:.3})",
        color.r(),
        color.g(),
        color.b(),
        f32::from(color.a()) / 255.0
    )
}

/// Apply the manifest rectangle after HUI has finished replacing the template
/// root's [`Node`] and Flair has applied authored CSS.
///
/// This is change-detected on the root node. It runs for the initial HUI build
/// (and for an actual resize/style rebuild), then goes dormant; there is no
/// per-frame geometry write. The manifest owns the outer rectangle and the
/// stylesheet owns the contents of that rectangle.
fn apply_runtime_ui_placement_after_style(
    rects: Option<Res<PanelRects>>,
    surface_layouts: Res<RuntimeSurfaceLayouts>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_scale: Option<Res<UiScale>>,
    mut roots: Query<
        (
            &mut RuntimeUiSurface,
            &mut Node,
            Option<&ComputedUiRenderTargetInfo>,
        ),
        Changed<Node>,
    >,
) {
    let window = windows.iter().next();
    let ui_scale = live_ui_scale(ui_scale.as_deref());
    for (mut surface, mut node, target) in &mut roots {
        let placement = resolve_surface_placement(
            &surface,
            &surface_layouts,
            rects.as_deref(),
            target,
            window,
            ui_scale,
        );
        if surface.applied_placement != placement {
            surface.applied_placement = placement;
        }
        let Some(placement) = placement else {
            continue;
        };
        let rect = placement.rect;
        if !placement_is_applied(&node, rect) {
            apply_placement(&mut node, rect);
        }
    }
}

fn apply_runtime_ui_property(
    name: &str,
    rendered: String,
    css: bool,
    properties: &mut TemplateProperties,
    style: &mut InlineStyle,
    properties_changed: &mut bool,
    style_changed: &mut bool,
) {
    // A capability is only projected when the authored template declares the
    // property. This prevents raw engine facts from becoming write-only UI
    // state and keeps the manifest the reader boundary.
    if properties.get(name).is_none() {
        return;
    }
    if properties.get(name).map(String::as_str) != Some(rendered.as_str()) {
        properties.set(name, &rendered);
        *properties_changed = true;
    }
    let css_name = format!("--ui-{}", name.replace('_', "-"));
    if !css || rendered.trim().is_empty() {
        // Text-only bindings stay outside Flair's token stream. Empty authored
        // CSS values also remove their override.
        // Keep the text property authoritative (an empty text value is valid),
        // but remove the inline CSS override so the authored stylesheet value
        // becomes effective again. This is an invariant at the presentation
        // boundary, not a replacement value or a producer-side fallback.
        if style.get(&css_name).is_some() {
            style.remove(&css_name);
            *style_changed = true;
        }
    } else if style.get(&css_name) != Some(rendered.as_str()) {
        style.set(css_name, rendered);
        *style_changed = true;
    }
}

/// Project the active Twin page's typed exposure into its own HUI template
/// scope. The shell surface keeps geometry and input ownership; each composed
/// page still declares its own properties and bindings in Twin assets.
fn apply_runtime_ui_workspace_page_exposures(
    mut commands: Commands,
    exposures: Res<EngineExposures>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut pages: Query<(
        Entity,
        &mut RuntimeUiWorkspacePageRoot,
        Option<&mut TemplateProperties>,
        Option<&mut InlineStyle>,
    )>,
) {
    for (entity, mut page, properties, existing_style) in &mut pages {
        let theme_changed = theme.as_ref().is_some_and(|theme| theme.is_changed());
        if page.applied_revision == Some(exposures.revision) && !theme_changed {
            continue;
        }
        let Some(exposure) = exposures.surfaces.get(&page.namespace) else {
            continue;
        };
        let Some(mut properties) = properties else {
            continue;
        };
        let mut style = existing_style.as_deref().cloned().unwrap_or_default();
        let mut properties_changed = false;
        let mut style_changed = false;
        let default_theme;
        let theme = if let Some(theme) = theme.as_deref() {
            theme
        } else {
            default_theme = lunco_theme::Theme::default();
            &default_theme
        };
        apply_runtime_theme(theme, &mut style, &mut style_changed);
        if page.bindings.is_empty() {
            for (name, value) in &exposure.properties {
                if let Some(rendered) = value.scalar_render() {
                    apply_runtime_ui_property(
                        name,
                        rendered,
                        false,
                        &mut properties,
                        &mut style,
                        &mut properties_changed,
                        &mut style_changed,
                    );
                }
            }
        } else {
            for (target, binding) in &page.bindings {
                let Some(value) = exposure.properties.get(binding.source_key().as_ref()) else {
                    continue;
                };
                let Some(source_value) = value.scalar_render() else {
                    continue;
                };
                let rendered = if binding.map.is_empty() {
                    source_value
                } else {
                    let Some(mapped) = binding.map.get(&source_value) else {
                        continue;
                    };
                    mapped.clone()
                };
                apply_runtime_ui_property(
                    target,
                    rendered,
                    binding.css,
                    &mut properties,
                    &mut style,
                    &mut properties_changed,
                    &mut style_changed,
                );
            }
        }
        if style_changed {
            commands.entity(entity).try_insert(style);
        }
        if properties_changed {
            commands.queue(move |world: &mut World| compile_runtime_ui_context(world, entity));
        }
        page.applied_revision = Some(exposures.revision);
    }
}

/// Apply pointer-driven movement and resizing to authored window surfaces.
///
/// Picking events bubble from any HUI child to the surface root, so templates
/// remain data-only. The persisted position is logical, clamped to the live
/// target, and written through Workbench's per-Twin workspace state. A
/// primary-button double click removes the override and restores the authored
/// anchor/default.
fn apply_runtime_ui_surface_interactions(
    mut drags: MessageReader<RuntimeUiSurfaceDragged>,
    mut resizes: MessageReader<RuntimeUiSurfaceResized>,
    mut resets: MessageReader<RuntimeUiSurfaceReset>,
    mut layouts: ResMut<RuntimeSurfaceLayouts>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_scale: Option<Res<UiScale>>,
    mut roots: Query<(
        &mut RuntimeUiSurface,
        &mut Node,
        Option<&ComputedUiRenderTargetInfo>,
    )>,
) {
    let window = windows.iter().next();
    let ui_scale = live_ui_scale(ui_scale.as_deref());
    for drag in drags.read() {
        let Ok((mut surface, mut node, target)) = roots.get_mut(drag.entity) else {
            continue;
        };
        if !surface.draggable {
            continue;
        }
        let Some(current) = surface.applied_placement else {
            continue;
        };
        let Some((_, target_size)) = logical_target_dimensions(target, window, ui_scale) else {
            continue;
        };
        let rect = resolve_dragged_surface_rect(
            current.rect,
            pointer_delta_in_ui_points(drag.delta, ui_scale),
            target_size,
        );
        layouts.set(
            surface.layout_id.clone(),
            RuntimeSurfaceLayout {
                left: rect.min.x,
                top: rect.min.y,
                size: surface.resizable.then_some([rect.width(), rect.height()]),
            },
        );
        apply_placement(&mut node, rect);
        surface.applied_placement = Some(ResolvedRuntimeUiPlacement { rect });
    }

    for resize in resizes.read() {
        let Ok((mut surface, mut node, target)) = roots.get_mut(resize.entity) else {
            continue;
        };
        if !surface.resizable {
            continue;
        }
        let Some(current) = surface.applied_placement else {
            continue;
        };
        let Some((_, target_size)) = logical_target_dimensions(target, window, ui_scale) else {
            continue;
        };
        let rect = resolve_resized_surface_rect(
            current.rect,
            pointer_delta_in_ui_points(resize.delta, ui_scale),
            surface.resize_min_size,
            target_size,
        );
        layouts.set(
            surface.layout_id.clone(),
            RuntimeSurfaceLayout {
                left: rect.min.x,
                top: rect.min.y,
                size: Some([rect.width(), rect.height()]),
            },
        );
        apply_placement(&mut node, rect);
        surface.applied_placement = Some(ResolvedRuntimeUiPlacement { rect });
    }

    for reset in resets.read() {
        let Ok((mut surface, mut node, target)) = roots.get_mut(reset.entity) else {
            continue;
        };
        if !surface.draggable && !surface.resizable {
            continue;
        }
        layouts.reset(&surface.layout_id);
        let Some(placement) =
            resolve_surface_placement(&surface, &layouts, None, target, window, ui_scale)
        else {
            continue;
        };
        apply_placement(&mut node, placement.rect);
        surface.applied_placement = Some(placement);
    }
}

/// Mirror the workbench's interface scale into Bevy's `UiScale`, so CSS
/// pixels, manifest geometry, text and borders scale with the egui chrome.
/// Hosts without the workbench (offscreen recording) keep the system scale.
fn sync_ui_scale_from_interface_scale(
    interface: Option<Res<lunco_workbench_core::presentation::InterfaceScale>>,
    ui_scale: Option<ResMut<UiScale>>,
) {
    let (Some(interface), Some(mut ui_scale)) = (interface, ui_scale) else {
        return;
    };
    let wanted = live_ui_scale(Some(&UiScale(interface.0)));
    if ui_scale.0 != wanted {
        ui_scale.0 = wanted;
    }
}

/// The live `UiScale`, or the system scale when the host has no Bevy UI
/// scale resource. Invalid values never reach layout arithmetic.
fn live_ui_scale(scale: Option<&UiScale>) -> f32 {
    scale
        .map(|scale| scale.0)
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .unwrap_or(1.0)
}

/// Bevy's pointer events report `Drag::delta` in logical *window* pixels
/// (physical pixels / window scale factor). Retained-UI points additionally
/// include `UiScale`, so divide by it once — and only by it: the window scale
/// factor is already removed, and dividing by the full target scale would
/// apply the DPI conversion twice.
fn pointer_delta_in_ui_points(delta: Vec2, ui_scale: f32) -> Vec2 {
    delta / ui_scale
}

/// Convert a retained-UI rectangle (see [`runtime_ui_input_rect`]) to logical
/// *window* points — the space of an egui context that has no interface zoom,
/// such as the scene-label overlay.
pub fn runtime_ui_rect_in_window_points(rect: egui::Rect, ui_scale: &UiScale) -> egui::Rect {
    let scale = live_ui_scale(Some(ui_scale));
    egui::Rect::from_min_max(
        (rect.min.to_vec2() * scale).to_pos2(),
        (rect.max.to_vec2() * scale).to_pos2(),
    )
}

/// Resolve one pointer drag in the surface's logical coordinate space.
///
/// `delta` is already in retained-UI points (see
/// [`pointer_delta_in_ui_points`]), the space of the authored placement.
fn resolve_dragged_surface_rect(current: egui::Rect, delta: Vec2, target_size: Vec2) -> egui::Rect {
    let size = Vec2::new(current.width(), current.height()).min(target_size);
    let max_origin = (target_size - size).max(Vec2::ZERO);
    let current_origin = Vec2::new(current.min.x, current.min.y);
    let origin = (current_origin + delta).clamp(Vec2::ZERO, max_origin);
    egui::Rect::from_min_size(egui::pos2(origin.x, origin.y), egui::vec2(size.x, size.y))
}

/// Resize from the authored bottom-right grip while keeping the top-left
/// corner stable. Both the minimum and live-target bounds are applied on every
/// pointer delta, so an overshoot cannot strand part of the surface offscreen.
fn resolve_resized_surface_rect(
    current: egui::Rect,
    delta: Vec2,
    minimum_size: Vec2,
    target_size: Vec2,
) -> egui::Rect {
    let target_size = target_size.max(Vec2::ZERO);
    let minimum_size = minimum_size.max(Vec2::ONE).min(target_size);
    let origin = Vec2::new(current.min.x, current.min.y)
        .clamp(Vec2::ZERO, (target_size - minimum_size).max(Vec2::ZERO));
    let maximum_size = (target_size - origin).max(Vec2::ZERO);
    let current_size = Vec2::new(current.width(), current.height());
    let size = (current_size + delta).max(minimum_size).min(maximum_size);
    egui::Rect::from_min_size(egui::pos2(origin.x, origin.y), egui::vec2(size.x, size.y))
}

fn runtime_ui_surface_ancestor(
    hit: Entity,
    roots: &Query<(Entity, &RuntimeUiSurface)>,
    parents: &Query<&ChildOf>,
) -> Option<Entity> {
    let mut current = hit;
    for _ in 0..64 {
        if roots.get(current).is_ok() {
            return Some(current);
        }
        current = parents.get(current).ok()?.parent();
    }
    None
}

/// HUI supplies callback names; the runtime owns event-driven press delivery.
/// A press and release in the same frame must still invoke the callback once.
#[derive(Component)]
struct RuntimeUiPressCallbacks(Vec<String>);

fn dispatch_runtime_ui_press(
    mut press: On<bevy::picking::events::PointerPress>,
    callbacks: Query<(), With<RuntimeUiPressCallbacks>>,
    mut commands: Commands,
) {
    if press.button != PointerButton::Primary || !callbacks.contains(press.entity) {
        return;
    }
    press.propagate(false);
    commands.trigger(accessibility::ActivateControl(press.entity));
}

/// Add the visible interactive runtime controls to the existing workbench
/// scene/chrome gate. This is intentionally a bridge into `ScenePickGate`, not
/// a second hit-test implementation: egui dock cards and runtime UI controls
/// are resolved by the same press latch and pointer ownership state machine.
/// Native controls block the scene without asking egui's capture backend to
/// intercept the Bevy UI hit that must deliver their press.
///
/// The surface root is a layout container, not an input target. In particular,
/// a `viewport` surface is intentionally full-window, so registering its
/// placement rectangle would make the complete 3D scene non-interactive. HUI's
/// explicit `OnUiPress` marker is the input contract; Bevy's computed node
/// geometry supplies the actual child hit rectangle. These controls also
/// receive `Pickable` so Bevy's marker-filtered UI backend can ignore layout
/// nodes that do not own pointer input.
fn register_runtime_ui_input_regions(
    mut commands: Commands,
    roots: Query<(Entity, &RuntimeUiSurface, &Visibility)>,
    controls: Query<(
        Entity,
        &ComputedNode,
        &UiGlobalTransform,
        Option<&InheritedVisibility>,
        Option<&OnUiPress>,
        Has<RuntimeUiPressCallbacks>,
        Option<&Pickable>,
        Has<bevy_ui_widgets::ScrollArea>,
        Has<bevy_ui_widgets::Scrollbar>,
        Has<RuntimeUiScrollbarThumb>,
    )>,
    parents: Query<&ChildOf>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut gate: ResMut<ScenePickGate>,
    ui_scale: Option<Res<UiScale>>,
) {
    let interactive_roots: HashSet<Entity> = roots
        .iter()
        .filter_map(|(entity, surface, visibility)| {
            (surface.interactive && matches!(*visibility, Visibility::Visible)).then_some(entity)
        })
        .collect();
    let surface_gesture_roots: HashSet<Entity> = roots
        .iter()
        .filter_map(|(entity, surface, visibility)| {
            ((surface.draggable || surface.resizable) && matches!(*visibility, Visibility::Visible))
                .then_some(entity)
        })
        .collect();
    let overlay_roots: HashSet<Entity> = roots
        .iter()
        .filter_map(|(entity, surface, visibility)| {
            (surface.overlay && surface.interactive && *visibility == Visibility::Visible)
                .then_some(entity)
        })
        .collect();

    if interactive_roots.is_empty() && surface_gesture_roots.is_empty() {
        return;
    }

    if let Some(window) = windows.iter().next() {
        // The pick gate measures in the primary egui context's points, which
        // include the interface scale exactly as retained-UI points do.
        let ui_scale = live_ui_scale(ui_scale.as_deref());
        let size = Vec2::new(window.width(), window.height()) / ui_scale;
        for (entity, surface, visibility) in &roots {
            if !surface.modal || *visibility != Visibility::Visible {
                continue;
            }
            let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(size.x, size.y));
            if surface.overlay {
                gate.record_overlay_region(entity, rect);
            } else {
                gate.record_chrome_panel(rect, rect);
            }
        }
    }

    for (
        entity,
        node,
        transform,
        inherited_visibility,
        press,
        callbacks,
        pickable,
        scroll_area,
        scrollbar,
        thumb,
    ) in &controls
    {
        if !inherited_visibility.is_some_and(|visibility| visibility.get()) {
            continue;
        }

        let explicit_control = (press.is_some()
            || callbacks
            || scroll_area
            || scrollbar
            || thumb
            || pickable.is_some_and(|pickable| pickable.should_block_lower))
            && is_descendant_of_runtime_surface(entity, &interactive_roots, &parents);
        if explicit_control && let Some(press) = press {
            // Transfer callback ownership, so HUI's state-sampling callback
            // cannot dispatch a second invocation for a held press.
            commands
                .entity(entity)
                .try_insert(RuntimeUiPressCallbacks(press.0.clone()))
                .try_remove::<OnUiPress>();
        }
        let surface_gesture_content =
            is_descendant_of_runtime_surface(entity, &surface_gesture_roots, &parents);
        if (explicit_control || surface_gesture_content) && pickable.is_none() {
            // Scene teardown may retire the surface before this queue applies.
            commands.entity(entity).try_insert(Pickable::default());
        }

        if !explicit_control {
            continue;
        }
        if let Some(rect) = runtime_ui_input_rect(node, transform) {
            if is_descendant_of_runtime_surface(entity, &overlay_roots, &parents) {
                gate.record_overlay_region(entity, rect);
            } else {
                gate.record_native_ui_region(rect);
            }
        }
    }
}

/// Route Escape through the same authored semantic action path as a button.
/// The runtime owns only the key-to-dismiss primitive; Rhai owns the resulting
/// lifecycle decision.
fn dismiss_runtime_ui(
    keys: Res<ButtonInput<KeyCode>>,
    roots: Query<(Entity, &RuntimeUiSurface, &Visibility)>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    scene: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    exposures: Res<EngineExposures>,
    mut commands: Commands,
) {
    if !keys.just_pressed(KeyCode::Escape) {
        return;
    }
    let Some((source, surface, _)) = roots.iter().find(|(_, surface, visibility)| {
        surface.dismiss_action.is_some() && matches!(*visibility, Visibility::Visible)
    }) else {
        return;
    };
    let Some(action) = surface.dismiss_action.clone() else {
        return;
    };
    let scope = surface.action_scope(workspace.as_deref(), scene.as_deref(), Some(&exposures));
    commands.trigger(RuntimeUiAction {
        scope,
        action,
        source,
        parameters: HookValue::Map(Vec::new()),
    });
}

fn is_descendant_of_runtime_surface(
    entity: Entity,
    roots: &HashSet<Entity>,
    parents: &Query<&ChildOf>,
) -> bool {
    let mut current = entity;
    loop {
        if roots.contains(&current) {
            return true;
        }
        let Ok(child_of) = parents.get(current) else {
            return false;
        };
        current = child_of.parent();
    }
}

/// Computed node bounds in retained-UI logical points, shared by input and
/// scene-label occlusion so DPI and retained layout use the same geometry.
///
/// A point is `window scale factor × UiScale` physical pixels — the same unit
/// as the primary egui context, whose zoom is the interface scale. Convert
/// with [`runtime_ui_rect_in_window_points`] for a context without that zoom.
pub fn runtime_ui_input_rect(
    node: &ComputedNode,
    transform: &UiGlobalTransform,
) -> Option<egui::Rect> {
    if node.is_empty() || !node.inverse_scale_factor.is_finite() || node.inverse_scale_factor <= 0.0
    {
        return None;
    }

    let local = node.border_box();
    let corners = [
        local.min,
        Vec2::new(local.max.x, local.min.y),
        local.max,
        Vec2::new(local.min.x, local.max.y),
    ];
    let mut min = Vec2::splat(f32::INFINITY);
    let mut max = Vec2::splat(f32::NEG_INFINITY);
    for corner in corners {
        let point = transform.affine().transform_point2(corner) * node.inverse_scale_factor;
        if !point.is_finite() {
            return None;
        }
        min = min.min(point);
        max = max.max(point);
    }
    (max.x > min.x && max.y > min.y)
        .then(|| egui::Rect::from_min_max(egui::pos2(min.x, min.y), egui::pos2(max.x, max.y)))
}

/// Convert the workbench's physical viewport measurement at the existing
/// logical UI boundary. A scene-only perspective has no explicit dock leaf.
fn runtime_window_region(
    region: RuntimeUiWindowRegion,
    rects: Option<&PanelRects>,
    scale: f32,
    window_size: Vec2,
) -> (Vec2, Vec2) {
    if region == RuntimeUiWindowRegion::SceneViewport
        && let Some(panel) =
            rects.and_then(|rects| rects.get(lunco_workbench_core::viewport::VIEWPORT_PANEL_ID))
    {
        let origin =
            (panel.origin.as_vec2() / scale).min((window_size - Vec2::ONE).max(Vec2::ZERO));
        let size = (panel.size.as_vec2() / scale)
            .min(window_size - origin)
            .max(Vec2::ONE);
        return (origin, size);
    }
    (Vec2::ZERO, window_size)
}

fn resolve_surface_placement(
    surface: &RuntimeUiSurface,
    layouts: &RuntimeSurfaceLayouts,
    rects: Option<&PanelRects>,
    target: Option<&ComputedUiRenderTargetInfo>,
    window: Option<&Window>,
    ui_scale: f32,
) -> Option<ResolvedRuntimeUiPlacement> {
    let placement = resolve_placement(&surface.placement, rects, target, window, ui_scale)?;
    let Some(layout) = layouts.get(&surface.layout_id) else {
        return Some(placement);
    };
    if !surface.draggable && !surface.resizable {
        return Some(placement);
    }
    let (scale, window_size) = logical_target_dimensions(target, window, ui_scale)?;
    let region = match &surface.placement {
        RuntimeUiPlacement::Window { region, .. } => *region,
        _ => RuntimeUiWindowRegion::Application,
    };
    let (target_origin, target_size) = runtime_window_region(region, rects, scale, window_size);
    let authored_size = Vec2::new(placement.rect.width(), placement.rect.height());
    let mut size = if surface.resizable {
        layout
            .size
            .map(Vec2::from_array)
            .unwrap_or(authored_size)
            .min(target_size)
            .max(surface.resize_min_size.min(target_size))
    } else {
        authored_size.min(target_size)
    };
    size = size.min(target_size);
    let max_origin = target_origin + (target_size - size).max(Vec2::ZERO);
    let origin = Vec2::new(layout.left, layout.top).clamp(target_origin, max_origin);
    Some(ResolvedRuntimeUiPlacement {
        rect: egui::Rect::from_min_size(egui::pos2(origin.x, origin.y), egui::vec2(size.x, size.y)),
    })
}

/// The live target in retained-UI logical points, with its physical pixels
/// per point.
///
/// A point is `window scale factor × UiScale` physical pixels: Bevy already
/// folds `UiScale` into `ComputedUiRenderTargetInfo::scale_factor`, and the
/// window fallback applies the same `ui_scale` so both sources agree. The
/// interface scale therefore enlarges CSS pixels and manifest geometry alike
/// while every placement stays clamped to the real window.
fn logical_target_dimensions(
    target: Option<&ComputedUiRenderTargetInfo>,
    window: Option<&Window>,
    ui_scale: f32,
) -> Option<(f32, Vec2)> {
    // The UI target component is propagated before the camera has a live
    // viewport on the first frame, so its default is a valid-looking 1.0 scale
    // paired with a 0x0 physical size. Do not let that placeholder shadow the
    // already-valid window dimensions.
    let target_dimensions = target.and_then(|target| {
        let scale = target.scale_factor();
        let physical_size = target.physical_size();
        (scale.is_finite() && scale > 0.0 && physical_size.x > 0 && physical_size.y > 0)
            .then_some((scale, physical_size))
    });
    let (scale, physical_size) = target_dimensions.or_else(|| {
        window.map(|window| (window.scale_factor() * ui_scale, window.physical_size()))
    })?;
    if !scale.is_finite() || scale <= 0.0 || physical_size.x == 0 || physical_size.y == 0 {
        return None;
    }
    Some((scale, physical_size.as_vec2() / scale))
}

fn resolve_placement(
    placement: &RuntimeUiPlacement,
    rects: Option<&PanelRects>,
    target: Option<&ComputedUiRenderTargetInfo>,
    window: Option<&Window>,
    ui_scale: f32,
) -> Option<ResolvedRuntimeUiPlacement> {
    let (scale, window_size) = logical_target_dimensions(target, window, ui_scale)?;
    let egui_vec2 = |value: Vec2| egui::vec2(value.x, value.y);
    let egui_pos2 = |value: Vec2| egui::pos2(value.x, value.y);

    match placement {
        RuntimeUiPlacement::Viewport => Some(ResolvedRuntimeUiPlacement {
            rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui_vec2(window_size)),
        }),
        RuntimeUiPlacement::DockPanel { panel, inset } => {
            let physical = rects?.get(*panel)?;
            let inset = inset.max(0.0);
            let origin = physical.origin.as_vec2() / scale + Vec2::splat(inset);
            let size = (physical.size.as_vec2() / scale - Vec2::splat(inset * 2.0)).max(Vec2::ONE);
            Some(ResolvedRuntimeUiPlacement {
                rect: egui::Rect::from_min_size(egui_pos2(origin), egui_vec2(size)),
            })
        }
        RuntimeUiPlacement::Window {
            anchor,
            region,
            offset,
            width,
            height,
        } => {
            // A manifest window is a preferred logical size, not permission to
            // escape the render target. Shrink it to the live target and clamp
            // its anchored origin so every authored control remains reachable
            // after a resize, on a small display, or under a larger DPI scale.
            let (region_origin, region_size) =
                runtime_window_region(*region, rects, scale, window_size);
            let size = Vec2::new(width.max(1.0), height.max(1.0)).min(region_size);
            let base = match anchor {
                RuntimeUiWindowAnchor::TopLeft => Vec2::ZERO,
                RuntimeUiWindowAnchor::TopCenter => Vec2::new((region_size.x - size.x) * 0.5, 0.0),
                RuntimeUiWindowAnchor::TopRight => Vec2::new(region_size.x - size.x, 0.0),
                RuntimeUiWindowAnchor::BottomLeft => Vec2::new(0.0, region_size.y - size.y),
                RuntimeUiWindowAnchor::BottomCenter => {
                    Vec2::new((region_size.x - size.x) * 0.5, region_size.y - size.y)
                }
                RuntimeUiWindowAnchor::BottomRight => {
                    Vec2::new(region_size.x - size.x, region_size.y - size.y)
                }
            };
            let max_origin = (region_size - size).max(Vec2::ZERO);
            let origin = region_origin + (base + *offset).clamp(Vec2::ZERO, max_origin);
            Some(ResolvedRuntimeUiPlacement {
                rect: egui::Rect::from_min_size(egui_pos2(origin), egui_vec2(size)),
            })
        }
    }
}

/// A placement in retained-UI points as whole physical pixels, rounded
/// outward so a screenshot crop never cuts the surface's edge.
fn placement_physical_rect(rect: egui::Rect, scale: f32) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2((rect.min.x * scale).floor(), (rect.min.y * scale).floor()),
        egui::pos2((rect.max.x * scale).ceil(), (rect.max.y * scale).ceil()),
    )
}

fn apply_placement(node: &mut Node, rect: egui::Rect) {
    let width = rect.width();
    let height = rect.height();
    node.position_type = PositionType::Absolute;
    node.left = Val::Px(rect.min.x);
    node.top = Val::Px(rect.min.y);
    node.width = Val::Px(width);
    node.height = Val::Px(height);
    // HUI and Flair can replace the root node's ideal size while building a
    // template. The manifest rectangle is the outer-surface contract, so its
    // bounds must also override the root's intrinsic min-content size. Clip at
    // this boundary; child controls remain responsible for fitting their
    // authored profile inside the surface.
    node.min_width = Val::Px(width);
    node.max_width = Val::Px(width);
    node.min_height = Val::Px(height);
    node.max_height = Val::Px(height);
    node.overflow = Overflow::hidden();
}

fn placement_is_applied(node: &Node, rect: egui::Rect) -> bool {
    let width = Val::Px(rect.width());
    let height = Val::Px(rect.height());
    node.position_type == PositionType::Absolute
        && node.left == Val::Px(rect.min.x)
        && node.top == Val::Px(rect.min.y)
        && node.width == width
        && node.height == height
        && node.min_width == width
        && node.max_width == width
        && node.min_height == height
        && node.max_height == height
        && node.overflow == Overflow::hidden()
}

lunco_core::register_commands!(
    on_set_runtime_ui_form_values,
    on_set_runtime_ui_data_source,
    on_set_runtime_ui_form_status,
    on_inspect_runtime_ui_form,
    on_inspect_runtime_huds,
    on_set_runtime_hud_visibility,
);

fn register_runtime_ui_form_commands(app: &mut App) {
    register_all_commands(app);
}

#[cfg(test)]
mod tests {
    #[test]
    fn theme_sizes_reach_the_surface_style_and_rem() {
        use super::*;

        let mut theme = lunco_theme::Theme::default();
        let mut style = InlineStyle::default();
        let mut changed = false;
        apply_runtime_theme(&theme, &mut style, &mut changed);
        assert!(changed);
        assert_eq!(style.get("--font-body"), Some("16px"));
        assert_eq!(style.get("--space-panel"), Some("8px"));

        theme.typography.body = 18.0;
        theme.rounding.button = 5.5;
        let mut changed = false;
        apply_runtime_theme(&theme, &mut style, &mut changed);
        assert!(changed, "a changed theme size rewrites the surface style");
        assert_eq!(style.get("--font-body"), Some("18px"));
        assert_eq!(style.get("--radius-button"), Some("5.5px"));

        let mut app = App::new();
        app.init_resource::<RemSize>()
            .insert_resource(theme)
            .add_systems(Update, sync_runtime_rem_size);
        app.update();
        assert_eq!(app.world().resource::<RemSize>().0, 18.0);
    }

    #[test]
    fn runtime_ui_schedule_builds_with_bevy_ui_and_flair() {
        use super::*;

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::window::WindowPlugin {
                primary_window: None,
                ..default()
            },
            bevy::ui::UiPlugin,
            RuntimeUiPlugin,
        ));
        assert!(
            app.world()
                .resource::<bevy_hui::prelude::ComponentBindings>()
                .contains_key("input")
        );
        app.finish();
        app.cleanup();
        app.world_mut()
            .schedule_scope(PostUpdate, |world, schedule| {
                schedule
                    .initialize(world)
                    .expect("runtime HTML and Flair PostUpdate schedule must build");
            });
    }

    #[test]
    fn authored_data_source_publication_is_twin_scoped_typed_and_key_safe() {
        use super::*;

        let mut app = App::new();
        let mut workspace = WorkspaceResource::new();
        workspace.active_twin = Some(TwinId::new(41));
        app.insert_resource(workspace)
            .insert_resource(RuntimeUiForms::default())
            .insert_resource(EngineExposures::default())
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>();
        register_all_commands(&mut app);

        let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
            r#"{
                "id":"factory-studio",
                "namespace":"factory-studio",
                "template":"ui/factory_studio.html",
                "stylesheet":"ui/factory_studio.css",
                "collections":[{
                    "source":"ingredient_rows",
                    "container":"ingredient-rows",
                    "template":"ui/factory_ingredient_row.html",
                    "key":"row_key"
                }],
                "data_sources":[{
                    "source":"recipe_options",
                    "key":"row_key"
                }],
                "placement":{"mode":"window","anchor":"top_left","offset":[0,0],"width":640,"height":900}
            }"#,
        )
        .unwrap();
        let mut manifest_state = RuntimeUiManifestState::default();
        manifest_state.scopes.insert(
            Some(TwinId::new(41)),
            Ok(Some(RuntimeUiManifest {
                _kind: lunco_twin::DocumentRole::RuntimeUi.kind().to_owned(),
                surfaces: vec![definition],
            })),
        );
        app.insert_resource(manifest_state);

        let row = |key: &str, field: &str| {
            BTreeMap::from([
                ("row_key".to_owned(), key.to_owned()),
                ("material_field".to_owned(), field.to_owned()),
            ])
        };
        app.world_mut().trigger(SetRuntimeUiDataSource {
            namespace: "factory-studio".to_owned(),
            source: "ingredient_rows".to_owned(),
            items: vec![
                row("ingredient-1", "ingredient_1"),
                row("ingredient-2", "ingredient_2"),
            ],
        });
        let exposures = app.world().resource::<EngineExposures>();
        let Some(ExposureValue::Array(rows)) = exposures
            .surfaces
            .get("factory-studio")
            .and_then(|surface| surface.properties.get("ingredient_rows"))
        else {
            panic!("Rhai collection rows were not published as a typed exposure array");
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(
            app.world()
                .resource::<RuntimeUiForms>()
                .published_data_sources
                .get(&("factory-studio".to_owned(), "ingredient_rows".to_owned()))
                .map(Vec::len),
            Some(2),
            "the runtime UI must retain Twin-owned rows until their consumer mounts"
        );
        assert_eq!(
            collection_item_fields(&rows[1], "row_key").unwrap(),
            vec![
                ("material_field".to_owned(), "ingredient_2".to_owned()),
                ("row_key".to_owned(), "ingredient-2".to_owned()),
            ]
        );
        app.world_mut().trigger(SetRuntimeUiDataSource {
            namespace: "factory-studio".to_owned(),
            source: "recipe_options".to_owned(),
            items: vec![BTreeMap::from([
                ("row_key".to_owned(), "Vanilla_r2".to_owned()),
                ("label".to_owned(), "Vanilla sugar · Rev 2".to_owned()),
                ("recipe_id".to_owned(), "Vanilla_r2".to_owned()),
            ])],
        });
        let exposures = app.world().resource::<EngineExposures>();
        let Some(ExposureValue::Array(options)) = exposures
            .surfaces
            .get("factory-studio")
            .and_then(|surface| surface.properties.get("recipe_options"))
        else {
            panic!("Twin data source rows were not published without a HUI collection host");
        };
        assert_eq!(options.len(), 1);
        assert_eq!(
            collection_item_fields(&options[0], "row_key").unwrap(),
            vec![
                ("label".to_owned(), "Vanilla sugar · Rev 2".to_owned()),
                ("recipe_id".to_owned(), "Vanilla_r2".to_owned()),
                ("row_key".to_owned(), "Vanilla_r2".to_owned()),
            ]
        );
        let published_revision = exposures.revision;

        app.world_mut().trigger(SetRuntimeUiDataSource {
            namespace: "factory-studio".to_owned(),
            source: "ingredient_rows".to_owned(),
            items: vec![
                row("duplicate", "ingredient_1"),
                row("duplicate", "ingredient_2"),
            ],
        });
        app.world_mut().trigger(SetRuntimeUiDataSource {
            namespace: "factory-studio".to_owned(),
            source: "undeclared_rows".to_owned(),
            items: Vec::new(),
        });
        assert_eq!(
            app.world().resource::<EngineExposures>().revision,
            published_revision,
            "invalid keys and undeclared sources must not change the published data"
        );

        app.world_mut()
            .resource_mut::<WorkspaceResource>()
            .active_twin = Some(TwinId::new(42));
        app.world_mut().trigger(SetRuntimeUiFormValues {
            form_id: "another_form".to_owned(),
            values: BTreeMap::from([("name".to_owned(), "another twin".to_owned())]),
        });
        assert!(
            !app.world()
                .resource::<EngineExposures>()
                .surfaces
                .get("factory-studio")
                .is_some_and(|surface| surface.properties.contains_key("ingredient_rows")),
            "changing active Twin ownership must retire the previous Twin's rows"
        );
    }

    #[test]
    fn workspace_data_source_dropdown_is_resolved_from_twin_page_manifest() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces":[{
                    "id":"production-workspace",
                    "namespace":"factory-workspace",
                    "template":"ui/shell.html",
                    "stylesheet":"ui/shell.css",
                    "workspace":{
                        "host":"page-host",
                        "default_page":"week",
                        "pages":[
                            {
                                "id":"week",
                                "label":"Weekly plan",
                                "template":"ui/week.html",
                                "stylesheet":"ui/week.css",
                                "namespace":"factory-week",
                                "data_sources":[{"source":"recipe_options","key":"row_key"}],
                                "dropdowns":[{
                                    "id":"recipe",
                                    "trigger_action":"factory.recipe.toggle",
                                    "source":"recipe_options",
                                    "key":"row_key",
                                    "label":"label",
                                    "action":"action",
                                    "width_px":360.0,
                                    "max_height_px":320.0,
                                    "search_hint":"Search recipes",
                                    "parameters":{"recipe_key":"recipe_key"}
                                }]
                            },
                            {
                                "id":"run",
                                "label":"Line trial",
                                "template":"ui/run.html",
                                "stylesheet":"ui/run.css",
                                "namespace":"factory-run"
                            }
                        ]
                    },
                    "placement":{"mode":"window","anchor":"top_left","width":900,"height":640}
                }]
            }"#,
        )
        .expect("workspace dropdown manifest should parse");
        manifest
            .validate()
            .expect("workspace dropdown should validate");

        let mut state = RuntimeUiManifestState::default();
        state
            .scopes
            .insert(Some(TwinId::new(41)), Ok(Some(manifest)));
        assert_eq!(
            state
                .find_data_source(Some(TwinId::new(41)), "factory-week", "recipe_options")
                .unwrap(),
            Some(Some("row_key".to_owned()))
        );
        assert_eq!(
            state
                .find_data_source(Some(TwinId::new(41)), "factory-run", "recipe_options")
                .unwrap(),
            Some(None),
            "a page source must not leak into a different workspace page namespace"
        );
        assert_eq!(
            state
                .find_data_source(Some(TwinId::new(41)), "factory-week", "undeclared_rows")
                .unwrap(),
            Some(None),
            "a known manifest must distinguish an undeclared source from an unavailable manifest"
        );
    }

    #[test]
    fn authored_data_source_payload_limits_are_enforced_before_publication() {
        use super::*;

        let too_many_rows = (0..129)
            .map(|index| BTreeMap::from([("row_key".to_owned(), format!("row-{index}"))]))
            .collect::<Vec<_>>();
        assert!(
            runtime_ui_data_source_value("row_key", &too_many_rows)
                .unwrap_err()
                .contains("at most 128")
        );

        let too_many_fields = BTreeMap::from_iter(
            std::iter::once(("row_key".to_owned(), "ingredient-1".to_owned()))
                .chain((0..32).map(|index| (format!("field-{index}"), "value".to_owned()))),
        );
        assert!(
            runtime_ui_data_source_value("row_key", &[too_many_fields])
                .unwrap_err()
                .contains("1 to 32 fields")
        );

        let oversized = BTreeMap::from([
            ("row_key".to_owned(), "ingredient-1".to_owned()),
            ("value".to_owned(), "x".repeat(2049)),
        ]);
        assert!(
            runtime_ui_data_source_value("row_key", &[oversized])
                .unwrap_err()
                .contains("exceeds 2048 characters")
        );
    }

    #[test]
    fn keyed_collection_reconciliation_reuses_rows_updates_fields_and_retires_removed_keys() {
        use super::*;

        let exposures = EngineExposures::default();
        let first_rows = runtime_ui_data_source_value(
            "row_key",
            &[
                BTreeMap::from([
                    ("row_key".to_owned(), "ingredient-1".to_owned()),
                    ("material_value".to_owned(), "Sugar".to_owned()),
                ]),
                BTreeMap::from([
                    ("row_key".to_owned(), "ingredient-2".to_owned()),
                    ("material_value".to_owned(), "Vanilla".to_owned()),
                ]),
            ],
        )
        .unwrap();
        let mut app = App::new();
        let mut workspace = WorkspaceResource::new();
        workspace.active_twin = Some(TwinId::new(41));
        app.insert_resource(exposures)
            .insert_resource(workspace)
            .insert_resource(RuntimeUiForms::default())
            .init_resource::<RuntimeUiDiagnostics>();
        let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
            r#"{
                "id":"factory-studio",
                "namespace":"factory-studio",
                "template":"ui/factory_studio.html",
                "stylesheet":"ui/factory_studio.css",
                "collections":[{
                    "source":"ingredient_rows",
                    "container":"ingredient-rows",
                    "template":"ui/factory_ingredient_row.html",
                    "key":"row_key"
                }],
                "placement":{"mode":"window","anchor":"top_left","offset":[0,0],"width":640,"height":900}
            }"#,
        )
        .unwrap();
        let mut surface = RuntimeUiSurface::from_definition(
            &definition,
            Handle::default(),
            Handle::default(),
            None,
        )
        .unwrap();
        surface.mounted = true;
        let root = app
            .world_mut()
            .spawn((Node::default(), surface, Visibility::Visible))
            .id();
        let mut container_id = UiId::default();
        *container_id = "ingredient-rows".to_owned();
        let container = app
            .world_mut()
            .spawn((Node::default(), container_id, ChildOf(root)))
            .id();
        app.add_systems(Update, reconcile_runtime_ui_collections);
        app.update();
        assert!(
            app.world()
                .get::<RuntimeUiScrollIntoViewPending>(container)
                .is_none(),
            "an empty host may mount before its initial collection snapshot arrives"
        );
        app.world_mut()
            .resource_mut::<EngineExposures>()
            .writer("factory-studio")
            .property("ingredient_rows", first_rows);
        app.update();
        assert!(
            app.world()
                .get::<RuntimeUiScrollIntoViewPending>(container)
                .is_none(),
            "the first published snapshot must not move the form away from its authored start"
        );

        let mut query = app
            .world_mut()
            .query::<(Entity, &RuntimeUiCollectionRow, &TemplateProperties)>();
        let initial = query
            .iter(app.world())
            .map(|(entity, row, properties)| {
                (
                    row.key.clone(),
                    (entity, properties.get("material_value").cloned()),
                )
            })
            .collect::<HashMap<_, _>>();
        assert_eq!(initial.len(), 2);
        let retained_second = initial["ingredient-2"].0;

        let next_rows = runtime_ui_data_source_value(
            "row_key",
            &[
                BTreeMap::from([
                    ("row_key".to_owned(), "ingredient-2".to_owned()),
                    ("material_value".to_owned(), "Cocoa".to_owned()),
                ]),
                BTreeMap::from([
                    ("row_key".to_owned(), "ingredient-3".to_owned()),
                    ("material_value".to_owned(), "Milk".to_owned()),
                ]),
            ],
        )
        .unwrap();
        app.world_mut()
            .resource_mut::<EngineExposures>()
            .writer("factory-studio")
            .property("ingredient_rows", next_rows);
        app.update();

        let updated = query
            .iter(app.world())
            .map(|(entity, row, properties)| {
                (
                    row.key.clone(),
                    (entity, properties.get("material_value").cloned()),
                )
            })
            .collect::<HashMap<_, _>>();
        assert_eq!(updated.len(), 2);
        assert!(!updated.contains_key("ingredient-1"));
        assert_eq!(updated["ingredient-2"].0, retained_second);
        assert_eq!(updated["ingredient-2"].1.as_deref(), Some("Cocoa"));
        assert!(updated.contains_key("ingredient-3"));
        assert_eq!(
            app.world().get::<Children>(container).map(Children::len),
            Some(2),
            "the retained host should contain exactly the current ordered rows"
        );
        let scroll_target = app
            .world()
            .get::<RuntimeUiScrollIntoViewPending>(container)
            .expect("an added row should be revealed after the next layout")
            .target;
        assert_eq!(
            app.world()
                .get::<RuntimeUiCollectionRow>(scroll_target)
                .map(|row| row.key.as_str()),
            Some("ingredient-3")
        );

        // A settled collection must not report hierarchy or row changes:
        // change-driven layout, propagation and validation consume them.
        let settled_since = app.world_mut().change_tick();
        app.update();
        let host = app.world().entity(container);
        assert!(
            !host
                .get_ref::<Children>()
                .expect("host keeps its rows")
                .last_changed()
                .is_newer_than(settled_since, app.world().read_change_tick()),
            "an unchanged collection must not rewrite its host's children"
        );
        for (entity, _, _) in query.iter(app.world()) {
            assert!(
                !app.world()
                    .entity(entity)
                    .get_ref::<RuntimeUiCollectionRow>()
                    .expect("row keeps its identity")
                    .last_changed()
                    .is_newer_than(settled_since, app.world().read_change_tick()),
                "an unchanged row must not be rewritten"
            );
        }

        // Reordering the same keys is still a hierarchy change.
        let reordered = runtime_ui_data_source_value(
            "row_key",
            &[
                BTreeMap::from([
                    ("row_key".to_owned(), "ingredient-3".to_owned()),
                    ("material_value".to_owned(), "Milk".to_owned()),
                ]),
                BTreeMap::from([
                    ("row_key".to_owned(), "ingredient-2".to_owned()),
                    ("material_value".to_owned(), "Cocoa".to_owned()),
                ]),
            ],
        )
        .unwrap();
        app.world_mut()
            .resource_mut::<EngineExposures>()
            .writer("factory-studio")
            .property("ingredient_rows", reordered);
        app.update();
        let order = app
            .world()
            .get::<Children>(container)
            .expect("host keeps its rows")
            .iter()
            .map(|row| {
                app.world()
                    .get::<RuntimeUiCollectionRow>(row)
                    .map(|row| row.key.clone())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            [
                Some("ingredient-3".to_owned()),
                Some("ingredient-2".to_owned())
            ]
        );
    }

    #[test]
    fn pre_mount_collection_snapshot_survives_exposure_rebuild_and_is_twin_scoped() {
        use super::*;

        let mut exposures = EngineExposures::default();
        exposures
            .writer("factory-studio")
            .property("status", ExposureValue::Text("ready".to_owned()));
        exposures
            .writer("factory-studio")
            .remove_property("ingredient_rows");

        let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
            r#"{
                "id":"factory-studio",
                "namespace":"factory-studio",
                "template":"ui/factory_studio.html",
                "stylesheet":"ui/factory_studio.css",
                "collections":[{
                    "source":"ingredient_rows",
                    "container":"ingredient-rows",
                    "template":"ui/factory_ingredient_row.html",
                    "key":"row_key"
                }],
                "placement":{"mode":"window","anchor":"top_left","offset":[0,0],"width":640,"height":900}
            }"#,
        )
        .unwrap();
        let mut surface = RuntimeUiSurface::from_definition(
            &definition,
            Handle::default(),
            Handle::default(),
            None,
        )
        .unwrap();
        surface.mounted = true;

        let items = vec![
            BTreeMap::from([
                ("row_key".to_owned(), "ingredient-1".to_owned()),
                ("material_value".to_owned(), "Sugar".to_owned()),
            ]),
            BTreeMap::from([
                ("row_key".to_owned(), "ingredient-2".to_owned()),
                ("material_value".to_owned(), "Vanilla".to_owned()),
            ]),
        ];
        let ExposureValue::Array(rows) = runtime_ui_data_source_value("row_key", &items).unwrap()
        else {
            unreachable!("validated collection snapshots are arrays")
        };
        let mut forms = RuntimeUiForms::default();
        forms.owner_twin_id = Some(41);
        forms.published_data_sources.insert(
            ("factory-studio".to_owned(), "ingredient_rows".to_owned()),
            rows,
        );

        let mut workspace = WorkspaceResource::new();
        workspace.active_twin = Some(TwinId::new(41));
        let mut app = App::new();
        app.insert_resource(exposures)
            .insert_resource(forms)
            .insert_resource(workspace)
            .init_resource::<RuntimeUiDiagnostics>();
        let root = app
            .world_mut()
            .spawn((Node::default(), surface, Visibility::Visible))
            .id();
        let mut container_id = UiId::default();
        *container_id = "ingredient-rows".to_owned();
        let container = app
            .world_mut()
            .spawn((Node::default(), container_id, ChildOf(root)))
            .id();
        app.add_systems(Update, reconcile_runtime_ui_collections);
        app.update();

        let mut query = app
            .world_mut()
            .query::<(Entity, &RuntimeUiCollectionRow, &TemplateProperties)>();
        let mounted_rows = query.iter(app.world()).collect::<Vec<_>>();
        assert_eq!(mounted_rows.len(), 2);
        assert!(mounted_rows.iter().any(|(_, row, properties)| {
            row.key == "ingredient-2"
                && properties.get("material_value").map(String::as_str) == Some("Vanilla")
        }));
        assert_eq!(
            app.world().get::<Children>(container).map(Children::len),
            Some(2),
            "cached rows must mount even after the exposure snapshot is rebuilt"
        );
        assert!(
            app.world()
                .get::<RuntimeUiScrollIntoViewPending>(container)
                .is_none(),
            "initial collection mounting should preserve the authored top-of-form view"
        );

        app.world_mut()
            .resource_mut::<WorkspaceResource>()
            .active_twin = Some(TwinId::new(42));
        app.update();
        assert!(query.iter(app.world()).next().is_none());
        assert_eq!(
            app.world().get::<Children>(container).map(Children::len),
            None,
            "cached collection rows must not leak into a different active Twin"
        );
    }

    #[test]
    fn authored_html_class_tags_update_flair_class_lists() {
        use super::*;

        let mut app = App::new();
        app.add_systems(Update, sync_runtime_ui_html_classes);
        let mut tags = Tags::default();
        tags.insert("class".to_owned(), "section-title muted".to_owned());
        let entity = app.world_mut().spawn(tags).id();

        app.update();
        assert_eq!(
            app.world().get::<ClassList>(entity),
            Some(&ClassList::new("section-title muted"))
        );

        app.world_mut()
            .get_mut::<Tags>(entity)
            .unwrap()
            .insert("class".to_owned(), "field-label".to_owned());
        app.update();
        assert_eq!(
            app.world().get::<ClassList>(entity),
            Some(&ClassList::new("field-label"))
        );

        app.world_mut()
            .get_mut::<Tags>(entity)
            .unwrap()
            .remove("class");
        app.update();
        assert!(app.world().get::<ClassList>(entity).is_none());
    }

    #[test]
    fn queued_class_sync_tolerates_template_teardown() {
        use super::*;

        let mut app = App::new();
        let mut tags = Tags::default();
        tags.insert("class".to_owned(), "section-title".to_owned());
        let entity = app.world_mut().spawn(tags).id();
        app.add_systems(
            Update,
            (
                move |mut commands: Commands| {
                    commands.entity(entity).despawn();
                },
                sync_runtime_ui_html_classes,
            )
                .chain_ignore_deferred(),
        );
        app.update();
        assert!(app.world().get_entity(entity).is_err());
    }

    #[test]
    fn authored_action_includes_current_form_values_and_button_tags() {
        use super::*;
        let mut tags = Tags::default();
        tags.insert("action".to_owned(), "factory.recipe.choose".to_owned());
        tags.insert("ui_form".to_owned(), "factory_recipe".to_owned());
        tags.insert("field".to_owned(), "mixer".to_owned());
        tags.insert("value".to_owned(), "Paddle".to_owned());
        tags.insert("index".to_owned(), "4".to_owned());
        let values = BTreeMap::from([
            ("product_name".to_owned(), "Cocoa drink".to_owned()),
            ("ingredient_count".to_owned(), "3".to_owned()),
        ]);

        let parameters = runtime_ui_action_parameters(&tags, Some(&values));
        assert_eq!(
            parameters.get("ui_form").and_then(HookValue::as_str),
            Some("factory_recipe")
        );
        assert_eq!(
            parameters.get("field").and_then(HookValue::as_str),
            Some("mixer")
        );
        assert_eq!(
            parameters.get("value").and_then(HookValue::as_str),
            Some("Paddle")
        );
        assert_eq!(
            parameters.get("index").and_then(HookValue::as_str),
            Some("4")
        );
        assert!(parameters.get("action").is_none());
        let fields = parameters.get("fields").unwrap();
        assert_eq!(
            fields.get("product_name").and_then(HookValue::as_str),
            Some("Cocoa drink")
        );
        assert_eq!(
            fields.get("ingredient_count").and_then(HookValue::as_str),
            Some("3")
        );
    }

    #[test]
    fn authored_value_and_status_labels_follow_the_active_twins_form() {
        use super::*;
        let mut app = App::new();
        let mut workspace = WorkspaceResource::new();
        workspace.active_twin = Some(TwinId::new(23));
        app.insert_resource(workspace);
        let mut forms = RuntimeUiForms {
            owner_twin_id: Some(23),
            ..default()
        };
        forms.forms.insert(
            "factory_recipe".to_owned(),
            RuntimeUiFormState {
                values: BTreeMap::from([("mixer".to_owned(), "Paddle".to_owned())]),
                status: "Ready to run".to_owned(),
                pending_fields: HashSet::new(),
            },
        );
        app.insert_resource(forms);

        let mut value_tags = Tags::default();
        value_tags.insert("ui_form".to_owned(), "factory_recipe".to_owned());
        value_tags.insert("ui_value".to_owned(), "mixer".to_owned());
        let value_label = app
            .world_mut()
            .spawn((value_tags, Text::new("old mixer")))
            .id();
        let mut status_tags = Tags::default();
        status_tags.insert("ui_form".to_owned(), "factory_recipe".to_owned());
        status_tags.insert("ui_status".to_owned(), "true".to_owned());
        let status_label = app
            .world_mut()
            .spawn((status_tags, Text::new("old status")))
            .id();

        app.add_systems(Update, update_runtime_ui_form_text);
        app.update();

        assert_eq!(app.world().get::<Text>(value_label).unwrap().0, "Paddle");
        assert_eq!(
            app.world().get::<Text>(status_label).unwrap().0,
            "Ready to run"
        );
    }

    #[test]
    fn authored_text_inputs_round_trip_form_values_only_for_the_active_twin() {
        use super::*;
        let mut app = App::new();
        let mut workspace = WorkspaceResource::new();
        workspace.active_twin = Some(TwinId::new(23));
        app.insert_resource(workspace);
        let mut forms = RuntimeUiForms {
            owner_twin_id: Some(23),
            ..default()
        };
        forms.forms.insert(
            "factory_recipe".to_owned(),
            RuntimeUiFormState {
                values: BTreeMap::from([("fraction_1".to_owned(), "0.5".to_owned())]),
                ..default()
            },
        );
        app.insert_resource(forms);
        let input = RuntimeUiTextInput {
            owner_twin_id: 23,
            form_id: "factory_recipe".to_owned(),
            field_id: "fraction_1".to_owned(),
        };
        let entity = app
            .world_mut()
            .spawn((input, EditableText::new("0.6")))
            .id();
        app.add_systems(PostUpdate, store_runtime_ui_form_input_changes);

        app.update();
        assert_eq!(
            app.world().resource::<RuntimeUiForms>().forms["factory_recipe"].values["fraction_1"],
            "0.6"
        );

        app.world_mut()
            .resource_mut::<WorkspaceResource>()
            .active_twin = Some(TwinId::new(24));
        app.world_mut()
            .get_mut::<EditableText>(entity)
            .unwrap()
            .editor_mut()
            .set_text("0.9");
        app.update();
        assert_eq!(
            app.world().resource::<RuntimeUiForms>().forms["factory_recipe"].values["fraction_1"],
            "0.6",
            "a retained input from the outgoing Twin must not update the next Twin's form"
        );
    }

    #[test]
    fn authored_input_fields_receive_text_input_and_pointer_focus_components() {
        use super::*;

        let mut app = App::new();
        let mut workspace = WorkspaceResource::new();
        workspace.active_twin = Some(TwinId::new(23));
        app.insert_resource(workspace);
        let mut forms = RuntimeUiForms {
            owner_twin_id: Some(23),
            ..default()
        };
        forms.forms.insert(
            "factory_recipe".to_owned(),
            RuntimeUiFormState {
                values: BTreeMap::from([
                    ("ingredient_count".to_owned(), "2".to_owned()),
                    ("legacy_field".to_owned(), "Authored value".to_owned()),
                ]),
                ..default()
            },
        );
        app.insert_resource(forms);

        let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
            r#"{
                "id":"factory-studio",
                "namespace":"factory-studio",
                "template":"ui/factory_studio.html",
                "stylesheet":"ui/factory_studio.css",
                "interactive":true,
                "placement":{"mode":"window","anchor":"top_left","offset":[18,64],"width":560,"height":880}
            }"#,
        )
        .unwrap();
        let mut surface = RuntimeUiSurface::from_definition(
            &definition,
            Handle::default(),
            Handle::default(),
            None,
        )
        .unwrap();
        surface.mounted = true;
        let root = app.world_mut().spawn(surface).id();
        let mut tags = Tags::default();
        tags.insert("ui_form".to_owned(), "factory_recipe".to_owned());
        tags.insert("ui_field".to_owned(), "ingredient_count".to_owned());
        tags.insert("ui_tab_index".to_owned(), "3".to_owned());
        let field = app
            .world_mut()
            .spawn((
                tags,
                TemplateProperties::default()
                    .with("type", "number")
                    .with("value", "2"),
                ChildOf(root),
            ))
            .id();
        let mut legacy_tags = Tags::default();
        legacy_tags.insert("ui_form".to_owned(), "factory_recipe".to_owned());
        legacy_tags.insert("ui_field".to_owned(), "legacy_field".to_owned());
        legacy_tags.insert("ui_input".to_owned(), "text".to_owned());
        let legacy_field = app
            .world_mut()
            .spawn((Text::new("Fallback"), legacy_tags, ChildOf(root)))
            .id();
        app.add_systems(Update, attach_runtime_ui_text_inputs);

        app.update();

        assert!(
            app.world()
                .get::<bevy_ui_widgets::TextInput>(field)
                .is_some()
        );
        assert!(app.world().get::<Pickable>(field).is_some());
        assert!(
            app.world().get::<Text>(field).is_none(),
            "editable inputs must not enter Bevy's competing static text layout pipeline"
        );
        assert!(app.world().get::<TextFont>(field).is_some());
        assert!(app.world().get::<TextColor>(field).is_some());
        assert_eq!(
            app.world()
                .get::<EditableText>(legacy_field)
                .unwrap()
                .value(),
            "Authored value"
        );
        assert!(app.world().get::<Text>(legacy_field).is_none());
        assert!(
            app.world()
                .get::<bevy::ui::TextNodeFlags>(legacy_field)
                .is_none()
        );
        assert_eq!(
            app.world()
                .get::<bevy::text::TextCursorStyle>(field)
                .unwrap()
                .color,
            bevy_color(lunco_theme::Theme::default().tokens.accent),
            "native inputs need a caret in the theme accent"
        );
        assert_eq!(app.world().get::<EditableText>(field).unwrap().value(), "2");
        assert_eq!(
            app.world()
                .get::<bevy::input_focus::tab_navigation::TabIndex>(field),
            Some(&bevy::input_focus::tab_navigation::TabIndex(3))
        );
    }

    #[test]
    fn collection_template_inputs_resolve_dynamic_tags_and_form_values() {
        use super::*;

        struct TestAssetLoader;
        impl bevy_hui::prelude::AssetLoadAdaptor for TestAssetLoader {
            fn load<'a, A: Asset>(
                &mut self,
                _path: impl Into<bevy::asset::AssetPath<'a>>,
            ) -> Handle<A> {
                Handle::default()
            }
        }

        let (_, template) = bevy_hui::prelude::parse_template::<
            bevy_hui::prelude::VerboseHtmlError<'_>,
        >(
            br#"<template><node><input tag:ui_form="factory_recipe" tag:ui_field="{field}" tag:ui_tab_index="{tab}" type="text" /></node></template>"#,
            &mut TestAssetLoader,
        )
        .expect("collection input fixture should parse");

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), bevy_hui::HuiPlugin));
        app.init_asset::<TextureAtlasLayout>();
        app.world_mut()
            .resource_mut::<bevy_hui::prelude::ComponentBindings>()
            .register("input", |mut entity| {
                entity.insert((Node::default(), HtmlStyle::default(), RuntimeUiHtmlInput));
            });
        app.add_systems(
            Update,
            resolve_runtime_ui_html_input_attributes.after(bevy_hui::HuiSystems::Build),
        );
        app.add_systems(
            Update,
            attach_runtime_ui_text_inputs.after(resolve_runtime_ui_html_input_attributes),
        );

        let mut workspace = WorkspaceResource::new();
        workspace.active_twin = Some(TwinId::new(71));
        app.insert_resource(workspace);
        let mut forms = RuntimeUiForms {
            owner_twin_id: Some(71),
            ..default()
        };
        forms.forms.insert(
            "factory_recipe".to_owned(),
            RuntimeUiFormState {
                values: BTreeMap::from([("ingredient_1".to_owned(), "Sugar".to_owned())]),
                ..default()
            },
        );
        app.insert_resource(forms);

        let template_handle = app
            .world_mut()
            .resource_mut::<Assets<HtmlTemplate>>()
            .add(template);
        let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
            r#"{
                "id":"factory-studio",
                "namespace":"factory-studio",
                "template":"ui/factory_studio.html",
                "stylesheet":"ui/factory_studio.css",
                "interactive":true,
                "placement":{"mode":"window","anchor":"top_left","offset":[0,0],"width":560,"height":640}
            }"#,
        )
        .unwrap();
        let mut surface = RuntimeUiSurface::from_definition(
            &definition,
            Handle::default(),
            Handle::default(),
            None,
        )
        .unwrap();
        surface.mounted = true;
        let surface_root = app.world_mut().spawn((Node::default(), surface)).id();
        app.world_mut().spawn((
            Node::default(),
            HtmlNode(template_handle),
            TemplateProperties::default()
                .with("field", "ingredient_1")
                .with("tab", "3"),
            RuntimeUiCollectionRow {
                host: surface_root,
                key: "ingredient-1".to_owned(),
                property_names: vec!["field".to_owned(), "tab".to_owned()],
            },
            ChildOf(surface_root),
        ));

        app.update();

        let inputs = {
            let mut query = app
                .world_mut()
                .query_filtered::<Entity, With<RuntimeUiHtmlInput>>();
            query.iter(app.world()).collect::<Vec<_>>()
        };
        assert_eq!(inputs.len(), 1, "HUI should mount one authored input");
        let input = inputs[0];
        let tags = app.world().get::<Tags>(input).unwrap();
        assert_eq!(
            tags.tags().get("ui_field").map(String::as_str),
            Some("ingredient_1")
        );
        assert_eq!(
            app.world()
                .get::<bevy::input_focus::tab_navigation::TabIndex>(input),
            Some(&bevy::input_focus::tab_navigation::TabIndex(3))
        );
        assert_eq!(
            app.world().get::<EditableText>(input).unwrap().value(),
            "Sugar"
        );
        assert!(
            app.world()
                .get::<bevy_ui_widgets::TextInput>(input)
                .is_some()
        );
    }

    #[test]
    fn form_value_commands_project_back_into_retained_text_inputs() {
        use super::*;
        let mut app = App::new();
        let mut workspace = WorkspaceResource::new();
        workspace.active_twin = Some(TwinId::new(23));
        app.insert_resource(workspace);
        let mut forms = RuntimeUiForms {
            owner_twin_id: Some(23),
            ..default()
        };
        forms.forms.insert(
            "factory_recipe".to_owned(),
            RuntimeUiFormState {
                values: BTreeMap::from([("batch_kg".to_owned(), "750.0".to_owned())]),
                pending_fields: HashSet::from(["batch_kg".to_owned()]),
                ..default()
            },
        );
        app.insert_resource(forms);
        let entity = app
            .world_mut()
            .spawn((
                RuntimeUiTextInput {
                    owner_twin_id: 23,
                    form_id: "factory_recipe".to_owned(),
                    field_id: "batch_kg".to_owned(),
                },
                EditableText::new("1000.0"),
            ))
            .id();
        // A layout/write-back pass can run between the command and projection.
        app.add_systems(PreUpdate, store_runtime_ui_form_input_changes);
        app.add_systems(Update, apply_runtime_ui_form_values);
        app.update();

        assert_eq!(
            app.world().get::<EditableText>(entity).unwrap().value(),
            "750.0"
        );
        assert!(
            app.world().resource::<RuntimeUiForms>().forms["factory_recipe"]
                .pending_fields
                .is_empty()
        );
    }

    #[test]
    fn a_pending_descendant_image_invalidates_a_previously_ready_surface() {
        use super::*;
        let mut app = App::new();
        app.init_resource::<lunco_status_core::status_bus::StatusBus>();
        app.init_resource::<RuntimeUiPresentationGeneration>();
        let mut exposures = EngineExposures::default();
        exposures.writer("camera-view").visible(true);
        app.insert_resource(exposures);
        app.insert_resource(RuntimeUiRecordingContract {
            required_namespaces: HashSet::from(["camera-view".to_owned()]),
            ..Default::default()
        });
        let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
            r#"{
            "id":"camera-view", "namespace":"camera-view", "template":"ui/a.html",
            "stylesheet":"ui/a.css", "placement":{"mode":"viewport"}
        }"#,
        )
        .unwrap();
        let mut surface = RuntimeUiSurface::from_definition(
            &definition,
            Handle::default(),
            Handle::default(),
            None,
        )
        .unwrap();
        surface.presentation_ready = true;
        let root = app.world_mut().spawn((surface, Visibility::Visible)).id();
        let container = app.world_mut().spawn(ChildOf(root)).id();
        app.world_mut().spawn((
            ChildOf(container),
            RuntimeUiImagePending("camera view 1 has no source".into()),
        ));
        app.add_systems(Update, report_runtime_ui_readiness);
        app.update();
        assert!(
            !app.world()
                .get::<RuntimeUiSurface>(root)
                .unwrap()
                .presentation_ready,
            "a ready latch must not admit a recording after a descendant image becomes unavailable"
        );
    }

    #[test]
    fn perspective_filter_accepts_one_or_many_and_rejects_ambiguous_lists() {
        use super::*;
        let mut layout = WorkbenchSnapshot::default();
        layout.replace(
            Some(lunco_workbench_core::PerspectiveId::new(
                "twin/report-analysis",
            )),
            None,
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
        );
        for json in [
            r#""twin/report-analysis""#,
            r#"["sandbox_view","twin/report-analysis"]"#,
        ] {
            let filter: RuntimeUiPerspectiveFilter = serde_json::from_str(json).unwrap();
            assert!(filter.validates().is_ok());
            assert!(filter.allows(Some(&layout)));
            assert!(!filter.allows(None));
        }
        let other: RuntimeUiPerspectiveFilter = serde_json::from_str(r#""sandbox_view""#).unwrap();
        assert!(!other.allows(Some(&layout)));
        for json in [
            r#"[]"#,
            r#"["", "sandbox_view"]"#,
            r#"["sandbox_view","sandbox_view"]"#,
        ] {
            let filter: RuntimeUiPerspectiveFilter = serde_json::from_str(json).unwrap();
            assert!(filter.validates().is_err());
        }
    }

    #[test]
    fn hui_rebuild_preserves_retained_runtime_styles_only() {
        use super::*;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), bevy_hui::HuiPlugin));
        app.init_asset::<TextureAtlasLayout>();
        install_runtime_ui_style_handoff(&mut app);
        let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
            r#"{
            "id":"retained", "namespace":"retained", "template":"ui/a.html",
            "stylesheet":"ui/a.css", "placement":{"mode":"viewport"}
        }"#,
        )
        .unwrap();
        let root = app
            .world_mut()
            .spawn(
                RuntimeUiSurface::from_definition(
                    &definition,
                    Handle::default(),
                    Handle::default(),
                    None,
                )
                .unwrap(),
            )
            .id();
        let styled = Node {
            width: Val::Px(321.0),
            ..default()
        };
        let runtime = app
            .world_mut()
            .spawn((styled.clone(), HtmlStyle::default(), ChildOf(root)))
            .id();
        let unrelated = app.world_mut().spawn((styled, HtmlStyle::default())).id();
        app.update();
        assert_eq!(
            app.world().get::<Node>(runtime).unwrap().width,
            Val::Px(321.0)
        );
        assert!(app.world().get::<RuntimeUiTemplateStyle>(runtime).is_some());
        assert!(app.world().get::<HtmlStyle>(runtime).is_none());
        assert_eq!(app.world().get::<Node>(unrelated).unwrap().width, Val::Auto);
        assert!(app.world().get::<HtmlStyle>(unrelated).is_some());
    }

    #[test]
    fn deferred_action_scope_preserves_an_explicitly_empty_workspace() {
        let scope = super::RuntimeUiActionScope::capture(None, None);
        assert!(scope.validate(None, None).is_ok());
        let outgoing = super::RuntimeUiActionScope {
            owner_twin_id: Some(17),
            application: false,
            lifetime: lunco_core::InteractionLifetime::Owner,
        };
        assert!(outgoing.validate(None, None).is_err());
        let mut incoming = lunco_workspace::WorkspaceResource::new();
        incoming.active_twin = Some(lunco_workspace::TwinId::new(23));
        assert!(scope.validate(Some(&incoming), None).is_err());
        assert!(outgoing.validate(Some(&incoming), None).is_err());
        let application = super::RuntimeUiActionScope::application();
        assert!(application.validate(Some(&incoming), None).is_ok());
        assert_eq!(application.owner_twin_id, None);
    }

    #[test]
    fn workspace_layer_preserves_reserved_application_surfaces() {
        let parse = |text: &str| -> super::RuntimeUiManifest {
            super::parse_runtime_ui_manifest("test manifest", text).unwrap()
        };
        let application = parse(
            r#"{
            "kind":"lunco.runtime-ui-manifest.v1","surfaces":[
              {"id":"global","owner":"application","namespace":"global-state","template":"global.html","stylesheet":"a.css","placement":{"mode":"viewport"}},
              {"id":"local","namespace":"local-state","template":"local.html","stylesheet":"a.css","placement":{"mode":"viewport"}}
            ]}"#,
        );
        let workspace = parse(
            r#"{
            "kind":"lunco.runtime-ui-manifest.v1","surfaces":[
              {"id":"local","namespace":"local-state","template":"edited.html","stylesheet":"a.css","placement":{"mode":"viewport"}}
            ]}"#,
        );
        let mut merged = application.clone();
        merged.apply_workspace_layer(&workspace).unwrap();
        assert_eq!(merged.surfaces[0].template, "global.html");
        assert_eq!(merged.surfaces[1].template, "edited.html");
        for (id, owner, namespace) in [
            ("global", "workspace", "other"),
            ("other", "workspace", "global-state"),
            ("other", "application", "other"),
        ] {
            let source = format!(
                r#"{{
                "kind":"lunco.runtime-ui-manifest.v1","surfaces":[
                  {{"id":"{id}","owner":"{owner}","namespace":"{namespace}","template":"twin.html","stylesheet":"a.css","placement":{{"mode":"viewport"}}}}
                ]}}"#
            );
            let layer = parse(&source);
            assert!(application.clone().apply_workspace_layer(&layer).is_err());
        }
    }

    use super::*;
    use bevy::camera::NormalizedRenderTarget;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::picking::pointer::{Location, PointerId};
    use lunco_workbench_core::scene_pick::EguiPointerState;

    struct TestRuntimeUiRecordingPolicy;

    impl lunco_hooks::ScriptHook for TestRuntimeUiRecordingPolicy {
        fn invoke(&self, invocation: &lunco_hooks::HookInvocation<'_>) -> lunco_hooks::HookResult {
            let context = invocation.context;
            if context.route
                != Some(lunco_core::RuntimeRoute::application(
                    lunco_core::RuntimeCycle::Ui,
                ))
                || context.phase != lunco_core::RuntimePhase::Preparation
                || context.clock != lunco_core::RuntimeClock::Application
                || context.time_seconds.is_none()
                || context.delta_seconds.is_none()
                || context.sequence.is_some()
                || context.producer.is_some()
                || context.validate().is_err()
            {
                return Err(lunco_hooks::HookError(
                    "runtime UI recording policy requires Application/Ui/Preparation context"
                        .into(),
                ));
            }
            let facts = invocation
                .args
                .first()
                .ok_or_else(|| lunco_hooks::HookError("missing recording facts".into()))?;
            let recording_active = facts.get("recording_active").and_then(HookValue::as_bool);
            let visible_surface_ids = facts.get("visible_surface_ids");
            if recording_active != Some(true) {
                return Err(lunco_hooks::HookError(
                    "runtime UI recording facts require an active recording".into(),
                ));
            }
            match visible_surface_ids {
                Some(HookValue::Array(ids)) => Ok(HookValue::Array(ids.clone())),
                _ => Err(lunco_hooks::HookError(
                    "missing visible surface candidates".into(),
                )),
            }
        }
    }

    fn install_runtime_ui_recording_test_policy(app: &mut App) {
        app.world_mut()
            .get_resource_or_init::<lunco_hooks::HookRegistry>()
            .register(lunco_hooks::RegisteredHook {
                id: "runtime.ui.recording".into(),
                backend: "test".into(),
                deterministic: false,
                hook: std::sync::Arc::new(TestRuntimeUiRecordingPolicy),
            });
    }

    #[test]
    fn runtime_ui_recording_policy_receives_owner_ui_context() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "kind": "lunco.runtime-ui-manifest.v1",
                "surfaces": [{
                    "id": "capture",
                    "template": "ui/capture.html",
                    "stylesheet": "ui/capture.css",
                    "namespace": "capture-surface",
                    "placement": {"mode": "viewport"}
                }]
            }"#,
        )
        .expect("inline runtime UI manifest should parse");

        let mut exposures = EngineExposures::default();
        exposures.writer("capture-surface").visible(true);

        let mut app = App::new();
        install_runtime_ui_recording_test_policy(&mut app);
        app.insert_resource(Time::<Real>::default())
            .insert_resource(exposures)
            .insert_resource(RuntimeUiManifestState {
                manifest: Some(manifest),
                ..Default::default()
            })
            .insert_resource(RuntimeUiCaptureState { active: true })
            .init_resource::<RuntimeUiRecordingContract>();

        app.world_mut()
            .run_system_once(update_runtime_ui_recording_contract)
            .expect("recording contract system should run");

        let contract = app.world().resource::<RuntimeUiRecordingContract>();
        assert_eq!(
            contract.required_namespaces,
            ["capture-surface".to_owned()].into()
        );
        assert!(contract.error.is_none());
    }

    #[test]
    fn user_hud_override_preserves_authored_eligibility_and_retires_with_scene() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{"surfaces":[
            {"id":"optional","namespace":"hud","template":"ui/a.html","stylesheet":"ui/a.css",
             "overlay":true,"placement":{"mode":"viewport"}},
            {"id":"essential","namespace":"notice","template":"ui/a.html","stylesheet":"ui/a.css",
             "user_dismissible":false,"placement":{"mode":"viewport"}}
            ]}"#,
        )
        .unwrap();
        let mut app = App::new();
        app.insert_resource(RuntimeUiManifestState {
            manifest: Some(manifest),
            applied: Some(1),
            ..Default::default()
        })
        .add_observer(set_runtime_hud_visibility)
        .add_observer(set_all_runtime_hud_visibility);
        app.world_mut()
            .trigger(lunco_workbench_core::SetAllHudVisibility(false));
        let state = app.world().resource::<RuntimeUiManifestState>();
        assert!(!state.hud_enabled("optional", None, false, None));
        assert!(state.hud_enabled("essential", None, false, None));

        app.world_mut().trigger(RuntimeHudMenuSelection {
            id: "optional".into(),
            visible: Some(true),
            revision: Some(0),
            twin: None,
        });
        assert!(
            !app.world()
                .resource::<RuntimeUiManifestState>()
                .hud_enabled("optional", None, false, None)
        );
        app.world_mut().trigger(RuntimeHudMenuSelection {
            id: "optional".into(),
            visible: Some(true),
            revision: Some(1),
            twin: None,
        });
        let state = app.world().resource::<RuntimeUiManifestState>();
        assert!(state.hud_enabled("optional", None, false, None));
        assert!(!runtime_surface_available(
            &state.manifest().unwrap().surfaces[0],
            &EngineExposures::default(),
            None,
            None,
            None,
        ));
        app.world_mut()
            .trigger(lunco_workbench_core::SetAllHudVisibility(false));
        lunco_core::SceneResource::clear_scene(
            &mut *app.world_mut().resource_mut::<RuntimeUiManifestState>(),
        );
        assert!(
            app.world()
                .resource::<RuntimeUiManifestState>()
                .hud_visibility_overrides
                .is_empty()
        );
    }

    #[test]
    fn recording_candidates_follow_perspective_without_an_exposure_change() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{"surfaces":[{
                "id":"capture", "namespace":"capture-surface",
                "template":"ui/a.html", "stylesheet":"ui/a.css",
                "placement":{"mode":"viewport"}, "visible_in_perspective":"drive"
            }]}"#,
        )
        .unwrap();
        let mut exposures = EngineExposures::default();
        exposures.writer("capture-surface").visible(true);
        let revision = exposures.revision;
        let mut layout = WorkbenchSnapshot::default();
        layout.replace(
            Some(lunco_workbench_core::PerspectiveId::new("drive")),
            None,
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
        );
        let mut app = App::new();
        install_runtime_ui_recording_test_policy(&mut app);
        app.insert_resource(Time::<Real>::default())
            .insert_resource(exposures)
            .insert_resource(layout)
            .insert_resource(RuntimeUiManifestState {
                manifest: Some(manifest),
                ..Default::default()
            })
            .insert_resource(RuntimeUiCaptureState { active: true })
            .init_resource::<RuntimeUiRecordingContract>()
            .add_systems(Update, update_runtime_ui_recording_contract)
            .add_observer(set_all_runtime_hud_visibility);
        for perspective in ["drive", "analysis", "drive"] {
            app.world_mut().resource_mut::<WorkbenchSnapshot>().replace(
                Some(lunco_workbench_core::PerspectiveId::new(perspective)),
                None,
                vec![],
                vec![],
                vec![],
                vec![],
                vec![],
            );
            app.update();
            let contract = app.world().resource::<RuntimeUiRecordingContract>();
            assert!(contract.error.is_none(), "{:?}", contract.error);
            assert_eq!(
                contract.required_namespaces.contains("capture-surface"),
                perspective == "drive"
            );
            assert_eq!(app.world().resource::<EngineExposures>().revision, revision);
        }
        for visible in [false, true] {
            app.world_mut()
                .trigger(lunco_workbench_core::SetAllHudVisibility(visible));
            app.update();
            let contract = app.world().resource::<RuntimeUiRecordingContract>();
            assert!(contract.error.is_none(), "{:?}", contract.error);
            assert_eq!(
                contract.required_namespaces.contains("capture-surface"),
                visible
            );
            assert_eq!(app.world().resource::<EngineExposures>().revision, revision);
        }
    }

    #[test]
    fn recording_candidates_obey_authored_gates_and_settings_before_mounting() {
        let mut surface: RuntimeUiSurfaceDefinition = serde_json::from_str(
            r#"{"id":"capture", "namespace":"capture-surface",
                "template":"ui/a.html", "stylesheet":"ui/a.css",
                "placement":{"mode":"viewport"}, "gate":"ready",
                "setting":"ui.telemetry", "setting_default":true}"#,
        )
        .unwrap();
        let mut exposures = EngineExposures::default();
        exposures.writer("capture-surface").visible(true);
        let mut gates = RuntimeUiGates::default();
        assert!(!runtime_surface_available(
            &surface, &exposures, None, None, None
        ));
        assert!(!runtime_surface_available(
            &surface,
            &exposures,
            None,
            Some(&gates),
            None
        ));
        gates.set("ready", true);
        // An eligible surface remains required before its retained root mounts.
        assert!(runtime_surface_available(
            &surface,
            &exposures,
            None,
            Some(&gates),
            None
        ));
        surface.setting_default = false;
        let mut state = RuntimeUiManifestState {
            manifest: Some(RuntimeUiManifest {
                surfaces: vec![surface.clone()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let visibility = |state: &RuntimeUiManifestState, gates: &RuntimeUiGates| {
            state.hud_visibility(&surface, &exposures, None, Some(gates), None)
        };
        assert!(!visibility(&state, &gates).visible());
        assert!(visibility(&state, &gates).available);
        state.set_hud_visibility("capture", Some(true)).unwrap();
        assert!(visibility(&state, &gates).visible());
        gates.set("ready", false);
        assert!(!visibility(&state, &gates).visible());
        gates.set("ready", true);
        state.set_hud_visibility("capture", Some(false)).unwrap();
        assert!(!visibility(&state, &gates).visible());
        state.set_hud_visibility("capture", None).unwrap();
        assert!(!visibility(&state, &gates).visible());
        surface.setting_default = true;
        exposures.writer("capture-surface").visible(false);
        assert!(!runtime_surface_available(
            &surface,
            &exposures,
            None,
            Some(&gates),
            None
        ));
    }

    #[test]
    fn manifest_accepts_viewport_dock_and_window_surfaces() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [
                    {
                        "id": "viewport",
                        "template": "ui/a.html",
                        "stylesheet": "ui/a.css",
                        "namespace": "a",
                        "placement": {"mode": "viewport"}
                    },
                    {
                        "id": "dock",
                        "template": "ui/b.html",
                        "stylesheet": "ui/b.css",
                        "namespace": "b",
                        "placement": {
                            "mode": "dock_panel",
                            "panel": "right_inspector",
                            "inset": 6.0
                        }
                    },
                    {
                        "id": "window",
                        "template": "ui/c.html",
                        "stylesheet": "ui/c.css",
                        "namespace": "c",
                        "setting": "ui.camera_status",
                        "interactive": true,
                        "draggable": true,
                        "resizable": true,
                        "resize_min_size": [180.0, 64.0],
                        "placement": {
                            "mode": "window",
                            "anchor": "bottom_right",
                            "offset": [-4.0, -8.0],
                            "width": 240.0,
                            "height": 80.0
                        }
                    }
                ]
            }"#,
        )
        .expect("manifest should parse");

        manifest.validate().expect("manifest should validate");
        assert_eq!(manifest.surfaces.len(), 3);
        assert!(matches!(
            manifest.surfaces[0].placement,
            RuntimeUiPlacementDefinition::Viewport
        ));
        assert!(manifest.surfaces[2].interactive);
        assert!(manifest.surfaces[2].draggable);
        assert!(manifest.surfaces[2].resizable);
        assert_eq!(manifest.surfaces[2].resize_min_size, Some([180.0, 64.0]));
        assert_eq!(
            manifest.surfaces[2].setting.as_deref(),
            Some("ui.camera_status")
        );
    }

    #[test]
    fn draggable_surfaces_require_window_placement() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [{
                    "id": "full-screen",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "full-screen",
                    "draggable": true,
                    "placement": {"mode": "viewport"}
                }]
            }"#,
        )
        .expect("JSON shape should parse");

        let error = manifest
            .validate()
            .expect_err("only window surfaces can be draggable");
        assert!(error.contains("must use window placement"));
    }

    #[test]
    fn resizable_surfaces_require_window_placement_and_valid_minimum_size() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [{
                    "id": "full-screen",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "full-screen",
                    "resizable": true,
                    "placement": {"mode": "viewport"}
                }]
            }"#,
        )
        .expect("JSON shape should parse");
        assert!(
            manifest
                .validate()
                .expect_err("only window surfaces can be resizable")
                .contains("must use window placement")
        );

        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [{
                    "id": "window",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "window",
                    "resizable": true,
                    "resize_min_size": [240.0, 121.0],
                    "placement": {
                        "mode": "window",
                        "anchor": "top_left",
                        "width": 240.0,
                        "height": 120.0
                    }
                }]
            }"#,
        )
        .expect("JSON shape should parse");
        assert!(
            manifest
                .validate()
                .expect_err("minimum size cannot exceed authored size")
                .contains("cannot exceed its authored size")
        );
    }

    #[test]
    fn modal_surfaces_require_interactive_viewport_placement() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [{
                    "id": "modal",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "modal",
                    "modal": true,
                    "dismiss_action": "dismiss",
                    "placement": {"mode": "viewport"}
                }]
            }"#,
        )
        .expect("modal JSON should parse");
        assert!(manifest.validate().is_err(), "modal must be interactive");

        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [{
                    "id": "modal",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "modal",
                    "interactive": true,
                    "modal": true,
                    "dismiss_action": "dismiss",
                    "placement": {
                        "mode": "window",
                        "anchor": "top_left",
                        "width": 200.0,
                        "height": 100.0
                    }
                }]
            }"#,
        )
        .expect("modal JSON should parse");
        assert!(
            manifest.validate().is_err(),
            "modal must use viewport placement"
        );
    }

    #[test]
    fn draggable_window_layout_is_clamped_to_live_target() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [{
                    "id": "window",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "window",
                    "draggable": true,
                    "placement": {
                        "mode": "window",
                        "anchor": "top_left",
                        "width": 240.0,
                        "height": 120.0
                    }
                }]
            }"#,
        )
        .expect("JSON shape should parse");
        manifest.validate().expect("window should validate");

        let surface = RuntimeUiSurface::from_definition(
            &manifest.surfaces[0],
            Handle::default(),
            Handle::default(),
            None,
        )
        .unwrap();
        let mut layouts = RuntimeSurfaceLayouts::default();
        layouts.set(
            "window",
            RuntimeSurfaceLayout {
                left: 10_000.0,
                top: 10_000.0,
                size: None,
            },
        );
        let window = Window::default();
        let placement =
            resolve_surface_placement(&surface, &layouts, None, None, Some(&window), 1.0)
                .expect("window placement should resolve");

        assert_eq!(placement.rect.size(), egui::vec2(240.0, 120.0));
        assert!(placement.rect.min.x >= 0.0);
        assert!(placement.rect.min.y >= 0.0);
        assert!(placement.rect.max.x <= window.width());
        assert!(placement.rect.max.y <= window.height());
    }

    #[test]
    fn resizable_window_restores_saved_dimensions_and_clamps_to_target() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [{
                    "id": "window",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "window",
                    "resizable": true,
                    "resize_min_size": [120.0, 80.0],
                    "placement": {
                        "mode": "window",
                        "anchor": "top_left",
                        "width": 240.0,
                        "height": 120.0
                    }
                }]
            }"#,
        )
        .expect("JSON shape should parse");
        manifest.validate().expect("window should validate");

        let surface = RuntimeUiSurface::from_definition(
            &manifest.surfaces[0],
            Handle::default(),
            Handle::default(),
            None,
        )
        .unwrap();
        let mut layouts = RuntimeSurfaceLayouts::default();
        layouts.set(
            "window",
            RuntimeSurfaceLayout {
                left: 30.0,
                top: 40.0,
                size: Some([360.0, 220.0]),
            },
        );
        let window = Window::default();
        let placement =
            resolve_surface_placement(&surface, &layouts, None, None, Some(&window), 1.0)
                .expect("window placement should resolve");

        assert_eq!(placement.rect.min, egui::pos2(30.0, 40.0));
        assert_eq!(placement.rect.size(), egui::vec2(360.0, 220.0));
    }

    #[test]
    fn drag_delta_is_applied_once_in_logical_pixels() {
        let current = egui::Rect::from_min_size(egui::pos2(16.0, 819.0), egui::vec2(224.0, 184.0));
        let dragged = resolve_dragged_surface_rect(
            current,
            Vec2::new(500.0, -330.0),
            Vec2::new(1707.0, 1035.0),
        );

        assert_eq!(dragged.min, egui::pos2(516.0, 489.0));
        assert_eq!(dragged.size(), egui::vec2(224.0, 184.0));
    }

    #[test]
    fn resize_delta_respects_minimum_and_target_edges() {
        let current = egui::Rect::from_min_size(egui::pos2(40.0, 50.0), egui::vec2(300.0, 200.0));
        let enlarged = resolve_resized_surface_rect(
            current,
            Vec2::new(100.0, 100.0),
            Vec2::new(180.0, 100.0),
            Vec2::new(800.0, 600.0),
        );
        assert_eq!(enlarged.min, egui::pos2(40.0, 50.0));
        assert_eq!(enlarged.size(), egui::vec2(400.0, 300.0));

        let reduced = resolve_resized_surface_rect(
            current,
            Vec2::new(-500.0, -400.0),
            Vec2::new(180.0, 100.0),
            Vec2::new(800.0, 600.0),
        );
        assert_eq!(reduced.size(), egui::vec2(180.0, 100.0));

        let at_edge = egui::Rect::from_min_size(egui::pos2(790.0, 590.0), egui::vec2(200.0, 100.0));
        let bounded = resolve_resized_surface_rect(
            at_edge,
            Vec2::new(1000.0, 1000.0),
            Vec2::new(120.0, 80.0),
            Vec2::new(800.0, 600.0),
        );
        assert_eq!(bounded.min, egui::pos2(680.0, 520.0));
        assert_eq!(bounded.max, egui::pos2(800.0, 600.0));
    }

    #[test]
    fn only_explicit_drag_handle_moves_its_draggable_surface_root() {
        let mut app = App::new();
        app.add_message::<RuntimeUiSurfaceDragged>()
            .add_message::<RuntimeUiSurfaceResized>()
            .add_message::<RuntimeUiSurfaceReset>()
            .init_resource::<RuntimeSurfaceLayouts>()
            .init_resource::<RuntimeUiDiagnostics>()
            .add_systems(Update, apply_runtime_ui_surface_interactions);
        app.world_mut().spawn((Window::default(), PrimaryWindow));

        let root = app
            .world_mut()
            .spawn((
                Node::default(),
                RuntimeUiSurface {
                    owner: RuntimeUiSurfaceOwner::Workspace,
                    overlay: false,
                    layout_id: "view-switcher".to_owned(),
                    title: None,
                    source: String::new(),
                    namespace: "view-switcher".to_owned(),
                    workspace: None,
                    active_workspace_page: None,
                    template: Handle::default(),
                    stylesheet: Handle::default(),
                    bindings: HashMap::new(),
                    base_collections: Vec::new(),
                    collections: Vec::new(),
                    visible_in_perspective: None,
                    gate: None,
                    setting: None,
                    setting_default: false,
                    interactive: true,

                    modal: false,
                    dismiss_action: None,
                    draggable: true,
                    resizable: false,
                    resize_min_size: Vec2::new(320.0, 200.0),
                    mounted: true,
                    presentation_ready: false,
                    presentation_visible: false,
                    presentation_generation: 0,
                    placement: RuntimeUiPlacement::Window {
                        anchor: RuntimeUiWindowAnchor::TopCenter,
                        region: RuntimeUiWindowRegion::Application,
                        offset: Vec2::ZERO,
                        width: 200.0,
                        height: 100.0,
                    },
                    has_projected_exposure: false,
                    applied_revision: 0,
                    applied_placement: Some(ResolvedRuntimeUiPlacement {
                        rect: egui::Rect::from_min_size(
                            egui::pos2(10.0, 20.0),
                            egui::vec2(200.0, 100.0),
                        ),
                    }),
                },
            ))
            .id();
        app.world_mut()
            .entity_mut(root)
            .observe(emit_runtime_ui_surface_drag);
        let button = app.world_mut().spawn(ChildOf(root)).id();
        let mut handle_tags = Tags::default();
        handle_tags.insert("ui_drag_handle".to_owned(), "true".to_owned());
        let handle = app.world_mut().spawn((handle_tags, ChildOf(root))).id();

        let drag = |entity| PointerDrag {
            entity,
            pointer: Pointer::new(
                PointerId::Mouse,
                Location {
                    target: NormalizedRenderTarget::None {
                        width: 0,
                        height: 0,
                    },
                    position: Vec2::ZERO,
                },
            ),
            button: PointerButton::Primary,
            distance: Vec2::new(12.0, 18.0),
            delta: Vec2::new(12.0, 18.0),
        };
        app.world_mut().trigger(drag(button));
        app.update();
        assert_eq!(
            app.world()
                .resource::<RuntimeSurfaceLayouts>()
                .get("view-switcher"),
            None,
            "a drag over a button or input must not move the whole surface"
        );

        app.world_mut().trigger(drag(handle));
        app.update();

        assert_eq!(
            app.world()
                .resource::<RuntimeSurfaceLayouts>()
                .get("view-switcher"),
            Some(RuntimeSurfaceLayout {
                left: 22.0,
                top: 38.0,
                size: None,
            })
        );
    }

    #[test]
    fn only_explicit_resize_handle_changes_resizable_surface_size() {
        let mut app = App::new();
        app.add_message::<RuntimeUiSurfaceDragged>()
            .add_message::<RuntimeUiSurfaceResized>()
            .add_message::<RuntimeUiSurfaceReset>()
            .init_resource::<RuntimeSurfaceLayouts>()
            .init_resource::<RuntimeUiDiagnostics>()
            .add_systems(Update, apply_runtime_ui_surface_interactions);
        app.world_mut().spawn((Window::default(), PrimaryWindow));

        let root = app
            .world_mut()
            .spawn((
                Node::default(),
                RuntimeUiSurface {
                    owner: RuntimeUiSurfaceOwner::Workspace,
                    overlay: false,
                    layout_id: "resizable-window".to_owned(),
                    title: None,
                    source: String::new(),
                    namespace: "resizable-window".to_owned(),
                    workspace: None,
                    active_workspace_page: None,
                    template: Handle::default(),
                    stylesheet: Handle::default(),
                    bindings: HashMap::new(),
                    base_collections: Vec::new(),
                    collections: Vec::new(),
                    visible_in_perspective: None,
                    gate: None,
                    setting: None,
                    setting_default: false,
                    interactive: true,
                    modal: false,
                    dismiss_action: None,
                    draggable: false,
                    resizable: true,
                    resize_min_size: Vec2::new(120.0, 80.0),
                    mounted: true,
                    presentation_ready: false,
                    presentation_visible: false,
                    presentation_generation: 0,
                    placement: RuntimeUiPlacement::Window {
                        anchor: RuntimeUiWindowAnchor::TopLeft,
                        region: RuntimeUiWindowRegion::Application,
                        offset: Vec2::ZERO,
                        width: 200.0,
                        height: 100.0,
                    },
                    has_projected_exposure: false,
                    applied_revision: 0,
                    applied_placement: Some(ResolvedRuntimeUiPlacement {
                        rect: egui::Rect::from_min_size(
                            egui::pos2(10.0, 20.0),
                            egui::vec2(200.0, 100.0),
                        ),
                    }),
                },
            ))
            .id();
        app.world_mut()
            .entity_mut(root)
            .observe(emit_runtime_ui_surface_resize);
        let body = app.world_mut().spawn(ChildOf(root)).id();
        let mut handle_tags = Tags::default();
        handle_tags.insert("ui_resize_handle".to_owned(), "true".to_owned());
        let handle = app.world_mut().spawn((handle_tags, ChildOf(root))).id();

        let drag = |entity| PointerDrag {
            entity,
            pointer: Pointer::new(
                PointerId::Mouse,
                Location {
                    target: NormalizedRenderTarget::None {
                        width: 0,
                        height: 0,
                    },
                    position: Vec2::ZERO,
                },
            ),
            button: PointerButton::Primary,
            distance: Vec2::new(12.0, 18.0),
            delta: Vec2::new(12.0, 18.0),
        };
        app.world_mut().trigger(drag(body));
        app.update();
        assert_eq!(
            app.world()
                .resource::<RuntimeSurfaceLayouts>()
                .get("resizable-window"),
            None,
            "ordinary panel content must not resize the surface"
        );

        app.world_mut().trigger(drag(handle));
        app.update();

        assert_eq!(
            app.world()
                .resource::<RuntimeSurfaceLayouts>()
                .get("resizable-window"),
            Some(RuntimeSurfaceLayout {
                left: 10.0,
                top: 20.0,
                size: Some([212.0, 118.0]),
            })
        );
    }

    #[test]
    fn new_collection_row_scrolls_its_outer_form_without_a_host_scroll_area() {
        let mut app = App::new();
        app.add_plugins(bevy_ui_widgets::ScrollAreaPlugin)
            .add_systems(
                Update,
                (
                    sync_runtime_ui_collection_scroll_areas,
                    scroll_runtime_ui_new_collection_rows_into_view,
                )
                    .chain(),
            );
        let scroll_area = app
            .world_mut()
            .spawn((
                Node {
                    overflow: Overflow {
                        y: bevy::ui::OverflowAxis::Scroll,
                        ..default()
                    },
                    ..default()
                },
                ComputedNode {
                    size: Vec2::new(200.0, 100.0),
                    content_size: Vec2::new(200.0, 400.0),
                    inverse_scale_factor: 1.0,
                    ..default()
                },
                UiGlobalTransform::from_xy(0.0, 0.0),
                bevy_ui_widgets::ScrollArea,
                ScrollPosition::default(),
            ))
            .id();
        let host = app
            .world_mut()
            .spawn((
                Node::default(),
                ComputedNode {
                    size: Vec2::new(200.0, 400.0),
                    content_size: Vec2::new(200.0, 400.0),
                    inverse_scale_factor: 1.0,
                    ..default()
                },
                UiGlobalTransform::from_xy(0.0, 150.0),
                RuntimeUiCollectionHost,
                ScrollPosition::default(),
                bevy_ui_widgets::ScrollArea,
                ChildOf(scroll_area),
            ))
            .id();
        let row = app
            .world_mut()
            .spawn((
                Node::default(),
                ComputedNode {
                    size: Vec2::new(200.0, 20.0),
                    inverse_scale_factor: 1.0,
                    ..default()
                },
                UiGlobalTransform::from_xy(0.0, 180.0),
                RuntimeUiCollectionRow {
                    host,
                    key: "last".to_owned(),
                    property_names: Vec::new(),
                },
                ChildOf(host),
            ))
            .id();
        app.world_mut()
            .entity_mut(host)
            .insert(RuntimeUiScrollIntoViewPending { target: row });

        app.update();

        assert!(
            app.world()
                .get::<bevy_ui_widgets::ScrollArea>(host)
                .is_none(),
            "a visible-overflow collection host must let wheel and reveal events reach its parent"
        );
        assert_eq!(
            app.world().get::<ScrollPosition>(scroll_area).unwrap().y,
            140.0,
            "the last row should be fully visible in the containing form"
        );
        assert!(
            app.world()
                .get::<RuntimeUiScrollIntoViewPending>(host)
                .is_none()
        );
    }

    #[test]
    fn runtime_ui_input_rect_uses_computed_control_geometry() {
        let node = ComputedNode {
            size: Vec2::new(80.0, 20.0),
            inverse_scale_factor: 0.5,
            ..Default::default()
        };
        let transform = UiGlobalTransform::from_xy(100.0, 60.0);

        assert_eq!(
            runtime_ui_input_rect(&node, &transform),
            Some(egui::Rect::from_min_max(
                egui::pos2(30.0, 25.0),
                egui::pos2(70.0, 35.0)
            ))
        );
    }

    #[test]
    fn viewport_surface_does_not_blanket_scene_input() {
        let mut app = App::new();
        app.init_resource::<ScenePickGate>();
        let root = app
            .world_mut()
            .spawn((
                Node::default(),
                RuntimeUiSurface {
                    owner: RuntimeUiSurfaceOwner::Workspace,
                    overlay: false,
                    layout_id: "hud".to_owned(),
                    title: None,
                    source: String::new(),
                    namespace: "hud".to_owned(),
                    workspace: None,
                    active_workspace_page: None,
                    template: Handle::default(),
                    stylesheet: Handle::default(),
                    bindings: HashMap::new(),
                    base_collections: Vec::new(),
                    collections: Vec::new(),
                    visible_in_perspective: None,
                    gate: None,
                    setting: None,
                    setting_default: false,
                    interactive: true,

                    modal: false,
                    dismiss_action: None,
                    draggable: false,
                    resizable: false,
                    resize_min_size: Vec2::new(320.0, 200.0),
                    mounted: true,
                    presentation_ready: false,
                    presentation_visible: false,
                    presentation_generation: 0,
                    placement: RuntimeUiPlacement::Viewport,
                    has_projected_exposure: false,
                    applied_revision: 0,
                    applied_placement: None,
                },
                Visibility::Visible,
            ))
            .id();
        let control = app
            .world_mut()
            .spawn((
                Node::default(),
                ComputedNode {
                    size: Vec2::new(80.0, 20.0),
                    inverse_scale_factor: 1.0,
                    ..Default::default()
                },
                UiGlobalTransform::from_xy(100.0, 60.0),
                InheritedVisibility::VISIBLE,
                OnUiPress(vec!["runtime_action".to_owned()]),
                ChildOf(root),
            ))
            .id();
        let decoration = app
            .world_mut()
            .spawn((
                Node::default(),
                ComputedNode {
                    size: Vec2::new(80.0, 20.0),
                    inverse_scale_factor: 1.0,
                    ..Default::default()
                },
                UiGlobalTransform::from_xy(200.0, 60.0),
                InheritedVisibility::VISIBLE,
                ChildOf(root),
            ))
            .id();
        app.add_systems(Update, register_runtime_ui_input_regions);
        app.update();

        assert_eq!(
            app.world().get::<Pickable>(control),
            Some(&Pickable::default())
        );
        assert!(app.world().get::<Pickable>(decoration).is_none());

        let mut gate = app.world_mut().remove_resource::<ScenePickGate>().unwrap();
        gate.mark_rendered();
        gate.resolve(EguiPointerState {
            hover_pos: Some(egui::pos2(0.0, 0.0)),
            ..Default::default()
        });
        assert!(gate.over_main_scene());

        gate.mark_rendered();
        gate.resolve(EguiPointerState {
            hover_pos: Some(egui::pos2(100.0, 60.0)),
            ..Default::default()
        });
        assert!(!gate.over_main_scene());
    }

    #[test]
    fn non_recording_surface_does_not_wait_for_render_acknowledgement() {
        let mut app = App::new();
        let mut exposures = EngineExposures::default();
        {
            let mut control = exposures.writer("control-hud");
            control.visible(true);
            control.property("value", "initial");
        }
        let initial_revision = exposures.revision;
        app.insert_resource(exposures)
            .init_resource::<RuntimeSurfaceLayouts>()
            .init_resource::<RuntimeUiDiagnostics>()
            .insert_resource(RuntimeUiManifestState {
                applied: Some(1),
                rebuild_pending: false,
                ..Default::default()
            });
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        let root = app
            .world_mut()
            .spawn((
                Node::default(),
                HtmlNode(Handle::default()),
                Styled::Inherited,
                InlineStyle::default(),
                TemplateProperties::default().with("value", "initial"),
                RuntimeUiSurface {
                    owner: RuntimeUiSurfaceOwner::Workspace,
                    overlay: false,
                    layout_id: "control-hud".to_owned(),
                    title: None,
                    source: String::new(),
                    namespace: "control-hud".to_owned(),
                    workspace: None,
                    active_workspace_page: None,
                    template: Handle::default(),
                    stylesheet: Handle::default(),
                    bindings: HashMap::new(),
                    base_collections: Vec::new(),
                    collections: Vec::new(),
                    visible_in_perspective: None,
                    gate: None,
                    setting: None,
                    setting_default: false,
                    interactive: false,

                    modal: false,
                    dismiss_action: None,
                    draggable: false,
                    resizable: false,
                    resize_min_size: Vec2::new(320.0, 200.0),
                    mounted: true,
                    // This surface is not part of the offline recording
                    // contract, so it must be visible before any render-world
                    // acknowledgement exists.
                    presentation_ready: false,
                    presentation_visible: false,
                    presentation_generation: 0,
                    placement: RuntimeUiPlacement::Viewport,
                    has_projected_exposure: true,
                    applied_revision: initial_revision,
                    applied_placement: None,
                },
                Visibility::Visible,
            ))
            .id();

        app.add_systems(Update, apply_runtime_ui_exposures);
        app.update();
        assert!(matches!(
            app.world().get::<Visibility>(root),
            Some(Visibility::Visible)
        ));

        app.world_mut()
            .resource_mut::<EngineExposures>()
            .writer("control-hud")
            .property("value", "updated");
        let updated_since = app.world_mut().change_tick();
        app.update();
        assert!(matches!(
            app.world().get::<Visibility>(root),
            Some(Visibility::Visible)
        ));
        // A live value update keeps the presentation lifecycle unchanged, so
        // it must not report a visibility or surface change downstream.
        let now = app.world().read_change_tick();
        let root_ref = app.world().entity(root);
        assert!(
            !root_ref
                .get_ref::<Visibility>()
                .unwrap()
                .last_changed()
                .is_newer_than(updated_since, now),
            "an unchanged visibility must not be rewritten"
        );
        assert!(
            !root_ref
                .get_ref::<RuntimeUiSurface>()
                .unwrap()
                .last_changed()
                .is_newer_than(updated_since, now),
            "a projection cache-key update must not mark the surface changed"
        );
        assert_eq!(
            root_ref.get::<RuntimeUiSurface>().unwrap().applied_revision,
            app.world().resource::<EngineExposures>().revision,
            "the projection still records the revision it applied"
        );
        assert_eq!(
            app.world()
                .get::<TemplateProperties>(root)
                .and_then(|properties| properties.get("value"))
                .map(String::as_str),
            Some("updated"),
            "the live value is still projected"
        );
    }

    #[test]
    fn presentation_generation_tracks_visibility_lifecycle_not_value_updates() {
        let mut surface = RuntimeUiSurface {
            owner: RuntimeUiSurfaceOwner::Workspace,
            overlay: false,
            layout_id: "recorded".to_owned(),
            title: None,
            source: String::new(),
            namespace: "recorded".to_owned(),
            workspace: None,
            active_workspace_page: None,
            template: Handle::default(),
            stylesheet: Handle::default(),
            bindings: HashMap::new(),
            base_collections: Vec::new(),
            collections: Vec::new(),
            visible_in_perspective: None,
            gate: None,
            setting: None,
            setting_default: false,
            interactive: false,

            modal: false,
            dismiss_action: None,
            draggable: false,
            resizable: false,
            resize_min_size: Vec2::new(320.0, 200.0),
            mounted: true,
            presentation_ready: true,
            presentation_visible: false,
            presentation_generation: 0,
            placement: RuntimeUiPlacement::Viewport,
            has_projected_exposure: true,
            applied_revision: 17,
            applied_placement: None,
        };
        let mut generation = RuntimeUiPresentationGeneration::default();

        generation.start_if_visible(&mut surface, false);
        assert_eq!(generation.next, 0);
        generation.start_if_visible(&mut surface, true);
        assert_eq!(generation.next, 1);
        assert_eq!(surface.presentation_generation, 1);

        // A live exposure update does not create a new render lifecycle.
        generation.start_if_visible(&mut surface, true);
        assert_eq!(generation.next, 1);
        generation.start_if_visible(&mut surface, false);
        generation.start_if_visible(&mut surface, true);
        assert_eq!(generation.next, 2);
        assert_eq!(surface.presentation_generation, 2);
    }

    #[test]
    fn mounted_surface_is_fully_despawned_when_exposure_or_user_visibility_turns_off() {
        for user_hidden in [false, true] {
            let mut app = App::new();
            let mut exposures = EngineExposures::default();
            {
                let mut terrain = exposures.writer("terrain-progress");
                terrain.visible(user_hidden);
            }
            let revision = exposures.revision;
            app.insert_resource(exposures)
                .init_resource::<RuntimeSurfaceLayouts>()
                .init_resource::<RuntimeUiDiagnostics>()
                .insert_resource(RuntimeUiManifestState {
                    applied: Some(1),
                    rebuild_pending: false,
                    hud_visibility_overrides: if user_hidden {
                        [("terrain-progress".to_owned(), false)].into()
                    } else {
                        HashMap::new()
                    },
                    ..Default::default()
                });
            app.world_mut().spawn((Window::default(), PrimaryWindow));
            let root = app
                .world_mut()
                .spawn((
                    Node::default(),
                    HtmlNode(Handle::default()),
                    Styled::Inherited,
                    InlineStyle::default(),
                    TemplateProperties::default(),
                    RuntimeUiSurface {
                        owner: RuntimeUiSurfaceOwner::Workspace,
                        overlay: false,
                        layout_id: "terrain-progress".to_owned(),
                        title: None,
                        source: String::new(),
                        namespace: "terrain-progress".to_owned(),
                        workspace: None,
                        active_workspace_page: None,
                        template: Handle::default(),
                        stylesheet: Handle::default(),
                        bindings: HashMap::new(),
                        base_collections: Vec::new(),
                        collections: Vec::new(),
                        visible_in_perspective: None,
                        gate: None,
                        setting: None,
                        setting_default: false,
                        interactive: false,

                        modal: false,
                        dismiss_action: None,
                        draggable: false,
                        resizable: false,
                        resize_min_size: Vec2::new(320.0, 200.0),
                        mounted: true,
                        presentation_ready: false,
                        presentation_visible: false,
                        presentation_generation: 0,
                        placement: RuntimeUiPlacement::Viewport,
                        has_projected_exposure: true,
                        applied_revision: revision,
                        applied_placement: None,
                    },
                    Visibility::Visible,
                ))
                .id();
            let child = app.world_mut().spawn((Node::default(), ChildOf(root))).id();
            let grandchild = app
                .world_mut()
                .spawn((Node::default(), ChildOf(child)))
                .id();

            app.add_systems(Update, apply_runtime_ui_exposures);
            app.update();

            assert!(app.world().get_entity(root).is_err());
            assert!(app.world().get_entity(child).is_err());
            assert!(app.world().get_entity(grandchild).is_err());
        }
    }

    #[test]
    fn retained_unmounted_surface_is_fully_despawned_when_exposure_turns_off() {
        let mut app = App::new();
        let mut exposures = EngineExposures::default();
        {
            let mut terrain = exposures.writer("terrain-progress");
            terrain.visible(false);
        }
        let revision = exposures.revision;
        app.insert_resource(exposures)
            .init_resource::<RuntimeSurfaceLayouts>()
            .init_resource::<RuntimeUiDiagnostics>()
            .insert_resource(RuntimeUiManifestState {
                applied: Some(1),
                rebuild_pending: false,
                ..Default::default()
            });
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        let root = app
            .world_mut()
            .spawn((
                Node::default(),
                HtmlNode(Handle::default()),
                Styled::Inherited,
                InlineStyle::default(),
                TemplateProperties::default(),
                RuntimeUiSurface {
                    owner: RuntimeUiSurfaceOwner::Workspace,
                    overlay: false,
                    layout_id: "terrain-progress".to_owned(),
                    title: None,
                    source: String::new(),
                    namespace: "terrain-progress".to_owned(),
                    workspace: None,
                    active_workspace_page: None,
                    template: Handle::default(),
                    stylesheet: Handle::default(),
                    bindings: HashMap::new(),
                    base_collections: Vec::new(),
                    collections: Vec::new(),
                    visible_in_perspective: None,
                    gate: None,
                    setting: None,
                    setting_default: false,
                    interactive: false,

                    modal: false,
                    dismiss_action: None,
                    draggable: false,
                    resizable: false,
                    resize_min_size: Vec2::new(320.0, 200.0),
                    mounted: false,
                    presentation_ready: false,
                    presentation_visible: false,
                    presentation_generation: 0,
                    placement: RuntimeUiPlacement::Viewport,
                    has_projected_exposure: true,
                    applied_revision: revision,
                    applied_placement: None,
                },
                Visibility::Visible,
            ))
            .id();

        app.add_systems(Update, apply_runtime_ui_exposures);
        app.update();

        assert!(
            app.world().get_entity(root).is_err(),
            "retained HUI state must not survive an exposure being withdrawn"
        );
    }

    #[test]
    fn window_placement_uses_logical_points_and_anchor_offset() {
        let window = Window::default();
        let placement = RuntimeUiPlacement::Window {
            anchor: RuntimeUiWindowAnchor::BottomRight,
            region: RuntimeUiWindowRegion::Application,
            offset: Vec2::new(-4.0, -8.0),
            width: 240.0,
            height: 80.0,
        };
        let resolved = resolve_placement(&placement, None, None, Some(&window), 1.0)
            .expect("default window has a render size");

        assert_eq!(resolved.rect.width(), 240.0);
        assert_eq!(resolved.rect.height(), 80.0);
        assert!(resolved.rect.max.x <= window.width());
        assert!(resolved.rect.max.y <= window.height());
    }

    fn window_with(physical: (u32, u32), scale_factor: f32) -> Window {
        Window {
            resolution: bevy::window::WindowResolution::new(physical.0, physical.1)
                .with_scale_factor_override(scale_factor),
            ..default()
        }
    }

    fn bottom_right_card() -> RuntimeUiPlacement {
        RuntimeUiPlacement::Window {
            anchor: RuntimeUiWindowAnchor::BottomRight,
            region: RuntimeUiWindowRegion::Application,
            offset: Vec2::new(-12.0, -12.0),
            width: 380.0,
            height: 480.0,
        }
    }

    #[test]
    fn interface_scale_makes_manifest_geometry_logical_points() {
        // 2560x1568 physical at a 1.0 system scale and a 2.0 interface scale:
        // a 1280x784-point target, and the card keeps its authored points.
        let window = window_with((2560, 1568), 1.0);
        let resolved = resolve_placement(&bottom_right_card(), None, None, Some(&window), 2.0)
            .expect("the window is a valid target");
        assert_eq!(resolved.rect.min, egui::pos2(888.0, 292.0));
        assert_eq!(resolved.rect.size(), egui::vec2(380.0, 480.0));
        assert_eq!(
            placement_physical_rect(resolved.rect, 2.0),
            egui::Rect::from_min_max(egui::pos2(1776.0, 584.0), egui::pos2(2536.0, 1544.0))
        );
    }

    #[test]
    fn system_scale_is_applied_once_at_interface_scale_one() {
        // OS scale 2, interface scale 1: a 380-point card is 760 physical
        // pixels, not 1520. UiScale carries only the operator multiplier.
        let window = window_with((2560, 1568), 2.0);
        let (scale, size) =
            logical_target_dimensions(None, Some(&window), 1.0).expect("valid window");
        assert_eq!(scale, 2.0);
        assert_eq!(size, Vec2::new(1280.0, 784.0));
        let resolved = resolve_placement(&bottom_right_card(), None, None, Some(&window), 1.0)
            .expect("the window is a valid target");
        assert_eq!(resolved.rect.size(), egui::vec2(380.0, 480.0));
        let physical = placement_physical_rect(resolved.rect, scale);
        assert_eq!(physical.size(), egui::vec2(760.0, 960.0));
        assert_eq!(physical.max, egui::pos2(2536.0, 1544.0));
    }

    #[test]
    fn system_and_interface_scale_compose_into_one_point_size() {
        // A 2x system scale and a 2x interface scale with the same product
        // resolve to identical points.
        let card = bottom_right_card();
        let system = resolve_placement(
            &card,
            None,
            None,
            Some(&window_with((2560, 1568), 2.0)),
            1.0,
        );
        let interface = resolve_placement(
            &card,
            None,
            None,
            Some(&window_with((2560, 1568), 1.0)),
            2.0,
        );
        assert_eq!(system, interface);
        let both = resolve_placement(
            &card,
            None,
            None,
            Some(&window_with((5120, 3136), 2.0)),
            2.0,
        );
        assert_eq!(both, system);
    }

    #[test]
    fn scaled_window_surface_shrinks_to_the_scaled_target() {
        // 1000x900 physical at 2x is 500x450 points: the 480-point card
        // shrinks to stay on screen instead of being clipped.
        let window = window_with((1000, 900), 1.0);
        let resolved = resolve_placement(&bottom_right_card(), None, None, Some(&window), 2.0)
            .expect("the window is a valid target");
        assert_eq!(resolved.rect.size(), egui::vec2(380.0, 450.0));
        assert!(resolved.rect.max.x <= 500.0 && resolved.rect.max.y <= 450.0);
        assert!(resolved.rect.min.x >= 0.0 && resolved.rect.min.y >= 0.0);
    }

    #[test]
    fn dock_panel_placement_divides_physical_rects_by_the_full_scale() {
        let mut rects = PanelRects::default();
        let panel = PanelId("right_inspector");
        rects.record(
            panel,
            lunco_viewport_core::PanelRect {
                origin: UVec2::new(400, 200),
                size: UVec2::new(1600, 1200),
            },
        );
        let placement = RuntimeUiPlacement::DockPanel { panel, inset: 8.0 };
        let window = window_with((2560, 1568), 1.0);
        let resolved = resolve_placement(&placement, Some(&rects), None, Some(&window), 2.0)
            .expect("the panel is measured");
        assert_eq!(resolved.rect.min, egui::pos2(208.0, 108.0));
        assert_eq!(resolved.rect.size(), egui::vec2(784.0, 584.0));
    }

    #[test]
    fn scaled_hit_rect_and_pointer_delta_share_ui_points() {
        // Bevy folds window scale (1) and UiScale (2) into one inverse scale.
        let node = ComputedNode {
            size: Vec2::new(200.0, 80.0),
            inverse_scale_factor: 0.5,
            ..Default::default()
        };
        let transform = UiGlobalTransform::from_xy(500.0, 300.0);
        let rect = runtime_ui_input_rect(&node, &transform).expect("visible node");
        assert_eq!(
            rect,
            egui::Rect::from_min_max(egui::pos2(200.0, 130.0), egui::pos2(300.0, 170.0))
        );
        // The unzoomed scene-label overlay sees the same control in window
        // points, which are physical pixels / window scale.
        assert_eq!(
            runtime_ui_rect_in_window_points(rect, &UiScale(2.0)),
            egui::Rect::from_min_max(egui::pos2(400.0, 260.0), egui::pos2(600.0, 340.0))
        );
        // A 100-window-point drag moves a surface 50 UI points: it follows
        // the pointer exactly on screen.
        assert_eq!(
            pointer_delta_in_ui_points(Vec2::new(100.0, -40.0), 2.0),
            Vec2::new(50.0, -20.0)
        );
    }

    #[test]
    fn interface_scale_reaches_bevy_ui_scale() {
        let mut app = App::new();
        app.insert_resource(UiScale(1.0))
            .insert_resource(lunco_workbench_core::presentation::InterfaceScale(2.0))
            .add_systems(Update, sync_ui_scale_from_interface_scale);
        app.update();
        assert_eq!(app.world().resource::<UiScale>().0, 2.0);
        app.world_mut()
            .resource_mut::<lunco_workbench_core::presentation::InterfaceScale>()
            .0 = f32::NAN;
        app.update();
        assert_eq!(app.world().resource::<UiScale>().0, 1.0);
        assert_eq!(live_ui_scale(None), 1.0);
        assert_eq!(live_ui_scale(Some(&UiScale(0.0))), 1.0);
    }

    #[test]
    fn zero_sized_target_uses_live_window_dimensions() {
        let window = Window::default();
        let placement = RuntimeUiPlacement::Window {
            anchor: RuntimeUiWindowAnchor::TopCenter,
            region: RuntimeUiWindowRegion::Application,
            offset: Vec2::new(0.0, 50.0),
            width: 350.0,
            height: 58.0,
        };
        let resolved = resolve_placement(
            &placement,
            None,
            Some(&ComputedUiRenderTargetInfo::default()),
            Some(&window),
            1.0,
        )
        .expect("the initialized window is a valid fallback target");

        assert_eq!(resolved.rect.min, egui::pos2(465.0, 50.0));
        assert_eq!(resolved.rect.size(), egui::vec2(350.0, 58.0));
    }

    #[test]
    fn oversized_window_surface_is_shrunk_and_kept_reachable() {
        let window = Window {
            resolution: bevy::window::WindowResolution::new(320, 180),
            ..Default::default()
        };
        let placement = RuntimeUiPlacement::Window {
            anchor: RuntimeUiWindowAnchor::TopCenter,
            region: RuntimeUiWindowRegion::Application,
            offset: Vec2::new(0.0, 34.0),
            width: 900.0,
            height: 232.0,
        };
        let resolved = resolve_placement(&placement, None, None, Some(&window), 1.0).unwrap();

        assert_eq!(
            resolved.rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(320.0, 180.0))
        );
    }

    #[test]
    fn authored_window_offset_cannot_push_surface_offscreen() {
        let window = Window {
            resolution: bevy::window::WindowResolution::new(320, 180),
            ..Default::default()
        };
        let placement = RuntimeUiPlacement::Window {
            anchor: RuntimeUiWindowAnchor::BottomRight,
            region: RuntimeUiWindowRegion::Application,
            offset: Vec2::new(400.0, -400.0),
            width: 120.0,
            height: 80.0,
        };
        let resolved = resolve_placement(&placement, None, None, Some(&window), 1.0).unwrap();

        assert!(resolved.rect.min.x >= 0.0);
        assert!(resolved.rect.min.y >= 0.0);
        assert!(resolved.rect.max.x <= 320.0);
        assert!(resolved.rect.max.y <= 180.0);
    }

    #[test]
    fn applied_placement_makes_manifest_bounds_authoritative() {
        let rect = egui::Rect::from_min_size(egui::pos2(12.0, 24.0), egui::vec2(224.0, 184.0));
        let mut node = Node::default();

        apply_placement(&mut node, rect);

        assert!(placement_is_applied(&node, rect));
        assert_eq!(node.min_width, Val::Px(224.0));
        assert_eq!(node.max_height, Val::Px(184.0));
        assert_eq!(node.overflow, Overflow::hidden());
    }

    #[test]
    fn dock_placement_uses_authoritative_panel_rect() {
        let mut rects = PanelRects::default();
        let panel = PanelId("right_inspector");
        rects.record(
            panel,
            lunco_viewport_core::PanelRect {
                origin: UVec2::new(800, 100),
                size: UVec2::new(400, 600),
            },
        );
        let window = Window::default();
        let placement = RuntimeUiPlacement::DockPanel { panel, inset: 10.0 };
        let resolved = resolve_placement(&placement, Some(&rects), None, Some(&window), 1.0)
            .expect("recorded dock panel should resolve");

        assert_eq!(resolved.rect.min, egui::pos2(810.0, 110.0));
        assert_eq!(resolved.rect.size(), egui::vec2(380.0, 580.0));
    }

    #[test]
    fn unknown_gate_is_closed_until_authored_by_the_host() {
        let mut gates = RuntimeUiGates::default();
        assert!(!gates.allows("not-yet-published"));
        gates.set("not-yet-published", true);
        assert!(gates.allows("not-yet-published"));
    }

    #[test]
    fn manifest_rejects_unknown_fields() {
        let error = serde_json::from_str::<RuntimeUiManifest>(
            r#"{
                "surfaces": [{
                    "id": "surface",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "surface",
                    "unexpected": true,
                    "placement": {"mode": "viewport"}
                }]
            }"#,
        )
        .expect_err("unknown manifest fields must be rejected");
        assert!(error.to_string().contains("unknown field"));
    }

    #[test]
    fn manifest_validation_rejects_duplicate_identity_and_accepts_authored_action() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [
                    {
                        "id": "same",
                        "template": "ui/a.html",
                        "stylesheet": "ui/a.css",
                        "namespace": "one",
                        "placement": {"mode": "viewport"}
                    },
                    {
                        "id": "same",
                        "template": "ui/b.html",
                        "stylesheet": "ui/b.css",
                        "namespace": "two",
                        "actions": [{"callback": "button", "action": "not.allowed"}],
                        "placement": {"mode": "viewport"}
                    }
                ]
            }"#,
        )
        .expect("JSON shape should parse");
        let error = manifest.validate().expect_err("identity must be unique");
        assert!(error.contains("duplicate runtime UI surface id"));

        let authored_action: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [{
                    "id": "action-surface",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "action-surface",
                    "actions": [{"callback": "button", "action": "not.allowed"}],
                    "placement": {"mode": "viewport"}
                }]
            }"#,
        )
        .expect("JSON shape should parse");
        authored_action
            .validate()
            .expect("Twin-authored semantic actions must be accepted");
    }

    #[test]
    fn workspace_selection_setting_uses_one_valid_page_id_and_falls_back_safely() {
        let pages = ["overview", "recipes", "materials"];
        assert_eq!(
            super::selected_workspace_page_id(pages.iter().copied(), Some("materials"), "overview"),
            "materials"
        );
        assert_eq!(
            super::selected_workspace_page_id(pages.iter().copied(), Some("unknown"), "overview"),
            "overview"
        );
        assert_eq!(
            super::selected_workspace_page_id(pages.iter().copied(), None, "overview"),
            "overview"
        );
    }

    #[test]
    fn authored_workspace_has_one_layout_owner_and_twin_scoped_pages() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [{
                    "id": "factory-workspace",
                    "template": "ui/workspace.html",
                    "stylesheet": "ui/workspace.css",
                    "namespace": "factory-workspace",
                    "workspace": {
                        "host": "workspace-page",
                        "default_page": "recipes",
                        "selection_setting": "factory.workspace_page",
                        "pages": [
                            {
                                "id": "recipes",
                                "label": "Recipes",
                                "template": "ui/recipes.html",
                                "stylesheet": "ui/recipes.css",
                                "namespace": "factory-recipes"
                            },
                            {
                                "id": "materials",
                                "label": "Materials",
                                "template": "ui/materials.html",
                                "stylesheet": "ui/materials.css",
                                "namespace": "factory-materials"
                            }
                        ]
                    },
                    "placement": {
                        "mode": "window",
                        "anchor": "top_left",
                        "offset": [254, 58],
                        "width": 900,
                        "height": 820
                    }
                }]
            }"#,
        )
        .expect("workspace manifest should parse");
        manifest.validate().expect("workspace contract is valid");
        let definition = &manifest.surfaces[0];
        let surface = RuntimeUiSurface::from_definition(
            definition,
            Handle::default(),
            Handle::default(),
            None,
        )
        .expect("page assets can be admitted without a server in this unit test");
        assert_eq!(surface.id(), "factory-workspace");
        assert_eq!(surface.namespace(), "factory-recipes");
        assert_eq!(surface.active_workspace_page.as_deref(), Some("recipes"));
        assert_eq!(surface.layout_id, "factory-workspace");

        let mixed_selection_error = {
            let mut invalid = manifest.clone();
            invalid.surfaces[0].workspace.as_mut().unwrap().pages[1].setting =
                Some("ui.factory_materials".to_owned());
            invalid
                .validate()
                .expect_err("one workspace must have one page-selection contract")
        };
        assert!(mixed_selection_error.contains("cannot combine a selection setting"));

        let error = {
            let mut invalid = manifest;
            invalid.surfaces[0].workspace.as_mut().unwrap().pages[1].namespace =
                "factory-recipes".to_owned();
            invalid
                .validate()
                .expect_err("page namespaces must be unique")
        };
        assert!(error.contains("duplicate runtime UI namespace"));
    }

    #[test]
    fn manifest_validation_rejects_unsafe_asset_path_and_bad_geometry() {
        let manifest: RuntimeUiManifest = serde_json::from_str(
            r#"{
                "surfaces": [{
                    "id": "surface",
                    "template": "../outside.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "surface",
                    "placement": {
                        "mode": "window",
                        "anchor": "top_left",
                        "width": 0.0,
                        "height": 10.0
                    }
                }]
            }"#,
        )
        .expect("JSON shape should parse");
        let error = manifest
            .validate()
            .expect_err("unsafe path must be rejected");
        assert!(error.contains("relative asset path"));
    }

    #[test]
    fn empty_exposure_text_does_not_reach_flair_as_css() {
        let mut properties = TemplateProperties::default().with("value", "previous");
        let mut style = InlineStyle::default();
        style.set("--ui-value", "previous");
        let mut properties_changed = false;
        let mut style_changed = false;

        apply_runtime_ui_property(
            "value",
            String::new(),
            true,
            &mut properties,
            &mut style,
            &mut properties_changed,
            &mut style_changed,
        );

        assert!(properties_changed);
        assert!(style_changed);
        assert_eq!(properties.get("value").map(String::as_str), Some(""));
        assert_eq!(style.get("--ui-value"), None);
    }
}
