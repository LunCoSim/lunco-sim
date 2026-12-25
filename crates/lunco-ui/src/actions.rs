//! Authored buttons: the semantic actions a surface emits and how a press reaches the host.

use super::*;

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

/// Origin lifetime of semantic UI input. A deferred event cannot acquire the
/// next Twin or scene merely because its handler runs after a reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeUiActionScope {
    /// Workspace Twin active when input occurred, including no active Twin.
    pub owner_twin_id: Option<u64>,
    /// Optional scene target, independent of the UI's execution cadence.
    pub lifetime: lunco_core::InteractionLifetime,
    pub(crate) application: bool,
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
    pub(crate) fn application() -> Self {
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

/// The owner of the surface that holds `source` and the scope of its actions.
pub(crate) fn authored_action_origin(
    world: &bevy::ecs::world::DeferredWorld,
    source: Entity,
) -> Option<(RuntimeUiSurfaceOwner, RuntimeUiActionScope)> {
    let mut entity = source;
    loop {
        if let Some(surface) = world.get::<RuntimeUiSurface>(entity) {
            let scope = surface.action_scope(
                world.get_resource::<WorkspaceResource>(),
                world.get_resource::<lunco_core::SceneTransitionCoordinator>(),
                world.get_resource::<EngineExposures>(),
            );
            return Some((surface.owner, scope));
        }
        let parent = world.get::<ChildOf>(entity)?;
        entity = parent.parent();
    }
}

/// Bind one HUI callback name to a semantic runtime action.
pub(crate) fn register_action(
    functions: &mut HtmlFunctions,
    callback: impl Into<String>,
    action: String,
) {
    functions.register(
        callback,
        move |In(source): In<Entity>, mut world: bevy::ecs::world::DeferredWorld| {
            let Some((owner, scope)) = authored_action_origin(&world, source) else {
                return;
            };
            let action = RuntimeUiAction {
                scope,
                action: action.clone(),
                source,
                parameters: HookValue::Map(Vec::new()),
            };
            emit_action(&mut world, owner, action);
        },
    );
}

/// Bind the HUI `tag:action` convention once. The action value is a
/// dynamic template property, so Twin/Rhai can choose it without adding a
/// manifest callback or a Rust enum arm.
pub(crate) const DYNAMIC_ACTION_CALLBACK: &str = "runtime_ui_authored_action";

pub(crate) fn register_dynamic_action(functions: &mut HtmlFunctions) {
    functions.register(
        DYNAMIC_ACTION_CALLBACK,
        |In(source): In<Entity>, mut world: bevy::ecs::world::DeferredWorld| {
            emit_authored_action(&mut world, source, "action", Vec::new());
        },
    );
}

/// Emit the action an element names in its tag `name`, with the element's tags
/// and form and `more` as parameters.
pub(crate) fn emit_authored_action(
    world: &mut bevy::ecs::world::DeferredWorld,
    source: Entity,
    name: &str,
    more: Vec<(String, HookValue)>,
) {
    let Some(tags) = world.get::<Tags>(source) else {
        return;
    };
    let action = tags.tags().get(name).cloned().unwrap_or_default();
    let command = tags.tags().get("command").filter(|_| name == "action");
    let Some((owner, scope)) = authored_action_origin(world, source) else {
        return;
    };
    let form_id = tags.tags().get("ui_form").map(String::as_str);
    let form_values = form_id.and_then(|form_id| {
        world
            .get_resource::<RuntimeUiForms>()
            .and_then(|forms| forms.form_in_scope(&scope, form_id))
            .map(|form| &form.values)
    });
    let mut parameters = runtime_ui_action_parameters(tags, form_values);
    if let HookValue::Map(fields) = &mut parameters {
        fields.extend(more);
    }
    if let Some(command) = command {
        let catalog = world.get_resource::<RuntimeUiCommandCatalog>();
        let command = RuntimeUiCommand {
            scope,
            command: command.clone(),
            parameters: commands::command_parameters(catalog, command, tags, &parameters),
            source,
        };
        world.trigger(command);
        return;
    }
    let action = RuntimeUiAction {
        scope,
        action,
        source,
        parameters,
    };
    emit_action(world, owner, action);
}

/// An element whose `tag:ui_drag_action` is emitted when a drag starts on it.
#[derive(Component)]
pub(crate) struct DragAction;

/// Let the elements that name a `ui_drag_action` be dragged.
pub(crate) fn sync_drag_actions(
    mut commands: Commands,
    elements: Query<(Entity, &Tags), (Changed<Tags>, Without<DragAction>)>,
) {
    for (entity, tags) in &elements {
        if tags.tags().contains_key("ui_drag_action") {
            commands
                .entity(entity)
                .try_insert((DragAction, Pickable::default()))
                .observe(begin_drag_action);
        }
    }
}

fn begin_drag_action(
    mut event: On<bevy::picking::events::PointerDragStart>,
    mut world: bevy::ecs::world::DeferredWorld,
) {
    if event.button == PointerButton::Primary {
        event.propagate(false);
        emit_authored_action(&mut world, event.entity, "ui_drag_action", Vec::new());
    }
}

/// Bridge HUI's namespaced HTML class tag to Flair's retained class list.
/// Plain `class="..."` is parsed as a Flair style attribute by HUI, so
/// runtime-authored templates use `tag:class="..."` for CSS selectors.
pub(crate) fn sync_runtime_ui_html_classes(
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

pub(crate) fn runtime_ui_action_parameters(
    tags: &Tags,
    form_values: Option<&BTreeMap<String, String>>,
) -> HookValue {
    let mut fields = tags
        .tags()
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "action" | "class"))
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

/// HUI supplies callback names; the runtime owns event-driven press delivery.
/// A press and release in the same frame must still invoke the callback once.
#[derive(Component)]
pub(crate) struct RuntimeUiPressCallbacks(pub(crate) Vec<String>);

pub(crate) fn dispatch_runtime_ui_press(
    mut press: On<bevy::picking::events::PointerPress>,
    callbacks: Query<(), (With<RuntimeUiPressCallbacks>, Without<table::TreeRow>)>,
    mut commands: Commands,
) {
    if press.button != PointerButton::Primary || !callbacks.contains(press.entity) {
        return;
    }
    press.propagate(false);
    commands.trigger(accessibility::ActivateControl(press.entity));
}

/// Route Escape through the same authored semantic action path as a button.
/// The runtime owns only the key-to-dismiss primitive; Rhai owns the resulting
/// lifecycle decision. The system layer takes the key first, then an open menu.
pub(crate) fn dismiss_runtime_ui(
    keys: Res<ButtonInput<KeyCode>>,
    menus: Query<Entity, With<bevy_ui_widgets::MenuPopup>>,
    parents: Query<&ChildOf>,
    roots: Query<(Entity, &RuntimeUiSurface, &Visibility)>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    scene: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    exposures: Res<EngineExposures>,
    mut commands: Commands,
) {
    if !keys.just_pressed(KeyCode::Escape) {
        return;
    }
    let dismissible = || {
        roots.iter().filter(|(_, surface, visibility)| {
            surface.dismiss_action.is_some() && matches!(*visibility, Visibility::Visible)
        })
    };
    // One modal system surface shows at a time, above the others. Escape in a
    // popup of the surface closes the popup only.
    let system = dismissible()
        .filter(|(_, surface, _)| surface.owner == RuntimeUiSurfaceOwner::System)
        .max_by_key(|(_, surface, _)| surface.modal);
    if system.is_some_and(|(root, ..)| {
        menus
            .iter()
            .any(|menu| parents.iter_ancestors(menu).any(|parent| parent == root))
    }) {
        return;
    }
    let Some((source, surface, _)) = system.or_else(|| dismissible().find(|_| menus.is_empty()))
    else {
        return;
    };
    let Some(action) = surface.dismiss_action.clone() else {
        return;
    };
    let scope = surface.action_scope(workspace.as_deref(), scene.as_deref(), Some(&exposures));
    let owner = surface.owner;
    commands.queue(move |world: &mut World| {
        let action = RuntimeUiAction {
            scope,
            action,
            source,
            parameters: HookValue::Map(Vec::new()),
        };
        emit_action(&mut world.into(), owner, action);
    });
}
