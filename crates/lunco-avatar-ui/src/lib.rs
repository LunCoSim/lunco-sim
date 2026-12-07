//! Avatar UI panels — camera mode display and surface coordinates.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use lunco_workbench_core::viewport::{PanelRects, VIEWPORT_PANEL_ID};
use lunco_workbench_core::{Panel, PanelCtx, PanelId, PanelSlot, WorkbenchPanelAppExt};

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
use lunco_notifications_core::ScreenNotifications;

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

/// Semantic colour bucket for the camera-mode label.
///
/// The view-model can't carry an `egui::Color32` derived from the theme
/// (the theme is a render-time concern and may be absent headless), so the
/// producer records *which* palette slot the mode maps to and the panel
/// resolves it against the live [`lunco_theme::Theme`] at paint.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ModeColor {
    Yellow,
    Maroon,
    Blue,
    Peach,
    #[default]
    Text,
}

impl ModeColor {
    /// Resolve to a concrete colour from the active palette, or
    /// `PLACEHOLDER` (egui's default text colour) when headless / no theme.
    fn resolve(self, palette: Option<&lunco_theme::ColorPalette>) -> egui::Color32 {
        let Some(p) = palette else {
            return egui::Color32::PLACEHOLDER;
        };
        match self {
            ModeColor::Yellow => p.yellow,
            ModeColor::Maroon => p.maroon,
            ModeColor::Blue => p.blue,
            ModeColor::Peach => p.peach,
            ModeColor::Text => p.text,
        }
    }
}

/// Surface-mode readout for the avatar's current body.
#[derive(Clone, Default)]
struct SurfaceInfo {
    /// The celestial body the avatar is on (for the `LeaveSurface` target).
    body: Option<Entity>,
    /// Local surface gravity, m/s².
    surface_g: f64,
    /// Geodetic lat (°), lon (°), altitude (m) — `None` until derivable.
    lat_lon_height: Option<(f64, f64, f64)>,
}

/// Change-driven view-model for [`AvatarStatusPanel`] (WP-8).
///
/// `AvatarStatusPanel::render` formerly ran ~8 world scans per frame
/// (avatar lookup, gravity field, lat/lon/height derivation across
/// `Transform`/`CellCoord`/`ChildOf`/`Grid`/`CelestialBody`, and five
/// camera-mode `single()` queries). [`populate_avatar_status_view`]
/// flattens all of that into derived data here; the panel becomes a thin
/// reader + deferred-action emitter. The readout is inherently live
/// (it tracks the avatar as it moves), so the producer runs every
/// `Update` — a deliberate 1-frame lag, no scans in paint.
#[derive(Resource, Default)]
pub struct AvatarStatusView {
    /// The avatar entity, if spawned (target of `LeaveSurface`).
    avatar: Option<Entity>,
    /// Surface readout, present only when on a body.
    surface: Option<SurfaceInfo>,
    /// Camera-mode palette slot.
    mode_color: ModeColor,
    /// Camera-mode label, e.g. `"SPRING ARM"`.
    mode_label: String,
    /// Secondary mode detail, e.g. `"Distance: 12.0 m"` (empty if none).
    mode_detail: String,
    /// The vessel the local avatar is currently controlling (`ControlLink`
    /// target), or `None` when free-flying. Drives the "Driving: <vessel>" /
    /// "Free flight" readout.
    possessing_vessel: Option<Entity>,
    /// Display label for the possessed vessel (Name or gid), empty when free.
    possessed_label: String,
}

/// Avatar status panel — camera mode and surface coordinates.
pub struct AvatarStatusPanel;

impl Panel for AvatarStatusPanel {
    fn id(&self) -> PanelId {
        PanelId("avatar_status")
    }
    fn title(&self) -> String {
        "Camera & Control".into()
    }
    fn default_slot(&self) -> PanelSlot {
        PanelSlot::RightInspector
    }
    fn menu_group(&self) -> lunco_workbench_core::PanelMenuGroup {
        lunco_workbench_core::PanelMenuGroup::Builder
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx) {
        // Capture the palette up front: semantic status colours for this
        // panel come from the active Theme (falls back to plain white when
        // headless / no theme registered).
        let palette = ctx
            .resource::<lunco_theme::Theme>()
            .map(|t| t.colors.clone());
        if let Some(theme) = ctx.resource::<lunco_theme::Theme>() {
            let raised = theme.tokens.surface_raised;
            ui.style_mut().visuals.widgets.inactive.weak_bg_fill = raised;
            ui.style_mut().visuals.widgets.inactive.bg_fill = raised;
        }
        // No theme (headless) → PLACEHOLDER lets egui use its default text colour.
        let body_color = palette
            .as_ref()
            .map(|p| p.peach)
            .unwrap_or(egui::Color32::PLACEHOLDER);
        // "Driving: <vessel>" readout uses the success semantic token (green),
        // resolved from `Theme.tokens` (§3.1) — not the raw palette.
        let success_color = ctx
            .resource::<lunco_theme::Theme>()
            .map(|t| t.tokens.success)
            .unwrap_or(egui::Color32::PLACEHOLDER);

        ui.heading("Camera & Control");
        ui.separator();

        // The panel is a pure reader of the change-driven view-model; if it
        // hasn't been produced yet there's nothing to draw.
        let Some(view) = ctx.resource::<AvatarStatusView>() else {
            return;
        };

        // ── Possession readout ──
        // Step 6: surface "Driving: <vessel>" when the avatar's `ControlLink`
        // targets a vessel, else "Free flight". The producer
        // (`populate_avatar_status_view`) resolves `ControlLink` → label.
        if let Some(_vessel) = view.possessing_vessel {
            ui.horizontal(|ui| {
                ui.label("Driving:");
                ui.colored_label(success_color, &view.possessed_label);
            });
        } else {
            ui.horizontal(|ui| {
                ui.label("Status:");
                ui.weak("Free flight");
            });
        }
        ui.separator();

        // ── Surface Mode Info ──
        // `leave_target` holds the command until after the `view` borrow ends.
        let mut leave_target: Option<Entity> = None;
        if let Some(surface) = &view.surface {
            if let Some(body) = surface.body {
                ui.horizontal(|ui| {
                    ui.label("Surface Mode — Body:");
                    ui.colored_label(body_color, format!("{:?}", body));
                });
                ui.label(format!("Gravity: {:.3} m/s²", surface.surface_g));

                if let Some((lat, lon, height)) = surface.lat_lon_height {
                    ui.separator();
                    ui.heading("Position");
                    let lat_dir = if lat >= 0.0 { "N" } else { "S" };
                    let lon_dir = if lon >= 0.0 { "E" } else { "W" };
                    ui.label(format!("Lat: {:.4}° {}", lat.abs(), lat_dir));
                    ui.label(format!("Lon: {:.4}° {}", lon.abs(), lon_dir));
                    ui.label(format!("Alt: {:.1} m", height));
                }

                ui.separator();
                if ui.button("Return to Orbit").clicked() {
                    leave_target = view.avatar;
                }
                ui.separator();
            }
        }

        // ── Camera Mode ──
        let mode_color = view.mode_color.resolve(palette.as_ref());
        let mode_label = view.mode_label.clone();
        let mode_detail = view.mode_detail.clone();
        ui.horizontal(|ui| {
            ui.label("Mode:");
            ui.colored_label(mode_color, &mode_label);
        });
        if !mode_detail.is_empty() {
            ui.label(&mode_detail);
        }

        ui.separator();
        let settings = ctx.resource::<lunco_input_core::ActiveInputBindings>();
        if let Some(vessel) = view.possessing_vessel {
            ui.heading("Vehicle controls");
            if let Some(binding) = ctx.get::<ControlBinding>(vessel) {
                for (intent, port, factor) in &binding.binds {
                    let label = settings
                        .map(|settings| resolved_input_label(settings, *intent))
                        .unwrap_or_else(|| intent.to_string());
                    ui.label(format!("{label} → {port} ({factor:+.1})"));
                }
            } else {
                ui.weak("No authored vehicle control profile");
            }

            match ctx.get::<CameraFollow>(vessel).copied().unwrap_or_default() {
                CameraFollow::Orbit => {
                    ui.weak("Orbit camera is stable; vehicle commands stay in body axes.");
                }
                CameraFollow::Chase => {
                    ui.weak("Chase camera follows the vehicle attitude.");
                }
                CameraFollow::Heading => {
                    ui.weak("Heading camera follows the vehicle surface heading.");
                }
            }
        } else if let Some(settings) = settings {
            let label = |intent| resolved_input_label(settings, intent);
            ui.label(format!(
                "{} / {}: move forward/back",
                label(UserIntent::MoveForward),
                label(UserIntent::MoveBackward)
            ));
            ui.label(format!(
                "{} / {}: move left/right",
                label(UserIntent::MoveLeft),
                label(UserIntent::MoveRight)
            ));
            ui.label(format!(
                "{} / {}: move down/up",
                label(UserIntent::MoveDown),
                label(UserIntent::MoveUp)
            ));
            ui.label(format!("{}: speed boost", label(UserIntent::SpeedBoost)));
            ui.label(format!("{}: pause/unpause", label(UserIntent::Pause)));
            ui.label(format!(
                "{}: rotate camera",
                settings
                    .label("look_button")
                    .unwrap_or_else(|| "unbound pointer".into())
            ));
            ui.label("Scroll: zoom");
        }

        // Emit the typed surface-leave intent only after the view-model borrow
        // is no longer needed by the control readout below.
        if let Some(target) = leave_target {
            ctx.trigger(LeaveSurface { target });
        }
    }
}

/// Producer for [`AvatarStatusView`]. Runs every `Update`: the surface
/// readout tracks the avatar's live position, so unlike a static browser
/// list there is no useful change-gate — but all reads are O(1)
/// single-entity lookups (or a `single()` on the camera), not the
/// per-frame scans the old in-paint code did.
pub fn populate_avatar_status_view(
    mut view: ResMut<AvatarStatusView>,
    palette: Option<Res<lunco_theme::Theme>>,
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
    let _ = &palette; // colours resolved at paint; producer only records slots.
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
        let body = gf.body_entity?;
        let body_id = bodies.get(body).ok()?.ephemeris_id;
        let lat_lon_height = avatar_ent.and_then(|avatar| {
            let pose = surface_pose.get(avatar)?;
            (pose.body == body_id).then_some((
                pose.geodetic.lat_deg,
                pose.geodetic.lon_deg,
                pose.geodetic.height_m,
            ))
        });
        Some(SurfaceInfo {
            body: Some(body),
            surface_g: gf.surface_g,
            lat_lon_height,
        })
    });

    // ── Camera mode ──
    let (color, label, detail) = if let Ok(arm) = spring.single() {
        (
            ModeColor::Maroon,
            "SPRING ARM".to_string(),
            format!("Distance: {:.1} m", arm.distance),
        )
    } else if let Ok(o) = orbit.single() {
        (
            ModeColor::Blue,
            "ORBIT".to_string(),
            format!("Distance: {:.1} m", o.distance),
        )
    } else if free_flight.single().is_ok() {
        (ModeColor::Peach, "FREE FLIGHT".to_string(), String::new())
    } else if surface.single().is_ok() {
        (ModeColor::Yellow, "SURFACE".to_string(), String::new())
    } else {
        (
            ModeColor::Text,
            "No active avatar".to_string(),
            String::new(),
        )
    };
    view.mode_color = color;
    view.mode_label = label;
    view.mode_detail = detail;
}

/// Plugin that registers avatar UI panels.
pub struct AvatarUiPlugin;

impl Plugin for AvatarUiPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_embodiment_core::roles::EmbodimentCorePlugin>() {
            app.add_plugins(lunco_embodiment_core::roles::EmbodimentCorePlugin);
        }
        // This World draws the toasts, so it owns their queue and command.
        if !app.is_plugin_added::<lunco_notifications_core::NotificationsPlugin>() {
            app.add_plugins(lunco_notifications_core::NotificationsPlugin);
        }
        app.init_resource::<AvatarStatusView>()
            .init_resource::<RoverNameTagSettings>()
            .register_type::<RoverNameTagSettings>();
        app.add_systems(Update, populate_avatar_status_view);
        app.add_systems(Startup, register_avatar_settings);
        app.add_systems(
            lunco_workbench_core::SceneOverlayContextPass,
            draw_rover_name_tags,
        );
        app.add_systems(
            EguiPrimaryContextPass,
            draw_notifications.in_set(lunco_workbench_core::ApplicationOverlayRenderSet),
        );
        app.register_panel(AvatarStatusPanel);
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

/// Final seconds of a toast's lifetime over which it fades out.
const TOAST_FADE_SECONDS: f32 = 1.0;

/// Draw active [`ScreenNotifications`] toasts as a centered stack near the
/// top of the screen, newest at the bottom; each fades out over its final second.
///
/// Screen-space overlay (the scene has only a `Camera3d`, so a world-anchored
/// `Text2d` HUD never renders) registered by [`AvatarUiPlugin`]. Mission scripts
/// drive it through rhai `notify`.
pub fn draw_notifications(mut egui_ctx: EguiContexts, notes: Res<ScreenNotifications>) {
    if notes.toasts.is_empty() {
        return;
    }
    let Ok(ctx) = egui_ctx.ctx_mut() else { return };
    // Toasts are opaque until their final second and fade continuously in it.
    // Repaint every frame only while one fades; otherwise wake for the next fade.
    let next_fade = notes
        .toasts
        .iter()
        .map(|toast| toast.remaining - TOAST_FADE_SECONDS)
        .fold(f32::INFINITY, f32::min);
    if next_fade <= 0.0 {
        ctx.request_repaint();
    } else if next_fade.is_finite() {
        ctx.request_repaint_after_secs(next_fade);
    }
    let painter = ctx.layer_painter(
        lunco_theme::HudTier::General.layer(ctx, egui::Id::new("lunco_notifications")),
    );
    let rect = ctx.content_rect();
    let cx = rect.center().x;
    let mut y = rect.top() + 56.0;
    let pad = egui::vec2(14.0, 8.0);

    for t in &notes.toasts {
        // Fully opaque until the final second, then linearly fade out.
        let fade = (t.remaining / TOAST_FADE_SECONDS).clamp(0.0, 1.0);
        let a = |base: f32| (base * fade) as u8;
        // Toast backgrounds are severity-specific contrast treatments; the
        // available theme tokens cover the corresponding semantic foregrounds.
        let (bg, fg) = match t.kind.as_str() {
            "success" => (
                egui::Color32::from_rgba_unmultiplied(28, 92, 44, a(225.0)),
                egui::Color32::from_rgba_unmultiplied(205, 255, 215, a(255.0)),
            ),
            "warn" => (
                egui::Color32::from_rgba_unmultiplied(120, 88, 20, a(225.0)),
                egui::Color32::from_rgba_unmultiplied(255, 232, 160, a(255.0)),
            ),
            "error" => (
                egui::Color32::from_rgba_unmultiplied(120, 32, 32, a(225.0)),
                egui::Color32::from_rgba_unmultiplied(255, 190, 190, a(255.0)),
            ),
            _ => (
                egui::Color32::from_rgba_unmultiplied(24, 36, 58, a(225.0)),
                egui::Color32::from_rgba_unmultiplied(196, 218, 255, a(255.0)),
            ),
        };

        let font = lunco_theme::TypographyRole::Body.font_id(ctx.global_style().as_ref());
        let galley = painter.layout_no_wrap(t.text.clone(), font, fg);
        let size = galley.size();
        let top_left = egui::pos2(cx - size.x * 0.5, y);
        let bg_rect = egui::Rect::from_min_size(top_left, size).expand2(pad);
        painter.rect_filled(bg_rect, 6.0, bg);
        painter.galley(top_left, galley, fg);
        y += size.y + pad.y * 2.0 + 8.0;
    }
}
