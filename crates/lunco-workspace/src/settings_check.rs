//! Reports `twin.toml` `[settings]` entries the engine cannot use: a key that
//! nothing reads and is within two edits of a known key (a misspelling), and a
//! known key with a value of the wrong type.
//!
//! The keys come from two places. Engine owners declare the keys they read
//! with `lunco_twin::declare_twin_setting!`. Owners whose keys are named by
//! authored data (a runtime UI manifest's surface settings) publish them here,
//! per Twin, in [`TwinSettingDeclarations`]; a Twin is checked once every such
//! provider has published for it. A build with no provider (the headless
//! runtime has no runtime UI) cannot know the keys Twin data names, so it
//! reports wrong types only. Each finding is raised in Recent Events when
//! it appears, and again after a scene change clears that history, and is kept
//! in `RuntimeDiagnostics` under the `twin-settings` producer while the entry
//! stays wrong. Nothing is held: the owner of the key keeps its
//! default, as before.

use crate::{TwinClosed, TwinId, WorkspaceResource};
use bevy::prelude::*;
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};
use lunco_twin::{TwinSettingKind, TwinSettingProblem};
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
#[derive(Resource, Default)]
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

#[derive(Resource, Default)]
struct TwinSettingsReport {
    current: Vec<(TwinId, TwinSettingProblem)>,
    /// Findings to raise in Recent Events.
    raise: Vec<(TwinId, TwinSettingProblem)>,
}

impl lunco_core::SceneResource for TwinSettingsReport {
    /// The findings belong to the Twin, not the scene: the scene change clears
    /// Recent Events, so raise them again in the next scene.
    fn clear_scene(&mut self) {
        self.raise = self.current.clone();
    }
}

fn diagnostic(twin: &str, problem: &TwinSettingProblem) -> lunco_core::RuntimeDiagnostic {
    lunco_core::RuntimeDiagnostic {
        code: problem.code().to_owned(),
        severity: lunco_core::DiagnosticSeverity::Warning,
        producer: TWIN_SETTINGS_PRODUCER.to_owned(),
        subject: problem.key().to_owned(),
        message: format!("Twin `{twin}`: {}", problem.message()),
    }
}

fn twin_name(workspace: &WorkspaceResource, twin: TwinId) -> String {
    workspace
        .twin(twin)
        .and_then(|twin| twin.manifest.as_ref())
        .map(|manifest| manifest.name.clone())
        .unwrap_or_else(|| format!("{twin:?}"))
}

fn check_twin_settings(
    workspace: Option<Res<WorkspaceResource>>,
    declarations: Res<TwinSettingDeclarations>,
    mut report: ResMut<TwinSettingsReport>,
    diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut commands: Commands,
) {
    let Some(workspace) = workspace else {
        return;
    };
    if workspace.is_changed() || declarations.is_changed() {
        let mut current = Vec::new();
        for (id, twin) in workspace.twins() {
            let Some(manifest) = twin.manifest.as_ref() else {
                continue;
            };
            if !declarations.ready(id) {
                // Keep this Twin's last findings until it can be checked.
                current.extend(
                    report
                        .current
                        .iter()
                        .filter(|(twin, _)| *twin == id)
                        .cloned(),
                );
                continue;
            }
            let (keys, complete) = declarations.keys_for(id);
            current.extend(
                lunco_twin::check_twin_settings(&manifest.settings, &keys, complete)
                    .into_iter()
                    .map(|problem| (id, problem)),
            );
        }
        let new = current
            .iter()
            .filter(|finding| !report.current.contains(finding))
            .cloned()
            .collect::<Vec<_>>();
        report.raise.extend(new);
        report.current = current;
    }
    if !report.raise.is_empty() {
        let raise = std::mem::take(&mut report.raise);
        for (twin, problem) in raise {
            if !report.current.contains(&(twin, problem.clone())) {
                continue;
            }
            commands.trigger(TelemetryEvent {
                name: TWIN_SETTINGS_INVALID.into(),
                source: 0,
                severity: Severity::Warning,
                data: TelemetryValue::String(
                    diagnostic(&twin_name(&workspace, twin), &problem).message,
                ),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            });
        }
    }
    // Scene teardown clears `RuntimeDiagnostics`; these findings belong to the
    // Twin, so republish them whenever the published set differs.
    let Some(mut diagnostics) = diagnostics else {
        return;
    };
    let wanted = report
        .current
        .iter()
        .map(|(twin, problem)| diagnostic(&twin_name(&workspace, *twin), problem))
        .collect::<Vec<_>>();
    let published = diagnostics
        .findings
        .iter()
        .filter(|finding| finding.producer == TWIN_SETTINGS_PRODUCER);
    if !published.eq(wanted.iter()) {
        diagnostics.replace_producer(TWIN_SETTINGS_PRODUCER, wanted);
    }
}

fn forget_closed_twin(closed: On<TwinClosed>, mut declarations: ResMut<TwinSettingDeclarations>) {
    let twin = closed.event().twin;
    declarations
        .scopes
        .retain(|(scope, _), _| *scope != Some(twin));
}

pub(crate) fn install(app: &mut App) {
    use lunco_core::AppSceneExt;
    app.init_resource::<TwinSettingDeclarations>()
        .init_scene_resource::<TwinSettingsReport>()
        .add_systems(Update, check_twin_settings)
        .add_observer(forget_closed_twin);
}
