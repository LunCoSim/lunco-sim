//! Device-level input injection into this App's primary window.
//!
//! The World that owns the window installs [`WindowInputPlugin`]; injected
//! events reach picking, egui and input bindings through Bevy's native
//! message fan-out.

use bevy::input::{
    ButtonState,
    gestures::PinchGesture,
    keyboard::{Key, KeyCode, KeyboardInput, NativeKey},
    mouse::{MouseButton, MouseButtonInput, MouseMotion, MouseScrollUnit, MouseWheel},
    touch::TouchPhase,
};
use bevy::prelude::*;
use bevy::window::{CursorMoved, PrimaryWindow, WindowEvent, WindowFocused};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_hooks::HookValue;
use lunco_input_core::InputBindingsSettings;
use serde::{Deserialize, Serialize};

/// A physical keyboard or pointer event delivered through Bevy's native input
/// message fan-out. The command is intentionally device-level: Rhai composes
/// these events into clicks, drags, chords, and workflows while picking, egui,
/// input bindings, and application tools continue to consume their normal
/// event streams.
#[derive(Reflect, Serialize, Deserialize, Clone, PartialEq, Debug)]
#[reflect(Clone, PartialEq)]
pub enum WindowInputEvent {
    /// Deliver logical native-window focus to the input consumers. This mirrors
    /// Winit's focus event and window state; it does not activate the OS window.
    Focus { focused: bool },
    /// A physical key transition. `key` accepts a Bevy `KeyCode` name such as
    /// `KeyW` or `AltLeft`, plus the active keymap's compact label such as `W`.
    Key {
        key: String,
        state: WindowInputState,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        repeat: bool,
    },
    /// Move the primary pointer to logical window coordinates.
    PointerMove { x: f32, y: f32 },
    /// Emit raw relative mouse motion, as used by native camera look input.
    MouseMotion { delta_x: f32, delta_y: f32 },
    /// Move the primary pointer and transition a mouse button at that position.
    PointerButton {
        button: WindowPointerButton,
        state: WindowInputState,
        x: f32,
        y: f32,
    },
    /// Emit a native mouse-wheel event in line units.
    Scroll { x: f32, y: f32 },
    /// Native trackpad pinch delta: positive magnifies, negative shrinks.
    /// The UI converts this logarithmic delta to a scale factor with exp().
    Pinch { delta: f32 },
}

/// Press/release state used by [`WindowInputEvent`].
#[derive(Reflect, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[reflect(Clone, PartialEq)]
pub enum WindowInputState {
    Pressed,
    Released,
}

impl WindowInputState {
    fn button_state(self) -> ButtonState {
        match self {
            Self::Pressed => ButtonState::Pressed,
            Self::Released => ButtonState::Released,
        }
    }
}

/// Pointer buttons supported by Bevy's picking and egui mouse paths.
#[derive(Reflect, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[reflect(Clone, PartialEq)]
pub enum WindowPointerButton {
    #[serde(alias = "left")]
    Primary,
    #[serde(alias = "right")]
    Secondary,
    Middle,
}

impl WindowPointerButton {
    fn mouse_button(self) -> MouseButton {
        match self {
            Self::Primary => MouseButton::Left,
            Self::Secondary => MouseButton::Right,
            Self::Middle => MouseButton::Middle,
        }
    }
}

/// Inject one native-style input event into the local application window.
///
/// This is the generic automation boundary for Rhai, API clients, playback,
/// and accessibility tooling. It does not invoke a scene tool or semantic
/// command directly. Instead, the next input phase receives the same Bevy
/// `WindowEvent` plus typed keyboard/mouse messages that the winit backend
/// normally emits, so every existing consumer follows its ordinary path.
///
/// Absolute `PointerMove { x, y }` drives cursor picking and UI. Relative
/// `MouseMotion { delta_x, delta_y }` supplies raw mouse input for camera look.
/// Hold the configured look button to rotate; cursor positioning alone does
/// not rotate the camera. Input coordinates and deltas must be finite.
#[Command(window)]
pub struct InjectWindowInput {
    pub event: WindowInputEvent,
}

#[derive(Message)]
pub(crate) struct PendingWindowInput(pub(crate) WindowInputEvent);

fn finite_position(x: f32, y: f32) -> Result<Vec2, String> {
    if !x.is_finite() || !y.is_finite() {
        return Err("window input position must be finite".to_string());
    }
    Ok(Vec2::new(x, y))
}

fn finite_scroll(x: f32, y: f32) -> Result<(), String> {
    if x.is_finite() && y.is_finite() {
        Ok(())
    } else {
        Err("window input scroll values must be finite".to_string())
    }
}

fn resolve_window_key(settings: &InputBindingsSettings, label: &str) -> Result<KeyCode, String> {
    let label = label.trim();
    if label.is_empty() {
        return Err("window input key must not be empty".to_string());
    }
    if let Some(key) = settings.key_code(label)? {
        return Ok(key);
    }
    serde_json::from_value(serde_json::Value::String(label.to_string()))
        .map_err(|_| format!("unknown Bevy key code '{label}'"))
}

fn validate_window_input(
    settings: &InputBindingsSettings,
    event: &WindowInputEvent,
) -> Result<(), String> {
    match event {
        WindowInputEvent::Focus { .. } => {}
        WindowInputEvent::Key { key, .. } => {
            resolve_window_key(settings, key)?;
        }
        WindowInputEvent::PointerMove { x, y } | WindowInputEvent::PointerButton { x, y, .. } => {
            finite_position(*x, *y)?;
        }
        WindowInputEvent::MouseMotion { delta_x, delta_y } => {
            finite_position(*delta_x, *delta_y)?;
        }
        WindowInputEvent::Scroll { x, y } => finite_scroll(*x, *y)?,
        WindowInputEvent::Pinch { delta } => {
            if !delta.is_finite() || !delta.exp().is_finite() || delta.exp() <= 0.0 {
                return Err("pinch delta must produce a finite positive zoom factor".into());
            }
        }
    }
    Ok(())
}

fn logical_key(key_code: KeyCode, text: Option<&str>) -> Key {
    if let Some(text) = text.filter(|text| !text.is_empty()) {
        return Key::Character(text.into());
    }
    match key_code {
        KeyCode::AltLeft | KeyCode::AltRight => Key::Alt,
        KeyCode::ControlLeft | KeyCode::ControlRight => Key::Control,
        KeyCode::ShiftLeft | KeyCode::ShiftRight => Key::Shift,
        KeyCode::SuperLeft | KeyCode::SuperRight => Key::Super,
        KeyCode::ArrowDown => Key::ArrowDown,
        KeyCode::ArrowLeft => Key::ArrowLeft,
        KeyCode::ArrowRight => Key::ArrowRight,
        KeyCode::ArrowUp => Key::ArrowUp,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::End => Key::End,
        KeyCode::Enter | KeyCode::NumpadEnter => Key::Enter,
        KeyCode::Escape => Key::Escape,
        KeyCode::Home => Key::Home,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::Space => Key::Space,
        KeyCode::Tab => Key::Tab,
        _ => Key::Unidentified(NativeKey::Unidentified),
    }
}

#[on_command(InjectWindowInput)]
fn on_inject_window_input(
    trigger: On<InjectWindowInput>,
    settings: Res<lunco_input_core::ActiveInputBindings>,
    primary_window: Query<Entity, With<PrimaryWindow>>,
    mut pending: MessageWriter<PendingWindowInput>,
) -> Result<Ack, String> {
    let cmd = trigger.event();
    validate_window_input(&settings, &cmd.event)?;
    primary_window
        .single()
        .map_err(|_| "window input requires exactly one primary window".to_string())?;
    pending.write(PendingWindowInput(cmd.event.clone()));
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([("queued", HookValue::Bool(true))]),
    ))
}

/// Fan out pending input through the same typed messages that `bevy_winit`
/// emits after receiving an operating-system event. Keeping the aggregate
/// `WindowEvent` and typed messages together is important: picking/egui read
/// the aggregate stream, while input state and keyboard focus read the typed
/// streams.
pub(crate) fn emit_pending_window_input(
    mut pending: MessageReader<PendingWindowInput>,
    mut windows: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    settings: Res<lunco_input_core::ActiveInputBindings>,
    mut window_events: MessageWriter<WindowEvent>,
    mut cursor_moved: MessageWriter<CursorMoved>,
    mut focus_changed: MessageWriter<WindowFocused>,
    mut keyboard_input: MessageWriter<KeyboardInput>,
    mut mouse_button_input: MessageWriter<MouseButtonInput>,
    mut mouse_wheel: MessageWriter<MouseWheel>,
    mut mouse_motion: MessageWriter<MouseMotion>,
    mut pinch_gesture: MessageWriter<PinchGesture>,
) {
    let Ok((window, mut primary)) = windows.single_mut() else {
        return;
    };
    for PendingWindowInput(event) in pending.read() {
        match event {
            WindowInputEvent::Focus { focused } => {
                primary.focused = *focused;
                let event = WindowFocused {
                    window,
                    focused: *focused,
                };
                window_events.write(WindowEvent::WindowFocused(event.clone()));
                focus_changed.write(event);
            }
            WindowInputEvent::Key {
                key,
                state,
                text,
                repeat,
            } => {
                let Ok(key_code) = resolve_window_key(&settings, key) else {
                    continue;
                };
                let input = KeyboardInput {
                    key_code,
                    logical_key: logical_key(key_code, text.as_deref()),
                    state: state.button_state(),
                    text: text
                        .as_deref()
                        .filter(|value| !value.is_empty())
                        .map(Into::into),
                    repeat: *repeat,
                    window,
                };
                window_events.write(WindowEvent::KeyboardInput(input.clone()));
                keyboard_input.write(input);
            }
            WindowInputEvent::PointerMove { x, y } => {
                let position = Vec2::new(*x, *y);
                // Winit updates Window's cursor owner before publishing its
                // messages. Native UI picking reads that owner directly.
                primary.set_cursor_position(Some(position));
                let moved = CursorMoved {
                    window,
                    position,
                    delta: None,
                };
                window_events.write(WindowEvent::CursorMoved(moved.clone()));
                cursor_moved.write(moved);
            }
            WindowInputEvent::PointerButton {
                button,
                state,
                x,
                y,
            } => {
                let position = Vec2::new(*x, *y);
                primary.set_cursor_position(Some(position));
                let moved = CursorMoved {
                    window,
                    position,
                    delta: None,
                };
                window_events.write(WindowEvent::CursorMoved(moved.clone()));
                cursor_moved.write(moved);
                let input = MouseButtonInput {
                    button: button.mouse_button(),
                    state: state.button_state(),
                    window,
                };
                window_events.write(WindowEvent::MouseButtonInput(input));
                mouse_button_input.write(input);
            }
            WindowInputEvent::MouseMotion { delta_x, delta_y } => {
                let motion = MouseMotion {
                    delta: Vec2::new(*delta_x, *delta_y),
                };
                window_events.write(WindowEvent::MouseMotion(motion));
                mouse_motion.write(motion);
            }
            WindowInputEvent::Pinch { delta } => {
                let pinch = PinchGesture(*delta);
                window_events.write(WindowEvent::PinchGesture(pinch));
                pinch_gesture.write(pinch);
            }
            WindowInputEvent::Scroll { x, y } => {
                let input = MouseWheel {
                    unit: MouseScrollUnit::Line,
                    x: *x,
                    y: *y,
                    window,
                    phase: TouchPhase::Moved,
                };
                window_events.write(WindowEvent::MouseWheel(input));
                mouse_wheel.write(input);
            }
        }
    }
}

register_commands!(on_inject_window_input);

/// Serve [`InjectWindowInput`] in the World that owns the primary window.
pub struct WindowInputPlugin;

impl Plugin for WindowInputPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_input_core::InputBindingsPlugin>() {
            app.add_plugins(lunco_input_core::InputBindingsPlugin);
        }
        app.add_message::<PendingWindowInput>();
        lunco_core::MarkClientLocalExt::mark_client_local::<InjectWindowInput>(app);
        register_all_commands(app);
        // WindowEvent is consumed by Bevy Picking in First, while the typed
        // keyboard/mouse messages are consumed by InputSystems in PreUpdate.
        // Emit before Picking so one pending gesture reaches both consumers in
        // the same frame; the typed messages remain available for PreUpdate.
        app.add_systems(
            First,
            emit_pending_window_input
                .run_if(any_with_component::<PrimaryWindow>)
                .before(bevy::picking::PickingSystems::Input),
        );
    }
}
