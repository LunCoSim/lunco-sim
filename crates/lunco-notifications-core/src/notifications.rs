//! Backend-neutral transient notification contracts.

use bevy::prelude::*;
use lunco_core::{Command, on_command, register_commands};

/// Show a transient on-screen notification (toast) to the player.
///
/// The application runtime owns the command observer and headless queue lifecycle;
/// optional UI adapters render active toasts. Fired from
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
}

/// Queue of transient on-screen notifications.
///
/// It is always present, including in headless hosts, so the command has one
/// authoritative runtime sink while presentation remains optional.
#[derive(Resource, Default)]
pub struct ScreenNotifications {
    /// Pending toasts, oldest first.
    pub toasts: Vec<Toast>,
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
    notes.toasts.push(Toast {
        text: cmd.text.clone(),
        kind,
        remaining: secs,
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
    let dt = time.delta_secs();
    for t in &mut notes.toasts {
        t.remaining -= dt;
    }
    notes.toasts.retain(|t| t.remaining > 0.0);
}

register_commands!(on_show_notification);
