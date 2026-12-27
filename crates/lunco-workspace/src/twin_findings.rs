//! Reporting for problems found in an open Twin's own files, such as its
//! `twin.toml`.
//!
//! A checker replaces its findings with [`TwinFindings::replace`]. A finding
//! is raised once in Recent Events (as a `TelemetryEvent` of its severity, named
//! by the checker) when it first appears, and again after a scene change clears that
//! history, because it belongs to the Twin rather than the scene. While it
//! stands it is kept in `RuntimeDiagnostics` under the checker's producer.

use crate::{TwinId, WorkspaceResource};
use bevy::prelude::*;
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};
use std::collections::BTreeMap;

/// Telemetry event of a host whose Twin has no UUID, which clients need as the
/// Twin's identity. [`AddTwinUuid`](crate::AddTwinUuid) resolves it.
pub const TWIN_UUID_MISSING: &str = "TWIN_UUID_MISSING";

/// One problem in one open Twin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TwinFinding {
    pub twin: TwinId,
    pub severity: lunco_core::DiagnosticSeverity,
    /// Stable code, such as `twin-setting-unknown`.
    pub code: String,
    /// What the finding is about, such as the setting key.
    pub subject: String,
    /// The message, without the Twin's name.
    pub message: String,
}

#[derive(Default)]
struct Producer {
    event: &'static str,
    current: Vec<TwinFinding>,
    raise: Vec<TwinFinding>,
}

/// Findings in open Twins, by the checker (producer) that made them.
#[derive(Resource, Default)]
pub struct TwinFindings {
    producers: BTreeMap<&'static str, Producer>,
}

impl TwinFindings {
    /// Replace every finding of `producer`. New findings are raised in Recent
    /// Events as telemetry events named `event`.
    pub fn replace(
        &mut self,
        producer: &'static str,
        event: &'static str,
        findings: Vec<TwinFinding>,
    ) {
        let entry = self.producers.entry(producer).or_default();
        entry.event = event;
        let new = findings
            .iter()
            .filter(|finding| !entry.current.contains(finding))
            .cloned()
            .collect::<Vec<_>>();
        entry.raise.extend(new);
        entry.current = findings;
    }

    /// The current findings of `producer`.
    pub fn current(&self, producer: &str) -> &[TwinFinding] {
        self.producers
            .get(producer)
            .map(|entry| entry.current.as_slice())
            .unwrap_or_default()
    }
}

impl lunco_core::SceneResource for TwinFindings {
    /// The scene change clears Recent Events: raise the findings again.
    fn clear_scene(&mut self) {
        for entry in self.producers.values_mut() {
            entry.raise = entry.current.clone();
        }
    }
}

fn message(workspace: &WorkspaceResource, finding: &TwinFinding) -> String {
    let twin = workspace
        .twin(finding.twin)
        .and_then(|twin| twin.manifest.as_ref())
        .map(|manifest| manifest.name.clone())
        .unwrap_or_else(|| format!("{:?}", finding.twin));
    format!("Twin `{twin}`: {}", finding.message)
}

fn publish_twin_findings(
    workspace: Option<Res<WorkspaceResource>>,
    mut findings: ResMut<TwinFindings>,
    diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut commands: Commands,
) {
    let Some(workspace) = workspace else {
        return;
    };
    if findings
        .producers
        .values()
        .any(|entry| !entry.raise.is_empty())
    {
        for entry in findings.producers.values_mut() {
            for finding in std::mem::take(&mut entry.raise) {
                if !entry.current.contains(&finding) {
                    continue;
                }
                commands.trigger(TelemetryEvent {
                    name: entry.event.into(),
                    source: 0,
                    severity: match finding.severity {
                        lunco_core::DiagnosticSeverity::Info => Severity::Info,
                        lunco_core::DiagnosticSeverity::Warning => Severity::Warning,
                        lunco_core::DiagnosticSeverity::Error => Severity::Error,
                    },
                    data: TelemetryValue::String(message(&workspace, &finding)),
                    timestamp: 0.0,
                    sim_secs: 0.0,
                    sim_tick: 0,
                });
            }
        }
    }
    // Scene teardown clears `RuntimeDiagnostics`: republish whenever the
    // published set differs.
    let Some(mut diagnostics) = diagnostics else {
        return;
    };
    for (producer, entry) in &findings.producers {
        let wanted = entry
            .current
            .iter()
            .map(|finding| lunco_core::RuntimeDiagnostic {
                code: finding.code.clone(),
                severity: finding.severity,
                producer: (*producer).to_owned(),
                subject: finding.subject.clone(),
                message: message(&workspace, finding),
            })
            .collect::<Vec<_>>();
        let published = diagnostics
            .findings
            .iter()
            .filter(|finding| finding.producer == *producer);
        if !published.eq(wanted.iter()) {
            diagnostics.replace_producer(*producer, wanted);
        }
    }
}

pub(crate) fn install(app: &mut App) {
    use lunco_core::AppSceneExt;
    app.init_scene_resource::<TwinFindings>()
        .add_systems(PostUpdate, publish_twin_findings);
}
