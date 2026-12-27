//! `--record-cameras`: several cameras recorded in one take.
//!
//! The first camera of the list is the scene's selected camera and draws the
//! capture image, as the camera of any `--offscreen` take does. Each other
//! camera gets a view of its own: a render camera on the same viewpoint with
//! an image of the same size. The recorder asks for the images of all cameras
//! in the frame that draws a picture, so the pictures with one number show one
//! simulation step. A second camera costs its render target and its draw, not
//! a second scene.

use std::path::{Path, PathBuf};

use bevy::camera::{Exposure, visibility::RenderLayers};
use bevy::prelude::*;
use lunco_render::SceneCamera;
use lunco_render::camera::{
    CameraFeedCamera, SceneViewLayers, SceneViewOutput, ViewportExposureSettings,
};
use lunco_render::camera_image::{CameraImageEffects, CameraImagePresentation};
use lunco_viewport_core::SceneViewport;

use crate::camera_feed::{ViewCamera, spawn_view_camera, view_image};
use crate::screenshot::{
    OfflineCaptureTarget, OfflineRecordingState, fail_recording, output_is_video,
};

/// The cameras each take of this run records, by full USD prim path. The first
/// is the camera the run is launched with.
#[derive(Resource, Clone, Debug, PartialEq, Eq)]
pub struct RecordCameras(Vec<String>);

impl RecordCameras {
    /// Parse `/World/CamA,/World/CamB`. The leaf names become file names, so
    /// two cameras whose names differ by nothing but case are refused: their
    /// files would be one file on Windows and macOS.
    pub fn parse(list: &str) -> Result<Self, String> {
        let mut paths: Vec<String> = Vec::new();
        for part in list.split(',') {
            let path = part.trim();
            if !path
                .strip_prefix('/')
                .is_some_and(|names| names.split('/').all(is_prim_name))
            {
                return Err(format!(
                    "`{path}` is not the full prim path of a camera, such as /World/CamA"
                ));
            }
            if let Some(other) = paths
                .iter()
                .find(|other| leaf(other).to_lowercase() == leaf(path).to_lowercase())
            {
                return Err(if other == path {
                    format!("`{path}` is given twice")
                } else {
                    format!(
                        "`{other}` and `{path}` would write the same file, because an output is named after its camera's leaf name; record them in two runs"
                    )
                });
            }
            paths.push(path.to_owned());
        }
        Ok(Self(paths))
    }

    /// The camera the run is launched with.
    pub fn first(&self) -> &str {
        &self.0[0]
    }

    /// The leaf name of the first camera.
    pub(crate) fn first_name(&self) -> &str {
        leaf(self.first())
    }
}

fn is_prim_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Where a take to `output` writes the pictures of each of its cameras.
///
/// Without `--record-cameras` that is `output` itself. With it, `take.mp4`
/// becomes `take-CamA.mp4` for each camera, and a directory of pictures holds
/// a directory for each camera.
pub(crate) fn take_outputs(cameras: Option<&RecordCameras>, output: &Path) -> Vec<PathBuf> {
    let Some(cameras) = cameras else {
        return vec![output.to_path_buf()];
    };
    cameras
        .0
        .iter()
        .map(|path| {
            let name = leaf(path);
            if !output_is_video(output) {
                return output.join(name);
            }
            let mut file = output.file_stem().unwrap_or_default().to_os_string();
            file.push("-");
            file.push(name);
            if let Some(extension) = output.extension() {
                file.push(".");
                file.push(extension);
            }
            output.with_file_name(file)
        })
        .collect()
}

/// One camera beside the first, and the view that draws for it.
#[derive(Debug)]
struct RecordView {
    /// Leaf name of the scene's camera.
    name: String,
    /// The scene's camera.
    source: Entity,
    look: SceneCamera,
    /// The render camera on the source's viewpoint.
    camera: Entity,
    image: Handle<Image>,
}

/// The views of the armed or running take of a [`RecordCameras`] run.
#[derive(Resource, Debug, Default)]
pub(crate) struct RecordViews {
    /// The scene's camera that draws the capture image.
    main: Option<Entity>,
    /// Size of every image of the take, in pixels.
    size: UVec2,
    views: Vec<RecordView>,
    /// Each view shows its camera's projection of this step.
    in_step: bool,
    /// Why the cameras cannot be recorded in the scene as it is now.
    error: Option<String>,
}

impl RecordViews {
    /// The images beside the capture image, in the order of the cameras.
    pub(crate) fn images(&self) -> impl Iterator<Item = &Handle<Image>> {
        self.views.iter().map(|view| &view.image)
    }

    /// The name of each camera beside the first, and its entity.
    pub(crate) fn sources(&self) -> impl Iterator<Item = (&str, Entity)> {
        self.views
            .iter()
            .map(|view| (view.name.as_str(), view.source))
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Every view shows its camera's projection of this step, so a picture may
    /// be asked for.
    pub(crate) fn in_step(&self) -> bool {
        self.in_step
    }

    /// What the first picture still waits for.
    pub(crate) fn blocker(&self, receipts: &Query<&CameraImagePresentation>) -> Option<String> {
        if self.error.is_some() {
            return None;
        }
        self.views
            .iter()
            .find(|view| {
                !receipts
                    .get(view.camera)
                    .is_ok_and(|receipt| receipt.is_ready() && receipt.scene_items() > 0)
            })
            .map(|view| format!("camera {} has not drawn the scene yet", view.name))
    }
}

/// A view that a camera of the list needs.
struct WantedView {
    name: String,
    source: Entity,
    look: SceneCamera,
    projection: Projection,
    exposure: Exposure,
    layers: Option<RenderLayers>,
    effects: CameraImageEffects,
}

/// Bind the cameras of the armed take to the scene. Runs until the take
/// starts, because the scene's cameras arrive while it loads; an error stands
/// only if it is still there once the scene is complete.
pub(crate) fn prepare_record_views(world: &mut World) {
    let (main, wanted) = match wanted_views(world) {
        Ok(Some(wanted)) => wanted,
        Ok(None) => {
            release_record_views(world);
            return;
        }
        Err(error) => {
            release_record_views(world);
            world.insert_resource(RecordViews {
                error: Some(error),
                ..Default::default()
            });
            return;
        }
    };
    let bound = world.get_resource::<RecordViews>().is_some_and(|bound| {
        bound.main == Some(main)
            && bound.views.len() == wanted.len()
            && bound.views.iter().zip(&wanted).all(|(view, wanted)| {
                view.source == wanted.source
                    && view.look == wanted.look
                    && world.get_entity(view.camera).is_ok()
            })
    });
    if bound {
        return;
    }
    release_record_views(world);
    let Some(size) = world
        .get_resource::<OfflineCaptureTarget>()
        .and_then(|target| world.get_resource::<Assets<Image>>()?.get(&target.0))
        .map(Image::size)
    else {
        return;
    };
    let mut views = Vec::with_capacity(wanted.len());
    for (index, view) in wanted.into_iter().enumerate() {
        let image = world
            .resource_mut::<Assets<Image>>()
            .add(view_image(size.x, size.y));
        let camera = spawn_view_camera(
            &mut world.commands(),
            ViewCamera {
                name: format!("Recorded camera {}", view.name),
                source: view.source,
                output: SceneViewOutput::Capture { id: index as u64 },
                look: view.look,
                projection: view_projection(&view.projection, size),
                exposure: view.exposure,
                layers: view.layers,
                effects: view.effects,
                image: image.clone(),
            },
        );
        views.push(RecordView {
            name: view.name,
            source: view.source,
            look: view.look,
            camera,
            image,
        });
    }
    world.flush();
    world.insert_resource(RecordViews {
        main: Some(main),
        size,
        views,
        in_step: false,
        error: None,
    });
}

/// The first camera and the views of the others, or `None` while the first is
/// not the selected camera yet.
fn wanted_views(world: &mut World) -> Result<Option<(Entity, Vec<WantedView>)>, String> {
    let Some(cameras) = world.get_resource::<RecordCameras>().cloned() else {
        return Ok(None);
    };
    if !world.contains_resource::<OfflineCaptureTarget>() {
        return Err(
            "a take of several cameras needs the offscreen host (`--offscreen`)".to_owned(),
        );
    }
    let Some(selected) = world
        .get_resource::<SceneViewport>()
        .and_then(|viewport| viewport.active_camera)
    else {
        return Ok(None);
    };
    let path_traced = world
        .get_resource::<lunco_render::RendererStatus>()
        .is_some_and(|renderer| renderer.requested == lunco_render::RenderingBackend::PathTracer);
    if path_traced && cameras.0.len() > 1 {
        return Err(
            "the path tracer gathers the samples of one camera; record one camera a run, or use the raster renderer"
                .to_owned(),
        );
    }
    let mut wanted = Vec::new();
    for path in &cameras.0 {
        match wanted_view(world, path) {
            Ok(view) => wanted.push(view),
            Err(reason) => {
                return Err(format!(
                    "{path}: {reason}; the scene's cameras are: {}",
                    scene_cameras(world)
                ));
            }
        }
    }
    let main = wanted.remove(0).source;
    Ok((main == selected).then_some((main, wanted)))
}

fn wanted_view(world: &World, path: &str) -> Result<WantedView, String> {
    let source = crate::signals::scene_prim(world, path)?;
    let (Some(look), Some(projection)) = (
        world.get::<SceneCamera>(source),
        world.get::<Projection>(source),
    ) else {
        return Err("the prim is not a camera of the scene".to_owned());
    };
    Ok(WantedView {
        name: leaf(path).to_owned(),
        source,
        // The images of a take are 8-bit, without the HDR intermediate and
        // the bloom of the window's look.
        look: SceneCamera {
            hdr: false,
            bloom: None,
            ..*look
        },
        projection: projection.clone(),
        exposure: world.get::<Exposure>(source).copied().unwrap_or_default(),
        layers: world
            .get::<SceneViewLayers>(source)
            .map(|view| view.base.clone())
            .or_else(|| world.get::<RenderLayers>(source).cloned()),
        effects: view_effects(
            world.get::<CameraImageEffects>(source),
            world.get_resource::<ViewportExposureSettings>(),
        ),
    })
}

fn scene_cameras(world: &mut World) -> String {
    let mut paths: Vec<String> = world
        .query_filtered::<&lunco_usd_bevy_scene::UsdPrimPath, With<SceneCamera>>()
        .iter(world)
        .map(|prim| prim.path.clone())
        .collect();
    paths.sort_unstable();
    if paths.is_empty() {
        "none".to_owned()
    } else {
        paths.join(", ")
    }
}

/// The image effects of a camera, with the operator's exposure of the scene
/// view where the camera has none of its own. The first camera gets that
/// exposure as the selected camera, and all cameras of a take share it.
fn view_effects(
    own: Option<&CameraImageEffects>,
    viewport: Option<&ViewportExposureSettings>,
) -> CameraImageEffects {
    let mut effects = own.cloned().unwrap_or_default();
    effects.exposure_ev100 = effects
        .exposure_ev100
        .or(viewport.and_then(|settings| settings.ev100));
    effects
}

/// The projection of a camera onto an image of this size.
fn view_projection(source: &Projection, size: UVec2) -> Projection {
    let mut projection = source.clone();
    projection.update(size.x as f32, size.y as f32);
    projection
}

fn same_projection(a: &Projection, b: &Projection) -> bool {
    a.far() == b.far() && a.get_clip_from_view() == b.get_clip_from_view()
}

/// Give each view the projection, exposure and image effects its camera has
/// now. Its pose is the camera's own: the view is a child of the camera.
pub(crate) fn follow_record_cameras(
    views: Res<RecordViews>,
    viewport: Option<Res<ViewportExposureSettings>>,
    sources: Query<
        (&Projection, Option<&Exposure>, Option<&CameraImageEffects>),
        Without<CameraFeedCamera>,
    >,
    mut cameras: Query<
        (&mut Projection, &mut Exposure, &mut CameraImageEffects),
        With<CameraFeedCamera>,
    >,
) {
    for view in &views.views {
        let (Ok((projection, exposure, effects)), Ok(mut shown)) =
            (sources.get(view.source), cameras.get_mut(view.camera))
        else {
            continue;
        };
        let projection = view_projection(projection, views.size);
        if !same_projection(&projection, &shown.0) {
            *shown.0 = projection;
        }
        let exposure = exposure.copied().unwrap_or_default();
        if shown.1.ev100 != exposure.ev100 {
            *shown.1 = exposure;
        }
        shown
            .2
            .set_if_neq(view_effects(effects, viewport.as_deref()));
    }
}

/// Before the recorder decides on a frame: whether each view shows its
/// camera's projection of this step, and that every camera is still there. A
/// projection written after [`follow_record_cameras`] ran reaches the view in
/// the next frame, and the picture waits for it.
pub(crate) fn check_record_views(
    mut views: ResMut<RecordViews>,
    state: Res<OfflineRecordingState>,
    viewport: Option<Res<SceneViewport>>,
    projections: Query<&Projection>,
    mut commands: Commands,
) {
    if !state.active {
        return;
    }
    if viewport.and_then(|viewport| viewport.active_camera) != views.main {
        fail_recording(
            &mut commands,
            "the scene view left the first camera of `--record-cameras`: a script or a command selected another one, or the camera left the scene"
                .to_owned(),
        );
        return;
    }
    let mut in_step = true;
    for view in &views.views {
        let (Ok(source), Ok(shown)) = (projections.get(view.source), projections.get(view.camera))
        else {
            fail_recording(
                &mut commands,
                format!("the recorded camera {} left the scene", view.name),
            );
            return;
        };
        in_step &= same_projection(&view_projection(source, views.size), shown);
    }
    views.in_step = in_step;
}

/// The take ended or was cancelled: give its views and their images back.
pub(crate) fn release_record_views(world: &mut World) {
    let Some(views) = world.remove_resource::<RecordViews>() else {
        return;
    };
    for view in views.views {
        if let Ok(camera) = world.get_entity_mut(view.camera) {
            camera.despawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_names_cameras_by_their_prim_paths() {
        let cameras = RecordCameras::parse("/World/CamA, /World/Rig/Cam_B").unwrap();
        assert_eq!(cameras.0, ["/World/CamA", "/World/Rig/Cam_B"]);
        assert_eq!(cameras.first(), "/World/CamA");
        assert_eq!(cameras.first_name(), "CamA");
        for bad in [
            "",
            "/",
            "CamA",
            "World/CamA",
            "/World/CamA,",
            "/World//CamA",
            "/World/CamA/",
            "/World/CamA.focalLength",
            "/World/../CamA",
        ] {
            assert!(RecordCameras::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn cameras_that_would_write_one_file_are_refused() {
        let twice = RecordCameras::parse("/World/CamA,/World/CamA").unwrap_err();
        assert!(twice.contains("given twice"), "{twice}");
        for list in ["/World/A/Cam,/World/B/Cam", "/World/Cam,/World/cam"] {
            let error = RecordCameras::parse(list).unwrap_err();
            assert!(error.contains("the same file"), "{list}: {error}");
            for path in list.split(',') {
                assert!(error.contains(path), "{list}: {error}");
            }
        }
    }

    #[test]
    fn each_camera_has_an_output_named_after_it() {
        let cameras = RecordCameras::parse("/World/CamA,/World/CamB").unwrap();
        assert_eq!(
            take_outputs(Some(&cameras), Path::new("films/out.v2.mp4")),
            [
                Path::new("films/out.v2-CamA.mp4"),
                Path::new("films/out.v2-CamB.mp4")
            ]
        );
        assert_eq!(
            take_outputs(Some(&cameras), Path::new("films/out")),
            [Path::new("films/out/CamA"), Path::new("films/out/CamB")]
        );
        assert_eq!(
            take_outputs(None, Path::new("films/out.mp4")),
            [Path::new("films/out.mp4")],
            "a take of the scene's camera writes the file it was given"
        );
    }

    /// A take with one view beside the first camera: World, first camera, the
    /// other camera and its view.
    fn take_of_two_cameras() -> (World, Entity, Entity, Entity) {
        let mut world = World::new();
        let size = UVec2::new(320, 180);
        let main = world.spawn(Projection::default()).id();
        let source = world.spawn(Projection::default()).id();
        let look = SceneCamera::default();
        let camera = world
            .spawn((
                CameraFeedCamera(look),
                view_projection(&Projection::default(), size),
                Exposure::default(),
                CameraImageEffects::default(),
            ))
            .id();
        world.insert_resource(SceneViewport {
            active_camera: Some(main),
            ..Default::default()
        });
        world.init_resource::<OfflineRecordingState>();
        world.resource_mut::<OfflineRecordingState>().active = true;
        world.insert_resource(RecordViews {
            main: Some(main),
            size,
            views: vec![RecordView {
                name: "CamB".into(),
                source,
                look,
                camera,
                image: Handle::default(),
            }],
            in_step: false,
            error: None,
        });
        (world, main, source, camera)
    }

    #[test]
    fn a_picture_waits_until_a_view_has_its_cameras_new_projection() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, _, source, _) = take_of_two_cameras();
        world.run_system_once(check_record_views).unwrap();
        assert!(world.resource::<RecordViews>().in_step());

        world
            .entity_mut(source)
            .insert(Projection::Perspective(PerspectiveProjection {
                fov: 0.2,
                near: 25.0,
                ..Default::default()
            }));
        world.run_system_once(check_record_views).unwrap();
        assert!(!world.resource::<RecordViews>().in_step());

        world.run_system_once(follow_record_cameras).unwrap();
        world.run_system_once(check_record_views).unwrap();
        assert!(world.resource::<RecordViews>().in_step());
    }

    #[test]
    fn a_take_ends_when_one_of_its_cameras_is_gone_or_another_is_selected() {
        use bevy::ecs::system::RunSystemOnce;
        let failure = |world: &World| {
            world
                .resource::<crate::screenshot::OfflineRecordingFailure>()
                .0
                .clone()
        };
        let (mut world, _, source, _) = take_of_two_cameras();
        world.despawn(source);
        world.run_system_once(check_record_views).unwrap();
        assert!(failure(&world).contains("CamB"));

        let (mut world, _, source, camera) = take_of_two_cameras();
        world.resource_mut::<SceneViewport>().active_camera = Some(source);
        world.run_system_once(check_record_views).unwrap();
        assert!(failure(&world).contains("--record-cameras"));

        release_record_views(&mut world);
        assert!(world.get_entity(camera).is_err());
        assert!(world.get_entity(source).is_ok());
    }
}
