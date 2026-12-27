//! Reports `twin.toml` `[settings]` entries the engine cannot use: an
//! undeclared key in a namespace the engine owns, and a known key with a value
//! of the wrong type (rules in `lunco_twin::check_twin_settings`).
//!
//! The keys come from two places. Engine owners declare the keys they read
//! with `lunco_twin::declare_twin_setting!`. Owners whose keys are named by
//! authored data (a runtime UI manifest's surface settings) publish them here,
//! per Twin, in [`TwinSettingDeclarations`]; a Twin is checked once every such
//! provider has published for it. A build with no provider (the headless
//! runtime has no runtime UI) cannot know the keys Twin data names, so it
//! reports wrong types only. Findings are reported through
//! [`TwinFindings`](crate::twin_findings::TwinFindings) under the
//! `twin-settings` producer. Nothing is held: the owner of the key keeps its
//! default, as before.

use crate::twin_findings::{TwinFinding, TwinFindings};
use crate::{TwinClosed, TwinId, WorkspaceResource};
use bevy::prelude::*;
use lunco_twin::TwinSettingKind;
use std::collections::{BTreeSet, HashMap};

/// Producer of the findings in `RuntimeDiagnostics`.
pub const TWIN_SETTINGS_PRODUCER: &str = "twin-settings";
/// Telemetry event raised for a new finding.
pub const TWIN_SETTINGS_INVALID: &str = "TWIN_SETTINGS_INVALID";

#[derive(Clone, Debug, PartialEq)]
struct ScopeKeys {
    keys: Vec<(String, TwinSettingKind)>,
    complete: bool,
}

/// `[settings]` keys named by authored data, published by the owner that
/// reads that data, for the application (`None`) and for each open Twin.
#[derive(Resource, Clone, Default)]
pub struct TwinSettingDeclarations {
    providers: BTreeSet<&'static str>,
    scopes: HashMap<(Option<TwinId>, &'static str), ScopeKeys>,
}

impl TwinSettingDeclarations {
    /// Register `provider`: Twins are checked only after it has published
    /// for them and for the application scope.
    pub fn expect_provider(&mut self, provider: &'static str) {
        self.providers.insert(provider);
    }

    /// Publish the keys `provider` reads for `scope`. `complete` is false when
    /// the provider could not read its data; unknown keys are then not
    /// reported, because a key it would declare cannot be told from a typo.
    pub fn declare(
        &mut self,
        provider: &'static str,
        scope: Option<TwinId>,
        keys: Vec<(String, TwinSettingKind)>,
        complete: bool,
    ) {
        let next = ScopeKeys { keys, complete };
        if self.scopes.get(&(scope, provider)) != Some(&next) {
            self.scopes.insert((scope, provider), next);
        }
    }

    /// Take over the providers and keys another World declared.
    pub fn adopt(&mut self, declared: &Self) {
        self.providers.extend(&declared.providers);
        for (scope, keys) in &declared.scopes {
            if self.scopes.get(scope) != Some(keys) {
                self.scopes.insert(*scope, keys.clone());
            }
        }
    }

    fn ready(&self, twin: TwinId) -> bool {
        self.providers.iter().all(|provider| {
            self.scopes.contains_key(&(Some(twin), *provider))
                && self.scopes.contains_key(&(None, *provider))
        })
    }

    fn keys_for(&self, twin: TwinId) -> (Vec<(String, TwinSettingKind)>, bool) {
        let mut keys = Vec::new();
        let mut complete = !self.providers.is_empty();
        for ((scope, _), declared) in &self.scopes {
            if scope.is_none() || *scope == Some(twin) {
                keys.extend(declared.keys.iter().cloned());
                complete &= declared.complete;
            }
        }
        keys.sort();
        (keys, complete)
    }
}

fn check_twin_settings(
    workspace: Option<Res<WorkspaceResource>>,
    declarations: Res<TwinSettingDeclarations>,
    mut findings: ResMut<TwinFindings>,
) {
    let Some(workspace) = workspace else {
        return;
    };
    if !workspace.is_changed() && !declarations.is_changed() {
        return;
    }
    let mut current = Vec::new();
    for (id, twin) in workspace.twins() {
        let Some(manifest) = twin.manifest.as_ref() else {
            continue;
        };
        if !declarations.ready(id) {
            // Keep this Twin's last findings until it can be checked.
            current.extend(
                findings
                    .current(TWIN_SETTINGS_PRODUCER)
                    .iter()
                    .filter(|finding| finding.twin == id)
                    .cloned(),
            );
            continue;
        }
        let (keys, complete) = declarations.keys_for(id);
        current.extend(
            lunco_twin::check_twin_settings(&manifest.settings, &keys, complete)
                .into_iter()
                .map(|problem| TwinFinding {
                    twin: id,
                    severity: lunco_core::DiagnosticSeverity::Warning,
                    code: problem.code().to_owned(),
                    subject: problem.key().to_owned(),
                    message: problem.message(),
                }),
        );
    }
    findings.replace(TWIN_SETTINGS_PRODUCER, TWIN_SETTINGS_INVALID, current);
}

fn forget_closed_twin(closed: On<TwinClosed>, mut declarations: ResMut<TwinSettingDeclarations>) {
    let twin = closed.event().twin;
    declarations
        .scopes
        .retain(|(scope, _), _| *scope != Some(twin));
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<TwinSettingDeclarations>()
        .add_systems(Update, check_twin_settings)
        .add_observer(forget_closed_twin);
}
