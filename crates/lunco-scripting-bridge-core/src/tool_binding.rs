//! Explicit callback endpoints with a scene or owner lifetime.

use bevy::prelude::*;

/// The owner of a callback lease after it has been selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ToolHookBindingRetention {
    /// The publishing surface retains the lease until replacement or teardown.
    Surface,
    /// Selection transfers the lease to one queued invocation, which retires it.
    Invocation,
}

/// A callback lease published by a UI surface. The surface keeps it on its own
/// entity and checks it is still live before dispatching; the dispatched
/// value travels with the tool call, whose executor validates the endpoint,
/// registration scope and lifetime at admission and again before execution.
#[derive(Component, Reflect, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[reflect(opaque)]
#[reflect(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ToolHookBinding {
    /// Whether the publishing surface or the selected invocation owns retirement.
    pub retention: ToolHookBindingRetention,
    /// Registered tool namespace.
    pub tool: String,
    /// Registered one-argument hook.
    pub hook: String,
    /// Twin admitted by the UI owner, when Twin-scoped.
    pub owner_twin_id: Option<u64>,
    /// Publication lifetime owned by the installing UI surface.
    pub lifetime: lunco_core::InteractionLifetime,
    /// Registration owner pinned at binding creation.
    pub tool_scope: lunco_tools::ToolScope,
}

impl ToolHookBinding {
    /// Bind a registered endpoint to one Twin/scene lifetime.
    pub fn for_scene(
        tools: &lunco_tools::ToolRegistry,
        tool: String,
        hook: String,
        owner_twin_id: Option<u64>,
        retention: ToolHookBindingRetention,
        scene: Option<&lunco_core::SceneTransitionCoordinator>,
    ) -> Result<Self, String> {
        let binding = Self::create(
            tools,
            tool,
            hook,
            owner_twin_id,
            retention,
            lunco_core::InteractionLifetime::Scene(scene.and_then(|s| s.lifecycle_generation())),
        )?;
        binding.validate_lifetime(scene)?;
        Ok(binding)
    }

    /// Bind an owner-scoped endpoint independently of scene readiness.
    pub fn for_owner(
        tools: &lunco_tools::ToolRegistry,
        tool: String,
        hook: String,
        owner_twin_id: Option<u64>,
        retention: ToolHookBindingRetention,
    ) -> Result<Self, String> {
        Self::create(
            tools,
            tool,
            hook,
            owner_twin_id,
            retention,
            lunco_core::InteractionLifetime::Owner,
        )
    }

    fn create(
        tools: &lunco_tools::ToolRegistry,
        tool: String,
        hook: String,
        owner_twin_id: Option<u64>,
        retention: ToolHookBindingRetention,
        lifetime: lunco_core::InteractionLifetime,
    ) -> Result<Self, String> {
        if owner_twin_id == Some(0) {
            return Err("UI callback Twin owner must be non-zero".into());
        }
        let tool_scope = tools.resolve_hook(&tool, &hook)?;
        if let lunco_tools::ToolScope::Twin(id) = &tool_scope {
            if id.parse::<u64>().ok() != owner_twin_id {
                return Err("UI callback tool does not belong to the publishing Twin".into());
            }
        }
        Ok(Self {
            retention,
            tool,
            hook,
            owner_twin_id,
            lifetime,
            tool_scope,
        })
    }

    /// Select a retained owner endpoint for one invocation.
    pub fn select_for_owner(&self, owner_twin_id: Option<u64>) -> Result<Self, String> {
        if self.lifetime != lunco_core::InteractionLifetime::Owner
            || self.retention != ToolHookBindingRetention::Surface
        {
            return Err("only retained owner endpoints create selected invocations".into());
        }
        if owner_twin_id == Some(0)
            || self
                .owner_twin_id
                .is_some_and(|owner| Some(owner) != owner_twin_id)
        {
            return Err("menu selection does not belong to its publishing Twin".into());
        }
        Ok(Self {
            retention: ToolHookBindingRetention::Invocation,
            lifetime: lunco_core::InteractionLifetime::Owner,
            owner_twin_id,
            ..self.clone()
        })
    }

    /// Validate target lifetime without requiring simulation readiness.
    pub fn validate_lifetime(
        &self,
        scene: Option<&lunco_core::SceneTransitionCoordinator>,
    ) -> Result<(), String> {
        self.lifetime.validate(scene)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct Probe;
    impl lunco_tools::Tool for Probe {
        fn name(&self) -> &str {
            "probe"
        }
        fn backend(&self) -> &str {
            "test"
        }
        fn functions(&self) -> Vec<String> {
            vec!["on_action/1".into()]
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    #[test]
    fn a_twin_tool_binds_only_for_its_own_twin() {
        let tools = lunco_tools::ToolRegistry::default();
        tools.register_scoped(lunco_tools::ToolScope::Twin("7".into()), Arc::new(Probe));
        tools.set_active_twin(Some("7".into()));
        let bind = |publisher| {
            ToolHookBinding::for_owner(
                &tools,
                "probe".into(),
                "on_action".into(),
                publisher,
                ToolHookBindingRetention::Surface,
            )
        };
        assert!(bind(Some(7)).is_ok());
        for outsider in [Some(8), None] {
            assert!(
                bind(outsider)
                    .unwrap_err()
                    .contains("does not belong to the publishing Twin")
            );
        }
    }
}
