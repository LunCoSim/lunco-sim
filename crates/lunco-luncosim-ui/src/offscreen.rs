//! GPU-backed, windowless recording support for LunCoSim.
//!
//! This belongs to the application UI package because it is a presentation
//! concern: it creates an image target, mirrors the authored presentation
//! camera, and reports render-pipeline readiness to the recorder. The shared
//! simulator core remains independent of this capture machinery.

use bevy::prelude::*;
use big_space::prelude::*;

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

        // `CloseWindow` is a presentation intent in the shared recording
        // script. Offscreen has no OS window; the recorder's drained-state
        // exit owns process lifetime, so acknowledge this explicit intent
        // through the shared scenario-command policy instead of advertising a
        // window command whose semantics would terminate before the video
        // trailer is written.
        app.insert_resource(lunco_scripting_bridge_core::IgnoredScenarioCommands::new([
            "CloseWindow",
        ]));

        // Recording owns its deterministic clock. Do not inherit a persisted
        // editor cadence (especially the scene-test EXACT setting), which
        // makes the expensive celestial cluster solve on every evaluation.
        app.insert_resource(lunco_celestial_spatial::cadence::CelestialCadenceSettings::default());

        // Presentation commands remain part of the scenario command surface
        // without requiring the egui workbench in an offscreen run.
        app.add_plugins(lunco_theme::ThemePlugin);
        app.add_plugins(lunco_workbench::theme_command::ThemeCommandPlugin);
        lunco_input_ui::register_input_overlay_commands(app);

        // The recorder has no OS window and therefore no egui host. It still
        // renders Bevy UI into the same image as the authored scene camera;
        // install the shared HUI/Flair exposure layer so film HUDs are
        // captured as pixels rather than remaining editor-only overlays.
        // Offscreen has no WorkbenchPlugin to install the shared pointer gate,
        // but the generic runtime-UI bridge still records authored hit regions.
        app.init_resource::<lunco_workbench_core::scene_pick::ScenePickGate>();
        crate::add_runtime_ui_layer(app);

        // The offline recorder itself — normally added by `WorkbenchPlugin`,
        // which this mode skips (egui needs a window).
        app.add_plugins(lunco_status_core::status_bus::StatusBusPlugin);
        app.add_plugins(lunco_capture::screenshot::ScreenshotPlugin);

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

        app.add_systems(Startup, setup_offscreen_target);
        app.init_resource::<HeldPoseOwners>()
            .add_systems(First, release_offscreen_pose_owners)
            .add_systems(
                Last,
                hold_offscreen_pose_owners.before(lunco_capture::screenshot::HoldCaptureViewsSet),
            );
        app.add_systems(
            PostUpdate,
            retarget_cameras_to_offscreen.before(lunco_viewport_core::SceneViewportSet::Reconcile),
        );
        app.add_systems(
            PostUpdate,
            maintain_offscreen_render_camera
                .in_set(bevy::transform::TransformSystems::Propagate)
                .after(lunco_viewport_core::SceneViewportSet::Reconcile)
                .after(lunco_usd_bevy_camera::camera_path::CameraPathSet)
                .after(lunco_usd_bevy_camera::camera_mount::follow_mounted_cameras)
                .before(big_space::prelude::BigSpaceSystems::RecenterLargeTransforms),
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
        let visible_entities = visible.map_or(0, |visible| {
            visible
                .classes
                .values()
                .map(|class| class.entities_cpu_culling.len() + class.entities_gpu_culling.len())
                .sum()
        });
        let phase = phases.readiness(view);
        let (opaque_items, alpha_mask_items, transparent_items, transmissive_items) = (
            phase.opaque,
            phase.alpha_mask,
            phase.transparent,
            phase.transmissive,
        );
        let pipelines_ready = phase.items() > 0 && phase.pipelines_ready;
        *readiness = lunco_capture::screenshot::OfflineRenderReadiness {
            camera: Some(view.retained_view_entity.main_entity.id()),
            target: Some(target),
            visible_entities,
            opaque_items,
            alpha_mask_items,
            transparent_items,
            transmissive_items,
            pipelines_ready,
        };
        if !*ready_reported && pipelines_ready {
            info!(
                "[offscreen] capture view pipelines ready: main={:?} visible={visible_entities} opaque={opaque_items} masked={alpha_mask_items} transparent={transparent_items} transmissive={transmissive_items}",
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
fn setup_offscreen_target(mut images: ResMut<Assets<bevy::image::Image>>, mut commands: Commands) {
    let (width, height) = parse_record_size();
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
    commands.insert_resource(lunco_capture::screenshot::OfflineCaptureTarget(handle));
}

/// Retarget only authored window presentation cameras to the capture image.
/// The exact image lease admits them as non-writing pose owners; ordinary
/// observation images are not part of this presentation contract.
#[cfg(feature = "api-transport")]
fn retarget_cameras_to_offscreen(
    target: Option<Res<lunco_capture::screenshot::OfflineCaptureTarget>>,
    mut cameras: Query<
        (
            Entity,
            &bevy::camera::RenderTarget,
            Option<&mut bevy::camera::Projection>,
            Option<&mut Camera>,
            Option<&lunco_usd_bevy_camera::camera_switch::OffscreenPoseOwner>,
            Has<bevy::camera::Hdr>,
            Has<bevy::post_process::bloom::Bloom>,
        ),
        With<lunco_render::SceneCamera>,
    >,
    mut commands: Commands,
) {
    use lunco_usd_bevy_camera::camera_switch::OffscreenPoseOwner;
    let Some(target) = target else { return };
    let lease = OffscreenPoseOwner(target.0.clone().into());
    for (entity, rt, projection, mut camera, previous, hdr, bloom) in &mut cameras {
        let owned = previous.is_some_and(|owner| owner.matches_target(rt));
        if !matches!(*rt, bevy::camera::RenderTarget::Window(_)) && !owned {
            if previous.is_some() {
                commands.entity(entity).try_remove::<OffscreenPoseOwner>();
            }
            continue;
        }
        if let Some(camera) = camera.as_deref_mut() {
            if !matches!(camera.output_mode, bevy::camera::CameraOutputMode::Skip) {
                camera.output_mode = bevy::camera::CameraOutputMode::Skip;
            }
            if camera.order != -1 {
                camera.order = -1;
            }
        }
        // The image target and its writing mirror use an SDR attachment. Keep
        // the non-writing source's intermediate target compatible as well.
        if hdr {
            commands.entity(entity).try_remove::<bevy::camera::Hdr>();
        }
        if bloom {
            commands
                .entity(entity)
                .try_remove::<bevy::post_process::bloom::Bloom>();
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

/// Bevy's camera target is an immutable render-graph choice in practice: changing
/// a live window camera to an image updates its projection metadata, but leaves
/// the original camera's output path bound to the windowless swapchain setup.
/// Keep the authored camera as the pose owner and render that pose through a
/// camera created with the image target from birth.
#[cfg(feature = "api-transport")]
#[derive(Component)]
struct OffscreenRenderCamera(Entity);

/// The authored cameras this host keeps out of the frame being extracted.
#[cfg(feature = "api-transport")]
#[derive(Resource, Default)]
struct HeldPoseOwners(Vec<Entity>);

/// Draw the scene once for the capture image, not twice.
///
/// The authored camera owns the pose and writes nothing: the image is drawn by
/// its mirror, which clears it first. Bevy still draws every pass of a camera
/// that does not write, shadow maps included, so the scene was drawn twice for
/// each picture and one of the two thrown away. The authored camera is
/// therefore switched off after every other system of the frame has run, while
/// its mirror draws, and switched on again in `First`
/// ([`release_offscreen_pose_owners`]): the main World's systems keep seeing
/// it as the active camera.
#[cfg(feature = "api-transport")]
fn hold_offscreen_pose_owners(
    mut held: ResMut<HeldPoseOwners>,
    mirrors: Query<(&OffscreenRenderCamera, &Camera)>,
    mut owners: Query<
        &mut Camera,
        (
            With<lunco_usd_bevy_camera::camera_switch::OffscreenPoseOwner>,
            Without<OffscreenRenderCamera>,
        ),
    >,
) {
    for (mirror, mirror_camera) in &mirrors {
        if !mirror_camera.is_active {
            continue;
        }
        if let Ok(mut owner) = owners.get_mut(mirror.0)
            && owner.is_active
            && matches!(owner.output_mode, bevy::camera::CameraOutputMode::Skip)
        {
            owner.is_active = false;
            held.0.push(mirror.0);
        }
    }
}

/// Give the authored cameras back to the frame that starts.
#[cfg(feature = "api-transport")]
fn release_offscreen_pose_owners(mut held: ResMut<HeldPoseOwners>, mut cameras: Query<&mut Camera>) {
    for entity in held.0.drain(..) {
        if let Ok(mut camera) = cameras.get_mut(entity) {
            camera.is_active = true;
        }
    }
}

#[cfg(feature = "api-transport")]
fn skybox_matches(left: &bevy::light::Skybox, right: &bevy::light::Skybox) -> bool {
    left.image == right.image
        && left.brightness == right.brightness
        && left.rotation == right.rotation
}

#[cfg(feature = "api-transport")]
fn environment_matches(
    left: &bevy::light::EnvironmentMapLight,
    right: &bevy::light::EnvironmentMapLight,
) -> bool {
    left.diffuse_map == right.diffuse_map
        && left.specular_map == right.specular_map
        && left.intensity == right.intensity
        && left.rotation == right.rotation
        && left.affects_lightmapped_mesh_diffuse == right.affects_lightmapped_mesh_diffuse
}

/// The capture camera shows the sky and takes the light of the camera whose
/// pose it draws. The environment is the scene dome's filtered maps, which
/// every camera only refers to, so copying it costs no card memory.
#[cfg(feature = "api-transport")]
fn sync_offscreen_environment(
    commands: &mut Commands,
    mirror_entity: Entity,
    source_skybox: Option<&bevy::light::Skybox>,
    source_environment: Option<&bevy::light::EnvironmentMapLight>,
    mirror_skybox: Option<&mut bevy::light::Skybox>,
    mirror_environment: Option<&mut bevy::light::EnvironmentMapLight>,
) {
    let skybox_changed = match (source_skybox, mirror_skybox.as_deref()) {
        (Some(source), Some(mirror)) => !skybox_matches(source, mirror),
        (Some(_), None) | (None, Some(_)) => true,
        (None, None) => false,
    };
    if skybox_changed {
        match source_skybox {
            Some(source) => {
                if let Some(mirror) = mirror_skybox {
                    *mirror = source.clone();
                } else {
                    commands.entity(mirror_entity).try_insert(source.clone());
                }
            }
            None => {
                commands
                    .entity(mirror_entity)
                    .remove::<bevy::light::Skybox>();
            }
        }
    }

    let environment_changed = match (source_environment, mirror_environment.as_deref()) {
        (Some(source), Some(mirror)) => !environment_matches(source, mirror),
        (Some(_), None) | (None, Some(_)) => true,
        (None, None) => false,
    };
    if environment_changed {
        match source_environment {
            Some(source) => {
                if let Some(mirror) = mirror_environment {
                    *mirror = source.clone();
                } else {
                    commands.entity(mirror_entity).try_insert(source.clone());
                }
            }
            None => {
                commands
                    .entity(mirror_entity)
                    .remove::<bevy::light::EnvironmentMapLight>();
            }
        }
    }
}

#[cfg(feature = "api-transport")]
fn maintain_offscreen_render_camera(
    target: Option<Res<lunco_capture::screenshot::OfflineCaptureTarget>>,
    viewport: Res<lunco_viewport_core::SceneViewport>,
    sources: Query<
        (
            Entity,
            &Camera,
            &bevy::camera::RenderTarget,
            &Transform,
            Ref<Projection>,
            &bevy::camera::Exposure,
            &bevy::render::view::Tonemapping,
            &bevy::render::view::Msaa,
            Option<&ChildOf>,
            Option<&CellCoord>,
            Option<&bevy::light::Skybox>,
            Option<&bevy::light::EnvironmentMapLight>,
            Option<&bevy::camera::visibility::RenderLayers>,
            Option<&lunco_render::camera::SceneViewLayers>,
            &lunco_usd_bevy_camera::camera_switch::OffscreenPoseOwner,
        ),
        (
            With<lunco_render::SceneCamera>,
            Without<OffscreenRenderCamera>,
        ),
    >,
    mut mirrors: Query<(
        Entity,
        &OffscreenRenderCamera,
        &mut Transform,
        &mut Projection,
        &mut Camera,
        Option<&mut bevy::camera::Exposure>,
        Option<&mut bevy::render::view::Tonemapping>,
        Option<&mut bevy::render::view::Msaa>,
        Option<&mut CellCoord>,
        Option<&mut bevy::light::Skybox>,
        Option<&mut bevy::light::EnvironmentMapLight>,
        Option<&bevy::camera::visibility::RenderLayers>,
        Option<&lunco_render::camera::SceneViewLayers>,
        (
            Option<&lunco_render::camera::SceneViewDemand>,
            &bevy::camera::RenderTarget,
            Option<&ChildOf>,
        ),
    )>,
    mut commands: Commands,
) {
    let Some(target) = target else {
        for (entity, _, _, _, mut camera, ..) in &mut mirrors {
            camera.is_active = false;
            commands.entity(entity).try_despawn();
        }
        return;
    };
    let Some((
        source,
        source_camera,
        _source_target,
        source_transform,
        projection,
        source_exposure,
        source_tonemapping,
        source_msaa,
        parent,
        cell,
        source_skybox,
        source_environment,
        source_layers,
        source_view_layers,
        lease,
    )) = viewport
        .active_camera
        .and_then(|camera| sources.get(camera).ok())
        .filter(
            |(_, camera, render_target, _, _, _, _, _, _, _, _, _, _, _, lease)| {
                camera.is_active
                    && matches!(camera.output_mode, bevy::camera::CameraOutputMode::Skip)
                    && lease.matches_target(render_target)
                    && lease.0.handle == target.0
            },
        )
    else {
        for (entity, _, _, _, mut camera, ..) in &mut mirrors {
            camera.is_active = false;
            commands.entity(entity).try_despawn();
        }
        return;
    };
    let source_camera_settings = (
        source_camera.viewport.clone(),
        source_camera.msaa_writeback,
        source_camera.clear_color,
        source_camera.invert_culling,
        source_camera.sub_camera_view,
    );
    let mut found = false;
    for (
        mirror_entity,
        mirror,
        mut mirror_transform,
        mut mirror_projection,
        mut camera,
        mirror_exposure,
        mirror_tonemapping,
        mirror_msaa,
        mut mirror_cell,
        mut mirror_skybox,
        mut mirror_environment,
        mirror_layers,
        mirror_view_layers,
        (mirror_demand, mirror_target, mirror_parent),
    ) in &mut mirrors
    {
        if mirror.0 != source
            || !lease.matches_target(mirror_target)
            || parent.map(ChildOf::parent) != mirror_parent.map(ChildOf::parent)
            || cell.is_some() != mirror_cell.is_some()
        {
            camera.is_active = false;
            commands.entity(mirror_entity).try_despawn();
            continue;
        }
        found = true;
        let demand = lunco_render::camera::SceneViewDemand {
            source,
            output: lunco_render::camera::SceneViewOutput::Capture { id: 0 },
        };
        if mirror_demand != Some(&demand) {
            commands.entity(mirror_entity).insert(demand);
        }
        let base = source_view_layers
            .map(|view| view.base.clone())
            .or_else(|| source_layers.cloned())
            .unwrap_or_default();
        let layers = mirror_view_layers.map_or(base.clone(), |view| base.with(view.layer));
        if mirror_layers != Some(&layers) {
            commands.entity(mirror_entity).insert(layers);
        }
        // Preserve change detection while the physical image is held. Bevy's
        // path tracer resets accumulation on Changed<GlobalTransform>; writing
        // an identical pose every render submission would reset every sample.
        mirror_transform.set_if_neq(*source_transform);
        if projection.is_changed() {
            *mirror_projection = (*projection).clone();
        }
        let (viewport, msaa_writeback, clear_color, invert_culling, sub_camera_view) =
            &source_camera_settings;
        camera.viewport = viewport.clone();
        camera.msaa_writeback = *msaa_writeback;
        camera.clear_color = *clear_color;
        camera.invert_culling = *invert_culling;
        camera.sub_camera_view = *sub_camera_view;
        if let Some(mut exposure) = mirror_exposure {
            *exposure = *source_exposure;
        } else {
            commands.entity(mirror_entity).try_insert(*source_exposure);
        }
        if let Some(mut tonemapping) = mirror_tonemapping {
            *tonemapping = *source_tonemapping;
        } else {
            commands
                .entity(mirror_entity)
                .try_insert(*source_tonemapping);
        }
        if let Some(mut msaa) = mirror_msaa {
            *msaa = *source_msaa;
        } else {
            commands.entity(mirror_entity).try_insert(*source_msaa);
        }
        if let (Some(source_cell), Some(mirror_cell)) = (cell, mirror_cell.as_mut()) {
            mirror_cell.set_if_neq(*source_cell);
        }
        sync_offscreen_environment(
            &mut commands,
            mirror_entity,
            source_skybox,
            source_environment,
            mirror_skybox.as_deref_mut(),
            mirror_environment.as_deref_mut(),
        );
        camera.is_active = true;
    }
    if !found {
        let mut entity = commands.spawn((
            Camera3d::default(),
            OffscreenRenderCamera(source),
            lunco_core::SceneOwned,
            lunco_render::camera::SceneViewDemand {
                source,
                output: lunco_render::camera::SceneViewOutput::Capture { id: 0 },
            },
            bevy::camera::RenderTarget::Image(target.0.clone().into()),
            *source_transform,
            (*projection).clone(),
            *source_exposure,
            *source_tonemapping,
            *source_msaa,
        ));
        entity.try_insert(
            source_view_layers
                .map(|view| view.base.clone())
                .or_else(|| source_layers.cloned())
                .unwrap_or_default(),
        );
        if let Some(source_skybox) = source_skybox {
            entity.try_insert(source_skybox.clone());
        }
        if let Some(source_environment) = source_environment {
            entity.try_insert(source_environment.clone());
        }
        let (viewport, msaa_writeback, clear_color, invert_culling, sub_camera_view) =
            &source_camera_settings;
        entity.try_insert(Camera {
            viewport: viewport.clone(),
            msaa_writeback: *msaa_writeback,
            clear_color: *clear_color,
            invert_culling: *invert_culling,
            sub_camera_view: *sub_camera_view,
            ..default()
        });
        if let Some(parent) = parent {
            entity.try_insert(parent.clone());
        }
        if let Some(cell) = cell {
            entity.try_insert(*cell);
        }
        info!("[offscreen] created image render camera from selected authored camera {source}");
    }
}

/// Parse `--record-size WxH`; default 1280x720 — the resolution the windowed
/// luncosim authors for its window (see `default_plugins`), so offscreen
/// recordings match windowed ones by default.
#[cfg(feature = "api-transport")]
fn parse_record_size() -> (u32, u32) {
    let args: Vec<String> = std::env::args().collect();
    for i in 0..args.len() {
        if args[i] == "--record-size" {
            if let Some(spec) = args.get(i + 1) {
                if let Some((w, h)) = spec.split_once('x') {
                    if let (Ok(w), Ok(h)) = (w.trim().parse(), h.trim().parse()) {
                        return (w, h);
                    }
                }
                warn!("--record-size expects WxH (e.g. 1920x1080), got {spec:?} — using 1280x720");
            }
        }
    }
    (1280, 720)
}

#[cfg(all(test, feature = "api-transport"))]
mod pose_owner_tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use lunco_usd_bevy_camera::camera_switch::OffscreenPoseOwner;

    #[test]
    fn the_authored_camera_stays_out_of_the_frame_its_mirror_draws() {
        let mut world = World::new();
        world.init_resource::<HeldPoseOwners>();
        let target = bevy::camera::ImageRenderTarget::from(Handle::<Image>::default());
        let authored = |world: &mut World| {
            world
                .spawn((
                    Camera {
                        output_mode: bevy::camera::CameraOutputMode::Skip,
                        ..default()
                    },
                    OffscreenPoseOwner(target.clone()),
                ))
                .id()
        };
        let drawn = authored(&mut world);
        let idle = authored(&mut world);
        let mirror = world.spawn((Camera::default(), OffscreenRenderCamera(drawn))).id();
        let idle_mirror = world
            .spawn((
                Camera {
                    is_active: false,
                    ..default()
                },
                OffscreenRenderCamera(idle),
            ))
            .id();
        let active = |world: &World, camera| world.get::<Camera>(camera).unwrap().is_active;

        world.run_system_once(hold_offscreen_pose_owners).unwrap();
        assert!(!active(&world, drawn), "its mirror draws the picture");
        assert!(active(&world, mirror));
        assert!(active(&world, idle), "no mirror draws for it in this frame");
        assert!(!active(&world, idle_mirror));

        world.run_system_once(release_offscreen_pose_owners).unwrap();
        assert!(active(&world, drawn), "the next frame's systems see the authored camera");
        assert!(world.resource::<HeldPoseOwners>().0.is_empty());
    }
}
