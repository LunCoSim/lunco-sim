//! Demand-driven scheduling of the workbench's primary egui pass.
//!
//! An immediate-mode pass rebuilds every visible widget, so running it on every
//! rendered frame ties the cost of the whole workbench chrome to the render
//! rate even when nothing on screen can change. The workbench therefore owns
//! the primary context's pass (`EguiContextSettings::run_manually`) and runs it
//! only when there is something to show:
//!
//! * input is pending for the context — pointer, keys, scroll, IME, files,
//!   focus, modifiers, window size or scale. Interaction latency is unchanged:
//!   the pass that consumes an input event runs in the frame that delivered it;
//! * egui's own repaint deadline is due — animations, tooltips, the text
//!   cursor, or a panel's `request_repaint_after`;
//! * code outside the pass asked for a repaint through [`UiRepaint`];
//! * a window screenshot or an offline recording needs the current frame;
//! * the live-content interval of [`InterfaceRefreshSettings`] elapsed, which
//!   bounds how stale a value read from the world can become in the chrome.
//!
//! When no pass runs, the workbench re-presents the paint jobs of the most
//! recent pass (bevy_egui moves them into the render world every frame) and
//! input accumulates in `EguiInput` until the next pass consumes it. Pass-time
//! geometry consumers (`ScenePickGate`, `PanelRects`, `HelpAnchors`) already
//! retain their last pass, so a skipped frame leaves them coherent.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bevy::prelude::*;
use bevy::render::view::screenshot::Screenshot;
use bevy_egui::{
    EguiContext, EguiContextSettings, EguiFullOutput, EguiInput, EguiPostUpdateSet,
    EguiPrimaryContextPass, EguiRenderOutput, PrimaryEguiContext, egui,
};
use serde::{Deserialize, Serialize};

/// Lowest and highest accepted live-content refresh rates.
pub const LIVE_REFRESH_HZ_RANGE: std::ops::RangeInclusive<u16> = 1..=240;

/// Live-content refresh rates offered in the Settings menu.
pub const LIVE_REFRESH_HZ_CHOICES: [u16; 4] = [10, 30, 60, 120];

/// How the workbench schedules its interface passes.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceRefreshMode {
    /// Redraw on demand: input, egui repaint requests, explicit requests,
    /// captures, and live content at [`InterfaceRefreshSettings::live_refresh_hz`].
    #[default]
    Adaptive,
    /// Redraw the interface on every rendered frame.
    EveryFrame,
}

/// Persisted interface refresh policy. Stored under `"interface_refresh"`.
#[derive(Resource, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct InterfaceRefreshSettings {
    /// Pass scheduling policy.
    pub mode: InterfaceRefreshMode,
    /// Upper bound, in Hz, on how often adaptive mode refreshes world-derived
    /// values when nothing else asks for a pass.
    pub live_refresh_hz: u16,
}

impl Default for InterfaceRefreshSettings {
    fn default() -> Self {
        Self {
            mode: InterfaceRefreshMode::Adaptive,
            live_refresh_hz: 30,
        }
    }
}

impl InterfaceRefreshSettings {
    /// Interval after which adaptive mode refreshes live content.
    pub fn live_interval(&self) -> Duration {
        Duration::from_secs_f64(1.0 / f64::from(self.live_refresh_hz.max(1)))
    }
}

impl lunco_settings::SettingsSection for InterfaceRefreshSettings {
    const KEY: &'static str = "interface_refresh";

    fn validate_section(&self) -> Result<(), String> {
        if LIVE_REFRESH_HZ_RANGE.contains(&self.live_refresh_hz) {
            Ok(())
        } else {
            Err(format!(
                "live_refresh_hz must be within {}..={} Hz, got {}",
                LIVE_REFRESH_HZ_RANGE.start(),
                LIVE_REFRESH_HZ_RANGE.end(),
                self.live_refresh_hz
            ))
        }
    }
}

/// Request an interface pass from code that runs outside it.
///
/// Systems that change state the chrome presents, without user input, call
/// [`UiRepaint::request`] to show it on the next pass decision instead of at
/// the live-content interval. Cloning shares the same request; it takes only
/// shared access, so requesters never serialize on it.
#[derive(Resource, Clone, Default)]
pub struct UiRepaint(Arc<AtomicBool>);

impl UiRepaint {
    /// Run the interface pass at the next decision point. Ordering a
    /// requester before [`WorkbenchUiPassSet`] makes it this frame.
    pub fn request(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn take(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
}

/// The system set that decides and runs the primary interface pass.
///
/// It runs in `PostUpdate` inside `EguiPostUpdateSet::EndPass`, before
/// bevy_egui's own context loop, so it sees every input, request and capture
/// produced earlier in the frame.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorkbenchUiPassSet;

/// Why the most recent interface pass ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiPassReason {
    /// The policy is [`InterfaceRefreshMode::EveryFrame`].
    EveryFrame,
    /// No pass has run for this context yet.
    FirstPass,
    /// Input was pending for the context.
    Input,
    /// egui's repaint deadline was due.
    EguiRepaint,
    /// [`UiRepaint::request`] was called.
    Requested,
    /// A window screenshot or offline recording needs the current frame.
    Capture,
    /// The live-content interval elapsed.
    LiveRefresh,
}

impl UiPassReason {
    /// Short user-facing label.
    pub fn label(self) -> &'static str {
        match self {
            Self::EveryFrame => "every frame",
            Self::FirstPass => "first pass",
            Self::Input => "input",
            Self::EguiRepaint => "animation",
            Self::Requested => "request",
            Self::Capture => "capture",
            Self::LiveRefresh => "live update",
        }
    }
}

/// Measured interface pass rate, refreshed once per second.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiPassStats {
    /// Interface passes per second over the last completed window.
    pub passes_per_second: f32,
    /// Application frames per second over the same window.
    pub frames_per_second: f32,
    /// Reason for the most recent pass.
    pub last_reason: Option<UiPassReason>,
}

/// Inputs to the pass decision, gathered once per frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PassDemand {
    pub every_frame: bool,
    pub first_pass: bool,
    pub input: bool,
    pub egui_due: bool,
    pub requested: bool,
    pub capture: bool,
    pub live_due: bool,
}

/// Decide whether this frame needs an interface pass, and why. The order only
/// selects the reported reason; any demand runs the pass.
pub(crate) fn decide(demand: PassDemand) -> Option<UiPassReason> {
    if demand.every_frame {
        Some(UiPassReason::EveryFrame)
    } else if demand.first_pass {
        Some(UiPassReason::FirstPass)
    } else if demand.input {
        Some(UiPassReason::Input)
    } else if demand.capture {
        Some(UiPassReason::Capture)
    } else if demand.requested {
        Some(UiPassReason::Requested)
    } else if demand.egui_due {
        Some(UiPassReason::EguiRepaint)
    } else if demand.live_due {
        Some(UiPassReason::LiveRefresh)
    } else {
        None
    }
}

/// Raw-input state that changes egui's output without producing an event.
#[derive(Clone, Debug, PartialEq)]
struct InputSignature {
    screen_rect: Option<egui::Rect>,
    pixels_per_point: Option<f32>,
    focused: bool,
    hovered_files: usize,
    system_theme: Option<egui::Theme>,
}

impl InputSignature {
    fn of(input: &egui::RawInput) -> Self {
        Self {
            screen_rect: input.screen_rect,
            pixels_per_point: input
                .viewports
                .get(&egui::ViewportId::ROOT)
                .and_then(|viewport| viewport.native_pixels_per_point),
            focused: input.focused,
            hovered_files: input.hovered_files.len(),
            system_theme: input.system_theme,
        }
    }
}

/// Whether `input` carries anything the next pass must consume or reflect.
fn input_pending(input: &egui::RawInput, last: Option<&InputSignature>) -> bool {
    !input.events.is_empty()
        || !input.dropped_files.is_empty()
        || last.is_none_or(|last| *last != InputSignature::of(input))
}

/// What the scheduler did for the primary context in the current frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FrameOutcome {
    /// The scheduler does not own a primary pass (no single manual context).
    #[default]
    Unmanaged,
    /// A pass ran and produced new paint jobs.
    Passed,
    /// No pass ran; the previous paint jobs must be presented again.
    Skipped,
}

/// Scheduler state for the primary context.
#[derive(Resource, Default)]
struct UiPassState {
    /// This frame's scheduling outcome, read by paint-job retention.
    outcome: FrameOutcome,
    /// Paint jobs of the most recent pass. bevy_egui moves the render output
    /// into the render world each frame, so a skipped frame presents a copy.
    paint_jobs: Vec<egui::ClippedPrimitive>,
    /// Real time of the most recent pass.
    last_pass: Option<Duration>,
    /// Real time at which egui asked for its next pass.
    egui_due: Option<Duration>,
    /// Raw-input state consumed by the most recent pass.
    input_signature: Option<InputSignature>,
    /// Start of the current statistics window.
    window_start: Option<Duration>,
    window_frames: u32,
    window_passes: u32,
}

impl UiPassState {
    fn record_frame(&mut self, now: Duration, passed: bool, stats: &mut UiPassStats) {
        let start = *self.window_start.get_or_insert(now);
        self.window_frames += 1;
        self.window_passes += u32::from(passed);
        let elapsed = now.saturating_sub(start);
        if elapsed >= Duration::from_secs(1) {
            let seconds = elapsed.as_secs_f32();
            stats.passes_per_second = self.window_passes as f32 / seconds;
            stats.frames_per_second = self.window_frames as f32 / seconds;
            self.window_start = Some(now);
            self.window_frames = 0;
            self.window_passes = 0;
        }
    }
}

/// Install demand-driven scheduling for the primary interface pass.
pub(crate) fn install(app: &mut App) {
    use lunco_settings::AppSettingsExt;
    app.register_settings_section::<InterfaceRefreshSettings>();
    app.init_resource::<UiRepaint>()
        .init_resource::<UiPassState>()
        .init_resource::<UiPassStats>()
        .add_observer(own_primary_pass)
        .configure_sets(
            PostUpdate,
            WorkbenchUiPassSet
                .in_set(EguiPostUpdateSet::EndPass)
                .before(bevy_egui::run_egui_context_pass_loop_system),
        )
        .add_systems(PostUpdate, run_primary_ui_pass.in_set(WorkbenchUiPassSet))
        .add_systems(
            PostUpdate,
            retain_primary_paint_jobs
                .after(EguiPostUpdateSet::ProcessOutput)
                .before(EguiPostUpdateSet::PostProcessOutput),
        );
}

/// Keep the latest pass's paint jobs and present them on frames without a pass.
///
/// Render extraction takes `EguiRenderOutput` every frame. A pass frame
/// records the freshly tessellated jobs; a skipped frame restores them so the
/// interface stays on screen. Texture deltas are never replayed: they belong to
/// the pass that produced them and bevy_egui drains them on that frame.
fn retain_primary_paint_jobs(
    mut state: ResMut<UiPassState>,
    mut outputs: Query<&mut EguiRenderOutput, With<PrimaryEguiContext>>,
) {
    let Ok(mut output) = outputs.single_mut() else {
        return;
    };
    match state.outcome {
        FrameOutcome::Unmanaged => {}
        FrameOutcome::Passed => state.paint_jobs.clone_from(&output.paint_jobs),
        FrameOutcome::Skipped => output.paint_jobs.clone_from(&state.paint_jobs),
    }
}

/// The workbench owns the primary context's pass. Setting this when the
/// context is created guarantees bevy_egui never begins a pass for it.
fn own_primary_pass(
    added: On<Add<PrimaryEguiContext>>,
    mut settings: Query<&mut EguiContextSettings>,
) {
    if let Ok(mut settings) = settings.get_mut(added.entity) {
        settings.run_manually = true;
    }
}

type PrimaryContextQuery<'w> = (
    Entity,
    &'w mut EguiContext,
    &'w mut EguiInput,
    &'w EguiContextSettings,
);

/// Decide whether the primary interface pass runs this frame and run it.
///
/// A pass mirrors bevy_egui's context loop: it consumes the accumulated input,
/// runs [`EguiPrimaryContextPass`] and stores the output for bevy_egui's output
/// processing. A skipped frame removes the output buffer so that processing
/// leaves the previous paint jobs and platform state in place.
fn run_primary_ui_pass(
    world: &mut World,
    contexts: &mut QueryState<PrimaryContextQuery<'static>, With<PrimaryEguiContext>>,
    screenshots: &mut QueryState<(), With<Screenshot>>,
) -> Result {
    let now = world.resource::<Time<Real>>().elapsed();
    let settings = *world.resource::<InterfaceRefreshSettings>();
    let requested = world.resource::<UiRepaint>().take();
    let capture = !screenshots.query(world).is_empty() || offline_recording_active(world);

    let Some((entity, ctx, input_pending_now)) =
        world.resource_scope(|world, state: Mut<UiPassState>| {
            let mut contexts = contexts.query_mut(world);
            let mut iter = contexts.iter_mut();
            match (iter.next(), iter.next()) {
                (Some((entity, mut context, input, settings)), None) if settings.run_manually => {
                    Some((
                        entity,
                        context.get_mut().clone(),
                        input_pending(&input.0, state.input_signature.as_ref()),
                    ))
                }
                _ => None,
            }
        })
    else {
        world.resource_mut::<UiPassState>().outcome = FrameOutcome::Unmanaged;
        return Ok(());
    };

    let state = world.resource::<UiPassState>();
    let demand = PassDemand {
        every_frame: settings.mode == InterfaceRefreshMode::EveryFrame,
        first_pass: state.last_pass.is_none(),
        input: input_pending_now,
        // A request made outside a pass while none is scheduled lowers egui's
        // stored delay without a known deadline; honour it immediately.
        egui_due: state.egui_due.is_some_and(|due| due <= now)
            || (state.egui_due.is_none() && ctx.has_requested_repaint()),
        requested,
        capture,
        live_due: state
            .last_pass
            .is_none_or(|last| now.saturating_sub(last) >= settings.live_interval()),
    };

    let Some(reason) = decide(demand) else {
        // Input stays in `EguiInput` for the next pass. Without an output
        // buffer, bevy_egui's output processing keeps the previous paint jobs.
        world.entity_mut(entity).remove::<EguiFullOutput>();
        world.resource_mut::<UiPassState>().outcome = FrameOutcome::Skipped;
        record_frame(world, now, false, None);
        return Ok(());
    };

    // Same consumption as bevy_egui's pass: volatile input moves into the
    // pass, persistent viewport state stays for later frames.
    let input = world
        .get_mut::<EguiInput>(entity)
        .expect("the primary context was queried with its input")
        .take();
    {
        let mut state = world.resource_mut::<UiPassState>();
        state.input_signature = Some(InputSignature::of(&input));
        state.last_pass = Some(now);
        state.outcome = FrameOutcome::Passed;
    }
    let mut result = Ok(());
    // One bounded zone name per reason, so a capture attributes each pass.
    let pass_span = info_span!("workbench_ui_pass", reason = reason.label()).entered();
    let output = ctx.run_ui(input, |_| {
        result = world.try_run_schedule(EguiPrimaryContextPass);
    });
    drop(pass_span);
    let delay = output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |viewport| viewport.repaint_delay);
    world.resource_mut::<UiPassState>().egui_due =
        (delay != Duration::MAX).then(|| now.saturating_add(delay));
    world
        .entity_mut(entity)
        .insert(EguiFullOutput(Some(output)));
    record_frame(world, now, true, Some(reason));
    result.map_err(Into::into)
}

fn record_frame(world: &mut World, now: Duration, passed: bool, reason: Option<UiPassReason>) {
    world.resource_scope(|world, mut state: Mut<UiPassState>| {
        let mut stats = world.resource_mut::<UiPassStats>();
        state.record_frame(now, passed, &mut stats);
        if reason.is_some() {
            stats.last_reason = reason;
        }
    });
}

#[cfg(feature = "api")]
fn offline_recording_active(world: &World) -> bool {
    world
        .get_resource::<lunco_capture::screenshot::OfflineRecordingState>()
        .is_some_and(|recording| recording.active)
}

#[cfg(not(feature = "api"))]
fn offline_recording_active(_world: &World) -> bool {
    false
}

/// Settings > Interface: the refresh policy and its measured pass rate.
pub(crate) fn register_settings_submenu(world: &mut World) {
    let Some(mut menus) = world.get_resource_mut::<lunco_workbench_core::WorkbenchMenuRegistry>()
    else {
        return;
    };
    menus.register_settings_submenu("Interface", |ui, ctx| {
        let Some(current) = ctx.resource::<InterfaceRefreshSettings>().copied() else {
            return;
        };
        ui.label(
            egui::RichText::new("Interface refresh")
                .text_style(lunco_theme::TypographyRole::Label.text_style())
                .weak(),
        );
        let mut next = current;
        ui.radio_value(&mut next.mode, InterfaceRefreshMode::Adaptive, "Adaptive")
            .on_hover_text(
                "Redraw the interface on input, animation and requests, and refresh live \
                 values at the rate below. The 3D view keeps its full frame rate.",
            );
        ui.radio_value(
            &mut next.mode,
            InterfaceRefreshMode::EveryFrame,
            "Every frame",
        )
        .on_hover_text("Redraw the whole interface on every rendered frame.");
        ui.add_enabled_ui(next.mode == InterfaceRefreshMode::Adaptive, |ui| {
            ui.horizontal(|ui| {
                ui.label("Live values");
                for hz in LIVE_REFRESH_HZ_CHOICES {
                    ui.selectable_value(&mut next.live_refresh_hz, hz, format!("{hz} Hz"));
                }
            });
        });
        if let Some(stats) = ctx.resource::<UiPassStats>()
            && stats.frames_per_second > 0.0
        {
            let reason = stats.last_reason.map_or(String::new(), |reason| {
                format!(" · last: {}", reason.label())
            });
            ui.label(
                egui::RichText::new(format!(
                    "{:.0} interface passes/s at {:.0} frames/s{reason}",
                    stats.passes_per_second, stats.frames_per_second
                ))
                .weak(),
            );
        }
        if next != current {
            ctx.set_resource(next);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_adaptive_frames_need_no_pass() {
        assert_eq!(decide(PassDemand::default()), None);
    }

    #[test]
    fn every_demand_runs_a_pass() {
        let demands = [
            PassDemand {
                every_frame: true,
                ..default()
            },
            PassDemand {
                first_pass: true,
                ..default()
            },
            PassDemand {
                input: true,
                ..default()
            },
            PassDemand {
                egui_due: true,
                ..default()
            },
            PassDemand {
                requested: true,
                ..default()
            },
            PassDemand {
                capture: true,
                ..default()
            },
            PassDemand {
                live_due: true,
                ..default()
            },
        ];
        for demand in demands {
            assert!(decide(demand).is_some(), "{demand:?}");
        }
    }

    #[test]
    fn input_events_and_window_state_are_pending_input() {
        let idle = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let consumed = InputSignature::of(&idle);
        assert!(!input_pending(&idle, Some(&consumed)));
        assert!(
            input_pending(&idle, None),
            "the first pass consumes initial window state"
        );

        let mut moved = idle.clone();
        moved
            .events
            .push(egui::Event::PointerMoved(egui::pos2(4.0, 2.0)));
        assert!(input_pending(&moved, Some(&consumed)));

        let mut resized = idle.clone();
        resized.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 600.0),
        ));
        assert!(input_pending(&resized, Some(&consumed)));

        let mut unfocused = idle.clone();
        unfocused.focused = !idle.focused;
        assert!(input_pending(&unfocused, Some(&consumed)));
    }

    #[test]
    fn live_refresh_rate_is_validated() {
        use lunco_settings::SettingsSection;
        assert!(
            InterfaceRefreshSettings::default()
                .validate_section()
                .is_ok()
        );
        for live_refresh_hz in [0, 241] {
            let settings = InterfaceRefreshSettings {
                live_refresh_hz,
                ..default()
            };
            assert!(settings.validate_section().is_err());
        }
        let settings = InterfaceRefreshSettings {
            live_refresh_hz: 30,
            ..default()
        };
        assert_eq!(
            settings.live_interval(),
            Duration::from_secs_f64(1.0 / 30.0)
        );
    }

    #[test]
    fn skipped_frames_present_the_last_pass_paint_jobs() {
        let mut app = App::new();
        app.init_resource::<UiPassState>()
            .add_systems(Update, retain_primary_paint_jobs);
        let context = app.world_mut().spawn(PrimaryEguiContext).id();
        let job = egui::ClippedPrimitive {
            clip_rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(10.0, 10.0)),
            primitive: egui::epaint::Primitive::Mesh(egui::Mesh::default()),
        };
        let extract = |app: &mut App| {
            // bevy_egui's extraction moves the whole render output each frame.
            std::mem::take(
                &mut *app
                    .world_mut()
                    .get_mut::<EguiRenderOutput>(context)
                    .unwrap(),
            )
        };

        app.world_mut().resource_mut::<UiPassState>().outcome = FrameOutcome::Passed;
        {
            let mut output = app
                .world_mut()
                .get_mut::<EguiRenderOutput>(context)
                .unwrap();
            output.paint_jobs = vec![job.clone()];
            output
                .textures_delta
                .free
                .insert(egui::TextureId::Managed(7));
        }
        app.update();
        let mut passed = extract(&mut app);
        assert_eq!(passed.paint_jobs.len(), 1);
        // The renderer applies the pass's texture deltas exactly once.
        passed.textures_delta.clear();

        app.world_mut().resource_mut::<UiPassState>().outcome = FrameOutcome::Skipped;
        app.update();
        let presented = extract(&mut app);
        assert_eq!(
            presented.paint_jobs.len(),
            1,
            "a skipped frame keeps the interface on screen"
        );
        assert_eq!(presented.paint_jobs[0].clip_rect, job.clip_rect);
        assert!(
            presented.textures_delta.is_empty(),
            "texture deltas belong to their own pass"
        );

        app.world_mut().resource_mut::<UiPassState>().outcome = FrameOutcome::Unmanaged;
        app.update();
        assert!(
            extract(&mut app).paint_jobs.is_empty(),
            "an unmanaged frame is left to bevy_egui"
        );
    }

    #[test]
    fn repaint_requests_are_taken_once() {
        let repaint = UiRepaint::default();
        assert!(!repaint.take());
        repaint.clone().request();
        assert!(repaint.take());
        assert!(!repaint.take());
    }
}
