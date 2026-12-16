//! Presentation readiness: what a viewer or a screenshot would still miss.
//!
//! Simulation readiness ([`crate::ReadinessRegistry`]) answers "may physics
//! run?". This module answers "is what the user sees complete?": the runtime UI
//! is mounted, the viewport has drawn its first complete frame of the scene,
//! and the scene's declared data is installed. Owners report facts through
//! [`PresentationReadiness`]; they never decide what a fact costs.
//!
//! The `readiness.presentation` hook ([`PRESENTATION_HOOK`]) decides, per item,
//! whether it is **required** (`GetReadiness.ready` stays false and names it)
//! or **optional** (`ready` may be true while the item is listed as degraded).
//! A Twin overrides the shipped rule in its own policy manifest. The decision
//! is taken when an item appears or its detail changes, not every frame.

use std::collections::BTreeMap;

use bevy::prelude::*;
use lunco_hooks::HookValue as H;

/// Hook id: `(ctx) -> "required" | "optional"`.
///
/// `ctx` is `#{kind, label, detail}`. Authored in
/// `assets/scripting/policy/readiness.rhai`, entry `presentation_requirement`.
pub const PRESENTATION_HOOK: &str = "readiness.presentation";

lunco_hooks::declare_hook! {
    id: PRESENTATION_HOOK,
    owner: "lunco-readiness",
    description: "Decide whether a pending presentation or data item keeps readiness false (required) or may stay degraded (optional).",
    signature: [ctx: Map],
    output: String,
    deterministic: true,
    required: false,
    installable: true,
}

/// Item kinds reported by presentation owners.
pub mod kinds {
    /// Visible runtime UI surfaces are not yet mounted and laid out.
    pub const UI_MOUNT: &str = "ui_mount";
    /// The viewport has not yet drawn a complete frame of the current scene.
    pub const FIRST_FRAME: &str = "first_frame";
    /// A dataset the scene declares is not installed.
    pub const DATASET: &str = "dataset";
}

/// Whether a pending item gates readiness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// `ready` stays false while the item is pending.
    Required,
    /// `ready` may be true; the item is reported as degraded.
    Optional,
}

impl Need {
    /// The name policy uses for this need.
    pub fn name(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "required" => Some(Self::Required),
            "optional" => Some(Self::Optional),
            _ => None,
        }
    }
}

/// Ask policy whether one pending item is required.
///
/// With no hook installed every item is required: an app without scripting
/// never reports a scene as ready while part of it is missing. A faulted hook
/// or an answer outside `required`/`optional` is reported and also counts as
/// required.
pub fn presentation_need(
    hooks: &lunco_hooks::HookRegistry,
    kind: &str,
    label: &str,
    detail: &str,
) -> Need {
    let ctx = H::map([
        ("kind", H::str(kind)),
        ("label", H::str(label)),
        ("detail", H::str(detail)),
    ]);
    match hooks.invoke_unclassified(PRESENTATION_HOOK, &[ctx]) {
        None => Need::Required,
        Some(Ok(value)) => match value.as_str().and_then(Need::parse) {
            Some(need) => need,
            None => {
                warn!(
                    "[readiness] presentation policy returned {value:?} for {kind} `{label}`; \
                     expected \"required\" or \"optional\" — treating it as required"
                );
                Need::Required
            }
        },
        Some(Err(err)) => {
            warn!(
                "[readiness] presentation policy faulted for {kind} `{label}` ({err}); \
                 treating it as required"
            );
            Need::Required
        }
    }
}

/// One pending presentation item.
#[derive(Debug, Clone, PartialEq)]
pub struct PresentationItem {
    /// One of [`kinds`].
    pub kind: &'static str,
    /// What is pending: a dataset id, `viewport`, `runtime UI`.
    pub label: String,
    /// The owner's current reason, for people and for policy.
    pub detail: String,
    /// The policy's decision for this item.
    pub need: Need,
}

/// Pending presentation items of the current scene. Cleared by scene teardown.
#[derive(Resource, Debug, Default)]
pub struct PresentationReadiness {
    items: BTreeMap<(&'static str, String), PresentationItem>,
    /// Hook registry generation the current needs were decided under.
    hook_generation: u64,
    /// Bumped whenever a pending item's need changes.
    decisions: u64,
}

impl lunco_core::SceneResource for PresentationReadiness {}

impl PresentationReadiness {
    /// Report `label` of `kind` as pending. Policy decides its need when the
    /// item first appears and again whenever its detail changes.
    pub fn report(
        &mut self,
        hooks: &lunco_hooks::HookRegistry,
        kind: &'static str,
        label: &str,
        detail: &str,
    ) {
        let key = (kind, label.to_owned());
        if self
            .items
            .get(&key)
            .is_some_and(|item| item.detail == detail)
        {
            return;
        }
        let need = presentation_need(hooks, kind, label, detail);
        if self.items.get(&key).is_none_or(|item| item.need != need) {
            self.decisions = self.decisions.wrapping_add(1);
        }
        self.items.insert(
            key,
            PresentationItem {
                kind,
                label: label.to_owned(),
                detail: detail.to_owned(),
                need,
            },
        );
    }

    /// The item is no longer pending.
    pub fn resolve(&mut self, kind: &'static str, label: &str) {
        self.items.remove(&(kind, label.to_owned()));
    }

    /// Keep only the items of `kind` whose label `keep` accepts.
    pub fn retain_kind(&mut self, kind: &'static str, mut keep: impl FnMut(&str) -> bool) {
        self.items
            .retain(|(item_kind, label), _| *item_kind != kind || keep(label));
    }

    /// Whether `label` of `kind` is pending.
    pub fn is_pending(&self, kind: &'static str, label: &str) -> bool {
        self.items.contains_key(&(kind, label.to_owned()))
    }

    /// The policy's decision for a pending item.
    pub fn need(&self, kind: &'static str, label: &str) -> Option<Need> {
        self.items
            .get(&(kind, label.to_owned()))
            .map(|item| item.need)
    }

    /// Changes whenever a pending item's need changes, so an owner whose
    /// effect depends on the need (a hold) can re-apply it.
    pub fn decisions(&self) -> u64 {
        self.decisions
    }

    /// Every pending item, ordered by kind and label.
    pub fn items(&self) -> impl Iterator<Item = &PresentationItem> {
        self.items.values()
    }
}

/// The [`PresentationReadiness`] of one World and its policy re-decision. The
/// World that simulates installs it with [`crate::ReadinessPlugin`]; a window
/// World that presents another World's simulation installs it alone, for the
/// items its own presentation owners report.
pub struct PresentationReadinessPlugin;

impl Plugin for PresentationReadinessPlugin {
    fn build(&self, app: &mut App) {
        use lunco_core::AppSceneExt;
        app.init_resource::<lunco_hooks::HookRegistry>()
            .init_scene_resource::<PresentationReadiness>()
            .add_systems(PreUpdate, redecide_presentation_needs);
    }
}

/// Decide every pending item again after a policy is installed or replaced.
pub fn redecide_presentation_needs(
    hooks: Res<lunco_hooks::HookRegistry>,
    mut readiness: ResMut<PresentationReadiness>,
) {
    let generation = hooks.generation();
    if readiness.hook_generation == generation {
        return;
    }
    let readiness = readiness.as_mut();
    readiness.hook_generation = generation;
    let mut changed = false;
    for item in readiness.items.values_mut() {
        let need = presentation_need(&hooks, item.kind, &item.label, &item.detail);
        if item.need != need {
            item.need = need;
            changed = true;
        }
    }
    if changed {
        readiness.decisions = readiness.decisions.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_is_required_without_a_policy_and_resolves_by_kind_and_label() {
        let hooks = lunco_hooks::HookRegistry::default();
        let mut readiness = PresentationReadiness::default();
        readiness.report(&hooks, kinds::DATASET, "dem", "missing");
        readiness.report(
            &hooks,
            kinds::FIRST_FRAME,
            "viewport",
            "pipelines compiling",
        );
        assert_eq!(readiness.need(kinds::DATASET, "dem"), Some(Need::Required));
        readiness.retain_kind(kinds::DATASET, |_| false);
        assert!(!readiness.is_pending(kinds::DATASET, "dem"));
        assert!(readiness.is_pending(kinds::FIRST_FRAME, "viewport"));
        readiness.resolve(kinds::FIRST_FRAME, "viewport");
        assert_eq!(readiness.items().count(), 0);
    }
}
