//! Optional steady frame pacing for the focused workbench window.
//!
//! The window is uncapped unless the user chooses a target: the interactive loop
//! renders as fast as the CPU and GPU allow. Its frame intervals then follow every variation in per-frame work (most visibly
//! the frames that carry a 60 Hz simulation tick), and the sustained full load
//! drives a laptop into its power and thermal limits, lowering clock speed for
//! every thread. Pacing to a target rate gives evenly spaced frames and leaves
//! headroom that keeps the processor out of those limits.
//!
//! The limiter runs in [`FramePace`], after `Last`: it waits until the frame's slot (a
//! high-resolution sleep, then a short spin for precision) so input is sampled
//! fresh at the start of the next frame. A frame that overruns its slot starts
//! the next slot from its own end; pacing never runs frames back-to-back to
//! catch up. Explicit max-speed work — continuous pacing demand (offline
//! recording, `--no-throttle`) or `SimulationExecutionMode::MaxSpeed` — runs
//! unpaced. While the main view is covered by the loading backdrop, the window
//! draws only its interface, at [`COVERED_FRAME_INTERVAL`], and leaves the
//! processor to the scene load. Unfocused windows keep the reactive update modes chosen by the
//! host's pacing owner.

use bevy::platform::time::Instant;
use std::time::Duration;

use bevy::prelude::*;
use lunco_ui::property_panel::{Rows, change};
use lunco_viewport_core::SceneViewport;
use lunco_workbench_core::PanelCtx;
use serde::{Deserialize, Serialize};

/// Frame-rate targets offered in the Settings panel; `None` is uncapped.
pub const FRAME_RATE_CHOICES: [Option<u16>; 5] = [None, Some(60), Some(90), Some(120), Some(144)];

/// Accepted frame-rate targets, in frames per second.
pub const FRAME_RATE_RANGE: std::ops::RangeInclusive<u16> = 15..=500;

/// Final part of a wait spent spinning; sleeping wakes up too coarsely to
/// land on the slot.
const SPIN_MARGIN: Duration = Duration::from_micros(800);

/// Frame interval while a scene load covers the main view: enough for the
/// loading notice to move.
const COVERED_FRAME_INTERVAL: Duration = Duration::from_millis(66);

/// Version of the stored section; an older one is migrated when it is read.
const FRAME_PACING_SCHEMA_VERSION: u32 = 1;

/// The default that unversioned sections stored without the user's choosing it.
const UNVERSIONED_DEFAULT_FPS: u16 = 120;

/// Persisted frame pacing. Stored under `"frame_pacing"`.
#[derive(Resource, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct FramePacingSettings {
    /// Version of this stored section; a section without one reads as 0.
    #[serde(default)]
    schema_version: u32,
    /// Target frames per second for the focused window; `None` is uncapped.
    pub target_fps: Option<u16>,
}

impl Default for FramePacingSettings {
    fn default() -> Self {
        Self {
            schema_version: FRAME_PACING_SCHEMA_VERSION,
            target_fps: None,
        }
    }
}

impl FramePacingSettings {
    /// Interval between frame slots, or `None` when uncapped.
    pub fn interval(&self) -> Option<Duration> {
        self.target_fps
            .map(|fps| Duration::from_secs_f64(1.0 / f64::from(fps.max(1))))
    }
}

impl lunco_settings::SettingsSection for FramePacingSettings {
    const KEY: &'static str = "frame_pacing";

    fn validate_section(&self) -> Result<(), String> {
        match self.target_fps {
            Some(fps) if !FRAME_RATE_RANGE.contains(&fps) => Err(format!(
                "target_fps must be within {}..={}, got {fps}",
                FRAME_RATE_RANGE.start(),
                FRAME_RATE_RANGE.end()
            )),
            _ => Ok(()),
        }
    }

    /// The settings file lists every section's defaults, so an unversioned
    /// section holds the old default whether or not the user chose it.
    fn migrate_persisted(&mut self) {
        if self.schema_version == 0 {
            self.schema_version = FRAME_PACING_SCHEMA_VERSION;
            if self.target_fps == Some(UNVERSIONED_DEFAULT_FPS) {
                self.target_fps = None;
            }
        }
    }
}

/// End of the most recent paced frame.
#[derive(Resource, Default)]
struct FrameSlot {
    last_end: Option<Instant>,
}

/// Main-loop schedule that runs after `Last`; it holds only the frame limiter.
#[derive(bevy::ecs::schedule::ScheduleLabel, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FramePace;

/// Install frame pacing.
pub(crate) fn install(app: &mut App) {
    lunco_ui::settings_panel::register_settings_page(app, "interface", "Interface", frame_rate_row);
    use lunco_settings::AppSettingsExt;
    app.register_settings_section::<FramePacingSettings>();
    app.init_resource::<FrameSlot>()
        .init_schedule(FramePace)
        .add_systems(FramePace, pace_frame);
    app.world_mut()
        .resource_mut::<bevy::app::MainScheduleOrder>()
        .insert_after(Last, FramePace);
}

/// Whether the current frame should be paced.
fn pacing_applies(world: &World) -> bool {
    let max_speed = world
        .get_resource::<lunco_core_runtime::SimulationExecutionMode>()
        .is_some_and(|mode| *mode == lunco_core_runtime::SimulationExecutionMode::MaxSpeed);
    let continuous = world
        .get_resource::<lunco_core_runtime::FramePacingDemand>()
        .is_some_and(lunco_core_runtime::FramePacingDemand::continuous_wanted);
    !max_speed && !continuous
}

/// Interval of the current frame: the user's target, held down while the main
/// view is covered and not drawing behind the cover.
fn frame_interval(target: Option<Duration>, viewport: Option<&SceneViewport>) -> Option<Duration> {
    let covered = viewport.is_some_and(|viewport| {
        viewport.visible && viewport.is_loading() && !viewport.rendering_behind_cover
    });
    if covered {
        Some(target.map_or(COVERED_FRAME_INTERVAL, |target| {
            target.max(COVERED_FRAME_INTERVAL)
        }))
    } else {
        target
    }
}

/// Next slot after a frame that ended at `now`, given the previous frame end.
fn next_slot(previous_end: Option<Instant>, interval: Duration, now: Instant) -> Option<Instant> {
    let target = previous_end? + interval;
    (target > now).then_some(target)
}

/// Wait for the frame's slot, then record its end.
fn pace_frame(world: &mut World) {
    // Marks the end of every frame's work, paced or not.
    let _span = info_span!("frame_pacing").entered();
    let interval = frame_interval(
        world.resource::<FramePacingSettings>().interval(),
        world.get_resource::<SceneViewport>(),
    );
    let now = Instant::now();
    let Some(interval) = interval.filter(|_| pacing_applies(world)) else {
        world.resource_mut::<FrameSlot>().last_end = None;
        return;
    };
    let previous = world.resource::<FrameSlot>().last_end;
    let end = match next_slot(previous, interval, now) {
        Some(target) => {
            let _span = info_span!("frame_pacing_wait").entered();
            if let Some(sleep) = target.checked_duration_since(now + SPIN_MARGIN) {
                std::thread::sleep(sleep);
            }
            while Instant::now() < target {
                std::hint::spin_loop();
            }
            target
        }
        // An overrun (or the first paced frame) starts the next slot from
        // its own end instead of compressing the following frames.
        None => now,
    };
    world.resource_mut::<FrameSlot>().last_end = Some(end);
}

/// The frame rate, on the Interface page of the Settings panel.
fn frame_rate_row(rows: &mut Rows, ctx: &mut PanelCtx) {
    let Some(settings) = ctx.resource::<FramePacingSettings>() else {
        return;
    };
    let mut choices = FRAME_RATE_CHOICES.to_vec();
    if !choices.contains(&settings.target_fps) {
        choices.push(settings.target_fps);
    }
    rows.hint("Render evenly spaced frames at this rate while the window is focused. Uncapped renders as fast as possible, and frame intervals vary with load.")
        .pick(
            "target_fps",
            "Frame rate",
            &settings.target_fps,
            choices.into_iter().map(|choice| {
                let label = choice.map_or("Uncapped".to_owned(), |fps| format!("{fps} fps"));
                (choice, label)
            }),
            change(|settings: &mut FramePacingSettings, fps| settings.target_fps = fps),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_follow_the_previous_end_and_overruns_restart_from_now() {
        let interval = Duration::from_millis(8);
        let start = Instant::now();
        assert_eq!(
            next_slot(None, interval, start),
            None,
            "the first frame is not delayed"
        );
        assert_eq!(
            next_slot(Some(start), interval, start + Duration::from_millis(3)),
            Some(start + interval)
        );
        assert_eq!(
            next_slot(Some(start), interval, start + Duration::from_millis(11)),
            None,
            "an overrun is not followed by a catch-up burst"
        );
    }

    #[test]
    fn a_covered_view_is_paced_down_until_it_draws() {
        let target = Some(Duration::from_millis(8));
        let mut viewport = SceneViewport {
            visible: true,
            ..Default::default()
        };
        assert_eq!(frame_interval(target, Some(&viewport)), target);
        viewport.loading_since = Some(Instant::now());
        for user_target in [target, None] {
            assert_eq!(
                frame_interval(user_target, Some(&viewport)),
                Some(COVERED_FRAME_INTERVAL)
            );
        }
        viewport.rendering_behind_cover = true;
        assert_eq!(frame_interval(target, Some(&viewport)), target);
        viewport.rendering_behind_cover = false;
        viewport.visible = false;
        assert_eq!(
            frame_interval(target, Some(&viewport)),
            target,
            "another panel is in use while the hidden view loads"
        );
    }

    #[test]
    fn target_rate_is_validated() {
        use lunco_settings::SettingsSection;
        assert_eq!(
            FramePacingSettings::default().interval(),
            None,
            "the window is uncapped until the user chooses a rate"
        );
        assert!(FramePacingSettings::default().validate_section().is_ok());
        for fps in [0, 14, 501] {
            assert!(
                FramePacingSettings {
                    target_fps: Some(fps),
                    ..default()
                }
                .validate_section()
                .is_err()
            );
        }
        assert_eq!(
            FramePacingSettings {
                target_fps: Some(125),
                ..default()
            }
            .interval(),
            Some(Duration::from_millis(8))
        );
    }

    #[test]
    fn a_stored_old_default_becomes_uncapped_once() {
        use lunco_settings::SettingsSection;
        let read = |stored: &str| {
            let mut settings: FramePacingSettings = serde_json::from_str(stored).unwrap();
            settings.migrate_persisted();
            settings.target_fps
        };
        assert_eq!(read(r#"{"target_fps":120}"#), None);
        assert_eq!(read(r#"{"target_fps":60}"#), Some(60));
        let mut chosen = FramePacingSettings::default();
        chosen.target_fps = Some(120);
        let stored = serde_json::to_string(&chosen).unwrap();
        assert_eq!(read(&stored), Some(120), "a rate chosen since then stays");
    }

    #[test]
    fn max_speed_work_is_not_paced() {
        let mut world = World::new();
        assert!(pacing_applies(&world));
        world.insert_resource(lunco_core_runtime::SimulationExecutionMode::MaxSpeed);
        assert!(!pacing_applies(&world));
        world.insert_resource(lunco_core_runtime::SimulationExecutionMode::Realtime);
        let mut demand = lunco_core_runtime::FramePacingDemand::default();
        demand.acquire_continuous();
        world.insert_resource(demand);
        assert!(!pacing_applies(&world));
    }
}
