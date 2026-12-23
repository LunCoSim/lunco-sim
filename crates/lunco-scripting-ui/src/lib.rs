//! Actions of runtime-authored HTML surfaces, decided by Rhai.
//!
//! `lunco-ui` turns a press into a [`RuntimeUiAction`] and knows no meaning for
//! it. This crate hands the action to the `on_action` hook of the `runtime_ui`
//! tool, whose policy issues typed commands or forwards the action to its Twin.
//! An application that gives some actions a meaning of its own observes
//! [`RuntimeUiAction`] and calls [`run_action_policy`] for the rest; any other
//! application adds [`RuntimeUiPolicyPlugin`].

use std::collections::BTreeMap;

use bevy::prelude::*;
use lunco_core::{InteractionLifetime, SceneTransitionCoordinator};
use lunco_hooks::HookValue;
use lunco_scripting_bridge_core::{ToolHookBinding, ToolHookBindingRetention};
use lunco_scripting_rhai_runtime::commands::RunRhaiToolHook;
use lunco_telemetry_core::TelemetryValue;
use lunco_tools::ToolRegistry;
use lunco_ui::RuntimeUiAction;

const TOOL: &str = "runtime_ui";
const HOOK: &str = "on_action";

/// Runs the policy for every action.
pub struct RuntimeUiPolicyPlugin;

impl Plugin for RuntimeUiPolicyPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_runtime_ui_action);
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
    let request = policy_arguments(&action.action, &action.parameters).and_then(|args| {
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
        Ok((binding, args)) => commands.trigger(RunRhaiToolHook {
            binding: Some(binding),
            tool: TOOL.to_owned(),
            hook: HOOK.to_owned(),
            args,
            owner_twin_id,
        }),
        Err(error) => report_runtime_ui_failure(commands, &error),
    }
}

/// Report an action that could not be carried out.
pub fn report_runtime_ui_failure(commands: &mut Commands, message: &str) {
    warn!("[runtime-ui] {message}");
    lunco_core::trigger_runtime_error(commands, "runtime-ui-action-failed", message);
}

fn policy_arguments(action: &str, parameters: &HookValue) -> Result<TelemetryValue, String> {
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
        let sent = policy_arguments("log.clear", &HookValue::map([("row", HookValue::UInt(7))]));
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
            assert!(policy_arguments("log.clear", &bad).is_err(), "{bad:?}");
        }
    }
}
