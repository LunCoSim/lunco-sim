//! `<checkbox>`: an on/off form field for Twin-authored surfaces.
//!
//! ```html
//! <checkbox tag:ui_form="view" tag:ui_field="grid" tag:ui_label="Show grid"
//!           tag:ui_action="view.grid"/>
//! ```
//!
//! A click, or Enter or Space on the focused checkbox, stores `true` or `false`
//! in the field and, when `ui_action` is set, emits that action with the
//! checkbox's tags, the form's fields and `value` as a boolean. Classes:
//! `checkbox`, `checked` while on, `checkbox-box`, `checkbox-mark` and
//! `checkbox-label`.

use super::controls::*;
use super::*;
use bevy::input_focus::{InputFocus, InputFocusVisible};
use bevy::ui::{Checked, InteractionDisabled};
use bevy_ui_widgets::{Checkbox, ValueChange};

#[derive(Component, Default)]
pub(super) struct RuntimeUiHtmlCheckbox;

/// The nodes and state a checkbox shows.
#[derive(Component)]
struct CheckboxShown {
    mark: Entity,
    checked: bool,
    fault: Option<String>,
}

pub(super) fn install(app: &mut App) {
    register_element::<RuntimeUiHtmlCheckbox>(app, "checkbox");
    app.add_systems(
        Update,
        sync_checkboxes
            .after(resolve_runtime_ui_html_input_attributes)
            .after(sync_runtime_ui_html_classes)
            .before(bevy_hui::HuiSystems::Style),
    );
}

/// Whether a stored field value is on. An unset field is off.
fn checked(stored: Option<&str>) -> Result<bool, String> {
    match stored {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(other) => Err(format!(
            "its form value `{other}` is neither `true` nor `false`"
        )),
    }
}

fn sync_checkboxes(
    mut commands: Commands,
    checkboxes: Query<
        (Entity, Ref<Tags>, Option<&CheckboxShown>),
        (
            With<RuntimeUiHtmlCheckbox>,
            With<RuntimeUiHtmlInputAttributesCompiled>,
        ),
    >,
    mut nodes: Query<&mut Node>,
    forms: Res<RuntimeUiForms>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut faults: ControlFaults,
) {
    for (entity, tags, shown) in &checkboxes {
        let state = match field_fault(&tags) {
            Some(fault) => Err(fault),
            None => checked(stored_value(&tags, &forms)),
        };
        let on = *state.as_ref().unwrap_or(&false);
        let fault = state.err();
        let drawn = shown.is_some_and(|shown| nodes.contains(shown.mark));
        if drawn
            && !tags.is_changed()
            && shown.is_some_and(|shown| shown.checked == on && shown.fault == fault)
        {
            continue;
        }
        let label = tags.tags().get("ui_label").cloned().unwrap_or_default();
        let mark = match shown {
            Some(shown) if drawn => shown.mark,
            _ => draw_checkbox(&mut commands, entity, &label, theme.as_deref()),
        };
        let display = if on { Display::Flex } else { Display::None };
        if let Ok(mut node) = nodes.get_mut(mark) {
            node.display = display;
        } else {
            commands
                .entity(mark)
                .entry::<Node>()
                .and_modify(move |mut node| node.display = display);
        }
        faults.set(entity, &tags, "checkbox", fault.as_deref());
        let name = tags.tags().get("aria_label").unwrap_or(&label).clone();
        let mut control = commands.entity(entity);
        if on {
            control.insert(Checked);
        } else {
            control.remove::<Checked>();
        }
        if fault.is_some() {
            control.insert(InteractionDisabled);
        } else {
            control.remove::<InteractionDisabled>();
        }
        let mut node = accesskit::Node::new(accesskit::Role::CheckBox);
        node.set_toggled(on.into());
        control.insert((
            control_classes(&tags, if on { "checkbox checked" } else { "checkbox" }),
            control_focus(&tags, node, &name),
            RuntimeUiControl {
                kind: ControlKind::Checkbox,
                label: name,
                text: on.to_string(),
            },
            CheckboxShown {
                mark,
                checked: on,
                fault,
            },
        ));
        if shown.is_none() {
            control
                .insert((Checkbox, Pickable::default()))
                .observe(store_checkbox);
        }
    }
}

/// Draw the box, its mark and the label. Returns the mark.
fn draw_checkbox(
    commands: &mut Commands,
    checkbox: Entity,
    label: &str,
    theme: Option<&lunco_theme::Theme>,
) -> Entity {
    let theme = theme.cloned().unwrap_or_default();
    let frame = commands
        .spawn((
            Node {
                width: px(18),
                height: px(18),
                flex_shrink: 0.0,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(theme.rounding.button)),
                ..default()
            },
            BorderColor::all(bevy_color(theme.tokens.surface_raised_border)),
            BackgroundColor(bevy_color(theme.tokens.surface_raised)),
            ClassList::new("checkbox-box"),
            Pickable::IGNORE,
            ChildOf(checkbox),
        ))
        .id();
    // Two borders of a turned rectangle; the surface fonts have no check glyph.
    let mark = commands
        .spawn((
            Node {
                width: px(6),
                height: px(11),
                margin: UiRect::bottom(px(2)),
                border: UiRect {
                    right: px(2),
                    bottom: px(2),
                    ..default()
                },
                ..default()
            },
            UiTransform::from_rotation(Rot2::degrees(45.0)),
            BorderColor::all(bevy_color(theme.tokens.accent)),
            ClassList::new("checkbox-mark"),
            Pickable::IGNORE,
            ChildOf(frame),
        ))
        .id();
    if !label.is_empty() {
        commands.spawn((
            Node {
                margin: UiRect::left(px(8)),
                ..default()
            },
            Text::new(label),
            ClassList::new("checkbox-label"),
            Pickable::IGNORE,
            ChildOf(checkbox),
        ));
    }
    mark
}

fn store_checkbox(
    change: On<ValueChange<bool>>,
    mut writer: FieldWriter,
    mut focus: ResMut<InputFocus>,
    visible: Res<InputFocusVisible>,
) {
    writer.store(change.source, if change.value { "true" } else { "false" });
    writer.report(change.source, "value", HookValue::Bool(change.value));
    release_pointer_focus(&mut focus, &visible);
}

#[cfg(test)]
mod tests {
    use super::checked;

    #[test]
    fn only_true_and_false_are_checkbox_values() {
        assert_eq!(checked(None), Ok(false));
        assert_eq!(checked(Some("true")), Ok(true));
        assert_eq!(checked(Some("false")), Ok(false));
        assert!(checked(Some("yes")).is_err());
    }
}
