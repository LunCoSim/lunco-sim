//! Windowed LunCoSim application composition.
//!
//! This module owns the GPU-backed application boundary: command-line render
//! choices, Bevy's window/render plugins, offscreen capture, and presentation
//! composition. The headless runtime remains in `lunco-luncosim-runtime`.

use bevy::asset::{AssetMetaCheck, AssetPlugin};
use bevy::prelude::*;
use lunco_luncosim_core::AppExit;
#[cfg(not(target_family = "wasm"))]
use lunco_luncosim_runtime::{LunCoSimRuntimePlugin, SimulationPresentation};
#[cfg(not(target_family = "wasm"))]
use lunco_luncosim_simulation::LunCoSimSimulationPlugin;

/// The luncosim's process-start render choice. The binary selects it while
/// `lunco-render-bevy` owns how the policy is rendered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LunCoSimRenderProfile {
    #[default]
    Standard,
    Fast,
}

/// Minimum AsyncCompute threads for the interactive window. Bevy compiles
/// render pipelines on this pool, and the first frame's upscaling pass waits
/// for its blit pipeline behind every pipeline queued for that frame. Bevy's
/// 25% share rounds to one thread on a 4-core machine, so a cold first start
/// (empty GPU shader cache) serialized those compiles and froze the window.
const ASYNC_COMPUTE_MIN_THREADS: usize = 2;

/// Minimum Compute threads, Bevy's own split on a 4-core machine. Compute
/// receives the threads left after IO and AsyncCompute, so raising the async
/// minimum alone would take a thread from parallel ECS systems; this keeps it,
/// oversubscribing small machines only while async work is running.
const COMPUTE_MIN_THREADS: usize = 2;

fn parse_render_profile(args: &[String]) -> Result<LunCoSimRenderProfile, String> {
    let mut profile = LunCoSimRenderProfile::Standard;
    let mut index = 0;
    while index < args.len() {
        let value = if args[index] == "--render-profile" {
            index += 1;
            args.get(index)
                .map(String::as_str)
                .ok_or_else(|| "`--render-profile` needs one of: standard, fast".to_string())?
        } else if let Some(value) = args[index].strip_prefix("--render-profile=") {
            value
        } else {
            index += 1;
            continue;
        };
        profile = match value {
            "standard" => LunCoSimRenderProfile::Standard,
            "fast" => LunCoSimRenderProfile::Fast,
            _ => {
                return Err(format!(
                    "invalid render profile `{value}`; expected `standard` or `fast`"
                ));
            }
        };
        index += 1;
    }
    Ok(profile)
}

/// Parse the explicit Graphics quality override used by GPU-backed runs.
///
/// The persisted Graphics section remains the default when this flag is absent.
/// A command-line override is useful for render tests and recordings because it
/// makes their visual budget part of the invocation instead of depending on the
/// developer's settings file.
fn parse_render_quality(args: &[String]) -> Result<Option<lunco_render::RenderingQuality>, String> {
    let mut quality = None;
    let mut index = 0;
    while index < args.len() {
        let value = if args[index] == "--render-quality" {
            index += 1;
            args.get(index)
                .map(String::as_str)
                .ok_or_else(|| "`--render-quality` needs low, balanced, or high".to_string())?
        } else if let Some(value) = args[index].strip_prefix("--render-quality=") {
            value
        } else {
            index += 1;
            continue;
        };
        quality = Some(match value {
            "low" => lunco_render::RenderingQuality::Low,
            "balanced" => lunco_render::RenderingQuality::Balanced,
            "high" => lunco_render::RenderingQuality::High,
            _ => {
                return Err(format!(
                    "invalid render quality `{value}`; expected `low`, `balanced`, or `high`"
                ));
            }
        });
        index += 1;
    }
    Ok(quality)
}

fn parse_record_preset(
    args: &[String],
) -> Result<lunco_capture::screenshot::OfflineVideoPreset, String> {
    let mut preset = lunco_capture::screenshot::OfflineVideoPreset::default();
    let mut index = 0;
    while index < args.len() {
        let value = if args[index] == "--record-preset" {
            index += 1;
            args.get(index).map(String::as_str).ok_or_else(|| {
                "`--record-preset` needs ultrafast, veryfast, or medium".to_string()
            })?
        } else if let Some(value) = args[index].strip_prefix("--record-preset=") {
            value
        } else {
            index += 1;
            continue;
        };
        preset = lunco_capture::screenshot::OfflineVideoPreset::parse(value)?;
        index += 1;
    }
    Ok(preset)
}

fn parse_record_encoder(
    args: &[String],
) -> Result<lunco_capture::screenshot::OfflineVideoEncoder, String> {
    let mut encoder = lunco_capture::screenshot::OfflineVideoEncoder::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = if arg == "--record-encoder" {
            args.next()
                .ok_or_else(|| "`--record-encoder` needs x264 or card".to_string())?
        } else if let Some(value) = arg.strip_prefix("--record-encoder=") {
            value
        } else {
            continue;
        };
        encoder = lunco_capture::screenshot::OfflineVideoEncoder::parse(value)?;
    }
    Ok(encoder)
}

fn parse_record_bitrate(args: &[String]) -> Result<Option<u32>, String> {
    let mut bitrate = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = if arg == "--record-bitrate" {
            args.next()
                .ok_or_else(|| "`--record-bitrate` needs a number of kbit/s".to_string())?
        } else if let Some(value) = arg.strip_prefix("--record-bitrate=") {
            value
        } else {
            continue;
        };
        bitrate = Some(
            value
                .parse::<u32>()
                .ok()
                .filter(|kbit_s| (100..=200_000).contains(kbit_s))
                .ok_or_else(|| {
                    format!("invalid record bitrate `{value}`; expected 100 to 200000 kbit/s")
                })?,
        );
    }
    Ok(bitrate)
}

fn parse_recording_args(
    args: &[String],
) -> Result<
    (
        Option<lunco_capture::screenshot::OfflineRecordingRequest>,
        Option<lunco_capture::screenshot::OfflineRecordLimit>,
    ),
    String,
> {
    let mut output_dir = None;
    let mut fps = None;
    let mut frame_limit = None;
    let mut times = None;
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--record-offline" {
            index += 1;
            let value = args
                .get(index)
                .ok_or_else(|| "`--record-offline` needs a directory or video path".to_string())?;
            if value.starts_with('-') {
                return Err(
                    "`--record-offline` needs a directory or video path, not another flag"
                        .to_string(),
                );
            }
            if output_dir.replace(value.into()).is_some() {
                return Err("`--record-offline` may only be specified once".to_string());
            }
        } else if let Some(value) = args[index].strip_prefix("--record-offline=") {
            if value.is_empty() {
                return Err("`--record-offline` needs a directory or video path".to_string());
            }
            if output_dir.replace(value.into()).is_some() {
                return Err("`--record-offline` may only be specified once".to_string());
            }
        } else if args[index] == "--record-fps" {
            index += 1;
            let value = args
                .get(index)
                .ok_or_else(|| "`--record-fps` needs a positive integer".to_string())?;
            fps = Some(parse_positive_record_number("--record-fps", value)?);
        } else if let Some(value) = args[index].strip_prefix("--record-fps=") {
            fps = Some(parse_positive_record_number("--record-fps", value)?);
        } else if args[index] == "--record-frames" {
            index += 1;
            let value = args
                .get(index)
                .ok_or_else(|| "`--record-frames` needs a positive integer".to_string())?;
            frame_limit = Some(parse_positive_record_number("--record-frames", value)? as u64);
        } else if let Some(value) = args[index].strip_prefix("--record-frames=") {
            frame_limit = Some(parse_positive_record_number("--record-frames", value)? as u64);
        } else if args[index] == "--record-at" {
            index += 1;
            let value = args.get(index).ok_or_else(|| {
                "`--record-at` needs a list of times, such as 0,30,72.5".to_string()
            })?;
            times = Some(parse_record_times(value)?);
        } else if let Some(value) = args[index].strip_prefix("--record-at=") {
            times = Some(parse_record_times(value)?);
        }
        index += 1;
    }
    if times.is_some() && frame_limit.is_some() {
        return Err(
            "`--record-at` takes one picture for each time; do not give `--record-frames` with it"
                .to_string(),
        );
    }

    if output_dir.is_none() && (fps.is_some() || frame_limit.is_some() || times.is_some()) {
        return Err(
            "`--record-fps`, `--record-frames` and `--record-at` require `--record-offline`"
                .to_string(),
        );
    }

    let request = output_dir.map(
        |output_dir| lunco_capture::screenshot::OfflineRecordingRequest {
            output_dir,
            fps: fps.unwrap_or(60),
            times: times.unwrap_or_default(),
        },
    );
    Ok((
        request,
        frame_limit.map(lunco_capture::screenshot::OfflineRecordLimit),
    ))
}

/// `--record-signals <prim.port,...>`: the ports a take writes beside its film.
fn parse_record_signals(
    args: &[String],
) -> Result<Option<lunco_capture::signals::RecordSignals>, String> {
    let mut signals = None;
    let mut index = 0;
    while index < args.len() {
        let value = if args[index] == "--record-signals" {
            index += 1;
            Some(args.get(index).map(String::as_str).unwrap_or_default())
        } else {
            args[index].strip_prefix("--record-signals=")
        };
        if let Some(value) = value {
            let parsed = lunco_capture::signals::RecordSignals::parse(value)
                .map_err(|error| format!("`--record-signals`: {error}"))?;
            if signals.replace(parsed).is_some() {
                return Err("`--record-signals` may only be specified once".to_string());
            }
        }
        index += 1;
    }
    Ok(signals)
}

/// `--record-cameras <prim,prim,...>`: the cameras a take records side by side.
/// The first is the camera of the run, so `--camera` has no place beside it.
fn parse_record_cameras(
    args: &[String],
) -> Result<Option<lunco_capture::record_cameras::RecordCameras>, String> {
    let mut cameras = None;
    let mut index = 0;
    while index < args.len() {
        let value = if args[index] == "--record-cameras" {
            index += 1;
            Some(args.get(index).map(String::as_str).unwrap_or_default())
        } else {
            args[index].strip_prefix("--record-cameras=")
        };
        if let Some(value) = value {
            let parsed = lunco_capture::record_cameras::RecordCameras::parse(value)
                .map_err(|error| format!("`--record-cameras`: {error}"))?;
            if cameras.replace(parsed).is_some() {
                return Err("`--record-cameras` may only be specified once".to_string());
            }
        }
        index += 1;
    }
    Ok(cameras)
}

/// `--camera <name>`: the camera this run shows and records, by its full USD
/// prim path or its leaf name.
fn parse_launch_camera(args: &[String]) -> Result<Option<String>, String> {
    let mut camera = None;
    let mut index = 0;
    while index < args.len() {
        let value = if args[index] == "--camera" {
            index += 1;
            Some(args.get(index).map(String::as_str).unwrap_or_default())
        } else {
            args[index].strip_prefix("--camera=")
        };
        if let Some(value) = value {
            let value = value.trim();
            if value.is_empty() || value.starts_with("--") {
                return Err(
                    "`--camera` needs a camera's prim path or name, such as /World/Rig/Track or Track"
                        .to_string(),
                );
            }
            if camera.replace(value.to_string()).is_some() {
                return Err("`--camera` may only be specified once".to_string());
            }
        }
        index += 1;
    }
    Ok(camera)
}

/// A camera asked for at launch that the scene does not have ends the run:
/// a take from another camera than the asked one is a wrong take.
fn end_run_without_launch_camera(
    launch: Option<Res<lunco_usd_bevy_camera::camera_switch::LaunchCamera>>,
    mut exit: MessageWriter<AppExit>,
) {
    let Some(launch) = launch else {
        return;
    };
    if !launch.is_changed() {
        return;
    }
    if let Some(error) = launch.error() {
        eprintln!("luncosim: camera {}: {error}", launch.name());
        error!("[camera] camera {}: {error}", launch.name());
        exit.write(AppExit::error());
    }
}

fn install_launch_camera(camera: Option<String>, app: &mut App) {
    if let Some(camera) = camera {
        info!("[camera] camera {camera}: selected when the scene's cameras are known");
        app.insert_resource(lunco_usd_bevy_camera::camera_switch::LaunchCamera::new(
            camera,
        ))
        .add_systems(Last, end_run_without_launch_camera);
    }
}

fn parse_record_times(list: &str) -> Result<Vec<f64>, String> {
    lunco_capture::screenshot::OfflineRecordTimes::parse(list)
        .map(|times| times.0)
        .map_err(|error| format!("`--record-at`: {error}"))
}

fn parse_positive_record_number(flag: &str, value: &str) -> Result<u32, String> {
    let number = value
        .parse::<u32>()
        .map_err(|_| format!("`{flag}` needs a positive integer, got `{value}`"))?;
    if number == 0 {
        return Err(format!("`{flag}` needs a positive integer, got `0`"));
    }
    Ok(number)
}

/// The render plugin of a windowless run.
///
/// A windowless picture is a result, not a live view: it must show every
/// object of its step. With pipelines compiled in the background Bevy leaves an
/// object out of the frames drawn before its pipeline is ready, so a body that
/// first comes into view is missing from one picture and a depth-only
/// silhouette in the next. Each pipeline is compiled in the frame that first
/// needs it.
fn windowless_render_plugin() -> bevy::render::RenderPlugin {
    bevy::render::RenderPlugin {
        synchronous_pipeline_compilation: true,
        ..render_plugin()
    }
}

/// The renderer with graphics memory reserved in blocks of at most 64 MiB.
///
/// A mesh buffer that grows is replaced by a larger one. In the default blocks
/// of 256 MiB the replaced ones leave holes that the next one does not fit in,
/// and a scene reserves hundreds of MiB more than it uses. A buffer larger than
/// a block has memory of its own, which goes back to the driver with it.
fn render_plugin() -> bevy::render::RenderPlugin {
    use bevy::render::settings::{MemoryHints, WgpuSettings};
    bevy::render::RenderPlugin {
        render_creation: WgpuSettings {
            memory_hints: MemoryHints::MemoryUsage,
            ..default()
        }
        .into(),
        ..default()
    }
}

#[cfg(test)]
mod render_profile_tests {
    #[test]
    fn a_windowless_run_compiles_a_pipeline_in_the_frame_that_needs_it() {
        // Otherwise the first pictures of a take lack the objects whose
        // pipelines are still compiling (the hull of a rocket, black).
        assert!(super::windowless_render_plugin().synchronous_pipeline_compilation);
    }

    use super::*;

    #[test]
    fn parses_fast_profile_in_both_cli_forms() {
        for args in [
            vec![
                "luncosim".to_string(),
                "--render-profile".to_string(),
                "fast".to_string(),
            ],
            vec!["luncosim".to_string(), "--render-profile=fast".to_string()],
        ] {
            assert_eq!(parse_render_profile(&args), Ok(LunCoSimRenderProfile::Fast));
        }
    }

    #[test]
    fn rejects_an_unknown_render_profile() {
        assert!(
            parse_render_profile(&["luncosim".to_string(), "--render-profile=turbo".to_string()])
                .is_err()
        );
    }

    #[test]
    fn parses_render_quality_in_both_cli_forms() {
        assert_eq!(
            parse_render_quality(&[
                "luncosim".to_string(),
                "--render-quality".to_string(),
                "high".to_string(),
            ]),
            Ok(Some(lunco_render::RenderingQuality::High))
        );
        assert_eq!(
            parse_render_quality(&[
                "luncosim".to_string(),
                "--render-quality=balanced".to_string(),
            ]),
            Ok(Some(lunco_render::RenderingQuality::Balanced))
        );
    }

    #[test]
    fn absent_render_quality_keeps_the_persisted_setting() {
        assert_eq!(parse_render_quality(&["luncosim".to_string()]), Ok(None));
    }

    #[test]
    fn rejects_an_unknown_render_quality() {
        assert!(
            parse_render_quality(&["luncosim".to_string(), "--render-quality=ultra".to_string(),])
                .is_err()
        );
    }

    #[test]
    fn parses_offline_recording_request_and_frame_limit() {
        let (request, limit) = parse_recording_args(&[
            "luncosim".to_string(),
            "--record-offline=/tmp/take".to_string(),
            "--record-fps".to_string(),
            "30".to_string(),
            "--record-frames=3".to_string(),
        ])
        .unwrap();
        let request = request.unwrap();
        assert_eq!(request.output_dir, std::path::PathBuf::from("/tmp/take"));
        assert_eq!(request.fps, 30);
        assert_eq!(limit.unwrap().0, 3);
    }

    #[test]
    fn the_launch_camera_is_one_name_and_never_another_flag() {
        let args = |list: &[&str]| {
            list.iter()
                .map(|arg| (*arg).to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(parse_launch_camera(&args(&["luncosim"])), Ok(None));
        assert_eq!(
            parse_launch_camera(&args(&["luncosim", "--camera", "/World/Rig/Track"])),
            Ok(Some("/World/Rig/Track".to_string()))
        );
        assert_eq!(
            parse_launch_camera(&args(&["luncosim", "--camera=Track", "--offscreen"])),
            Ok(Some("Track".to_string()))
        );
        for bad in [
            vec!["luncosim", "--camera"],
            vec!["luncosim", "--camera="],
            vec!["luncosim", "--camera", "--offscreen"],
            vec!["luncosim", "--camera", "A", "--camera=B"],
        ] {
            assert!(parse_launch_camera(&args(&bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn pictures_at_listed_times_bound_the_take_by_their_number() {
        let args = |list: &[&str]| {
            list.iter()
                .map(|arg| (*arg).to_string())
                .collect::<Vec<_>>()
        };
        let (request, limit) = parse_recording_args(&args(&[
            "luncosim",
            "--record-offline=shots",
            "--record-at",
            "0, 30,72.5",
        ]))
        .unwrap();
        assert_eq!(request.unwrap().times, [0.0, 30.0, 72.5]);
        assert!(limit.is_none(), "the recorder sets the limit from the list");
        for bad in [
            vec!["luncosim", "--record-at=1,2"],
            vec!["luncosim", "--record-offline=shots", "--record-at=2,1"],
            vec!["luncosim", "--record-offline=shots", "--record-at=1,1"],
            vec!["luncosim", "--record-offline=shots", "--record-at=-1"],
            vec!["luncosim", "--record-offline=shots", "--record-at=1,x"],
            vec![
                "luncosim",
                "--record-offline=shots",
                "--record-at=1",
                "--record-frames=2",
            ],
        ] {
            assert!(parse_recording_args(&args(&bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn recorded_signals_need_a_take_and_name_ports() {
        let parse = |list: &[&str]| {
            GuiOptions::parse(
                &list
                    .iter()
                    .map(|arg| (*arg).to_string())
                    .collect::<Vec<_>>(),
            )
        };
        for good in [
            vec![
                "luncosim",
                "--record-offline=take",
                "--record-signals=/A.x,/B.y.z",
            ],
            vec![
                "luncosim",
                "--record-offline=take",
                "--record-signals",
                "/A.x",
            ],
        ] {
            assert!(parse(&good).unwrap().record_signals.is_some(), "{good:?}");
        }
        for bad in [
            vec!["luncosim", "--record-signals=/A.x"],
            vec!["luncosim", "--record-offline=take", "--record-signals"],
            vec!["luncosim", "--record-offline=take", "--record-signals=A.x"],
            vec![
                "luncosim",
                "--record-offline=take",
                "--record-signals=/A.x,/A.x",
            ],
            vec![
                "luncosim",
                "--record-offline=take",
                "--record-signals=/A.x",
                "--record-signals=/B.y",
            ],
        ] {
            assert!(parse(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn recorded_cameras_need_an_offscreen_take_and_choose_the_runs_camera() {
        let parse = |list: &[&str]| {
            GuiOptions::parse(
                &list
                    .iter()
                    .map(|arg| (*arg).to_string())
                    .collect::<Vec<_>>(),
            )
        };
        for good in [
            vec![
                "luncosim",
                "--offscreen",
                "--record-offline=take",
                "--record-cameras=/A/Near,/A/Far",
            ],
            vec![
                "luncosim",
                "--offscreen",
                "--record-offline=take",
                "--record-cameras",
                "/A/Near,/A/Far",
            ],
        ] {
            let options = parse(&good).unwrap();
            assert!(options.record_cameras.is_some(), "{good:?}");
            assert_eq!(options.launch_camera.as_deref(), Some("/A/Near"));
        }
        for (missing, bad) in [
            (
                "--record-offline",
                vec!["luncosim", "--offscreen", "--record-cameras=/A/Near"],
            ),
            (
                "--offscreen",
                vec![
                    "luncosim",
                    "--record-offline=take",
                    "--record-cameras=/A/Near",
                ],
            ),
            (
                "--camera",
                vec![
                    "luncosim",
                    "--offscreen",
                    "--record-offline=take",
                    "--record-cameras=/A/Near",
                    "--camera=Far",
                ],
            ),
            (
                "only be specified once",
                vec![
                    "luncosim",
                    "--offscreen",
                    "--record-offline=take",
                    "--record-cameras=/A/Near",
                    "--record-cameras=/A/Far",
                ],
            ),
            (
                "the same file",
                vec![
                    "luncosim",
                    "--offscreen",
                    "--record-offline=take",
                    "--record-cameras=/A/Cam,/B/Cam",
                ],
            ),
            (
                "full prim path",
                vec![
                    "luncosim",
                    "--offscreen",
                    "--record-offline=take",
                    "--record-cameras",
                ],
            ),
        ] {
            let error = parse(&bad).err().expect("refused");
            assert!(error.contains(missing), "{bad:?}: {error}");
        }
    }

    #[test]
    fn recording_limits_require_an_output_and_positive_values() {
        assert!(
            parse_recording_args(&[
                "luncosim".to_string(),
                "--record-frames".to_string(),
                "1".to_string(),
            ])
            .is_err()
        );
        assert!(
            parse_recording_args(&[
                "luncosim".to_string(),
                "--record-offline".to_string(),
                "take".to_string(),
                "--record-fps=0".to_string(),
            ])
            .is_err()
        );
    }
}

/// Composition root for the windowed shell. The first line of every GUI run
/// identifies the exact build that produced its log.
///
/// A tester's log is only useful if it names the binary that produced it. Without this,
/// five Windows runs in the 2026-07-26 report could be distinguished only by install
/// path and asset counts — so the report groups them by inference instead of by fact,
/// and two of its findings could not be attributed to a build at all.
///
/// Printed with `println!` rather than `info!` because it must survive `RUST_LOG`
/// filtering and precede `LogPlugin` — a build identity that a log level can suppress is
/// exactly as useless as none.
pub fn run_gui() -> AppExit {
    // `--offscreen`: GPU-FULL windowless recording mode. Real render stack and
    // visuals, no window/winit/egui — the scene renders into an offscreen target
    // image and the offline recorder captures that. It is only meaningful in a
    // `ui` build because it is provided by this UI package.
    #[cfg(not(target_family = "wasm"))]
    let offscreen = cfg!(feature = "api-transport") && std::env::args().any(|a| a == "--offscreen");
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--headless-max-speed") {
        eprintln!(
            "luncosim: --headless-max-speed requires --no-ui or the luncosim-server launcher"
        );
        return AppExit::error();
    }
    let options = match GuiOptions::parse(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("luncosim: {error}");
            return AppExit::error();
        }
    };
    if args.iter().any(|arg| arg == "--fresh-session") {
        lunco_twin::request_isolated_run();
    }
    #[cfg(target_family = "wasm")]
    lunco_luncosim_core::page_log::install();
    #[cfg(not(target_family = "wasm"))]
    if offscreen {
        lunco_luncosim_core::log_build_identity("offscreen");
        return run_offscreen(options);
    }
    lunco_luncosim_core::log_build_identity("windowed");
    // Native deep-link single-instance gate. Register the `luncosim://` scheme
    // handler (desktop integration, this crate), then decide whether THIS
    // process is the app or just a courier forwarding a clicked link to an
    // already-running instance. Must happen before building the app so a
    // forward exits without opening a window. The simulation, which owns the
    // networking session, drains the returned inbox into the confirm prompt.
    #[cfg(all(feature = "networking", not(target_family = "wasm")))]
    let deeplink_inbox = {
        use lunco_networking::single_instance::{LaunchOutcome, acquire};
        crate::url_scheme::register_best_effort();
        match acquire() {
            // This process is just a courier — it forwarded the link to the
            // running instance and has nothing to run, so exit cleanly.
            LaunchOutcome::Forwarded => return AppExit::Success,
            LaunchOutcome::Primary(inbox) => inbox,
        }
    };
    #[cfg(not(all(feature = "networking", not(target_family = "wasm"))))]
    let deeplink_inbox = ();
    #[cfg(not(target_family = "wasm"))]
    {
        run_split_gui(options, deeplink_inbox)
    }
    #[cfg(target_family = "wasm")]
    {
        lunco_assets_runtime::web_sources::start_with_engine_sources(move || {
            run_split_page(options, deeplink_inbox)
        });
        AppExit::Success
    }
}

/// What the command line asks of a GUI process, parsed before any app is
/// built so a malformed flag exits without opening a window.
struct GuiOptions {
    scene_loading: lunco_workspace::scene_settings::SceneLoadingCli,
    render_profile: LunCoSimRenderProfile,
    render_quality: Option<lunco_render::RenderingQuality>,
    record_video: lunco_capture::screenshot::OfflineVideoSettings,
    /// `--record-allow-sleep` was not given: a take keeps the computer awake.
    record_keep_awake: bool,
    /// `--record-profile`: a take reports where a picture's time goes.
    record_profile: bool,
    recording: Option<lunco_capture::screenshot::OfflineRecordingRequest>,
    record_limit: Option<lunco_capture::screenshot::OfflineRecordLimit>,
    /// `--record-signals`: the ports a take writes beside its film.
    record_signals: Option<lunco_capture::signals::RecordSignals>,
    /// `--record-cameras`: the cameras a take records side by side.
    record_cameras: Option<lunco_capture::record_cameras::RecordCameras>,
    startup_scene: Option<String>,
    /// The camera the operator chose for this run: `--camera`, or the first of
    /// `--record-cameras`.
    launch_camera: Option<String>,
}

impl GuiOptions {
    fn parse(args: &[String]) -> Result<Self, String> {
        let (recording, record_limit) = parse_recording_args(args)?;
        let record_signals = parse_record_signals(args)?;
        if record_signals.is_some() && recording.is_none() {
            return Err("`--record-signals` requires `--record-offline`".to_string());
        }
        let record_cameras = parse_record_cameras(args)?;
        let mut launch_camera = parse_launch_camera(args)?;
        if let Some(cameras) = &record_cameras {
            if recording.is_none() {
                return Err("`--record-cameras` requires `--record-offline`".to_string());
            }
            if !args.iter().any(|arg| arg == "--offscreen") {
                return Err(
                    "`--record-cameras` requires `--offscreen`: a window shows one camera"
                        .to_string(),
                );
            }
            if launch_camera.replace(cameras.first().to_string()).is_some() {
                return Err(
                    "`--record-cameras` and `--camera` exclude each other: name every camera in `--record-cameras`; the first one is the camera of the run"
                        .to_string(),
                );
            }
        }
        Ok(Self {
            scene_loading: lunco_workspace::scene_settings::parse_scene_loading_cli(args)?,
            render_profile: parse_render_profile(args)?,
            render_quality: parse_render_quality(args)?,
            record_video: lunco_capture::screenshot::OfflineVideoSettings {
                preset: parse_record_preset(args)?,
                encoder: parse_record_encoder(args)?,
                bitrate: parse_record_bitrate(args)?,
            },
            record_keep_awake: !args.iter().any(|arg| arg == "--record-allow-sleep"),
            record_profile: args.iter().any(|arg| arg == "--record-profile"),
            recording,
            record_limit,
            record_signals,
            record_cameras,
            startup_scene: lunco_luncosim_runtime::startup_scene_arg(args)?,
            launch_camera,
        })
        .and_then(|options| {
            // `--set` is applied where the startup scene is opened; a wrong
            // form ends the run here, before anything is built.
            let launch = lunco_usd_bevy_runtime_core::LaunchStartAttributes::from_args(args)?;
            if !launch.0.is_empty() && options.startup_scene.is_none() {
                return Err("`--set` needs a startup scene (`--scene` or `--twin`)".to_string());
            }
            // The offscreen host reads these when it creates its target.
            #[cfg(feature = "api-transport")]
            {
                crate::offscreen::parse_record_size(args)?;
                crate::offscreen::parse_record_scale(args)?;
            }
            lunco_luncosim_runtime::add_startup_twin_uuid(args)?;
            Ok(options)
        })
    }

    /// Install the recording the command line requested in the World that
    /// renders and captures it.
    fn install_recording(
        video: lunco_capture::screenshot::OfflineVideoSettings,
        keep_awake: bool,
        profile: bool,
        recording: Option<lunco_capture::screenshot::OfflineRecordingRequest>,
        record_limit: Option<lunco_capture::screenshot::OfflineRecordLimit>,
        app: &mut App,
    ) {
        app.insert_resource(video);
        app.insert_resource(lunco_capture::screenshot::OfflineRecordingKeepAwake(
            keep_awake,
        ));
        if profile {
            // The render passes time themselves on the card only when asked to.
            app.insert_resource(lunco_capture::screenshot::OfflineRecordingProfile::default());
            if !app.is_plugin_added::<bevy::render::diagnostic::RenderDiagnosticsPlugin>() {
                app.add_plugins(bevy::render::diagnostic::RenderDiagnosticsPlugin);
            }
            app.add_systems(Last, report_model_steps_of_a_take);
        }
        if let Some(request) = recording {
            app.insert_resource(request);
        }
        if let Some(limit) = record_limit {
            app.insert_resource(limit);
        }
    }
}

/// `--record-profile`: what a step of each co-simulated model cost its worker
/// during the take, in the World that simulates them.
fn report_model_steps_of_a_take(
    state: Res<lunco_capture::screenshot::OfflineRecordingState>,
    steps: Option<Res<lunco_modelica_runtime::ModelicaStepDiagnostics>>,
    names: Query<&Name>,
    mut at_start: Local<Option<bevy::platform::collections::HashMap<Entity, (u64, u64)>>>,
) {
    let Some(steps) = steps else { return };
    match (state.active, at_start.as_ref()) {
        (true, None) => {
            *at_start = Some(
                steps
                    .participants()
                    .map(|(model, cost)| {
                        (model, (cost.samples, cost.total_worker_step_duration_ns))
                    })
                    .collect(),
            );
        }
        (false, Some(before)) => {
            let mut models: Vec<(String, f64, u64, f64, f64)> = steps
                .participants()
                .filter_map(|(model, cost)| {
                    let (samples, total) = before.get(&model).copied().unwrap_or_default();
                    let taken = cost
                        .samples
                        .checked_sub(samples)
                        .filter(|taken| *taken > 0)?;
                    let spent = cost.total_worker_step_duration_ns.saturating_sub(total);
                    Some((
                        names
                            .get(model)
                            .map_or_else(|_| format!("{model}"), |name| name.to_string()),
                        spent as f64 / 1.0e6 / taken as f64,
                        taken,
                        cost.max_worker_step_duration_ns as f64 / 1.0e6,
                        cost.max_response_latency_ns as f64 / 1.0e6,
                    ))
                })
                .collect();
            models.sort_by(|a, b| b.1.total_cmp(&a.1));
            if !models.is_empty() {
                let list: Vec<String> = models
                    .iter()
                    .map(|(name, mean, steps, longest, answer)| {
                        format!("{name} {mean:.2} over {steps} steps (longest of the run {longest:.1}, longest wait for its answer {answer:.1})")
                    })
                    .collect();
                info!(
                    "[offline-record] profile: a step of each co-simulated model in its worker, ms: {}",
                    list.join(", ")
                );
            }
            *at_start = None;
        }
        _ => {}
    }
}

/// One World that simulates and renders: the windowless `--offscreen`
/// recorder.
#[cfg(not(target_family = "wasm"))]
fn run_offscreen(options: GuiOptions) -> AppExit {
    let GuiOptions {
        scene_loading,
        render_profile,
        render_quality,
        record_video,
        record_keep_awake,
        record_profile,
        recording,
        record_limit,
        record_signals,
        record_cameras,
        startup_scene,
        launch_camera,
    } = options;
    let mut app = match build_offscreen_app(render_profile, startup_scene) {
        Ok(app) => app,
        Err(error) => {
            eprintln!("luncosim startup failed: {error}");
            return AppExit::error();
        }
    };
    app.insert_resource(scene_loading);

    #[cfg(all(feature = "api-transport", feature = "transport-http"))]
    if let Some(error) = app
        .world_mut()
        .remove_resource::<lunco_api_transport::transports::HttpServerStartupError>()
    {
        eprintln!(
            "luncosim: cannot start HTTP API on {}:{}: {}",
            std::net::Ipv4Addr::LOCALHOST,
            error.port,
            error.message
        );
        return AppExit::error();
    }

    GuiOptions::install_recording(
        record_video,
        record_keep_awake,
        record_profile,
        recording,
        record_limit,
        &mut app,
    );
    if let Some(signals) = record_signals {
        app.insert_resource(signals);
        app.add_plugins(lunco_capture::signals::RecordSignalsPlugin);
    }
    if let Some(cameras) = record_cameras {
        app.insert_resource(cameras);
    }
    install_launch_camera(launch_camera, &mut app);

    #[cfg(feature = "api-transport")]
    app.add_plugins(crate::LunCoSimOffscreenPlugin);

    apply_render_quality_override(&mut app, render_quality);
    crate::render_shutdown::install(&mut app);
    crate::frame_schedules::install(&mut app);

    // Return the AppExit so a non-zero exit (e.g. the startup-scene fail-loud
    // guard's `AppExit::error()`) propagates to the process exit code.
    lunco_assets_runtime::run_asset_app(&mut app)
}

/// Queue a process-level quality choice until the authored profile policy has
/// loaded. It applies to this process and is not saved as the user's Graphics
/// setting.
fn apply_render_quality_override(app: &mut App, quality: Option<lunco_render::RenderingQuality>) {
    let Some(quality) = quality else {
        return;
    };
    let Some(mut settings) = app
        .world_mut()
        .get_resource_mut::<lunco_render::RenderingQualitySettings>()
    else {
        warn!(
            "[render] --render-quality={} requested without a GPU settings resource",
            quality.label()
        );
        return;
    };

    settings.request_profile(quality);
    info!(
        "[render] explicit quality profile requested: {}",
        quality.label()
    );
}

/// How long the window waits for the simulation's first publication,
/// which follows its startup scene composition.
const SIMULATION_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// The deep-link inbox a native networking build hands to the simulation.
#[cfg(all(feature = "networking", not(target_family = "wasm")))]
type DeepLinkInbox = lunco_networking::single_instance::DeepLinkInbox;
#[cfg(not(all(feature = "networking", not(target_family = "wasm"))))]
type DeepLinkInbox = ();

/// The window and the simulation as two `App`s (architecture doc 63). The
/// window `App` is built first and owns the logger, the panic hook and the
/// task pools; the headless simulation then runs on its own thread and feeds
/// the window through the presentation boundary. The window presents the
/// mirrored scene with the LunCoSim workbench, renders and records it.
struct SplitGui {
    window: App,
    simulation: lunco_luncosim_runtime::SimulationThread,
    simulation_ready: lunco_luncosim_runtime::SimulationReady,
    #[cfg(not(target_family = "wasm"))]
    settings: lunco_settings::Settings,
}

/// Build the window `App` and start the simulation.
fn build_split_gui(options: GuiOptions, deeplink_inbox: DeepLinkInbox) -> Result<SplitGui, String> {
    let GuiOptions {
        scene_loading: scene_loading_cli,
        render_profile,
        render_quality,
        record_video,
        record_keep_awake,
        record_profile,
        recording,
        record_limit,
        record_signals,
        // Admitted with `--offscreen` only, which runs in one World.
        record_cameras: _,
        startup_scene,
        launch_camera,
    } = options;
    let (end, link) = lunco_luncosim_runtime::presentation_channel();
    let simulation_ready = link.simulation_ready();
    let mut app = build_split_window_app(render_profile, link, startup_scene.clone())
        .map_err(|error| format!("startup failed: {error}"))?;
    #[cfg(all(target_os = "linux", feature = "package-icons"))]
    crate::desktop_launcher::register_appimage_launcher();
    // Both Worlds project quality-dependent visuals, and the window presents
    // with the quality settings the simulation mirrors, so both take the
    // requested quality. The window captures the recording; the recorder
    // grants the simulation's held clock.
    apply_render_quality_override(&mut app, render_quality);
    GuiOptions::install_recording(
        record_video,
        record_keep_awake,
        record_profile,
        recording,
        record_limit,
        &mut app,
    );
    if let Some(signals) = &record_signals {
        app.insert_resource(signals.clone());
    }
    install_launch_camera(launch_camera, &mut app);
    crate::frame_schedules::install(&mut app);
    // One Twin mount registry per process: the window's asset reader serves
    // the Twins the simulation mounts.
    let twin_roots = app
        .world()
        .resource::<lunco_assets_core::TwinRoots>()
        .clone();
    // One settings document per process, which the window writes to disk. The
    // simulation owns the user's profile; the window holds a mirrored copy.
    {
        use lunco_settings::AppSettingsExt;
        app.follow_settings_section::<lunco_settings::ProfileSettings>();
    }
    let settings = app.world().resource::<lunco_settings::Settings>().clone();
    let simulation_settings = settings.shared();
    let configure = move |app: &mut App| {
        app.insert_resource(scene_loading_cli);
        // The simulation samples the recorded signals; the window's
        // recorder reads the sample of the tick it captures.
        if let Some(signals) = record_signals {
            app.insert_resource(signals);
            app.add_plugins(lunco_capture::signals::RecordSignalsPlugin);
            lunco_luncosim_runtime::mirror_resource_to_presentation::<
                lunco_capture::signals::RecordSignalSample,
            >(app);
        }
        apply_render_quality_override(app, render_quality);
        // The workspace and document verbs run where the workspace and
        // document registries live; the window keeps their pickers.
        app.add_plugins(lunco_workbench_file_ops::document_commands::DocumentCommandsPlugin);
        // The simulation owns the workspace, so it alone loads and saves
        // the user's recents; the window shows the mirrored list.
        app.add_plugins(lunco_workspace::RecentsPersistencePlugin);
        #[cfg(all(feature = "networking", not(target_family = "wasm")))]
        app.insert_resource(deeplink_inbox);
        #[cfg(not(all(feature = "networking", not(target_family = "wasm"))))]
        let () = deeplink_inbox;
        lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_environment::Gravity>(app);
        // The window reports the simulation's scene transitions, faults
        // and terrain build.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_core::SceneTransitionCoordinator,
        >(app);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_core::RuntimeFaults>(app);
        // The simulation admits the application and Twin keymaps; the
        // window, which reads the keyboard, composes the same profiles.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_input_core::ApplicationInputBindings,
        >(app);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_input_core::SceneInputBindings,
        >(app);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_terrain_surface::TerrainGenStatus,
        >(app);
        lunco_luncosim_runtime::mirror_documents_to_presentation::<
            lunco_usd_document::document::UsdDocument,
        >(app);
        #[cfg(feature = "sysml")]
        mirror_sysml_to_presentation(app);
        // Save outcomes release the window's dirty markers and close flows.
        lunco_luncosim_runtime::forward_event_to_presentation::<lunco_doc_bevy::DocumentSaved>(app);
        // An opened USD document gets its preview and source tabs in the
        // window, which draws them.
        lunco_luncosim_runtime::forward_event_to_presentation::<
            lunco_usd_core::commands::UsdDocumentReady,
        >(app);
        // A restored USD document opens its saved previews in the window
        // once the simulation names the document that is open for it.
        lunco_luncosim_runtime::forward_event_to_presentation::<
            lunco_usd_core::commands::UsdDocumentRestored,
        >(app);
        // The workbench panels read each Modelica participant's facts,
        // clock and variables from its window replica.
        lunco_luncosim_runtime::mirror_modelica_rows_to_presentation(app);
        // The window's camera and placement casts query the
        // simulation's colliders through Avian's trees it keeps.
        lunco_luncosim_runtime::mirror_query_colliders_to_presentation(app);
        // Selection, box select and dragging act on selectable and
        // mobility roots, which the physics projection marks.
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<lunco_core::SelectableRoot>(
            app,
        );
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<lunco_core::MobilityRoot>(
            app,
        );
        // The camera follow excludes the followed vessel's joint island
        // from those casts; the window reads the simulation's joints.
        lunco_luncosim_runtime::mirror_query_joints_to_presentation(app);
        // The Inspector, Ports panel and connection canvas read the
        // simulation's ports and wiring from replicas.
        lunco_luncosim_runtime::mirror_ports_to_presentation(app);
        // The window picks the scene, so it needs the authored pointer
        // policy that lets clicks pass through annotations.
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_interaction_core::ScenePointerPolicy,
        >(app);
        // Scripts read the view objects and the selection the window holds.
        lunco_luncosim_runtime::receive_window_reports(app);
        // The window's Recent events lists what the simulation records:
        // its runtime errors, telemetry warnings and command notices.
        app.add_plugins(lunco_status_core::status_bus::StatusBusPlugin);
        lunco_luncosim_runtime::mirror_status_history_to_presentation(app);
        app.add_observer(crate::ui::offer_twin_uuid);
        // A retired script instance releases its HUD card, scene-view
        // leases and runtime markers in the window.
        lunco_luncosim_runtime::forward_event_to_presentation::<
            lunco_scripting_bridge_core::ScriptInstanceRetired,
        >(app);
        // A repaired scene source offers its reload in the window.
        lunco_luncosim_runtime::forward_event_to_presentation::<
            lunco_usd_bevy_runtime_core::SceneSourceRepairReady,
        >(app);
        lunco_luncosim_runtime::forward_event_to_presentation::<lunco_doc_bevy::DocumentSaveFailed>(
            app,
        );
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_usd_core::edit_session::UsdEditSessions,
        >(app);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_usd_core::commands::EmptyViewportReason,
        >(app);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_readiness::SceneLoading>(
            app,
        );
        // The window's scene-loading notice names the load and the
        // preparation that holds the simulation.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_usd_bevy_runtime_core::scene::ScenePreparation,
        >(app);
        // Port writes from the window are sent as this session.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_core_session::LocalSession>(
            app,
        );
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_core_session::SessionRegistry,
        >(app);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_core_session::SessionProfiles,
        >(app);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_core_session::FollowedUser>(
            app,
        );
        // The status bar and the Network menu show the session this
        // process hosts or has joined; the simulation runs it.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_core_session::NetStatus>(
            app,
        );
        // The Network menu shows the saved user name; edits return
        // through `SetUserProfile`.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_settings::ProfileSettings>(
            app,
        );
        // The window publishes the presentation facts (frame health and
        // camera selection) with the physics and Modelica health it
        // mirrors; the simulation publishes the rest.
        app.insert_resource(lunco_luncosim_exposures::PresentationExposuresDelegated);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_core_runtime::PhysicsHealthSnapshot,
        >(app);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_core_runtime::ModelicaHealthSnapshot,
        >(app);
        lunco_luncosim_runtime::mirror_exposures_to_presentation(app);
        // The runtime UI reports a missing producer only once the scene
        // has settled, which includes the simulation's pending work.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_readiness::ReadinessRegistry>(
            app,
        );
        // Datasets are provisioned in the simulation; the window's
        // provisioning surface reads the registry, the data the scene
        // needs, and the scope edges. The scene root the requirements name
        // is the simulation's: the window only tells one scene from
        // another by it.
        lunco_luncosim_runtime::install_dataset_provisioning(app);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_assets_datasets::DatasetRegistry,
        >(app);
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_assets_datasets::SceneDatasetRequirements,
        >(app);
        lunco_luncosim_runtime::forward_event_to_presentation::<
            lunco_assets_datasets::DatasetScopeReady,
        >(app);
        lunco_luncosim_runtime::forward_event_to_presentation::<
            lunco_assets_datasets::DatasetScopeRemoved,
        >(app);
        // Asset-lifecycle menus and script context menus are composed by
        // the simulation's Rhai and drawn by the window's workbench.
        lunco_luncosim_runtime::forward_event_to_presentation::<
            lunco_scripting_rhai_core::ui_bridge::ScriptUiRequest,
        >(app);
        // The simulation owns the Twins and documents the window lists.
        lunco_luncosim_runtime::mirror_workspace_to_presentation(app);
        // The simulation reads the active Twin's globe limits; the window
        // draws the globe within them.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_celestial_spatial::GlobeLodBudget,
        >(app);
        // Only the simulation indexes an open Twin's JSON assets. Its
        // scope snapshots give the window's consumers (the runtime UI
        // manifest, input profiles) the Twin's files, and its closing
        // retires them there. The engine library is indexed by the window
        // itself, so its scope is not sent.
        lunco_luncosim_runtime::forward_event_projection_to_presentation::<
            lunco_assets_runtime::JsonAssetScopeChanged,
            lunco_assets_runtime::JsonAssetScopeChanged,
        >(
            app,
            |event, _| event.twin_id.is_some().then(|| event.clone()),
            |world, event| world.trigger(event),
        );
        lunco_luncosim_runtime::forward_event_to_presentation::<lunco_workspace::TwinClosed>(app);
        // The documents of a joined scene, which no open Twin declares.
        lunco_luncosim_runtime::forward_event_to_presentation::<
            lunco_assets_runtime::SceneDocumentsChanged,
        >(app);
        // SetSceneView and SetSceneParticipation run in the simulation,
        // where scripts read the values back; their view writes are
        // presentation and land on the window's entities too.
        lunco_luncosim_runtime::forward_event_projection_to_presentation::<
            lunco_scene_commands::scene_view::SceneViewsApplied,
            PresentedSceneViews,
        >(app, project_scene_views, apply_scene_views);
        // Runtime object groups (drafts, generated cuboids) are native
        // simulation entities; the window draws the same cuboids.
        lunco_luncosim_runtime::forward_event_projection_to_presentation::<
            lunco_scene_commands::runtime_objects::RuntimeObjectsReplaced,
            lunco_scene_commands::runtime_objects::PresentedRuntimeObjects,
        >(
            app,
            lunco_scene_commands::runtime_objects::project_runtime_objects,
            lunco_scene_commands::runtime_objects::present_runtime_objects,
        );
        // Runtime markers (live route points) are native simulation
        // entities too.
        lunco_luncosim_runtime::forward_event_projection_to_presentation::<
            lunco_scene_commands::runtime_markers::RuntimeMarkerChanged,
            lunco_scene_commands::runtime_markers::RuntimeMarkerChanged,
        >(
            app,
            |change, _| Some(change.clone()),
            lunco_scene_commands::runtime_markers::present_runtime_marker,
        );
        // Live poses of things that are not rigid bodies (people, bins,
        // a dragged machine) are not in the physics snapshot.
        lunco_luncosim_runtime::forward_live_pose_to_presentation(
            app,
            |applied: &lunco_scene_commands::commands::RuntimePoseApplied| {
                lunco_luncosim_runtime::LivePose {
                    target: applied.target,
                    position: applied.position,
                    rotation: applied.rotation,
                    cut: applied.cut,
                }
            },
        );
        // A model's orbit is computed in the simulation. The window places
        // the spacecraft on it from the clock it follows.
        lunco_luncosim_runtime::forward_event_projection_to_presentation::<
            lunco_celestial_spatial::orbit_state::ModelledOrbitChanged,
            (
                lunco_core::GlobalEntityId,
                lunco_celestial::kepler::KeplerOrbit,
            ),
        >(
            app,
            |change, world| {
                let id = world.get::<lunco_core::GlobalEntityId>(change.entity)?;
                Some((*id, change.orbit))
            },
            |world, (id, orbit)| {
                // States that arrive before the prim is shown are followed
                // by newer ones.
                if let Some(entity) = world
                    .resource::<lunco_core::GlobalEntityIndex>()
                    .resolve(&id)
                {
                    lunco_celestial_spatial::orbit_state::present_modelled_orbit(
                        world,
                        lunco_celestial_spatial::orbit_state::ModelledOrbitChanged {
                            entity,
                            orbit,
                        },
                    );
                }
            },
        );
        // SetEnvironmentLight runs in the simulation, which owns the
        // lighting document its persistent edits change. Its live part
        // (sun, fill, exposure, ambient, bloom) is presentation: the
        // window applies the same update to the lights it draws, once it
        // has projected them.
        lunco_luncosim_runtime::forward_event_projection_to_presentation::<
            lunco_environment::SetEnvironmentLight,
            lunco_environment::SetEnvironmentLight,
        >(
            app,
            |command, _| Some(command.clone()),
            |world, command| {
                world.resource_mut::<WindowLightUpdates>().0.push(command);
            },
        );
        // The window plays authored animation on playheads of its own, so
        // the transport moves those as it moves the simulation's.
        lunco_luncosim_runtime::forward_event_projection_to_presentation::<
            lunco_time::ControlAnimation,
            (
                Option<lunco_core::GlobalEntityId>,
                lunco_time::ControlAnimation,
            ),
        >(
            app,
            |command, world| {
                let target = match command.target {
                    Some(target) => Some(*world.get::<lunco_core::GlobalEntityId>(target)?),
                    None => None,
                };
                Some((target, command.clone()))
            },
            present_animation_control,
        );
        // The Environment panel shows the field the simulation generates.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<
            lunco_obstacle_field::ObstacleFieldSpec,
        >(app);
        // The window loads a Twin's theme and scene catalog entries
        // through the mount's source authority; process-wide TwinRoots
        // resolve it there too.
        lunco_luncosim_runtime::forward_event_to_presentation::<
            lunco_assets_runtime::TwinAssetMounted,
        >(app);
        // Window surfaces bind authored actions to the simulation's
        // script tools; the handle shares its registry.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_tools::ToolRegistry>(app);
        // Window consumers such as the workbench's Twin perspectives
        // invoke the hooks the simulation's Twin policies installed.
        lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_hooks::TwinHookRegistry>(
            app,
        );
        // The Behaviour Editor presents the simulation's scripts.
        lunco_luncosim_runtime::mirror_scripts_to_presentation(app);
        // The window's plots read the histories the simulation records.
        lunco_luncosim_runtime::mirror_signals_to_presentation(app);
        // The window draws the terrain surfaces the simulation built.
        lunco_luncosim_runtime::mirror_component_to_presentation(
            app,
            lunco_terrain_surface::TerrainVisualSource::of,
            lunco_terrain_surface::TerrainVisualSource::apply,
        );
        // ...and the runtime imagery draped on terrains and prims.
        lunco_luncosim_runtime::mirror_component_to_presentation(
            app,
            lunco_terrain_surface::imagery::MirroredTerrainImagery::of,
            lunco_terrain_surface::imagery::MirroredTerrainImagery::apply,
        );
        // ...and scatters the rocks the simulation scattered.
        lunco_luncosim_runtime::mirror_component_to_presentation(
            app,
            lunco_terrain_surface::TerrainScatterSource::of,
            lunco_terrain_surface::TerrainScatterSource::apply,
        );
        // ...and what model outputs and scripts drive: the size, place and turn
        // of drawn parts, and the light of lamps.
        lunco_luncosim_runtime::mirror_component_to_presentation(
            app,
            |driven: &lunco_usd_bevy_scene_ports::DrivenSceneProperties, _| driven.clone(),
            lunco_usd_bevy_scene_ports::ArrivingSceneProperties::receive,
        );
        lunco_luncosim_runtime::mirror_component_to_presentation(
            app,
            lunco_usd_sim_shader::ports::MirroredShaderLive::of,
            lunco_usd_sim_shader::ports::MirroredShaderLive::apply,
        );
        // ...and the looks that live edits gave its entities.
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_usd_sim_shader::live_look::LiveLook,
        >(app);
        // ...and the animation each figure plays.
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_usd_bevy_runtime::SkelPlayback,
        >(app);
        // The window draws the labels and markers the simulation projected.
        // The window's camera policy seats the view on the authored
        // avatar the simulation's USD projection assigns the local role.
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_embodiment_core::roles::Embodiment,
        >(app);
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_embodiment_core::roles::LocalEmbodiment,
        >(app);
        // The window's camera locomotion flies the local avatar from the
        // command ports the simulation resolves from the presented intents.
        lunco_luncosim_runtime::mirror_component_to_presentation(
            app,
            lunco_controller::MirroredLocalEmbodimentPorts::of,
            lunco_controller::MirroredLocalEmbodimentPorts::apply,
        );
        // The window poses a physical wheel body from the simulation and
        // mounts its generated mesh on the same geometry-basis child.
        lunco_luncosim_runtime::mirror_component_to_presentation(
            app,
            lunco_usd_sim::MirroredWheelVisual::of,
            lunco_usd_sim::MirroredWheelVisual::apply,
        );
        // A raycast wheel has no body: the window poses the wheel's parts
        // as the simulation does, from the snapshot's axle rows.
        lunco_luncosim_runtime::mirror_component_to_presentation(
            app,
            lunco_usd_sim::MirroredRaycastWheelVisual::of,
            lunco_usd_sim::MirroredRaycastWheelVisual::apply,
        );
        // Scene clicks resolve to the possession roles the simulation
        // derives, the HUD lists the authored control profile, and the
        // window binds its own avatar camera to the subject the
        // simulation binds.
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<lunco_avatar::PossessionRole>(
            app,
        );
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_control_core::ControlBinding,
        >(app);
        crate::camera::present_camera_bindings(app);
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_usd_bevy_scene::billboard::UsdBillboard,
        >(app);
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_usd_bevy_scene::billboard::BillboardViewText,
        >(app);
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_render::ScreenConstantMarker,
        >(app);
        // Program drivers that draw (link beams, contact markers, the
        // altimeter's beam) run in the window, on the prims, parameters
        // and readings the simulation resolved.
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_core::programs::ProgramDriverId,
        >(app);
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<lunco_core::ScriptParams>(
            app,
        );
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_physics::raycast::RaycastObservation,
        >(app);
        // ...and the beams between the endpoints the simulation links.
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_celestial_spatial_core::LinkNode,
        >(app);
        lunco_luncosim_runtime::mirror_component_copy_to_presentation::<
            lunco_celestial_spatial_core::LinkState,
        >(app);
        // The Modelica workbench presents the engine's documents, source
        // library, experiments and run edges.
        mirror_modelica_engine_to_presentation(app);
    };
    #[cfg(not(target_family = "wasm"))]
    let simulation = lunco_luncosim_runtime::SimulationThread::spawn(
        startup_scene,
        twin_roots,
        simulation_settings,
        end,
        configure,
    );
    #[cfg(target_family = "wasm")]
    let simulation = lunco_luncosim_runtime::SimulationThread::spawn(
        startup_scene,
        twin_roots,
        simulation_settings,
        end,
        configure,
        page_failed,
    );
    let simulation =
        simulation.map_err(|error| format!("the simulation did not start: {error}"))?;
    Ok(SplitGui {
        window: app,
        simulation,
        simulation_ready,
        #[cfg(not(target_family = "wasm"))]
        settings,
    })
}

/// Run the window on this thread until either `App` ends.
#[cfg(not(target_family = "wasm"))]
fn run_split_gui(options: GuiOptions, deeplink_inbox: DeepLinkInbox) -> AppExit {
    let SplitGui {
        mut window,
        simulation,
        simulation_ready,
        settings,
    } = match build_split_gui(options, deeplink_inbox) {
        Ok(gui) => gui,
        Err(error) => {
            eprintln!("luncosim: {error}");
            return AppExit::error();
        }
    };
    // The window's first update reads what the simulation first published.
    if let Err(error) = simulation_ready.wait(SIMULATION_READY_TIMEOUT) {
        eprintln!("luncosim: {error}");
        return AppExit::error();
    }
    // The process fails when either World fails: a simulation that exits with
    // an error (such as an unresolvable startup scene) ends the window too.
    let window = lunco_assets_runtime::run_asset_app(&mut window);
    let simulation = simulation.join();
    // Settings the simulation changed after the window's last frame.
    settings.flush();
    if window.is_error() {
        window
    } else {
        simulation
    }
}

/// Say on the page why the application cannot start or go on.
#[cfg(target_family = "wasm")]
fn page_failed(reason: String) {
    error!("[window] {reason}");
    lunco_assets_runtime::web_sources::show_failure(&reason);
}

/// Holds the window's start on the page until the simulation has published. The
/// page cannot wait for the simulation, so it serves its other events meanwhile.
#[cfg(target_family = "wasm")]
struct SimulationStart {
    ready: lunco_luncosim_runtime::SimulationReady,
    deadline: bevy::platform::time::Instant,
    /// Set once: the simulation has published, or the page says why it cannot.
    published: std::sync::OnceLock<bool>,
}

#[cfg(target_family = "wasm")]
impl SimulationStart {
    fn poll(&self, app: &App) -> Result<bool, String> {
        if let Some(error) = app
            .world()
            .get_non_send::<lunco_luncosim_runtime::SimulationThread>()
            .and_then(lunco_luncosim_runtime::SimulationThread::build_error)
        {
            return Err(format!("the simulation did not start: {error}"));
        }
        let published = self.ready.poll()?;
        if !published && bevy::platform::time::Instant::now() >= self.deadline {
            return Err(format!(
                "the simulation did not publish within {SIMULATION_READY_TIMEOUT:?}"
            ));
        }
        Ok(published)
    }
}

#[cfg(target_family = "wasm")]
impl Plugin for SimulationStart {
    fn build(&self, _app: &mut App) {}

    fn ready(&self, app: &App) -> bool {
        if let Some(published) = self.published.get() {
            return *published;
        }
        let published = match self.poll(app) {
            Ok(false) => return false,
            Ok(true) => true,
            Err(reason) => {
                page_failed(reason);
                false
            }
        };
        *self.published.get_or_init(|| published)
    }
}

/// Run the window on the page. The page's event loop keeps the window `App`,
/// which keeps the simulation's thread.
#[cfg(target_family = "wasm")]
fn run_split_page(options: GuiOptions, deeplink_inbox: DeepLinkInbox) {
    let SplitGui {
        mut window,
        simulation,
        simulation_ready,
    } = match build_split_gui(options, deeplink_inbox) {
        Ok(gui) => gui,
        Err(reason) => return page_failed(reason),
    };
    window.insert_non_send(simulation);
    window.add_plugins(SimulationStart {
        ready: simulation_ready,
        deadline: bevy::platform::time::Instant::now() + SIMULATION_READY_TIMEOUT,
        published: std::sync::OnceLock::new(),
    });
    // The renderer looks for the canvas in the page's next turn, so the App
    // runs, and creates its window, in this one.
    lunco_assets_runtime::run_asset_app(&mut window);
}

/// Feed the window's SysML panels from the simulation, which analyses the sources
/// of a Twin, holds their documents and runs the checks of a scene.
#[cfg(feature = "sysml")]
fn mirror_sysml_to_presentation(app: &mut App) {
    use lunco_telemetry_core::{StampedTelemetryEvent, TelemetryEvent};
    lunco_luncosim_runtime::mirror_resource_to_presentation::<lunco_sysml::TwinSysmlAnalyses>(app);
    lunco_luncosim_runtime::mirror_documents_to_presentation::<lunco_sysml::SysmlDocument>(app);
    lunco_luncosim_runtime::forward_event_projection_to_presentation::<
        StampedTelemetryEvent,
        TelemetryEvent,
    >(
        app,
        |event, _| lunco_sysml_ui::is_verification_evidence(event).then(|| (**event).clone()),
        |world, event| lunco_sysml_ui::record_verification_evidence(world, &event),
    );
}

/// Feed the window's Modelica workbench from the simulation's engine: its
/// document replica, source-library, source-root load and resource state, the
/// experiment registry run results are read from, the engine's session, run and
/// notice messages, and the source-root events diagram projections wait on.
fn mirror_modelica_engine_to_presentation(app: &mut App) {
    use lunco_luncosim_runtime::{
        forward_message_to_presentation, mirror_documents_to_presentation,
        mirror_resource_to_presentation,
    };
    mirror_documents_to_presentation::<lunco_modelica_document::ModelicaDocument>(app);
    mirror_resource_to_presentation::<lunco_assets_runtime::library::LibraryLoadState>(app);
    mirror_resource_to_presentation::<lunco_modelica_source_roots::LibraryEditorIndexState>(app);
    mirror_resource_to_presentation::<lunco_modelica_source_roots::LibrarySettings>(app);
    mirror_resource_to_presentation::<lunco_modelica_source_roots::SourceRootLoadStatus>(app);
    mirror_resource_to_presentation::<lunco_modelica_source_roots::resources::ResourceContextHandle>(
        app,
    );
    // The window projects diagrams through the engine service the
    // simulation owns; the handle shares it, and only the simulation syncs it.
    mirror_resource_to_presentation::<lunco_modelica_core::engine_resource::ModelicaEngineHandle>(
        app,
    );
    mirror_resource_to_presentation::<lunco_experiments::ExperimentRegistry>(app);
    mirror_resource_to_presentation::<lunco_experiments::ExperimentOrigins>(app);
    // The simulation's USD projection generates these network documents; the
    // window's browser and model view list them from this copy.
    mirror_resource_to_presentation::<
        lunco_modelica_runtime::generated_source::GeneratedModelicaSources,
    >(app);
    forward_message_to_presentation::<lunco_modelica_runtime::ModelicaSessionStarted>(app);
    forward_message_to_presentation::<lunco_modelica_runtime::ModelicaNotice>(app);
    forward_message_to_presentation::<lunco_experiments::RunCompleted>(app);
    forward_message_to_presentation::<lunco_experiments::RunFailed>(app);
    forward_message_to_presentation::<lunco_experiments::RunCancelled>(app);
    forward_message_to_presentation::<lunco_experiments::ExperimentRemoved>(app);
    lunco_luncosim_runtime::forward_event_to_presentation::<
        lunco_modelica_api::untitled::ScratchModelCreated,
    >(app);
    lunco_luncosim_runtime::forward_event_to_presentation::<
        lunco_modelica_api::load::ModelicaDocumentLoaded,
    >(app);
    lunco_luncosim_runtime::forward_event_to_presentation::<
        lunco_modelica_api::load::ModelicaDocumentLoadFailed,
    >(app);
    // Diagram projections the window starts wait on source roots that the
    // simulation admits and its engine sync loads.
    lunco_luncosim_runtime::forward_event_to_presentation::<
        lunco_modelica_core::engine_resource::SourceRootChanged,
    >(app);
    lunco_luncosim_runtime::forward_event_to_presentation::<
        lunco_modelica_api::source_roots::ModelicaSourceRootsRejected,
    >(app);
}

/// Move the window's playhead as `ControlAnimation` moved the simulation's: the
/// shared animation preview, or the clock of one object.
fn present_animation_control(
    world: &mut World,
    (target, command): (
        Option<lunco_core::GlobalEntityId>,
        lunco_time::ControlAnimation,
    ),
) {
    let domain = match target {
        Some(id) => world
            .resource::<lunco_core::GlobalEntityIndex>()
            .resolve(&id),
        None => world
            .get_resource::<lunco_time::AnimationPreview>()
            .map(|preview| preview.domain),
    };
    // The simulation reports an unusable command; it changed nothing there.
    if let Some(domain) = domain
        && let Some(mut playback) = world.get_mut::<lunco_time::Playback>(domain)
        && let Err(error) = lunco_time::apply_control_animation(&mut playback, &command)
    {
        debug!("[window] ControlAnimation: {error}");
    }
}

/// Light updates the simulation received, in order. One that writes the
/// scene's lights waits until the window has projected them; the scene's
/// teardown retires it.
#[derive(Resource, Default)]
struct WindowLightUpdates(Vec<lunco_environment::SetEnvironmentLight>);

impl lunco_core::SceneResource for WindowLightUpdates {}

fn apply_window_light_updates(world: &mut World) {
    let settled = match world.run_system_cached(lunco_environment::scene_lighting_settled) {
        Ok(settled) => settled,
        Err(error) => {
            warn!("[window] SetEnvironmentLight: {error}");
            false
        }
    };
    let ready: Vec<_> = world
        .resource_mut::<WindowLightUpdates>()
        .0
        .extract_if(.., |update| settled || !update.updates_scene_lights())
        .collect();
    for command in ready {
        match world.run_system_cached_with(lunco_environment::update_environment_light, command) {
            Ok(Ok(_)) => {}
            Ok(Err(message)) => warn!("[window] SetEnvironmentLight: {message}"),
            Err(error) => warn!("[window] SetEnvironmentLight: {error}"),
        }
    }
}

fn build_split_window_app(
    render_profile: LunCoSimRenderProfile,
    mut link: lunco_luncosim_runtime::PresentationLink,
    initial_scene: Option<String>,
) -> std::io::Result<App> {
    let mut app = App::new();
    // Before any plugin registers command handlers: this World routes the
    // simulation-owned ones.
    link.install_route(&mut app);
    lunco_assets_runtime::register_lunco_asset_sources(
        &mut app,
        lunco_assets_core::TwinRoots::default(),
    )?;
    app.add_plugins(default_plugins_with_profile(false, render_profile)?);
    lunco_assets_runtime::register_lunco_asset_types(&mut app);
    app.add_plugins(lunco_luncosim_core::log_dedup::LogDedupPlugin);
    if render_profile == LunCoSimRenderProfile::Fast {
        app.insert_resource(lunco_render_bevy::RenderProfile::Fast);
    }
    app.add_plugins(lunco_render_bevy::LuncoRenderPlugin);
    app.add_plugins(lunco_render_api::RenderApiQueriesPlugin);
    // The renderer follows the active Twin's settings the simulation mirrors.
    crate::render_settings::register(&mut app);
    lunco_luncosim_runtime::add_presentation(&mut app, link);
    {
        use lunco_core::AppSceneExt;
        app.init_scene_resource::<WindowLightUpdates>().add_systems(
            Update,
            apply_window_light_updates
                .run_if(|updates: Res<WindowLightUpdates>| !updates.0.is_empty()),
        );
    }
    // The window samples authored `timeSamples` animation itself; bodies keep
    // the poses the simulation snapshot mirrors.
    app.add_plugins((
        lunco_usd_bevy_runtime::UsdVisualPlugin,
        lunco_usd_bevy_runtime::UsdAnimationPlugin,
        lunco_usd_bevy_runtime::UsdSkelPlugin,
    ));
    // Wheel meshes mount on their geometry-basis child once their prims are
    // projected here, after a projected body takes its simulated pose again;
    // raycast wheels then roll, steer and travel from the snapshot's axle rows.
    app.add_systems(
        Update,
        (
            lunco_usd_sim::mount_presented_wheel_visuals,
            lunco_usd_sim::steer_presented_raycast_wheels,
            lunco_usd_sim::wheel_parts::mark_wheel_parts,
            lunco_usd_sim::wheel_parts::pose_wheel_parts,
        )
            .chain()
            .after(lunco_luncosim_runtime::ProjectedBodyPoses),
    );
    app.insert_resource(ClearColor(Color::srgb_u8(0x1a, 0x1a, 0x1a)));
    app.insert_resource(bevy::light::GlobalAmbientLight {
        brightness: 0.0,
        ..Default::default()
    });
    // The avatar camera stack reads the local gravity field, which the window
    // World derives from the simulation's mirrored `Gravity`.
    app.add_plugins(lunco_celestial_spatial::GravityPlugin);
    // The window builds, places and lights the celestial scene from the
    // clock it follows: the simulation's mirrored mission clock and the tick
    // of each snapshot it presents. The interactive camera owns the view.
    app.insert_resource(lunco_celestial_spatial::CelestialConfig {
        spawn_observer_camera: false,
    });
    app.add_plugins((
        lunco_celestial_ephemeris::EphemerisPlugin,
        lunco_usd_sim_celestial::CelestialProjectionPlugin,
        lunco_celestial_spatial::CelestialScenePlugin,
        lunco_environment::EnvironmentLightingPlugin,
        lunco_usd_sim::AuthoredSunPlugin,
    ));
    // The window resolves the scene's materials and draws the live shader
    // values and screen-constant markers the simulation drives.
    app.add_plugins((
        lunco_usd_sim_shader::UsdShaderPlugin,
        lunco_usd_sim_shader::ports::ShaderLivePresentationPlugin,
        lunco_usd_bevy_scene_ports::ScenePropertyPresentationPlugin,
        lunco_usd_sim::ScreenConstantMarkerPlugin,
    ));
    // The window draws the rocks the simulation scatters, from the same
    // deterministic placements; their bodies stay in the simulation.
    app.add_plugins(lunco_terrain_surface::TerrainScatterPlugin {
        products: lunco_terrain_surface::TerrainScatterProducts::Visuals,
    });
    // This World owns the window and its devices: it serves injected window
    // input and sends the local user's held intents to the simulation.
    app.add_plugins((
        lunco_controller::WindowInputPlugin,
        lunco_controller::LocalIntentPresenterPlugin,
    ));
    crate::camera::install_interactive_camera(&mut app);
    // Simulation scripts ask for viewport rays and the pivot view of the
    // scene camera this World shows.
    lunco_avatar_camera::present_scene_camera_to_simulation(&mut app);
    // A user can look through another connected user's camera.
    lunco_avatar_camera::present_followed_user_view(&mut app);
    // Scripts read the active camera from the simulation's camera status.
    lunco_usd_bevy_camera::camera_switch::present_camera_selection_to_simulation(&mut app);
    // This World presents the scene: it applies the scene view writes
    // (visibility, colours, billboard text) the simulation forwards.
    app.add_plugins(lunco_scene_commands::scene_view::SceneViewPlugin);
    // Presentation hooks such as `camera.scene_avatar` run in this World
    // with its own application policy set; scenario scripts stay in the
    // simulation.
    app.add_plugins(lunco_scripting_rhai_world::policy::ApplicationPolicyPlugin);
    // The Twin's authored policies apply to this World's presentation seams.
    lunco_luncosim_runtime::install_presentation_policy_projection(&mut app);
    // Window panels read a replica of the simulation's USD documents. The
    // replica publishes its own open/change/close events, and the editor
    // previews shown here project their documents here.
    app.init_resource::<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>()
        .add_systems(
            Update,
            lunco_doc_bevy::drain_document_events::<lunco_usd_document::document::UsdDocument>,
        )
        .add_plugins(lunco_usd_bevy_runtime_core::UsdPreviewProjectionPlugin);
    // Status reporting reads replicas of the simulation's scene transitions
    // and terrain build.
    app.init_resource::<lunco_core::SceneTransitionCoordinator>()
        .init_resource::<lunco_terrain_surface::TerrainGenStatus>();
    // The Behaviour Editor reads a replica of the simulation's scripts.
    app.init_resource::<lunco_scripting::ScriptRegistry>()
        .init_resource::<lunco_doc_bevy::DocumentDiagnostics>();
    // The browser page hides its loading card once this window has drawn.
    app.add_plugins(lunco_web::WebReadyPlugin);
    // The workbench, which also sets the window's presentation contract.
    app.add_plugins(crate::LunCoSimUiPlugin {
        config: crate::LunCoSimUiConfig {
            product_version: lunco_luncosim_core::PRODUCT_VERSION,
            git_sha: lunco_luncosim_core::GIT_SHA,
            repository_url: lunco_luncosim_core::REPOSITORY_URL,
            initial_scene,
        },
    });
    // Lunica's panels present the simulation's Modelica engine from its
    // mirrored documents, experiments and forwarded run edges, and edit
    // through routed commands.
    app.init_resource::<lunco_doc_bevy::DocumentRegistry<lunco_modelica_document::ModelicaDocument>>()
        .add_systems(
            Update,
            lunco_doc_bevy::drain_document_events::<lunco_modelica_document::ModelicaDocument>,
        )
        .init_resource::<lunco_assets_runtime::library::LibraryLoadState>()
        .init_resource::<lunco_modelica_source_roots::LibraryEditorIndexState>()
        .init_resource::<lunco_modelica_source_roots::resources::ResourceContextHandle>()
        .init_resource::<lunco_experiments::ExperimentRegistry>()
        .init_resource::<lunco_experiments::ExperimentOrigins>()
        .add_message::<lunco_modelica_runtime::ModelicaSessionStarted>()
        .add_message::<lunco_modelica_runtime::ModelicaNotice>()
        .add_message::<lunco_experiments::RunCompleted>()
        .add_message::<lunco_experiments::RunFailed>()
        .add_message::<lunco_experiments::RunCancelled>()
        .add_message::<lunco_experiments::ExperimentRemoved>();
    app.add_plugins(lunco_modelica_ui::ModelicaWorkbenchPlugin);
    #[cfg(feature = "package-icons")]
    app.insert_resource(crate::WindowIconBytes(crate::window_icon_bytes()));
    crate::render_shutdown::install(&mut app);
    // This World draws the view, so it owns the view's first complete frame,
    // which keeps the main view covered until it is drawn.
    app.add_plugins(lunco_readiness::presentation::PresentationReadinessPlugin);
    crate::interface_format::install(&mut app);
    crate::viewport_readiness::install(&mut app);
    // This World renders the frames `EnginePerformance` reports.
    if !app.is_plugin_added::<bevy::diagnostic::FrameTimeDiagnosticsPlugin>() {
        app.add_plugins(bevy::diagnostic::FrameTimeDiagnosticsPlugin::default());
    }
    app.add_plugins(lunco_core_runtime::EngineHealthPlugin);
    app.add_plugins(lunco_luncosim_exposures::PresentationExposuresPlugin);
    app.init_resource::<lunco_api::ApiQueryRegistry>();
    app.world_mut()
        .resource_mut::<lunco_api::ApiQueryRegistry>()
        .register(lunco_api::queries::EnginePerformanceProvider);
    crate::interface_timings::install(&mut app);
    // This World holds every exposure surface: the ones the simulation
    // mirrors and the presentation facts it publishes.
    app.world_mut()
        .resource_mut::<lunco_api::ApiQueryRegistry>()
        .register(lunco_api::queries::ReadExposuresProvider);
    // The cameras a user looks through, a supplied avatar's included, are here.
    app.world_mut()
        .resource_mut::<lunco_api::ApiQueryRegistry>()
        .register(lunco_usd_sim_cosim_api::SceneCameraAuditProvider);
    // Terrain tiles stream from the surface the simulation built; the
    // application's status, environment and horizon projections run here.
    lunco_luncosim_presentation::register(&mut app);
    // The simulation routes what this World serves once it is built, and the
    // simulation starts after it.
    lunco_api::publish_window_served(app.world()).map_err(std::io::Error::other)?;
    Ok(app)
}

#[cfg(not(target_family = "wasm"))]
fn build_offscreen_app(
    render_profile: LunCoSimRenderProfile,
    startup_scene: Option<String>,
) -> std::io::Result<App> {
    let mut app = App::new();
    // Register every LunCo asset source (lunco:// and twin://) +
    // the shared `TwinRoots` resource in ONE shared place (`lunco-assets-core`), so all
    // binaries get identical schemes. MUST run before `DefaultPlugins`/`AssetPlugin`
    // snapshots the source registry.
    lunco_assets_runtime::register_lunco_asset_sources(
        &mut app,
        lunco_assets_core::TwinRoots::default(),
    )?;
    let plugins = default_plugins_with_profile(true, render_profile)?;
    app.add_plugins(plugins);
    lunco_assets_runtime::register_lunco_asset_types(&mut app);
    // Flushes the WARN/ERROR dedup counters the `LogPlugin` filter accumulates.
    app.add_plugins(lunco_luncosim_core::log_dedup::LogDedupPlugin);
    if let Some(limit) = slow_spans::threshold() {
        app.insert_resource(slow_spans::FrameClock { limit, last: None });
        app.add_systems(First, slow_spans::report_slow_frames);
    }
    {
        if render_profile == LunCoSimRenderProfile::Fast {
            app.insert_resource(lunco_render_bevy::RenderProfile::Fast);
            info!("[render] fast profile enabled");
        }
        app.add_plugins(lunco_render_bevy::LuncoRenderPlugin);
        app.add_plugins(lunco_render_api::RenderApiQueriesPlugin);
    }
    app.add_plugins(LunCoSimSimulationPlugin);
    // Render geometry is presentation: headless hosts project the same USD
    // structure and appearance intent without meshes.
    app.add_plugins(lunco_usd_bevy_runtime::UsdVisualPlugin);
    // Match the workbench theme's backdrop so the window's first-frame clear
    // lines up with egui's panel fill (no hairline at panel boundaries under
    // non-integer DPRs).
    app.insert_resource(ClearColor(Color::srgb_u8(0x1a, 0x1a, 0x1a)));
    // The simulation projects its mounted scene; the editor previews live in
    // the window World, which projects their documents itself.
    app.insert_resource(lunco_usd_bevy_runtime_core::DocumentProjectionScope::Scenes);
    app.add_plugins(LunCoSimRuntimePlugin {
        headless: false,
        presentation: SimulationPresentation::None,
        startup_scene,
    });
    app.add_plugins(lunco_controller::WindowInputPlugin);
    crate::render_settings::register(&mut app);
    // Provisioning is an explicit application capability. The shared core
    // installs only the lightweight registry/discovery plugin, so headless and
    // server compositions do not inherit native HTTP/archive/image workers
    // unless they ask for them (`luncosim --no-ui --datasets`).
    lunco_luncosim_runtime::install_dataset_provisioning(&mut app);
    // Scene-wide ambient fill is a presentation concern. Keep the resource on
    // the GUI edge so the shared simulation core has no dependency on Bevy's
    // light/render feature family.
    app.insert_resource(bevy::light::GlobalAmbientLight {
        brightness: 0.0,
        ..Default::default()
    });
    lunco_luncosim_presentation::register(&mut app);
    Ok(app)
}

/// Construct the luncosim's primary window for the custom workbench chrome.
///
/// The workbench owns the edge hit testing for undecorated Windows/Linux
/// windows. It delegates the actual OS gesture to winit, which requires this
/// window to remain resizable.
fn luncosim_window(
    title: String,
    present_mode: bevy::window::PresentMode,
    vertical: bool,
    render_profile: LunCoSimRenderProfile,
) -> Window {
    let mut window = Window {
        // On wasm, attach to the `#bevy` canvas and mirror its CSS size.
        #[cfg(target_arch = "wasm32")]
        canvas: Some("#bevy".to_string()),
        #[cfg(target_arch = "wasm32")]
        fit_canvas_to_parent: true,
        present_mode,
        // Centralized merged-titlebar chrome + persisted geometry.
        ..lunco_workbench_window::restored_window(title)
    };
    if render_profile == LunCoSimRenderProfile::Fast {
        // A smaller default framebuffer is the largest predictable saving on
        // integrated GPUs. The user can still resize the window; the profile does
        // not alter authored scene units or simulation precision.
        window.resolution = bevy::window::WindowResolution::new(960, 540);
    } else if vertical {
        window.resolution = bevy::window::WindowResolution::new(540, 960);
    }
    // Standard launches retain the geometry restored by the window owner.
    // Keep the OS application identity aligned with the generated desktop
    // entry and icon name.
    window.name = Some("luncosim".to_string());
    // `merged_titlebar_window` removes Windows' native frame, so the workbench
    // supplies edge-resize hit testing and forwards it to winit with
    // `start_drag_resize`. That API only accepts a resizable window; disabling
    // it makes the custom resize path invalid and can leave DX12's swap chain in
    // use during a ResizeBuffers reconfiguration.
    window.resizable = true;
    window
}

#[cfg(test)]
mod window_tests {
    use super::{LunCoSimRenderProfile, luncosim_window};

    #[test]
    fn custom_chrome_window_remains_resizable() {
        let window = luncosim_window(
            "luncosim test".to_string(),
            bevy::window::PresentMode::Fifo,
            false,
            LunCoSimRenderProfile::Standard,
        );

        assert!(
            window.resizable,
            "the workbench delegates border drags to winit, which requires a resizable window"
        );
    }
}

/// Build the Bevy plugin group for the windowed application shell.
///
/// The headless application group belongs to `lunco-luncosim-runtime`; keeping
/// this group here means the GUI shell is the only owner of renderer/window
/// configuration.
fn default_plugins_with_profile(
    offscreen: bool,
    render_profile: LunCoSimRenderProfile,
) -> std::io::Result<bevy::app::PluginGroupBuilder> {
    // Window title (advertises the `--api` port so side-by-side instances are
    // distinguishable) + present mode are windowed-only and must be known at
    // window-build time, so they're computed here rather than in the UI plugin.
    let (window_title, present_mode) = {
        let args: Vec<String> = std::env::args().collect();
        let vsync = args.iter().any(|a| a == "--vsync");
        // Networked side-by-side windows: one is ALWAYS unfocused, and an
        // unfocused window under `Fifo` (vsync) can block on present when the
        // compositor stops servicing it — which stalls the WHOLE update loop
        // (sim + netcode + the 20 Hz snapshot send), not just rendering. Use
        // non-blocking `Mailbox` while networked so the background window keeps
        // ticking at full rate.
        let networked = args.iter().any(|a| a == "--host" || a == "--connect");
        let mut api_port: Option<u16> = None;
        for i in 0..args.len() {
            if args[i] == "--api" {
                api_port = Some(lunco_api_contracts::DEFAULT_API_PORT);
                if i + 1 < args.len() {
                    if let Ok(p) = args[i + 1].parse::<u16>() {
                        api_port = Some(p);
                    }
                }
                break;
            }
        }
        let title = match api_port {
            Some(p) => format!("LunCoSim — Listening on {p}"),
            None => "LunCoSim".to_string(),
        };
        // Interactive rendering presents uncapped by default: Mailbox, which
        // the backend resolves to Immediate and then FIFO when unsupported.
        // `--vsync` opts into display-paced FIFO; networked windows never block
        // on present.
        let present = if vsync && !networked {
            bevy::window::PresentMode::Fifo
        } else {
            bevy::window::PresentMode::Mailbox
        };
        (title, present)
    };

    let mut task_pool_options = bevy::app::TaskPoolOptions::default();
    task_pool_options.max_total_threads = num_cpus::get_physical().max(1);
    task_pool_options.async_compute.min_threads = ASYNC_COMPUTE_MIN_THREADS;
    task_pool_options.compute.min_threads = COMPUTE_MIN_THREADS;

    let group = DefaultPlugins
        .set(bevy::pbr::PbrPlugin {
            // Avoid per-view GPU setup for interactive mesh-instance preparation.
            use_gpu_instance_buffer_builder: false,
            ..default()
        })
        .set(bevy::app::TaskPoolPlugin { task_pool_options })
        .set(AssetPlugin {
            file_path: lunco_assets_core::assets_dir_abs()?
                .to_string_lossy()
                .to_string(),
            // File watching is an interactive authoring capability. Offscreen
            // runs must be deterministic and must not allocate OS watcher
            // resources; scene tests and render capture use explicit paths. A
            // presentation is the exception: its surfaces are edited while the
            // film runs, and appear without a new start.
            watch_for_changes_override: Some(
                !offscreen || std::env::args().any(|arg| arg == "--presentation"),
            ),
            // Don't probe for `.meta` sidecars: we ship none, so every asset
            // load would otherwise fire a failed `<asset>.meta` fetch.
            meta_check: AssetMetaCheck::Never,
            ..default()
        })
        .set(bevy::log::LogPlugin {
            // Quieten third-party noise (Cranelift).
            filter: lunco_luncosim_core::default_log_filter(),
            custom_layer: |_app| Some(Box::new(lunco_luncosim_core::log_record::RecordLayer)),
            fmt_layer: |_app| {
                use bevy::log::tracing_subscriber::Layer;
                let fmt = lunco_luncosim_core::console::console_layer()
                    .and_then(crate::interface_timings::TimingLayer::default());
                // `LUNCO_SLOW_SPANS_MS=<ms>` reports every span busier than that, to find frame stalls.
                match slow_spans::threshold() {
                    Some(limit) => Some(Box::new(fmt.and_then(slow_spans::SlowSpans { limit }))),
                    None => Some(Box::new(fmt)),
                }
            },
            ..default()
        });
    // The page installed its own log (`run_gui`).
    #[cfg(target_family = "wasm")]
    let group = group.disable::<bevy::log::LogPlugin>();

    let vertical = std::env::args().any(|a| a == "--vertical");

    // Window/winit setup. Offscreen is windowless WITH a GPU; the default Bevy
    // render plugin renders surfaceless into the offscreen target image.
    // Host-neutral asset/task construction belongs to lunco-luncosim-core;
    // renderer-independent domain composition is installed by this host.
    let group = if offscreen {
        group
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: bevy::window::ExitCondition::DontExit,
                close_when_requested: false,
                ..default()
            })
            .disable::<bevy::winit::WinitPlugin>()
            .set(windowless_render_plugin())
    } else {
        group.set(render_plugin()).set(WindowPlugin {
            primary_window: Some(luncosim_window(
                window_title,
                present_mode,
                vertical,
                render_profile,
            )),
            ..default()
        })
    };
    Ok(group.build().disable::<TransformPlugin>())
}

/// Opt-in stall finder: with `LUNCO_SLOW_SPANS_MS=<ms>` set, every tracing span whose busy time (time between
/// its enters and exits) exceeds the threshold is printed to stderr with its parents, innermost first. Off, it
/// adds no layer.
mod slow_spans {
    use bevy::log::tracing_subscriber::{Layer, layer::Context, registry::LookupSpan};
    use bevy::platform::time::Instant;
    use std::time::Duration;

    pub(super) fn threshold() -> Option<Duration> {
        let ms: f64 = std::env::var("LUNCO_SLOW_SPANS_MS").ok()?.parse().ok()?;
        Some(Duration::from_secs_f64(ms / 1000.0))
    }

    /// Frame-to-frame time, for `[slow-frame]` reports beside the spans.
    #[derive(bevy::prelude::Resource)]
    pub(super) struct FrameClock {
        pub(super) limit: Duration,
        pub(super) last: Option<Instant>,
    }

    pub(super) fn report_slow_frames(mut clock: bevy::prelude::ResMut<FrameClock>) {
        let now = Instant::now();
        if let Some(last) = clock.last
            && now - last >= clock.limit
        {
            eprintln!("[slow-frame] {:.1} ms", (now - last).as_secs_f64() * 1000.0);
        }
        clock.last = Some(now);
    }

    pub(super) struct SlowSpans {
        pub(super) limit: Duration,
    }

    struct Busy {
        entered: Option<Instant>,
        total: Duration,
        /// The span's `name` field, which Bevy's per-system spans (feature `trace`) use for the system.
        label: Option<String>,
    }

    /// A span's label: its `name` field when it has one (Bevy's per-system spans), else every field as `k=v`.
    struct NameField(Option<String>);

    impl NameField {
        fn push(&mut self, field: &bevy::log::tracing::field::Field, value: String) {
            if field.name() == "name" {
                self.0 = Some(value);
                return;
            }
            let pair = format!("{}={value}", field.name());
            self.0 = Some(match self.0.take() {
                Some(previous) => format!("{previous} {pair}"),
                None => pair,
            });
        }
    }

    impl bevy::log::tracing::field::Visit for NameField {
        fn record_str(&mut self, field: &bevy::log::tracing::field::Field, value: &str) {
            self.push(field, value.to_owned());
        }

        fn record_debug(
            &mut self,
            field: &bevy::log::tracing::field::Field,
            value: &dyn std::fmt::Debug,
        ) {
            self.push(field, format!("{value:?}"));
        }
    }

    impl<S> Layer<S> for SlowSpans
    where
        S: bevy::log::tracing::Subscriber + for<'a> LookupSpan<'a>,
    {
        fn on_new_span(
            &self,
            attrs: &bevy::log::tracing::span::Attributes<'_>,
            id: &bevy::log::tracing::span::Id,
            ctx: Context<'_, S>,
        ) {
            if let Some(span) = ctx.span(id) {
                let mut label = NameField(None);
                attrs.record(&mut label);
                span.extensions_mut().insert(Busy {
                    entered: None,
                    total: Duration::ZERO,
                    label: label.0,
                });
            }
        }

        fn on_enter(&self, id: &bevy::log::tracing::span::Id, ctx: Context<'_, S>) {
            if let Some(span) = ctx.span(id)
                && let Some(busy) = span.extensions_mut().get_mut::<Busy>()
            {
                busy.entered = Some(Instant::now());
            }
        }

        fn on_exit(&self, id: &bevy::log::tracing::span::Id, ctx: Context<'_, S>) {
            let Some(span) = ctx.span(id) else { return };
            let mut extensions = span.extensions_mut();
            let Some(busy) = extensions.get_mut::<Busy>() else {
                return;
            };
            let Some(at) = busy.entered.take() else {
                return;
            };
            let run = at.elapsed();
            busy.total += run;
            // Bevy keeps one span per system and enters it on every run, so it never closes: report each slow run.
            if run >= self.limit
                && let Some(label) = &busy.label
            {
                eprintln!(
                    "[slow-run] {:.1} ms {}[{label}]",
                    run.as_secs_f64() * 1000.0,
                    span.name()
                );
            }
        }

        fn on_close(&self, id: bevy::log::tracing::span::Id, ctx: Context<'_, S>) {
            let Some(span) = ctx.span(&id) else { return };
            let total = span
                .extensions()
                .get::<Busy>()
                .map(|busy| busy.total)
                .unwrap_or_default();
            if total < self.limit {
                return;
            }
            let chain = span
                .scope()
                .map(|s| {
                    match s
                        .extensions()
                        .get::<Busy>()
                        .and_then(|busy| busy.label.clone())
                    {
                        Some(label) => format!("{}[{label}]", s.name()),
                        None => s.name().to_owned(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" < ");
            eprintln!("[slow-span] {:.1} ms {chain}", total.as_secs_f64() * 1000.0);
        }
    }
}

/// Scene view writes the simulation applied, with targets named by their
/// stable identity so the window can find its own entities.
struct PresentedSceneViews {
    origin: Option<lunco_core::CommandOrigin>,
    batches: Vec<(
        lunco_core::GlobalEntityId,
        Vec<lunco_scene_commands::scene_view::SceneViewWrite>,
    )>,
}

fn project_scene_views(
    applied: &lunco_scene_commands::scene_view::SceneViewsApplied,
    world: &World,
) -> Option<PresentedSceneViews> {
    let mut batches = Vec::with_capacity(applied.batches.len());
    for batch in &applied.batches {
        let Some(id) = world.get::<lunco_core::GlobalEntityId>(batch.target) else {
            warn!(
                "[window] scene view target {:?} has no stable identity; the window cannot show its writes",
                batch.target
            );
            continue;
        };
        batches.push((*id, batch.writes.clone()));
    }
    (!batches.is_empty()).then_some(PresentedSceneViews {
        origin: applied.origin.clone(),
        batches,
    })
}

fn apply_scene_views(world: &mut World, views: PresentedSceneViews) {
    let mut batches = Vec::with_capacity(views.batches.len());
    for (id, writes) in views.batches {
        let Some(target) = world
            .resource::<lunco_core::GlobalEntityIndex>()
            .resolve(&id)
        else {
            warn!("[window] scene view target {id:?} is not presented in the window");
            continue;
        };
        batches.push(lunco_scene_commands::scene_view::SceneViewBatch { target, writes });
    }
    if let Err(message) =
        lunco_scene_commands::scene_view::apply_writes(world, views.origin, batches)
    {
        warn!("[window] scene view writes rejected: {message}");
    }
}
