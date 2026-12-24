//! Avatar interface: the Camera & Control panel, name tags and avatar settings.
//!
//! The panel shows property rows: what the avatar drives, its camera, its place on
//! the surface and the controls that act now.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_ui::property_panel::{Rows, publish_property_panel};
use lunco_workbench_core::viewport::{PanelRects, VIEWPORT_PANEL_ID};
use lunco_workbench_core::{PanelCtx, PanelId, WorkbenchSnapshot};

use lunco_avatar_policy::{
    AVATAR_ALLOW_THROUGH_SOIL_SETTING, AvatarSoilCollisionPolicy, avatar_soil_collision_policy,
};
use lunco_camera_core::CameraFollow;
use lunco_celestial::CelestialBody;
use lunco_celestial_spatial::LeaveSurface;
use lunco_celestial_spatial_core::{LocalGravityField, SurfacePoseQuery};
use lunco_control_core::ControlLink;
use lunco_control_core::{ControlBinding, UserIntent};
use lunco_core::GlobalEntityId;
use lunco_core_session::{SessionProfiles, SessionRegistry};
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment};
use lunco_input_core::resolved_input_label;

use lunco_camera_core::{FreeFlightCamera, OrbitCamera, SpringArmCamera, SurfaceCamera};

/// Global visual settings for floating rover name tags.
///
/// This resource belongs to the egui adapter because name tags are screen-space
/// presentation. The avatar runtime only owns movement, camera, and possession
/// behavior and does not initialize UI-only state.
#[derive(Resource, Reflect, Clone, Debug)]
#[reflect(Resource)]
pub struct RoverNameTagSettings {
    /// Nominal font size at [`reference_distance`](Self::reference_distance).
    pub font_size: f32,
    /// Color of the floating name tag text.
    pub text_color: Color,
    /// Vertical offset of the tag above the rover's origin.
    pub vertical_offset: f32,
    /// Camera distance at which the tag renders at [`font_size`](Self::font_size).
    pub reference_distance: f32,
    /// Camera distance past which the tag is fully faded out and culled.
    pub max_distance: f32,
    /// Force the tags on even in single-player.
    pub show_always: bool,
}

impl Default for RoverNameTagSettings {
    fn default() -> Self {
        Self {
            font_size: 26.0,
            text_color: Color::WHITE,
            vertical_offset: 2.0,
            reference_distance: 15.0,
            max_distance: 150.0,
            show_always: false,
        }
    }
}

/// Register the avatar's Twin-scoped safety policy in the existing Settings
/// menu. The movement system and this row call the same policy reader, so the
/// UI never maintains a second setting cache or infers state from a camera.
pub fn register_avatar_settings(world: &mut World) {
    let Some(mut menus) = world.get_resource_mut::<lunco_workbench_core::WorkbenchMenuRegistry>()
    else {
        return;
    };
    menus.register_settings_submenu("Avatar", |ui, ctx| {
        ui.label(
            egui::RichText::new("Avatar collision")
                .text_style(lunco_theme::TypographyRole::Label.text_style())
                .weak(),
        );
        let policy =
            avatar_soil_collision_policy(ctx.resource::<lunco_workspace::WorkspaceResource>());
        match &policy {
            Ok(AvatarSoilCollisionPolicy::ThroughSoilAllowed) => {
                ui.label(
                    egui::RichText::new(
                        "The avatar bypasses projected colliders in the active Twin.",
                    )
                    .weak(),
                );
            }
            Ok(AvatarSoilCollisionPolicy::CollisionEnabled) => {
                ui.label(
                    egui::RichText::new("Projected colliders block avatar movement by default.")
                        .weak(),
                );
            }
            Ok(AvatarSoilCollisionPolicy::Unavailable) => {
                ui.label(
                    egui::RichText::new(
                        "No active Twin settings manifest; avatar collision remains enabled.",
                    )
                    .weak()
                    .italics(),
                );
            }
            Err(error) => {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
                    format!("Avatar collision setting error: {error}"),
                );
                ui.label(
                    egui::RichText::new("Collision remains enabled until the value is repaired.")
                        .weak(),
                );
            }
        }
        if matches!(
            &policy,
            Ok(AvatarSoilCollisionPolicy::CollisionEnabled)
                | Ok(AvatarSoilCollisionPolicy::ThroughSoilAllowed)
        ) {
            let mut allowed = matches!(&policy, Ok(AvatarSoilCollisionPolicy::ThroughSoilAllowed));
            if ui
                .checkbox(&mut allowed, "Allow avatar through soil (unsafe)")
                .changed()
            {
                ctx.trigger(lunco_workspace::SetTwinSetting {
                    key: AVATAR_ALLOW_THROUGH_SOIL_SETTING.to_string(),
                    value: lunco_workspace::TwinSettingInput::Bool(allowed),
                });
            }
        }
    });
}

/// Surface-mode readout for the avatar's current body.
#[derive(Clone, Default)]
struct SurfaceInfo {
    /// Name of the celestial body the avatar is on.
    body: String,
    /// Local surface gravity, m/s².
    surface_g: f64,
    /// Geodetic lat (°), lon (°), altitude (m) — `None` until derivable.
    lat_lon_height: Option<(f64, f64, f64)>,
}

/// What [`publish_avatar_status`] shows, read from the avatar while the panel is
/// visible.
#[derive(Resource, Clone, Default)]
pub struct AvatarStatusView {
    /// The avatar entity, if spawned (target of `LeaveSurface`).
    avatar: Option<Entity>,
    /// Surface readout, present only when on a body.
    surface: Option<SurfaceInfo>,
    /// Camera mode, such as `spring arm`.
    mode_label: String,
    /// Distance of a following camera from its target, in metres.
    camera_distance: Option<f64>,
    /// The vessel the local avatar is currently controlling (`ControlLink`
    /// target), or `None` when free-flying. Drives the "Driving: <vessel>" /
    /// "Free flight" readout.
    possessing_vessel: Option<Entity>,
    /// Display label for the possessed vessel (Name or gid), empty when free.
    possessed_label: String,
}

/// Panel id, exposure namespace and form id.
const STATUS: &str = "avatar_status";

fn status_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(STATUS)))
}

/// Show what the avatar drives, where it is and how it sees, as property rows in
/// the `avatar_status` namespace.
fn publish_avatar_status(world: &mut World) {
    let view = world.resource::<AvatarStatusView>().clone();
    publish_property_panel(world, STATUS, "avatar".to_owned(), |rows, ctx| {
        if rows.section("status", "Status", true) {
            let driving = if view.possessing_vessel.is_some() {
                view.possessed_label.as_str()
            } else {
                "nothing, free flight"
            };
            rows.value("driving", "Driving", driving);
            rows.value("camera", "Camera", &view.mode_label);
            if let Some(distance) = view.camera_distance {
                rows.value("distance", "Distance", format!("{distance:.1} m"));
            }
        }
        if let Some(surface) = &view.surface
            && rows.section("surface", "Surface", true)
        {
            surface_rows(rows, surface, view.avatar);
        }
        if rows.section("controls", "Controls", true) {
            control_rows(rows, ctx, view.possessing_vessel);
        }
    });
}

fn surface_rows(rows: &mut Rows, surface: &SurfaceInfo, avatar: Option<Entity>) {
    rows.value("body", "Body", &surface.body);
    rows.value(
        "gravity",
        "Gravity",
        format!("{:.3} m/s²", surface.surface_g),
    );
    if let Some((lat, lon, height)) = surface.lat_lon_height {
        let north = if lat >= 0.0 { "N" } else { "S" };
        let east = if lon >= 0.0 { "E" } else { "W" };
        rows.value("latitude", "Latitude", format!("{:.4}° {north}", lat.abs()));
        rows.value(
            "longitude",
            "Longitude",
            format!("{:.4}° {east}", lon.abs()),
        );
        rows.value("altitude", "Altitude", format!("{height:.1} m"));
    }
    if let Some(target) = avatar {
        rows.action("leave", "Return to orbit", move |ctx| {
            ctx.trigger(LeaveSurface { target });
        });
    }
}

fn control_rows(rows: &mut Rows, ctx: &PanelCtx, vessel: Option<Entity>) {
    let settings = ctx.resource::<lunco_input_core::ActiveInputBindings>();
    if let Some(vessel) = vessel {
        match ctx.get::<ControlBinding>(vessel) {
            Some(binding) => {
                for (index, (intent, port, factor)) in binding.binds.iter().enumerate() {
                    let input = settings.map_or_else(
                        || intent.to_string(),
                        |settings| resolved_input_label(settings, *intent),
                    );
                    rows.value(
                        &format!("bind-{index}"),
                        &input,
                        format!("{port} ({factor:+.1})"),
                    );
                }
            }
            None => rows.note("This vehicle has no control profile."),
        }
        rows.note(
            match ctx.get::<CameraFollow>(vessel).copied().unwrap_or_default() {
                CameraFollow::Orbit => {
                    "The orbit camera stays still; vehicle commands stay in body axes."
                }
                CameraFollow::Chase => "The chase camera follows the vehicle's attitude.",
                CameraFollow::Heading => {
                    "The heading camera follows the vehicle's heading on the surface."
                }
            },
        );
    } else if let Some(settings) = settings {
        let label = |intent| resolved_input_label(settings, intent);
        let pair = |a, b| format!("{} / {}", label(a), label(b));
        for (name, action, input) in [
            (
                "forward",
                "Move forward / back",
                pair(UserIntent::MoveForward, UserIntent::MoveBackward),
            ),
            (
                "left",
                "Move left / right",
                pair(UserIntent::MoveLeft, UserIntent::MoveRight),
            ),
            (
                "down",
                "Move down / up",
                pair(UserIntent::MoveDown, UserIntent::MoveUp),
            ),
            ("boost", "Move faster", label(UserIntent::SpeedBoost)),
            ("pause", "Pause or resume", label(UserIntent::Pause)),
            (
                "look",
                "Turn the camera",
                settings
                    .label("look_button")
                    .unwrap_or_else(|| "not bound".into()),
            ),
            ("zoom", "Zoom", "Scroll".to_owned()),
        ] {
            rows.value(name, action, input);
        }
    }
}

/// Read the avatar's status. All reads are single-entity lookups.
pub fn populate_avatar_status_view(
    mut view: ResMut<AvatarStatusView>,
    gravity: Option<Res<LocalGravityField>>,
    avatars: Query<Entity, (With<Embodiment>, With<LocalEmbodiment>)>,
    surface_pose: SurfacePoseQuery,
    bodies: Query<&CelestialBody>,
    spring: Query<&SpringArmCamera>,
    orbit: Query<&OrbitCamera>,
    free_flight: Query<&FreeFlightCamera>,
    surface: Query<&SurfaceCamera>,
    q_link: Query<&ControlLink>,
    q_name: Query<&Name>,
    q_gid: Query<&GlobalEntityId>,
) {
    let avatar_ent = avatars.single().ok();
    view.avatar = avatar_ent;

    // ── Possession readout ──
    // Resolve the avatar's `ControlLink` target (the target it's driving) and
    // its display label. `None` → free flight.
    (view.possessing_vessel, view.possessed_label) = match avatar_ent {
        Some(av) => match q_link.get(av) {
            Ok(link) => {
                let v = link.target;
                let label = q_name
                    .get(v)
                    .ok()
                    .map(|n| n.as_str().to_string())
                    .or_else(|| q_gid.get(v).ok().map(|g| format!("vessel #{}", g.get())))
                    .unwrap_or_else(|| format!("{:?}", v));
                (Some(v), label)
            }
            Err(_) => (None, String::new()),
        },
        None => (None, String::new()),
    };

    // ── Surface readout ──
    view.surface = gravity.as_ref().and_then(|gf| {
        let body = bodies.get(gf.body_entity?).ok()?;
        let body_id = body.ephemeris_id;
        let lat_lon_height = avatar_ent.and_then(|avatar| {
            let pose = surface_pose.get(avatar)?;
            (pose.body == body_id).then_some((
                pose.geodetic.lat_deg,
                pose.geodetic.lon_deg,
                pose.geodetic.height_m,
            ))
        });
        Some(SurfaceInfo {
            body: body.name.clone(),
            surface_g: gf.surface_g,
            lat_lon_height,
        })
    });

    // ── Camera mode ──
    let (mode, distance) = if let Ok(arm) = spring.single() {
        ("follows on a spring arm", Some(f64::from(arm.distance)))
    } else if let Ok(orbit) = orbit.single() {
        ("orbits its target", Some(f64::from(orbit.distance)))
    } else if free_flight.single().is_ok() {
        ("flies freely", None)
    } else if surface.single().is_ok() {
        ("stands on the surface", None)
    } else {
        ("no active avatar", None)
    };
    view.mode_label = mode.to_owned();
    view.camera_distance = distance;
}

/// Plugin that registers avatar UI panels.
pub struct AvatarUiPlugin;

impl Plugin for AvatarUiPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_embodiment_core::roles::EmbodimentCorePlugin>() {
            app.add_plugins(lunco_embodiment_core::roles::EmbodimentCorePlugin);
        }
        app.init_resource::<AvatarStatusView>()
            .init_resource::<RoverNameTagSettings>()
            .register_type::<RoverNameTagSettings>();
        app.add_systems(
            Update,
            (populate_avatar_status_view, publish_avatar_status)
                .chain()
                .in_set(lunco_workbench_core::view_model::ViewModelSet)
                .after(lunco_workbench_core::WorkbenchSnapshotPublishSet)
                .run_if(status_visible)
                .run_if(bevy::time::common_conditions::on_real_timer(
                    std::time::Duration::from_secs_f32(
                        1.0 / lunco_exposure_core::EXPOSURE_UPDATE_HZ,
                    ),
                )),
        );
        app.add_systems(Startup, register_avatar_settings);
        app.add_systems(
            lunco_workbench_core::SceneOverlayContextPass,
            draw_rover_name_tags,
        );
    }
}

/// Draw a floating name tag above every possessed rover, in screen space.
///
/// Registered in the egui pass alongside the avatar runtime so it
/// composites on top of the 3D viewport regardless of camera setup. Each rover's
/// world position (plus a vertical offset) is projected through the active avatar
/// camera; rovers behind the camera or off the near plane are skipped
/// (`world_to_viewport` returns `Err`).
pub fn draw_rover_name_tags(
    mut overlay: Query<
        &mut bevy_egui::EguiContext,
        With<lunco_workbench_core::SceneOverlayEguiContext>,
    >,
    registry: Res<SessionRegistry>,
    profiles: Res<SessionProfiles>,
    settings: Res<RoverNameTagSettings>,
    scene_viewport: Option<Res<lunco_viewport_core::SceneViewport>>,
    panel_rects: Option<Res<PanelRects>>,
    net_role: Option<Res<lunco_core_session::NetworkRole>>,
    q_camera: Query<(&Camera, &GlobalTransform), (With<Embodiment>, With<LocalEmbodiment>)>,
    q_rovers: Query<(&GlobalEntityId, &GlobalTransform)>,
) {
    // Solo suppression: name tags label OTHER players, who only exist on a wire.
    // In single-player — a `Standalone` role, *including* a session where a local
    // AI autopilot possesses a rover (still solo, not a networked peer) — hide
    // them entirely unless the user opts into `show_always`. (`NetworkRole` absent
    // ⇒ treat as Standalone/solo.)
    let networked = net_role.map(|r| r.is_networked()).unwrap_or(false);
    if !settings.show_always && !networked {
        return;
    }
    if scene_viewport.is_some_and(|viewport| !viewport.visible) {
        return;
    }

    // The avatar camera is the one rendering this client's viewport. Without it
    // (e.g. headless / pre-spawn) there is nothing to project against.
    let Some((camera, cam_gtf)) = q_camera.single().ok() else {
        return;
    };

    // Tags follow the scene every frame, so they draw into the per-frame
    // scene-overlay context rather than the demand-driven chrome pass.
    let Ok(mut overlay) = overlay.single_mut() else {
        return;
    };
    let ctx = overlay.get_mut();

    let [tr, tg, tb, _] = settings.text_color.to_srgba().to_u8_array();
    let origin = ctx.content_rect().min.to_vec2();
    let clip_rect = panel_rects
        .as_ref()
        .and_then(|rects| rects.egui_rect(VIEWPORT_PANEL_ID, ctx))
        .unwrap_or_else(|| ctx.content_rect());
    let cam_pos = cam_gtf.translation();

    // Name tags are world annotations, not workbench chrome. Keep them in the
    // background world-overlay order and enforce the measured viewport boundary
    // so they cannot leak into a side panel, graph, or inspector.
    // Append to egui's root background list. The registration below orders this
    // system before WorkbenchRenderSet, so dock panels and egui windows paint over
    // these annotations deterministically; a separate custom Background layer
    // has no guaranteed order against the root list.
    let painter = ctx
        .layer_painter(egui::LayerId::background())
        .with_clip_rect(clip_rect);

    for (gid, gtf) in q_rovers.iter() {
        let Some(session) = registry.owner_of(gid.get()) else {
            continue;
        };

        // Distance from the camera drives both size and fade. Cull past the
        // max so we don't paint a swarm of pinpoint tags across the horizon.
        let distance = gtf.translation().distance(cam_pos);
        if distance > settings.max_distance {
            continue;
        }

        // Size scales inversely with distance (`reference / distance`): a rover
        // at `reference_distance` renders at the nominal `font_size`, closer ones
        // grow, farther ones shrink. Clamp so it never balloons or vanishes.
        let scale = (settings.reference_distance / distance.max(0.01)).clamp(0.35, 2.5);
        let font_size = (settings.font_size * scale).max(7.0);

        // Fade linearly from `reference_distance` out to `max_distance`.
        let fade = if distance <= settings.reference_distance {
            1.0
        } else {
            let span = (settings.max_distance - settings.reference_distance).max(0.01);
            (1.0 - (distance - settings.reference_distance) / span).clamp(0.0, 1.0)
        };

        let name = profiles
            .profiles
            .get(&session.0)
            .cloned()
            .unwrap_or_else(|| format!("Player {}", session.0));

        let world = gtf.translation() + Vec3::Y * settings.vertical_offset;
        let Ok(viewport) = camera.world_to_viewport(cam_gtf, world) else {
            continue;
        };
        let pos = egui::pos2(viewport.x, viewport.y) + origin;

        let text_color = egui::Color32::from_rgba_unmultiplied(tr, tg, tb, (255.0 * fade) as u8);
        let font = egui::FontId::proportional(font_size);

        // Anchor the text centered just above the projected point, with a
        // semi-transparent backing so it stays legible over bright terrain.
        let galley = painter.layout_no_wrap(name, font, text_color);
        let size = galley.size();
        let top_left = pos - egui::vec2(size.x * 0.5, size.y);
        let bg = egui::Rect::from_min_size(top_left, size).expand2(egui::vec2(4.0, 2.0));
        // The available theme tokens cover semantic foregrounds, while this
        // distance-faded backing is a presentation-layer contrast treatment.
        painter.rect_filled(
            bg,
            3.0,
            egui::Color32::from_black_alpha((150.0 * fade) as u8),
        );
        painter.galley(top_left, galley, text_color);
    }
}
