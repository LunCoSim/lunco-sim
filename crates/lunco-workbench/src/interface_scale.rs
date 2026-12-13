//! The operator's interface scale: one persisted multiplier on the
//! operating-system scale factor for every interface layer.
//!
//! [`WorkbenchAppearanceSettings::interface_scale`] is the single source of
//! truth. This module projects it into egui's zoom factor on the primary
//! context and into [`InterfaceScale`], which the retained runtime UI applies
//! as Bevy's `UiScale`. Egui's own keyboard zoom (Ctrl + / Ctrl -) is a second
//! editor of the same value: a zoom egui applied by itself is written back to
//! the setting instead of being overridden.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::{EguiContext, PrimaryEguiContext};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_workbench_core::presentation::InterfaceScale;

use crate::{WorkbenchAppearanceSettings, validate_interface_scale};

/// Differences below this are rounding, not a new scale.
const SCALE_EPSILON: f32 = 1.0e-4;

/// Set the interface scale, a multiplier on the operating-system scale
/// factor (`1.0` follows the system). Persists like the Settings ▸
/// Appearance control.
#[Command(default)]
pub struct SetInterfaceScale {
    pub scale: f32,
}

#[on_command(SetInterfaceScale)]
fn on_set_interface_scale(
    trigger: On<SetInterfaceScale>,
    mut settings: ResMut<WorkbenchAppearanceSettings>,
) -> Result<Ack, String> {
    let scale = trigger.event().scale;
    validate_interface_scale(scale)?;
    if (settings.interface_scale - scale).abs() > SCALE_EPSILON {
        settings.interface_scale = scale;
    }
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_set_interface_scale);

/// What the frame's synchronisation must do for one egui context.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ZoomSync {
    /// Egui already shows the setting, or a requested zoom is still pending.
    Keep,
    /// Ask egui to show the setting.
    Apply(f32),
    /// Egui changed its zoom itself; this is the operator's new setting.
    Adopt(f32),
}

/// Decide between the persisted setting and egui's live zoom.
///
/// `last_seen` is egui's zoom as observed on the previous frame. A requested
/// zoom only takes effect at egui's next pass, so an unchanged egui value is
/// never treated as an operator edit; a change that egui made on its own and
/// that differs from the setting is.
fn decide_zoom(setting: f32, egui_zoom: f32, last_seen: Option<f32>) -> ZoomSync {
    let egui_moved = last_seen.is_some_and(|last| (egui_zoom - last).abs() > SCALE_EPSILON);
    let differs = (egui_zoom - setting).abs() > SCALE_EPSILON;
    match (egui_moved, differs) {
        (_, false) => ZoomSync::Keep,
        (true, true) => ZoomSync::Adopt(InterfaceScale::clamped(egui_zoom)),
        (false, true) => ZoomSync::Apply(setting),
    }
}

/// Smallest and largest factor a fitted layout is shown at.
const FIT_MIN: f32 = 0.35;
const FIT_MAX: f32 = 3.0;
/// Passes to wait for egui to show a zoom that was asked for.
const PENDING_FRAMES: u8 = 8;

/// The factor that makes a layout authored for `design` show whole in `window`.
fn fit_factor(window: Vec2, design: Option<Vec2>) -> f32 {
    match design {
        Some(design) if window.x > 0.0 && window.y > 0.0 => (window / design).min_element(),
        _ => 1.0,
    }
}

fn sync_interface_scale(
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut pending: Local<Option<(f32, u8)>>,
    mut settings: ResMut<WorkbenchAppearanceSettings>,
    mut scale: ResMut<InterfaceScale>,
    mut contexts: Query<&mut EguiContext, With<PrimaryEguiContext>>,
    mut last_seen: Local<Option<f32>>,
) {
    let chosen = if InterfaceScale::is_valid(settings.interface_scale) {
        settings.interface_scale
    } else {
        1.0
    };
    // A Twin authored for one window size is scaled to the one it is shown in,
    // so a projector gets the same layout; the operator's scale multiplies that.
    let fit = windows.single().map_or(1.0, |window| {
        fit_factor(
            window.resolution.size(),
            crate::authored_perspectives::twin_design_size(workspace.as_deref()),
        )
    });
    let mut wanted = (chosen * fit).clamp(FIT_MIN, FIT_MAX);
    for mut context in &mut contexts {
        let ctx = context.get_mut();
        let zoom = ctx.zoom_factor();
        // A zoom asked for here shows up a pass or two later. Until it does,
        // nothing egui reports is the operator's doing, and asking again would
        // make the earlier request look like it was.
        if let Some((value, waited)) = *pending {
            if (zoom - value).abs() <= SCALE_EPSILON {
                *last_seen = Some(zoom);
                *pending = None;
            } else if waited < PENDING_FRAMES {
                *pending = Some((value, waited + 1));
                continue;
            } else {
                // Egui never took it: forget it and look again.
                *last_seen = None;
                *pending = None;
            }
        }
        match decide_zoom(wanted, zoom, *last_seen) {
            ZoomSync::Keep => {}
            ZoomSync::Apply(value) => {
                info!("[interface] scale {value} (fit {fit}, operator {chosen}, egui had {zoom})");
                ctx.set_zoom_factor(value);
                *pending = Some((value, 0));
            }
            ZoomSync::Adopt(value) => {
                info!("[interface] operator zoom {value} at fit {fit}");
                settings.interface_scale = InterfaceScale::clamped(value / fit);
                wanted = value;
            }
        }
        *last_seen = Some(zoom);
    }
    if (scale.0 - wanted).abs() > SCALE_EPSILON {
        scale.0 = wanted;
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<InterfaceScale>();
    app.add_systems(
        PreUpdate,
        sync_interface_scale
            .after(bevy_egui::EguiPreUpdateSet::InitContexts)
            .before(bevy_egui::EguiPreUpdateSet::BeginPass),
    );
    register_all_commands(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fitted_layout_shows_whole_in_a_smaller_window() {
        let design = Some(Vec2::new(2560.0, 1568.0));
        assert_eq!(fit_factor(Vec2::new(2560.0, 1568.0), design), 1.0);
        assert_eq!(fit_factor(Vec2::new(1280.0, 1568.0), design), 0.5);
        assert_eq!(fit_factor(Vec2::new(5120.0, 3136.0), design), 2.0);
        assert_eq!(fit_factor(Vec2::new(800.0, 600.0), None), 1.0);
    }

    #[test]
    fn matching_zoom_is_kept() {
        assert_eq!(decide_zoom(2.0, 2.0, Some(2.0)), ZoomSync::Keep);
        assert_eq!(decide_zoom(1.0, 1.0, None), ZoomSync::Keep);
    }

    #[test]
    fn a_new_setting_is_applied_while_egui_has_not_moved() {
        assert_eq!(decide_zoom(2.0, 1.0, None), ZoomSync::Apply(2.0));
        assert_eq!(decide_zoom(2.0, 1.0, Some(1.0)), ZoomSync::Apply(2.0));
    }

    #[test]
    fn a_zoom_egui_made_itself_becomes_the_setting() {
        assert_eq!(decide_zoom(2.0, 2.1, Some(2.0)), ZoomSync::Adopt(2.1));
        assert_eq!(decide_zoom(1.0, 9.0, Some(1.0)), ZoomSync::Adopt(3.0));
    }

    #[test]
    fn interface_scale_validation_matches_the_shared_range() {
        assert!(validate_interface_scale(1.0).is_ok());
        assert!(validate_interface_scale(3.0).is_ok());
        assert!(validate_interface_scale(0.4).is_err());
        assert!(validate_interface_scale(f32::NAN).is_err());
        let settings: WorkbenchAppearanceSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.interface_scale, 1.0);
    }

    #[test]
    fn command_and_egui_zoom_drive_one_setting() {
        let mut app = App::new();
        app.init_resource::<WorkbenchAppearanceSettings>()
            .init_resource::<InterfaceScale>()
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .add_systems(Update, sync_interface_scale);
        register_all_commands(&mut app);
        app.world_mut()
            .spawn((EguiContext::default(), PrimaryEguiContext));
        app.update();
        assert_eq!(app.world().resource::<InterfaceScale>().0, 1.0);

        app.world_mut().trigger(SetInterfaceScale { scale: 2.0 });
        app.update();
        assert_eq!(app.world().resource::<InterfaceScale>().0, 2.0);
        assert_eq!(
            app.world().resource::<WorkbenchAppearanceSettings>().interface_scale,
            2.0
        );
        // The zoom request reaches egui at its next pass; it is not mistaken
        // for an operator edit while it is pending.
        app.update();
        assert_eq!(app.world().resource::<InterfaceScale>().0, 2.0);

        app.world_mut().trigger(SetInterfaceScale { scale: 7.0 });
        app.update();
        assert_eq!(app.world().resource::<InterfaceScale>().0, 2.0);
    }
}
