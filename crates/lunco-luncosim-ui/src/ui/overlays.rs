//! Which floating overlays the viewport shows — a persisted user preference.
//!
//! Native HUD preferences live at their existing owners. View → HUDs is the
//! single menu for visibility; camera and time menus retain their domain controls.

use bevy::prelude::*;
use lunco_settings::{AppSettingsExt, SettingsSection};
use lunco_workbench_core::{
    HudVisibility, MenuCtx, SetAllHudVisibility, WorkbenchMenuRegistry, WorkbenchSnapshot,
};
use lunco_workbench_state::RuntimeSurfaceLayouts;
use serde::{Deserialize, Serialize};

/// Persisted visibility of the optional viewport overlays. Stored under the
/// `"overlays"` key of `settings.json`.
///
/// `Default` is all-off: a fresh install shows the terrain and nothing on top of
/// it. Both fields are opt-IN, the same rule the celestial subsystem and the
/// trajectory lines already follow — content and chrome appear because something
/// asked for them, never because a default said yes.
#[derive(Resource, Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub(crate) struct OverlaySettings {
    /// Persisted schema marker. A missing marker represents settings written
    /// before the HUD's opt-in default was made explicit and is migrated below.
    #[serde(default = "overlay_settings_schema_version")]
    schema_version: u8,
    #[serde(default)]
    /// The sky-time pill (top-left): the shared CelestialTime epoch.
    pub sky_clock: Option<bool>,
    #[serde(default)]
    /// The view-mode switcher pill (top-centre): Surface / Moon / Earth, which
    /// doubles as the readout of which body the camera is focused on.
    pub view_switcher: Option<bool>,
}

const OVERLAY_SETTINGS_SCHEMA_VERSION: u8 = 1;

fn overlay_settings_schema_version() -> u8 {
    // A missing marker identifies settings written before versioned overlay
    // preferences existed. Fresh defaults set the current version explicitly.
    0
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            schema_version: OVERLAY_SETTINGS_SCHEMA_VERSION,
            sky_clock: None,
            view_switcher: None,
        }
    }
}

impl SettingsSection for OverlaySettings {
    const KEY: &'static str = "overlays";

    fn migrate_persisted(&mut self) {
        if self.schema_version < OVERLAY_SETTINGS_SCHEMA_VERSION {
            self.sky_clock = None;
            self.schema_version = OVERLAY_SETTINGS_SCHEMA_VERSION;
        }
    }
}

/// `run_if` for the sky-clock overlay.
pub(crate) fn sky_clock_visible(settings: Option<Res<OverlaySettings>>) -> bool {
    settings.is_some_and(|s| s.sky_clock.unwrap_or(false))
}

/// Contribute celestial clock controls to the Time menu. Visibility belongs
/// to View → HUDs.
///
/// Registered at `Startup`; a no-op when the workbench layout is absent (headless
/// runs, `luncosim test`), which is why it takes `&mut World` and bails rather than
/// requiring the resource.
pub(crate) fn register_time_menu(world: &mut World) {
    let Some(mut menus) = world.get_resource_mut::<WorkbenchMenuRegistry>() else {
        return;
    };
    menus.register_time_menu(super::celestial_time::sky_clock_menu);
}

const CELESTIAL_VIEW_SURFACE_ID: &str = "celestial-view";

fn scene_view_available(ctx: &MenuCtx<'_>) -> bool {
    super::interactive_scene_view(
        ctx.resource::<WorkbenchSnapshot>(),
        ctx.resource::<lunco_viewport_core::SceneViewport>(),
        ctx.resource::<lunco_workbench_core::presentation::ViewportPlaceholder>(),
    )
}

/// Register the native owners in the common HUD menu.
fn register_hud_settings_menu(world: &mut World) {
    let Some(mut menus) = world.get_resource_mut::<WorkbenchMenuRegistry>() else {
        return;
    };
    menus.register_hud_menu(lunco_workbench_core::HudMenuGroup::BuiltIn, |menu, ctx| {
        let Some(overlays) = ctx.resource::<OverlaySettings>().copied() else {
            return;
        };
        let available = scene_view_available(ctx);
        lunco_viz::graph_hud_menu(menu, ctx, available);
        super::camera_feed::camera_hud_menu(menu, ctx, available);
        let shown = |preference: Option<bool>| HudVisibility {
            enabled: preference.unwrap_or(false),
            available,
        };
        let preference = overlays.sky_clock;
        menu.hud(
            "sky_clock",
            "Time HUD",
            shown(preference),
            preference,
            move |ctx, sky_clock| {
                ctx.set_resource(OverlaySettings {
                    sky_clock,
                    ..overlays
                });
            },
        );
        let preference = overlays.view_switcher;
        menu.hud(
            "view_switcher",
            "Surface view switcher",
            shown(preference),
            preference,
            move |ctx, view_switcher| {
                ctx.set_resource(OverlaySettings {
                    view_switcher,
                    ..overlays
                });
            },
        );
        let moved = ctx
            .resource::<RuntimeSurfaceLayouts>()
            .is_some_and(|layouts| layouts.get(CELESTIAL_VIEW_SURFACE_ID).is_some());
        menu.item(
            "reset_view_switcher",
            "Reset the switcher's position",
            |ctx| {
                let Some(mut layouts) = ctx.resource::<RuntimeSurfaceLayouts>().cloned() else {
                    return;
                };
                if layouts.reset(CELESTIAL_VIEW_SURFACE_ID) {
                    ctx.set_resource(layouts);
                }
            },
        )
        .hint("Restore the authored top-centre position for this Twin")
        .enabled(moved, "The switcher is at its authored position");
    });
}

fn set_all_native_hud_visibility(
    event: On<SetAllHudVisibility>,
    mut overlays: ResMut<OverlaySettings>,
) {
    let preference = Some(event.0);
    if overlays.sky_clock != preference {
        overlays.sky_clock = preference;
    }
    if overlays.view_switcher != preference {
        overlays.view_switcher = preference;
    }
}

/// Registers [`OverlaySettings`] (persisted) and its menu rows.
pub(crate) fn plugin(app: &mut App) {
    app.register_settings_section::<OverlaySettings>();
    lunco_ui::settings_panel::register_settings_page(
        app,
        "time",
        "Time",
        super::celestial_time::sky_clock_rows,
    );
    app.add_systems(Startup, (register_time_menu, register_hud_settings_menu))
        .add_observer(set_all_native_hud_visibility);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_hides_the_sky_clock() {
        assert!(!OverlaySettings::default().sky_clock.unwrap_or(false));
    }

    #[test]
    fn legacy_persisted_sky_clock_is_migrated_off_once() {
        let mut settings: OverlaySettings = serde_json::from_value(serde_json::json!({
            "sky_clock": true,
            "view_switcher": false,
        }))
        .expect("legacy overlay settings");
        settings.migrate_persisted();
        assert!(!settings.sky_clock.unwrap_or(false));
        assert_eq!(settings.schema_version, OVERLAY_SETTINGS_SCHEMA_VERSION);
    }

    #[test]
    fn migrated_opt_in_remains_persisted() {
        let mut settings = OverlaySettings {
            schema_version: OVERLAY_SETTINGS_SCHEMA_VERSION,
            sky_clock: Some(true),
            view_switcher: None,
        };
        settings.migrate_persisted();
        assert!(settings.sky_clock.unwrap_or(false));
    }
}
