//! `<shortcut>`: a button that records a key or a key combination.
//!
//! ```html
//! <shortcut tag:ui_form="keys" tag:ui_field="chord" tag:ui_label="Record shortcut"
//!           tag:ui_action="keys.recorded"/>
//! ```
//!
//! A press starts recording and the button shows `tag:ui_prompt`. The next key
//! with its held modifiers is stored in the field as the text
//! `lunco_input_core::parse_shortcut` reads, such as `Ctrl+Shift+P`, and the
//! action is emitted with it as `value`. `tag:ui_keys="single"` records one
//! physical key, a modifier included. Escape or losing the focus cancels. While
//! it records, the keys reach nothing else. Classes: `shortcut`, `recording` and
//! `shortcut-label`.

use super::controls::*;
use super::*;
use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::{FocusCause, FocusLost, FocusedInput, InputFocus, InputFocusVisible};
use bevy::ui::InteractionDisabled;
use bevy_ui_widgets::Activate;

#[derive(Component, Default)]
pub(super) struct RuntimeUiHtmlShortcut;

/// A `<shortcut>` is recording: the application's key commands wait for it. It
/// stays until the end of the frame that took the key.
#[derive(Component)]
pub struct RuntimeUiShortcutRecording {
    done: bool,
}

/// The label node of a drawn control and whether it shows the prompt.
#[derive(Component)]
struct ShortcutShown {
    label: Entity,
    recording: bool,
}

pub(super) fn install(app: &mut App) {
    register_element::<RuntimeUiHtmlShortcut>(app, "shortcut");
    app.add_systems(
        Update,
        draw_shortcuts
            .after(resolve_runtime_ui_html_input_attributes)
            .after(sync_runtime_ui_html_classes)
            .before(bevy_hui::HuiSystems::Style),
    )
    .add_systems(Last, end_recordings);
}

#[allow(clippy::type_complexity)]
fn draw_shortcuts(
    mut commands: Commands,
    shortcuts: Query<
        (
            Entity,
            Ref<Tags>,
            Option<&ShortcutShown>,
            Has<RuntimeUiShortcutRecording>,
        ),
        (
            With<RuntimeUiHtmlShortcut>,
            With<RuntimeUiHtmlInputAttributesCompiled>,
        ),
    >,
    drawn: Query<(), With<Text>>,
    mut faults: ControlFaults,
) {
    for (entity, tags, shown, recording) in &shortcuts {
        let kept = shown.filter(|shown| drawn.contains(shown.label));
        if kept.is_some_and(|shown| shown.recording == recording) && !tags.is_changed() {
            continue;
        }
        let tag = |name: &str| tags.tags().get(name).cloned();
        let text = if recording {
            tag("ui_prompt").unwrap_or_else(|| "Press the keys, Escape cancels".to_owned())
        } else {
            tag("ui_label").unwrap_or_default()
        };
        let label = match kept {
            Some(shown) => shown.label,
            None => commands
                .spawn((
                    Node::default(),
                    ClassList::new("shortcut-label"),
                    Pickable::IGNORE,
                    ChildOf(entity),
                ))
                .id(),
        };
        commands.entity(label).insert(Text::new(text.clone()));
        let fault = field_fault(&tags);
        faults.set(entity, &tags, "shortcut", fault.as_deref());
        let name = tag("aria_label").unwrap_or_else(|| text.clone());
        let mut control = commands.entity(entity);
        if shown.is_none() {
            control
                .insert((bevy_ui_widgets::Button, Pickable::default()))
                .observe(begin_recording)
                .observe(record_key)
                .observe(cancel_recording);
        }
        // A recording control takes keys, not presses.
        if fault.is_some() || recording {
            control.insert(InteractionDisabled);
        } else {
            control.remove::<InteractionDisabled>();
        }
        control.insert((
            control_classes(
                &tags,
                if recording {
                    "shortcut recording"
                } else {
                    "shortcut"
                },
            ),
            control_focus(&tags, accesskit::Node::new(accesskit::Role::Button), &name),
            RuntimeUiControl {
                kind: ControlKind::Button,
                label: name,
                text,
            },
            ShortcutShown { label, recording },
        ));
    }
}

fn begin_recording(
    event: On<Activate>,
    mut commands: Commands,
    recording: Query<(), With<RuntimeUiShortcutRecording>>,
    mut focus: ResMut<InputFocus>,
) {
    if !recording.is_empty() {
        return;
    }
    if focus.get() != Some(event.entity) {
        focus.set(event.entity, FocusCause::Navigated);
    }
    commands
        .entity(event.entity)
        .insert(RuntimeUiShortcutRecording { done: false });
}

fn is_modifier(key: KeyCode) -> bool {
    matches!(
        key,
        KeyCode::ControlLeft
            | KeyCode::ControlRight
            | KeyCode::ShiftLeft
            | KeyCode::ShiftRight
            | KeyCode::AltLeft
            | KeyCode::AltRight
            | KeyCode::SuperLeft
            | KeyCode::SuperRight
    )
}

/// The text of `key` pressed with `held` keys, or `None` while a combination
/// has only modifiers.
fn recorded(key: KeyCode, held: impl Iterator<Item = KeyCode>, single: bool) -> Option<String> {
    if single {
        return Some(format!("{key:?}"));
    }
    if is_modifier(key) {
        return None;
    }
    let mut keys: Vec<KeyCode> = held.filter(|key| is_modifier(*key)).collect();
    keys = lunco_input_core::normalized_chord(&keys);
    keys.push(key);
    Some(lunco_input_core::shortcut_label(&keys))
}

fn record_key(
    mut event: On<FocusedInput<KeyboardInput>>,
    mut recordings: Query<(&mut RuntimeUiShortcutRecording, &Tags)>,
    keys: Res<ButtonInput<KeyCode>>,
    mut writer: FieldWriter,
) {
    let entity = event.focused_entity;
    let Ok((mut recording, tags)) = recordings.get_mut(entity) else {
        return;
    };
    event.propagate(false);
    if recording.done || event.input.repeat || event.input.state != ButtonState::Pressed {
        return;
    }
    let key = event.input.key_code;
    // The system menu opens instead.
    if key == KeyCode::Escape || key == lunco_input_core::SYSTEM_KEY {
        recording.done = true;
        return;
    }
    let single = tags.tags().get("ui_keys").map(String::as_str) == Some("single");
    if let Some(text) = recorded(key, keys.get_pressed().copied(), single) {
        recording.done = true;
        writer.store(entity, &text);
        writer.report(entity, "value", HookValue::str(text));
    }
}

fn cancel_recording(event: On<FocusLost>, mut recordings: Query<&mut RuntimeUiShortcutRecording>) {
    if let Ok(mut recording) = recordings.get_mut(event.entity) {
        recording.done = true;
    }
}

fn end_recordings(
    mut commands: Commands,
    recordings: Query<(Entity, &RuntimeUiShortcutRecording, &InheritedVisibility)>,
    mut focus: ResMut<InputFocus>,
    visible: Res<InputFocusVisible>,
) {
    for (entity, recording, shown) in &recordings {
        // Closing or covering the panel ends a recording too.
        if !recording.done && shown.get() {
            continue;
        }
        commands
            .entity(entity)
            .remove::<RuntimeUiShortcutRecording>();
        if focus.get() == Some(entity) {
            release_pointer_focus(&mut focus, &visible);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_shortcut_reads_back_as_its_keys() {
        let held = || [KeyCode::ShiftLeft, KeyCode::ControlRight, KeyCode::KeyW].into_iter();
        let chord = recorded(KeyCode::KeyP, held(), false).expect("a key was pressed");
        assert_eq!(chord, "Ctrl+Shift+P");
        assert_eq!(
            lunco_input_core::parse_shortcut(&chord).as_deref(),
            Ok(&[KeyCode::ControlLeft, KeyCode::ShiftLeft, KeyCode::KeyP][..])
        );
        assert_eq!(recorded(KeyCode::ShiftLeft, held(), false), None);
        assert_eq!(
            recorded(KeyCode::ShiftLeft, held(), true).as_deref(),
            Some("ShiftLeft")
        );
    }
}
