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

pub(crate) fn authored_action_scope(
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

/// Bind one HUI callback name to a semantic runtime action.
pub(crate) fn register_action(
    functions: &mut HtmlFunctions,
    callback: impl Into<String>,
    action: String,
) {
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
pub(crate) const DYNAMIC_ACTION_CALLBACK: &str = "runtime_ui_authored_action";

pub(crate) fn register_dynamic_action(functions: &mut HtmlFunctions) {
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
    callbacks: Query<(), With<RuntimeUiPressCallbacks>>,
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
/// lifecycle decision. An open menu takes the key first.
pub(crate) fn dismiss_runtime_ui(
    keys: Res<ButtonInput<KeyCode>>,
    menus: Query<(), With<bevy_ui_widgets::MenuPopup>>,
    roots: Query<(Entity, &RuntimeUiSurface, &Visibility)>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    scene: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    exposures: Res<EngineExposures>,
    mut commands: Commands,
) {
    if !keys.just_pressed(KeyCode::Escape) || !menus.is_empty() {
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
