//! Actions of runtime-authored HTML surfaces, decided by Rhai.
//!
//! `lunco-ui` turns a press into a [`RuntimeUiAction`] and knows no meaning for
//! it. This crate hands the action to the `on_action` hook of the `runtime_ui`
//! tool, whose policy issues typed commands or forwards the action to its Twin.
//! An application that gives some actions a meaning of its own observes
//! [`RuntimeUiAction`] and calls [`run_action_policy`] for the rest; any other
//! application adds [`RuntimeUiPolicyPlugin`].
//!
//! A control that names a command instead raises a [`RuntimeUiCommand`], which
//! this crate runs for the user; [`RuntimeUiCommandCatalog`] holds the commands
//! of this application, which `lunco-ui` checks such controls against.
//!
//! An action ends with the outcome of the command its policy returns. A failure
//! of it, or of a control's own command, is shown to the user as a notification,
//! so no button fails silently.

use std::collections::BTreeMap;

use bevy::prelude::*;
use lunco_core::{CommandOutcome, CommandResults, InteractionLifetime, SceneTransitionCoordinator};
use lunco_hooks::HookValue;
use lunco_notifications_core::{NotificationSurfacePlugin, ShowNotification};
use lunco_scripting_bridge_core::{ToolHookBinding, ToolHookBindingRetention};
use lunco_scripting_rhai_runtime::commands::RunRhaiToolHook;
use lunco_telemetry_core::TelemetryValue;
use lunco_tools::ToolRegistry;
use lunco_ui::{RuntimeUiAction, RuntimeUiCommand, RuntimeUiCommandCatalog};

const TOOL: &str = "runtime_ui";
const HOOK: &str = "on_action";

/// Runs the policy for every action.
pub struct RuntimeUiPolicyPlugin;

impl Plugin for RuntimeUiPolicyPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(ActionOutcomesPlugin)
            .add_observer(on_runtime_ui_action);
    }
}

/// Follows the actions handed to [`run_action_policy`] and the commands that
/// controls run, and shows those that fail.
pub struct ActionOutcomesPlugin;

impl Plugin for ActionOutcomesPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(NotificationSurfacePlugin)
            .init_resource::<RunningActions>()
            .add_observer(on_runtime_ui_command)
            .add_systems(PostStartup, publish_command_catalog)
            .add_systems(
                Update,
                report_failed_actions.run_if(|running: Res<RunningActions>| !running.0.is_empty()),
            );
    }
}

/// Command ids of the actions whose outcome is not known yet.
#[derive(Resource, Default)]
struct RunningActions(Vec<u64>);

fn report_failed_actions(
    mut running: ResMut<RunningActions>,
    mut results: ResMut<CommandResults>,
    mut commands: Commands,
) {
    running.0.retain(|id| {
        if matches!(results.get(*id), Some(CommandOutcome::Pending)) {
            return true;
        }
        match results.take(*id) {
            Some(CommandOutcome::Failed(reason)) => {
                report_runtime_ui_failure(&mut commands, &reason);
            }
            Some(CommandOutcome::Rejected(reason)) => {
                report_runtime_ui_failure(&mut commands, &reason.to_string());
            }
            _ => {}
        }
        false
    });
}

/// Give `lunco-ui` the commands of this application, to check the controls
/// that name one.
fn publish_command_catalog(
    registry: Res<AppTypeRegistry>,
    visibility: Option<Res<lunco_api::ApiVisibility>>,
    mut catalog: ResMut<RuntimeUiCommandCatalog>,
) {
    let commands = lunco_api::discover_commands(&registry.read(), visibility.as_deref());
    catalog.set(commands.into_iter().map(|command| {
        let fields = command.fields.into_iter();
        (
            command.name,
            fields.map(|field| (field.name, field.type_name)).collect(),
        )
    }));
}

/// Run the command a control names, for the user.
fn on_runtime_ui_command(
    trigger: On<RuntimeUiCommand>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    scene: Option<Res<SceneTransitionCoordinator>>,
    mut commands: Commands,
) {
    let command = trigger.event();
    if let Err(error) = command
        .scope
        .validate(workspace.as_deref(), scene.as_deref())
    {
        warn!("[runtime-ui] {error}");
        return;
    }
    match command.parameters.clone() {
        Ok(parameters) => {
            let name = command.command.clone();
            commands.queue(move |world: &mut World| {
                let id = lunco_api::executor::submit_named_user_command(world, name, parameters);
                world.resource_mut::<RunningActions>().0.push(id);
            });
        }
        Err(fault) => report_runtime_ui_failure(&mut commands, &fault),
    }
}

fn on_runtime_ui_action(
    trigger: On<RuntimeUiAction>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    scene: Option<Res<SceneTransitionCoordinator>>,
    tools: Res<ToolRegistry>,
    mut commands: Commands,
) {
    let action = trigger.event();
    if let Err(error) = action
        .scope
        .validate(workspace.as_deref(), scene.as_deref())
    {
        warn!("[runtime-ui] {error}");
        return;
    }
    if !action.action.trim().is_empty() {
        run_action_policy(&mut commands, action, &tools, scene.as_deref());
    }
}

/// Hand one validated action to the policy, for as long as its scope lives.
pub fn run_action_policy(
    commands: &mut Commands,
    action: &RuntimeUiAction,
    tools: &ToolRegistry,
    scene: Option<&SceneTransitionCoordinator>,
) {
    let owner_twin_id = action.scope.owner_twin_id;
    let arguments = policy_arguments(
        action.scope.surface_owner().is_application(),
        &action.action,
        &action.parameters,
    );
    let request = arguments.and_then(|args| {
        let (tool, hook) = (TOOL.to_owned(), HOOK.to_owned());
        let retention = ToolHookBindingRetention::Invocation;
        let binding = match action.scope.lifetime {
            InteractionLifetime::Owner => {
                ToolHookBinding::for_owner(tools, tool, hook, owner_twin_id, retention)
            }
            InteractionLifetime::Scene(_) => {
                ToolHookBinding::for_scene(tools, tool, hook, owner_twin_id, retention, scene)
            }
        }?;
        Ok((binding, args))
    });
    match request {
        Ok((binding, args)) => commands.queue(move |world: &mut World| {
            let call = RunRhaiToolHook {
                binding: Some(binding),
                tool: TOOL.to_owned(),
                hook: HOOK.to_owned(),
                args,
                owner_twin_id,
            };
            let id = lunco_api::executor::submit_user_command(world, call);
            world.resource_mut::<RunningActions>().0.push(id);
        }),
        Err(error) => report_runtime_ui_failure(commands, &error),
    }
}

/// Tell the user that an action could not be carried out.
pub fn report_runtime_ui_failure(commands: &mut Commands, message: &str) {
    warn!("[runtime-ui] {message}");
    commands.trigger(ShowNotification {
        text: message.to_owned(),
        kind: "warn".to_owned(),
        secs: 0.0,
    });
}

/// The policy's context: `action`, `parameters` and `application`, whether the
/// application owns the surface, so that no Twin can be meant.
fn policy_arguments(
    application: bool,
    action: &str,
    parameters: &HookValue,
) -> Result<TelemetryValue, String> {
    let path = "runtime.ui.action.parameters";
    if !matches!(parameters, HookValue::Map(_)) {
        return Err(format!(
            "{path} must be a map, got {}",
            parameters.type_name()
        ));
    }
    Ok(TelemetryValue::Map(BTreeMap::from([
        (
            "action".to_owned(),
            TelemetryValue::String(action.to_owned()),
        ),
        ("application".to_owned(), TelemetryValue::Bool(application)),
        ("parameters".to_owned(), policy_value(parameters, path)?),
    ])))
}

fn policy_value(value: &HookValue, path: &str) -> Result<TelemetryValue, String> {
    Ok(match value {
        HookValue::Unit => return Err(format!("{path} cannot contain unit values")),
        HookValue::Int(value) => TelemetryValue::I64(*value),
        HookValue::UInt(value) => TelemetryValue::U64(*value),
        HookValue::Float(value) => TelemetryValue::F64(*value),
        HookValue::Bool(value) => TelemetryValue::Bool(*value),
        HookValue::Str(value) => TelemetryValue::String(value.clone()),
        HookValue::Array(values) => TelemetryValue::Array(
            values
                .iter()
                .enumerate()
                .map(|(index, value)| policy_value(value, &format!("{path}[{index}]")))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        HookValue::Map(fields) => {
            let mut result = BTreeMap::new();
            for (key, value) in fields {
                let value = policy_value(value, &format!("{path}.{key}"))?;
                if result.insert(key.clone(), value).is_some() {
                    return Err(format!("{path} contains `{key}` more than once"));
                }
            }
            TelemetryValue::Map(result)
        }
        HookValue::Bytes(_) => return Err(format!("{path} cannot contain byte buffers")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_reach_the_policy_typed_or_not_at_all() {
        let sent = policy_arguments(
            true,
            "log.clear",
            &HookValue::map([("row", HookValue::UInt(7))]),
        );
        let Ok(TelemetryValue::Map(sent)) = sent else {
            panic!("{sent:?}");
        };
        assert_eq!(sent["action"], TelemetryValue::String("log.clear".into()));
        assert_eq!(
            sent["parameters"],
            TelemetryValue::Map(BTreeMap::from([("row".into(), TelemetryValue::U64(7))]))
        );
        for bad in [
            HookValue::Unit,
            HookValue::map([("row", HookValue::Unit)]),
            HookValue::map([("row", HookValue::Int(1)), ("row", HookValue::Int(2))]),
        ] {
            assert!(
                policy_arguments(true, "log.clear", &bad).is_err(),
                "{bad:?}"
            );
        }
    }
}
