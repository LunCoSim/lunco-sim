//! The Updates page of the Settings panel, and the notice that offers a new release.
//!
//! The notice belongs to the system layer. Installing replaces the program and
//! restarts it, so its buttons work only from there and no command does the same.

use bevy::prelude::*;
use lunco_exposure_core::EngineExposures;
use lunco_ui::SystemLayerAction;
use lunco_ui::property_panel::{Rows, change};
use lunco_updater::{UpdateActions, UpdateSettings, UpdateState, UpdateStatus};
use lunco_workbench_core::PanelCtx;

const NOTICE: &str = "update-notice";

/// Whether the notice is shown. The status bar keeps the progress when the user
/// puts it off.
#[derive(Resource, Default)]
struct UpdateNotice {
    open: bool,
    last_status: Option<UpdateStatus>,
}

pub(super) fn install(app: &mut App) {
    app.add_plugins(lunco_updater::UpdatePlugin)
        .init_resource::<UpdateNotice>()
        .add_observer(on_notice_action)
        .add_systems(
            Update,
            publish_notice.before(lunco_ui::mount_runtime_ui_surfaces),
        );
    lunco_ui::settings_panel::register_settings_page(app, "updates", "Updates", update_rows);
    app.world_mut()
        .resource_mut::<EngineExposures>()
        .retain_across_scenes(NOTICE);
}

/// What the notice says about `state`, and the button it offers. None when there
/// is nothing to decide.
fn describe(
    status: UpdateStatus,
    version: Option<&str>,
    downloaded: bool,
    progress: Option<u8>,
    failed: bool,
) -> Option<(String, &'static str)> {
    Some(match status {
        UpdateStatus::Available => {
            let version = version.unwrap_or("of a new release");
            let step = if failed { "retry_download" } else { "download" };
            (format!("Version {version} is available."), step)
        }
        UpdateStatus::Downloading => {
            let state = progress
                .map_or("Connecting to the update server…".to_owned(), |percent| {
                    format!("Downloading the update: {percent} %")
                });
            (format!("{state}\nYou can keep working."), "wait")
        }
        UpdateStatus::ReadyToRestart => (
            "The update is downloaded. Save your work first: LunCoSim closes and opens once."
                .to_owned(),
            "install",
        ),
        UpdateStatus::Error if downloaded => (
            "The downloaded update can still be installed.".to_owned(),
            "retry_install",
        ),
        _ => return None,
    })
}

fn publish_notice(
    state: Res<UpdateState>,
    mut notice: ResMut<UpdateNotice>,
    mut exposures: ResMut<EngineExposures>,
) {
    let status = state.status();
    if notice.last_status != Some(status) {
        notice.last_status = Some(status);
        notice.open |= matches!(
            status,
            UpdateStatus::Available | UpdateStatus::Downloading | UpdateStatus::ReadyToRestart
        );
    }
    if !state.is_changed() && !notice.is_changed() {
        return;
    }
    let error = state.error();
    let view = describe(
        status,
        state.version(),
        state.is_downloaded(),
        state.progress(),
        error.is_some(),
    )
    .filter(|_| notice.open);
    let mut surface = exposures.writer(NOTICE);
    surface.visible(view.is_some());
    if let Some((text, step)) = view {
        surface.property("text", text);
        surface.property("step", step);
        surface.property("failed", error.is_some());
        surface.property("error", error.unwrap_or_default());
        surface.property(
            "progress_width",
            format!("{}%", state.progress().unwrap_or_default()),
        );
    }
}

fn on_notice_action(
    trigger: On<SystemLayerAction>,
    mut notice: ResMut<UpdateNotice>,
    mut actions: ResMut<UpdateActions>,
) {
    match trigger.event().0.as_str() {
        "system.update.download" => actions.download_requested = true,
        "system.update.install" => actions.apply_requested = true,
        "system.update.later" => notice.open = false,
        _ => {}
    }
}

fn update_rows(rows: &mut Rows, ctx: &mut PanelCtx) {
    let version = ctx
        .resource::<lunco_core::BuildIdentity>()
        .map(|identity| identity.version.as_str());
    rows.value("version", "Version", version.unwrap_or("Unavailable"));
    rows.value("build", "GitHub Actions build", github_build_label(version));
    rows.value("channel", "Update channel", lunco_updater::UPDATE_CHANNEL);
    if let Some(settings) = ctx.resource::<UpdateSettings>() {
        rows.flag(
            "auto_check",
            "Check for updates at startup",
            settings.auto_check,
            change(|settings: &mut UpdateSettings, on| settings.auto_check = on),
        );
    }
    let Some(state) = ctx.resource::<UpdateState>() else {
        return;
    };
    let status = state.status();
    let text = match status {
        UpdateStatus::Idle => "No update is available.".to_owned(),
        UpdateStatus::Checking => "Checking GitHub for a newer release…".to_owned(),
        UpdateStatus::Available => format!(
            "Update available: {}",
            state.version().unwrap_or("a new release")
        ),
        UpdateStatus::Downloading => format!(
            "Downloading update… {}%. You can keep working.",
            state.progress().unwrap_or_default()
        ),
        UpdateStatus::ReadyToRestart => "Update downloaded and ready to install.".to_owned(),
        UpdateStatus::NotInstalled => {
            "This build is not running from an update-managed Velopack package.".to_owned()
        }
        UpdateStatus::Error => "The last update step failed.".to_owned(),
    };
    rows.value("status", "Status", text);
    rows.note(state.seconds_since_check().map_or(
        "No update check has run in this process.".to_owned(),
        format_last_check,
    ));
    if let Some(error) = state.error() {
        rows.problem(error);
    }
    if state.is_downloaded() {
        rows.action(
            "install",
            "Restart to install",
            request(|actions| actions.apply_requested = true),
        );
    } else if status == UpdateStatus::Available {
        let label = if state.error().is_some() {
            "Retry download"
        } else {
            "Download update"
        };
        rows.action(
            "download",
            label,
            request(|actions| actions.download_requested = true),
        );
    } else if matches!(
        status,
        UpdateStatus::Idle | UpdateStatus::NotInstalled | UpdateStatus::Error
    ) {
        rows.action(
            "check",
            "Check now",
            request(|actions| actions.check_requested = true),
        );
    }
    if rows.section("how", "How updates work", false) {
        rows.note("LunCoSim checks once at startup. When it finds a release, click Download update in the status bar or here. Nothing restarts until you approve installation.");
        rows.note(lunco_updater::UPDATE_PACKAGE_GUIDANCE);
        rows.note(
            "Source builds, target/debug binaries, and ordinary archives are not update-managed.",
        );
    }
}

fn request(ask: fn(&mut UpdateActions)) -> impl Fn(&mut PanelCtx) + Send + Sync {
    let edit = change(move |actions: &mut UpdateActions, ()| ask(actions));
    move |ctx| edit(ctx, ())
}

fn format_last_check(elapsed: u64) -> String {
    let age = match elapsed {
        0..=4 => "just now".to_string(),
        5..=59 => format!("{elapsed} seconds ago"),
        60..=3599 => format!("{} minutes ago", elapsed / 60),
        3600..=86_399 => format!("{} hours ago", elapsed / 3600),
        _ => format!("{} days ago", elapsed / 86_400),
    };
    format!("Last checked: {age}")
}

fn github_build_label(version: Option<&str>) -> String {
    let Some(version) = version else {
        return "Unavailable (local build)".to_owned();
    };
    let Some((_, nightly)) = version.rsplit_once("-nightly.") else {
        return "Unavailable (local build)".to_owned();
    };
    let mut components = nightly.split('.');
    let Some(run) = components.next().filter(|value| !value.is_empty()) else {
        return "Unavailable (invalid release version)".to_owned();
    };
    let Some(attempt) = components.next().filter(|value| !value.is_empty()) else {
        return "Unavailable (invalid release version)".to_owned();
    };
    if components.next().is_some() || run.parse::<u64>().is_err() || attempt.parse::<u64>().is_err()
    {
        return "Unavailable (invalid release version)".to_owned();
    }
    format!("Run #{run}, attempt {attempt}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_offers_only_what_can_be_done_next() {
        let step = |status, downloaded, failed| {
            describe(status, Some("1.2.0"), downloaded, None, failed).map(|(_, step)| step)
        };
        assert_eq!(
            step(UpdateStatus::Available, false, false),
            Some("download")
        );
        assert_eq!(
            step(UpdateStatus::Available, false, true),
            Some("retry_download")
        );
        assert_eq!(step(UpdateStatus::Downloading, false, false), Some("wait"));
        assert_eq!(
            step(UpdateStatus::ReadyToRestart, true, false),
            Some("install")
        );
        assert_eq!(step(UpdateStatus::Error, true, true), Some("retry_install"));
        assert_eq!(step(UpdateStatus::Error, false, true), None);
        assert_eq!(step(UpdateStatus::Idle, false, false), None);
    }

    #[test]
    fn github_build_label_uses_ci_run_metadata_only() {
        assert_eq!(
            github_build_label(Some("0.6.0-nightly.37.1")),
            "Run #37, attempt 1"
        );
        assert_eq!(
            github_build_label(Some("0.6.0-dev")),
            "Unavailable (local build)"
        );
        assert_eq!(github_build_label(None), "Unavailable (local build)");
        assert_eq!(
            github_build_label(Some("0.6.0-nightly.bad.1")),
            "Unavailable (invalid release version)"
        );
    }
}
