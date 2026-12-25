//! Backend-neutral transient notification contracts.

use bevy::prelude::*;
use lunco_core::{Command, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue};

/// Show a transient on-screen notification (toast) to the player.
///
/// The application runtime owns the command observer and headless queue lifecycle;
/// [`NotificationSurfacePlugin`] shows the active toasts in a window. Fired from
/// rhai via `notify(msg)` / `notify_kind(msg, kind)` (see the prelude) so a
/// scenario can announce each phase without touching Rust. Each notification
/// is also kept in Recent Events under the `notification` source, at the
/// level of its kind (`error`, `warn`, otherwise `info`).
#[Command(default, window)]
pub struct ShowNotification {
    /// The message text.
    pub text: String,
    /// Visual style: "info" (default), "success", "warn", or "error".
    #[serde(default)]
    #[reflect(default)]
    pub kind: String,
    /// Seconds to display; `0` uses the default (~4.5s).
    #[serde(default)]
    #[reflect(default)]
    pub secs: f32,
}

/// One active on-screen toast.
#[derive(Clone, Debug)]
pub struct Toast {
    /// Message text.
    pub text: String,
    /// Visual style: "info" | "success" | "warn" | "error".
    pub kind: String,
    /// Seconds left before it disappears.
    pub remaining: f32,
    /// Names this toast among those shown.
    pub number: u64,
}

/// Queue of transient on-screen notifications.
///
/// It is always present, including in headless hosts, so the command has one
/// authoritative runtime sink while presentation remains optional.
#[derive(Resource, Default)]
pub struct ScreenNotifications {
    /// Pending toasts, oldest first.
    pub toasts: Vec<Toast>,
    /// How many toasts were ever shown.
    shown: u64,
}

/// The notification owner: the toast queue, the `ShowNotification` command
/// and toast ageing. The World that presents a window installs it; a headless
/// host installs it too, so `notify()` always has its sink.
pub struct NotificationsPlugin;

impl Plugin for NotificationsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ScreenNotifications>();
        // Notifications are a per-client toast — client-local, so a
        // client-targeted presentation scenario may issue them.
        lunco_core::MarkClientLocalExt::mark_client_local::<ShowNotification>(app);
        register_all_commands(app);
        app.add_systems(Update, tick_notifications);
    }
}

/// Exposure namespace of `assets/ui/notifications.html`.
const SURFACE: &str = "notifications";

/// Publishes the toasts to the HTML surface of the World that has a window.
pub struct NotificationSurfacePlugin;

impl Plugin for NotificationSurfacePlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<NotificationsPlugin>() {
            app.add_plugins(NotificationsPlugin);
        }
        app.init_resource::<EngineExposures>().add_systems(
            Update,
            publish_notifications
                .after(tick_notifications)
                .run_if(resource_changed::<ScreenNotifications>),
        );
    }
}

fn publish_notifications(notes: Res<ScreenNotifications>, mut exposures: ResMut<EngineExposures>) {
    exposures.retain_across_scenes(SURFACE);
    let mut surface = exposures.writer(SURFACE);
    let row = |toast: &Toast| {
        ExposureValue::Map(
            [
                ("key", toast.number.to_string()),
                ("kind", toast.kind.clone()),
                ("text", toast.text.clone()),
            ]
            .map(|(name, value)| (name.to_owned(), ExposureValue::Text(value)))
            .into(),
        )
    };
    surface.property(
        "toasts",
        ExposureValue::Array(notes.toasts.iter().map(row).collect()),
    );
    surface.visible(!notes.toasts.is_empty());
}

#[on_command(ShowNotification)]
fn on_show_notification(
    trigger: On<ShowNotification>,
    mut notes: ResMut<ScreenNotifications>,
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
) {
    let cmd = trigger.event();
    let secs = if cmd.secs > 0.0 { cmd.secs } else { 4.5 };
    let kind = if cmd.kind.is_empty() {
        "info"
    } else {
        cmd.kind.as_str()
    }
    .to_string();
    info!("[notify:{kind}] {}", cmd.text);
    // A toast fades; the status history keeps what it said, so a missed
    // notification can still be read in Recent events.
    if let Some(mut bus) = bus {
        use lunco_status_core::status_bus::StatusLevel;
        let level = match kind.as_str() {
            "error" => StatusLevel::Error,
            "warn" => StatusLevel::Warn,
            _ => StatusLevel::Info,
        };
        bus.push("notification", level, cmd.text.clone());
    }
    notes.shown += 1;
    let number = notes.shown;
    notes.toasts.push(Toast {
        text: cmd.text.clone(),
        kind,
        remaining: secs,
        number,
    });
    // Cap the backlog so a chatty script can't grow it unbounded.
    let overflow = notes.toasts.len().saturating_sub(6);
    if overflow > 0 {
        notes.toasts.drain(0..overflow);
    }
}

/// Age out toasts on REAL time (independent of sim pause / rate).
fn tick_notifications(mut notes: ResMut<ScreenNotifications>, time: Res<Time<Real>>) {
    if notes.toasts.is_empty() {
        return;
    }
    // Only a toast that leaves changes what is shown.
    let dt = time.delta_secs();
    let toasts = &mut notes.bypass_change_detection().toasts;
    for t in toasts.iter_mut() {
        t.remaining -= dt;
    }
    if toasts.iter().any(|t| t.remaining <= 0.0) {
        notes.toasts.retain(|t| t.remaining > 0.0);
    }
}

register_commands!(on_show_notification);
