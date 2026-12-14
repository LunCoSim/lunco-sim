//! Primary-button drags in the main 3D view, delivered to the scene
//! interaction policy.
//!
//! Rust only captures the gesture and draws: [`track_scene_pointer_drag`]
//! follows a primary press that starts on the main scene and, once it travels
//! past [`ScenePointerDrag::threshold`], calls `scene_interaction::on_drag`
//! with `start`, `move`, `end` or `cancel`. The `end` call carries every
//! visible selectable root with its viewport position, so the policy can choose
//! what a box contains. [`SetViewportRect`] draws a policy-owned screen
//! rectangle. A press that travels past the threshold is a drag, so its release
//! is not also a scene click.
//!
//! A press belongs to another owner, and never becomes a scene drag, when it
//! starts over UI chrome, while a cursor mode (spawn, terrain or armed tool) or
//! a pointer-move interaction is active, while a transform-gizmo handle is
//! dragged, or when the camera's look button is the primary button. A drag is
//! cancelled when one of those owners takes the pointer, on Cancel, or when the
//! button state is lost.

use std::collections::BTreeMap;

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_core::{Command, on_command, register_commands};
use lunco_scripting_bridge_core::{ToolHookBinding, ToolHookBindingRetention};
use lunco_telemetry_core::TelemetryValue;

/// The scene interaction tool and its drag hook.
const DRAG_TOOL: &str = "scene_interaction";
const DRAG_HOOK: &str = "on_drag";

/// State of the primary-button gesture in the main 3D view.
#[derive(Resource)]
pub struct ScenePointerDrag {
    /// Travel, in logical pixels, after which a press becomes a drag.
    pub threshold: f32,
    state: DragState,
}

impl Default for ScenePointerDrag {
    fn default() -> Self {
        Self {
            threshold: 6.0,
            state: DragState::Idle,
        }
    }
}

impl lunco_core::SceneResource for ScenePointerDrag {}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DragState {
    Idle,
    /// Pressed on the scene; not yet past the threshold. Window coordinates.
    Pressed {
        start: Vec2,
    },
    /// Delivered to the policy. Window coordinates.
    Dragging {
        start: Vec2,
        last: Vec2,
    },
    /// Owned by another consumer until the button is released.
    Blocked,
}

impl ScenePointerDrag {
    /// Whether a primary click released at `position` (logical window
    /// coordinates) ends a drag rather than a click.
    pub fn suppresses_click(&self, position: Vec2) -> bool {
        match self.state {
            DragState::Dragging { .. } => true,
            DragState::Pressed { start } => position.distance(start) >= self.threshold,
            DragState::Idle | DragState::Blocked => false,
        }
    }
}

/// Draw or clear a screen-space rectangle over the main 3D view.
#[Command(default)]
pub struct SetViewportRect {
    /// Caller-chosen key; one rectangle per key.
    pub key: String,
    /// `[min_x, min_y, max_x, max_y]` in the same logical viewport
    /// coordinates as Rhai `viewport_position(id)` and the drag hook. Empty
    /// clears the rectangle.
    pub rect: Vec<f64>,
}

/// Rectangles requested through [`SetViewportRect`], by key.
#[derive(Resource, Default)]
pub struct ViewportRects(BTreeMap<String, Rect>);

impl lunco_core::SceneResource for ViewportRects {}

register_commands!(on_set_viewport_rect);

#[on_command(SetViewportRect)]
fn on_set_viewport_rect(
    trigger: On<SetViewportRect>,
    mut rects: ResMut<ViewportRects>,
) -> Result<lunco_command_contracts::Ack, String> {
    let command = trigger.event();
    if command.key.is_empty() {
        return Err("SET_VIEWPORT_RECT: key is required".to_owned());
    }
    match command.rect.as_slice() {
        [] => {
            rects.0.remove(&command.key);
        }
        [min_x, min_y, max_x, max_y] => {
            let values = [*min_x, *min_y, *max_x, *max_y];
            // Rendering boundary: logical pixels are drawn as egui f32 points.
            if values
                .iter()
                .any(|value| !value.is_finite() || value.abs() > f64::from(f32::MAX))
            {
                return Err(format!(
                    "SET_VIEWPORT_RECT: rect {values:?} must be finite logical pixels"
                ));
            }
            let rect = Rect::from_corners(
                Vec2::new(*min_x as f32, *min_y as f32),
                Vec2::new(*max_x as f32, *max_y as f32),
            );
            rects.0.insert(command.key.clone(), rect);
        }
        other => {
            return Err(format!(
                "SET_VIEWPORT_RECT: rect needs 4 values [min_x, min_y, max_x, max_y], got {}",
                other.len()
            ));
        }
    }
    Ok(lunco_command_contracts::Ack::new(
        lunco_command_contracts::OpId::new(),
    ))
}

/// The consumers that own the primary button instead of a scene drag.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct DragOwners<'w, 's> {
    cursor_mode: lunco_interaction_core::CursorModeActive<'w>,
    gizmo: Res<'w, lunco_interaction_core::DragModeActive>,
    gizmo_capture: Option<Res<'w, lunco_luncosim_edit_gizmo_ui::GizmoPointerCapture>>,
    dispatch: Res<'w, crate::script_tools::ScenePointerDispatch>,
    egui_focus: Res<'w, lunco_control_core::EguiFocus>,
    gate: Option<Res<'w, lunco_workbench_core::scene_pick::ScenePickGate>>,
    input_bindings: Res<'w, lunco_input_core::ActiveInputBindings>,
    viewport: Res<'w, lunco_viewport_core::SceneViewport>,
    windows: Query<'w, 's, &'static Window, With<bevy::window::PrimaryWindow>>,
}

impl DragOwners<'_, '_> {
    /// Another owner holds the pointer now.
    fn taken(&self) -> bool {
        self.cursor_mode.any()
            || self.gizmo.active
            || self
                .gizmo_capture
                .as_deref()
                .is_some_and(lunco_luncosim_edit_gizmo_ui::GizmoPointerCapture::captured)
            || self.dispatch.has_move_hooks()
            || self.viewport.exposed_camera().is_none()
            || self.windows.single().map_or(true, |window| !window.focused)
    }

    /// A new primary press may start a scene drag.
    fn scene_owns_press(&self) -> bool {
        !self.taken()
            && !self.egui_focus.wants_pointer
            && self
                .gate
                .as_deref()
                .is_some_and(|gate| gate.over_main_scene())
            && self.input_bindings.0.look_button() != Some(MouseButton::Left)
    }
}

/// Visible selectable roots, reported with the `end` phase.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct DragCandidates<'w, 's> {
    roots: Query<
        'w,
        's,
        (
            Entity,
            &'static lunco_core::GlobalEntityId,
            &'static GlobalTransform,
            Option<&'static ViewVisibility>,
            Has<lunco_core::MobilityRoot>,
        ),
        With<lunco_core::SelectableRoot>,
    >,
    selectable: Query<'w, 's, (), With<lunco_core::SelectableRoot>>,
    parents: Query<'w, 's, &'static ChildOf>,
}

impl DragCandidates<'_, '_> {
    fn facts(&self, camera: &Camera, camera_transform: &GlobalTransform) -> TelemetryValue {
        let mut candidates: Vec<(u64, TelemetryValue)> = Vec::new();
        for (entity, id, transform, visibility, mobility) in &self.roots {
            if visibility.is_some_and(|visibility| !visibility.get()) {
                continue;
            }
            let Ok(position) = camera.world_to_viewport(camera_transform, transform.translation())
            else {
                continue;
            };
            let nested = self
                .parents
                .iter_ancestors(entity)
                .any(|ancestor| self.selectable.contains(ancestor));
            candidates.push((
                id.get(),
                crate::script_tools::tool_map(vec![
                    ("entity_id".to_owned(), TelemetryValue::U64(id.get())),
                    ("position".to_owned(), point(position)),
                    ("mobility".to_owned(), TelemetryValue::Bool(mobility)),
                    ("nested".to_owned(), TelemetryValue::Bool(nested)),
                ]),
            ));
        }
        // Query order is not stable; the policy sees candidates by API id.
        candidates.sort_by_key(|(id, _)| *id);
        TelemetryValue::Array(candidates.into_iter().map(|(_, fact)| fact).collect())
    }
}

fn point(position: Vec2) -> TelemetryValue {
    TelemetryValue::Array(vec![
        TelemetryValue::F64(f64::from(position.x)),
        TelemetryValue::F64(f64::from(position.y)),
    ])
}

/// Follow the primary button and deliver drag phases to the policy.
pub(crate) fn track_scene_pointer_drag(
    mut drag: ResMut<ScenePointerDrag>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    cancel: lunco_control_core::CancelIntent,
    pointer: lunco_interaction_core::PrimaryMousePointer,
    owners: DragOwners,
    candidates: DragCandidates,
    cameras: Query<(&Camera, &GlobalTransform), (With<Camera3d>, With<lunco_render::SceneCamera>)>,
    scene_interaction: Res<lunco_interaction_core::SceneInteractionMode>,
    scene: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    mut commands: Commands,
) {
    let position = pointer.position();
    let released = mouse.just_released(MouseButton::Left);
    let pressed = mouse.pressed(MouseButton::Left);
    let next = match drag.state {
        DragState::Idle => {
            // A press and release admitted together is a click.
            if mouse.just_pressed(MouseButton::Left) && !released {
                match position {
                    Some(start) if owners.scene_owns_press() => DragState::Pressed { start },
                    _ => DragState::Blocked,
                }
            } else {
                DragState::Idle
            }
        }
        DragState::Pressed { start } => match position {
            _ if !pressed => DragState::Idle,
            Some(current) if current.distance(start) >= drag.threshold => {
                if owners.taken() {
                    DragState::Blocked
                } else {
                    DragState::Dragging {
                        start,
                        last: current,
                    }
                }
            }
            _ => DragState::Pressed { start },
        },
        DragState::Dragging { start, last } => {
            let current = position.unwrap_or(last);
            if released {
                DragState::Idle
            } else if !pressed || owners.taken() || cancel.just_pressed() {
                DragState::Blocked
            } else {
                DragState::Dragging {
                    start,
                    last: current,
                }
            }
        }
        DragState::Blocked => {
            if pressed {
                DragState::Blocked
            } else {
                DragState::Idle
            }
        }
    };
    let phase = match (drag.state, next) {
        (DragState::Pressed { .. }, DragState::Dragging { .. }) => Some("start"),
        (DragState::Dragging { last, .. }, DragState::Dragging { last: now, .. })
            if now != last =>
        {
            Some("move")
        }
        (DragState::Dragging { .. }, DragState::Idle) => Some("end"),
        (DragState::Dragging { .. }, DragState::Blocked) => Some("cancel"),
        _ => None,
    };
    let previous = drag.state;
    drag.state = next;
    let Some(phase) = phase else {
        return;
    };
    let (start, current) = match (previous, next) {
        (_, DragState::Dragging { start, last }) => (start, last),
        (DragState::Dragging { start, last }, _) => (start, position.unwrap_or(last)),
        _ => return,
    };
    let Some((camera, camera_transform)) = owners
        .viewport
        .exposed_camera()
        .and_then(|camera| cameras.get(camera).ok())
    else {
        warn!("[scene-drag] {phase} has no exposed scene camera");
        return;
    };
    // The policy reads the same viewport coordinates as `viewport_position`.
    let origin = camera
        .logical_viewport_rect()
        .map_or(Vec2::ZERO, |rect| rect.min);
    let (start, current) = (start - origin, current - origin);
    let rect = Rect::from_corners(start, current);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let intents = owners
        .input_bindings
        .0
        .pointer_intents("primary", alt, shift, ctrl)
        .into_iter()
        .map(TelemetryValue::String)
        .collect();
    let mut fields = vec![
        ("phase".to_owned(), TelemetryValue::String(phase.to_owned())),
        (
            "button".to_owned(),
            TelemetryValue::String("primary".to_owned()),
        ),
        ("start".to_owned(), point(start)),
        ("position".to_owned(), point(current)),
        ("min".to_owned(), point(rect.min)),
        ("max".to_owned(), point(rect.max)),
        ("alt".to_owned(), TelemetryValue::Bool(alt)),
        ("shift".to_owned(), TelemetryValue::Bool(shift)),
        ("ctrl".to_owned(), TelemetryValue::Bool(ctrl)),
        ("pointer_intents".to_owned(), TelemetryValue::Array(intents)),
        (
            "scene_interaction_mode".to_owned(),
            TelemetryValue::String(scene_interaction.as_str().to_owned()),
        ),
    ];
    if phase == "end" {
        fields.push((
            "candidates".to_owned(),
            candidates.facts(camera, camera_transform),
        ));
    }
    let binding = match ToolHookBinding::for_scene(
        DRAG_TOOL.to_owned(),
        DRAG_HOOK.to_owned(),
        None,
        ToolHookBindingRetention::Invocation,
        scene.as_deref(),
    ) {
        Ok(binding) => binding,
        Err(error) => {
            warn!("[scene-drag] {phase} rejected: {error}");
            return;
        }
    };
    let binding = commands.spawn((binding, lunco_core::SceneOwned)).id();
    commands.trigger(lunco_scripting_rhai_runtime::commands::RunRhaiToolHook {
        binding: Some(binding),
        tool: DRAG_TOOL.to_owned(),
        hook: DRAG_HOOK.to_owned(),
        args: crate::script_tools::tool_map(fields),
        owner_twin_id: None,
    });
}

/// Paint the requested rectangles over the main 3D view.
pub(crate) fn draw_viewport_rects(
    rects: Res<ViewportRects>,
    scene_viewport: Res<lunco_viewport_core::SceneViewport>,
    cameras: Query<&Camera, (With<Camera3d>, With<lunco_render::SceneCamera>)>,
    mut overlay: Query<
        &mut bevy_egui::EguiContext,
        With<lunco_workbench_core::SceneOverlayEguiContext>,
    >,
    theme: Option<Res<lunco_theme::Theme>>,
) {
    if rects.0.is_empty() {
        return;
    }
    let Some(camera) = scene_viewport
        .exposed_camera()
        .and_then(|camera| cameras.get(camera).ok())
    else {
        return;
    };
    let Ok(mut overlay) = overlay.single_mut() else {
        return;
    };
    let ctx = overlay.get_mut();
    let origin = ctx.content_rect().min.to_vec2();
    let viewport_min = camera
        .logical_viewport_rect()
        .map_or(Vec2::ZERO, |rect| rect.min);
    let theme = theme
        .map(|theme| theme.clone())
        .unwrap_or_else(lunco_theme::Theme::default);
    let accent = theme.tokens.accent;
    let painter = ctx.layer_painter(egui::LayerId::background());
    for rect in rects.0.values() {
        let min = rect.min + viewport_min;
        let max = rect.max + viewport_min;
        let rect = egui::Rect::from_min_max(
            egui::pos2(min.x, min.y) + origin,
            egui::pos2(max.x, max.y) + origin,
        );
        painter.rect(
            rect,
            0.0,
            accent.gamma_multiply(0.15),
            egui::Stroke::new(1.0, accent),
            egui::StrokeKind::Inside,
        );
    }
}
