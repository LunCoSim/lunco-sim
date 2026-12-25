//! The Updates menu, and the notice that offers a new release.
//!
//! The notice belongs to the system layer. Installing replaces the program and
//! restarts it, so its buttons work only from there and no command does the same.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_exposure_core::EngineExposures;
use lunco_ui::SystemLayerAction;
use lunco_updater::{UpdateActions, UpdateSettings, UpdateState, UpdateStatus};
use lunco_workbench_core::WorkbenchMenuRegistry;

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
        .add_systems(Startup, register_update_settings_menu)
        .add_systems(
            Update,
            publish_notice.before(lunco_ui::mount_runtime_ui_surfaces),
        );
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

fn register_update_settings_menu(world: &mut World) {
    let Some(mut menus) = world.get_resource_mut::<WorkbenchMenuRegistry>() else {
        return;
    };
    menus.register_settings_submenu("Updates", |ui, ctx| {
        ui.label(
            egui::RichText::new("Velopack updates")
                .text_style(lunco_theme::TypographyRole::Label.text_style())
                .weak(),
        );
        let identity = ctx.resource::<lunco_core::BuildIdentity>();
        egui::Grid::new("updates_build_identity")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label("Version");
                ui.monospace(
                    identity
                        .map(|identity| identity.version.as_str())
                        .unwrap_or("Unavailable"),
                );
                ui.end_row();

                ui.label("GitHub Actions build");
                ui.monospace(github_build_label(
                    identity.map(|identity| identity.version.as_str()),
                ));
                ui.end_row();

                ui.label("Update channel");
                ui.monospace(lunco_updater::UPDATE_CHANNEL);
                ui.end_row();
            });
        egui::CollapsingHeader::new("How updates work")
            .default_open(false)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        "LunCoSim checks once at startup. When it finds a release, click Download update in the status bar or here. Nothing restarts until you approve installation.",
                    )
                    .wrap(),
                );
                ui.add(egui::Label::new(lunco_updater::UPDATE_PACKAGE_GUIDANCE).wrap());
                ui.add(
                    egui::Label::new(
                        "Source builds, target/debug binaries, and ordinary archives are not update-managed.",
                    )
                    .wrap(),
                );
            });
        ui.add_space(6.0);

        let Some(mut settings) = ctx.resource::<UpdateSettings>().cloned() else {
            return;
        };
        let original_settings = settings.clone();
        ui.checkbox(&mut settings.auto_check, "Check for updates at startup");
        if settings != original_settings {
            ctx.set_resource(settings.clone());
        }

        let Some(state) = ctx.resource::<UpdateState>().cloned() else {
            return;
        };
        if let Some(elapsed) = state.seconds_since_check() {
            ui.label(format_last_check(elapsed));
        } else {
            ui.label("No update check has run in this process.");
        }
        match state.status() {
            UpdateStatus::Idle => {
                ui.label("No update is available.");
            }
            UpdateStatus::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking GitHub for a newer release…");
                });
            }
            UpdateStatus::Available => {
                if let Some(version) = state.version() {
                    ui.label(format!("Update available: {version}"));
                    if state.error().is_some() {
                        ui.label("The download failed. Retry it below.");
                    } else {
                        ui.label("Click Download update to start.");
                    }
                }
            }
            UpdateStatus::Downloading => {
                let progress = state.progress().unwrap_or_default();
                ui.label(format!("Downloading update… {progress}%"));
                ui.add_sized(
                    [ui.available_width(), 24.0],
                    egui::ProgressBar::new(f32::from(progress) / 100.0).show_percentage(),
                );
                ui.label("You can keep working while the download completes.");
            }
            UpdateStatus::ReadyToRestart => {
                ui.label("Update downloaded and ready to install.");
            }
            UpdateStatus::NotInstalled => {
                ui.label("This build is not running from an update-managed Velopack package.");
                ui.label(lunco_updater::UPDATE_PACKAGE_GUIDANCE);
            }
            UpdateStatus::Error => {
                if let Some(error) = state.error() {
                    if let Some(theme) = ctx.resource::<lunco_theme::Theme>() {
                        ui.label(egui::RichText::new(error).color(theme.tokens.error));
                    } else {
                        ui.label(error);
                    }
                }
                if state.is_downloaded() {
                    ui.label("The downloaded update is still ready to install.");
                }
            }
        }

        let mut actions = ctx.resource::<UpdateActions>().copied().unwrap_or_default();
        let original_actions = actions;
        let can_check = matches!(
            state.status(),
            UpdateStatus::Idle | UpdateStatus::NotInstalled | UpdateStatus::Error
        ) && !state.is_downloaded();
        ui.horizontal(|ui| {
            if can_check
                && lunco_workbench_widgets::icon_text_button(
                    ui,
                    lunco_workbench_widgets::UiIcon::Refresh,
                    "Check now",
                    "Check GitHub for a newer LunCoSim release",
                )
                .clicked()
            {
                actions.check_requested = true;
            }
            let download_label = if state.error().is_some() {
                "Retry download"
            } else {
                "Download update"
            };
            let download_icon = if state.error().is_some() {
                lunco_workbench_widgets::UiIcon::Refresh
            } else {
                lunco_workbench_widgets::UiIcon::Download
            };
            if state.status() == UpdateStatus::Available
                && lunco_workbench_widgets::icon_text_button(
                    ui,
                    download_icon,
                    download_label,
                    "Download the selected LunCoSim update",
                )
                .clicked()
            {
                actions.download_requested = true;
            }
            if state.is_downloaded()
                && lunco_workbench_widgets::icon_text_button(
                    ui,
                    lunco_workbench_widgets::UiIcon::Play,
                    "Restart to install",
                    "Install the downloaded LunCoSim update",
                )
                .clicked()
            {
                actions.apply_requested = true;
            }
        });
        if actions != original_actions {
            ctx.set_resource(actions);
        }
    });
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
