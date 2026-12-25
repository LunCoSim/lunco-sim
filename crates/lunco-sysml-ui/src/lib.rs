//! The SysML panels of the workbench: the requirements of the active Twin with their
//! evidence and tests, the details of one, and the model as a view of the Twin panel.
//! Sources open in the shared source editor.

mod details;
mod requirements;
mod status;
mod structure;
#[cfg(not(target_arch = "wasm32"))]
mod verification;
#[cfg(target_arch = "wasm32")]
#[path = "verification_wasm.rs"]
mod verification;
mod view_model;

use bevy::prelude::*;
use lunco_ui::RuntimeUiCapabilities;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

pub use requirements::{OpenSysmlProblem, RunSysmlTests, SelectSysmlRequirement, StopSysmlTests};
pub use view_model::{is_verification_evidence, record_verification_evidence};

/// Installs the panels and what they show.
pub struct SysmlUiPlugin;

impl Plugin for SysmlUiPlugin {
    fn build(&self, app: &mut App) {
        RuntimeUiCapabilities::provide(app, "sysml");
        requirements::install(app);
        app.init_resource::<view_model::SysmlRequirementsViewModel>()
            .init_resource::<view_model::SysmlVerificationEvidence>()
            .init_resource::<requirements::Chosen>()
            .init_resource::<verification::SysmlVerificationRuns>()
            .init_resource::<lunco_workbench_browser::BrowserSections>()
            .add_systems(
                Update,
                (
                    verification::poll_sysml_verification_run,
                    view_model::produce_sysml_requirements_view_model,
                    (
                        requirements::publish_requirements
                            .run_if(panel_visible(requirements::REQUIREMENTS)),
                        details::publish_details.run_if(panel_visible(details::DETAILS)),
                    )
                        .run_if(publication_due()),
                )
                    .chain(),
            )
            .add_observer(verification::start_sysml_verification)
            .add_observer(verification::start_sysml_verification_suite)
            .add_observer(verification::cancel_sysml_verification)
            .add_observer(verification::cancel_sysml_verification_suite)
            .add_observer(verification::clear_sysml_verification_results)
            .add_observer(view_model::capture_verification_evidence)
            .add_observer(retire_closed_twin);
        app.world_mut()
            .resource_mut::<lunco_workbench_browser::BrowserSections>()
            .add(structure::STRUCTURE);
    }
}

fn panel_visible(
    panel: &'static str,
) -> impl FnMut(Option<Res<WorkbenchSnapshot>>) -> bool + Clone {
    move |workbench| workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(panel)))
}

/// At most once per exposure period.
fn publication_due() -> impl FnMut(Res<Time<Real>>) -> bool + Clone {
    bevy::time::common_conditions::on_real_timer(std::time::Duration::from_secs_f32(
        1.0 / lunco_exposure_core::EXPOSURE_UPDATE_HZ,
    ))
}

fn retire_closed_twin(
    trigger: On<lunco_workspace::TwinClosed>,
    mut evidence: ResMut<view_model::SysmlVerificationEvidence>,
    model: Res<view_model::SysmlRequirementsViewModel>,
    mut chosen: ResMut<requirements::Chosen>,
) {
    let twin = trigger.event().twin;
    evidence.retire(twin);
    if model.twin_id == Some(twin) {
        *chosen = requirements::Chosen::Nothing;
    }
}
