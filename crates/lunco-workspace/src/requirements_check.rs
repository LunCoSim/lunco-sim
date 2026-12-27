//! Checks each open Twin's `twin.toml` `[requires]` against the component
//! versions this build provides (rules in `lunco_twin::check_twin_requirements`).
//!
//! Owners publish what they provide in [`ComponentVersions`]: the application
//! publishes `engine`, the Modelica source roots publish `modelica.<Library>`
//! for each bundled library that declares a `version` annotation. An owner
//! that publishes later registers with [`ComponentVersions::expect`] and calls
//! [`ComponentVersions::finish`]; Twins are checked once no owner is pending.
//! Findings are reported through [`TwinFindings`] under the
//! `twin-requirements` producer; the Twin still opens.

use crate::WorkspaceResource;
use crate::twin_findings::{TwinFinding, TwinFindings};
use bevy::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

/// Producer of the findings in `RuntimeDiagnostics`.
pub const TWIN_REQUIREMENTS_PRODUCER: &str = "twin-requirements";
/// Telemetry event raised for a new finding.
pub const TWIN_REQUIREMENT_UNMET: &str = "TWIN_REQUIREMENT_UNMET";

/// The component versions this build provides.
#[derive(Resource, Default)]
pub struct ComponentVersions {
    pending: BTreeSet<&'static str>,
    versions: BTreeMap<String, semver::Version>,
}

impl ComponentVersions {
    /// Hold the check until `owner` calls [`Self::finish`].
    pub fn expect(&mut self, owner: &'static str) {
        self.pending.insert(owner);
    }

    /// `owner` has published everything it provides.
    pub fn finish(&mut self, owner: &'static str) {
        self.pending.remove(owner);
    }

    /// Publish the version of `component`. A version that is not SemVer is
    /// refused, so the owner reports it where the version is authored.
    pub fn publish(&mut self, component: impl Into<String>, version: &str) -> Result<(), String> {
        let component = component.into();
        let version = semver::Version::parse(version.trim())
            .map_err(|error| format!("`{component}` version `{version}` is not SemVer: {error}"))?;
        self.versions.insert(component, version);
        Ok(())
    }

    /// The published versions.
    pub fn versions(&self) -> &BTreeMap<String, semver::Version> {
        &self.versions
    }
}

fn check_twin_requirements(
    workspace: Option<Res<WorkspaceResource>>,
    versions: Res<ComponentVersions>,
    mut findings: ResMut<TwinFindings>,
) {
    let Some(workspace) = workspace else {
        return;
    };
    if !versions.pending.is_empty() || !(workspace.is_changed() || versions.is_changed()) {
        return;
    }
    let mut current = Vec::new();
    for (id, twin) in workspace.twins() {
        let Some(manifest) = twin.manifest.as_ref() else {
            continue;
        };
        current.extend(
            lunco_twin::check_twin_requirements(&manifest.requires, &versions.versions)
                .into_iter()
                .map(|problem| TwinFinding {
                    twin: id,
                    severity: lunco_core::DiagnosticSeverity::Warning,
                    code: problem.code().to_owned(),
                    subject: problem.component().to_owned(),
                    message: problem.message(),
                }),
        );
    }
    findings.replace(TWIN_REQUIREMENTS_PRODUCER, TWIN_REQUIREMENT_UNMET, current);
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<ComponentVersions>()
        .add_systems(Update, check_twin_requirements);
}
