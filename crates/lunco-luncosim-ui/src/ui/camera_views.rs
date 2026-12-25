//! Camera views: windows over the scene that show a camera's live image, and
//! the window of image controls.
//!
//! Every view of [`CameraFeeds`] that no authored surface shows has a copy of
//! the `camera_view` surface. The user's placement of it is kept with the other
//! runtime surfaces in [`RuntimeSurfaceLayouts`]. The image controls are a
//! property panel about one view or one scene camera.

use bevy::camera::Exposure;
use bevy::prelude::*;
use bevy_egui::egui;
use lunco_capture::camera_feed::{
    CameraFeed, CameraFeeds, SetCameraFeed, SetCameraFeedResolution, SetCameraImageEffects,
};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{
    Command, GlobalEntityId, MarkClientLocalExt, entity_display_name,
    markers::{Callsign, CatalogEntryId},
    on_command, register_commands,
};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_render::camera::ViewportExposureSettings;
use lunco_render::camera_image::{CameraImageEffects, CameraImageMode};
use lunco_ui::property_panel::{Limits, Rows, publish_property_panel};
use lunco_ui::{RuntimeUiCapabilities, RuntimeUiInstances, instance_surface};
use lunco_usd_bevy_camera::camera_switch::CameraSelectionStatus;
use lunco_workbench_core::presentation::HelpAnchors;
use lunco_workbench_core::{PanelCtx, WorkbenchSnapshot};
use lunco_workbench_state::{RuntimeSurfaceLayout, RuntimeSurfaceLayouts};
use std::collections::BTreeMap;

use super::camera_feed::{CameraFeedUiState, ImageSubject};
use super::camera_feed_images::{CameraFeedNodes, VIEW_SURFACE};

/// The surface and exposure namespace of the image controls.
pub(super) const CONTROLS: &str = "camera_image_controls";
/// The size of a view the user has not sized, as its surface declares it.
pub(super) const DEFAULT_SIZE: [f32; 2] = [420.0, 300.0];
/// The smallest view, as its surface declares it.
pub(super) const MIN_SIZE: [f32; 2] = [360.0, 180.0];
/// The fixed resolutions a view offers.
const RESOLUTIONS: [[u32; 2]; 6] = [
    [480, 270],
    [640, 360],
    [1280, 720],
    [1920, 1080],
    [2560, 1440],
    [3840, 2160],
];
/// The name of the cameras that belong to no vehicle.
const SCENE_GROUP: &str = "Scene views";

/// Show a scene camera in a camera view. The view is named after the camera.
#[Command(window)]
pub struct ShowCameraInView {
    pub feed: u64,
    pub camera: GlobalEntityId,
}

#[on_command(ShowCameraInView)]
fn show_camera_in_view(
    trigger: On<ShowCameraInView>,
    feeds: Res<CameraFeeds>,
    cameras: Query<(&GlobalEntityId, &Name), With<Projection>>,
    mut commands: Commands,
) -> Result<Ack, String> {
    if !feeds.instances.contains_key(&trigger.feed) {
        return Err(format!("no camera view {} exists", trigger.feed));
    }
    let (ids, paths): (Vec<_>, Vec<_>) = cameras
        .iter()
        .map(|(id, name)| (*id, name.as_str().to_owned()))
        .unzip();
    let at = ids
        .iter()
        .position(|id| *id == trigger.camera)
        .ok_or("that camera is not in the scene")?;
    let label = lunco_camera_core::camera_display_labels(&paths).swap_remove(at);
    commands.trigger(SetCameraFeed {
        feed: Some(trigger.feed),
        source: Some(trigger.camera),
        label,
        width: None,
        height: None,
        minimum_scene_items: None,
    });
    Ok(Ack::new(OpId::new()))
}

register_commands!(show_camera_in_view);

/// The id of a view's surface, which is also its exposure namespace.
pub(super) fn surface(view: u64) -> String {
    instance_surface(VIEW_SURFACE, view)
}

/// The scene cameras a view can show, in the order they are offered.
#[derive(Default, PartialEq)]
struct Catalog {
    identities: Vec<(GlobalEntityId, String)>,
    groups: BTreeMap<String, String>,
    /// Identity, group and label of each camera, by group and label.
    offers: Vec<(GlobalEntityId, String, String)>,
}

impl Catalog {
    fn new(identities: Vec<(GlobalEntityId, String)>, groups: BTreeMap<String, String>) -> Self {
        let paths: Vec<_> = identities.iter().map(|(_, path)| path.clone()).collect();
        let labels = lunco_camera_core::camera_display_labels(&paths);
        let mut owners: Vec<_> = groups.values().cloned().collect();
        owners.sort();
        owners.dedup();
        let owner_labels: BTreeMap<_, _> = owners
            .iter()
            .cloned()
            .zip(lunco_camera_core::camera_display_labels(&owners))
            .collect();
        let mut offers: Vec<_> = identities
            .iter()
            .zip(labels)
            .map(|((id, path), label)| {
                let group = groups
                    .get(path)
                    .and_then(|owner| owner_labels.get(owner))
                    .map_or(SCENE_GROUP, String::as_str);
                (*id, group.to_owned(), label, path.clone())
            })
            .collect();
        offers.sort_by(|a, b| (&a.1, &a.2, &a.3).cmp(&(&b.1, &b.2, &b.3)));
        Self {
            identities,
            groups,
            offers: offers
                .into_iter()
                .map(|(id, group, label, _)| (id, group, label))
                .collect(),
        }
    }

    fn label(&self, camera: GlobalEntityId) -> Option<&str> {
        self.offers
            .iter()
            .find(|(id, ..)| *id == camera)
            .map(|(_, _, label)| label.as_str())
    }

    /// The rows of the Camera menu. With cameras of several vehicles, each
    /// vehicle is a row that leads to its cameras.
    fn rows(&self, shown: Option<GlobalEntityId>) -> Vec<ExposureValue> {
        let mut groups: Vec<&str> = self.offers.iter().map(|(_, group, _)| &**group).collect();
        groups.dedup();
        let nested = groups.len() > 1;
        let mut rows = Vec::with_capacity(self.offers.len() + groups.len());
        if nested {
            for group in &groups {
                rows.push(ExposureValue::row(
                    &format!("group:{group}"),
                    &[("label", *group), ("opens", *group)],
                ));
            }
        }
        for (id, group, label) in &self.offers {
            let label = marked(label, shown == Some(*id));
            let key = id.get().to_string();
            rows.push(if nested {
                ExposureValue::row(&key, &[("label", &label), ("list", group)])
            } else {
                ExposureValue::row(&key, &[("label", &label)])
            });
        }
        rows
    }
}

/// A menu label, with a tick when it is the current choice.
fn marked(label: &str, current: bool) -> String {
    if current {
        format!("✓ {label}")
    } else {
        label.to_owned()
    }
}

/// The title of a view: its camera, or its number while it has none.
pub(super) fn title(view: u64, feed: &CameraFeed, camera_label: Option<&str>) -> String {
    if feed.source.is_none() {
        format!("Camera view {view}")
    } else if feed.label.starts_with('/') {
        camera_label.unwrap_or(&feed.label).to_owned()
    } else {
        feed.label.clone()
    }
}

/// The rows of the Resolution menu of `feed`. A row that can be chosen holds
/// the fields of the `SetCameraFeedResolution` it stands for.
fn resolution_rows(feed: &CameraFeed, app_window: Option<[u32; 2]>) -> Vec<ExposureValue> {
    let key = |[width, height]: [u32; 2]| format!("{width}x{height}");
    let fixed_row = |[width, height]: [u32; 2], label: &str| {
        ExposureValue::row(
            &key([width, height]),
            &[
                ("label", label),
                ("match_window", "false"),
                ("width", &width.to_string()),
                ("height", &height.to_string()),
            ],
        )
    };
    let size = |[width, height]: [u32; 2]| format!("{width} × {height}");
    let fixed = |size: [u32; 2]| !feed.match_window && [feed.width, feed.height] == size;
    let mut rows = vec![ExposureValue::row(
        "now",
        &[
            (
                "label",
                &format!("Now {} pixels", size([feed.width, feed.height])),
            ),
            ("disabled", "true"),
        ],
    )];
    if let Some(error) = &feed.resolution_error {
        rows.push(ExposureValue::row(
            "problem",
            &[("label", error), ("disabled", "true")],
        ));
    }
    rows.push(ExposureValue::row(
        "match",
        &[
            (
                "label",
                &marked("Follow the size of this view", feed.match_window),
            ),
            ("match_window", "true"),
            ("width", ""),
            ("height", ""),
        ],
    ));
    let app_window = app_window.filter(|size| !RESOLUTIONS.contains(size));
    if let Some(window) = app_window {
        let label = format!("App window: {}", size(window));
        rows.push(fixed_row(window, &marked(&label, fixed(window))));
    }
    for resolution in RESOLUTIONS {
        rows.push(fixed_row(
            resolution,
            &marked(&size(resolution), fixed(resolution)),
        ));
    }
    rows
}

/// Where the view `index` goes before the user places it: a grid from the top
/// left of the scene.
fn first_place(scene: egui::Rect, index: usize) -> RuntimeSurfaceLayout {
    let [width, height] = DEFAULT_SIZE;
    let (column, row) = ((index % 3) as f32, (index / 3) as f32);
    RuntimeSurfaceLayout {
        left: scene.min.x + 16.0 + column * (width + 16.0),
        top: scene.min.y + 52.0 + row * (height + 16.0),
        size: Some(DEFAULT_SIZE),
    }
}

/// One window for every view that no authored surface shows, with its title,
/// its menus and whether it is in sight.
fn publish_views(
    feeds: Res<CameraFeeds>,
    drawn: Res<CameraFeedNodes>,
    workbench: Res<WorkbenchSnapshot>,
    selection: Res<CameraSelectionStatus>,
    cameras: Query<(&GlobalEntityId, &Name), With<Projection>>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    anchors: Res<HelpAnchors>,
    mut state: ResMut<CameraFeedUiState>,
    mut instances: ResMut<RuntimeUiInstances>,
    mut layouts: ResMut<RuntimeSurfaceLayouts>,
    mut exposures: ResMut<EngineExposures>,
    mut catalog: Local<Catalog>,
    mut app_window: Local<Option<[u32; 2]>>,
    mut published: Local<Vec<u64>>,
) {
    let known = |view: &u64| feeds.instances.contains_key(view);
    if !state.views().all(|view| known(&view)) {
        state.retain_views(known);
    }
    let cameras_changed = catalog.groups != selection.camera_group_paths
        || !cameras
            .iter()
            .map(|(id, name)| (*id, name.as_str()))
            .eq(catalog
                .identities
                .iter()
                .map(|(id, path)| (*id, path.as_str())));
    if cameras_changed {
        *catalog = Catalog::new(
            cameras
                .iter()
                .map(|(id, name)| (*id, name.as_str().to_owned()))
                .collect(),
            selection.camera_group_paths.clone(),
        );
    }
    let window = windows
        .single()
        .ok()
        .map(|window| [window.physical_width(), window.physical_height()]);
    let window_changed = std::mem::replace(&mut *app_window, window) != window;
    if !(cameras_changed
        || window_changed
        || feeds.is_changed()
        || drawn.is_changed()
        || workbench.is_changed()
        || state.is_changed())
    {
        return;
    }

    let shown: Vec<(u64, &CameraFeed)> = feeds
        .instances
        .iter()
        .filter(|(view, _)| !drawn.authored.contains(view))
        .map(|(view, feed)| (*view, feed))
        .collect();
    let titles: Vec<String> = shown
        .iter()
        .map(|(view, feed)| {
            let camera = feed.source.and_then(|camera| catalog.label(camera));
            title(*view, feed, camera)
        })
        .collect();
    RuntimeUiInstances::set(
        instances.reborrow(),
        VIEW_SURFACE,
        shown
            .iter()
            .zip(&titles)
            .map(|((view, _), title)| (view.to_string(), Some(title.clone()))),
    );
    for view in published.iter().filter(|view| !known(view)) {
        exposures.remove_surface(&surface(*view));
    }
    *published = feeds.instances.keys().copied().collect();
    for (index, ((view, feed), title)) in shown.iter().zip(titles).enumerate() {
        let surface = surface(*view);
        if layouts.get(&surface).is_none()
            && let Some(scene) = anchors.scene_area()
        {
            layouts.set(surface.clone(), first_place(scene, index));
        }
        let resolution = if feed.resolution_error.is_some() {
            "Res !"
        } else if feed.match_window {
            "Window"
        } else {
            "Res"
        };
        let unmeasured = exposures
            .surfaces
            .get(&surface)
            .is_none_or(|published| !published.properties.contains_key("image_w"));
        let mut writer = exposures.writer(&surface);
        if unmeasured {
            // The image fills its room until `fit_images` has measured it.
            writer.property("image_w", "100%");
            writer.property("image_h", "100%");
        }
        writer.property("feed", view.to_string());
        writer.property("title", title);
        writer.property("resolution", resolution);
        writer.property("bound", feed.source.is_some());
        writer.property("cameras", ExposureValue::Array(catalog.rows(feed.source)));
        writer.property(
            "resolutions",
            ExposureValue::Array(resolution_rows(feed, window)),
        );
        writer.visible(state.is_shown(*view, &workbench));
    }
}

/// Size each view's image to the room its window has. A view that follows its
/// window asks for that many pixels once the user stops sizing the window.
fn fit_images(
    feeds: Res<CameraFeeds>,
    drawn: Res<CameraFeedNodes>,
    parents: Query<&ChildOf>,
    boxes: Query<&ComputedNode>,
    pointer: Res<ButtonInput<MouseButton>>,
    mut exposures: ResMut<EngineExposures>,
    mut asked: Local<BTreeMap<u64, ([u32; 2], u64)>>,
    mut commands: Commands,
) {
    asked.retain(|view, _| {
        feeds
            .instances
            .get(view)
            .is_some_and(|feed| feed.match_window)
    });
    for (view, image) in &drawn.windows {
        let Some(feed) = feeds.instances.get(view) else {
            continue;
        };
        let Some(room) = parents
            .get(*image)
            .ok()
            .and_then(|parent| boxes.get(parent.parent()).ok())
        else {
            continue;
        };
        // Physical pixels: the render target has that many.
        let pixels = room.size();
        if !(pixels.x >= 1.0 && pixels.y >= 1.0) {
            continue;
        }
        let (width, height) = if feed.match_window {
            let measured = [pixels.x.round() as u32, pixels.y.round() as u32];
            let request = (measured, feeds.allocation_revision);
            if measured == [feed.width, feed.height] {
                asked.remove(view);
            } else if !pointer.pressed(MouseButton::Left) && asked.get(view) != Some(&request) {
                asked.insert(*view, request);
                commands.trigger(SetCameraFeedResolution {
                    feed: *view,
                    match_window: true,
                    width: Some(measured[0]),
                    height: Some(measured[1]),
                });
            }
            ("100%".to_owned(), "100%".to_owned())
        } else {
            let room = pixels * room.inverse_scale_factor();
            let ratio = feed.width as f32 / feed.height as f32;
            let width = room.x.min(room.y * ratio).floor();
            (
                format!("{width}px"),
                format!("{}px", (width / ratio).floor()),
            )
        };
        let surface = surface(*view);
        let mut writer = exposures.writer(&surface);
        writer.property("image_w", width);
        writer.property("image_h", height);
    }
}

/// What the image controls are about, as found in the scene.
struct Controls {
    title: String,
    /// The path of a scene camera.
    path: Option<String>,
    feed: Option<u64>,
    source: Option<GlobalEntityId>,
    effects: CameraImageEffects,
    /// The exposure the image has while it has none of its own.
    inherited_ev100: f64,
}

type SceneCameras = (
    &'static GlobalEntityId,
    &'static Name,
    Option<&'static Callsign>,
    Option<&'static CatalogEntryId>,
    Option<&'static CameraImageEffects>,
    Option<&'static Exposure>,
);

fn exposure_ev100(exposure: Option<&Exposure>) -> f64 {
    f64::from(exposure.copied().unwrap_or_default().ev100)
}

/// Show the image controls of their subject. A view that was closed takes the
/// controls with it; the main camera's controls wait for a camera.
fn publish_controls(
    world: &mut World,
    cameras: &mut QueryState<SceneCameras, With<Projection>>,
    exposures: &mut QueryState<&Exposure>,
    mut shown: Local<bool>,
) {
    let subject = world.resource::<CameraFeedUiState>().image_subject();
    let controls = match subject {
        None => None,
        Some(ImageSubject::View(view)) => {
            let feed = world.resource::<CameraFeeds>().instances.get(&view);
            feed.map(|feed| {
                let exposure = feed
                    .render_camera()
                    .and_then(|camera| exposures.get(world, camera).ok());
                Some(Controls {
                    title: format!("Image of {}", title(view, feed, None)),
                    path: None,
                    feed: Some(view),
                    source: None,
                    effects: feed.effects.clone(),
                    inherited_ev100: exposure_ev100(exposure),
                })
            })
        }
        Some(ImageSubject::Camera(camera)) => {
            let active = world
                .resource::<CameraSelectionStatus>()
                .active_name
                .clone();
            let viewport = world.resource::<ViewportExposureSettings>().ev100;
            let found = cameras.iter(world).find(|(id, name, ..)| match camera {
                Some(camera) => **id == camera,
                None => active.as_deref() == Some(name.as_str()),
            });
            Some(found.map(
                |(id, name, callsign, catalog, effects, exposure)| Controls {
                    title: format!(
                        "Image of {}",
                        entity_display_name(Some(name), callsign, catalog)
                    ),
                    path: Some(name.as_str().to_owned()),
                    feed: None,
                    source: Some(*id),
                    effects: effects.cloned().unwrap_or_default(),
                    inherited_ev100: viewport.unwrap_or_else(|| exposure_ev100(exposure)),
                },
            ))
        }
    };
    let Some(controls) = controls else {
        if std::mem::take(&mut *shown) {
            world.resource_mut::<CameraFeedUiState>().close_image();
            world
                .resource_mut::<EngineExposures>()
                .writer(CONTROLS)
                .visible(false);
        }
        return;
    };
    *shown = true;
    let subject = match &controls {
        Some(Controls {
            feed: Some(view), ..
        }) => format!("view-{view}"),
        Some(Controls {
            source: Some(camera),
            ..
        }) => format!("camera-{}", camera.get()),
        _ => "camera-none".to_owned(),
    };
    let title = controls
        .as_ref()
        .map_or("Camera image", |controls| &controls.title)
        .to_owned();
    publish_property_panel(world, CONTROLS, subject, |rows, _| match &controls {
        Some(controls) => image_rows(rows, controls),
        None => rows.note("Select a main camera to edit its image."),
    });
    world
        .resource_mut::<EngineExposures>()
        .writer(CONTROLS)
        .property("title", title);
}

/// An edit that changes the image effects with `change` and sends them to the
/// owner of the image.
fn edit<T>(
    controls: &Controls,
    change: impl Fn(&mut CameraImageEffects, T) + Send + Sync + 'static,
) -> impl Fn(&mut PanelCtx, T) + Send + Sync + 'static {
    let (feed, source, effects) = (controls.feed, controls.source, controls.effects.clone());
    move |ctx, value| {
        let mut settings = effects.clone();
        change(&mut settings, value);
        ctx.trigger(SetCameraImageEffects {
            feed,
            source,
            settings,
        });
    }
}

fn image_rows(rows: &mut Rows, controls: &Controls) {
    let effects = &controls.effects;
    if let Some(path) = &controls.path {
        rows.note(path);
    }
    let modes = [("color", "Color"), ("depth", "Depth")]
        .map(|(key, label)| (key.to_owned(), label.to_owned()));
    let mode = match effects.mode {
        CameraImageMode::Color => "color",
        CameraImageMode::Depth => "depth",
    };
    let set_mode = edit(controls, |effects, mode: CameraImageMode| {
        effects.mode = mode;
    });
    rows.choice("mode", "Shows", mode, modes, move |ctx, key| {
        set_mode(
            ctx,
            if key == "depth" {
                CameraImageMode::Depth
            } else {
                CameraImageMode::Color
            },
        );
    });

    let inherited = controls.inherited_ev100;
    rows.flag(
        "fixed-exposure",
        "Fixed color exposure",
        effects.exposure_ev100.is_some(),
        edit(controls, move |effects, fixed: bool| {
            effects.exposure_ev100 = fixed.then_some(inherited);
        }),
    );
    if let Some(ev100) = effects.exposure_ev100 {
        rows.hint("Lower EV100 brightens the image. Higher EV100 darkens it.")
            .number(
                "exposure",
                "Exposure",
                ev100,
                Limits::free(0.1).unit("EV100"),
                edit(controls, |effects, ev100| {
                    effects.exposure_ev100 = Some(ev100);
                }),
            );
        if ev100 != inherited {
            let reset = edit(controls, move |effects, ()| {
                effects.exposure_ev100 = Some(inherited);
            });
            rows.action(
                "reset-exposure",
                &format!("Reset to {inherited:.1} EV100"),
                move |ctx| reset(ctx, ()),
            );
        }
    }
    if effects.mode == CameraImageMode::Depth {
        rows.note("Opaque axial depth in metres: near red, then yellow, far green; sky black.");
        rows.number(
            "near",
            "Near",
            effects.near_m,
            Limits::free(0.1)
                .within(Some(0.0), Some(effects.far_m - 0.001))
                .unit("m"),
            edit(controls, |effects, near| effects.near_m = near),
        );
        rows.number(
            "far",
            "Far",
            effects.far_m,
            Limits::free(1.0)
                .within(Some(effects.near_m + 0.001), Some(1.0e7))
                .unit("m"),
            edit(controls, |effects, far| effects.far_m = far),
        );
    }

    rows.heading("Sensor noise");
    let noise = |rows: &mut Rows,
                 name: &str,
                 label: &str,
                 value: f64,
                 set: fn(&mut CameraImageEffects, f64)| {
        rows.number(
            name,
            label,
            value,
            Limits::range(0.0, 1.0),
            edit(controls, set),
        );
    };
    noise(
        rows,
        "read-noise",
        "Read noise σ",
        effects.read_noise,
        |e, v| {
            e.read_noise = v;
        },
    );
    noise(
        rows,
        "shot-noise",
        "Shot noise",
        effects.shot_noise,
        |e, v| {
            e.shot_noise = v;
        },
    );
    noise(rows, "row-noise", "Row noise", effects.row_noise, |e, v| {
        e.row_noise = v;
    });
    noise(
        rows,
        "dropout",
        "Dropout fraction",
        effects.dropout,
        |e, v| {
            e.dropout = v;
        },
    );
    rows.flag(
        "animated",
        "Animate noise",
        effects.animated,
        edit(controls, |effects, animated| effects.animated = animated),
    );
    rows.number(
        "seed",
        "Seed",
        f64::from(effects.seed),
        Limits::free(1.0)
            .within(Some(0.0), Some(f64::from(u32::MAX)))
            .whole(),
        edit(controls, |effects, seed: f64| effects.seed = seed as u32),
    );
    rows.flag(
        "quantized",
        "Quantize intensity",
        effects.quantization_levels > 0,
        edit(controls, |effects, quantized| {
            effects.quantization_levels = if quantized { 256 } else { 0 };
        }),
    );
    if effects.quantization_levels > 0 {
        rows.number(
            "levels",
            "Levels",
            f64::from(effects.quantization_levels),
            Limits::free(1.0).within(Some(2.0), Some(65536.0)).whole(),
            edit(controls, |effects, levels: f64| {
                effects.quantization_levels = levels as u32;
            }),
        );
    }
    let clear = edit(controls, |effects, ()| {
        effects.read_noise = 0.0;
        effects.shot_noise = 0.0;
        effects.row_noise = 0.0;
        effects.dropout = 0.0;
        effects.quantization_levels = 0;
    });
    rows.action("clear-noise", "Clear noise", move |ctx| clear(ctx, ()));

    rows.heading("Shader");
    let set_shader = edit(controls, |effects, shader: String| effects.shader = shader);
    rows.hint("A library WESL shader. Edit it, then ReloadShader updates the live views.")
        .text(
            "shader",
            "Shader asset",
            &effects.shader,
            move |ctx, shader| {
                set_shader(ctx, shader.to_owned());
            },
        );
}

pub(super) fn install(app: &mut App) {
    RuntimeUiCapabilities::provide(app, "camera-views");
    register_all_commands(app);
    app.mark_client_local::<ShowCameraInView>();
    app.add_systems(Update, (publish_views, fit_images, publish_controls));
}
