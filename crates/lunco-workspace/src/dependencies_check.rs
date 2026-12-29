//! Reports the `[[dependencies]]` entries of each open Twin that cannot be
//! used, through [`TwinFindings`] under the `twin-dependencies` producer. The
//! Twin still opens; a file that uses such a name reports the missing file.

use crate::WorkspaceResource;
use crate::twin_findings::{TwinFinding, TwinFindings};
use bevy::prelude::*;

/// Producer of the findings in `RuntimeDiagnostics`.
pub const TWIN_DEPENDENCIES_PRODUCER: &str = "twin-dependencies";
/// Producer of the overrides in use.
pub const TWIN_OVERRIDES_PRODUCER: &str = "twin-overrides";
/// Telemetry event raised when an open Twin uses a folder it does not declare.
pub const TWIN_OVERRIDE_ACTIVE: &str = "TWIN_OVERRIDE_ACTIVE";
/// Telemetry event raised for a new finding.
pub const TWIN_DEPENDENCY_UNUSABLE: &str = "TWIN_DEPENDENCY_UNUSABLE";

fn check_twin_dependencies(
    workspace: Option<Res<WorkspaceResource>>,
    mut findings: ResMut<TwinFindings>,
) {
    let Some(workspace) = workspace.filter(|workspace| workspace.is_changed()) else {
        return;
    };
    let current = workspace
        .twins()
        .flat_map(|(id, twin)| {
            twin.dependencies()
                .problems()
                .iter()
                .map(move |problem| TwinFinding {
                    twin: id,
                    severity: lunco_core::DiagnosticSeverity::Error,
                    code: problem.code().to_owned(),
                    subject: problem.dependency.clone(),
                    message: problem.message(),
                })
        })
        .collect();
    findings.replace(
        TWIN_DEPENDENCIES_PRODUCER,
        TWIN_DEPENDENCY_UNUSABLE,
        current,
    );
    let overridden = workspace
        .twins()
        .flat_map(|(id, twin)| {
            twin.dependencies()
                .status(&twin.display_name())
                .into_iter()
                .filter_map(move |row| {
                    let source = row.overridden_by.filter(|_| row.problem.is_none())?;
                    Some(TwinFinding {
                        twin: id,
                        severity: lunco_core::DiagnosticSeverity::Info,
                        code: "twin-dependency-overridden".to_owned(),
                        message: format!(
                            "`{}` is the local folder {} ({source}).",
                            row.address,
                            row.folder.unwrap_or_default().display()
                        ),
                        subject: row.address,
                    })
                })
        })
        .collect();
    findings.replace(TWIN_OVERRIDES_PRODUCER, TWIN_OVERRIDE_ACTIVE, overridden);
}

pub(crate) fn install(app: &mut App) {
    app.add_systems(Update, check_twin_dependencies);
}
