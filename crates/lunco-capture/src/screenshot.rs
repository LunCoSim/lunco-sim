//! Screenshot capture — the **render-bound half** of `CaptureScreenshot`.
//!
//! # Why it is a separate application capability
//!
//! Taking a picture needs `bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured}`,
//! which live in `bevy_render` → wgpu. That dependency used to sit inside `lunco-api`, behind
//! a `render` feature that was **on by default** — so staying render-free was the *non-default*
//! path, every consumer had to remember `default-features = false`, and **three forgot**
//! (`lunco-doc-bevy`, `lunco-celestial`/`lunco-guided`, `lunco-telemetry`). Each silently
//! re-linked a GPU stack into the `--no-ui` server. Cargo's feature unification makes that
//! invisible to code review; only `cargo tree` sees it. A feature you can forget is a trap
//! that fires forever, so `lunco-api` no longer has one: it **cannot** link a renderer.
//!
//! The GPU half belongs in a small production capability crate shared by every
//! screenshot-taking binary:
//!
//! - `lunco-workbench` already links `bevy_render` (it is the egui shell);
//! - **both** GUI binaries add it (`lunco-luncosim` and `lunica`);
//! - the headless server does **not** link it at all;
//! - it already owns app-level capabilities of exactly this kind (see `perf_hud`).
//!
//! Not `lunco-render-bevy`: **`lunica` takes screenshots and has no 3D renderer.** It links
//! `bevy_render` through egui but never adds `LuncoRenderPlugin`, so putting capture there
//! would silently kill the workbench's screenshots — which is what the MCP `capture_screenshot`
//! tool drives.
//!
//! # The seam
//!
//! `CaptureScreenshot` and `CaptureFromCamera` are ordinary commands with ordinary
//! `#[on_command]` handlers. Their answers arrive late — the PNG does not exist until the GPU
//! hands a frame back — so both register as **deferred commands**
//! (`lunco_api::executor::register_deferred_command`) and answers on the request's
//! correlation id when the capture lands.
//!
//! That mechanism is generic and lives in the substrate; `lunco-api` does not know these
//! render-bound commands. A binary without this plugin never registers the types, so requests
//! resolve as ordinary `CommandNotFound` errors.

/// Update-schedule boundary for the offline recorder's aggregate visual
/// readiness consumer. Domain publishers that mirror scene/terrain/render
/// lifecycle state must run before this set so the gate reads the state produced
/// by the current projection frame rather than one frame of stale progress.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OfflineRecordingReadinessSet;

use std::io::Cursor;

use bevy::asset::RenderAssetUsages;
use bevy::image::TextureFormatPixelInfo;
use bevy::prelude::*;
use bevy::render::gpu_readback::{Readback, ReadbackComplete, ReadbackFailed};
use bevy::render::render_resource::{Extent3d, TextureDimension};
use bevy::render::renderer::RenderDevice;
use bevy::render::view::screenshot::{
    Captured, Capturing, Screenshot, ScreenshotCaptured, ScreenshotFailed,
};
use lunco_api::executor::ApiResponseEvent;
use lunco_api_core::ApiResponse;
use lunco_command_contracts::{Ack, OpId, Reject};
use lunco_core::{Command, on_command, register_commands};
use lunco_core::{DeferredCommandAppExt, PendingApiRequest};
use lunco_render::SceneCamera;
use lunco_tools_bevy::{ToolResult, register_closure_tool};
use lunco_viewport_core::SceneViewport;

use crate::picture_writer::{FFMPEG, PictureWriter, RawPicture, TakeOutputs, ffmpeg_available};
use crate::record_cameras::{RecordCameras, RecordViews, take_outputs};
use crate::signals::{RecordSignalSample, RecordSignals, SignalLog};

/// **The one screenshot command.**
///
/// Declared HERE, next to the only implementation, so a binary with no render backend does
/// not advertise a command it cannot execute — `DiscoverSchema` (and hence the MCP tool list
/// and the generated command reference) only sees it when this plugin is added.
///
/// The reflected fields are the executable API contract used by the handler and generated
/// command schema.
#[Command(default, window)]
pub struct CaptureScreenshot {
    /// Write the PNG to `path` instead of returning the bytes to the caller.
    pub save_to_file: bool,
    /// Destination when `save_to_file`. Empty ⇒ a timestamped name in the cwd.
    pub path: String,
    /// Optional crop `[x, y, w, h]` in physical pixels, applied before save/encode. Empty ⇒
    /// the full frame. Cropping server-side lets a caller zoom into a panel without an
    /// external image tool.
    pub region: Vec<u32>,
}

/// Measure the brightness of the rendered window, or of a region of it, so a
/// test can judge what a camera actually shows.
///
/// The frame is read back from the GPU after this command returns. The result
/// arrives as the event `viewport.image.measured` with `request`, `width`,
/// `height`, `mean_luma`, `mean_rgb` (`[r, g, b]` of the sRGB-encoded
/// channels), `max_luma`, `lit_count`, `lit_fraction` and, when any pixel is
/// lit, `lit_bbox` (`[x, y, w, h]` within the region). A failed
/// measurement publishes `viewport.image.failed` with `request` and `error`.
/// Luma is display-referred Rec. 709 of the sRGB-encoded pixels, in `0..=1`.
/// One capture of the window runs at a time; a request made while another is
/// pending is refused.
#[Command(default, window)]
pub struct MeasureScreenshot {
    /// Optional region `[x, y, w, h]` in physical pixels. Empty measures the
    /// whole frame; a region outside the frame fails the measurement.
    pub region: Vec<u32>,
    /// A pixel is lit when its luma exceeds this; strictly between 0 and 1.
    pub threshold: f64,
    /// Caller token echoed in the result event.
    pub request: String,
}

#[on_command(MeasureScreenshot)]
fn on_measure_screenshot(
    trigger: On<MeasureScreenshot>,
    capture_target: Option<Res<OfflineCaptureTarget>>,
    recording: Res<OfflineRecordingState>,
    pending_recording: Option<Res<PendingShotStart>>,
    // A delivered capture stays in the World until the next frame clears it.
    // Its result is out, so it no longer counts as pending.
    pending_captures: Query<
        (),
        (
            Or<(With<PendingCapture>, With<PendingTextureReadback>)>,
            Without<Captured>,
        ),
    >,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    let cmd = trigger.event();
    if recording.active || pending_recording.is_some() {
        return Err(Reject::InvalidOp(
            "MeasureScreenshot is unavailable while offline recording owns the capture target"
                .into(),
        ));
    }
    // The renderer takes one capture of a target per frame and drops the rest.
    if !pending_captures.is_empty() {
        return Err(Reject::InvalidOp(
            "another capture of the window is pending; measure after its result".into(),
        ));
    }
    if !(cmd.threshold > 0.0 && cmd.threshold < 1.0) {
        return Err(Reject::InvalidOp(format!(
            "threshold must lie strictly between 0 and 1, got {}",
            cmd.threshold
        )));
    }
    let region = match cmd.region.as_slice() {
        [] => None,
        [_, _, 0, _] | [_, _, _, 0] => {
            return Err(Reject::InvalidOp(
                "region width and height must be positive".into(),
            ));
        }
        [x, y, w, h] => Some((*x, *y, *w, *h)),
        other => {
            return Err(Reject::InvalidOp(format!(
                "region takes [x, y, w, h], got {} values",
                other.len()
            )));
        }
    };
    let request = PendingCapture {
        correlation_id: None,
        completion_correlation_id: None,
        save_path: None,
        region,
        evidence: None,
        measure: Some(MeasureRequest {
            request: cmd.request.clone(),
            threshold: cmd.threshold,
        }),
    };
    if let Some(target) = capture_target {
        queue_texture_readback(&mut commands, target.0.clone(), request);
    } else {
        commands.spawn((
            lunco_core::SceneOwned,
            Screenshot::primary_window(),
            request,
        ));
    }
    Ok(Ack::new(OpId::new()))
}

/// Publish a measurement result, or its failure, as a typed event.
fn publish_measure(
    commands: &mut Commands,
    measure: &MeasureRequest,
    result: Result<crate::image_measure::ImageMeasure, String>,
) {
    use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue as V};
    let mut data = std::collections::BTreeMap::from([(
        "request".to_owned(),
        V::String(measure.request.clone()),
    )]);
    let (name, severity) = match result {
        Ok(m) => {
            // Counts are published as signed integers, the scripting
            // integer type; frame sizes stay far below `i64::MAX`.
            let int = |v: u64| V::I64(i64::try_from(v).unwrap_or(i64::MAX));
            data.insert("width".into(), int(m.width.into()));
            data.insert("height".into(), int(m.height.into()));
            data.insert("mean_luma".into(), V::F64(m.mean_luma));
            data.insert("mean_rgb".into(), V::Array(m.mean_rgb.map(V::F64).into()));
            data.insert("max_luma".into(), V::F64(m.max_luma));
            data.insert("lit_count".into(), int(m.lit_count));
            data.insert("lit_fraction".into(), V::F64(m.lit_fraction));
            if let Some(bbox) = m.lit_bbox {
                data.insert(
                    "lit_bbox".into(),
                    V::Array(bbox.iter().map(|v| int((*v).into())).collect()),
                );
            }
            ("viewport.image.measured", Severity::Info)
        }
        Err(error) => {
            warn!("[measure] {error}");
            data.insert("error".into(), V::String(error));
            ("viewport.image.failed", Severity::Error)
        }
    };
    commands.trigger(TelemetryEvent {
        name: name.into(),
        source: 0,
        severity,
        data: V::Map(data),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
}

/// Install the screenshot backend. Hosts add this plugin when they expose the
/// screenshot command surface, whether their rendered target is 3D or egui-only.
pub struct ScreenshotPlugin;

impl Plugin for ScreenshotPlugin {
    fn build(&self, app: &mut App) {
        // Registers the TYPE (so `DiscoverSchema` sees it, and so a binary without this
        // plugin cleanly reports "command not found") AND marks it deferred (so the executor
        // holds the HTTP response open for the PNG instead of answering with a
        // provisional acknowledgement.
        app.register_deferred_command::<CaptureScreenshot>()
            .register_deferred_command::<CaptureFromCamera>()
            .register_deferred_command::<CaptureCameraFeed>()
            .add_observer(forward_texture_readback)
            .add_observer(fail_texture_readback)
            .add_observer(fail_window_screenshot)
            .add_observer(deliver_screenshot)
            .add_observer(cancel_pending_capture);

        // Offline Frame-by-Frame Recording Mode
        app.init_resource::<lunco_core_runtime::FramePacingDemand>()
            .init_resource::<lunco_core_runtime::SimulationExecutionMode>()
            .init_resource::<OfflineRenderReadiness>()
            .init_resource::<OfflineRecordingState>()
            .init_resource::<OfflineVideoSettings>()
            .init_resource::<OfflinePictureWriter>()
            .init_resource::<WorkSeen>()
            .init_resource::<CaptureViewAdmission>()
            .init_resource::<OfflineRecordingProgress>()
            .init_resource::<OfflineRecordingKeepAwake>()
            .init_resource::<AwakeHold>()
            .init_resource::<lunco_render::OfflineImageSampling>()
            .add_observer(deliver_offline_frame)
            // The readiness gate. `Update` (not `Last`): it must run before
            // `drive_offline_clock`, which only acts once `state.active` is set —
            // so the shot begins on the same frame it was cleared to begin.
            .add_systems(
                Update,
                (
                    crate::record_cameras::prepare_record_views.run_if(
                        resource_exists::<RecordCameras>
                            .and_then(resource_exists::<PendingShotStart>),
                    ),
                    start_recording_when_scene_ready,
                )
                    .chain()
                    .in_set(OfflineRecordingReadinessSet),
            )
            .add_systems(
                PostUpdate,
                crate::record_cameras::follow_record_cameras
                    .before(bevy::camera::CameraUpdateSystems)
                    .before(lunco_core_runtime::PresentationSettleSet)
                    .run_if(resource_exists::<RecordViews>),
            )
            .add_systems(Startup, arm_cli_recording)
            // One-shot contracts: `--record-frames <n>` bounds the take, and
            // `--offscreen` exits the process once the take is on disk.
            .add_systems(
                Update,
                (stop_recording_at_limit, exit_when_recording_drained),
            )
            // `Last`: the strategy written here is read by `TimeSystem` in `First`
            // next frame, so the decision is made after every other system has run.
            .add_systems(
                Last,
                (
                    abort_recording_on_terminal_failure,
                    dispatch_pending_texture_readbacks,
                    fail_captures_of_a_stopped_renderer,
                    crate::record_cameras::check_record_views
                        .run_if(resource_exists::<RecordViews>),
                    drive_offline_clock,
                    admit_capture_views,
                    sleep_while_work_runs,
                    report_recording_progress,
                    hold_the_computer_awake,
                    profile_frame_end,
                )
                    .chain(),
            )
            // The way to a picture can be long: a take that begins at 25 s steps
            // there first. Only the pose it arrives at needs a complete view.
            .configure_sets(
                PostUpdate,
                lunco_core_runtime::PresentationSettleSet.run_if(the_clock_has_arrived),
            )
            .add_systems(
                First,
                (
                    profile_frame_start,
                    note_the_work_signal,
                    collect_written_pictures,
                )
                    .chain(),
            );

        // `init_resource` first: the registry is shared by every plugin that
        // publishes a query, so whether it already exists depends on plugin
        // ORDER. Reaching straight for `resource_mut` made this plugin panic
        // whenever it was built before whichever plugin happened to insert the
        // registry. `init_resource` is idempotent and leaves an existing
        // registry (and its already-registered providers) untouched.
        app.init_resource::<lunco_api::queries::ApiQueryRegistry>();
        app.world_mut()
            .resource_mut::<lunco_api::queries::ApiQueryRegistry>()
            .register(GetOfflineRecordingStatusProvider);

        // The `science::take_photo` tool fires `CaptureFromCamera`, so it is advertised only
        // where that command actually exists.
        register_science_tools(app.world_mut());
        crate::presentation::install(app);
        // Registers the observers AND the reflected types for both commands. Internal Rhai and
        // behaviour-tree triggers use correlation id 0 and remain fire-and-forget; HTTP calls
        // receive the actual file path or a correlated failure.
        register_all_commands(app);
    }

    fn finish(&self, app: &mut App) {
        // The render World exists by now whichever plugin was built first.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let profiled = app.world().contains_resource::<OfflineRecordingProfile>();
            if let Some(render_app) = app.get_sub_app_mut(bevy::render::RenderApp) {
                if let Some(mut extract) = render_app.take_extract() {
                    let mut cameras = None;
                    render_app.set_extract(move |main, render| {
                        let cameras = cameras.get_or_insert_with(|| main.query());
                        extract_admitted_views(main, cameras, |main| extract(main, render));
                    });
                }
                render_app
                    .init_resource::<RecordingHoldsTheCard>()
                    .init_resource::<PictureTime>()
                    .add_systems(
                        bevy::render::ExtractSchedule,
                        (extract_recording_pace, extract_picture_time),
                    )
                    .add_systems(
                        bevy::render::Render,
                        (
                            shaders_see_the_picture_time
                                .after(bevy::render::RenderSystems::ExtractCommands)
                                .before(bevy::render::RenderSystems::PrepareResources),
                            wait_for_the_card.in_set(bevy::render::RenderSystems::PostCleanup),
                        ),
                    );
                if profiled {
                    use bevy::render::RenderSystems::*;
                    render_app.add_systems(
                        bevy::render::Render,
                        (
                            render_stage_ended::<0>.before(ExtractCommands),
                            render_stage_ended::<1>.after(PrepareViews).before(Queue),
                            render_stage_ended::<2>.after(PhaseSort).before(Prepare),
                            render_stage_ended::<3>.after(Prepare).before(Render),
                            render_stage_ended::<4>.after(Render).before(Cleanup),
                            render_stage_ended::<5>.after(Cleanup).before(PostCleanup),
                        ),
                    );
                }
            }
        }
    }
}

/// Render World: a take is armed or running, so each drawn frame waits for the
/// graphics card before the next is drawn.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource, Default)]
struct RecordingHoldsTheCard {
    holds: bool,
    /// The extracted frame draws a picture, or a sample of one.
    drawing: bool,
}

#[cfg(not(target_arch = "wasm32"))]
fn extract_recording_pace(
    main_world: Res<bevy::render::MainWorld>,
    mut holds: ResMut<RecordingHoldsTheCard>,
    profile: Option<Res<OfflineRecordingProfile>>,
    mut commands: Commands,
) {
    if profile.is_none()
        && let Some(profile) = main_world.get_resource::<OfflineRecordingProfile>()
    {
        commands.insert_resource(profile.clone());
    }
    holds.holds = main_world
        .get_resource::<OfflineRecordingState>()
        .is_some_and(|state| state.active)
        || main_world.contains_resource::<PendingShotStart>();
    holds.drawing = main_world
        .get_resource::<CaptureViewAdmission>()
        .is_some_and(|held| held.drawing);
    // The render of this frame starts here: the stages are timed from now.
    if let Some(profile) = main_world.get_resource::<OfflineRecordingProfile>() {
        *profile.0.stage_mark.lock().unwrap() = holds.holds.then(web_time::Instant::now);
    }
}

/// Render World: the simulation's time in the extracted frame of a take.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource, Default)]
struct PictureTime(Option<f64>);

#[cfg(not(target_arch = "wasm32"))]
fn extract_picture_time(
    main_world: Res<bevy::render::MainWorld>,
    mut picture_time: ResMut<PictureTime>,
) {
    let world: &World = &main_world;
    picture_time.0 = world
        .get_resource::<OfflineRecordingState>()
        .filter(|state| state.active)
        .and_then(|_| {
            let clock = world.get_resource::<lunco_time::RecordingClockState>()?;
            let mission = world.get_resource::<lunco_time::MissionClock>()?;
            let timeline = world.get_resource::<lunco_core_runtime::SimulationTimeline>()?;
            Some(mission.sim_secs(clock.tick, timeline))
        });
}

/// The time that shaders read (`globals.time`) counts from the start of the
/// app, so a flickering flame would look different in each take of one flight:
/// loading never lasts equally long. In a take it is the time of the picture.
#[cfg(not(target_arch = "wasm32"))]
fn shaders_see_the_picture_time(picture_time: Res<PictureTime>, mut time: ResMut<Time>) {
    if let Some(seconds) = picture_time.0 {
        *time = time_at(seconds, &time);
    }
}

/// `time` with the same step, at `seconds`; time before a launch wraps as the
/// shaders' time does.
#[cfg(not(target_arch = "wasm32"))]
fn time_at(seconds: f64, time: &Time) -> Time {
    let step = time.delta();
    let wrap = time.wrap_period().as_secs_f64();
    let now = std::time::Duration::from_secs_f64(seconds.rem_euclid(wrap)) + time.wrap_period();
    let mut at = Time::default();
    at.set_wrap_period(time.wrap_period());
    at.advance_to(now.saturating_sub(step));
    at.advance_to(now);
    at
}

/// A take draws frames with nothing to pace them: no display, no frame limit.
/// When one frame costs the graphics card more than the app's loop takes, the
/// card falls behind and every picture then waits for all the frames submitted
/// before it (measured: 126 frames and 6 s for one 1920x1080 picture of a
/// volume material, against 5 frames and 1 s when the loop is held back). Wait
/// here, once a frame, until the card has finished what was submitted.
#[cfg(not(target_arch = "wasm32"))]
fn wait_for_the_card(
    holds: Res<RecordingHoldsTheCard>,
    device: Res<bevy::render::renderer::RenderDevice>,
    profile: Option<Res<OfflineRecordingProfile>>,
    mut warned: Local<bool>,
) {
    if !holds.holds {
        return;
    }
    let started = web_time::Instant::now();
    let wait = bevy::render::render_resource::PollType::Wait {
        submission_index: None,
        timeout: Some(std::time::Duration::from_secs(30)),
    };
    if let Err(error) = device.poll(wait)
        && !*warned
    {
        *warned = true;
        warn!("[offline-record] waiting for the graphics card failed: {error}");
    }
    if let Some(profile) = profile {
        OfflineRecordingProfile::add(&profile.0.card_ns, holds.drawing, started.elapsed());
    }
}

/// The stages of a frame's render, in order, that a profiled take times.
const RENDER_STAGES: [&str; 6] = [
    "extracting the scene",
    "preparing meshes, views and pipelines",
    "queueing and sorting",
    "preparing buffers and bind groups",
    "running the render passes",
    "cleaning up",
];

/// The render stage `STAGE` has ended: its time is the time since the stage
/// before it ended, or since the frame's extraction began.
#[cfg(not(target_arch = "wasm32"))]
fn render_stage_ended<const STAGE: usize>(
    holds: Res<RecordingHoldsTheCard>,
    profile: Option<Res<OfflineRecordingProfile>>,
) {
    let Some(profile) = profile else { return };
    let now = web_time::Instant::now();
    let mut mark = profile.0.stage_mark.lock().unwrap();
    if let Some(before) = mark.replace(now) {
        OfflineRecordingProfile::add(
            &profile.0.stage_ns[STAGE],
            holds.drawing,
            now.duration_since(before),
        );
    }
}

/// `--record-profile`: the take measures where its time goes and says so when
/// it ends. Shared by the main World and the render World.
#[derive(Resource, Clone, Default)]
pub struct OfflineRecordingProfile(std::sync::Arc<ProfileClock>);

/// Time and frame counts of a take, apart for the app frames that draw a
/// picture (index 1) and those that only wait for the simulation's step or a
/// read-back (index 0).
#[derive(Default)]
struct ProfileClock {
    frames: [std::sync::atomic::AtomicU64; 2],
    /// Nanoseconds in the app's own schedules, `First` to `Last`.
    app_ns: [std::sync::atomic::AtomicU64; 2],
    /// Nanoseconds from the end of `Last` to the next `First`: the app waits
    /// there for the render of the frame before, which runs beside this one,
    /// and then extracts this frame.
    render_ns: [std::sync::atomic::AtomicU64; 2],
    /// Nanoseconds waiting for the graphics card to finish what was submitted.
    card_ns: [std::sync::atomic::AtomicU64; 2],
    /// Nanoseconds in each of [`RENDER_STAGES`].
    stage_ns: [[std::sync::atomic::AtomicU64; 2]; RENDER_STAGES.len()],
    /// When the last render stage ended, or the frame's extraction began.
    stage_mark: std::sync::Mutex<Option<web_time::Instant>>,
    /// App frames of the take by what the recorder did in them.
    did: [std::sync::atomic::AtomicU64; FRAME_DID.len()],
    /// When the take began, and the app frames and seconds before its first
    /// picture was asked for: the scene's looks and the way to the first time.
    began: std::sync::Mutex<Option<web_time::Instant>>,
    lead_in: std::sync::Mutex<Option<(u64, f64)>>,
    /// The frame that ended last draws a picture; so did the one before it.
    drawing: std::sync::atomic::AtomicBool,
    drew_before: std::sync::atomic::AtomicBool,
    frame_started: std::sync::Mutex<Option<web_time::Instant>>,
    frame_ended: std::sync::Mutex<Option<web_time::Instant>>,
    passes: std::sync::Mutex<PassCosts>,
}

/// Milliseconds of each render pass over the pictures of a take.
#[derive(Default)]
struct PassCosts {
    total_ms: std::collections::HashMap<String, f64>,
    read_to: Option<web_time::Instant>,
}

impl PassCosts {
    /// Add what the renderer has measured since the last call.
    fn read(&mut self, passes: &bevy::diagnostic::DiagnosticsStore, now: web_time::Instant) {
        let since = self.read_to.replace(now);
        for diagnostic in passes.iter() {
            let Some(name) = diagnostic.path().as_str().strip_prefix("render/") else {
                continue;
            };
            let new: f64 = diagnostic
                .measurements()
                .filter(|measured| since.is_none_or(|since| measured.time > since))
                .map(|measured| measured.value)
                .sum();
            if new > 0.0 {
                *self.total_ms.entry(name.to_owned()).or_default() += new;
            }
        }
    }

    /// Of the passes whose name ends in `suffix`, over `frames`.
    fn per_frame(&self, suffix: &str, frames: u64) -> Vec<(String, f64)> {
        self.total_ms
            .iter()
            .filter(|_| frames > 0)
            .filter_map(|(name, ms)| {
                Some((name.strip_suffix(suffix)?.to_owned(), ms / frames as f64))
            })
            .collect()
    }
}

/// What the recorder did in an app frame of a take, in the order of a
/// picture's cycle.
const FRAME_DID: [&str; 10] = [
    "granted the clock its time",
    "waited for the clock to apply the grant",
    "waited for a fixed cycle to run",
    "waited for a co-simulated model's step",
    "waited for held simulation progress",
    "waited for this World to present the step",
    "waited for the renderer or the scene's looks",
    "asked for the picture or a sample of it",
    "waited for the picture to be read back",
    "waited for the encoder",
];
const DID_GRANT: usize = 0;
const DID_AWAIT_PRESENTED: usize = 5;
const DID_AWAIT_LOOKS: usize = 6;
const DID_DRAW: usize = 7;
const DID_AWAIT_READBACK: usize = 8;
const DID_AWAIT_ENCODER: usize = 9;

/// The steps to the next picture of a running take have all been made.
fn the_clock_has_arrived(
    state: Res<OfflineRecordingState>,
    clock: lunco_time::RecordingClockNow,
) -> bool {
    state.active
        && clock.state().is_some_and(|clock| {
            clock.held && clock.settled && clock.advances >= state.clock_grants
        })
}

fn waits_for_the_clock(clock: Option<&lunco_time::RecordingClockState>) -> usize {
    use lunco_time::RecordingClockWait::*;
    match clock.and_then(|clock| clock.waits_for) {
        Some(FixedCycle) => 2,
        Some(Participant) => 3,
        Some(HostScene | Progress) => 4,
        Some(Grant) | None => 1,
    }
}

impl OfflineRecordingProfile {
    fn add(counter: &[std::sync::atomic::AtomicU64; 2], drawing: bool, spent: std::time::Duration) {
        counter[drawing as usize].fetch_add(
            spent.as_nanos() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    fn reset(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        for counter in [
            &self.0.frames,
            &self.0.app_ns,
            &self.0.render_ns,
            &self.0.card_ns,
        ] {
            counter[0].store(0, Relaxed);
            counter[1].store(0, Relaxed);
        }
        for counter in &self.0.did {
            counter.store(0, Relaxed);
        }
        for counter in &self.0.stage_ns {
            counter[0].store(0, Relaxed);
            counter[1].store(0, Relaxed);
        }
        *self.0.stage_mark.lock().unwrap() = None;
        *self.0.frame_ended.lock().unwrap() = None;
        self.0.passes.lock().unwrap().total_ms.clear();
    }

    /// For the frames that draw (`true`) or wait: how many a picture, and the
    /// milliseconds of one in the app's schedules, between the app's frames
    /// for its render to finish, and of that render waiting for the card.
    fn per_frame(&self, drawing: bool, pictures: u64) -> Option<(f64, f64, f64, f64)> {
        use std::sync::atomic::Ordering::Relaxed;
        let i = drawing as usize;
        let frames = self.0.frames[i].load(Relaxed);
        (pictures > 0 && frames > 0).then(|| {
            let ms = |counter: &[std::sync::atomic::AtomicU64; 2]| {
                counter[i].load(Relaxed) as f64 / 1.0e6 / frames as f64
            };
            (
                frames as f64 / pictures as f64,
                ms(&self.0.app_ns),
                ms(&self.0.render_ns),
                ms(&self.0.card_ns),
            )
        })
    }
}

/// `First`: the time since the previous frame's `Last` went to the render World.
fn profile_frame_start(profile: Option<Res<OfflineRecordingProfile>>) {
    let Some(profile) = profile else { return };
    let now = web_time::Instant::now();
    if let Some(ended) = profile.0.frame_ended.lock().unwrap().take() {
        let drew_before = profile
            .0
            .drew_before
            .load(std::sync::atomic::Ordering::Relaxed);
        OfflineRecordingProfile::add(&profile.0.render_ns, drew_before, now.duration_since(ended));
    }
    *profile.0.frame_started.lock().unwrap() = Some(now);
}

/// `Last`, after the recorder's own systems: the frame's time in the app.
fn profile_frame_end(
    profile: Option<Res<OfflineRecordingProfile>>,
    state: Res<OfflineRecordingState>,
    held: Res<CaptureViewAdmission>,
    passes: Option<Res<bevy::diagnostic::DiagnosticsStore>>,
    mut was_active: Local<bool>,
) {
    let Some(profile) = profile else { return };
    if let Some(passes) = passes {
        let mut costs = profile.0.passes.lock().unwrap();
        costs.read(&passes, web_time::Instant::now());
    }
    if state.active && !*was_active {
        profile.reset();
        *profile.0.began.lock().unwrap() = Some(web_time::Instant::now());
        *profile.0.lead_in.lock().unwrap() = None;
    }
    *was_active = state.active;
    // The first picture is asked for in this frame: what came before is the
    // lead-in, and the counts start again with this frame.
    if state.active && state.requested == 1 && profile.0.lead_in.lock().unwrap().is_none() {
        use std::sync::atomic::Ordering::Relaxed;
        let frames = profile.0.frames[0].load(Relaxed) + profile.0.frames[1].load(Relaxed);
        let seconds = profile
            .0
            .began
            .lock()
            .unwrap()
            .map_or(0.0, |began| began.elapsed().as_secs_f64());
        profile.reset();
        *profile.0.lead_in.lock().unwrap() = Some((frames, seconds));
    }
    let drawing = state.active && held.drawing;
    let before = profile
        .0
        .drawing
        .swap(drawing, std::sync::atomic::Ordering::Relaxed);
    profile
        .0
        .drew_before
        .store(before, std::sync::atomic::Ordering::Relaxed);
    if !state.active {
        *profile.0.frame_ended.lock().unwrap() = None;
        return;
    }
    profile.0.did[state.did].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now = web_time::Instant::now();
    if let Some(started) = *profile.0.frame_started.lock().unwrap() {
        OfflineRecordingProfile::add(&profile.0.app_ns, drawing, now.duration_since(started));
    }
    profile.0.frames[drawing as usize].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    *profile.0.frame_ended.lock().unwrap() = Some(now);
}

/// The lines a profiled take ends with: what a frame that draws a picture
/// costs, what a frame that waits costs and how many of each a picture takes,
/// and what each render pass cost the card.
fn profile_lines(
    profile: &OfflineRecordingProfile,
    pictures: u64,
    writer_ms: Option<(f64, f64)>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some((frames, seconds)) = *profile.0.lead_in.lock().unwrap() {
        lines.push(format!(
            "profile: the lead-in to the first picture took {seconds:.1} s and {frames} app frames; the lines below are of the pictures"
        ));
    }
    for (drawing, what) in [
        (true, "that draw a picture"),
        (false, "that wait for the step or the read-back"),
    ] {
        if let Some((frames, app, render, card)) = profile.per_frame(drawing, pictures) {
            lines.push(format!(
                "profile: {frames:.1} app frames a picture {what}: {app:.1} ms each in the app's schedules, then the app waits {render:.1} ms for the frame's render, of which the card takes {card:.1} ms"
            ));
        }
    }
    let drawn = profile.0.frames[1].load(std::sync::atomic::Ordering::Relaxed);
    if drawn > 0 {
        let stages: Vec<String> = RENDER_STAGES
            .iter()
            .zip(&profile.0.stage_ns)
            .map(|(what, ns)| {
                let ms =
                    ns[1].load(std::sync::atomic::Ordering::Relaxed) as f64 / 1.0e6 / drawn as f64;
                format!("{ms:.1} {what}")
            })
            .collect();
        lines.push(format!(
            "profile: the render of a frame that draws, ms by stage: {}, then the wait for the card",
            stages.join(", ")
        ));
    }
    if pictures > 0 {
        let frames: Vec<String> = FRAME_DID
            .iter()
            .zip(&profile.0.did)
            .map(|(what, count)| {
                (
                    what,
                    count.load(std::sync::atomic::Ordering::Relaxed) as f64 / pictures as f64,
                )
            })
            .filter(|(_, frames)| *frames >= 0.05)
            .map(|(what, frames)| format!("{frames:.1} {what}"))
            .collect();
        lines.push(format!(
            "profile: app frames a picture, by what the recorder did: {}",
            frames.join(", ")
        ));
    }
    if let Some((converting, writing)) = writer_ms {
        lines.push(format!(
            "profile: the writer's own thread, ms a picture: {converting:.1} converting, {writing:.1} handing it to the encoder or the file"
        ));
    }
    let drawn = profile.0.frames[1].load(std::sync::atomic::Ordering::Relaxed);
    let passes = profile.0.passes.lock().unwrap();
    for (suffix, what) in [
        ("/elapsed_gpu", "card time by render pass, ms a drawn frame"),
        (
            "/elapsed_cpu",
            "processor time by render pass, ms a drawn frame",
        ),
    ] {
        let mut costs = passes.per_frame(suffix, drawn);
        costs.retain(|(_, ms)| *ms >= 0.05);
        if costs.is_empty() {
            continue;
        }
        costs.sort_by(|a, b| b.1.total_cmp(&a.1));
        let list: Vec<String> = costs
            .iter()
            .take(24)
            .map(|(name, ms)| format!("{name} {ms:.2}"))
            .collect();
        lines.push(format!("{what}: {}", list.join(", ")));
    }
    lines
}

/// What the running take has cost, for its progress lines and the status query.
#[derive(Resource, Default)]
pub struct OfflineRecordingProgress {
    started: Option<web_time::Instant>,
    picture_started: Option<web_time::Instant>,
    last_report: Option<web_time::Instant>,
    frames_this_picture: u32,
    frames_total: u64,
    slow_picture_reported: bool,
    /// When the running app frame began, and when the one before it ended.
    frame_started: Option<web_time::Instant>,
    frame_ended: Option<web_time::Instant>,
    /// Seconds of the take by what they went to, in the order of
    /// [`TAKE_SHARES`]. Each moment of the take counts once.
    shares: [f64; TAKE_SHARES.len()],
    /// The unfinished look a picture waits for, and since when it is the same.
    unfinished_look: Option<(String, web_time::Instant)>,
    /// App frames spent on the last finished picture.
    pub frames_last_picture: u32,
    /// Seconds the last finished picture took.
    pub seconds_last_picture: f32,
}

/// What the time of a take goes to. A frame of the app that steps or asks for a
/// picture is its own work; between two frames the app waits for the render that
/// runs beside it; any other frame is counted for what it waited for.
const TAKE_SHARES: [&str; 6] = [
    "in the app's own frames",
    "waiting for the picture to be drawn",
    "waiting for the simulation's step",
    "waiting for the scene's looks",
    "waiting for the read-back",
    "waiting for the encoder",
];

/// The share of [`TAKE_SHARES`] an app frame belongs to, by what it did.
fn share_of(did: usize) -> usize {
    match did {
        DID_GRANT | DID_DRAW => 0,
        DID_AWAIT_LOOKS => 3,
        DID_AWAIT_READBACK => 4,
        DID_AWAIT_ENCODER => 5,
        _ => 2,
    }
}

/// How long a picture may wait for one and the same unfinished look.
const STUCK_LOOK: std::time::Duration = std::time::Duration::from_secs(300);

impl OfflineRecordingProgress {
    /// An app frame begins: since the last one ended, the app waited for a render.
    fn frame_begins(&mut self, now: web_time::Instant) {
        if let Some(ended) = self.frame_ended.take() {
            self.shares[1] += now.duration_since(ended).as_secs_f64();
        }
        self.frame_started = Some(now);
    }

    /// An app frame in which the recorder did `did` ends.
    fn frame_ends(&mut self, did: usize, now: web_time::Instant) {
        if let Some(started) = self.frame_started.take() {
            self.shares[share_of(did)] += now.duration_since(started).as_secs_f64();
        }
        self.frame_ended = Some(now);
    }

    /// Whether the picture has waited too long for `look`, which has not moved
    /// on in that time: a source that counts its progress names a new state.
    fn is_stuck(&mut self, look: Option<String>, now: web_time::Instant) -> Option<String> {
        let Some(look) = look else {
            self.unfinished_look = None;
            return None;
        };
        match &self.unfinished_look {
            Some((same, since)) if *same == look => {
                (now.duration_since(*since) > STUCK_LOOK).then_some(look)
            }
            _ => {
                self.unfinished_look = Some((look, now));
                None
            }
        }
    }

    fn picture_done(&mut self) {
        let now = web_time::Instant::now();
        self.frames_last_picture = self.frames_this_picture;
        self.seconds_last_picture = self
            .picture_started
            .map_or(0.0, |started| now.duration_since(started).as_secs_f32());
        self.frames_this_picture = 0;
        self.picture_started = Some(now);
        self.slow_picture_reported = false;
    }

    /// One line for the end of a take; `None` when it wrote no picture.
    fn summary(&self, pictures: u64) -> Option<String> {
        let seconds = self.started?.elapsed().as_secs_f64();
        (pictures > 0).then(|| {
            let shares: Vec<String> = TAKE_SHARES
                .iter()
                .zip(self.shares)
                .map(|(what, seconds)| (what, seconds / pictures as f64))
                .filter(|(_, seconds)| *seconds >= 0.001)
                .map(|(what, seconds)| format!("{seconds:.3} s {what}"))
                .collect();
            format!(
                "{pictures} pictures in {seconds:.1} s: {:.3} s and {:.1} app frames a picture ({})",
                seconds / pictures as f64,
                self.frames_total as f64 / pictures as f64,
                shares.join(", ")
            )
        })
    }
}

/// How often a running take says how far it is.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_secs(5);
/// A picture that takes longer than this gets one line saying what it waits for.
const SLOW_PICTURE: std::time::Duration = std::time::Duration::from_secs(2);

/// Count the app frames of the running take and say, every few seconds, how
/// far it is and what a picture costs.
#[allow(clippy::too_many_arguments)]
fn report_recording_progress(
    state: Res<OfflineRecordingState>,
    mut progress: ResMut<OfflineRecordingProgress>,
    limit: Option<Res<OfflineRecordLimit>>,
    clock: Option<Res<lunco_time::RecordingClockState>>,
    mission: Option<Res<lunco_time::MissionClock>>,
    timeline: Option<Res<lunco_core_runtime::SimulationTimeline>>,
    status_bus: Option<Res<lunco_status_core::status_bus::StatusBus>>,
    renderer: Option<Res<lunco_render::RendererStatus>>,
    sampling: Option<Res<lunco_render::OfflineImageSampling>>,
    mut commands: Commands,
) {
    if !state.active {
        if progress.started.is_some() {
            *progress = OfflineRecordingProgress {
                frames_last_picture: progress.frames_last_picture,
                seconds_last_picture: progress.seconds_last_picture,
                ..Default::default()
            };
        }
        return;
    }
    let now = web_time::Instant::now();
    if progress.started.is_none() {
        progress.started = Some(now);
        progress.picture_started = Some(now);
        progress.last_report = Some(now);
    }
    progress.frames_this_picture += 1;
    progress.frames_total += 1;
    progress.frame_ends(state.did, now);

    let look = (state.did == DID_AWAIT_LOOKS)
        .then(|| {
            renderer
                .as_ref()
                .and_then(|renderer| renderer.pending_reason.clone())
                .or_else(|| visual_bus_blocker(status_bus.as_deref()))
        })
        .flatten();
    if let Some(look) = progress.is_stuck(look, now) {
        fail_recording(
            &mut commands,
            format!(
                "picture {} has waited {} s for {look}, which has not moved on in that time",
                state.handed_over + state.pending_frames.len() as u64 + 1,
                STUCK_LOOK.as_secs()
            ),
        );
        return;
    }

    let waited = progress
        .picture_started
        .map_or_else(Default::default, |started| now.duration_since(started));
    if waited > SLOW_PICTURE && !progress.slow_picture_reported {
        progress.slow_picture_reported = true;
        let reason = renderer
            .as_ref()
            .and_then(|renderer| renderer.error.clone().or_else(|| renderer.pending_reason.clone()))
            .or_else(|| visual_bus_blocker(status_bus.as_deref()))
            .or_else(|| {
                // A path-traced picture is many drawn frames of one step, and
                // it begins again whenever its camera is moved under it.
                let sampling = sampling.as_ref().filter(|sampling| sampling.requested && !sampling.ready)?;
                let wanted = renderer.as_ref().map_or(0, |renderer| renderer.samples_per_pixel);
                let again = match sampling.restarts {
                    0 => String::new(),
                    restarts => format!(
                        "; it has begun again {restarts} times because its camera was moved while the step was held"
                    ),
                };
                Some(format!(
                    "the path tracer, at sample {} of {wanted}{again}",
                    sampling.completed_samples
                ))
            })
            .unwrap_or_else(|| {
                if state.unwritten() > 0 {
                    "the encoder to take the pictures".to_owned()
                } else if !state.pending_frames.is_empty() {
                    "the graphics card to hand the picture back".to_owned()
                } else if clock.as_ref().is_some_and(|clock| !clock.settled) {
                    "the simulation to finish its step".to_owned()
                } else {
                    "the step to be drawn".to_owned()
                }
            });
        info!(
            "[offline-record] picture {} has taken {:.1} s and {} app frames so far; it waits for {reason}",
            state.frame_index + 1,
            waited.as_secs_f32(),
            progress.frames_this_picture
        );
    }

    if progress
        .last_report
        .is_some_and(|last| now.duration_since(last) < PROGRESS_EVERY)
    {
        return;
    }
    progress.last_report = Some(now);
    let of = limit.map_or_else(String::new, |limit| format!(" of {}", limit.0));
    let at = match (&clock, &mission, &timeline) {
        (Some(clock), Some(mission), Some(timeline)) => {
            format!(
                ", simulation time {:.3} s",
                mission.sim_secs(clock.tick, timeline)
            )
        }
        _ => String::new(),
    };
    info!(
        "[offline-record] {} pictures{of} written{at}; the last took {:.2} s and {} app frames",
        state.frame_index, progress.seconds_last_picture, progress.frames_last_picture
    );
}

/// Whether a take keeps the computer from going to sleep (default: it does).
/// `--record-allow-sleep` switches it off.
#[derive(Resource, Debug, Clone, Copy)]
pub struct OfflineRecordingKeepAwake(pub bool);

impl Default for OfflineRecordingKeepAwake {
    fn default() -> Self {
        Self(true)
    }
}

/// The helper process that holds the system's sleep inhibitor for this take.
#[derive(Resource, Default)]
struct AwakeHold {
    #[cfg(not(target_arch = "wasm32"))]
    helper: Option<std::process::Child>,
    tried: bool,
}

/// A computer that goes to sleep during a take loses the graphics device and
/// with it the take. Hold the system's sleep inhibitor from arming until the
/// take ends, through the system's own tool: `systemd-inhibit` (logind) on
/// Linux, `caffeinate` on macOS. Both helpers watch this process and end with
/// it, so a killed recorder leaves no inhibitor behind.
fn hold_the_computer_awake(
    state: Res<OfflineRecordingState>,
    pending: Option<Res<PendingShotStart>>,
    keep: Res<OfflineRecordingKeepAwake>,
    mut hold: ResMut<AwakeHold>,
) {
    let recording = state.active || pending.is_some();
    #[cfg(not(target_arch = "wasm32"))]
    {
        if recording && keep.0 && !hold.tried {
            hold.tried = true;
            let pid = std::process::id().to_string();
            let spawned = if cfg!(target_os = "linux") {
                std::process::Command::new("systemd-inhibit")
                    .args(["--what=sleep:idle", "--who=LunCoSim", "--mode=block"])
                    .arg("--why=offline recording")
                    .args(["tail", "--pid", &pid, "-f", "/dev/null"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map(Some)
            } else if cfg!(target_os = "macos") {
                std::process::Command::new("caffeinate")
                    .args(["-i", "-s", "-w", &pid])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map(Some)
            } else {
                Ok(None)
            };
            match spawned {
                Ok(Some(helper)) => {
                    info!("[offline-record] the computer is kept awake for this take");
                    hold.helper = Some(helper);
                }
                Ok(None) => info!(
                    "[offline-record] this system has no sleep inhibitor LunCoSim can hold; keep the computer awake yourself"
                ),
                Err(error) => warn!(
                    "[offline-record] cannot keep the computer awake ({error}); a take is lost if it goes to sleep"
                ),
            }
        }
        if !recording {
            hold.tried = false;
            if let Some(mut helper) = hold.helper.take() {
                let _ = helper.kill();
                let _ = helper.wait();
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (recording, &keep, &mut hold);
    }
}

/// Convert the composition root's one-shot CLI request into the ordinary
/// recording command. Keeping this at the command boundary means API, Rhai, and
/// CLI recordings share directory validation, readiness, clock ownership, and
/// teardown semantics.
fn arm_cli_recording(request: Option<Res<OfflineRecordingRequest>>, mut commands: Commands) {
    let Some(request) = request else { return };
    commands.trigger(StartOfflineRecording {
        output_dir: request.output_dir.to_string_lossy().into_owned(),
        fps: request.fps.max(1),
    });
    if !request.times.is_empty() {
        commands.insert_resource(OfflineRecordLimit(request.times.len() as u64));
        commands.insert_resource(OfflineRecordTimes(request.times.clone()));
    }
    commands.remove_resource::<OfflineRecordingRequest>();
}

/// What an in-flight capture should do when it lands. A component ON the `Screenshot`
/// entity it belongs to, so the correlation travels with the entity — concurrent captures
/// (a second HTTP request, a `take_photo`, an offline-recording frame) each deliver on
/// their own frame instead of consuming each other's.
#[derive(Component, Debug, Clone)]
struct PendingCapture {
    /// Answer the HTTP request on this id (raw-PNG mode). `None` ⇒ `save_to_file`, whose
    /// response was already sent.
    correlation_id: Option<u64>,
    /// Answer a deferred save-to-file command after the GPU has written the PNG.
    completion_correlation_id: Option<u64>,
    save_path: Option<String>,
    region: Option<(u32, u32, u32, u32)>,
    evidence: Option<FeedEvidence>,
    /// Measure the frame and publish its brightness instead of saving it.
    measure: Option<MeasureRequest>,
}

/// A `MeasureScreenshot` request travelling with its readback.
#[derive(Debug, Clone)]
struct MeasureRequest {
    request: String,
    threshold: f64,
}

/// Exact feed and caller token travel with the readback, including scene retirement.
#[derive(Debug, Clone)]
struct FeedEvidence {
    source: lunco_core::GlobalEntityId,
    request: String,
}

/// Save the exact live camera-window image, including its image effects.
/// The completion event `camera.image.saved` or `camera.image.failed` carries
/// the source identity and caller request token. It never changes physical loads.
#[Command(default, window)]
pub struct CaptureCameraFeed {
    pub feed: u64,
    pub path: String,
    pub request: String,
}
#[on_command(CaptureCameraFeed)]
fn on_capture_camera_feed(
    trigger: On<CaptureCameraFeed>,
    feeds: Res<crate::camera_feed::CameraFeeds>,
    images: Res<Assets<Image>>,
    presentation: Query<&lunco_render::camera_image::CameraImagePresentation>,
    pending: Option<Res<PendingApiRequest>>,
    diagnostics: Res<lunco_core::RuntimeDiagnostics>,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    let correlation = pending
        .as_ref()
        .and_then(|p| (p.correlation_id != 0).then_some(p.correlation_id));
    let result = (|| {
        if diagnostics.findings.iter().any(|finding| {
            finding.producer == lunco_render::RENDER_RECOVERY_DIAGNOSTIC_PRODUCER
                && finding.code != "graphics-settings"
        }) {
            return Err(
                "Camera capture is unavailable while presentation reports a rendering failure"
                    .to_owned(),
            );
        }
        if cmd.path.trim().is_empty() {
            return Err("Capture requires an explicit local PNG path".to_owned());
        }
        if cmd.request.is_empty() || cmd.request.len() > 256 {
            return Err("Capture requires a request token of 1..256 bytes".to_owned());
        }
        let feed = feeds
            .instances
            .get(&cmd.feed)
            .ok_or_else(|| "Camera view does not exist".to_owned())?;
        let source = feed
            .source
            .ok_or_else(|| "Select a source before capturing".to_owned())?;
        let image = feed
            .image
            .clone()
            .ok_or_else(|| "Camera view has no rendered image".to_owned())?;
        let target = images
            .get(&image)
            .ok_or_else(|| "Camera image allocation is unavailable".to_owned())?;
        if !target
            .texture_descriptor
            .usage
            .contains(bevy::render::render_resource::TextureUsages::COPY_SRC)
        {
            return Err("Camera image does not admit GPU readback".to_owned());
        }
        if !feed.image_ready(&presentation) {
            return Err("Camera image configuration is not rendered yet; wait for its live image before capturing".to_owned());
        }
        let path = safe_screenshot_path(std::path::Path::new(&cmd.path))?;
        Ok((source, image, path))
    })();
    match result {
        Ok((source, image, path)) => {
            commands.spawn((
                lunco_core::SceneOwned,
                PendingTextureReadback {
                    target: image,
                    request: PendingCapture {
                        correlation_id: None,
                        completion_correlation_id: correlation,
                        save_path: Some(path),
                        region: None,
                        evidence: Some(FeedEvidence {
                            source,
                            request: cmd.request.clone(),
                        }),
                        measure: None,
                    },
                },
            ));
            Ok(Ack::new(OpId::new()))
        }
        Err(message) => {
            warn!("[camera-feed] {message}");
            Err(Reject::InvalidOp(message))
        }
    }
}
fn report_feed_evidence(
    commands: &mut Commands,
    evidence: &FeedEvidence,
    path: &str,
    error: Option<String>,
) {
    use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};
    let mut data = std::collections::BTreeMap::from([
        (
            "request".into(),
            TelemetryValue::String(evidence.request.clone()),
        ),
        ("path".into(), TelemetryValue::String(path.into())),
    ]);
    if let Some(message) = &error {
        data.insert("error".into(), TelemetryValue::String(message.clone()));
    }
    commands.trigger(TelemetryEvent {
        name: if error.is_some() {
            "camera.image.failed"
        } else {
            "camera.image.saved"
        }
        .into(),
        source: evidence.source.get(),
        severity: if error.is_some() {
            Severity::Error
        } else {
            Severity::Info
        },
        data: TelemetryValue::Map(data),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
}

/// An API image-target capture requested during command dispatch.
///
/// Texture readback must be inserted in `Last`, after the main-world camera and render-target
/// state has been updated for the frame. The offline recorder already owns that boundary; API
/// captures use this pending component to reach the same boundary instead of sampling the
/// target before the camera has rendered it.
#[derive(Component, Debug, Clone)]
struct PendingTextureReadback {
    target: Handle<bevy::image::Image>,
    request: PendingCapture,
}

fn queue_texture_readback(
    commands: &mut Commands,
    target: Handle<bevy::image::Image>,
    request: PendingCapture,
) {
    commands.spawn(PendingTextureReadback { target, request });
}

/// Dispatch API image-target readbacks at the same schedule boundary as offline recording.
fn dispatch_pending_texture_readbacks(
    pending: Query<(Entity, &PendingTextureReadback)>,
    mut commands: Commands,
) {
    for (entity, pending) in &pending {
        commands.entity(entity).try_insert((
            Readback::texture(pending.target.clone()),
            pending.request.clone(),
        ));
        commands.entity(entity).remove::<PendingTextureReadback>();
    }
}

/// An ordinary command handler. It arms the capture and returns; the answer is sent by
/// [`deliver_screenshot`] once the GPU hands the frame back.
#[on_command(CaptureScreenshot)]
fn on_capture_screenshot(
    trigger: On<CaptureScreenshot>,
    pending_request: Res<PendingApiRequest>,
    capture_target: Option<Res<OfflineCaptureTarget>>,
    recording: Res<OfflineRecordingState>,
    pending_recording: Option<Res<PendingShotStart>>,
    mut commands: Commands,
) {
    let cmd = trigger.event();
    // Bevy admits one screenshot per render target in a render frame. A
    // competing primary-window screenshot can otherwise discard the offline
    // recorder's request and leave its completed-cycle latch waiting forever.
    // Reject before arming any GPU work, including save-to-file requests.
    if recording.active || pending_recording.is_some() {
        let message = "CaptureScreenshot is unavailable while offline recording owns the capture target; inspect the encoded take after recording finishes";
        warn!("[screenshot] {message}");
        commands.trigger(ApiResponseEvent {
            correlation_id: pending_request.correlation_id,
            response: ApiResponse::error(lunco_api_core::ApiErrorCode::CommandRejected, message),
        });
        return;
    }

    // A 4-element `[x, y, w, h]`, or nothing. A malformed region is ignored rather than
    // rejected — cropping is a convenience, and a bad crop should not cost you the frame.
    let region = match cmd.region.as_slice() {
        [x, y, w, h] => Some((*x, *y, *w, *h)),
        _ => None,
    };

    let request = if cmd.save_to_file {
        // Empty ⇒ we pick a timestamped name. Reaching for a wall clock is not something the
        // render-free substrate should do, so that default lives here.
        let requested = if cmd.path.is_empty() {
            std::path::PathBuf::from(timestamped_name("screenshot"))
        } else {
            std::path::PathBuf::from(&cmd.path)
        };
        let path = match safe_screenshot_path(&requested) {
            Ok(path) => path,
            Err(error) => {
                warn!(
                    "[screenshot] refused the output path {}: {error}",
                    requested.display()
                );
                commands.trigger(ApiResponseEvent {
                    correlation_id: pending_request.correlation_id,
                    response: ApiResponse::error(
                        lunco_api_core::ApiErrorCode::InternalError,
                        error,
                    ),
                });
                return;
            }
        };

        // ANSWER NOW. A deferred command owes the caller EXACTLY ONE response on its
        // correlation id — the executor no longer sends one on its behalf. In save-to-file
        // mode the useful answer (the path) is known immediately and there is nothing to wait
        // for, so send it here rather than after the capture. Forgetting this is not a
        // cosmetic bug: the caller would hang until the HTTP timeout.
        commands.trigger(ApiResponseEvent {
            correlation_id: pending_request.correlation_id,
            response: ApiResponse::ok(lunco_api_core::api_value!({ "path": &path })),
        });

        PendingCapture {
            correlation_id: None,
            completion_correlation_id: None,
            save_path: Some(path),
            region,
            evidence: None,
            measure: None,
        }
    } else {
        PendingCapture {
            correlation_id: Some(pending_request.correlation_id),
            completion_correlation_id: None,
            save_path: None,
            region,
            evidence: None,
            measure: None,
        }
    };

    // Spawned HERE, next to the render-bound command implementation, so every binary that
    // installs this plugin uses the same capture and response path.
    if let Some(target) = capture_target {
        queue_texture_readback(&mut commands, target.0.clone(), request);
    } else {
        commands.spawn((Screenshot::primary_window(), request));
    }
}

/// Forward a native texture readback through the same delivery event used by
/// window screenshots. Bevy's `Screenshot::image` temporarily replaces the
/// output attachment for an image target; the offscreen recorder must read the
/// camera's already-rendered target instead.
fn forward_texture_readback(
    mut trigger: On<ReadbackComplete>,
    readbacks: Query<&Readback>,
    images: Res<Assets<Image>>,
    mut recording: ResMut<OfflineRecordingState>,
    mut writer: ResMut<OfflinePictureWriter>,
    video_settings: Res<OfflineVideoSettings>,
    mut requests: Query<&mut PendingCapture>,
    mut commands: Commands,
) {
    let event = trigger.event_mut();
    let Ok(Readback::Texture(handle)) = readbacks.get(event.entity) else {
        return;
    };
    let numbered = numbered_frame(&recording, event.entity).is_some();
    // ReadbackComplete is shared by unrelated GPU consumers. Only the exact
    // API capture receipt or the current numbered lease belongs to this plugin.
    if !numbered && requests.get(event.entity).is_err() {
        return;
    }
    let mut reject = |message: String| {
        reject_capture(
            &mut commands,
            &mut requests,
            event.entity,
            numbered,
            message,
        );
    };
    let Some(source) = images.get(handle) else {
        reject("texture readback source disappeared before completion".into());
        return;
    };
    let format = source.texture_descriptor.format;
    let Ok(pixel_size) = format.pixel_size() else {
        reject(format!(
            "texture readback format {format:?} has no pixel size"
        ));
        return;
    };
    let width = source.width();
    let height = source.height();
    let row_bytes = width as usize * pixel_size;
    let aligned_row_bytes = RenderDevice::align_copy_bytes_per_row(row_bytes);
    let expected_bytes = aligned_row_bytes.saturating_mul(height as usize);
    if event.data.len() < expected_bytes {
        reject(format!(
            "texture readback returned {} bytes, expected at least {}",
            event.data.len(),
            expected_bytes
        ));
        return;
    }

    // A numbered picture goes to the writer as the card returned it.
    if numbered {
        let request = event.entity;
        let picture = RawPicture {
            data: std::mem::take(&mut event.data),
            width,
            height,
            format,
            row: row_bytes,
            stride: aligned_row_bytes,
        };
        // Match the Screenshot plugin lifecycle, as below.
        commands
            .entity(request)
            .try_insert(bevy::render::view::screenshot::Captured);
        if let Err(message) = take_numbered_image(
            &mut recording,
            &mut writer,
            &video_settings,
            request,
            picture,
        ) {
            fail_recording(&mut commands, message);
        }
        return;
    }

    let data = if aligned_row_bytes == row_bytes {
        event.data[..row_bytes * height as usize].to_vec()
    } else {
        event
            .data
            .chunks_exact(aligned_row_bytes)
            .take(height as usize)
            .flat_map(|row| &row[..row_bytes])
            .copied()
            .collect()
    };
    let image = Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        format,
        RenderAssetUsages::MAIN_WORLD,
    );

    // Match the Screenshot plugin lifecycle: the next First schedule removes
    // captured entities, preventing another readback after this completion.
    commands
        .entity(event.entity)
        .try_insert(bevy::render::view::screenshot::Captured);
    commands.trigger(ScreenshotCaptured {
        entity: event.entity,
        image,
    });
}

/// A capture of this plugin will not deliver its picture. Fail the take that
/// numbered it, or answer the request that asked for it, and retire it.
fn reject_capture(
    commands: &mut Commands,
    requests: &mut Query<&mut PendingCapture>,
    request: Entity,
    numbered: bool,
    message: String,
) {
    if numbered {
        fail_recording(commands, message);
    } else if let Ok(mut pending) = requests.get_mut(request) {
        if let Some(evidence) = &pending.evidence {
            report_feed_evidence(
                commands,
                evidence,
                pending.save_path.as_deref().unwrap_or(""),
                Some(message.clone()),
            );
        }
        if let Some(measure) = pending.measure.take() {
            publish_measure(commands, &measure, Err(message.clone()));
        }
        if let Some(correlation_id) = pending
            .completion_correlation_id
            .take()
            .or(pending.correlation_id.take())
        {
            commands.trigger(ApiResponseEvent {
                correlation_id,
                response: ApiResponse::error(
                    lunco_api_core::ApiErrorCode::InternalError,
                    message.clone(),
                ),
            });
        }
        warn!("[screenshot] {message}");
    }
    commands.entity(request).try_remove::<PendingCapture>();
    retire_request(commands, request);
}

/// A renderer that gave up draws and maps nothing more, so a capture that
/// still waits, or one asked for since, is failed here. The finding of the
/// recovery owner lasts as long as the renderer stays stopped. A take ends on
/// the presentation fault of the same owner
/// ([`abort_recording_on_terminal_failure`]).
fn fail_captures_of_a_stopped_renderer(
    diagnostics: Option<Res<lunco_core::RuntimeDiagnostics>>,
    waiting: Query<Entity, (With<PendingCapture>, Without<Captured>)>,
    mut requests: Query<&mut PendingCapture>,
    mut commands: Commands,
) {
    if waiting.is_empty() {
        return;
    }
    let Some(stopped) = diagnostics.as_ref().and_then(|diagnostics| {
        diagnostics.findings.iter().find(|finding| {
            finding.producer == lunco_render::RENDER_RECOVERY_DIAGNOSTIC_PRODUCER
                && finding.code == "presentation-stopped"
        })
    }) else {
        return;
    };
    for request in &waiting {
        reject_capture(
            &mut commands,
            &mut requests,
            request,
            false,
            format!(
                "no image can be captured, because presentation stopped: {}",
                stopped.message
            ),
        );
    }
}

/// The index a running take numbered `request` with.
fn numbered_frame(recording: &OfflineRecordingState, request: Entity) -> Option<u64> {
    if !recording.active {
        return None;
    }
    let waiting = recording
        .pending_frames
        .iter()
        .position(|picture| picture.asked_for(request))?;
    Some(recording.handed_over + waiting as u64)
}

/// The graphics card could not map the buffer a capture is read back through,
/// as after a lost device, so its picture will never arrive. Fail the capture
/// that waits for it. The failure event is shared by unrelated GPU consumers:
/// only the exact API capture receipt or a numbered frame of the running take
/// belongs to this plugin.
fn fail_unmapped_capture(
    request: Entity,
    error: &dyn std::fmt::Display,
    recording: &OfflineRecordingState,
    requests: &mut Query<&mut PendingCapture>,
    commands: &mut Commands,
) {
    let frame = numbered_frame(recording, request);
    if frame.is_none() && requests.get(request).is_err() {
        return;
    }
    let what = frame.map_or_else(
        || "the captured image".to_owned(),
        |frame| format!("numbered frame {frame}"),
    );
    reject_capture(
        commands,
        requests,
        request,
        frame.is_some(),
        format!(
            "{what} could not be read back from the graphics card ({error}). This happens when the graphics device is lost or out of memory"
        ),
    );
}

/// A texture readback whose buffer could not be mapped.
fn fail_texture_readback(
    trigger: On<ReadbackFailed>,
    recording: Res<OfflineRecordingState>,
    mut requests: Query<&mut PendingCapture>,
    mut commands: Commands,
) {
    let event = trigger.event();
    fail_unmapped_capture(
        event.entity,
        &event.error,
        &recording,
        &mut requests,
        &mut commands,
    );
}

/// A window screenshot whose buffer could not be mapped.
fn fail_window_screenshot(
    trigger: On<ScreenshotFailed>,
    recording: Res<OfflineRecordingState>,
    mut requests: Query<&mut PendingCapture>,
    mut commands: Commands,
) {
    let event = trigger.event();
    fail_unmapped_capture(
        event.entity,
        &event.error,
        &recording,
        &mut requests,
        &mut commands,
    );
}

register_commands!(
    on_capture_screenshot,
    on_measure_screenshot,
    on_capture_from_camera,
    on_capture_camera_feed,
    on_start_offline_recording,
    on_stop_offline_recording
);

/// The picture landed — crop, encode, and either save it or answer the deferred request.
fn deliver_screenshot(
    trigger: On<ScreenshotCaptured>,
    mut requests: Query<&mut PendingCapture>,
    mut commands: Commands,
) {
    let event = trigger.event();
    // Not one of ours (an offline-recording frame) — bail out BEFORE the full-frame
    // clone+convert below, which costs ~8 MB per 1080p frame.
    let Ok(mut pending) = requests.get_mut(event.entity) else {
        return;
    };
    let correlation_id = pending.correlation_id.take();
    let completion_correlation_id = pending.completion_correlation_id.take();
    let save_path = pending.save_path.clone();
    let region = pending.region;

    if let Some(measure) = pending.measure.take() {
        let result = event
            .image
            .clone()
            .try_into_dynamic()
            .map_err(|_| "captured image could not be converted".to_owned())
            .and_then(|image| match region {
                None => Ok(image),
                Some((x, y, w, h)) => {
                    let fits = x.checked_add(w).is_some_and(|r| r <= image.width())
                        && y.checked_add(h).is_some_and(|b| b <= image.height());
                    if fits {
                        Ok(image.crop_imm(x, y, w, h))
                    } else {
                        Err(format!(
                            "region [{x}, {y}, {w}, {h}] lies outside the {}x{} frame",
                            image.width(),
                            image.height()
                        ))
                    }
                }
            })
            .and_then(|image| {
                crate::image_measure::measure_luma(&image.to_rgba8(), measure.threshold)
            });
        publish_measure(&mut commands, &measure, result);
        return;
    }

    let Ok(mut dyn_img) = event.image.clone().try_into_dynamic() else {
        error!("[screenshot] failed to convert the captured image");
        if let Some(evidence) = &pending.evidence {
            report_feed_evidence(
                &mut commands,
                evidence,
                save_path.as_deref().unwrap_or(""),
                Some("Captured image conversion failed".into()),
            );
        }
        if let Some(cid) = completion_correlation_id.or(correlation_id) {
            commands.trigger(ApiResponseEvent {
                correlation_id: cid,
                response: ApiResponse::error(
                    lunco_api_core::ApiErrorCode::InternalError,
                    "captured image could not be converted",
                ),
            });
        }
        return;
    };

    // Crop to the requested region, clamped to the image bounds.
    if let Some((x, y, w, h)) = region {
        let (iw, ih) = (dyn_img.width(), dyn_img.height());
        if x < iw && y < ih && w > 0 && h > 0 {
            let cw = w.min(iw - x);
            let ch = h.min(ih - y);
            dyn_img = dyn_img.crop_imm(x, y, cw, ch);
        } else {
            error!(
                "[screenshot] region {:?} lies outside the {}x{} image — saving the full frame",
                region, iw, ih
            );
        }
    }

    if let Some(path) = save_path {
        // save_to_file mode — the response was already sent; just write the file.
        if let Err(e) = save_png(std::path::Path::new(&path), &dyn_img) {
            error!("[screenshot] failed to save to '{path}': {e}");
            if let Some(evidence) = &pending.evidence {
                report_feed_evidence(&mut commands, evidence, &path, Some(e.to_string()));
            }
            if let Some(cid) = completion_correlation_id {
                commands.trigger(ApiResponseEvent {
                    correlation_id: cid,
                    response: ApiResponse::error(
                        lunco_api_core::ApiErrorCode::InternalError,
                        format!("failed to save screenshot to '{path}': {e}"),
                    ),
                });
            }
        } else {
            if let Some(evidence) = &pending.evidence {
                report_feed_evidence(&mut commands, evidence, &path, None);
            }
            if let Some(cid) = completion_correlation_id {
                commands.trigger(ApiResponseEvent {
                    correlation_id: cid,
                    response: ApiResponse::ok(lunco_api_core::api_value!({ "path": &path })),
                });
            }
        }
    } else if let Some(cid) = correlation_id {
        // raw-PNG mode — encode and answer the deferred HTTP request.
        let mut png_bytes: Vec<u8> = Vec::new();
        if dyn_img
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .is_ok()
        {
            commands.trigger(ApiResponseEvent {
                response: ApiResponse::Screenshot { png_bytes },
                correlation_id: cid,
            });
        } else {
            error!("[screenshot] failed to encode the screenshot as PNG");
            commands.trigger(ApiResponseEvent {
                correlation_id: cid,
                response: ApiResponse::error(
                    lunco_api_core::ApiErrorCode::InternalError,
                    "Captured image could not be encoded as PNG",
                ),
            });
        }
    }
}

/// Retirement must finish an outstanding transport request without publishing
/// scene evidence into the next scene's event inbox.
fn cancel_pending_capture(
    event: On<Remove<PendingCapture>>,
    pending: Query<&PendingCapture>,
    mut commands: Commands,
) {
    let Ok(pending) = pending.get(event.entity) else {
        return;
    };
    if let Some(cid) = pending.completion_correlation_id.or(pending.correlation_id) {
        commands.trigger(ApiResponseEvent {
            correlation_id: cid,
            response: ApiResponse::error(
                lunco_api_core::ApiErrorCode::CommandRejected,
                "Capture retired before image completion",
            ),
        });
    }
}

/// **Capture from a specific vessel's mounted camera** — the typed command behind the
/// `science::take_photo` instrument.
///
/// Lives HERE rather than in `lunco-avatar` (its domain home) for the same reason
/// [`CaptureScreenshot`] does: resolving a `Camera3d` and spawning a `Screenshot` is a
/// render-world readback, and `lunco-avatar` is render-free by construction. A binary with
/// no renderer therefore does not register this command *and* does not advertise the tool —
/// rather than advertising a `take_photo` that captures nothing.
///
/// `default`: `target` must have a reflect default or the executor's constructibility guard
/// drops a no-param call — `photo()` in `control.rhai` sends `{}`. The default (`None`) means
/// capture the explicitly resolved active scene camera.
#[Command(default, window)]
pub struct CaptureFromCamera {
    /// Vessel whose unique mounted camera to capture from. `None` → the explicitly resolved
    /// active scene camera.
    pub target: Option<Entity>,
}

#[on_command(CaptureFromCamera)]
fn on_capture_from_camera(
    trigger: On<CaptureFromCamera>,
    viewport: Option<Res<SceneViewport>>,
    capture_target: Option<Res<OfflineCaptureTarget>>,
    recording: Res<OfflineRecordingState>,
    pending_recording: Option<Res<PendingShotStart>>,
    render_readiness: Option<Res<OfflineRenderReadiness>>,
    capture_views: Query<(
        &Camera,
        &bevy::camera::RenderTarget,
        &lunco_render::camera::SceneViewDemand,
    )>,
    pending_request: Option<Res<PendingApiRequest>>,
    // `RenderTarget` is a separate component (see `camera_switch.rs`), not a field on
    // `Camera` — query it alongside so we know which window to capture.
    cameras: Query<
        (
            Entity,
            &Camera,
            &Camera3d,
            &bevy::camera::RenderTarget,
            Option<&Name>,
        ),
        With<SceneCamera>,
    >,
    children: Query<&Children>,
    mut commands: Commands,
) {
    let target = trigger.event().target;
    let completion_correlation_id = pending_request
        .as_ref()
        .and_then(|request| (request.correlation_id != 0).then_some(request.correlation_id));
    let path = match safe_screenshot_path(std::path::Path::new(&timestamped_name("photo"))) {
        Ok(path) => path,
        Err(message) => {
            report_capture_failure(&mut commands, message, completion_correlation_id);
            return;
        }
    };
    // The delivery, armed on whichever `Screenshot` entity is spawned below. Without it the
    // frame lands in `deliver_screenshot` with nothing pending and is silently dropped —
    // the instrument believes it photographed and recorded nothing.
    let request = PendingCapture {
        correlation_id: None,
        completion_correlation_id,
        save_path: Some(path),
        region: None,
        evidence: None,
        measure: None,
    };
    let viewport_camera = viewport.as_deref().and_then(|v| v.active_camera);
    let camera_entity = match target {
        // A specific vessel → find a `Camera3d` among its descendants (its USD `def Camera`
        // mount), and name every candidate when the authored contract is ambiguous.
        Some(vessel) => {
            let candidates = find_descendant_cameras(vessel, &cameras, &children);
            match candidates.as_slice() {
                [only] => *only,
                [] => {
                    report_capture_failure(
                        &mut commands,
                        "target vessel has no mounted Camera3d descendants",
                        completion_correlation_id,
                    );
                    return;
                }
                many => {
                    let identities = many
                        .iter()
                        .filter_map(|entity| camera_identity(*entity, &cameras))
                        .collect::<Vec<_>>()
                        .join(", ");
                    report_capture_failure(
                        &mut commands,
                        format!(
                            "target vessel has ambiguous mounted Camera3d descendants: {identities}"
                        ),
                        completion_correlation_id,
                    );
                    return;
                }
            }
        }
        // Both presentation hosts use the viewport's selected camera.
        None => match viewport_camera {
            Some(entity) => entity,
            None => {
                report_capture_failure(
                    &mut commands,
                    "no active viewport camera is resolved",
                    completion_correlation_id,
                );
                return;
            }
        },
    };

    // Bevy's `Screenshot` captures a render TARGET (window/image), not a camera directly.
    let Ok((_, cam, _, rt, _)) = cameras.get(camera_entity) else {
        report_capture_failure(
            &mut commands,
            format!("resolved camera {camera_entity:?} is no longer realized"),
            completion_correlation_id,
        );
        return;
    };
    let shared_capture_target = match rt {
        bevy::camera::RenderTarget::Window(_) => true,
        bevy::camera::RenderTarget::Image(image) => capture_target
            .as_ref()
            .is_some_and(|target| image.handle == target.0),
        _ => false,
    };
    if shared_capture_target && (recording.active || pending_recording.is_some()) {
        report_capture_failure(
            &mut commands,
            "the resolved camera target is owned by an offline recording",
            completion_correlation_id,
        );
        return;
    }
    if let (Some(target), bevy::camera::RenderTarget::Image(image)) = (capture_target.as_ref(), rt)
    {
        if image.handle == target.0 {
            let presented = render_readiness.as_deref().is_some_and(|receipt| {
                receipt.pipelines_ready && receipt.target == Some(target.0.id())
                    && receipt.camera.and_then(|entity| capture_views.get(entity).ok()).is_some_and(|(camera, output, demand)| {
                        camera.is_active && matches!(camera.output_mode, bevy::camera::CameraOutputMode::Write { .. })
                            && matches!(output, bevy::camera::RenderTarget::Image(output) if output.handle == target.0)
                            && demand.source == camera_entity
                    })
            });
            if !presented {
                report_capture_failure(
                    &mut commands,
                    "the selected offscreen camera has not presented its image yet",
                    completion_correlation_id,
                );
                return;
            }
        }
    }

    // Capturing a WINDOW captures whatever camera is actually drawing it — not necessarily
    // the camera we resolved. A vessel's mounted camera is usually INACTIVE (the operator is
    // flying the free camera), so capturing the window here would photograph the operator's
    // viewport and pass it off as the vessel's instrument data. Refuse instead.
    //
    // An inactive mounted camera is rejected because the command would otherwise need to
    // retarget that authored camera and steal a target from the operator. The offscreen
    // presentation camera is already active and uses the native texture-readback path below.
    if !cam.is_active {
        report_capture_failure(
            &mut commands,
            "resolved camera is not active; capture would photograph a different viewport",
            completion_correlation_id,
        );
        return;
    }
    if matches!(rt, bevy::camera::RenderTarget::Window(_))
        && viewport.as_deref().and_then(SceneViewport::exposed_camera) != Some(camera_entity)
    {
        report_capture_failure(
            &mut commands,
            "resolved window camera is not exposed; capture would photograph the loading backdrop or another viewport",
            completion_correlation_id,
        );
        return;
    }

    let screenshot = match rt {
        bevy::camera::RenderTarget::Window(w) => match w {
            bevy::window::WindowRef::Primary => Screenshot::primary_window(),
            bevy::window::WindowRef::Entity(entity) => Screenshot::window(*entity),
        },
        // Capture the exact target selected by the camera. A primary-window substitute would
        // silently return a different camera's pixels, and would make offscreen captures fail
        // even though the selected camera is valid. The image already holds the finished
        // picture, so it is read directly.
        bevy::camera::RenderTarget::Image(image) => {
            queue_texture_readback(&mut commands, image.handle.clone(), request);
            return;
        }
        bevy::camera::RenderTarget::TextureView(texture_view) => {
            Screenshot::texture_view(*texture_view)
        }
        bevy::camera::RenderTarget::None { .. } => {
            report_capture_failure(
                &mut commands,
                "resolved camera has no capturable render target",
                completion_correlation_id,
            );
            return;
        }
    };
    commands.spawn((screenshot, request));
}

fn report_capture_failure(
    commands: &mut Commands,
    message: impl Into<String>,
    correlation_id: Option<u64>,
) {
    let message = message.into();
    warn!("[CaptureFromCamera] {message}");
    lunco_core::trigger_runtime_error(commands, "camera-capture-failed", message.clone());
    if let Some(correlation_id) = correlation_id {
        commands.trigger(ApiResponseEvent {
            correlation_id,
            response: ApiResponse::error(lunco_api_core::ApiErrorCode::InternalError, message),
        });
    }
}

/// Walk `root`'s descendants and return a camera only when the mounted-camera contract is
/// unique. Descendant/entity order is not camera ownership.
fn find_descendant_cameras(
    root: Entity,
    cameras: &Query<
        (
            Entity,
            &Camera,
            &Camera3d,
            &bevy::camera::RenderTarget,
            Option<&Name>,
        ),
        With<SceneCamera>,
    >,
    children: &Query<&Children>,
) -> Vec<Entity> {
    let mut stack = vec![root];
    let mut found = Vec::new();
    while let Some(entity) = stack.pop() {
        if cameras.get(entity).is_ok() {
            found.push(entity);
        }
        if let Ok(kids) = children.get(entity) {
            stack.extend(kids.iter());
        }
    }
    found
}

fn camera_identity(
    entity: Entity,
    cameras: &Query<
        (
            Entity,
            &Camera,
            &Camera3d,
            &bevy::camera::RenderTarget,
            Option<&Name>,
        ),
        With<SceneCamera>,
    >,
) -> Option<String> {
    let Ok((_, _, _, _, name)) = cameras.get(entity) else {
        return None;
    };
    Some(name.map_or_else(|| format!("{entity:?}"), |name| name.as_str().to_string()))
}

/// Register the science instrument tools into the App's tool registry,
/// so an engine task/program action can fire them.
///
/// The closure IS the tool definition and triggers its typed command directly via
/// `world.trigger(...)` — no JSON, no reflection. Registered from [`ScreenshotPlugin`]
/// because the command it fires is implemented here.
fn register_science_tools(world: &mut World) {
    register_closure_tool(
        world,
        "science::take_photo",
        vec!["take_photo/0".into()],
        |world, vessel, _gid, _args| {
            // The command's observer resolves the vessel's `Camera3d` descendant and captures
            // from the window it renders to. An invalid or ambiguous camera contract reports
            // an error and produces no image.
            world.trigger(CaptureFromCamera {
                target: Some(vessel),
            });
            ToolResult::Ok
        },
    );
}

/// `web_time`, not `std::time`: `std::time::SystemTime::now()` panics on wasm32 and trips the
/// `disallowed_methods` lint.
fn timestamped_name(prefix: &str) -> String {
    let secs = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{prefix}_{secs}.png")
}

/// Keep API-requested screenshot writes inside one explicit output root. The
/// root defaults to the process working directory so existing automation paths
/// such as `target/runtime-smoke.png` remain valid; deployments may set
/// `LUNCO_SCREENSHOT_ROOT` to a dedicated directory. Canonicalizing the parent
/// also rejects `..` traversal and an existing symlink that escapes the root.
#[cfg(not(target_arch = "wasm32"))]
fn safe_screenshot_path(requested: &std::path::Path) -> Result<String, String> {
    let root = std::env::var_os("LUNCO_SCREENSHOT_ROOT")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .ok_or_else(|| "cannot determine screenshot output root".to_string())?;
    let root = lunco_storage::canonicalize_file_path(&root)
        .map_err(|error| format!("screenshot output root is unavailable: {error}"))?;
    let candidate = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        root.join(requested)
    };
    if candidate.extension().and_then(|ext| ext.to_str()) != Some("png") {
        return Err("screenshot path must end in .png".to_string());
    }
    let parent = candidate
        .parent()
        .ok_or_else(|| "screenshot path has no parent directory".to_string())?;
    let parent = lunco_storage::canonicalize_file_path(parent)
        .map_err(|error| format!("screenshot parent directory is unavailable: {error}"))?;
    if !parent.starts_with(&root) {
        return Err(format!(
            "screenshot path must stay under {}",
            root.display()
        ));
    }
    if matches!(
        lunco_storage::entry_kind_file_sync(&candidate),
        Ok(lunco_storage::StorageEntryKind::File) | Ok(lunco_storage::StorageEntryKind::Directory)
    ) {
        let resolved = lunco_storage::canonicalize_file_path(&candidate)
            .map_err(|error| format!("cannot resolve screenshot path: {error}"))?;
        if !resolved.starts_with(&root) {
            return Err("screenshot path resolves outside the output root".to_string());
        }
    }
    Ok(candidate.to_string_lossy().into_owned())
}

/// Encode a captured image as PNG and persist the bytes through the active
/// storage backend. `DynamicImage::save` takes a native path directly, which
/// would bypass storage and cannot work for browser-backed handles.
pub(crate) fn save_png(path: &std::path::Path, image: &image::DynamicImage) -> Result<(), String> {
    let mut png_bytes = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .map_err(|error| format!("PNG encode failed: {error}"))?;
    lunco_storage::write_file_sync(path, &png_bytes)
        .map_err(|error| format!("storage write failed: {error}"))
}

#[cfg(target_arch = "wasm32")]
fn safe_screenshot_path(requested: &std::path::Path) -> Result<String, String> {
    // Browser saves are delegated to the browser/runtime; no native filesystem
    // path is writable from wasm.
    Ok(requested.to_string_lossy().into_owned())
}

// ─── Offline Frame-by-Frame recording mode ───────────────────────────────────
//
// Recording controls three independent resources:
//
// * **How far simulation time advances** — the `lunco-time` recording clock.
//   The recorder holds it while a take is armed and grants `1/fps` per image
//   through `HoldRecordingClock` and `AdvanceRecordingClock`; it captures only
//   once the clock reports that grant settled at the tick this World presents.
//   The commands are simulation-owned, so a window recorder drives the
//   simulation it presents.
// * **Whether the app may sleep** — `WinitSettings`, written only by the pacer
//   (`lunco-modelica-core`'s `sim_focus_pace`). Recording states intent by holding a
//   continuous `lunco_core_runtime::FramePacingDemand` request; it never writes
//   the setting itself.
// * **How fast frames present** — `Window::present_mode`, written only here.
//   Uncapped while recording so rendering runs at max speed.
//
// Wall-clock rate and output frame rate are therefore fully decoupled: rendering
// faster changes only how long a capture takes, never what the video looks like.

/// One numbered picture that was asked for: a read-back for each output of the
/// take, all of the frame that drew the picture, and the images that arrived.
#[derive(Debug)]
struct PendingPicture {
    images: Vec<(Entity, Option<RawPicture>)>,
}

impl PendingPicture {
    fn new(requests: impl IntoIterator<Item = Entity>) -> Self {
        Self {
            images: requests
                .into_iter()
                .map(|request| (request, None))
                .collect(),
        }
    }

    fn asked_for(&self, request: Entity) -> bool {
        self.images.iter().any(|(asked, _)| *asked == request)
    }

    /// Keep an image of this picture, if `request` is one of its read-backs.
    fn deliver(&mut self, request: Entity, image: RawPicture) {
        if let Some((_, slot)) = self.images.iter_mut().find(|(asked, _)| *asked == request) {
            *slot = Some(image);
        }
    }

    fn is_complete(&self) -> bool {
        self.images.iter().all(|(_, image)| image.is_some())
    }
}

/// State for the lock-step offline frame recording.
#[derive(Resource, Default)]
pub struct OfflineRecordingState {
    /// Whether the recording is active.
    pub active: bool,
    /// Pictures of this take that are written completely.
    pub frame_index: u64,
    /// Pictures handed to the writer; also the index of the next one.
    handed_over: u64,
    /// What the recorder did in this app frame: an index of [`FRAME_DID`].
    did: usize,
    /// Shared simulation tick sampled when the latest image was requested.
    /// None when the host has no simulation clock or no image has been requested.
    pub last_capture_sim_tick: Option<u64>,
    /// Render submissions accumulated for the latest requested output image.
    pub last_capture_samples: Option<u32>,
    /// Destination of each camera's pictures: a directory or a video file.
    pub outputs: Vec<std::path::PathBuf>,
    /// Video target FPS (determines input duration per frame).
    pub fps: u32,
    /// Pictures requested in this take; also the index of the next request.
    pub requested: u64,
    /// The numbered pictures that have not arrived, oldest first. An image
    /// read back early is kept with its picture until that picture's turn.
    pending_frames: std::collections::VecDeque<PendingPicture>,
    /// One sampling ticket per output image, after the fixed-cycle barriers.
    pub sampling_started: bool,
    /// Primary window present mode as it was before recording uncapped it,
    /// restored on stop.
    pub prev_present_mode: Option<bevy::window::PresentMode>,
    /// This recorder holds the recording clock: from arming until the take
    /// stops or is cancelled.
    pub clock_held: bool,
    /// Frames granted to the recording clock since this recorder held it.
    pub clock_grants: u64,
    /// The picture whose simulation time the clock was advanced to.
    sought_picture: Option<u64>,
    /// Encode straight to a video file via a spawned `ffmpeg` instead of a PNG
    /// sequence (destination named a video file — see [`output_is_video`]).
    /// A take is refused at activation if `ffmpeg` is not installed.
    pub video: bool,
}

impl OfflineRecordingState {
    /// Pictures the writer has and has not written yet.
    fn unwritten(&self) -> u64 {
        self.handed_over - self.frame_index
    }
}

/// H.264 preset for direct-to-video capture.
///
/// Offline takes are intermediate footage: the marketing pipeline encodes the
/// assembled master again, so spending the capture interval on compression is
/// pure wall-clock cost. The preset changes compression effort, not pixels or
/// the CRF quality target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OfflineVideoPreset {
    /// Highest-throughput intermediate capture; the final master is encoded later.
    #[default]
    Ultrafast,
    /// Faster-than-default archival intermediate with more compact output.
    Veryfast,
    /// Quality-oriented archival intermediate; slower capture.
    Medium,
}

impl OfflineVideoPreset {
    /// Name accepted by ffmpeg's libx264 encoder.
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::Ultrafast => "ultrafast",
            Self::Veryfast => "veryfast",
            Self::Medium => "medium",
        }
    }

    /// Parse the public CLI spelling.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "ultrafast" => Ok(Self::Ultrafast),
            "veryfast" => Ok(Self::Veryfast),
            "medium" => Ok(Self::Medium),
            _ => Err(format!(
                "invalid record preset `{value}`; expected `ultrafast`, `veryfast`, or `medium`"
            )),
        }
    }
}

/// Who compresses a direct video take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OfflineVideoEncoder {
    /// ffmpeg's libx264, on the processor: it works on every computer.
    #[default]
    X264,
    /// The graphics card's own encoder (NVENC, VAAPI), which leaves the
    /// processor to the simulation. x264 when no card has one that works.
    Card,
}

impl OfflineVideoEncoder {
    /// Parse the public CLI spelling.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "x264" => Ok(Self::X264),
            "card" => Ok(Self::Card),
            _ => Err(format!(
                "invalid record encoder `{value}`; expected `x264` or `card`"
            )),
        }
    }
}

/// Process-wide encoder policy. The scene and shot sequencer do not own
/// compression settings; the recording application does.
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct OfflineVideoSettings {
    /// H.264 compression-effort preset for direct video takes.
    pub preset: OfflineVideoPreset,
    /// Who compresses them.
    pub encoder: OfflineVideoEncoder,
    /// A constant data rate in kbit/s for a take that is broadcast as it is
    /// written, with a key frame every two seconds and no reordered pictures.
    /// Such a take waits for the finest ground only before its first picture.
    /// `None`: constant quality, for a film.
    pub bitrate: Option<u32>,
}

/// Command to start frame-by-frame recording.
#[Command(default, window)]
pub struct StartOfflineRecording {
    /// Target folder. Empty => 'recorded_frames' in the current working dir.
    pub output_dir: String,
    /// Video target FPS (default: 60).
    pub fps: u32,
}

/// Startup request used by one-shot CLI modes.
///
/// The application composition root can insert this before the screenshot
/// plugin is built. The plugin turns it into the same
/// [`StartOfflineRecording`] command used by the API and scenarios, so CLI
/// captures cannot bypass the scene-visual readiness gate.
#[derive(Resource, Debug, Clone)]
pub struct OfflineRecordingRequest {
    /// Target folder or video path.
    pub output_dir: std::path::PathBuf,
    /// Output frame rate.
    pub fps: u32,
    /// Simulation times to take the pictures at, instead of one every `1/fps`;
    /// see [`OfflineRecordTimes`]. Empty: every frame.
    pub times: Vec<f64>,
}

/// The simulation times a take's pictures are taken at, in seconds since the
/// scene's mission start (`world_sim_s` of a script's clock), ascending. Picture
/// `n` shows the last completed step at or before time `n`. The take ends after
/// the last one.
#[derive(Resource, Debug, Clone, PartialEq)]
pub struct OfflineRecordTimes(pub Vec<f64>);

impl OfflineRecordTimes {
    /// Parse `0,30,72.5`: finite, not negative, each later than the one before.
    pub fn parse(list: &str) -> Result<Self, String> {
        let mut times = Vec::new();
        for part in list.split(',') {
            let time = part
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|time| time.is_finite() && *time >= 0.0)
                .ok_or_else(|| format!("`{part}` is not a time in seconds of 0 or more"))?;
            if times.last().is_some_and(|last| time <= *last) {
                return Err(format!(
                    "the time {time} is not later than the one before it"
                ));
            }
            times.push(time);
        }
        Ok(Self(times))
    }
}

/// Command to stop frame-by-frame recording.
#[Command(default, window)]
pub struct StopOfflineRecording {}

/// Does this recording destination mean "encode a video file" rather than
/// "write a PNG sequence into this directory"? Container choice is the
/// caller's; these are the ones ffmpeg infers an H.264-capable muxer for by
/// extension.
pub fn output_is_video(path: &std::path::Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("mp4" | "mkv" | "mov")
    )
}

/// When present, offline recording captures THIS image each frame instead of
/// the primary window — the offscreen (`--offscreen`) mode's render target.
/// Inserted by the binary that owns the mode (`LunCoSimOffscreenPlugin`); the
/// recorder itself stays target-agnostic.
#[derive(Resource)]
pub struct OfflineCaptureTarget(pub Handle<bevy::image::Image>);

/// Render-world acknowledgement for the active offscreen scene camera.
///
/// The main world can prove that USD projection and material assets exist, but
/// only the render world can prove that the camera's visibility pass submitted
/// a mesh phase item. The offscreen binary publishes this acknowledgement from
/// its render boundary; the readiness gate consumes it before activating the
/// deterministic recording clock.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct OfflineRenderReadiness {
    /// Main-world camera entity represented by the acknowledged render view.
    pub camera: Option<Entity>,
    /// Exact captured image target of the render receipt.
    pub target: Option<AssetId<Image>>,
    /// Number of meshes admitted to the view's visibility pass.
    pub visible_meshes: usize,
    /// Number of submitted opaque phase items.
    pub opaque_items: usize,
    /// Number of submitted alpha-masked phase items.
    pub alpha_mask_items: usize,
    /// Number of transmissive phase items.
    pub transmissive_items: usize,
    /// Number of submitted transparent phase items.
    pub transparent_items: usize,
    /// Whether every queued color-phase pipeline for the capture view is ready
    /// for the render pass.
    pub pipelines_ready: bool,
}

/// Stop the recording automatically once `frame_index` reaches this count —
/// the CLI `--record-frames <n>` one-shot contract. Routed through the SAME
/// `StopOfflineRecording` command a scenario would send, so the teardown and
/// status behaviour cannot diverge between the two.
#[derive(Resource)]
pub struct OfflineRecordLimit(pub u64);

/// Marker: exit the app once a recording has finished (recorder inactive with
/// frames on disk: a take ends only when its outputs are closed).
/// Inserted by one-shot modes (`--offscreen`); a windowed session never wants it.
#[derive(Resource)]
pub struct ExitAfterRecording;

/// A terminal engine fault stopped the current recording. Kept separate from
/// `OfflineRecordingState` so the drain path finalizes the encoder and still
/// returns a failing process status instead of mistaking an aborted take for a
/// successful one.
#[derive(Resource, Debug, Clone)]
pub struct OfflineRecordingFailure(pub String);

/// The writer of the running take, from its first picture to its end.
#[derive(Resource, Default)]
struct OfflinePictureWriter {
    running: Option<PictureWriter>,
    /// Milliseconds a picture of the last take cost the writer: converting it,
    /// and handing it to the encoder or the file.
    ms_a_picture: Option<(f64, f64)>,
}

/// Validate and arm a request, saving its native clock source before any hold.
/// `drive_offline_clock` freezes input while readiness is pending, and
/// `start_recording_when_scene_ready` activates the take after visual admission.
#[on_command(StartOfflineRecording)]
fn on_start_offline_recording(
    trigger: On<StartOfflineRecording>,
    state: Res<OfflineRecordingState>,
    pending: Option<Res<PendingShotStart>>,
    startup: Option<Res<OfflineRecordingRequest>>,
    cameras: Option<Res<RecordCameras>>,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    let cmd = trigger.event();
    if state.active || pending.is_some() {
        let message = "an offline recording already owns the capture target";
        warn!("[offline-record] {message}");
        return Err(Reject::InvalidOp(message.into()));
    }
    let mut reject = |message: String| {
        if startup.is_some() {
            publish_recording_failure(&mut commands, message.clone());
        } else {
            warn!("[offline-record] {message}");
        }
        Reject::InvalidOp(message)
    };
    let dir = if cmd.output_dir.is_empty() {
        std::env::current_dir()
            .map_err(|e| reject(format!("recording destination is unavailable: {e}")))?
            .join("recorded_frames")
    } else {
        std::path::PathBuf::from(&cmd.output_dir)
    };
    if output_is_video(&dir) && !ffmpeg_available() {
        return Err(reject("video output requires an available ffmpeg encoder; select a PNG directory for a frame sequence".into()));
    }

    // Fail here rather than after the wait: an unwritable destination is the
    // caller's mistake and should be reported at the point of the request.
    // A video destination (`out.mp4`) needs its PARENT to exist — creating the
    // path itself would plant a directory where ffmpeg wants a file.
    for output in take_outputs(cameras.as_deref(), &dir) {
        let dir_to_create = if output_is_video(&output) {
            output
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default()
        } else {
            output
        };
        if dir_to_create.as_os_str().is_empty() {
            continue;
        }
        if let Err(e) = lunco_storage::ensure_directory_sync(&dir_to_create) {
            return Err(reject(format!(
                "failed to create output directory {}: {e}",
                dir_to_create.display()
            )));
        }
    }

    commands.remove_resource::<OfflineRecordingFailure>();
    info!(
        "[offline-record] armed for {} at {} FPS — waiting for the scene's visuals to load",
        dir.display(),
        cmd.fps.max(1)
    );
    commands.insert_resource(PendingShotStart {
        output_dir: dir,
        fps: cmd.fps.max(1),
        requested_at: web_time::Instant::now(),
        last_blocker: None,
        reported_at: None,
    });
    Ok(Ack::new(OpId::new()))
}

/// The lens effects a take's camera draws with, for the take's start line.
/// `lens` is the lens of the camera that draws the take, if it has one.
fn lens_effects(lens: Option<&lunco_render::CameraLens>) -> String {
    let mut on = Vec::new();
    if let Some(lens) = lens.filter(|lens| lens.has_depth_of_field()) {
        on.push(format!(
            "depth of field (f/{}, focus at {:.2} m)",
            lens.f_stop, lens.focus_distance
        ));
    }
    if on.is_empty() {
        "none".to_owned()
    } else {
        on.join(", ")
    }
}

/// Flip the armed recorder live. Split out of [`on_start_offline_recording`] so the
/// ready path cannot drift apart.
fn activate_recording(
    pending: &PendingShotStart,
    outputs: Vec<std::path::PathBuf>,
    state: &mut OfflineRecordingState,
    pacing_demand: &mut lunco_core_runtime::FramePacingDemand,
    windows: &mut Query<&mut Window, With<bevy::window::PrimaryWindow>>,
    lens_effects: &str,
    commands: &mut Commands,
) {
    state.active = true;
    state.frame_index = 0;
    state.handed_over = 0;
    state.did = DID_GRANT;
    state.last_capture_sim_tick = None;
    state.last_capture_samples = None;
    state.video = output_is_video(&pending.output_dir);
    state.outputs = outputs;
    state.fps = pending.fps;
    state.requested = 0;
    state.pending_frames.clear();
    // The presentation gate has already acknowledged a rendered UI frame. The
    // first picture is of that state; each later one follows a grant of time.
    state.sought_picture = None;
    state.sampling_started = false;
    // The clock is normally held since arming; a take that activates without
    // a held clock holds it now. Holding also runs the simulation host at
    // maximum speed.
    hold_recording_clock(state, commands);

    // Ask to stay awake for the duration of the recording. An unattended capture
    // has no focused window, so the `reactive_low_power` throttle would otherwise
    // apply: the app sleeps between redraws and the lock-step advances only when
    // the reactive timer fires — measured at 2-10 s per frame against ~50 ms
    // awake, turning a ~1 minute episode into hours.
    //
    // This states intent and stops there; the pacer applies it. Writing
    // `WinitSettings` from here would be reverted on the very next frame anyway.
    pacing_demand.acquire_continuous();
    info!("[offline-record] power saving disabled (continuous frame pacing acquired)");

    // Uncap the presentation rate for the same reason: recording wants frames as
    // fast as the machine can render them. Under `Fifo` (vsync) the render loop is
    // pinned to the display's refresh, and the lock-step spends two render frames
    // per captured frame — a hard ~30 captured FPS ceiling on a 60 Hz panel, for
    // output whose playback rate is `fps` regardless. Input duration and explicit
    // simulation steps remain independent of rendering throughput.
    if let Ok(mut window) = windows.single_mut() {
        state.prev_present_mode = Some(window.present_mode);
        window.present_mode = bevy::window::PresentMode::AutoNoVsync;
    }

    // THE diagnostic line for "why does frame 0 look wrong?". It names the wait
    // duration and the last thing the gate was blocked on, so the next occurrence
    // is read off the log instead of guessed at. It also names the lens effects
    // of the camera that draws the take.
    info!(
        "[offline-record] started recording to {} at {} FPS on the held recording clock \
         (waited {:.2}s for scene visuals; last blocker: {}); lens effects: {lens_effects}",
        state
            .outputs
            .iter()
            .map(|output| output.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
        state.fps,
        pending.requested_at.elapsed().as_secs_f32(),
        pending
            .last_blocker
            .as_deref()
            .unwrap_or("none — ready on the first check"),
    );
}

/// Wind an active recording down: release the wake token, restore the present
/// mode, and release the recording clock. Every path that ends a recording
/// — the stop command and the failed-write abort alike — must run this;
/// skipping it leaves the simulation clock held, freezing simulation time
/// until the process restarts.
fn teardown_recording(
    state: &mut OfflineRecordingState,
    pacing_demand: &mut lunco_core_runtime::FramePacingDemand,
    windows: &mut Query<&mut Window, With<bevy::window::PrimaryWindow>>,
    writer: &mut OfflinePictureWriter,
    signal_log: Option<&mut SignalLog>,
    commands: &mut Commands,
) {
    state.active = false;
    for picture in state.pending_frames.drain(..) {
        for (request, _) in picture.images {
            retire_request(commands, request);
        }
    }
    // Write what was handed over and close the outputs: when this returns, each
    // of them is a complete, playable file.
    if let Some(running) = writer.running.take() {
        let end = running.finish();
        writer.ms_a_picture = Some((end.converting_ms, end.writing_ms));
        if let Some(log) = signal_log {
            for _ in state.frame_index..end.pictures {
                log.picture_written();
            }
        }
        state.frame_index = end.pictures;
        if let Err(message) = end.result {
            publish_recording_failure(commands, message);
        }
    }
    commands.queue(|world: &mut World| {
        if let Some(mut sampling) = world.get_resource_mut::<lunco_render::OfflineImageSampling>() {
            sampling.end_capture();
        }
        if let Some(log) = world.remove_resource::<SignalLog>()
            && let Err(message) = log.finish()
        {
            insert_recording_failure(world, message);
        }
    });

    // Drop the wake request; the pacer restores the binary's idle policy.
    pacing_demand.release_continuous();
    if let (Ok(mut window), Some(prev)) = (windows.single_mut(), state.prev_present_mode.take()) {
        window.present_mode = prev;
    }
    release_recording_clock(state, commands);
}

/// Cancel only a request that has not been submitted to Bevy's window screenshot
/// pipeline. Once `Capturing` is present, Bevy retains the entity through its GPU
/// completion and `Captured` cleanup. The retired recorder lease already rejects
/// that late image, so destroying the submitted entity would violate its owner.
fn retire_request(commands: &mut Commands, request: Entity) {
    commands.queue(move |world: &mut World| {
        if world.get::<Screenshot>(request).is_some() && world.get::<Capturing>(request).is_some() {
            return;
        }
        if let Ok(entity) = world.get_entity_mut(request) {
            entity.despawn();
        }
    });
}

/// Hold the recording clock for this recorder, once.
fn hold_recording_clock(state: &mut OfflineRecordingState, commands: &mut Commands) {
    if !state.clock_held {
        state.clock_held = true;
        state.clock_grants = 0;
        state.sought_picture = None;
        commands.trigger(lunco_time::HoldRecordingClock { held: true });
    }
}

/// Release the recording clock this recorder holds, restoring the host's
/// clock source and execution policy.
fn release_recording_clock(state: &mut OfflineRecordingState, commands: &mut Commands) {
    if state.clock_held {
        state.clock_held = false;
        commands.trigger(lunco_time::HoldRecordingClock { held: false });
    }
}

#[on_command(StopOfflineRecording)]
fn on_stop_offline_recording(
    _trigger: On<StopOfflineRecording>,
    mut state: ResMut<OfflineRecordingState>,
    mut pacing_demand: ResMut<lunco_core_runtime::FramePacingDemand>,
    mut windows: Query<&mut Window, With<bevy::window::PrimaryWindow>>,
    mut writer: ResMut<OfflinePictureWriter>,
    mut signal_log: Option<ResMut<SignalLog>>,
    progress: Res<OfflineRecordingProgress>,
    profile: Option<Res<OfflineRecordingProfile>>,
    mut commands: Commands,
) {
    // Disarm unconditionally: a scenario that gives up on a shot while the gate is
    // still waiting must not leave a `PendingShotStart` behind to fire into the
    // *next* shot's directory.
    commands.remove_resource::<PendingShotStart>();
    commands.queue(crate::record_cameras::release_record_views);

    if state.active {
        teardown_recording(
            &mut state,
            &mut pacing_demand,
            &mut windows,
            &mut writer,
            signal_log.as_deref_mut(),
            &mut commands,
        );
        match progress.summary(state.frame_index) {
            Some(summary) => info!("[offline-record] stopped recording: {summary}"),
            None => info!("[offline-record] stopped recording"),
        }
        if let Some(profile) = profile {
            for line in profile_lines(&profile, state.frame_index, writer.ms_a_picture) {
                info!("[offline-record] {line}");
            }
        }
    } else {
        release_recording_clock(&mut state, &mut commands);
    }
}

// ─── The readiness gate ──────────────────────────────────────────────────────

/// A `StartOfflineRecording` that has been accepted but not yet started, because
/// [`scene_visuals_ready`] has not cleared it. Removed when the recorder activates
/// or on `StopOfflineRecording`.
#[derive(Resource, Debug, Clone)]
struct PendingShotStart {
    output_dir: std::path::PathBuf,
    fps: u32,
    /// When the request arrived — reported when the recorder activates.
    requested_at: web_time::Instant,
    /// The most recent reason readiness was refused.
    last_blocker: Option<String>,
    /// When the log last said what the take waits for.
    reported_at: Option<web_time::Instant>,
}

/// How often an armed take says in the log what it waits for.
const WAIT_REPORT_PERIOD: std::time::Duration = std::time::Duration::from_secs(60);
/// A scene that is ready within this time needs no line in the log.
const FIRST_WAIT_REPORT: std::time::Duration = std::time::Duration::from_secs(5);

impl PendingShotStart {
    /// Keep why the take has not started, and return whether the log is due.
    fn wait_for(&mut self, reason: &str, now: web_time::Instant) -> bool {
        if self.last_blocker.as_deref() != Some(reason) {
            self.last_blocker = Some(reason.to_owned());
        }
        let due = match self.reported_at {
            Some(reported) => now.duration_since(reported) >= WAIT_REPORT_PERIOD,
            None => now.duration_since(self.requested_at) >= FIRST_WAIT_REPORT,
        };
        if due {
            self.reported_at = Some(now);
        }
        due
    }
}

/// [`StatusBus`](lunco_status_core::status_bus::StatusBus) sources whose in-flight work makes the
/// scene un-presentable, for clause (3) of [`scene_visuals_ready`].
///
/// An ALLOWLIST, not "is anything busy at all". The bus is shared with work that has
/// nothing to do with what the camera sees — a Modelica compile, a document save, an
/// MCP request — and the source library download in particular re-pushes progress every frame
/// from boot (see `lunco_status_core::status_bus::tests::mirrored_progress_preserves_start_time_…`). Gating
/// on the whole bus would therefore stall every shot on unrelated work, adding
/// minutes to an episode and hiding the actual visual blocker.
///
/// These entries are published by `lunco-luncosim-ui`, which mirrors state this crate
/// cannot name onto the bus: terrain by `report_terrain_stream_status` (from
/// `lunco_terrain_surface::TerrainStreamStatus`) and scene by
/// `report_scene_spawn_status` (from `lunco_usd_bevy_runtime_core::scene::ScenePreparation` +
/// `UsdSceneAwaitingStage`), scene geometry under `SCENE_VISUAL_SOURCE`, plus
/// Modelica participant state. The entries are the SAME
/// consts the publishers push under, not copies of their spelling — see
/// [`TERRAIN_SOURCE`](lunco_status_core::status_bus::TERRAIN_SOURCE),
/// [`SCENE_SOURCE`](lunco_status_core::status_bus::SCENE_SOURCE), and
/// [`SCENE_VISUAL_SOURCE`](lunco_status_core::status_bus::SCENE_VISUAL_SOURCE),
/// [`MODELICA_SOURCE`](lunco_status_core::status_bus::MODELICA_SOURCE).
const VISUAL_BUSY_SOURCES: &[&str] = &[
    lunco_status_core::status_bus::TERRAIN_SOURCE,
    lunco_status_core::status_bus::TERRAIN_DERIVED_SOURCE,
    lunco_status_core::status_bus::TERRAIN_BUILD_SOURCE,
    lunco_status_core::status_bus::SCENE_SOURCE,
    lunco_status_core::status_bus::SCENE_DATA_SOURCE,
    lunco_status_core::status_bus::USD_PROJECTION_SOURCE,
    lunco_status_core::status_bus::SIMULATION_PREPARATION_SOURCE,
    lunco_status_core::status_bus::SCENE_VISUAL_SOURCE,
    lunco_status_core::status_bus::DOME_SOURCE,
    lunco_status_core::status_bus::MODELICA_SOURCE,
    lunco_status_core::status_bus::RUNTIME_UI_SOURCE,
];

/// **The one definition of "this scene is presentable".** Returns `None` when the
/// scene's visuals have finished loading, or `Some(reason)` naming what is still
/// outstanding — the reason string is what the readiness log line reports.
///
/// Three clauses, deliberately composed rather than left as scattered ad-hoc checks:
///
/// 1. **There is geometry to record at all.** A backstop for a scene that spawns
///    without ever setting the scene-load guard clause (3) reads: with no
///    meshes, clause (2) is vacuously true and the gate would fire on an empty
///    viewport. This mirrors the guard in `start_camera_paths_when_terrain_ready`
///    (`crates/lunco-luncosim/src/lib.rs:2264`), which likewise refuses to read an
///    empty query as "nothing to wait for".
/// 2. **Every mesh handle is loaded *with its dependencies*, and no surface
///    waits for its textures.** A look whose textures are still loading binds no
///    material, so its surface is missing from the frame.
/// 3. **No visual subsystem reports in-flight work on the [`StatusBus`]** (see
///    [`VISUAL_BUSY_SOURCES`]). This carries the weight of the condition, and is how
///    the gate shares — rather than re-implements — the existing definitions of
///    ready. `"scene"` is the scene load in flight (`ScenePreparation`): prims are still spawning, the state
///    that produced the original half-loaded opening frame. `"scene-visuals"`
///    tracks generated geometry that remains after structural projection.
///    `"terrain"` is `TerrainStreamStatus`, the same read that gates camera paths
///    and offline recording during camera-driven terrain changes. Derived
///    terrain products use a separate source: the interactive viewport can
///    present a preview, while recording waits for its final shading.
///    The workbench applies its own lifecycle-aware visibility
///    policy without removing these entries from the bus.
///
///    Going through the bus rather than the resources keeps `lunco-workbench` a
///    UI-shell crate: it cannot name `TerrainStreamStatus` or `SceneLoadInFlight`
///    without a terrain/USD dependency, and the established pattern is that
///    `lunco-luncosim` mirrors such state onto the bus. A future visual subsystem
///    joins by publishing progress and being listed in [`VISUAL_BUSY_SOURCES`].
fn scene_visuals_ready(
    meshes: &Query<&bevy::mesh::Mesh3d>,
    pending_looks: &Query<(), With<lunco_render::PendingPbrLook>>,
    asset_server: &AssetServer,
    bus: Option<&lunco_status_core::status_bus::StatusBus>,
    cameras: &Query<(Entity, &Camera, &bevy::camera::RenderTarget)>,
    render_readiness: Option<&OfflineRenderReadiness>,
    capture_target: Option<&OfflineCaptureTarget>,
) -> Option<String> {
    // (1) Nothing spawned yet — not "ready", just "empty".
    let total = meshes.iter().len();
    if total == 0 {
        return Some("no mesh entities in the scene yet (prims still spawning)".into());
    }

    // (2) Mesh assets and their dependency closure.
    if let Some(blocker) =
        unloaded_mesh_blocker(meshes, asset_server).or_else(|| pending_look_blocker(pending_looks))
    {
        return Some(blocker);
    }

    // The offscreen target must have one active render camera before the first
    // readback. Physics admission is intentionally not part of this visual
    // gate: the armed recorder freezes virtual time, while USD/Avian admission
    // may need a live frame boundary to finish. `/api/ready` remains the
    // authoritative simulation-readiness contract.
    if let Some(capture_target) = capture_target {
        let active_image_cameras = cameras
            .iter()
            .filter(|(_, camera, target)| {
                camera.is_active
                    && matches!(
                        camera.output_mode,
                        bevy::camera::CameraOutputMode::Write { .. }
                    )
                    && matches!(target, bevy::camera::RenderTarget::Image(image) if image.handle == capture_target.0)
            })
            .count();
        match active_image_cameras {
            0 => return Some("offscreen render target has no active render camera yet".into()),
            1 => {}
            count => {
                return Some(format!(
                    "offscreen render target has {count} active render cameras"
                ));
            }
        }

        let Some(readiness) = render_readiness else {
            return Some("offscreen render boundary has not acknowledged a scene camera".into());
        };
        let active_camera = cameras
            .iter()
            .find(|(_, camera, target)| {
                camera.is_active
                    && matches!(
                        camera.output_mode,
                        bevy::camera::CameraOutputMode::Write { .. }
                    )
                    && matches!(target, bevy::camera::RenderTarget::Image(image) if image.handle == capture_target.0)
            })
            .map(|(entity, ..)| entity);
        if readiness.camera != active_camera || readiness.target != Some(capture_target.0.id()) {
            return Some("offscreen scene camera has not reached the render world yet".into());
        }
        if !readiness.pipelines_ready {
            return Some("offscreen render pipelines are still compiling".into());
        }
        // A camera that sees no mesh draws the background alone.
        if readiness.visible_meshes > 0
            && readiness.opaque_items
                + readiness.alpha_mask_items
                + readiness.transmissive_items
                + readiness.transparent_items
                == 0
        {
            return Some(format!(
                "offscreen scene camera has not submitted its visible meshes (visible={}, opaque={}, masked={}, transmissive={}, transparent={})",
                readiness.visible_meshes,
                readiness.opaque_items,
                readiness.alpha_mask_items,
                readiness.transmissive_items,
                readiness.transparent_items,
            ));
        }
    }

    // (3) Visual subsystems that report their own progress.
    visual_bus_blocker(bus)
}

/// Clauses (2) and (3) of [`scene_visuals_ready`]: whether the scene still has
/// mesh assets loading, surfaces waiting for their textures, or a visual
/// subsystem reporting in-flight work. The
/// interactive viewport's first-frame readiness shares this definition with
/// the recorder; an empty scene has nothing outstanding here.
pub fn scene_visual_work_pending(
    meshes: &Query<&bevy::mesh::Mesh3d>,
    pending_looks: &Query<(), With<lunco_render::PendingPbrLook>>,
    asset_server: &AssetServer,
    bus: Option<&lunco_status_core::status_bus::StatusBus>,
) -> Option<String> {
    unloaded_mesh_blocker(meshes, asset_server)
        .or_else(|| pending_look_blocker(pending_looks))
        .or_else(|| visual_bus_blocker(bus))
}

/// A surface whose look waits for its textures has no material yet, so it is
/// not drawn at all.
fn pending_look_blocker(
    pending_looks: &Query<(), With<lunco_render::PendingPbrLook>>,
) -> Option<String> {
    let pending = pending_looks.iter().len();
    (pending > 0).then(|| format!("{pending} surfaces waiting for their textures"))
}

fn unloaded_mesh_blocker(
    meshes: &Query<&bevy::mesh::Mesh3d>,
    asset_server: &AssetServer,
) -> Option<String> {
    let total = meshes.iter().len();
    //
    // `get_recursive_dependency_load_state` returns `None` for a handle the
    // AssetServer never issued — one built at runtime and handed to
    // `Assets<Mesh>::add`. MEASURED: the first cut of this used
    // `is_loaded_with_dependencies`, which is `false` for such handles, and every
    // shot of episode_02 reported "27/27 mesh assets still loading" for the full
    // 20 s timeout — because USD prims build their meshes procedurally, so NONE of
    // them are server-tracked. An untracked handle is already resident in
    // `Assets<Mesh>` by the time the component exists, so it is ready by
    // construction; only server-issued handles can be mid-flight.
    let unloaded = meshes
        .iter()
        .filter(|m| {
            asset_server
                .get_recursive_dependency_load_state(m.0.id())
                .is_some_and(|s| !s.is_loaded())
        })
        .count();
    (unloaded > 0).then(|| format!("{unloaded}/{total} mesh assets still loading"))
}

fn visual_bus_blocker(bus: Option<&lunco_status_core::status_bus::StatusBus>) -> Option<String> {
    if let Some(bus) = bus {
        let mut busy: Vec<String> = bus
            .entries_in(lunco_status_core::status_bus::BusyScope::Global)
            .filter(|e| VISUAL_BUSY_SOURCES.contains(&e.source))
            .map(|e| format!("{}: {}", e.source, e.message))
            .collect();
        if !busy.is_empty() {
            // Stable order: `active_progress` is a HashMap, and an unstable blocker
            // string would make the log line jitter between frames.
            busy.sort();
            return Some(format!("status bus busy — {}", busy.join("; ")));
        }
    }

    None
}

/// Start an armed recording as soon as [`scene_visuals_ready`] clears it. The
/// readiness publishers own the lifecycle transitions; this system only
/// consumes their aggregate state. A broken scene remains armed and reports its
/// current blocker; the production scene-test gate owns timeout and failure
/// reporting rather than emitting an invalid recording.
fn start_recording_when_scene_ready(
    pending: Option<ResMut<PendingShotStart>>,
    mut state: ResMut<OfflineRecordingState>,
    mut pacing_demand: ResMut<lunco_core_runtime::FramePacingDemand>,
    window_capture: (
        Query<&mut Window, With<bevy::window::PrimaryWindow>>,
        Query<&Screenshot, Without<Capturing>>,
        Query<Entity, With<bevy::window::PrimaryWindow>>,
    ),
    (meshes, pending_looks, view_demands, lenses): (
        Query<&bevy::mesh::Mesh3d>,
        Query<(), With<lunco_render::PendingPbrLook>>,
        Query<&lunco_render::camera::SceneViewDemand>,
        Query<&lunco_render::CameraLens>,
    ),
    asset_server: Res<AssetServer>,
    cameras: Query<(Entity, &Camera, &bevy::camera::RenderTarget)>,
    viewport: Option<Res<SceneViewport>>,
    capture_target: Option<Res<OfflineCaptureTarget>>,
    render_readiness: Option<Res<OfflineRenderReadiness>>,
    // `Option`: the bus belongs to the workbench UI, which a headless/API-only
    // binary does not add. Absent simply means clause (3) has nothing to say.
    bus: Option<Res<lunco_status_core::status_bus::StatusBus>>,
    ui_presentation: Option<Res<crate::presentation::CaptureUiPresentation>>,
    renderer: Option<Res<lunco_render::RendererStatus>>,
    mut sampling: ResMut<lunco_render::OfflineImageSampling>,
    ((signals, signal_sample, clock), (record_cameras, record_views, view_receipts)): (
        (
            Option<Res<RecordSignals>>,
            Option<Res<RecordSignalSample>>,
            Option<Res<lunco_time::RecordingClockState>>,
        ),
        (
            Option<Res<RecordCameras>>,
            Option<Res<RecordViews>>,
            Query<&lunco_render::camera_image::CameraImagePresentation>,
        ),
    ),
    mut commands: Commands,
) {
    let Some(mut pending) = pending else { return };
    if let Some(message) = signal_sample
        .as_deref()
        .and_then(|sample| sample.refused.as_ref())
    {
        fail_recording(&mut commands, format!("cannot record signal {message}"));
        return;
    }
    let (mut windows, screenshots, primary) = window_capture;
    let blocker = (capture_target.is_none()
        && screenshots.iter().any(|request| match &request.0 {
            bevy::camera::RenderTarget::Window(bevy::window::WindowRef::Primary) => true,
            bevy::camera::RenderTarget::Window(bevy::window::WindowRef::Entity(entity)) => {
                primary.get(*entity).is_ok()
            }
            _ => false,
        }))
    .then(|| "another primary-window screenshot has not been submitted yet".into());
    let blocker = blocker.or_else(|| {
        clock
            .as_deref()
            .is_some_and(|clock| clock.waits_for == Some(lunco_time::RecordingClockWait::HostScene))
            .then(|| "the host's scene has not arrived".to_string())
    });
    let blocker = blocker.or_else(|| {
        scene_visuals_ready(
            &meshes,
            &pending_looks,
            &asset_server,
            bus.as_deref(),
            &cameras,
            render_readiness.as_deref(),
            capture_target.as_deref(),
        )
    });
    let blocker = blocker
        .or_else(|| {
            renderer.as_ref().and_then(|renderer| {
                renderer
                    .error
                    .clone()
                    .or_else(|| renderer.pending_reason.clone())
            })
        })
        .or_else(|| {
            ui_presentation.as_ref().filter(|ui| !ui.ready()).map(|_| {
                "captured UI has not submitted a clean frame without loading indicators".to_string()
            })
        });
    // The scene is complete once the held clock has settled, so a signal it
    // does not have then is a wrong name.
    let signal_values = signals.as_ref().map(|_| {
        signal_sample
            .as_deref()
            .filter(|sample| {
                clock
                    .as_deref()
                    .is_some_and(|clock| clock.held && clock.settled && clock.tick == sample.tick)
            })
            .map(|sample| &sample.values)
    });
    let blocker = blocker.or_else(|| {
        matches!(signal_values, Some(None))
            .then(|| "the recorded signals have not been read yet".to_string())
    });
    // As with a signal: a camera that a complete scene does not have is a
    // wrong name.
    let blocker = blocker.or_else(|| {
        record_cameras.as_ref()?;
        match &record_views {
            Some(views) => views.blocker(&view_receipts),
            None => Some("the first recorded camera is not the scene view's camera yet".into()),
        }
    });
    if let Some(reason) = blocker {
        let now = web_time::Instant::now();
        if pending.wait_for(&reason, now) {
            info!(
                "[offline-record] no picture yet after {:.0} s: {reason}",
                now.duration_since(pending.requested_at).as_secs_f64()
            );
        }
        return;
    }

    if let Some(Some(Err(message))) = signal_values {
        fail_recording(&mut commands, format!("cannot record signal {message}"));
        return;
    }
    if let Some(message) = record_views.as_ref().and_then(|views| views.error()) {
        fail_recording(&mut commands, format!("cannot record camera {message}"));
        return;
    }

    info!(
        "[offline-record] readiness snapshot: mesh_entities={} active_camera={:?} render={:?}",
        meshes.iter().len(),
        viewport
            .as_deref()
            .and_then(|viewport| viewport.active_camera),
        render_readiness.as_deref(),
    );

    // The take's camera is the viewport's selected one; a windowless host
    // names it in its render receipt. A camera that draws for another one
    // draws with its source's lens.
    let lens = viewport
        .as_deref()
        .and_then(|viewport| viewport.active_camera)
        .or_else(|| {
            render_readiness
                .as_deref()
                .and_then(|receipt| receipt.camera)
        })
        .map(|camera| {
            view_demands
                .get(camera)
                .map_or(camera, |demand| demand.source)
        })
        .and_then(|camera| lenses.get(camera).ok());
    let mut lens_line = lens_effects(lens);
    if let (Some(cameras), Some(views)) = (&record_cameras, &record_views) {
        lens_line = format!("{}: {lens_line}", cameras.first_name());
        for (name, source) in views.sources() {
            lens_line += &format!("; {name}: {}", lens_effects(lenses.get(source).ok()));
        }
    }
    activate_recording(
        &pending,
        take_outputs(record_cameras.as_deref(), &pending.output_dir),
        &mut state,
        &mut pacing_demand,
        &mut windows,
        &lens_line,
        &mut commands,
    );
    if let Some(signals) = signals {
        commands.insert_resource(SignalLog::new(signals.clone(), &pending.output_dir));
    }
    sampling.capture_settings = renderer
        .as_ref()
        .map(|renderer| lunco_render::RendererSettings {
            backend: renderer.requested,
            samples_per_pixel: renderer.samples_per_pixel,
        });
    commands.remove_resource::<PendingShotStart>();
}

/// Whether the frame being extracted draws a picture.
#[derive(Resource, Default)]
struct CaptureViewAdmission {
    /// How many pictures the take had requested when a frame last drew.
    drawn_for: u64,
    /// The frame being extracted draws a picture, or a sample of one.
    drawing: bool,
}

/// Decide whether this frame draws the capture image.
///
/// A take is a sequence of pictures, each of one settled simulation step. The
/// app's loop also runs while the simulation steps and while a readback
/// returns, and a view drawn in those frames is thrown away. While a take runs,
/// the cameras of the capture image are therefore admitted only to the frame
/// that requests a picture: the scene is drawn once per picture. The decision
/// is applied where the frame is handed to the renderer
/// ([`extract_admitted_views`]); no schedule of the main World sees a camera
/// changed by it.
///
/// A path-traced image needs many draws of one step, so its views stay on.
fn admit_capture_views(
    state: Res<OfflineRecordingState>,
    capture_target: Option<Res<OfflineCaptureTarget>>,
    record_views: Option<Res<RecordViews>>,
    renderer: Option<Res<lunco_render::RendererStatus>>,
    mut held: ResMut<CaptureViewAdmission>,
    cameras: Query<(Entity, &bevy::camera::Camera, &bevy::camera::RenderTarget)>,
    profile: Option<Res<OfflineRecordingProfile>>,
    names: Query<NameOrEntity>,
    mut listed: Local<bool>,
) {
    let requested_now = state.active && state.requested > held.drawn_for;
    held.drawn_for = if state.active { state.requested } else { 0 };
    let path_traced = renderer
        .as_ref()
        .is_some_and(|renderer| renderer.requested == lunco_render::RenderingBackend::PathTracer);
    held.drawing = requested_now || path_traced;
    if !state.active {
        *listed = false;
    }
    // A profiled take says once which cameras a picture draws.
    if profile.is_some() && state.active && held.drawing && !*listed {
        *listed = true;
        let drawn: Vec<String> = cameras
            .iter()
            .filter(|(_, camera, _)| camera.is_active)
            .map(|(entity, camera, render_target)| {
                let onto = match (render_target, &capture_target) {
                    (bevy::camera::RenderTarget::Image(image), Some(target))
                        if image.handle == target.0 =>
                    {
                        "the capture image"
                    }
                    (bevy::camera::RenderTarget::Image(image), _)
                        if record_views.as_ref().is_some_and(|views| {
                            views.images().any(|own| *own == image.handle)
                        }) =>
                    {
                        "its own image of the take"
                    }
                    (bevy::camera::RenderTarget::Image(_), _) => "another image",
                    (bevy::camera::RenderTarget::Window(_), _) => "a window",
                    _ => "another target",
                };
                let name = names
                    .get(entity)
                    .map_or_else(|_| format!("{entity}"), |name| name.to_string());
                format!("{name} (order {}) onto {onto}", camera.order)
            })
            .collect();
        info!(
            "[offline-record] profile: a picture draws {} cameras: {}",
            drawn.len(),
            drawn.join(", ")
        );
    }
}

/// Hand the frame to the renderer with the capture views it does not draw
/// switched off, and give them back before any system of the main World runs.
///
/// `Camera::is_active` is how Bevy admits a camera to a frame, and every one
/// of its extraction systems reads it. The same flag is the scene's selected
/// camera for the main World, so it is changed only for the length of the
/// extraction, without marking the camera as changed.
fn extract_admitted_views(
    main: &mut World,
    cameras: &mut QueryState<(
        Entity,
        &mut bevy::camera::Camera,
        &bevy::camera::RenderTarget,
    )>,
    extract: impl FnOnce(&mut World),
) {
    let draws_nothing = main
        .get_resource::<OfflineRecordingState>()
        .is_some_and(|state| state.active)
        && !main
            .get_resource::<CaptureViewAdmission>()
            .is_some_and(|admission| admission.drawing);
    let mut targets: Vec<AssetId<Image>> = Vec::new();
    if draws_nothing {
        targets.extend(
            main.get_resource::<OfflineCaptureTarget>()
                .map(|target| target.0.id()),
        );
        if let Some(views) = main.get_resource::<RecordViews>() {
            targets.extend(views.images().map(Handle::id));
        }
    }
    let mut held = Vec::new();
    if !targets.is_empty() {
        for (entity, mut camera, render_target) in cameras.iter_mut(main) {
            if camera.is_active
                && matches!(render_target, bevy::camera::RenderTarget::Image(image) if targets.contains(&image.handle.id()))
            {
                camera.bypass_change_detection().is_active = false;
                held.push(entity);
            }
        }
    }
    extract(main);
    for entity in held {
        if let Ok((_, mut camera, _)) = cameras.get_mut(main, entity) {
            camera.bypass_change_detection().is_active = true;
        }
    }
}

/// The recording clock's only grantor while recording, and the only place that
/// requests a capture.
///
/// Runs in `Last`, after every other system — including the
/// `deliver_offline_frame` observer — has run.
///
/// The cycle of a picture is one app frame when the simulation and the card
/// keep up:
///   1. the grant of the picture before has settled and this World presents
///      its tick: **ask for the picture**;
///   2. in the same frame, **grant** the clock the time to the next picture.
///      The frame is extracted before the grant is applied, so the picture
///      shows the settled step.
///
/// Each picture follows exactly one grant, whatever the read-backs take: the
/// next picture is asked for only once its own grant has settled, and at most
/// [`PICTURES_IN_FLIGHT`] wait to be written. A path-traced picture and a
/// window's screenshot keep the step until the picture is read back.
#[allow(clippy::too_many_arguments)]
fn drive_offline_clock(
    mut state: ResMut<OfflineRecordingState>,
    // Armed-but-not-started is a clock phase like any other, so it is owned HERE.
    // The readiness gate does not advance or freeze the clock.
    pending: Option<Res<PendingShotStart>>,
    // `--offscreen` mode: capture the offscreen render target, not the
    // (nonexistent) primary window. A take of several cameras has an image for
    // each camera beside the first.
    (capture_target, record_views): (Option<Res<OfflineCaptureTarget>>, Option<Res<RecordViews>>),
    cameras: Query<(&bevy::camera::Camera, &bevy::camera::RenderTarget)>,
    // What the held clock applied and whether its last grant settled: every
    // admitted fixed cycle run and every causal participant released.
    clock: Option<Res<lunco_time::RecordingClockState>>,
    // The tick this World presents.
    presented_tick: Option<Res<lunco_core_runtime::SimTick>>,
    // Visual refinement is independent work. Keep the logical frame fixed while
    // its active readiness projection is present on the shared status bus.
    status_bus: Option<Res<lunco_status_core::status_bus::StatusBus>>,
    ui_presentation: Option<Res<crate::presentation::CaptureUiPresentation>>,
    mut sampling: ResMut<lunco_render::OfflineImageSampling>,
    renderer: Option<Res<lunco_render::RendererStatus>>,
    times: Option<Res<OfflineRecordTimes>>,
    (mission, timeline): (
        Option<Res<lunco_time::MissionClock>>,
        Option<Res<lunco_core_runtime::SimulationTimeline>>,
    ),
    (signal_sample, mut signal_log): (Option<Res<RecordSignalSample>>, Option<ResMut<SignalLog>>),
    (limit, video): (
        Option<Res<OfflineRecordLimit>>,
        Option<Res<OfflineVideoSettings>>,
    ),
    mut commands: Commands,
) {
    // PHASE 0 — armed, waiting for the scene. A CLI request can arrive before
    // the startup scene and its Rhai scenario have had a frame to bind the
    // authored presentation camera. Keep ordinary time in that one case so
    // the startup lifecycle can select its camera; once an offscreen camera is
    // active, hold the recording clock while the visual readiness gate waits
    // for meshes, materials, and GPU pipelines.
    //
    // The wait costs real time only, and the
    // captured sequence starts from the state the scene was in when the shot was
    // asked for, no matter how long the assets took.
    //
    // An incomplete scene stays visibly armed until the caller stops it or the
    // outer production gate reports failure. For an in-process/API shot, the
    // existing simulation is already running and this branch holds it. For a
    // CLI shot at startup, the absence of an image camera is the one explicit
    // signal that startup authorship still needs a frame, so the clock stays
    // free until that camera is bound.
    if pending.is_some() && !state.active {
        let startup_camera_bound = capture_target.as_ref().is_none_or(|capture_target| cameras.iter().any(|(camera, target)| {
            camera.is_active && matches!(camera.output_mode, bevy::camera::CameraOutputMode::Write { .. })
                && matches!(target, bevy::camera::RenderTarget::Image(image) if image.handle == capture_target.0)
        }));
        if startup_camera_bound {
            hold_recording_clock(&mut state, &mut commands);
        }
        return;
    }

    if !state.active {
        return;
    }

    // The clock has applied every grant of this take and its cycles and
    // participants have settled.
    let unsettled = clock.as_deref().cloned();
    let Some(clock) =
        clock.filter(|clock| clock.held && clock.advances >= state.clock_grants && clock.settled)
    else {
        state.did = waits_for_the_clock(unsettled.as_ref());
        return;
    };

    // The viewers of a broadcast watch while the pictures are made: once it has
    // begun, ground that is still being refined is shown as it is, because a film
    // that stands still is worse than a coarse stone.
    let broadcast = state.requested > 0 && video.is_some_and(|video| video.bitrate.is_some());
    if sampling.broadcast != broadcast {
        sampling.broadcast = broadcast;
    }
    // Renderer faults, visual refinement and the rendered loading-overlay
    // acknowledgement keep this logical image fixed: the held clock receives
    // no grant and no dirty image is numbered.
    if renderer
        .as_ref()
        .is_some_and(|renderer| renderer.error.is_some() || renderer.pending_reason.is_some())
        || (!broadcast && visual_work_pending(status_bus.as_deref()))
        || ui_presentation.as_ref().is_some_and(|ui| !ui.ready())
    {
        state.did = DID_AWAIT_LOOKS;
        return;
    }

    let path_traced = renderer
        .as_ref()
        .is_some_and(|renderer| renderer.requested == lunco_render::RenderingBackend::PathTracer);
    // A picture of the capture image is complete in the render World once the
    // frame that asks for it is extracted, and no grant is applied before the
    // next frame. So the step to the next picture is granted in the frame that
    // asks for this one, and the next picture is asked for while this one is
    // drawn and read back. A path-traced picture keeps its step until its
    // samples are read back, and a window's screenshot is taken by Bevy in a
    // frame of its own: those wait for each picture. So does a take with no
    // count of its own: a command ends it, and its sender counts delivered
    // pictures, so none may be in flight and no step granted past the last.
    let eager = capture_target.is_some() && !path_traced && limit.is_some();
    let in_flight = if eager { PICTURES_IN_FLIGHT } else { 1 };
    if state.unwritten() >= PICTURES_UNWRITTEN {
        state.did = DID_AWAIT_ENCODER;
        return;
    }
    if state.pending_frames.len() >= in_flight {
        state.did = DID_AWAIT_READBACK;
        return;
    }
    let all_requested = |state: &OfflineRecordingState| {
        limit
            .as_ref()
            .is_some_and(|limit| state.requested >= limit.0)
    };
    if all_requested(&state) {
        // The take stops when its last picture is written.
        state.did = if state.pending_frames.is_empty() {
            DID_AWAIT_ENCODER
        } else {
            DID_AWAIT_READBACK
        };
        return;
    }
    let now = match (&mission, &timeline) {
        (Some(mission), Some(timeline)) => Some(mission.sim_secs(clock.tick, timeline)),
        _ => None,
    };
    if state.sought_picture != Some(state.requested) {
        if state.requested > 0 {
            state.sampling_started = false;
            sampling.clear();
        }
        match seek_next_picture(&mut state, times.as_deref(), now, &mut commands) {
            Ok(true) => {
                state.did = DID_GRANT;
                return;
            }
            Ok(false) => {}
            Err(message) => {
                fail_recording(&mut commands, message);
                return;
            }
        }
    }
    // This World presents the settled tick: in a presentation World, the
    // snapshot of that tick has been taken.
    if presented_tick.as_ref().map(|tick| tick.0) != Some(clock.tick)
        || record_views.as_ref().is_some_and(|views| !views.in_step())
    {
        state.did = DID_AWAIT_PRESENTED;
        return;
    }
    let signal_values = if signal_log.is_some() {
        let Some(sample) = signal_sample
            .as_deref()
            .filter(|sample| sample.tick == clock.tick)
        else {
            state.did = DID_AWAIT_PRESENTED;
            return;
        };
        match (&sample.values, now) {
            (Ok(values), Some(now)) => Some((now, values.clone())),
            (Err(message), _) => {
                fail_recording(&mut commands, format!("cannot record signal {message}"));
                return;
            }
            (_, None) => {
                fail_recording(
                    &mut commands,
                    "recorded signals need the simulation clock, which this host does not have"
                        .to_owned(),
                );
                return;
            }
        }
    } else {
        None
    };
    // A path-traced output image can require many GPU render passes. Keep
    // the completed physics state fixed until this image's own ticket has
    // enough samples; rendering throughput never changes the time quantum.
    if path_traced {
        if !state.sampling_started {
            sampling.begin_image();
            state.sampling_started = true;
        }
        if !sampling.ready {
            sampling.wait_for_samples();
            state.did = DID_DRAW;
            return;
        }
    }
    // The frame is presentable: ask for its picture.
    sampling.present();
    state.last_capture_sim_tick = Some(clock.tick);
    state.last_capture_samples = Some(if path_traced {
        sampling.completed_samples
    } else {
        1
    });
    // The images of all cameras are read back from the one frame that draws
    // the picture.
    let picture = if let Some(target) = &capture_target {
        let others = record_views.iter().flat_map(|views| views.images());
        PendingPicture::new(
            std::iter::once(&target.0)
                .chain(others)
                .map(|image| commands.spawn(Readback::texture(image.clone())).id()),
        )
    } else {
        PendingPicture::new([commands.spawn(Screenshot::primary_window()).id()])
    };
    state.pending_frames.push_back(picture);
    state.requested += 1;
    if let (Some(log), Some((sim_s, values))) = (&mut signal_log, signal_values) {
        log.picture_asked(sim_s, values);
    }
    state.did = DID_DRAW;
    if eager
        && !all_requested(&state)
        && let Err(message) = seek_next_picture(&mut state, times.as_deref(), now, &mut commands)
    {
        fail_recording(&mut commands, message);
    }
}

/// Pictures a take may have asked for and not yet written. The render of one
/// frame runs beside the next frame of the app, so two are in flight when the
/// card keeps up; the third gives a read-back one frame of slack.
const PICTURES_IN_FLIGHT: usize = 3;

/// Pictures the writer may have before the take waits for it, so the memory a
/// take needs does not depend on how fast its encoder is: a 3840x2160 picture
/// is 33 MB.
const PICTURES_UNWRITTEN: u64 = 3;

/// Grant the held clock the time from the settled step, at `now` seconds of
/// simulation time, to the next picture. False when that picture is of the
/// settled step itself: the first of a take, or a listed time already reached.
fn seek_next_picture(
    state: &mut OfflineRecordingState,
    times: Option<&OfflineRecordTimes>,
    now: Option<f64>,
    commands: &mut Commands,
) -> Result<bool, String> {
    state.sought_picture = Some(state.requested);
    let seconds = match times {
        None if state.requested == 0 => return Ok(false),
        None => 1.0 / state.fps as f64,
        Some(times) => {
            let Some(&target) = times.0.get(state.requested as usize) else {
                return Ok(false);
            };
            let Some(now) = now else {
                return Err(
                    "pictures at simulation times need the simulation clock, which this host does not have"
                        .to_owned(),
                );
            };
            if now > target + 1.0e-9 && state.requested == 0 {
                return Err(format!(
                    "the first picture is asked for at {target} s of simulation time, but the scene was at {now:.3} s when it was ready to be drawn"
                ));
            }
            if target <= now {
                return Ok(false);
            }
            target - now
        }
    };
    state.clock_grants += 1;
    commands.trigger(lunco_time::AdvanceRecordingClock { seconds });
    Ok(true)
}

fn visual_work_pending(bus: Option<&lunco_status_core::status_bus::StatusBus>) -> bool {
    bus.is_some_and(|bus| {
        bus.active_progress()
            .any(|event| VISUAL_BUSY_SOURCES.contains(&event.source))
    })
}

/// Publish the first terminal recording failure, preserving it through sink finalization.
fn publish_recording_failure(commands: &mut Commands, message: String) {
    commands.queue(move |world: &mut World| insert_recording_failure(world, message));
}

fn insert_recording_failure(world: &mut World, message: String) {
    if !world.contains_resource::<OfflineRecordingFailure>() {
        error!("[offline-record] {message}");
        world.insert_resource(OfflineRecordingFailure(message));
    }
}

pub(crate) fn fail_recording(commands: &mut Commands, message: String) {
    publish_recording_failure(commands, message);
    commands.trigger(StopOfflineRecording {});
}

/// Take the image a window's screenshot delivers for a numbered picture.
fn deliver_offline_frame(
    mut trigger: On<ScreenshotCaptured>,
    mut state: ResMut<OfflineRecordingState>,
    mut writer: ResMut<OfflinePictureWriter>,
    video_settings: Res<OfflineVideoSettings>,
    mut commands: Commands,
) {
    let request = trigger.event().entity;
    if numbered_frame(&state, request).is_none() {
        return;
    }
    let image = std::mem::take(&mut trigger.event_mut().image);
    let taken = RawPicture::from_image(image).and_then(|picture| {
        take_numbered_image(&mut state, &mut writer, &video_settings, request, picture)
    });
    if let Err(message) = taken {
        fail_recording(&mut commands, message);
    }
}

/// Keep the exact outstanding image, and hand each picture whose images are all
/// there to the writer: in the order the pictures were asked for, one image for
/// each output. The first picture starts the writer.
fn take_numbered_image(
    state: &mut OfflineRecordingState,
    writer: &mut OfflinePictureWriter,
    video_settings: &OfflineVideoSettings,
    request: Entity,
    image: RawPicture,
) -> Result<(), String> {
    if let Some(picture) = state
        .pending_frames
        .iter_mut()
        .find(|picture| picture.asked_for(request))
    {
        picture.deliver(request, image);
    }
    while state
        .pending_frames
        .front()
        .is_some_and(PendingPicture::is_complete)
    {
        let images = state
            .pending_frames
            .pop_front()
            .into_iter()
            .flat_map(|picture| picture.images)
            .filter_map(|(_, image)| image)
            .collect();
        if writer.running.is_none() {
            writer.running = Some(PictureWriter::start(TakeOutputs {
                paths: state.outputs.clone(),
                video: state.video,
                fps: state.fps,
                settings: *video_settings,
                encoder_program: FFMPEG.into(),
            })?);
        }
        if let Some(running) = &mut writer.running {
            running.hand_over(images);
        }
        state.handed_over += 1;
    }
    Ok(())
}

/// Count the pictures the writer has finished, and end the take if it failed.
/// A take that a command ends has a sender that counts the written pictures, so
/// there each picture is written before the app goes on.
fn collect_written_pictures(
    mut state: ResMut<OfflineRecordingState>,
    writer: Res<OfflinePictureWriter>,
    limit: Option<Res<OfflineRecordLimit>>,
    mut progress: Option<ResMut<OfflineRecordingProgress>>,
    mut signal_log: Option<ResMut<SignalLog>>,
    mut commands: Commands,
) {
    if !state.active {
        return;
    }
    if let Some(progress) = &mut progress {
        progress.frame_begins(web_time::Instant::now());
    }
    let Some(running) = &writer.running else {
        return;
    };
    if limit.is_none() {
        running.wait_until_written();
    }
    for _ in state.frame_index..running.pictures_written() {
        state.frame_index += 1;
        if let Some(progress) = &mut progress {
            progress.picture_done();
        }
        if let Some(log) = &mut signal_log {
            log.picture_written();
        }
    }
    if let Some(message) = running.error() {
        fail_recording(&mut commands, message);
    }
}

/// The count of the [work signal](lunco_core_runtime::WorkSignal) when this app
/// frame began, before anything in it looked for results.
#[derive(Resource, Default)]
struct WorkSeen(u64);

fn note_the_work_signal(mut seen: ResMut<WorkSeen>) {
    seen.0 = lunco_core_runtime::work_signal().count();
}

/// The longest sleep of an app frame that waits for the scene's looks: some of
/// them need frames of the app as well.
const LONGEST_SLEEP: std::time::Duration = std::time::Duration::from_millis(100);

/// The longest sleep of an app frame that waits for the encoder, which needs
/// nothing from the app. Commands and progress lines still get their frames.
const LONGEST_SLEEP_FOR_THE_ENCODER: std::time::Duration = std::time::Duration::from_secs(1);

/// A windowless take that waits for work of another thread sleeps until some of
/// it has finished, also when that was during this app frame. A wait for work
/// that needs app frames, such as the loading of a scene, gets them at once.
fn sleep_while_work_runs(
    state: Res<OfflineRecordingState>,
    windowless: Option<Res<OfflineCaptureTarget>>,
    admission: Option<Res<lunco_core_runtime::AsyncWorkAdmission>>,
    writer: Res<OfflinePictureWriter>,
    seen: Res<WorkSeen>,
) {
    if !state.active || windowless.is_none() {
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    match state.did {
        DID_AWAIT_ENCODER => {
            let Some(writer) = &writer.running else {
                return;
            };
            let began = web_time::Instant::now();
            loop {
                let seen = lunco_core_runtime::work_signal().count();
                let left = LONGEST_SLEEP_FOR_THE_ENCODER.saturating_sub(began.elapsed());
                if writer.pictures_written() > state.frame_index
                    || writer.error().is_some()
                    || left.is_zero()
                {
                    break;
                }
                lunco_core_runtime::work_signal().wait_beyond(seen, left);
            }
        }
        DID_AWAIT_LOOKS if admission.is_some_and(|admission| admission.is_busy()) => {
            lunco_core_runtime::work_signal().wait_beyond(seen.0, LONGEST_SLEEP);
        }
        _ => {}
    }
}

/// The CLI `--record-frames <n>` one-shot contract: once the recorder has
/// captured `n` frames, stop — through the SAME `StopOfflineRecording` command
/// a scenario would send, so the two stop paths cannot diverge. This is what
/// bounds an unattended capture; without it a CLI-armed recording spools frames
/// until the process is killed.
fn stop_recording_at_limit(
    state: Res<OfflineRecordingState>,
    limit: Option<Res<OfflineRecordLimit>>,
    mut commands: Commands,
) {
    let Some(limit) = limit else { return };
    if state.active && state.frame_index >= limit.0 {
        info!(
            "[offline-record] reached the requested {} frames — stopping",
            limit.0
        );
        commands.trigger(StopOfflineRecording {});
    }
}

/// Stop a capture at the first engine-owned terminal fault. The physics/cosim
/// owners already hold their schedules; this boundary also makes the recorder's
/// result truthful and guarantees the encoder follows its normal finalization
/// path.
fn abort_recording_on_terminal_failure(
    state: Res<OfflineRecordingState>,
    pending: Option<Res<PendingShotStart>>,
    faults: Option<Res<lunco_core::RuntimeFaults>>,
    presentation_faults: Option<Res<lunco_core::PresentationFaults>>,
    diagnostics: Option<Res<lunco_core::RuntimeDiagnostics>>,
    renderer: Option<Res<lunco_render::RendererStatus>>,
    sampling: Res<lunco_render::OfflineImageSampling>,
    failure: Option<Res<OfflineRecordingFailure>>,
    mut commands: Commands,
) {
    if failure.is_some() || (!state.active && pending.is_none()) {
        return;
    }
    let runtime_failure = faults
        .and_then(|faults| faults.first.clone())
        .or_else(|| presentation_faults.and_then(|faults| faults.first.clone()))
        .map(|fault| format!("{}: {} ({})", fault.kind, fault.subject, fault.detail));
    let visual_failure = diagnostics
        .as_ref()
        .and_then(|diagnostics| {
            diagnostics.findings.iter().find(|finding| {
                finding.severity == lunco_core::DiagnosticSeverity::Error
                    && (matches!(
                        finding.producer.as_str(),
                        "shader-render"
                            | "terrain-mesh-residency"
                            | "terrain-visual-preparation"
                            | "terrain-view-projection"
                    ) || (finding.producer == "usd-camera"
                        && finding.code == "camera-contract")
                        || (state.active && finding.producer == "camera-origin"))
            })
        })
        .map(|finding| format!("{}: {}", finding.subject, finding.message));
    let reason = runtime_failure
        .or(visual_failure)
        .or_else(|| renderer.and_then(|renderer| renderer.error.clone()))
        .or_else(|| sampling.error.clone());
    let Some(reason) = reason else {
        return;
    };
    fail_recording(&mut commands, reason);
}

/// One-shot process contract (`--offscreen`): exit once the recording has
/// finished. A frame is written before `frame_index` advances, and a take ends
/// only when its outputs are closed, so "recorder inactive, nothing armed, no readback
/// in flight, at least one frame captured" IS the drained condition. The
/// `frame_index > 0` clause keeps an `--offscreen` session launched for
/// API-driven work (no `--record-offline`) from exiting the moment it boots.
fn exit_when_recording_drained(
    exit_requested: Option<Res<ExitAfterRecording>>,
    state: Res<OfflineRecordingState>,
    failure: Option<Res<OfflineRecordingFailure>>,
    pending: Option<Res<PendingShotStart>>,
    limit: Option<Res<OfflineRecordLimit>>,
    mut exit: bevy::ecs::message::MessageWriter<bevy::app::AppExit>,
    mut fired: Local<bool>,
) {
    if exit_requested.is_none() || *fired {
        return;
    }
    if pending.is_some() || state.active || !state.pending_frames.is_empty() {
        return;
    }
    if let Some(failure) = failure {
        error!(
            "[offline-record] recording drained after terminal failure ({} frames): {}",
            state.frame_index, failure.0
        );
        *fired = true;
        exit.write(bevy::app::AppExit::error());
        return;
    }
    // An idle API host has no result yet. A rejected startup take above is a
    // terminal result even when it saved zero images.
    if state.frame_index == 0 {
        return;
    }
    if let Some(limit) = limit.filter(|limit| state.frame_index < limit.0) {
        error!(
            "[offline-record] the take ended with {} of the {} pictures asked for",
            state.frame_index, limit.0
        );
        *fired = true;
        exit.write(bevy::app::AppExit::error());
        return;
    }
    info!(
        "[offline-record] recording drained ({} frames) — exiting (ExitAfterRecording)",
        state.frame_index
    );
    *fired = true;
    exit.write(bevy::app::AppExit::Success);
}

struct GetOfflineRecordingStatusProvider;
impl lunco_api::queries::ApiQueryProvider for GetOfflineRecordingStatusProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "GetOfflineRecordingStatus"
    }
    fn execute(
        &self,
        world: &World,
        _params: &lunco_api_core::ApiValue,
    ) -> lunco_api::ApiQueryResult {
        let state = world.resource::<OfflineRecordingState>();
        let ui = world.get_resource::<crate::presentation::CaptureUiPresentation>();
        let sampling = world.get_resource::<lunco_render::OfflineImageSampling>();
        let renderer = world.get_resource::<lunco_render::RendererStatus>();
        let failure = world.get_resource::<OfflineRecordingFailure>();
        let pending = world.get_resource::<PendingShotStart>();
        let progress = world.get_resource::<OfflineRecordingProgress>();
        let bus = world.get_resource::<lunco_status_core::status_bus::StatusBus>();
        let mut visual_pending_reasons: Vec<String> = bus
            .into_iter()
            .flat_map(|bus| bus.active_progress())
            .filter(|event| VISUAL_BUSY_SOURCES.contains(&event.source))
            .map(|event| format!("{}: {}", event.source, event.message))
            .collect();
        visual_pending_reasons.sort();
        let outputs: Vec<String> = state
            .outputs
            .iter()
            .map(|output| output.display().to_string())
            .collect();
        Ok(Some(lunco_api_core::api_value!({
            "active": state.active,
            "frame_index": state.frame_index,
            "outputs": outputs,
            "last_capture_sim_tick": state.last_capture_sim_tick,
            "last_capture_samples": state.last_capture_samples,
            "is_waiting_for_frame": !state.pending_frames.is_empty(),
            "frames_last_picture": progress.map(|progress| progress.frames_last_picture),
            "seconds_last_picture": progress.map(|progress| progress.seconds_last_picture),
            "pending": pending.is_some(),
            "startup_blocker": pending.and_then(|pending| pending.last_blocker.as_deref()),
            "ui_presentation_required": ui.is_some(),
            "ui_presentation_ready": ui.is_none_or(|ui| ui.ready()),
            "visual_preparation_ready": pending.is_none() && !visual_work_pending(bus),
            "visual_pending_reasons": visual_pending_reasons,
            "render_samples": sampling.map(|sampling| sampling.completed_samples),
            "render_samples_ready": sampling.map(|sampling| sampling.ready),
            "render_sampling_error": sampling.and_then(|sampling| sampling.error.clone()),
            "renderer_error": renderer.and_then(|renderer| renderer.error.clone()),
            "renderer_pending_reason": renderer.and_then(|renderer| renderer.pending_reason.clone()),
            "failure": failure.map(|failure| failure.0.clone()),
            "render_backend": renderer.map(|renderer| renderer.requested.id()),
            "samples_per_pixel": renderer.map(|renderer| renderer.samples_per_pixel),
        })))
    }
}

#[cfg(test)]
mod recording_readiness_tests {
    use super::*;

    #[test]
    fn an_armed_take_says_what_it_waits_for_at_most_once_a_minute() {
        let armed = web_time::Instant::now();
        let mut pending = PendingShotStart {
            output_dir: "take".into(),
            fps: 30,
            requested_at: armed,
            last_blocker: None,
            reported_at: None,
        };
        let mut due = |reason, second| {
            pending.wait_for(reason, armed + std::time::Duration::from_secs(second))
        };
        assert!(
            !due("meshes", 1),
            "a scene that is ready soon needs no line"
        );
        assert!(due("meshes", 6));
        assert!(!due("meshes", 7));
        assert!(!due("the camera", 60), "a new reason does not add a line");
        assert!(due("the camera", 66));
        assert_eq!(pending.last_blocker.as_deref(), Some("the camera"));
    }

    /// A recorder World with an active take and the clock state it reads.
    fn recorder(clock: lunco_time::RecordingClockState, presented_tick: u64) -> World {
        let mut world = World::new();
        world.insert_resource(OfflineRecordingState {
            active: true,
            fps: 30,
            clock_held: true,
            ..Default::default()
        });
        world.init_resource::<lunco_render::OfflineImageSampling>();
        world.insert_resource(clock);
        world.insert_resource(lunco_core_runtime::SimTick(presented_tick));
        world
    }

    fn settled(advances: u64, tick: u64) -> lunco_time::RecordingClockState {
        lunco_time::RecordingClockState {
            held: true,
            advances,
            advanced_secs: advances as f64 / 30.0,
            settled: true,
            tick,
            waits_for: None,
        }
    }

    /// Pictures of one image each, asked for in this order.
    fn asked<const N: usize>(requests: [Entity; N]) -> std::collections::VecDeque<PendingPicture> {
        requests
            .into_iter()
            .map(|request| PendingPicture::new([request]))
            .collect()
    }

    fn image_requested(world: &World) -> bool {
        pictures_in_flight(world) > 0
    }

    fn pictures_in_flight(world: &World) -> usize {
        world
            .resource::<OfflineRecordingState>()
            .pending_frames
            .len()
    }

    /// Counts the seconds granted to the recording clock.
    #[derive(Resource, Default)]
    struct Grants(Vec<f64>);

    fn count_grants(world: &mut World) {
        world.init_resource::<Grants>();
        world.add_observer(
            |grant: On<lunco_time::AdvanceRecordingClock>, mut grants: ResMut<Grants>| {
                grants.0.push(grant.event().seconds);
            },
        );
    }

    #[test]
    fn a_take_captures_only_a_settled_clock_at_the_presented_tick() {
        use bevy::ecs::system::RunSystemOnce;
        let mut unsettled = settled(0, 10);
        unsettled.settled = false;
        let mut world = recorder(unsettled, 10);
        world.run_system_once(drive_offline_clock).unwrap();
        assert!(
            !image_requested(&world),
            "an unsettled clock is not captured"
        );

        // Settled, but this World still presents an earlier tick.
        let mut world = recorder(settled(0, 10), 9);
        world.run_system_once(drive_offline_clock).unwrap();
        assert!(
            !image_requested(&world),
            "the settled tick is not presented yet"
        );

        let mut world = recorder(settled(0, 10), 10);
        world.run_system_once(drive_offline_clock).unwrap();
        assert!(image_requested(&world));
        assert_eq!(
            world
                .resource::<OfflineRecordingState>()
                .last_capture_sim_tick,
            Some(10)
        );
    }

    #[test]
    fn the_frame_that_asks_for_a_picture_grants_the_step_to_the_next() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = recorder(settled(0, 10), 10);
        world.insert_resource(OfflineCaptureTarget(Handle::default()));
        world.insert_resource(OfflineRecordLimit(100));
        count_grants(&mut world);
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert_eq!(
            pictures_in_flight(&world),
            1,
            "the first picture is of the scene as found"
        );
        assert_eq!(world.resource::<Grants>().0, vec![1.0 / 30.0]);

        // The clock has not applied the grant yet: no picture, no second grant.
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert_eq!(pictures_in_flight(&world), 1);
        assert_eq!(world.resource::<Grants>().0.len(), 1);

        // Applied and settled: the next picture, while the first is in flight.
        world.insert_resource(settled(1, 12));
        world.insert_resource(lunco_core_runtime::SimTick(12));
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert_eq!(pictures_in_flight(&world), 2);
        assert_eq!(world.resource::<Grants>().0.len(), 2);
        assert_eq!(
            world
                .resource::<OfflineRecordingState>()
                .last_capture_sim_tick,
            Some(12)
        );
    }

    #[test]
    fn a_take_keeps_no_more_pictures_in_flight_than_its_limit() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = recorder(settled(0, 10), 10);
        world.insert_resource(OfflineCaptureTarget(Handle::default()));
        world.insert_resource(OfflineRecordLimit(100));
        count_grants(&mut world);
        for picture in 0..PICTURES_IN_FLIGHT as u64 + 2 {
            world.insert_resource(settled(picture, 10 + 2 * picture));
            world.insert_resource(lunco_core_runtime::SimTick(10 + 2 * picture));
            world.run_system_once(drive_offline_clock).unwrap();
            world.flush();
        }
        assert_eq!(pictures_in_flight(&world), PICTURES_IN_FLIGHT);
        assert_eq!(
            world.resource::<Grants>().0.len(),
            PICTURES_IN_FLIGHT,
            "one grant a requested picture, none while the take waits for a read-back"
        );
    }

    #[test]
    fn a_picture_waits_for_the_signals_of_its_tick_and_a_lost_signal_ends_the_take() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = recorder(settled(0, 10), 10);
        world.insert_resource(OfflineCaptureTarget(Handle::default()));
        world.init_resource::<lunco_time::MissionClock>();
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        let signals = RecordSignals::parse("/World/A.x").unwrap();
        world.insert_resource(SignalLog::new(signals, std::path::Path::new("shots")));
        world.insert_resource(RecordSignalSample {
            tick: 9,
            values: Ok(vec![Some(1.0)]),
            refused: None,
        });
        world.run_system_once(drive_offline_clock).unwrap();
        assert!(!image_requested(&world), "the sample is of an earlier tick");

        world.insert_resource(RecordSignalSample {
            tick: 10,
            values: Err("/World/A.x: the scene has no such prim".into()),
            refused: None,
        });
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert!(!image_requested(&world));
        assert!(
            world
                .resource::<OfflineRecordingFailure>()
                .0
                .contains("/World/A.x")
        );

        world.insert_resource(RecordSignalSample {
            tick: 10,
            values: Ok(vec![Some(2.0)]),
            refused: None,
        });
        world.run_system_once(drive_offline_clock).unwrap();
        assert!(image_requested(&world));
    }

    /// A script that ends a shot counts delivered pictures and then stops the
    /// take; a stop retires what is in flight.
    #[test]
    fn a_take_that_a_command_ends_keeps_its_step_until_the_picture_is_delivered() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = recorder(settled(0, 10), 10);
        world.insert_resource(OfflineCaptureTarget(Handle::default()));
        count_grants(&mut world);
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert_eq!(pictures_in_flight(&world), 1);
        assert!(
            world.resource::<Grants>().0.is_empty(),
            "no step is granted while the picture is in flight"
        );
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert_eq!(pictures_in_flight(&world), 1);
    }

    #[test]
    fn the_last_picture_asked_for_grants_no_step_after_it() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = recorder(settled(0, 10), 10);
        world.insert_resource(OfflineCaptureTarget(Handle::default()));
        world.insert_resource(OfflineRecordLimit(1));
        count_grants(&mut world);
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert_eq!(pictures_in_flight(&world), 1);
        assert!(world.resource::<Grants>().0.is_empty());
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert_eq!(
            pictures_in_flight(&world),
            1,
            "nothing is asked for past the limit"
        );
    }

    #[test]
    fn a_window_screenshot_keeps_the_step_until_it_is_delivered() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = recorder(settled(0, 10), 10);
        count_grants(&mut world);
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert_eq!(pictures_in_flight(&world), 1);
        assert!(world.resource::<Grants>().0.is_empty());
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert!(
            world.resource::<Grants>().0.is_empty(),
            "the picture is in flight"
        );

        // Delivered: one grant, and no picture in the frame that grants.
        let mut state = world.resource_mut::<OfflineRecordingState>();
        state.pending_frames.clear();
        state.handed_over = 1;
        state.frame_index = 1;
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert_eq!(world.resource::<Grants>().0, vec![1.0 / 30.0]);
        assert_eq!(pictures_in_flight(&world), 0);
    }

    /// A 2x2 image of one shade of grey.
    fn picture(shade: u8) -> Image {
        Image::new_fill(
            Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[shade, shade, shade, 255],
            bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        )
    }

    #[test]
    fn a_picture_is_written_once_the_images_of_all_its_cameras_are_there() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let [first_a, first_b, second_a, second_b] =
            std::array::from_fn(|_| world.spawn_empty().id());
        let directory =
            std::env::temp_dir().join(format!("lunco-capture-cameras-{}", std::process::id()));
        let cameras = RecordCameras::parse("/World/CamA,/World/CamB").unwrap();
        let outputs = take_outputs(Some(&cameras), &directory);
        for output in &outputs {
            std::fs::create_dir_all(output).unwrap();
        }
        world.insert_resource(OfflineRecordingState {
            active: true,
            outputs,
            requested: 2,
            pending_frames: [
                PendingPicture::new([first_a, first_b]),
                PendingPicture::new([second_a, second_b]),
            ]
            .into(),
            ..Default::default()
        });
        world.init_resource::<OfflinePictureWriter>();
        world.init_resource::<OfflineVideoSettings>();
        world.add_observer(deliver_offline_frame);
        // The read-backs arrive in another order than they were asked for.
        for (request, shade, written) in [
            (second_b, 210, 0),
            (first_a, 100, 0),
            (second_a, 200, 0),
            (first_b, 110, 2),
        ] {
            world.trigger(ScreenshotCaptured {
                entity: request,
                image: picture(shade),
            });
            world.flush();
            world.run_system_once(collect_written_pictures).unwrap();
            assert_eq!(
                world.resource::<OfflineRecordingState>().frame_index,
                written
            );
        }
        let shade = |camera: &str, index: u32| {
            image::open(directory.join(format!("{camera}/frame_{index:06}.png")))
                .unwrap()
                .to_rgba8()
                .get_pixel(0, 0)
                .0[0]
        };
        assert_eq!((shade("CamA", 0), shade("CamB", 0)), (100, 110));
        assert_eq!((shade("CamA", 1), shade("CamB", 1)), (200, 210));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn pictures_are_written_in_the_order_they_were_asked_for() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let first = world.spawn_empty().id();
        let second = world.spawn_empty().id();
        let directory =
            std::env::temp_dir().join(format!("lunco-capture-order-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        world.insert_resource(OfflineRecordingState {
            active: true,
            outputs: vec![directory.clone()],
            requested: 2,
            pending_frames: asked([first, second]),
            ..Default::default()
        });
        world.init_resource::<OfflinePictureWriter>();
        world.init_resource::<OfflineVideoSettings>();
        world.add_observer(deliver_offline_frame);
        world.trigger(ScreenshotCaptured {
            entity: second,
            image: picture(200),
        });
        world.flush();
        let state = world.resource::<OfflineRecordingState>();
        assert_eq!(
            state.frame_index, 0,
            "the later picture waits for the earlier one"
        );
        assert_eq!(state.pending_frames.len(), 2);

        world.trigger(ScreenshotCaptured {
            entity: first,
            image: picture(100),
        });
        world.flush();
        world.run_system_once(collect_written_pictures).unwrap();
        let state = world.resource::<OfflineRecordingState>();
        assert_eq!(state.frame_index, 2);
        assert!(state.pending_frames.is_empty());
        let shade = |index: u32| {
            image::open(directory.join(format!("frame_{index:06}.png")))
                .unwrap()
                .to_rgba8()
                .get_pixel(0, 0)
                .0[0]
        };
        assert_eq!((shade(0), shade(1)), (100, 200));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn terminal_terrain_preparation_failure_aborts_capture() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.insert_resource(OfflineRecordingState {
            active: true,
            ..Default::default()
        });
        world.init_resource::<lunco_render::OfflineImageSampling>();
        world.insert_resource(lunco_core::RuntimeDiagnostics {
            findings: vec![lunco_core::RuntimeDiagnostic {
                code: "derived-bake-failed".into(),
                severity: lunco_core::DiagnosticSeverity::Error,
                producer: "terrain-visual-preparation".into(),
                subject: "terrain".into(),
                message: "derived raster failed".into(),
            }],
        });
        world
            .run_system_once(abort_recording_on_terminal_failure)
            .unwrap();
        assert!(
            world
                .resource::<OfflineRecordingFailure>()
                .0
                .contains("derived raster failed")
        );
    }

    #[test]
    fn previous_take_readback_cannot_complete_the_current_image() {
        let mut world = World::new();
        let old = world.spawn_empty().id();
        let current = world.spawn_empty().id();
        world.insert_resource(OfflineRecordingState {
            active: true,
            pending_frames: asked([current]),
            ..Default::default()
        });
        world.init_resource::<lunco_core_runtime::SimulationExecutionMode>();
        world.init_resource::<lunco_core_runtime::FramePacingDemand>();
        world.init_resource::<OfflinePictureWriter>();
        world.init_resource::<OfflineVideoSettings>();
        world.add_observer(deliver_offline_frame);
        world.trigger(ScreenshotCaptured {
            entity: old,
            image: Image::default(),
        });
        let state = world.resource::<OfflineRecordingState>();
        assert_eq!(numbered_frame(state, current), Some(0));
        assert_eq!(state.frame_index, 0);
    }

    #[test]
    fn missing_readback_source_retires_the_exact_numbered_request() {
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        let request = world.spawn(Readback::texture(Handle::default())).id();
        world.insert_resource(OfflineRecordingState {
            active: true,
            pending_frames: asked([request]),
            ..Default::default()
        });
        world.init_resource::<OfflinePictureWriter>();
        world.init_resource::<OfflineVideoSettings>();
        world.add_observer(forward_texture_readback);
        world.trigger(ReadbackComplete {
            entity: request,
            data: Vec::new(),
        });
        world.flush();
        assert!(world.get_entity(request).is_err());
        assert!(
            world
                .resource::<OfflineRecordingFailure>()
                .0
                .contains("source disappeared")
        );
    }

    #[test]
    fn a_measurement_whose_readback_fails_reports_the_failure() {
        #[derive(Resource, Default)]
        struct Reported(Vec<String>);
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        world.init_resource::<OfflineRecordingState>();
        world.init_resource::<Reported>();
        world.add_observer(
            |event: On<lunco_telemetry_core::TelemetryEvent>, mut reported: ResMut<Reported>| {
                reported.0.push(event.name.clone());
            },
        );
        world.init_resource::<OfflinePictureWriter>();
        world.init_resource::<OfflineVideoSettings>();
        world.add_observer(forward_texture_readback);
        let request = world
            .spawn((
                Readback::texture(Handle::default()),
                PendingCapture {
                    correlation_id: None,
                    completion_correlation_id: None,
                    save_path: None,
                    region: None,
                    evidence: None,
                    measure: Some(MeasureRequest {
                        request: "shown".into(),
                        threshold: 0.5,
                    }),
                },
            ))
            .id();
        world.trigger(ReadbackComplete {
            entity: request,
            data: Vec::new(),
        });
        world.flush();
        assert_eq!(world.resource::<Reported>().0, ["viewport.image.failed"]);
        assert!(world.get_entity(request).is_err());
    }

    #[test]
    fn a_failed_mapping_fails_the_take_that_numbered_the_frame() {
        use bevy::render::render_resource::BufferAsyncError;
        for window in [false, true] {
            let mut world = World::new();
            let earlier = world.spawn_empty().id();
            let request = if window {
                world.spawn(Screenshot::primary_window()).id()
            } else {
                world.spawn(Readback::texture(Handle::default())).id()
            };
            let unrelated = world.spawn(Readback::texture(Handle::default())).id();
            world.insert_resource(OfflineRecordingState {
                active: true,
                frame_index: 4,
                handed_over: 4,
                pending_frames: asked([earlier, request]),
                ..Default::default()
            });
            world.add_observer(fail_texture_readback);
            world.add_observer(fail_window_screenshot);

            // Another consumer's readback is not the recorder's to fail.
            world.trigger(ReadbackFailed {
                entity: unrelated,
                error: BufferAsyncError,
            });
            world.flush();
            assert!(world.get_entity(unrelated).is_ok());
            assert!(!world.contains_resource::<OfflineRecordingFailure>());

            if window {
                world.trigger(ScreenshotFailed {
                    entity: request,
                    error: BufferAsyncError,
                });
            } else {
                world.trigger(ReadbackFailed {
                    entity: request,
                    error: BufferAsyncError,
                });
            }
            world.flush();
            assert!(world.get_entity(request).is_err());
            let failure = &world.resource::<OfflineRecordingFailure>().0;
            assert!(
                failure.contains("numbered frame 5 could not be read back"),
                "{failure}"
            );
        }
    }

    #[test]
    fn a_failed_mapping_fails_its_capture_and_a_mapped_one_still_delivers() {
        use bevy::render::render_resource::BufferAsyncError;
        #[derive(Resource, Default)]
        struct Reported(Vec<String>);
        #[derive(Resource, Default)]
        struct Delivered(Vec<Entity>);
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        world.init_resource::<OfflineRecordingState>();
        world.init_resource::<Reported>();
        world.init_resource::<Delivered>();
        world.add_observer(
            |event: On<lunco_telemetry_core::TelemetryEvent>, mut reported: ResMut<Reported>| {
                use lunco_telemetry_core::TelemetryValue;
                let TelemetryValue::Map(data) = &event.data else {
                    return;
                };
                let Some(TelemetryValue::String(request)) = data.get("request") else {
                    return;
                };
                reported.0.push(format!("{request}: {}", event.name));
            },
        );
        world.add_observer(
            |event: On<ScreenshotCaptured>, mut delivered: ResMut<Delivered>| {
                delivered.0.push(event.entity);
            },
        );
        world.init_resource::<OfflinePictureWriter>();
        world.init_resource::<OfflineVideoSettings>();
        world.add_observer(forward_texture_readback);
        world.add_observer(fail_texture_readback);
        world.add_observer(fail_window_screenshot);
        world.add_observer(deliver_screenshot);
        let target = world.resource_mut::<Assets<Image>>().add(Image::new_fill(
            Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[255, 255, 255, 255],
            bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        ));
        let measure = |request: &str| PendingCapture {
            correlation_id: None,
            completion_correlation_id: None,
            save_path: None,
            region: None,
            evidence: None,
            measure: Some(MeasureRequest {
                request: request.into(),
                threshold: 0.5,
            }),
        };
        let lost = world
            .spawn((Readback::texture(target.clone()), measure("lost")))
            .id();
        let lost_window = world
            .spawn((Screenshot::primary_window(), measure("lost window")))
            .id();
        let shown = world
            .spawn((Readback::texture(target), measure("shown")))
            .id();

        world.trigger(ReadbackFailed {
            entity: lost,
            error: BufferAsyncError,
        });
        world.flush();
        world.trigger(ScreenshotFailed {
            entity: lost_window,
            error: BufferAsyncError,
        });
        world.flush();
        // Two rows of two RGBA pixels, each row padded to the copy alignment.
        let row = RenderDevice::align_copy_bytes_per_row(2 * 4);
        world.trigger(ReadbackComplete {
            entity: shown,
            data: vec![255; 2 * row],
        });
        world.flush();

        assert_eq!(
            world.resource::<Reported>().0,
            [
                "lost: viewport.image.failed",
                "lost window: viewport.image.failed",
                "shown: viewport.image.measured",
            ]
        );
        assert_eq!(
            world.resource::<Delivered>().0,
            [shown],
            "a failed mapping delivers no image"
        );
        assert!(world.get_entity(lost).is_err());
        assert!(world.get_entity(lost_window).is_err());
    }

    #[test]
    fn a_stopped_renderer_fails_the_captures_that_wait_for_it() {
        use bevy::ecs::system::RunSystemOnce;
        #[derive(Resource, Default)]
        struct Reported(Vec<String>);
        let mut world = World::new();
        world.init_resource::<Reported>();
        world.init_resource::<lunco_core::RuntimeDiagnostics>();
        world.add_observer(
            |event: On<lunco_telemetry_core::TelemetryEvent>, mut reported: ResMut<Reported>| {
                reported.0.push(event.name.clone());
            },
        );
        world.add_observer(cancel_pending_capture);
        let capture = || PendingCapture {
            correlation_id: None,
            completion_correlation_id: None,
            save_path: None,
            region: None,
            evidence: None,
            measure: Some(MeasureRequest {
                request: "shown".into(),
                threshold: 0.5,
            }),
        };
        let texture = world
            .spawn((Readback::texture(Handle::default()), capture()))
            .id();
        let submitted = world
            .spawn((Screenshot::primary_window(), Capturing, capture()))
            .id();

        world
            .run_system_once(fail_captures_of_a_stopped_renderer)
            .unwrap();
        assert!(world.resource::<Reported>().0.is_empty());
        assert!(world.get::<PendingCapture>(texture).is_some());

        world
            .resource_mut::<lunco_core::RuntimeDiagnostics>()
            .findings
            .push(lunco_core::RuntimeDiagnostic {
                code: "presentation-stopped".into(),
                severity: lunco_core::DiagnosticSeverity::Error,
                producer: lunco_render::RENDER_RECOVERY_DIAGNOSTIC_PRODUCER.into(),
                subject: "renderer".into(),
                message: "the GPU device was lost".into(),
            });
        // The second run finds nothing left to fail.
        for _ in 0..2 {
            world
                .run_system_once(fail_captures_of_a_stopped_renderer)
                .unwrap();
            assert_eq!(
                world.resource::<Reported>().0,
                ["viewport.image.failed", "viewport.image.failed"]
            );
        }
        assert!(world.get_entity(texture).is_err());
        // Bevy still owns a submitted window screenshot; only the request ends.
        assert!(world.get_entity(submitted).is_ok());
        assert!(world.get::<PendingCapture>(submitted).is_none());
    }

    #[test]
    fn the_start_line_names_the_lens_effects_of_the_take() {
        assert_eq!(lens_effects(None), "none");
        let open = lunco_render::CameraLens {
            f_stop: 2.8,
            focal_length: 0.035,
            sensor_height: 0.024,
            focus_distance: 72.0,
        };
        assert_eq!(
            lens_effects(Some(&open)),
            "depth of field (f/2.8, focus at 72.00 m)"
        );
        let unfocused = lunco_render::CameraLens {
            focus_distance: 0.0,
            ..open
        };
        assert_eq!(
            lens_effects(Some(&unfocused)),
            "none",
            "a lens without a solved focus is a pinhole"
        );
    }

    #[test]
    fn unrelated_gpu_readback_does_not_belong_to_capture() {
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        world.init_resource::<OfflineRecordingState>();
        let request = world.spawn(Readback::texture(Handle::default())).id();
        world.init_resource::<OfflinePictureWriter>();
        world.init_resource::<OfflineVideoSettings>();
        world.add_observer(forward_texture_readback);
        world.trigger(ReadbackComplete {
            entity: request,
            data: Vec::new(),
        });
        world.flush();
        assert!(world.get_entity(request).is_ok());
        assert!(!world.contains_resource::<OfflineRecordingFailure>());
    }

    #[test]
    fn stop_preserves_submitted_window_screenshot_until_its_owner_completes() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let submitted = world.spawn((Screenshot::primary_window(), Capturing)).id();
        let unsubmitted = world.spawn(Screenshot::primary_window()).id();
        let texture = world.spawn(Readback::texture(Handle::default())).id();
        world
            .run_system_once(move |mut commands: Commands| {
                retire_request(&mut commands, submitted);
                retire_request(&mut commands, unsubmitted);
                retire_request(&mut commands, texture);
            })
            .unwrap();
        assert!(world.get_entity(unsubmitted).is_err());
        assert!(world.get_entity(texture).is_err());
        // Bevy's completion uses a strict component insert before delivering
        // the event. The submitted entity must remain valid at that boundary.
        world
            .entity_mut(submitted)
            .insert(bevy::render::view::screenshot::Captured);
    }

    #[test]
    fn final_terrain_shading_and_geometry_both_hold_recording() {
        use lunco_status_core::status_bus::{
            RUNTIME_UI_SOURCE, StatusBus, TERRAIN_DERIVED_SOURCE, TERRAIN_SOURCE,
        };

        let mut bus = StatusBus::default();
        assert!(!visual_work_pending(Some(&bus)));

        bus.set_progress(TERRAIN_DERIVED_SOURCE, "terrain shading", 0, 0);
        assert!(visual_work_pending(Some(&bus)));

        bus.set_progress(TERRAIN_SOURCE, "terrain tiles", 0, 0);
        assert!(visual_work_pending(Some(&bus)));
        bus.remove_progress(TERRAIN_SOURCE);
        assert!(visual_work_pending(Some(&bus)));
        bus.remove_progress(TERRAIN_DERIVED_SOURCE);
        assert!(!visual_work_pending(Some(&bus)));
        bus.set_progress(RUNTIME_UI_SOURCE, "recorded HUD extraction", 0, 0);
        assert!(visual_work_pending(Some(&bus)));
    }

    /// A take in a World that runs the progress system once per app frame.
    fn progress_world() -> World {
        let mut world = World::new();
        world.insert_resource(OfflineRecordingState {
            active: true,
            fps: 30,
            ..Default::default()
        });
        world.init_resource::<OfflineRecordingProgress>();
        world
    }

    #[test]
    fn a_pass_costs_the_sum_of_its_frames() {
        use bevy::diagnostic::{
            Diagnostic, DiagnosticMeasurement, DiagnosticPath, DiagnosticsStore,
        };
        let began = web_time::Instant::now();
        let at = |frame: u64| began + std::time::Duration::from_millis(frame);
        let mut store = DiagnosticsStore::default();
        for name in ["render/filter/elapsed_gpu", "fps"] {
            store.add(Diagnostic::new(DiagnosticPath::new(name)));
        }
        let mut costs = PassCosts::default();
        for frame in 1..=200 {
            for name in ["render/filter/elapsed_gpu", "fps"] {
                if frame % 50 == 0 {
                    let measured = DiagnosticMeasurement {
                        time: at(frame),
                        value: 30.0,
                    };
                    store
                        .get_mut(&DiagnosticPath::new(name))
                        .unwrap()
                        .add_measurement(measured);
                }
            }
            costs.read(&store, at(frame));
        }
        assert_eq!(
            costs.per_frame("/elapsed_gpu", 200),
            [("filter".to_owned(), 0.6)]
        );
        assert!(costs.per_frame("/elapsed_cpu", 200).is_empty());
        costs.total_ms.clear();
        costs.read(&store, at(201));
        assert!(costs.total_ms.is_empty());
    }

    #[test]
    fn progress_counts_the_app_frames_spent_on_each_picture() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = progress_world();
        for _ in 0..4 {
            world.run_system_once(report_recording_progress).unwrap();
        }
        world
            .resource_mut::<OfflineRecordingProgress>()
            .picture_done();
        for _ in 0..2 {
            world.run_system_once(report_recording_progress).unwrap();
        }
        world
            .resource_mut::<OfflineRecordingProgress>()
            .picture_done();
        let progress = world.resource::<OfflineRecordingProgress>();
        assert_eq!(progress.frames_last_picture, 2);
        assert_eq!(progress.frames_total, 6);
        let summary = progress.summary(2).expect("two pictures were written");
        assert!(summary.contains("2 pictures") && summary.contains("3.0 app frames a picture"));
        assert!(
            progress.summary(0).is_none(),
            "a take without pictures has no mean"
        );

        // The next take starts its counts again.
        world.resource_mut::<OfflineRecordingState>().active = false;
        world.run_system_once(report_recording_progress).unwrap();
        assert_eq!(world.resource::<OfflineRecordingProgress>().frames_total, 0);
    }

    #[test]
    fn shaders_see_the_time_of_the_picture() {
        let step = std::time::Duration::from_millis(16);
        for started_after in [3, 4000] {
            let mut time = Time::default();
            time.advance_by(std::time::Duration::from_secs(started_after));
            time.advance_by(step);
            let picture = time_at(12.5, &time);
            assert_eq!(picture.elapsed_secs_wrapped(), 12.5);
            assert_eq!(picture.delta(), step);
            assert_eq!(time_at(-1.0, &time).elapsed_secs_wrapped(), 3599.0);
        }
    }

    #[test]
    fn the_shares_of_a_take_add_up_with_a_picture_in_flight() {
        let mut progress = OfflineRecordingProgress::default();
        let mut now = web_time::Instant::now();
        let began = now;
        let mut spend = |milliseconds| {
            now += std::time::Duration::from_millis(milliseconds);
            now
        };
        // Each frame asks for a picture while the one before it is drawn; the
        // third waits for the scene's looks, the fourth for the encoder.
        for (between, app, did) in [
            (0, 10, DID_DRAW),
            (40, 10, DID_DRAW),
            (40, 5, DID_AWAIT_LOOKS),
            (1, 30, DID_AWAIT_ENCODER),
            (1, 7, 3),
        ] {
            progress.frame_begins(spend(between));
            progress.frame_ends(did, spend(app));
        }
        let ms: Vec<u64> = progress
            .shares
            .iter()
            .map(|seconds| (seconds * 1000.0).round() as u64)
            .collect();
        assert_eq!(ms, [20, 82, 7, 5, 0, 30]);
        assert_eq!(
            u128::from(ms.iter().sum::<u64>()),
            now.duration_since(began).as_millis(),
            "every moment of the take counts once"
        );
    }

    #[test]
    fn a_look_that_never_finishes_ends_the_take_with_its_name() {
        let mut progress = OfflineRecordingProgress::default();
        let look = |tiles| Some(format!("terrain: Streaming terrain tiles {tiles}/9"));
        let began = web_time::Instant::now();
        let after = |seconds| began + std::time::Duration::from_secs(seconds);
        let limit = STUCK_LOOK.as_secs();
        assert_eq!(progress.is_stuck(look(1), began), None);
        assert_eq!(progress.is_stuck(look(1), after(limit)), None);
        // It moved on, so its time starts again.
        assert_eq!(progress.is_stuck(look(2), after(limit + 1)), None);
        assert_eq!(progress.is_stuck(look(2), after(2 * limit)), None);
        assert_eq!(progress.is_stuck(look(2), after(2 * limit + 2)), look(2));
        assert_eq!(progress.is_stuck(None, after(2 * limit + 3)), None);
        assert_eq!(progress.is_stuck(look(2), after(3 * limit + 3)), None);
    }

    #[test]
    fn views_settle_only_at_the_pose_of_a_picture() {
        use bevy::ecs::system::RunSystemOnce;
        // This World follows the clock of another: it knows what it received.
        let mut world = recorder(settled(1, 10), 10);
        world.insert_resource(lunco_core::LocalCommandRoute {
            forward: |_, _, _| {},
        });
        world.resource_mut::<OfflineRecordingState>().clock_grants = 1;
        assert!(world.run_system_once(the_clock_has_arrived).unwrap());
        world.resource_mut::<OfflineRecordingState>().clock_grants = 2;
        assert!(!world.run_system_once(the_clock_has_arrived).unwrap());
        let mut stepping = settled(2, 10);
        stepping.settled = false;
        world.insert_resource(stepping);
        assert!(!world.run_system_once(the_clock_has_arrived).unwrap());
    }

    #[test]
    fn a_take_waits_for_a_slow_encoder_without_asking_for_more_pictures() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = recorder(settled(0, 10), 10);
        world.insert_resource(OfflineCaptureTarget(Handle::default()));
        world.insert_resource(OfflineRecordLimit(100));
        world.resource_mut::<OfflineRecordingState>().handed_over = PICTURES_UNWRITTEN;
        world.run_system_once(drive_offline_clock).unwrap();
        world.flush();
        assert!(!image_requested(&world));
        let state = world.resource::<OfflineRecordingState>();
        assert_eq!(state.did, DID_AWAIT_ENCODER);

        world.resource_mut::<OfflineRecordingState>().frame_index = 1;
        world.run_system_once(drive_offline_clock).unwrap();
        assert!(image_requested(&world));
    }

    #[test]
    fn work_that_ended_during_the_frame_is_not_slept_over() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = recorder(settled(0, 10), 10);
        world.insert_resource(OfflineCaptureTarget(Handle::default()));
        world.init_resource::<OfflinePictureWriter>();
        world.resource_mut::<OfflineRecordingState>().did = DID_AWAIT_LOOKS;
        let admission = lunco_core_runtime::AsyncWorkAdmission::default();
        let key = lunco_core_runtime::AsyncWorkKey::new(
            lunco_core_runtime::AsyncWorkKind::VisualizationPreparation,
            0,
            1,
            1,
            0,
        );
        // Work that goes on, so only the signal can end the sleep early.
        let _running = admission
            .admit_external(lunco_core_runtime::AsyncWorkPriority::Background, key)
            .unwrap();
        assert!(admission.is_busy());
        world.insert_resource(admission);
        world.insert_resource(WorkSeen(lunco_core_runtime::work_signal().count()));
        lunco_core_runtime::work_signal().raise();
        let began = web_time::Instant::now();
        world.run_system_once(sleep_while_work_runs).unwrap();
        assert!(began.elapsed() < LONGEST_SLEEP / 2);
    }

    fn exit_after(pictures: u64, asked: u64) -> bevy::app::AppExit {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.insert_resource(OfflineRecordingState {
            frame_index: pictures,
            ..Default::default()
        });
        world.insert_resource(ExitAfterRecording);
        world.insert_resource(OfflineRecordLimit(asked));
        world.init_resource::<bevy::ecs::message::Messages<bevy::app::AppExit>>();
        world.run_system_once(exit_when_recording_drained).unwrap();
        world
            .resource_mut::<bevy::ecs::message::Messages<bevy::app::AppExit>>()
            .drain()
            .next()
            .expect("a drained take ends the process")
    }

    #[test]
    fn a_take_with_fewer_pictures_than_asked_ends_with_an_error() {
        assert_eq!(exit_after(3, 3), bevy::app::AppExit::Success);
        assert_eq!(exit_after(2, 3), bevy::app::AppExit::error());
    }

    #[test]
    fn a_take_holds_the_card_from_arming_until_it_ends() {
        use bevy::ecs::system::RunSystemOnce;
        let mut main = World::new();
        main.init_resource::<OfflineRecordingState>();
        let mut render = World::new();
        render.init_resource::<RecordingHoldsTheCard>();
        render.init_resource::<bevy::render::MainWorld>();
        let mut holds = |main: World| {
            **render.resource_mut::<bevy::render::MainWorld>() = main;
            render.run_system_once(extract_recording_pace).unwrap();
            let main = std::mem::take(&mut **render.resource_mut::<bevy::render::MainWorld>());
            (render.resource::<RecordingHoldsTheCard>().holds, main)
        };
        let (idle, mut main) = holds(main);
        assert!(!idle, "nothing is recorded yet");
        main.insert_resource(PendingShotStart {
            output_dir: "take".into(),
            fps: 30,
            requested_at: web_time::Instant::now(),
            last_blocker: None,
            reported_at: None,
        });
        let (armed, mut main) = holds(main);
        assert!(
            armed,
            "an armed take waits for the card while the scene loads"
        );
        main.remove_resource::<PendingShotStart>();
        main.resource_mut::<OfflineRecordingState>().active = true;
        let (active, mut main) = holds(main);
        assert!(active);
        main.resource_mut::<OfflineRecordingState>().active = false;
        assert!(
            !holds(main).0,
            "a finished take lets frames run freely again"
        );
    }

    #[test]
    fn a_take_draws_the_capture_image_only_for_a_picture() {
        use bevy::camera::{Camera, RenderTarget};
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let mut images = Assets::<Image>::default();
        let image = images.add(Image::default());
        let other_image = images.add(Image::default());
        world.insert_resource(OfflineCaptureTarget(image.clone()));
        world.init_resource::<OfflineRecordingState>();
        world.init_resource::<CaptureViewAdmission>();
        let capture = world
            .spawn((Camera::default(), RenderTarget::Image(image.into())))
            .id();
        let other = world
            .spawn((Camera::default(), RenderTarget::Image(other_image.into())))
            .id();
        let mut cameras = world.query();
        // What the renderer is handed, and what the main World has afterwards.
        let mut frame = |world: &mut World| {
            world.run_system_once(admit_capture_views).unwrap();
            let mut extracted = false;
            extract_admitted_views(world, &mut cameras, |world| {
                extracted = world.get::<Camera>(capture).unwrap().is_active;
                assert!(
                    world.get::<Camera>(other).unwrap().is_active,
                    "other images keep drawing"
                );
            });
            let camera = world.entity(capture).get_ref::<Camera>().unwrap();
            assert!(
                !camera.is_changed() || camera.is_added(),
                "the camera is not marked as changed"
            );
            (extracted, camera.is_active)
        };

        assert_eq!(
            frame(&mut world),
            (true, true),
            "no take: every frame is drawn"
        );
        world.clear_trackers();

        world.resource_mut::<OfflineRecordingState>().active = true;
        assert_eq!(
            frame(&mut world),
            (false, true),
            "the simulation steps: nothing is drawn"
        );

        world.resource_mut::<OfflineRecordingState>().requested = 1;
        assert_eq!(
            frame(&mut world),
            (true, true),
            "the frame that asks for a picture draws it"
        );
        assert_eq!(
            frame(&mut world),
            (false, true),
            "the readback returns: nothing is drawn"
        );

        world.resource_mut::<OfflineRecordingState>().requested = 2;
        assert_eq!(
            frame(&mut world),
            (true, true),
            "the next picture is drawn in its own frame"
        );
        assert_eq!(frame(&mut world), (false, true));

        world.resource_mut::<OfflineRecordingState>().active = false;
        assert_eq!(frame(&mut world), (true, true), "the take ended");
    }
}
