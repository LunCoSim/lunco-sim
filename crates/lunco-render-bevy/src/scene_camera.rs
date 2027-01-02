//! Binds [`SceneCamera`] intent to a real render pipeline.
//!
//! Domain crates spawn `Camera` + `SceneCamera` (both render-free) and filter on
//! `With<SceneCamera>`. This module attaches the `bevy_core_pipeline` half —
//! `Camera3d`, tonemapping, MSAA, bloom — which is what actually costs wgpu.
//!
//! See `lunco_render::camera` for why, and for the two `R4` bugs this closes.

use bevy::camera::{ClearColorConfig, Hdr};
use bevy::core_pipeline::prepass::{DepthPrepass, MotionVectorPrepass, NormalPrepass};
use bevy::light::cascade::DirectionalShadowReference;
use bevy::light::{
    ClusteredDecal, LightProbe, PointLight, SpotLight,
    cluster::{ClusterConfig, ClusterFarZMode, ClusterZConfig},
};
use bevy::post_process::bloom::Bloom;
use bevy::post_process::dof::{DepthOfField, DepthOfFieldMode};
use bevy::prelude::*;
use bevy::render::view::Tonemapping;
use lunco_render::camera::{
    CameraRetiring, MsaaLevel, SceneCamera, SceneViewDemand, SceneViewDemandSet, SceneViewGeometry,
    SceneViewLayers, SceneViewOutput, ToneMap,
};

use crate::RenderProfile;

pub(crate) fn build(app: &mut App) {
    let initial_clusterable_object_count = count_clusterable_objects(app.world_mut());
    app.init_resource::<RenderProfile>()
        .configure_sets(
            PostUpdate,
            SceneViewDemandSet::Publish.after(TransformSystems::Propagate),
        )
        // Native camera passes use the existing typed component authoring path.
        .register_type::<DepthPrepass>()
        .register_type::<NormalPrepass>()
        .register_type::<MotionVectorPrepass>()
        .insert_resource(ClusterableObjectCount(initial_clusterable_object_count))
        .init_resource::<lunco_render::RenderingQualitySettings>()
        .init_resource::<lunco_render::SceneBloomOverride>()
        .add_observer(configure_added_scene_camera)
        .add_observer(bind_scene_camera)
        .add_observer(bind_camera_feed)
        .add_observer(bind_camera_cluster_config)
        .add_observer(track_clusterable_object_added::<PointLight>)
        .add_observer(track_clusterable_object_added::<SpotLight>)
        .add_observer(track_clusterable_object_added::<LightProbe>)
        .add_observer(track_clusterable_object_added::<ClusteredDecal>)
        .add_observer(track_clusterable_object_removed::<PointLight>)
        .add_observer(track_clusterable_object_removed::<SpotLight>)
        .add_observer(track_clusterable_object_removed::<LightProbe>)
        .add_observer(track_clusterable_object_removed::<ClusteredDecal>)
        .add_systems(
            Update,
            (
                sync_new_scene_camera,
                apply_graphics_camera_quality.run_if(
                    resource_changed::<lunco_render::RenderingQualitySettings>
                        .or_else(resource_changed::<lunco_render::SceneBloomOverride>),
                ),
                rebind_changed_scene_camera,
                sync_depth_of_field,
            )
                .chain(),
        )
        .add_systems(
            PostUpdate,
            sync_auto_cluster_configs
                .after(bevy::camera::CameraUpdateSystems)
                .before(bevy::light::SimulationLightSystems::AssignLightsToClusters),
        )
        .add_systems(
            PostUpdate,
            publish_directional_shadow_references
                .after(SceneViewDemandSet::Publish)
                .after(big_space::prelude::BigSpaceSystems::PropagateLowPrecision)
                .before(bevy::light::SimulationLightSystems::UpdateDirectionalLightCascades),
        )
        .add_systems(
            PostUpdate,
            (
                publish_main_view_demand,
                retire_removed_scene_view_demands,
                publish_scene_view_layers,
                publish_default_shadow_origin,
            )
                .chain()
                .in_set(SceneViewDemandSet::Publish)
                .after(lunco_viewport_core::SceneViewportSet::Reconcile)
                .after(bevy::camera::CameraUpdateSystems)
                .before(bevy::camera::visibility::VisibilitySystems::CheckVisibility),
        );
}

/// A view samples the same BigSpace cell as the geometry it observes. Mirror
/// cameras select the grid from their leased source and the cell from their
/// actual finalized viewpoint. Studio previews have a private, static world.
fn publish_directional_shadow_references(
    mut commands: Commands,
    views: Query<
        (
            Entity,
            &GlobalTransform,
            Option<&SceneViewDemand>,
            Option<&DirectionalShadowReference>,
        ),
        Or<(With<SceneViewDemand>, With<DirectionalShadowReference>)>,
    >,
    parents: Query<&ChildOf>,
    grids: Query<&big_space::prelude::Grid>,
    viewport: Option<Res<lunco_viewport_core::SceneViewport>>,
    orbit: Option<Res<lunco_celestial_spatial_core::OrbitalViewPin>>,
    frames: Option<Res<lunco_celestial_spatial_core::ReferenceFrameIndex>>,
) {
    use lunco_spatial::coords::{RenderPos, ancestor_grid, render_to_grid_absolute};
    for (camera, view, demand, previous) in &views {
        let reference = demand.and_then(|demand| {
            if matches!(demand.output, SceneViewOutput::Preview { .. }) {
                return None;
            }
            let orbital_target = orbit.as_ref().filter(|pin| {
                pin.active
                    && viewport
                        .as_ref()
                        .is_some_and(|v| v.active_camera == Some(demand.source))
            });
            let (frame, grid) = if let Some(pin) = orbital_target {
                let frame = frames
                    .as_ref()?
                    .resolve(lunco_celestial::ReferenceFrame::BodyFixed { body: pin.body })?;
                (frame, grids.get(frame).ok()?)
            } else {
                ancestor_grid(demand.source, &parents, &grids)?
            };
            let position =
                render_to_grid_absolute(grid, RenderPos::from_render_f32(view.translation()));
            let (cell, _) = grid.translation_to_grid(position.0);
            let origin = grid.global_transform(&cell, &Transform::IDENTITY);
            Some(DirectionalShadowReference {
                frame,
                rotation: origin.rotation(),
                render_origin: origin.translation(),
                frame_origin: grid.cell_to_float(&cell),
            })
        });
        if previous != reference.as_ref() {
            match reference {
                Some(reference) => {
                    commands.entity(camera).insert(reference);
                }
                None => {
                    commands
                        .entity(camera)
                        .remove::<DirectionalShadowReference>();
                }
            }
        }
    }
}

#[derive(Component)]
struct SelectedOutputShadowOrigin;

/// An explicit authored origin takes precedence. Otherwise the unique actual
/// output of the selected presentation source supplies the shared point/spot
/// shadow sampling origin (windowed or capture). Observation views never claim it.
fn publish_default_shadow_origin(
    viewport: Option<Res<lunco_viewport_core::SceneViewport>>,
    outputs: Query<(Entity, &SceneViewDemand), With<SceneViewLayers>>,
    origins: Query<(Entity, Has<SelectedOutputShadowOrigin>), With<bevy::camera::ShadowLodOrigin>>,
    mut commands: Commands,
) {
    let authored = origins.iter().any(|(_, owned)| !owned);
    let selected = (!authored)
        .then(|| {
            let source = viewport.as_ref()?.active_camera?;
            let mut presentation = outputs.iter().filter(|(_, demand)| {
                demand.source == source
                    && matches!(
                        demand.output,
                        SceneViewOutput::MainViewport | SceneViewOutput::Capture { .. }
                    )
            });
            let (output, _) = presentation.next()?;
            presentation.next().is_none().then_some(output)
        })
        .flatten();
    for (entity, owned) in &origins {
        if owned && selected != Some(entity) {
            commands
                .entity(entity)
                .remove::<(bevy::camera::ShadowLodOrigin, SelectedOutputShadowOrigin)>();
        }
    }
    if let Some(entity) = selected {
        if origins.get(entity).is_err() {
            commands
                .entity(entity)
                .insert((bevy::camera::ShadowLodOrigin, SelectedOutputShadowOrigin));
        }
    }
}

fn publish_main_view_demand(
    viewport: Option<Res<lunco_viewport_core::SceneViewport>>,
    cameras: Query<
        (
            Entity,
            &Camera,
            Option<&SceneViewDemand>,
            Has<CameraRetiring>,
        ),
        With<SceneCamera>,
    >,
    mut commands: Commands,
) {
    for (entity, camera, demand, retiring) in &cameras {
        let selected = viewport
            .as_ref()
            .is_some_and(|v| v.visible && v.active_camera == Some(entity))
            && camera.is_active
            && matches!(
                camera.output_mode,
                bevy::camera::CameraOutputMode::Write { .. }
            );
        // A camera that was on standby stays so until it is switched on: selecting
        // it and switching it on may happen in different frames.
        let prepared = demand.is_some_and(|d| d.output == SceneViewOutput::Standby);
        let standby = !retiring
            && viewport.as_ref().is_some_and(|v| {
                v.visible
                    && (v.standby_camera == Some(entity)
                        || (prepared && v.active_camera == Some(entity)))
            });
        if selected || standby {
            let next = SceneViewDemand {
                source: entity,
                output: if selected {
                    SceneViewOutput::MainViewport
                } else {
                    SceneViewOutput::Standby
                },
            };
            if demand != Some(&next) {
                commands.entity(entity).insert(next);
            }
        } else if demand.is_some_and(|d| {
            matches!(
                d.output,
                SceneViewOutput::MainViewport | SceneViewOutput::Standby
            )
        }) {
            commands.entity(entity).remove::<SceneViewDemand>();
        }
    }
}

/// Whether the geometry made for one output serves the other. That of a camera on
/// standby is for the main viewport, so the camera keeps it at the cut.
fn keeps_geometry(before: &SceneViewDemand, now: &SceneViewDemand) -> bool {
    let of_the_viewport = |demand: &SceneViewDemand| {
        matches!(
            demand.output,
            SceneViewOutput::MainViewport | SceneViewOutput::Standby
        )
    };
    before == now
        || (before.source == now.source && of_the_viewport(before) && of_the_viewport(now))
}

#[derive(Default)]
struct SceneViewLayerAllocator {
    leases: std::collections::BTreeMap<Entity, (SceneViewDemand, usize)>,
    retired: std::collections::BTreeSet<usize>,
    failed: std::collections::HashSet<Entity>,
}

impl SceneViewLayerAllocator {
    /// A released channel can be reused only after the last geometry entity
    /// relinquishes its exact mask. Hidden and disabled geometry still owns
    /// that channel: it may become visible again before it is despawned.
    /// This inventory is needed only when admitting a new output.
    fn reclaim_unreferenced_retired_layers(&mut self, world: &mut World) {
        use bevy::camera::visibility::RenderLayers;
        use bevy::ecs::{entity_disabling::Disabled, query::Allow};

        if self.retired.is_empty() {
            return;
        }
        let mut geometry =
            world.query_filtered::<&RenderLayers, (With<SceneViewGeometry>, Allow<Disabled>)>();
        let referenced: std::collections::BTreeSet<_> = geometry
            .iter(world)
            .flat_map(RenderLayers::iter)
            .filter(|layer| self.retired.contains(layer))
            .collect();
        self.retired.retain(|layer| referenced.contains(layer));
    }
}

fn retire_removed_scene_view_demands(
    mut removed: RemovedComponents<SceneViewDemand>,
    mut views: Query<(
        &mut bevy::camera::visibility::RenderLayers,
        &SceneViewLayers,
    )>,
    mut commands: Commands,
) {
    for entity in removed.read() {
        if let Ok((mut layers, lease)) = views.get_mut(entity) {
            let base = layers.clone().without(lease.layer);
            layers.set_if_neq(base);
            commands.entity(entity).remove::<SceneViewLayers>();
        }
    }
}

/// Publish private output channels after the terrain producer's Update and
/// before the next demand snapshot and native visibility pass. The render
/// extraction boundary consumes the same current camera masks and exact mesh
/// removals/layer changes before drawing: no frame-count grace period is needed
/// once the retired channel has no surviving geometry references.
fn publish_scene_view_layers(world: &mut World, mut allocator: Local<SceneViewLayerAllocator>) {
    use bevy::camera::visibility::RenderLayers;
    let mut query = world
        .query_filtered::<(Entity, &Camera, &SceneViewDemand, Has<CameraRetiring>), With<Camera3d>>(
        );
    let mut active = query
        .iter(world)
        .filter(|(_, camera, demand, retiring)| {
            !*retiring
                && (camera.is_active || demand.output == SceneViewOutput::Standby)
                && matches!(
                    camera.output_mode,
                    bevy::camera::CameraOutputMode::Write { .. }
                )
                && camera
                    .physical_viewport_size()
                    .is_some_and(|size| size.x > 0 && size.y > 0)
                && world.get_entity(demand.source).is_ok()
                && world.get::<CameraRetiring>(demand.source).is_none()
                && world
                    .get::<bevy::ecs::entity_disabling::Disabled>(demand.source)
                    .is_none()
        })
        .map(|(entity, _, demand, _)| (entity, *demand))
        .collect::<Vec<_>>();
    active.sort_unstable_by_key(|(entity, _)| *entity);
    allocator
        .failed
        .retain(|entity| active.iter().any(|(active, _)| active == entity));
    let retired = allocator
        .leases
        .iter()
        .filter_map(|(entity, (demand, _))| {
            (world.get::<SceneViewLayers>(*entity).is_none()
                || !active
                    .iter()
                    .any(|(active, current)| active == entity && keeps_geometry(demand, current)))
            .then_some(*entity)
        })
        .collect::<Vec<_>>();
    for entity in retired {
        let (_, layer) = allocator.leases.remove(&entity).unwrap();
        allocator.retired.insert(layer);
        allocator.failed.remove(&entity);
        if let Ok(mut camera) = world.get_entity_mut(entity) {
            let layers = camera
                .get::<RenderLayers>()
                .cloned()
                .unwrap_or_default()
                .without(layer);
            camera.insert(layers).remove::<SceneViewLayers>();
        }
    }
    if active
        .iter()
        .any(|(entity, _)| !allocator.leases.contains_key(entity))
    {
        allocator.reclaim_unreferenced_retired_layers(world);
    }
    for (entity, demand) in active {
        let layer = if let Some((_, layer)) = allocator.leases.get(&entity).copied() {
            allocator.leases.insert(entity, (demand, layer));
            layer
        } else {
            let available = (64..320).find(|candidate| {
                !allocator
                    .leases
                    .values()
                    .any(|(_, layer)| layer == candidate)
                    && !allocator.retired.contains(candidate)
            });
            let Some(layer) = available else {
                if allocator.failed.insert(entity) {
                    lunco_core::trigger_runtime_error(
                        &mut world.commands(),
                        "scene-view-layer-budget",
                        format!(
                            "render camera {entity:?} has no private channel among the 256 active or retained-geometry output layer leases"
                        ),
                    );
                }
                continue;
            };
            allocator.leases.insert(entity, (demand, layer));
            allocator.failed.remove(&entity);
            layer
        };
        let mut camera = world.entity_mut(entity);
        let base = camera
            .get::<RenderLayers>()
            .cloned()
            .unwrap_or_default()
            .without(layer);
        let effective = base.clone().with(layer);
        if camera.get::<RenderLayers>() != Some(&effective) {
            camera.insert(effective);
        }
        let next = SceneViewLayers { layer, base };
        if camera.get::<SceneViewLayers>() != Some(&next) {
            camera.insert(next);
        }
    }
}

fn tonemapping_of(t: ToneMap) -> Tonemapping {
    match t {
        ToneMap::Linear => Tonemapping::Linear,
        ToneMap::TonyMcMapface => Tonemapping::TonyMcMapface,
        ToneMap::AgX => Tonemapping::AgX,
        ToneMap::AcesFitted => Tonemapping::AcesFitted,
        ToneMap::Reinhard => Tonemapping::Reinhard,
    }
}

fn bind_camera_feed(
    add: On<Add<lunco_render::camera::CameraFeedCamera>>,
    feeds: Query<&lunco_render::camera::CameraFeedCamera>,
    profile: Res<RenderProfile>,
    mut commands: Commands,
) {
    if let Ok(feed) = feeds.get(add.entity) {
        apply(&mut commands, add.entity, &feed.0, *profile);
        commands.entity(add.entity).try_insert(Camera {
            order: -1,
            clear_color: ClearColorConfig::Custom(Color::BLACK),
            ..default()
        });
    }
}

/// Bevy's default camera configuration allocates a 4,096-cell clustered-light
/// grid for every `Camera3d`. Directional lights do not use that grid, and most
/// LunCoSim scenes have no clusterable objects at all. Keep the decision at the
/// render camera owner, but drive it from component lifecycle events so a light
/// added by a live USD projection receives the correct Bevy path automatically.
/// Bevy fills the grid of every camera that has one, also of a camera that draws
/// nothing, and does so on the page's thread in a browser. Only an active camera
/// therefore gets more than one cell. An inactive one keeps that cell, because the
/// viewport activates a camera only once it has cells.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
struct ClusterableObjectCount(usize);

/// Marks a `ClusterConfig` that the render camera binder owns. An explicit Bevy
/// `ClusterConfig` supplied by a caller is left untouched; only the binder's
/// automatically selected configuration follows the scene's light topology.
#[derive(Component, Debug, Clone, Copy, Default)]
struct AutoClusterConfig;

/// Light grid of the drawing camera. The processor assigns the lights to its
/// cells for every picture, and a page draws with one thread, so there
/// the cells are larger: a cell then lists a few more lights.
const CLUSTERED_LIGHT_GRID: ClusterConfig = ClusterConfig::FixedZ {
    total: if cfg!(target_family = "wasm") {
        1024
    } else {
        4096
    },
    z_slices: if cfg!(target_family = "wasm") { 12 } else { 24 },
    z_config: ClusterZConfig {
        first_slice_depth: 5.0,
        far_z_mode: ClusterFarZMode::MaxClusterableObjectRange,
    },
    dynamic_resizing: true,
};

fn count_clusterable_objects(world: &mut World) -> usize {
    world
        .query_filtered::<(), With<PointLight>>()
        .iter(world)
        .count()
        + world
            .query_filtered::<(), With<SpotLight>>()
            .iter(world)
            .count()
        + world
            .query_filtered::<(), With<LightProbe>>()
            .iter(world)
            .count()
        + world
            .query_filtered::<(), With<ClusteredDecal>>()
            .iter(world)
            .count()
}

impl ClusterableObjectCount {
    fn add(&mut self) {
        self.0 = self
            .0
            .checked_add(1)
            .expect("clusterable object count overflow");
    }

    fn remove(&mut self) {
        self.0 = self
            .0
            .checked_sub(1)
            .expect("clusterable object removal without a matching addition");
    }

    fn config(&self, camera: &Camera) -> ClusterConfig {
        if !camera.is_active || self.0 == 0 {
            ClusterConfig::Single
        } else {
            CLUSTERED_LIGHT_GRID
        }
    }
}

fn track_clusterable_object_added<T: Component>(
    _trigger: On<Add<T>>,
    mut count: ResMut<ClusterableObjectCount>,
) {
    count.add();
}

fn track_clusterable_object_removed<T: Component>(
    _trigger: On<Remove<T>>,
    mut count: ResMut<ClusterableObjectCount>,
) {
    count.remove();
}

fn sync_auto_cluster_configs(
    count: Res<ClusterableObjectCount>,
    mut cameras: Query<(&Camera, &mut ClusterConfig), With<AutoClusterConfig>>,
) {
    for (camera, mut config) in &mut cameras {
        let desired = count.config(camera);
        if core::mem::discriminant(&*config) != core::mem::discriminant(&desired) {
            *config = desired;
        }
    }
}

fn bind_camera_cluster_config(
    add: On<Add<Camera3d>>,
    cameras: Query<&Camera, Without<ClusterConfig>>,
    clusterable_objects: Res<ClusterableObjectCount>,
    mut commands: Commands,
) {
    let e = add.entity;
    let Ok(camera) = cameras.get(e) else {
        return;
    };
    commands
        .entity(e)
        .try_insert((clusterable_objects.config(camera), AutoClusterConfig));
}

/// Largest blur disk the raster depth of field draws, in pixels. The effect
/// gathers over the disk, so its cost grows with it; a wider blur than this is
/// the path tracer's to draw.
const MAX_BLUR_DISK_PX: f32 = 64.0;

/// Give every raster camera the depth of field of its [`CameraLens`].
///
/// The lens sits on the scene camera; a camera that draws for another one
/// (`SceneViewDemand`) takes its source's. The path tracer sends its rays
/// through the lens itself, so a traced camera carries no post effect: the two
/// would blur one picture twice.
///
/// [`CameraLens`]: lunco_render::CameraLens
fn sync_depth_of_field(
    cameras: Query<
        (
            Entity,
            Option<&lunco_render::camera::SceneViewDemand>,
            Option<&DepthOfField>,
        ),
        With<Camera3d>,
    >,
    lenses: Query<&lunco_render::CameraLens>,
    renderer: Option<Res<lunco_render::RendererStatus>>,
    mut commands: Commands,
) {
    let traced = renderer
        .is_some_and(|renderer| renderer.requested == lunco_render::RenderingBackend::PathTracer);
    for (entity, demand, current) in &cameras {
        let wanted = lenses
            .get(demand.map_or(entity, |demand| demand.source))
            .ok()
            .filter(|lens| !traced && lens.has_depth_of_field());
        match (wanted, current) {
            (Some(lens), current) => {
                let same = current.is_some_and(|dof| {
                    dof.focal_distance == lens.focus_distance
                        && dof.sensor_height == lens.sensor_height
                        && dof.aperture_f_stops == lens.f_stop
                });
                if !same {
                    commands.entity(entity).try_insert(DepthOfField {
                        mode: DepthOfFieldMode::Bokeh,
                        focal_distance: lens.focus_distance,
                        sensor_height: lens.sensor_height,
                        aperture_f_stops: lens.f_stop,
                        max_circle_of_confusion_diameter: MAX_BLUR_DISK_PX,
                        max_depth: f32::INFINITY,
                    });
                }
            }
            (None, Some(_)) => {
                commands.entity(entity).try_remove::<DepthOfField>();
            }
            (None, None) => {}
        }
    }
}

fn msaa_of(m: MsaaLevel) -> Msaa {
    match m {
        MsaaLevel::Off => Msaa::Off,
        MsaaLevel::X2 => Msaa::Sample2,
        MsaaLevel::X4 => Msaa::Sample4,
    }
}

/// Samples and HDR of the texture a camera with this look draws into.
///
/// The look alone decides: a camera that draws the window and one that draws a
/// capture image have the same format, and the output's own format is applied
/// when the finished picture is copied to it. Every camera that shares the
/// texture needs the same values, and each combination has its own render
/// pipelines.
///
/// A page draws one sample per pixel: WebGL has no multisampled texture that a
/// shader can read, which is what the scene's depth would need.
pub fn scene_camera_format(cam: &SceneCamera, profile: RenderProfile) -> (Msaa, bool) {
    if profile.is_fast() {
        (Msaa::Off, false)
    } else {
        let msaa = if cfg!(target_arch = "wasm32") {
            Msaa::Off
        } else {
            msaa_of(cam.msaa)
        };
        (msaa, cam.hdr)
    }
}

/// Attach the pipeline components a `SceneCamera` describes.
fn apply(commands: &mut Commands, e: Entity, cam: &SceneCamera, profile: RenderProfile) {
    let mut ec = commands.entity(e);
    let (msaa, hdr) = scene_camera_format(cam, profile);
    let tonemapping = if profile.is_fast() {
        Tonemapping::Linear
    } else {
        tonemapping_of(cam.tone_map)
    };
    ec.try_insert((Camera3d::default(), tonemapping, msaa));

    // SPACE IS BLACK. The global `ClearColor` is the WINDOW's colour and is set to the
    // workbench panel fill (`0x1a1a1a`) so the chrome has no seam; a `Camera3d` that
    // inherits it renders the vacuum as that same grey. That is not cosmetic: the
    // the starfield is an emissive backdrop written into the opaque scene pass, and
    // 0x1a1a1a is ~0.01 linear — enough to swamp its dim stars (measured: sky region
    // mean 26/255, σ 0.4 — a flat grey with the stars invisible). Clearing the SCENE
    // camera to black leaves the chrome's own clear untouched and gives the authored
    // background its intended black space.
    //
    // `Hdr` is a marker component in `bevy_camera` — render-FREE. So "this camera is
    // HDR" is expressible headless too; only the pipeline that acts on it is not.
    if hdr {
        ec.try_insert(Hdr);
    } else {
        ec.try_remove::<Hdr>();
    }

    match (cam.bloom, cam.hdr, profile) {
        (_, _, RenderProfile::Fast) => {
            ec.try_remove::<Bloom>();
        }
        (Some(b), true, _) => {
            ec.try_insert(Bloom {
                intensity: b.intensity,
                low_frequency_boost: b.low_frequency_boost,
                ..Bloom::default()
            });
        }
        (Some(_), false, _) => {
            warn!(
                "SceneCamera on {e:?} asks for bloom without hdr — refusing. Bloom on a \
                 non-HDR target renders nothing and still pays for the downsample chain. \
                 Use `SceneCamera::with_bloom`, which turns hdr on for you."
            );
            ec.try_remove::<Bloom>();
        }
        (None, _, _) => {
            ec.try_remove::<Bloom>();
        }
    }
}

/// Apply the persisted Graphics camera settings to existing scene-camera intent.
///
/// Environment bloom is a USD-owned override in [`SceneBloomOverride`]. Its
/// intensity survives a Graphics edit while the renderer-owned bloom shape still
/// follows the current settings. Unauthored cameras are rebuilt from the same
/// profile used by new USD/avatar cameras, so the menu is live rather than a
/// startup-only write.
fn apply_graphics_camera_quality(
    settings: Res<lunco_render::RenderingQualitySettings>,
    bloom_override: Res<lunco_render::SceneBloomOverride>,
    mut cameras: Query<
        (&mut SceneCamera, Has<lunco_render::EditorPreviewCamera>),
        With<lunco_render::GraphicsCameraDefaults>,
    >,
) {
    let profile = match settings.validated_profile() {
        Ok(profile) => profile,
        Err(reason) => {
            warn!("invalid Graphics camera settings: {reason}; preserving current camera intent");
            return;
        }
    };
    for (mut camera, editor) in &mut cameras {
        apply_camera_quality(&mut camera, profile, bloom_override.intensity, editor);
    }
}

fn sync_new_scene_camera(
    settings: Res<lunco_render::RenderingQualitySettings>,
    bloom_override: Res<lunco_render::SceneBloomOverride>,
    mut cameras: Query<
        (&mut SceneCamera, Has<lunco_render::EditorPreviewCamera>),
        (
            With<lunco_render::GraphicsCameraDefaults>,
            Added<SceneCamera>,
        ),
    >,
) {
    let profile = match settings.validated_profile() {
        Ok(profile) => profile,
        Err(reason) => {
            warn!(
                "invalid Graphics camera settings: {reason}; new camera keeps its authored intent"
            );
            return;
        }
    };
    for (mut camera, editor) in &mut cameras {
        apply_camera_quality(&mut camera, profile, bloom_override.intensity, editor);
    }
}

fn apply_camera_quality(
    camera: &mut SceneCamera,
    profile: lunco_render::RenderQualityProfile,
    bloom_override: Option<f32>,
    editor: bool,
) {
    camera.tone_map = profile.camera_tone_map;
    camera.msaa = profile.camera_msaa;
    let bloom_intensity = if editor && !profile.editor_camera_bloom_enabled {
        0.0
    } else {
        bloom_override.unwrap_or(profile.camera_bloom_intensity)
    };
    camera.bloom = (bloom_intensity > 0.0).then(|| {
        lunco_render::BloomLook::new(bloom_intensity, profile.camera_bloom_low_frequency_boost)
    });
    camera.hdr = camera.bloom.is_some();
}

/// Configure the existing camera while it is still borrowed by this system.
/// Scene teardown is deferred, so a queued `EntityEntry` mutation can outlive
/// the camera and panic when the teardown buffer is applied. The viewport
/// reconciler owns `is_active`; this function only applies the camera's
/// render-clear intent.
fn configure_camera(camera: Option<&mut Camera>) {
    let Some(camera) = camera else { return };
    if !matches!(camera.clear_color, ClearColorConfig::Custom(_)) {
        camera.clear_color = ClearColorConfig::Custom(Color::BLACK);
    }
}

/// Configure the clear intent when `Camera3d` supplies a required `Camera`
/// component after the `SceneCamera` observer has already run.
fn configure_added_scene_camera(
    add: On<Add<Camera>>,
    scene_cameras: Query<(), With<SceneCamera>>,
    mut cameras: Query<&mut Camera>,
) {
    let entity = add.entity;
    if scene_cameras.get(entity).is_ok() {
        if let Ok(mut camera) = cameras.get_mut(entity) {
            configure_camera(Some(&mut camera));
        }
    }
}

fn bind_scene_camera(
    add: On<Add<SceneCamera>>,
    cams: Query<&SceneCamera>,
    mut cameras: Query<&mut Camera>,
    profile: Res<RenderProfile>,
    mut commands: Commands,
) {
    let e = add.entity;
    let Ok(cam) = cams.get(e) else { return };
    if let Ok(mut camera) = cameras.get_mut(e) {
        configure_camera(Some(&mut camera));
    }
    apply(&mut commands, e, cam, *profile);
}

/// Re-apply when the look is retuned live (the render-settings panel).
fn rebind_changed_scene_camera(
    mut changed: Query<(Entity, &SceneCamera, Option<&mut Camera>), Changed<SceneCamera>>,
    profile: Res<RenderProfile>,
    mut commands: Commands,
) {
    for (e, cam, mut camera) in &mut changed {
        configure_camera(camera.as_deref_mut());
        apply(&mut commands, e, cam, *profile);
    }
}

#[cfg(test)]
mod view_output_tests {
    use super::*;
    use bevy::camera::{Viewport, visibility::RenderLayers};

    fn output(world: &mut World, source: Entity, id: u64) -> Entity {
        world
            .spawn((
                Camera3d::default(),
                Camera {
                    viewport: Some(Viewport {
                        physical_size: UVec2::new(640, 360),
                        ..default()
                    }),
                    ..default()
                },
                SceneViewDemand {
                    source,
                    output: SceneViewOutput::Observation { id },
                },
                RenderLayers::layer(3),
            ))
            .id()
    }

    #[test]
    fn active_outputs_isolate_geometry_and_release_only_their_owned_layer() {
        let mut app = App::new();
        app.add_systems(
            Update,
            (retire_removed_scene_view_demands, publish_scene_view_layers).chain(),
        );
        let source = app.world_mut().spawn_empty().id();
        let first = output(app.world_mut(), source, 1);
        let second = output(app.world_mut(), source, 2);
        app.update();
        let first_layer = app.world().get::<SceneViewLayers>(first).unwrap().layer;
        let second_layer = app.world().get::<SceneViewLayers>(second).unwrap().layer;
        let retired_geometry = app
            .world_mut()
            .spawn((
                SceneViewGeometry { camera: first },
                RenderLayers::none().with(first_layer),
                Visibility::Hidden,
                bevy::ecs::entity_disabling::Disabled,
            ))
            .id();
        assert_ne!(first_layer, second_layer);
        assert!(
            !app.world()
                .get::<RenderLayers>(first)
                .unwrap()
                .iter()
                .any(|n| n == second_layer)
        );
        app.world_mut()
            .entity_mut(first)
            .insert(RenderLayers::layer(9).with(first_layer));
        app.update();
        assert_eq!(
            app.world().get::<SceneViewLayers>(first).unwrap().base,
            RenderLayers::layer(9)
        );
        app.world_mut().get_mut::<Camera>(first).unwrap().is_active = false;
        app.update();
        assert!(app.world().get::<SceneViewLayers>(first).is_none());
        assert_eq!(
            app.world().get::<RenderLayers>(first),
            Some(&RenderLayers::layer(9))
        );
        assert_eq!(
            app.world().get::<SceneViewLayers>(second).unwrap().layer,
            second_layer
        );
        app.world_mut().get_mut::<Camera>(first).unwrap().is_active = true;
        app.update();
        assert_ne!(
            app.world().get::<SceneViewLayers>(first).unwrap().layer,
            first_layer,
            "the disabled old geometry still owns its private channel"
        );
        let reopened_layer = app.world().get::<SceneViewLayers>(first).unwrap().layer;

        // Settled outputs do not churn or reissue their leases. A surviving
        // retired entity prevents reuse regardless of elapsed frames.
        for _ in 0..8 {
            app.update();
        }
        assert_eq!(
            app.world().get::<SceneViewLayers>(first).unwrap().layer,
            reopened_layer
        );
        assert_eq!(
            app.world().get::<SceneViewLayers>(second).unwrap().layer,
            second_layer
        );
        let third = output(app.world_mut(), source, 3);
        app.update();
        assert_ne!(
            app.world().get::<SceneViewLayers>(third).unwrap().layer,
            first_layer
        );

        // The last exact mask retirement permits immediate reuse, with the
        // camera/mesh changes extracted together before native drawing.
        assert!(app.world_mut().despawn(retired_geometry));
        let fourth = output(app.world_mut(), source, 4);
        app.update();
        assert_eq!(
            app.world().get::<SceneViewLayers>(fourth).unwrap().layer,
            first_layer
        );
    }

    #[test]
    fn replacing_output_or_source_retires_the_exact_lease_and_disabled_sources_release_it() {
        let mut app = App::new();
        app.add_systems(
            Update,
            (retire_removed_scene_view_demands, publish_scene_view_layers).chain(),
        );
        let source = app.world_mut().spawn_empty().id();
        let camera = output(app.world_mut(), source, 1);
        app.update();
        let first = app.world().get::<SceneViewLayers>(camera).unwrap().layer;
        app.world_mut().spawn((
            SceneViewGeometry { camera },
            RenderLayers::none().with(first),
        ));
        app.world_mut()
            .get_mut::<SceneViewDemand>(camera)
            .unwrap()
            .output = SceneViewOutput::Observation { id: 2 };
        app.update();
        let second = app.world().get::<SceneViewLayers>(camera).unwrap().layer;
        assert_ne!(first, second);
        app.world_mut().spawn((
            SceneViewGeometry { camera },
            RenderLayers::none().with(second),
        ));
        let demand = *app.world().get::<SceneViewDemand>(camera).unwrap();
        app.world_mut()
            .entity_mut(camera)
            .remove::<SceneViewDemand>()
            .insert(demand);
        app.update();
        let readded = app.world().get::<SceneViewLayers>(camera).unwrap().layer;
        assert_ne!(
            second, readded,
            "remove/readd invalidates an identical output lease while old geometry survives"
        );
        app.world_mut().spawn((
            SceneViewGeometry { camera },
            RenderLayers::none().with(readded),
        ));
        let replacement = app.world_mut().spawn_empty().id();
        app.world_mut()
            .get_mut::<SceneViewDemand>(camera)
            .unwrap()
            .source = replacement;
        app.update();
        assert_ne!(
            app.world().get::<SceneViewLayers>(camera).unwrap().layer,
            readded
        );
        app.world_mut()
            .entity_mut(replacement)
            .insert(bevy::ecs::entity_disabling::Disabled);
        app.update();
        assert!(app.world().get::<SceneViewLayers>(camera).is_none());
        app.world_mut()
            .entity_mut(replacement)
            .remove::<bevy::ecs::entity_disabling::Disabled>();
        app.update();
        assert!(app.world().get::<SceneViewLayers>(camera).is_some());
        app.world_mut()
            .entity_mut(replacement)
            .insert(CameraRetiring);
        app.update();
        assert!(app.world().get::<SceneViewLayers>(camera).is_none());
    }

    #[test]
    fn channel_reuse_observes_the_current_geometry_mask_without_a_frame_delay() {
        let mut app = App::new();
        app.add_systems(
            Update,
            (retire_removed_scene_view_demands, publish_scene_view_layers).chain(),
        );
        let source = app.world_mut().spawn_empty().id();
        let camera = output(app.world_mut(), source, 1);
        app.update();
        let layer = app.world().get::<SceneViewLayers>(camera).unwrap().layer;
        let geometry = app
            .world_mut()
            .spawn((
                SceneViewGeometry { camera },
                RenderLayers::none().with(layer),
            ))
            .id();

        // The exact demand changes but its former channel is no longer
        // present on any surviving geometry in this extraction boundary.
        app.world_mut()
            .get_mut::<SceneViewDemand>(camera)
            .unwrap()
            .output = SceneViewOutput::Observation { id: 2 };
        app.world_mut()
            .entity_mut(geometry)
            .insert(RenderLayers::none());
        app.update();
        assert_eq!(
            app.world().get::<SceneViewLayers>(camera).unwrap().layer,
            layer
        );
    }

    #[test]
    fn only_the_visible_explicit_main_binding_publishes_main_demand() {
        let mut app = App::new();
        app.init_resource::<lunco_viewport_core::SceneViewport>()
            .add_systems(
                Update,
                (publish_main_view_demand, publish_scene_view_layers).chain(),
            );
        let source = app.world_mut().spawn_empty().id();
        let first = output(app.world_mut(), source, 1);
        let second = output(app.world_mut(), source, 2);
        for camera in [first, second] {
            app.world_mut()
                .entity_mut(camera)
                .remove::<SceneViewDemand>()
                .insert(SceneCamera::default());
        }
        app.world_mut()
            .resource_mut::<lunco_viewport_core::SceneViewport>()
            .active_camera = Some(first);
        app.update();
        assert_eq!(
            app.world().get::<SceneViewDemand>(first).unwrap().output,
            SceneViewOutput::MainViewport
        );
        assert!(app.world().get::<SceneViewDemand>(second).is_none());
        app.world_mut()
            .resource_mut::<lunco_viewport_core::SceneViewport>()
            .active_camera = Some(second);
        app.update();
        assert!(app.world().get::<SceneViewLayers>(first).is_none());
        assert_eq!(
            app.world().get::<SceneViewDemand>(second).unwrap().source,
            second
        );
        // A camera on standby draws nothing and has its layer already; the cut
        // to it changes neither the layer nor the geometry on it.
        {
            let mut camera = app.world_mut().get_mut::<Camera>(first).unwrap();
            camera.is_active = false;
        }
        app.world_mut()
            .resource_mut::<lunco_viewport_core::SceneViewport>()
            .standby_camera = Some(first);
        app.update();
        assert_eq!(
            app.world().get::<SceneViewDemand>(first).unwrap().output,
            SceneViewOutput::Standby
        );
        let prepared = app.world().get::<SceneViewLayers>(first).unwrap().layer;
        assert_ne!(
            app.world().get::<SceneViewLayers>(second).unwrap().layer,
            prepared
        );
        {
            let mut viewport = app
                .world_mut()
                .resource_mut::<lunco_viewport_core::SceneViewport>();
            viewport.active_camera = Some(first);
            viewport.standby_camera = None;
        }
        // Selected, but not switched on yet.
        app.update();
        assert_eq!(
            app.world().get::<SceneViewDemand>(first).unwrap().output,
            SceneViewOutput::Standby
        );
        app.world_mut().get_mut::<Camera>(first).unwrap().is_active = true;
        app.update();
        assert_eq!(
            app.world().get::<SceneViewDemand>(first).unwrap().output,
            SceneViewOutput::MainViewport
        );
        assert_eq!(
            app.world().get::<SceneViewLayers>(first).unwrap().layer,
            prepared
        );
        assert!(app.world().get::<SceneViewLayers>(second).is_none());
        app.world_mut()
            .resource_mut::<lunco_viewport_core::SceneViewport>()
            .active_camera = Some(second);
        app.update();
        app.world_mut()
            .resource_mut::<lunco_viewport_core::SceneViewport>()
            .visible = false;
        app.update();
        assert!(app.world().get::<SceneViewDemand>(second).is_none());
        assert!(app.world().get::<SceneViewLayers>(second).is_none());
    }

    #[test]
    fn selected_main_shadow_origin_yields_to_an_explicit_origin_and_returns_after_removal() {
        let mut app = App::new();
        app.init_resource::<lunco_viewport_core::SceneViewport>()
            .add_systems(
                Update,
                (
                    publish_main_view_demand,
                    publish_scene_view_layers,
                    publish_default_shadow_origin,
                )
                    .chain(),
            );
        let source = app.world_mut().spawn_empty().id();
        let camera = output(app.world_mut(), source, 1);
        app.world_mut()
            .entity_mut(camera)
            .remove::<SceneViewDemand>()
            .insert(SceneCamera::default());
        app.world_mut()
            .resource_mut::<lunco_viewport_core::SceneViewport>()
            .active_camera = Some(camera);
        app.update();
        assert!(
            app.world()
                .get::<bevy::camera::ShadowLodOrigin>(camera)
                .is_some()
        );
        app.world_mut()
            .entity_mut(source)
            .insert(bevy::camera::ShadowLodOrigin);
        app.update();
        assert!(
            app.world()
                .get::<bevy::camera::ShadowLodOrigin>(camera)
                .is_none()
        );
        assert!(
            app.world()
                .get::<bevy::camera::ShadowLodOrigin>(source)
                .is_some()
        );
        app.world_mut()
            .entity_mut(source)
            .remove::<bevy::camera::ShadowLodOrigin>();
        app.update();
        assert!(
            app.world()
                .get::<bevy::camera::ShadowLodOrigin>(camera)
                .is_some()
        );
    }

    #[test]
    fn selected_capture_output_owns_shared_shadow_origin_not_its_source_or_feed() {
        let mut app = App::new();
        app.init_resource::<lunco_viewport_core::SceneViewport>()
            .add_systems(
                Update,
                (publish_scene_view_layers, publish_default_shadow_origin).chain(),
            );
        let source = app.world_mut().spawn_empty().id();
        let feed = output(app.world_mut(), source, 1);
        let capture = output(app.world_mut(), source, 2);
        app.world_mut()
            .get_mut::<SceneViewDemand>(capture)
            .unwrap()
            .output = SceneViewOutput::Capture { id: 0 };
        app.world_mut()
            .resource_mut::<lunco_viewport_core::SceneViewport>()
            .active_camera = Some(source);

        app.update();
        assert!(
            app.world()
                .get::<bevy::camera::ShadowLodOrigin>(capture)
                .is_some()
        );
        assert!(
            app.world()
                .get::<bevy::camera::ShadowLodOrigin>(feed)
                .is_none()
        );
        assert!(
            app.world()
                .get::<bevy::camera::ShadowLodOrigin>(source)
                .is_none()
        );

        app.world_mut()
            .resource_mut::<lunco_viewport_core::SceneViewport>()
            .active_camera = None;
        app.update();
        assert!(
            app.world()
                .get::<bevy::camera::ShadowLodOrigin>(capture)
                .is_none()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_render::camera::BloomLook;

    fn valid_quality_profile() -> lunco_render::RenderQualityProfile {
        lunco_render::RenderQualityProfile {
            directional_shadow_map_size: 1024,
            point_shadow_map_size: 512,
            directional_cascades: 2,
            shadow_filtering_quality: lunco_render::ShadowFilteringQuality::Hardware2x2,
            max_directional_shadow_casters: 1,
            max_point_shadow_casters: 1,
            max_spot_shadow_casters: 1,
            shadow_budget_bytes: 1024 * 1024 * 1024,
            horizon_shadow_cache_enabled: false,
            horizon_shadow_cache_sun_threshold_deg: 0.2,
            horizon_march_steps: 24,
            horizon_cache_samples_per_axis: 1,
            shadow_minimum_distance: 0.1,
            shadow_first_cascade_far_bound: 20.0,
            shadow_maximum_distance: 600.0,
            shadow_cascade_overlap: 0.1,
            shadow_depth_bias: 0.1,
            shadow_normal_bias: 4.0,
            camera_tone_map: ToneMap::AgX,
            camera_msaa: MsaaLevel::Off,
            camera_exposure_ev100: 16.0,
            render_failure_quiet_period_secs: 0.5,
            render_failure_give_up_after_secs: 5.0,
            editor_camera_bloom_enabled: false,
            camera_bloom_intensity: 0.0,
            camera_bloom_low_frequency_boost: 0.7,
            editor_preview_illuminance: 128_000.0,
            local_light_default_range: 20.0,
            local_shadow_map_near_z: 0.2,
            dome_cubemap_face_size: 512,
            primitive_sphere_longitudes: 24,
            primitive_sphere_latitudes: 16,
            primitive_radial_segments: 32,
            primitive_capsule_longitudes: 16,
            primitive_capsule_latitudes: 8,
            terrain_mesh_cache_bytes: 256 * 1024 * 1024,
            terrain_derived_map_resolution: 512,
            terrain_derived_ao_directions: 4,
            terrain_derived_ao_steps: 4,
            terrain_derived_ao_radius_fraction: 0.1,
            terrain_derived_roughness_base: 0.6,
            terrain_derived_roughness_saturation_radians: 0.6,
            terrain_derived_texture_anisotropy: 1,
            terrain_regolith_detail_resolution: 256,
            terrain_rock_max_instances: 2_000,
            terrain_rock_mesh_buckets: 3,
            terrain_rock_mesh_cube_count: 2,
            terrain_rock_lod_start_distance: 1_500.0,
            terrain_rock_lod_fade_distance: 300.0,
            terrain_lod_tile_resolution: 33,
            terrain_lod_cinematic_resolution: 1025,
            terrain_lod_pixel_error: 4.0,
            terrain_lod_max_depth: 6,
            terrain_lod_probe_resolution: 5,
            terrain_lod_bakes_per_frame: 8,
            terrain_lod_max_inflight_bakes: 16,
            terrain_lod_tile_budget: 256,
            terrain_lod_cover_edits_per_frame: 16,
            terrain_lod_hysteresis_ratio: 1.2,
            terrain_lod_morph_start_ratio: 0.45,
            nurbs_surface_samples_per_control_span: 3,
            nurbs_surface_minimum_subdivisions: 6,
            nurbs_surface_maximum_subdivisions: 64,
            nurbs_trim_curve_samples: 12,
            nurbs_trim_minimum_subdivisions: 8,
            nurbs_trim_maximum_subdivisions: 48,
            curve_samples_per_segment: 4,
            curve_radial_segments: 6,
        }
    }

    fn app() -> App {
        let mut a = App::new();
        a.add_plugins(MinimalPlugins);
        let mut settings = lunco_render::RenderingQualitySettings::default();
        settings.apply_profile(valid_quality_profile());
        assert!(settings.validated_profile().is_ok());
        a.insert_resource(settings);
        build(&mut a);
        a
    }

    /// The camera identity is render-free: a domain crate filters on `SceneCamera`,
    /// and the pipeline half is attached here.
    #[test]
    fn scene_camera_gains_a_pipeline() {
        let mut a = app();
        let e = a.world_mut().spawn(SceneCamera::agx()).id();
        a.update();
        assert!(a.world().entity(e).contains::<Camera3d>());
        assert_eq!(
            a.world().entity(e).get::<Tonemapping>(),
            Some(&Tonemapping::AgX)
        );
    }

    #[test]
    fn scene_camera_clears_starfield_backdrop_to_black() {
        let mut a = app();
        let e = a.world_mut().spawn(SceneCamera::default()).id();
        a.update();

        let ClearColorConfig::Custom(clear_color) =
            a.world().entity(e).get::<Camera>().unwrap().clear_color
        else {
            panic!("scene cameras must use an explicit clear color");
        };
        assert_eq!(clear_color.to_linear(), Color::BLACK.to_linear());
    }

    #[test]
    fn scene_camera_disables_unused_cluster_grid() {
        let mut a = app();
        let e = a.world_mut().spawn(SceneCamera::default()).id();
        a.update();

        assert!(matches!(
            a.world().entity(e).get::<ClusterConfig>(),
            Some(ClusterConfig::Single)
        ));
        assert!(a.world().entity(e).contains::<AutoClusterConfig>());
    }

    #[test]
    fn direct_render_camera_uses_the_same_cluster_policy() {
        let mut a = app();
        let e = a.world_mut().spawn(Camera3d::default()).id();
        a.update();

        assert!(matches!(
            a.world().entity(e).get::<ClusterConfig>(),
            Some(ClusterConfig::Single)
        ));
        assert!(a.world().entity(e).contains::<AutoClusterConfig>());
    }

    #[test]
    fn only_an_active_camera_has_more_than_one_cluster() {
        let mut a = app();
        let camera = a.world_mut().spawn(SceneCamera::default()).id();
        a.world_mut().spawn(PointLight::default());
        for active in [true, false, true] {
            // A capture switches a camera without marking it as changed.
            a.world_mut()
                .get_mut::<Camera>(camera)
                .unwrap()
                .bypass_change_detection()
                .is_active = active;
            a.update();
            let config = a.world().entity(camera).get::<ClusterConfig>();
            assert_eq!(matches!(config, Some(ClusterConfig::FixedZ { .. })), active);
            assert_eq!(matches!(config, Some(ClusterConfig::Single)), !active);
        }
    }

    #[test]
    fn automatic_cluster_config_tracks_light_lifecycle() {
        let mut a = app();
        let camera = a.world_mut().spawn(SceneCamera::default()).id();
        a.update();
        let point_light = a.world_mut().spawn(PointLight::default()).id();
        a.update();

        assert!(matches!(
            a.world().entity(camera).get::<ClusterConfig>(),
            Some(ClusterConfig::FixedZ { .. })
        ));

        a.world_mut().despawn(point_light);
        a.update();
        assert!(matches!(
            a.world().entity(camera).get::<ClusterConfig>(),
            Some(ClusterConfig::Single)
        ));
    }

    #[test]
    fn cluster_policy_covers_entities_spawned_before_first_update() {
        let mut a = app();
        a.world_mut().spawn(PointLight::default());
        let camera = a.world_mut().spawn(Camera3d::default()).id();
        a.update();

        assert!(matches!(
            a.world().entity(camera).get::<ClusterConfig>(),
            Some(ClusterConfig::FixedZ { .. })
        ));
    }

    #[test]
    fn explicit_cluster_config_is_not_rewritten() {
        let mut a = app();
        let camera = a
            .world_mut()
            .spawn((SceneCamera::default(), ClusterConfig::Single))
            .id();
        a.update();

        assert!(matches!(
            a.world().entity(camera).get::<ClusterConfig>(),
            Some(ClusterConfig::Single)
        ));
        assert!(!a.world().entity(camera).contains::<AutoClusterConfig>());
    }

    /// **R4, half one.** MSAA was never configured anywhere, so Bevy ran its
    /// default 4× on a full-screen terrain. The balanced request is 2× on every
    /// target unless Graphics settings explicitly choose another value.
    #[test]
    fn msaa_is_actually_configured() {
        let mut a = app();
        let e = a.world_mut().spawn(SceneCamera::default()).id();
        a.update();
        let expected = Msaa::Sample2;
        assert_eq!(a.world().entity(e).get::<Msaa>(), Some(&expected));
    }

    /// **R4, half two.** Four crates configured Bloom on a camera with no HDR target,
    /// where it renders nothing and still costs a downsample/upsample chain. Asking
    /// for it without hdr must be refused, not silently honoured.
    #[test]
    fn bloom_without_hdr_is_refused() {
        let mut a = app();
        let e = a
            .world_mut()
            .spawn((SceneCamera {
                bloom: Some(BloomLook::new(0.15, 0.7)),
                hdr: false,
                ..Default::default()
            },))
            .id();
        a.update();
        assert!(
            !a.world().entity(e).contains::<Bloom>(),
            "bloom on an LDR camera must not attach"
        );
    }

    /// ...and `with_bloom` makes the correct thing the easy thing.
    #[test]
    fn with_bloom_turns_on_hdr() {
        let mut a = app();
        let e = a
            .world_mut()
            .spawn(SceneCamera::default().with_bloom(BloomLook::new(0.15, 0.7)))
            .id();
        a.update();
        assert!(a.world().entity(e).contains::<Bloom>());
        assert!(a.world().entity(e).contains::<Hdr>(), "bloom implies hdr");
    }

    #[test]
    fn fast_profile_turns_off_hdr_bloom_and_msaa() {
        let mut a = app();
        a.insert_resource(RenderProfile::Fast);
        let e = a
            .world_mut()
            .spawn(SceneCamera::default().with_bloom(BloomLook::new(0.15, 0.7)))
            .id();
        a.update();

        let entity = a.world().entity(e);
        assert_eq!(entity.get::<Msaa>(), Some(&Msaa::Off));
        assert_eq!(entity.get::<Tonemapping>(), Some(&Tonemapping::Linear));
        assert!(!entity.contains::<Hdr>());
        assert!(!entity.contains::<Bloom>());
    }

    /// The interface takes this format before the first scene camera exists.
    #[test]
    fn the_format_of_a_look_is_the_format_its_camera_gets() {
        for profile in [RenderProfile::Standard, RenderProfile::Fast] {
            let mut a = app();
            a.insert_resource(profile);
            for bloom in [0.0, 0.15] {
                let mut settings = *a
                    .world()
                    .resource::<lunco_render::RenderingQualitySettings>();
                settings.camera_msaa = MsaaLevel::X2;
                settings.camera_bloom_intensity = bloom;
                a.insert_resource(settings);
                let quality = settings.validated_profile().unwrap();
                let (look, _) = lunco_render::scene_camera_look_with_profile(None, quality);
                let camera = a
                    .world_mut()
                    .spawn((SceneCamera::default(), lunco_render::GraphicsCameraDefaults))
                    .id();
                a.update();
                let camera = a.world().entity(camera);
                assert_eq!(
                    scene_camera_format(&look, profile),
                    (*camera.get::<Msaa>().unwrap(), camera.contains::<Hdr>()),
                    "{profile:?} with bloom {bloom}"
                );
            }
        }
    }

    #[test]
    fn graphics_settings_update_only_engine_owned_cameras() {
        let mut a = app();
        let owned = a
            .world_mut()
            .spawn((SceneCamera::default(), lunco_render::GraphicsCameraDefaults))
            .id();
        let explicit = a
            .world_mut()
            .spawn(SceneCamera {
                bloom: Some(BloomLook::new(0.4, 0.2)),
                hdr: false,
                ..Default::default()
            })
            .id();
        a.update();

        a.world_mut()
            .resource_mut::<lunco_render::RenderingQualitySettings>()
            .camera_bloom_intensity = 0.0;
        a.update();

        assert!(
            a.world()
                .entity(owned)
                .get::<SceneCamera>()
                .unwrap()
                .bloom
                .is_none()
        );
        assert!(!a.world().entity(owned).get::<SceneCamera>().unwrap().hdr);
        assert_eq!(
            a.world()
                .entity(explicit)
                .get::<SceneCamera>()
                .unwrap()
                .bloom,
            Some(BloomLook::new(0.4, 0.2))
        );
        assert!(!a.world().entity(explicit).get::<SceneCamera>().unwrap().hdr);
    }

    #[test]
    fn editor_bloom_policy_survives_scene_override_and_graphics_changes() {
        let mut profile = lunco_render::RenderingQualitySettings::default().profile();
        profile.camera_bloom_low_frequency_boost = 0.7;
        let mut editor = SceneCamera::default();
        let mut scene = SceneCamera::default();
        apply_camera_quality(&mut editor, profile, Some(0.42), true);
        apply_camera_quality(&mut scene, profile, Some(0.42), false);
        assert!(editor.bloom.is_none());
        assert!(!editor.hdr);
        assert_eq!(scene.bloom, Some(BloomLook::new(0.42, 0.7)));
        assert!(scene.hdr);
        profile.editor_camera_bloom_enabled = true;
        apply_camera_quality(&mut editor, profile, Some(0.42), true);
        assert_eq!(editor.bloom, scene.bloom);
        profile.editor_camera_bloom_enabled = false;
        apply_camera_quality(&mut editor, profile, Some(0.42), true);
        assert!(editor.bloom.is_none());
        // Verify that the pipeline actually removes an existing bloom pass.
        let mut a = app();
        let e = a.world_mut().spawn(scene).id();
        a.update();
        assert!(a.world().entity(e).contains::<Bloom>());
        *a.world_mut()
            .entity_mut(e)
            .get_mut::<SceneCamera>()
            .unwrap() = editor;
        a.update();
        assert!(!a.world().entity(e).contains::<Bloom>());
    }

    #[test]
    fn authored_scene_bloom_overrides_graphics_default() {
        let mut a = app();
        let e = a
            .world_mut()
            .spawn((SceneCamera::default(), lunco_render::GraphicsCameraDefaults))
            .id();
        a.update();

        a.world_mut()
            .resource_mut::<lunco_render::SceneBloomOverride>()
            .intensity = Some(0.42);
        a.update();

        assert_eq!(
            a.world().entity(e).get::<SceneCamera>().unwrap().bloom,
            Some(BloomLook::new(0.42, 0.7))
        );
        assert!(a.world().entity(e).get::<SceneCamera>().unwrap().hdr);
    }

    fn despawn_scene_cameras(mut commands: Commands, cameras: Query<Entity, With<SceneCamera>>) {
        for entity in &cameras {
            commands.entity(entity).try_despawn();
        }
    }

    #[test]
    fn changed_camera_rebind_ignores_deferred_scene_despawn() {
        let mut a = app();
        let entity = a
            .world_mut()
            .spawn((SceneCamera::default(), Camera::default()))
            .id();
        a.update();

        a.world_mut()
            .get_mut::<SceneCamera>(entity)
            .unwrap()
            .tone_map = ToneMap::AgX;
        a.add_systems(
            Update,
            despawn_scene_cameras.before(rebind_changed_scene_camera),
        );
        a.update();

        assert!(a.world().get_entity(entity).is_err());
    }
}

#[cfg(test)]
mod lens_tests {
    use super::*;

    fn lens(focus_distance: f32) -> lunco_render::CameraLens {
        lunco_render::CameraLens {
            f_stop: 2.8,
            focal_length: 3.5,
            sensor_height: 1.5,
            focus_distance,
        }
    }

    #[test]
    fn a_raster_camera_takes_the_depth_of_field_of_its_lens_and_a_traced_one_does_not() {
        let mut app = App::new();
        app.add_systems(Update, sync_depth_of_field);
        let own = app
            .world_mut()
            .spawn((Camera3d::default(), lens(70.0)))
            .id();
        let pinhole = app.world_mut().spawn(Camera3d::default()).id();
        // A lens whose focus is not solved yet blurs nothing.
        let unsolved = app.world_mut().spawn((Camera3d::default(), lens(0.0))).id();
        // A camera that draws for another one takes that one's lens.
        let drawing = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                lunco_render::camera::SceneViewDemand {
                    source: own,
                    output: lunco_render::camera::SceneViewOutput::Capture { id: 1 },
                },
            ))
            .id();
        app.update();

        for camera in [own, drawing] {
            let dof = app
                .world()
                .get::<DepthOfField>(camera)
                .expect("an open lens blurs by depth");
            assert_eq!(dof.focal_distance, 70.0);
            assert_eq!(dof.aperture_f_stops, 2.8);
            assert_eq!(dof.sensor_height, 1.5);
        }
        assert!(app.world().get::<DepthOfField>(pinhole).is_none());
        assert!(app.world().get::<DepthOfField>(unsolved).is_none());

        // The focus moves with the lens.
        app.world_mut()
            .get_mut::<lunco_render::CameraLens>(own)
            .unwrap()
            .focus_distance = 40.0;
        app.update();
        assert_eq!(
            app.world()
                .get::<DepthOfField>(drawing)
                .unwrap()
                .focal_distance,
            40.0
        );

        // The path tracer sends its rays through the lens: no post effect on top.
        app.insert_resource(lunco_render::RendererStatus {
            requested: lunco_render::RenderingBackend::PathTracer,
            ..default()
        });
        app.update();
        assert!(app.world().get::<DepthOfField>(own).is_none());
        assert!(app.world().get::<DepthOfField>(drawing).is_none());
    }
}
