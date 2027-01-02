//! GPU-backed, windowless recording support for LunCoSim.
//!
//! This belongs to the application UI package because it is a presentation
//! concern: it creates an image target, gives it to the authored presentation
//! cameras in place of a window, and reports render-pipeline readiness to the
//! recorder. The shared
//! simulator core remains independent of this capture machinery.

use bevy::prelude::*;
use std::any::TypeId;

/// The GPU-backed windowless recording mode (`--offscreen`) uses the same
/// simulator plugins as a windowed run, but renders into an image target. The
/// render stack is real (wgpu device, render world, and visual plugins), but no
/// window opens: the scene renders into an offscreen target image sized by
/// `--record-size WxH` (default 1280x720, the same resolution as the windowed
/// app) and the offline recorder captures that image. Combined with
/// `--record-offline out.mp4 --record-frames N`, the process exits once the
/// recording drains.
///
/// The shared simulator core owns the headless server plugin; this module owns
/// only the GPU recording path.
#[cfg(feature = "api-transport")]
pub struct LunCoSimOffscreenPlugin;

#[cfg(feature = "api-transport")]
impl Plugin for LunCoSimOffscreenPlugin {
    fn build(&self, app: &mut App) {
        crate::camera::install_camera_realizations(app);
        // A windowless render is still a presentation host. The same authored
        // camera policy owns its initial selection and subsequent director/user
        // cuts. Unlike the interactive host, a recording requires authored
        // framing and does not provision a free-view avatar.
        app.world_mut()
            .resource_mut::<lunco_usd_bevy_camera::camera_switch::CameraContractStatus>()
            .required = true;
        // The trail has no egui or picking dependency, but it is still part of
        // the rendered presentation and must be present in offscreen captures.
        app.add_plugins(lunco_luncosim_edit_ui::ui::VehicleTrailPlugin);
        app.add_plugins(lunco_luncosim_edit_ui::script_tools::UsdCurveViewPlugin);

        // The workspace session (WorkspaceResource + journal persistence) —
        // the GUI gets this from `WorkbenchPlugin`, which this mode skips.
        // `setup_luncosim`'s twin-load path panics without it.
        app.add_plugins(lunco_workspace::WorkspacePlugin);

        // Recording owns its deterministic clock. Do not inherit a persisted
        // editor cadence (especially the scene-test EXACT setting), which
        // makes the expensive celestial cluster solve on every evaluation.
        app.insert_resource(lunco_celestial_spatial::cadence::CelestialCadenceSettings::default());

        // Presentation commands remain part of the scenario command surface
        // without the egui workbench.
        app.add_plugins(lunco_theme::ThemePlugin);
        app.add_plugins(lunco_workbench::theme_command::ThemeCommandPlugin);
        lunco_input_ui::register_input_overlay_commands(app);

        // There is no workbench. The runtime UI is Bevy UI, drawn into the
        // same image as the authored scene camera;
        // install the shared HUI/Flair exposure layer so film HUDs are
        // captured as pixels rather than remaining editor-only overlays.
        // Offscreen has no WorkbenchPlugin to install the shared pointer gate,
        // but the generic runtime-UI bridge still records authored hit regions.
        app.init_resource::<lunco_workbench_core::scene_pick::ScenePickGate>();
        crate::add_runtime_ui_layer(app);
        app.insert_resource(crate::ui::PictureInterface::from_launch(true));
        // Labels authored on prims (`lunco:billboard`), in stills and takes that
        // show the interface.
        crate::offscreen_labels::install(app);
        #[cfg(not(target_arch = "wasm32"))]
        crate::ui::dataset_provisioning::install_offscreen(app);

        // The offline recorder itself. The window gets it from
        // `WorkbenchPlugin`, which this mode does not have.
        app.add_plugins(lunco_status_core::status_bus::StatusBusPlugin);
        app.add_plugins(lunco_capture::screenshot::ScreenshotPlugin);

        // GPU health and presentation recovery, which the window gets from
        // `WorkbenchPlugin`. A lost device or a persistent GPU failure becomes
        // a presentation fault here too, and that fault ends a take with its
        // reason and an error exit instead of leaving it to a panic.
        lunco_render_recovery::install_wgpu_error_handler(app);
        app.add_systems(
            lunco_core::SceneTeardown,
            lunco_render_recovery::reset_render_recovery,
        );

        // No winit event loop, so tick the app ourselves, without a wait. A
        // take is not paced by this loop: `drive_offline_clock` grants the
        // simulation one step per picture, the capture image is drawn only in
        // the frame that requests a picture, and that frame waits for the card
        // (`lunco_capture::screenshot`). The frames in between draw nothing.
        app.add_plugins(bevy::app::ScheduleRunnerPlugin::run_loop(
            std::time::Duration::ZERO,
        ));

        // One-shot contract: when the recording fully drains (frames delivered,
        // saves done, video trailer written), exit the process.
        app.insert_resource(lunco_capture::screenshot::ExitAfterRecording);

        // Nothing interactive is drawn here: an update may wait for a
        // co-simulated model's receipt.
        #[cfg(not(target_arch = "wasm32"))]
        app.init_resource::<lunco_luncosim_simulation::HostAwaitsReceipts>();

        app.add_systems(Startup, setup_offscreen_target);
        app.add_systems(
            PostUpdate,
            retarget_cameras_to_offscreen.before(lunco_viewport_core::SceneViewportSet::Reconcile),
        );
        // Keep the windowless render contract observable at the render boundary: the main world
        // cannot know whether visibility and phase binning actually admitted a mesh. The render
        // acknowledgement is consumed by the recorder before it starts virtual time.
        if let Some(render_app) = app.get_sub_app_mut(bevy::render::RenderApp) {
            render_app.init_resource::<lunco_capture::screenshot::OfflineRenderReadiness>();
            render_app.init_resource::<OffscreenCaptureTargetId>();
            render_app.add_systems(
                bevy::render::ExtractSchedule,
                copy_offscreen_render_readiness_to_main_world,
            );
            render_app.add_systems(
                bevy::render::Render,
                report_offscreen_render_view.in_set(bevy::render::RenderSystems::Prepare),
            );
        }

        info!(
            "[offscreen] GPU-full windowless recording mode: no window, scene renders to an offscreen target"
        );
    }
}

#[cfg(feature = "api-transport")]
fn report_offscreen_render_view(
    cameras: Query<(
        Entity,
        &bevy::render::camera::ExtractedCamera,
        Option<&bevy::render::view::ExtractedView>,
        Option<&bevy::render::view::visibility::RenderVisibleEntities>,
    )>,
    phases: crate::viewport_readiness::ViewPhases,
    target: Res<OffscreenCaptureTargetId>,
    mut readiness: ResMut<lunco_capture::screenshot::OfflineRenderReadiness>,
    mut ready_reported: Local<bool>,
) {
    *readiness = Default::default();
    let Some(target) = target.0 else { return };
    for (_entity, camera, view, visible) in &cameras {
        let is_capture_view = matches!(
            camera.output_mode,
            bevy::camera::CameraOutputMode::Write { .. }
        ) && matches!(camera.target.as_ref(), Some(bevy::camera::NormalizedRenderTarget::Image(image)) if image.handle.id() == target);
        let Some(view) = view.filter(|_| is_capture_view) else {
            continue;
        };
        let visible_meshes = visible
            .and_then(|visible| visible.classes.get(&TypeId::of::<bevy::mesh::Mesh3d>()))
            .map_or(0, |class| {
                class.entities_cpu_culling.len() + class.entities_gpu_culling.len()
            });
        let phase = phases.readiness(view);
        let (opaque_items, alpha_mask_items, transparent_items, transmissive_items) = (
            phase.opaque,
            phase.alpha_mask,
            phase.transparent,
            phase.transmissive,
        );
        // A view of the sky alone has no item. The pipeline of its background
        // is then the one to wait for.
        let pipelines_ready =
            phase.pipelines_ready && (phase.items() > 0 || !phases.any_pipeline_waits());
        *readiness = lunco_capture::screenshot::OfflineRenderReadiness {
            camera: Some(view.retained_view_entity.main_entity.id()),
            target: Some(target),
            visible_meshes,
            opaque_items,
            alpha_mask_items,
            transparent_items,
            transmissive_items,
            pipelines_ready,
        };
        if !*ready_reported && pipelines_ready {
            info!(
                "[offscreen] capture view pipelines ready: main={:?} visible={visible_meshes} opaque={opaque_items} masked={alpha_mask_items} transparent={transparent_items} transmissive={transmissive_items}",
                view.retained_view_entity.main_entity
            );
            *ready_reported = true;
        }
    }
}

#[cfg(feature = "api-transport")]
#[derive(Resource, Default)]
struct OffscreenCaptureTargetId(Option<AssetId<Image>>);

/// Copy the previous render-frame acknowledgement into the main world during
/// extraction. `MainWorld` is available at this boundary, while render-phase
/// bins are only available later in `RenderSystems::Prepare`; the two systems
/// therefore form one explicit one-frame handoff rather than observing a main
/// world approximation of render participation.
#[cfg(feature = "api-transport")]
fn copy_offscreen_render_readiness_to_main_world(
    mut main_world: ResMut<bevy::render::MainWorld>,
    readiness: Res<lunco_capture::screenshot::OfflineRenderReadiness>,
    mut target: ResMut<OffscreenCaptureTargetId>,
) {
    target.0 = main_world
        .get_resource::<lunco_capture::screenshot::OfflineCaptureTarget>()
        .map(|target| target.0.id());
    if let Some(mut main_readiness) =
        main_world.get_resource_mut::<lunco_capture::screenshot::OfflineRenderReadiness>()
    {
        *main_readiness = if readiness.target == target.0 {
            *readiness
        } else {
            Default::default()
        };
    }
}

/// Create the offscreen render-target image and expose it to the recorder as
/// [`lunco_capture::screenshot::OfflineCaptureTarget`].
#[cfg(feature = "api-transport")]
fn setup_offscreen_target(
    mut images: ResMut<Assets<bevy::image::Image>>,
    mut exit: bevy::ecs::message::MessageWriter<bevy::app::AppExit>,
    mut commands: Commands,
) {
    let args: Vec<String> = std::env::args().collect();
    let (width, height, scale) = match parse_record_size(&args)
        .and_then(|(width, height)| Ok((width, height, parse_record_scale(&args)?)))
    {
        Ok(asked) => asked,
        Err(error) => {
            error!("[offscreen] {error}");
            exit.write(bevy::app::AppExit::error());
            return;
        }
    };
    let mut image = bevy::image::Image::new_target_texture(
        width,
        height,
        bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
        None,
    );
    // `new_target_texture` sets RENDER_ATTACHMENT|TEXTURE_BINDING|COPY_DST;
    // the screenshot readback additionally copies OUT of the texture.
    image.texture_descriptor.usage |= bevy::render::render_resource::TextureUsages::COPY_SRC;
    let handle = images.add(image);
    info!("[offscreen] render target {width}x{height} (override with --record-size WxH)");
    // This host has no operator whose interface scale would set it.
    commands.insert_resource(bevy::ui::UiScale(scale));
    commands.insert_resource(lunco_capture::screenshot::OfflineCaptureTarget(handle));
}

/// Give the authored presentation cameras the capture image in place of the
/// window this host does not have. Each draws the image itself when it is the
/// selected camera, as it would draw a window, and holds the same view lease
/// (`SceneViewDemand` of the main viewport). The lease on the exact image
/// keeps ordinary observation images out of this presentation contract.
///
/// This host changes only where a camera draws. The camera's format (samples,
/// HDR, bloom, tone mapping) is that of its look, which
/// `lunco_render_bevy::scene_camera` owns, so a take looks as the window does:
/// the camera draws its own HDR texture and Bevy's upscaling pass converts the
/// finished picture to the 8-bit capture image, as it does for a window.
#[cfg(feature = "api-transport")]
fn retarget_cameras_to_offscreen(
    target: Option<Res<lunco_capture::screenshot::OfflineCaptureTarget>>,
    mut cameras: Query<
        (
            Entity,
            &bevy::camera::RenderTarget,
            Option<&mut bevy::camera::Projection>,
            Option<&lunco_usd_bevy_camera::camera_switch::OffscreenPresentationLease>,
        ),
        With<lunco_render::SceneCamera>,
    >,
    mut commands: Commands,
) {
    use lunco_usd_bevy_camera::camera_switch::OffscreenPresentationLease;
    let Some(target) = target else { return };
    let lease = OffscreenPresentationLease(target.0.clone().into());
    for (entity, rt, projection, previous) in &mut cameras {
        let owned = previous.is_some_and(|owner| owner.matches_target(rt));
        if !matches!(*rt, bevy::camera::RenderTarget::Window(_)) && !owned {
            if previous.is_some() {
                commands
                    .entity(entity)
                    .try_remove::<OffscreenPresentationLease>();
            }
            continue;
        }
        if previous != Some(&lease) || !lease.matches_target(rt) {
            commands.entity(entity).try_insert((
                bevy::camera::RenderTarget::Image(lease.0.clone()),
                lease.clone(),
            ));
            // Bevy's camera_system reacts to projection, target asset events
            // and viewport changes rather than RenderTarget component ticks.
            // Recompute physical target metadata at this retarget boundary.
            if let Some(mut projection) = projection {
                projection.set_changed();
            }
        }
    }
}

/// Parse `--record-scale F`: how large the interface is drawn, 1 without the
/// option. Anything but a positive number is an error.
#[cfg(feature = "api-transport")]
pub(crate) fn parse_record_scale(args: &[String]) -> Result<f32, String> {
    let Some(at) = args.iter().rposition(|arg| arg == "--record-scale") else {
        return Ok(1.0);
    };
    let value = args.get(at + 1).map(String::as_str).unwrap_or_default();
    value
        .parse::<f32>()
        .ok()
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .ok_or_else(|| {
            format!("`--record-scale` needs a positive number, such as 1.5, got `{value}`")
        })
}

/// Parse `--record-size WxH`: the size of the offscreen target in pixels.
/// Without the option it is 1280x720, the resolution the windowed luncosim
/// authors for its window (see `default_plugins`), so offscreen recordings
/// match windowed ones. A value that is not two positive whole numbers is an
/// error; no other size stands in for it.
#[cfg(feature = "api-transport")]
pub(crate) fn parse_record_size(args: &[String]) -> Result<(u32, u32), String> {
    let mut size = (1280, 720);
    let mut index = 0;
    while index < args.len() {
        if args[index] != "--record-size" {
            index += 1;
            continue;
        }
        index += 1;
        let value = args.get(index).map(String::as_str).unwrap_or_default();
        size = value
            .split_once('x')
            .and_then(|(width, height)| {
                Some((
                    width.trim().parse::<u32>().ok()?,
                    height.trim().parse::<u32>().ok()?,
                ))
            })
            .filter(|(width, height)| *width > 0 && *height > 0)
            .ok_or_else(|| {
                format!(
                    "`--record-size` needs a size in pixels as WxH, such as 1920x1080, got `{value}`"
                )
            })?;
        index += 1;
    }
    Ok(size)
}

#[cfg(all(test, feature = "api-transport"))]
mod tests {
    use super::{parse_record_scale, parse_record_size, retarget_cameras_to_offscreen};
    use bevy::camera::{Camera3d, Hdr, RenderTarget};
    use bevy::post_process::bloom::Bloom;
    use bevy::prelude::*;

    /// The host moves a window camera to the capture image and leaves the
    /// format of its look alone.
    #[test]
    fn a_retargeted_camera_keeps_the_format_of_its_look() {
        let mut app = App::new();
        let image = Handle::<Image>::default();
        app.insert_resource(lunco_capture::screenshot::OfflineCaptureTarget(
            image.clone(),
        ))
        .add_systems(Update, retarget_cameras_to_offscreen);
        let camera = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                lunco_render::SceneCamera::default(),
                RenderTarget::default(),
                Msaa::Sample4,
                Hdr,
                Bloom::NATURAL,
            ))
            .id();
        app.update();
        app.update();
        let camera = app.world().entity(camera);
        assert!(matches!(
            camera.get::<RenderTarget>(),
            Some(RenderTarget::Image(target)) if target.handle == image
        ));
        assert!(camera.contains::<Hdr>() && camera.contains::<Bloom>());
        assert_eq!(camera.get::<Msaa>(), Some(&Msaa::Sample4));
    }

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn record_scale_is_parsed_or_refused() {
        assert_eq!(parse_record_scale(&args(&["luncosim"])), Ok(1.0));
        assert_eq!(
            parse_record_scale(&args(&["luncosim", "--record-scale", "1.5"])),
            Ok(1.5)
        );
        for bad in ["0", "-1", "NaN", "wide", ""] {
            let error = parse_record_scale(&args(&["luncosim", "--record-scale", bad]))
                .expect_err("a bad scale is refused");
            assert!(error.contains("--record-scale"), "{bad:?}: {error}");
        }
    }

    #[test]
    fn record_size_is_parsed_or_refused() {
        assert_eq!(parse_record_size(&args(&["luncosim"])), Ok((1280, 720)));
        assert_eq!(
            parse_record_size(&args(&["luncosim", "--record-size", "1920x1080"])),
            Ok((1920, 1080))
        );
        for bad in [
            vec!["luncosim", "--record-size"],
            vec!["luncosim", "--record-size", "1920"],
            vec!["luncosim", "--record-size", "1920x"],
            vec!["luncosim", "--record-size", "0x720"],
            vec!["luncosim", "--record-size", "wide"],
            vec!["luncosim", "--record-size", "1920*1080"],
            vec!["luncosim", "--record-size", "--offscreen"],
        ] {
            let error = parse_record_size(&args(&bad)).expect_err("a bad size is refused");
            assert!(error.contains("--record-size"), "{bad:?}: {error}");
        }
    }
}
