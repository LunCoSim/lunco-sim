//! Editing and dispatch of the shared input bindings.
//!
//! `assets/ui/keybindings.html` shows the `input_keybindings` namespace that
//! `keybindings_panel` fills and edits the application form of the same name.
//! The commands here change the bindings; `dispatch_bindings` runs them.

use super::*;
use lunco_hooks::HookValue;
use lunco_input_core::{
    ActiveInputBindings, CommandBindingArgument, CommandBindingValue, CommandKeyBinding,
    InputBindingsSettings,
};

/// Panel id, exposure namespace and form id.
pub(super) const KEYBINDINGS: &str = "input_keybindings";
pub(super) const PANEL: PanelId = PanelId(KEYBINDINGS);

/// Set an application input intent's physical key alternatives. Empty keys
/// explicitly unbind the intent; restore defaults through the settings owner.
#[lunco_core::Command(default, window)]
pub struct SetInputIntentBinding {
    pub intent: String,
    /// Alternatives, each using a single physical key. Use command chords for commands.
    pub keys: Vec<KeyCode>,
}

/// Set a named application command shortcut, including its typed arguments and
/// text-editing eligibility. Empty keys explicitly unbind the shortcut.
#[lunco_core::Command(default, window)]
pub struct SetCommandKeyBinding {
    pub id: String,
    pub keys: Vec<KeyCode>,
    pub command: String,
    pub arguments: Vec<CommandBindingArgument>,
    pub allow_in_text: bool,
}

/// Give an intent new keys, taking them from whatever used them.
pub(super) fn apply_intent(
    settings: &mut ResMut<InputBindingsSettings>,
    commands: &mut Commands,
    intent: &str,
    keys: Vec<KeyCode>,
) -> Result<(), String> {
    let mut change = InputBindingsSettings::default();
    change.bindings.insert(intent.to_owned(), keys);
    apply_change(settings, commands, &change)
}

fn apply_change(
    settings: &mut ResMut<InputBindingsSettings>,
    commands: &mut Commands,
    change: &InputBindingsSettings,
) -> Result<(), String> {
    change.validate_section()?;
    let (resolved, conflicts) = settings.resolve_overrides(change);
    resolved.validate_section()?;
    lunco_input_core::report_binding_collisions(
        "Global keybinding reassigned",
        &conflicts,
        commands,
    );
    settings.set_if_neq(resolved);
    Ok(())
}

/// What a command shortcut is checked against.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct CommandChecks<'w> {
    types: Res<'w, AppTypeRegistry>,
    entities: Res<'w, lunco_api::ApiEntityRegistry>,
}

/// Save a command shortcut once its command accepts the parameters.
pub(super) fn apply_command(
    settings: &mut ResMut<InputBindingsSettings>,
    commands: &mut Commands,
    checks: &CommandChecks,
    id: &str,
    binding: CommandKeyBinding,
) -> Result<(), String> {
    {
        let registry = checks.types.read();
        let registration =
            lunco_api::discovery::find_api_command(&registry, &binding.command, None)
                .map_err(|error| error.message(&binding.command))?;
        lunco_api::executor::validate_command_params_value(
            &binding.command,
            &parameters(&binding),
            registration,
            &registry,
            &checks.entities,
        )?;
    }
    let mut change = InputBindingsSettings::default();
    change.command_bindings.insert(id.to_owned(), binding);
    apply_change(settings, commands, &change)
}

#[on_command(SetInputIntentBinding)]
fn set_intent(
    trigger: On<SetInputIntentBinding>,
    mut settings: ResMut<InputBindingsSettings>,
    mut commands: Commands,
    mut ui_error: ResMut<BindingUiError>,
) -> Result<Ack, String> {
    let result = apply_intent(
        &mut settings,
        &mut commands,
        &trigger.intent,
        trigger.keys.clone(),
    );
    ui_error.0 = result.as_ref().err().cloned();
    result.map(|()| Ack::new(OpId::new()))
}

fn parameters(binding: &CommandKeyBinding) -> HookValue {
    HookValue::Map(
        binding
            .arguments
            .iter()
            .map(|argument| {
                (
                    argument.name.clone(),
                    match &argument.value {
                        CommandBindingValue::Text(value) => HookValue::Str(value.clone()),
                        CommandBindingValue::Bool(value) => HookValue::Bool(*value),
                        CommandBindingValue::Int(value) => HookValue::Int(*value),
                        CommandBindingValue::UInt(value) => HookValue::UInt(*value),
                        CommandBindingValue::Float(value) => HookValue::Float(*value),
                    },
                )
            })
            .collect(),
    )
}

#[on_command(SetCommandKeyBinding)]
fn set_command(
    trigger: On<SetCommandKeyBinding>,
    mut settings: ResMut<InputBindingsSettings>,
    checks: CommandChecks,
    mut commands: Commands,
    mut ui_error: ResMut<BindingUiError>,
) -> Result<Ack, String> {
    let binding = CommandKeyBinding {
        keys: trigger.keys.clone(),
        command: trigger.command.clone(),
        arguments: trigger.arguments.clone(),
        allow_in_text: trigger.allow_in_text,
    };
    let result = apply_command(&mut settings, &mut commands, &checks, &trigger.id, binding);
    ui_error.0 = result.as_ref().err().cloned();
    result.map(|()| Ack::new(OpId::new()))
}

lunco_core::register_commands!(set_intent, set_command);

/// Why the last change or shortcut was refused, for the panel.
#[derive(Resource, Default)]
pub(super) struct BindingUiError(pub(super) Option<String>);

#[derive(Resource, Default)]
struct PendingBindings(Vec<(u64, String)>);
impl lunco_core::SceneResource for PendingBindings {}

fn report_outcomes(
    results: Res<CommandResults>,
    mut pending: ResMut<PendingBindings>,
    mut error: ResMut<BindingUiError>,
    mut commands: Commands,
) {
    pending.0.retain(|(id, label)| {
        let message = match results.get(*id) {
            Some(CommandOutcome::Rejected(reason)) => Some(format!("Shortcut {label}: {reason}")),
            Some(CommandOutcome::Failed(reason)) => Some(format!("Shortcut {label}: {reason}")),
            Some(CommandOutcome::Succeeded(_)) => return false,
            Some(CommandOutcome::Pending) | None => return true,
        };
        if let Some(message) = message {
            error.0 = Some(message.clone());
            commands.trigger(lunco_telemetry_core::TelemetryEvent {
                name: "keybinding-command-rejected".into(),
                source: 0,
                severity: lunco_telemetry_core::Severity::Warning,
                data: lunco_telemetry_core::TelemetryValue::String(message),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            });
        }
        false
    });
}

/// Typed API dispatch retains the existing reflection, ownership and outcome gates.
fn dispatch_bindings(
    recording: Query<(), With<lunco_ui::RuntimeUiShortcutRecording>>,
    retained_ui: Option<Res<lunco_control_core::RetainedUiKeyboard>>,
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<ActiveInputBindings>,
    mut contexts: EguiContexts,
    mut ids: ResMut<lunco_api::executor::ApiIdCounter>,
    mut pending: ResMut<PendingBindings>,
    mut commands: Commands,
) {
    if !recording.is_empty() {
        return;
    }
    let in_text = retained_ui.is_some_and(|keyboard| keyboard.captured)
        || contexts
            .ctx_mut()
            .ok()
            .is_some_and(|context| context.egui_wants_keyboard_input());
    for (name, binding) in &bindings.command_bindings {
        if (!in_text || binding.allow_in_text)
            && lunco_input_core::chord_just_pressed(&binding.keys, &keys)
        {
            let id = ids.next_id();
            pending.0.push((id, name.clone()));
            commands.trigger(lunco_api::executor::ApiCommandEvent {
                command: binding.command.clone(),
                params: parameters(binding),
                id,
                correlation_id: None,
                origin: Some(lunco_core::CommandOrigin::LocalUser {
                    session_id: lunco_command_contracts::SessionId::LOCAL,
                }),
            });
        }
    }
}

/// The names of every command a shortcut can run.
#[derive(Resource, Default)]
pub(super) struct CommandCatalog(pub(super) Vec<String>);

fn prepare_catalog(types: Res<AppTypeRegistry>, mut catalog: ResMut<CommandCatalog>) {
    catalog.0 = lunco_api::discovery::discover_commands(&types.read(), None)
        .into_iter()
        .map(|command| command.name)
        .collect();
}

pub(super) fn install(app: &mut App) {
    lunco_api::ensure_command_core(app);
    app.init_resource::<lunco_api::ApiQueryRegistry>()
        .init_resource::<lunco_api::ApiVisibility>();
    register_all_commands(app);
    app.init_resource::<BindingUiError>()
        .register_perspective_help(
            PerspectiveId::new("input_settings"),
            lunco_workbench_help_ui::PerspectiveHelp {
                shortcuts: vec![],
                mouse: vec![
                    lunco_workbench_help_ui::HelpMouse {
                        interaction: "Edit",
                        description: "Change an action's keys, then save it as a global shortcut",
                    },
                    lunco_workbench_help_ui::HelpMouse {
                        interaction: "Record key / Record shortcut",
                        description: "Press the keys to assign instead of typing their names",
                    },
                    lunco_workbench_help_ui::HelpMouse {
                        interaction: "Unbind",
                        description: "Remove the keys from an action",
                    },
                    lunco_workbench_help_ui::HelpMouse {
                        interaction: "Restore default",
                        description: "Return a changed shortcut to its default keys",
                    },
                ],
            },
        );
    app.add_observer(
        |event: On<lunco_workspace::TwinClosed>, mut error: ResMut<BindingUiError>| {
            if event.was_active {
                error.0 = None;
            }
        },
    );
    use lunco_core::AppSceneExt;
    app.init_scene_resource::<PendingBindings>()
        .add_systems(Update, report_outcomes);
    app.world_mut()
        .resource_mut::<WorkbenchMenuRegistry>()
        .register_settings_submenu("Keybindings", |ui, ctx| {
            if ui.button("Edit keybindings…").clicked() {
                ctx.trigger(FocusPanel {
                    id: PANEL.as_str().into(),
                });
                ui.close();
            }
        });
    super::keybindings_panel::install(app);
    app.init_resource::<CommandCatalog>()
        .add_systems(Startup, prepare_catalog)
        .add_systems(Update, dispatch_bindings);
    #[cfg(feature = "api")]
    {
        app.init_resource::<lunco_api::ApiQueryRegistry>();
        app.world_mut()
            .resource_mut::<lunco_api::ApiQueryRegistry>()
            .register(InspectBindings);
    }
}

#[cfg(feature = "api")]
struct InspectBindings;
#[cfg(feature = "api")]
impl lunco_api::ApiQueryProvider for InspectBindings {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "InspectInputBindings"
    }
    fn execute(&self, world: &World, _: &HookValue) -> lunco_api::ApiQueryResult {
        use lunco_api_core::api_value;
        let global = world.resource::<InputBindingsSettings>();
        let active = world.resource::<ActiveInputBindings>();
        // One row per intent bound to single keys, multi-key chords or both.
        let intents = |settings: &InputBindingsSettings| {
            let names: std::collections::BTreeSet<&String> = settings
                .bindings
                .keys()
                .chain(settings.key_chords.keys())
                .collect();
            names
                .into_iter()
                .map(|name| {
                    let keys: Vec<String> = settings
                        .bindings
                        .get(name)
                        .into_iter()
                        .flatten()
                        .map(|key| format!("{key:?}"))
                        .collect();
                    let chords: Vec<Vec<String>> = settings
                        .key_chords
                        .get(name)
                        .into_iter()
                        .flatten()
                        .map(|chord| chord.iter().map(|key| format!("{key:?}")).collect())
                        .collect();
                    api_value!({"name": name.clone(), "keys": keys, "chords": chords})
                })
                .collect::<Vec<_>>()
        };
        let bindings = |settings: &InputBindingsSettings| {
            settings.command_bindings.iter().map(|(id, binding)| api_value!({"id": id.clone(), "command": binding.command.clone(), "keys": binding.keys.iter().map(|key| format!("{key:?}")).collect::<Vec<_>>(), "parameters": parameters(binding)})).collect::<Vec<_>>()
        };
        let conflicts: Vec<_> = world.resource::<lunco_input_core::InputBindingConflicts>().0.iter().map(|conflict| api_value!({"chord": conflict.chord.clone(), "winner": conflict.winner.clone(), "displaced": conflict.displaced.clone()})).collect();
        let notices: Vec<_> = world
            .get_resource::<lunco_status_core::status_bus::StatusBus>()
            .map(|bus| {
                bus.history()
                    .filter(|event| event.message.contains("input-binding-collision"))
                    .map(|event| event.message.clone())
                    .collect()
            })
            .unwrap_or_default();
        Ok(Some(
            api_value!({"global_intents": intents(global), "effective_intents": intents(active), "global_commands": bindings(global), "effective_commands": bindings(active), "collisions": conflicts, "recent_events": notices}),
        ))
    }
}
