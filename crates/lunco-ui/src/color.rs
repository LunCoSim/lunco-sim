//! `<color>`: a colour form field for Twin-authored surfaces.
//!
//! ```html
//! <color tag:ui_form="part" tag:ui_field="paint" tag:ui_label="Paint"
//!        tag:ui_action="part.paint"/>
//! ```
//!
//! The field is a swatch that opens a picker: an area for saturation and
//! brightness, a hue bar and the `#rrggbb` code. Arrow keys move the area or bar
//! that has the keyboard. The form holds linear red, green and blue as three
//! numbers separated by spaces, which is how USD stores colours, so a
//! `<vector tag:ui_axes="R G B">` on the same field edits the exact values. The
//! form follows a drag; the action is emitted once, when the gesture ends, with
//! `value` as an array of three floats. Classes: `color`, `color-swatch`,
//! `color-label`, `color-popup`, `color-area`, `color-hue`, `color-cursor` and
//! `color-code`, which is `invalid` while its text is no colour.

use super::controls::*;
use super::popup::PopupHost;
use super::*;
use bevy::color::{ColorToPacked, Hsva, Srgba};
use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::{FocusLost, FocusedInput};
use bevy::picking::events::{PointerDrag, PointerDragEnd, PointerPress, PointerRelease};
use bevy::ui::{
    BackgroundGradient, ColorStop, ComputedUiRenderTargetInfo, Gradient, InteractionDisabled,
    InterpolationColorSpace, LinearGradient,
};
use bevy_ui_widgets::{MenuButton, MenuEvent};

#[derive(Component, Default)]
pub(super) struct RuntimeUiHtmlColor;

/// The swatch and state a colour field shows.
#[derive(Component)]
struct ColorShown {
    swatch: Entity,
    state: Result<Option<[f64; 3]>, String>,
}

/// An open picker. It keeps hue and saturation itself, because black and grey
/// have neither.
#[derive(Component)]
struct ColorPicker {
    field: Entity,
    hsv: Hsva,
    /// The form value `hsv` stands for.
    value: Option<[f64; 3]>,
    area: Entity,
    area_cursor: Entity,
    hue_cursor: Entity,
    code: Entity,
}

/// Saturation and brightness, or the hue bar.
#[derive(Component, Clone, Copy, PartialEq)]
pub(super) enum ColorArea {
    Shade,
    Hue,
}

/// A colour stored by a gesture that has not been reported yet.
#[derive(Component)]
struct ColorPending;

pub(super) fn install(app: &mut App) {
    register_element::<RuntimeUiHtmlColor>(app, "color");
    app.add_systems(
        Update,
        (sync_colors, sync_color_pickers)
            .chain()
            .after(resolve_runtime_ui_html_input_attributes)
            .after(sync_runtime_ui_html_classes)
            .before(bevy_hui::HuiSystems::Style),
    );
}

/// The three linear components of a stored value; `None` while it is unset.
fn stored_color(stored: Option<&str>) -> Result<Option<[f64; 3]>, String> {
    let Some(text) = stored else {
        return Ok(None);
    };
    let parts: Option<Vec<f64>> = text
        .split_whitespace()
        .map(|part| {
            part.parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && *value >= 0.0)
        })
        .collect();
    parts
        .and_then(|parts| <[f64; 3]>::try_from(parts).ok())
        .map(Some)
        .ok_or_else(|| format!("its form value `{text}` is not three numbers of zero or more"))
}

/// Narrow a colour to the `f32` that the renderer draws with.
fn drawn_color([red, green, blue]: [f64; 3]) -> Color {
    Color::linear_rgb(red as f32, green as f32, blue as f32)
}

/// The linear components of a picked colour, to the precision of a picker.
fn picked_color(color: impl Into<Color>) -> [f64; 3] {
    let linear = color.into().to_linear();
    [linear.red, linear.green, linear.blue].map(|part| (f64::from(part) * 1e6).round() / 1e6)
}

fn color_code(color: Option<[f64; 3]>) -> String {
    color.map_or_else(String::new, |color| {
        let [red, green, blue] = drawn_color(color).to_srgba().to_u8_array_no_alpha();
        format!("#{red:02x}{green:02x}{blue:02x}")
    })
}

fn sync_colors(
    mut commands: Commands,
    fields: Query<
        (Entity, Ref<Tags>, Option<&ColorShown>),
        (
            With<RuntimeUiHtmlColor>,
            With<RuntimeUiHtmlInputAttributesCompiled>,
        ),
    >,
    drawn: Query<(), With<BackgroundColor>>,
    forms: Res<RuntimeUiForms>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut faults: ControlFaults,
) {
    for (entity, tags, shown) in &fields {
        let state = match field_fault(&tags) {
            Some(fault) => Err(fault),
            None => stored_color(stored_value(&tags, &forms)),
        };
        let kept = shown.filter(|shown| drawn.contains(shown.swatch));
        if !tags.is_changed() && kept.is_some_and(|shown| shown.state == state) {
            continue;
        }
        let label = tags.tags().get("ui_label").cloned().unwrap_or_default();
        let swatch = match kept {
            Some(shown) => shown.swatch,
            None => draw_color(&mut commands, entity, &label, theme.as_deref()),
        };
        let color = state.clone().ok().flatten();
        commands
            .entity(swatch)
            .insert(BackgroundColor(color.map_or(Color::NONE, drawn_color)));
        let fault = state.as_ref().err().cloned();
        faults.set(entity, &tags, "color", fault.as_deref());
        let name = tags.tags().get("aria_label").unwrap_or(&label).clone();
        let mut control = commands.entity(entity);
        if shown.is_none() {
            control
                .insert((MenuButton, Pickable::default()))
                .observe(drive_picker);
        }
        if fault.is_some() {
            control.insert(InteractionDisabled);
        } else {
            control.remove::<InteractionDisabled>();
        }
        control.insert((
            control_classes(&tags, "color"),
            control_focus(
                &tags,
                accesskit::Node::new(accesskit::Role::ColorWell),
                &name,
            ),
            RuntimeUiControl {
                kind: ControlKind::Color,
                label: name,
                text: color_code(color),
            },
            ColorShown { swatch, state },
        ));
    }
}

fn draw_color(
    commands: &mut Commands,
    field: Entity,
    label: &str,
    theme: Option<&lunco_theme::Theme>,
) -> Entity {
    let theme = theme.cloned().unwrap_or_default();
    let swatch = commands
        .spawn((
            Node {
                width: px(36),
                height: px(20),
                flex_shrink: 0.0,
                align_self: AlignSelf::Center,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(theme.rounding.button)),
                ..default()
            },
            BorderColor::all(bevy_color(theme.tokens.surface_raised_border)),
            ClassList::new("color-swatch"),
            Pickable::IGNORE,
            ChildOf(field),
        ))
        .id();
    if !label.is_empty() {
        commands.spawn((
            Node {
                margin: UiRect::left(px(8)),
                align_self: AlignSelf::Center,
                ..default()
            },
            Text::new(label),
            ClassList::new("color-label"),
            Pickable::IGNORE,
            ChildOf(field),
        ));
    }
    swatch
}

/// Open and close the picker as the swatch and the picker ask.
fn drive_picker(
    mut event: On<MenuEvent>,
    mut commands: Commands,
    fields: Query<(&Tags, &ColorShown, Option<&UiId>)>,
    mut host: PopupHost,
    theme: Option<Res<lunco_theme::Theme>>,
) {
    let field = event.source;
    let Ok((tags, shown, id)) = fields.get(field) else {
        return;
    };
    event.propagate(false);
    let Some(popup) = host.drive(field, event.action, "color-popup") else {
        return;
    };
    let popup = commands.spawn(popup).id();
    let theme = theme.as_deref().cloned().unwrap_or_default();
    let name = id.map(|id| id.id().clone()).unwrap_or_default();
    let area = |commands: &mut Commands, kind: ColorArea| {
        let (class, height, part, role) = match kind {
            ColorArea::Shade => ("color-area", px(140), "shade", "Saturation and brightness"),
            ColorArea::Hue => ("color-hue", px(16), "hue", "Hue"),
        };
        let area = commands
            .spawn((
                Node {
                    width: px(200),
                    height,
                    margin: UiRect::all(px(4)),
                    flex_shrink: 0.0,
                    ..default()
                },
                ClassList::new(class),
                Pickable::default(),
                RuntimeUiPartName {
                    id: format!("{name}.{part}"),
                    label: role.to_owned(),
                },
                kind,
                ChildOf(popup),
            ))
            .insert(control_focus(
                tags,
                accesskit::Node::new(accesskit::Role::Slider),
                role,
            ))
            .observe(press_color)
            .observe(drag_color)
            .observe(release_color)
            .observe(end_color_drag)
            .observe(color_key)
            .id();
        let cursor = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    width: px(12),
                    height: px(12),
                    border: UiRect::all(px(2)),
                    border_radius: BorderRadius::MAX,
                    ..default()
                },
                UiTransform::from_translation(Val2::percent(-50.0, -50.0)),
                BorderColor::all(Color::WHITE),
                bevy::ui::Outline::new(px(1), px(0), Color::BLACK),
                ClassList::new("color-cursor"),
                Pickable::IGNORE,
                ChildOf(area),
            ))
            .id();
        (area, cursor)
    };
    let (shade, area_cursor) = area(&mut commands, ColorArea::Shade);
    let (hue, hue_cursor) = area(&mut commands, ColorArea::Hue);
    commands.entity(hue).insert(BackgroundGradient::from(
        LinearGradient::to_right(
            (0..=6)
                .map(|sixth| {
                    let color = Hsva::hsv(sixth as f32 * 60.0, 1.0, 1.0);
                    ColorStop::percent(color, sixth as f32 * 100.0 / 6.0)
                })
                .collect(),
        )
        .in_color_space(InterpolationColorSpace::Srgba),
    ));
    let mut editable = EditableText::new("");
    editable.max_characters = Some(7);
    let code = commands
        .spawn((
            Node {
                width: px(88),
                min_height: px(22),
                margin: UiRect::all(px(4)),
                flex_shrink: 0.0,
                ..default()
            },
            bevy_ui_widgets::TextInput,
            bevy_ui_widgets::SelectAllOnFocus,
            editable,
            bevy::text::TextCursorStyle {
                color: bevy_color(theme.tokens.accent),
                ..default()
            },
            ClassList::new("color-code"),
            Pickable::default(),
            RuntimeUiPartName {
                id: format!("{name}.code"),
                label: "Colour code".to_owned(),
            },
            ChildOf(popup),
        ))
        .insert(control_focus(
            tags,
            accesskit::Node::new(accesskit::Role::TextInput),
            "Colour code",
        ))
        .observe(code_key)
        .observe(leave_code)
        .id();
    let value = shown.state.clone().ok().flatten();
    commands.entity(popup).insert(ColorPicker {
        field,
        hsv: value.map_or(Hsva::hsv(0.0, 0.0, 1.0), |value| drawn_color(value).into()),
        value,
        area: shade,
        area_cursor,
        hue_cursor,
        code,
    });
}

/// Draw each open picker again when its colour or its field's value changes.
fn sync_color_pickers(
    mut commands: Commands,
    mut pickers: Query<&mut ColorPicker>,
    fields: Query<&ColorShown>,
    mut codes: Query<&mut EditableText>,
) {
    for mut picker in &mut pickers {
        let Ok(ColorShown {
            state: Ok(value), ..
        }) = fields.get(picker.field)
        else {
            continue;
        };
        if picker.value != *value {
            picker.value = *value;
            if let Some(value) = value {
                picker.hsv = drawn_color(*value).into();
            }
        } else if !picker.is_changed() {
            continue;
        }
        let Hsva {
            hue,
            saturation,
            value: brightness,
            ..
        } = picker.hsv;
        let hue_color = Hsva::hsv(hue, 1.0, 1.0);
        // Brightness scales the encoded colour and nodes blend linearly, so
        // the shade follows the encoding curve. Its seven segments meet on whole
        // pixels of the 140 pixel area; between pixels they would overlap in a
        // dark line.
        let shade = (0..=7)
            .map(|seventh| {
                let left = 1.0 - seventh as f32 / 7.0;
                let kept = Color::srgb(left, left, left).to_linear().red;
                ColorStop::percent(
                    Color::BLACK.with_alpha(1.0 - kept),
                    seventh as f32 * 100.0 / 7.0,
                )
            })
            .collect();
        let gradient = |gradient: LinearGradient| -> Gradient {
            gradient
                .in_color_space(InterpolationColorSpace::Srgba)
                .into()
        };
        commands.entity(picker.area).insert(BackgroundGradient(vec![
            gradient(LinearGradient::to_right(vec![
                ColorStop::auto(Color::WHITE),
                ColorStop::auto(hue_color),
            ])),
            gradient(LinearGradient::to_bottom(shade)),
        ]));
        let place = |commands: &mut Commands, cursor: Entity, x: f32, y: f32| {
            commands
                .entity(cursor)
                .entry::<Node>()
                .and_modify(move |mut node| {
                    node.left = percent(x * 100.0);
                    node.top = percent(y * 100.0);
                });
        };
        place(
            &mut commands,
            picker.area_cursor,
            saturation,
            1.0 - brightness.min(1.0),
        );
        place(&mut commands, picker.hue_cursor, hue / 360.0, 0.5);
        commands
            .entity(picker.code)
            .insert(ClassList::new("color-code"));
        if let Ok(mut code) = codes.get_mut(picker.code) {
            code.editor_mut().set_text(&color_code(*value));
        }
    }
}

/// Changes the colour of the picker a control belongs to.
#[derive(bevy::ecs::system::SystemParam)]
struct PickerWriter<'w, 's> {
    commands: Commands<'w, 's>,
    pickers: Query<'w, 's, &'static mut ColorPicker>,
    areas: Query<
        'w,
        's,
        (
            &'static ColorArea,
            &'static ComputedNode,
            &'static UiGlobalTransform,
            &'static ComputedUiRenderTargetInfo,
            Has<ColorPending>,
        ),
    >,
    parents: Query<'w, 's, &'static ChildOf>,
    ui_scale: Res<'w, UiScale>,
    writer: FieldWriter<'w, 's>,
}

impl PickerWriter<'_, '_> {
    /// Store the picker's colour after `change` in the form.
    fn change(&mut self, part: Entity, change: impl FnOnce(&mut Hsva)) {
        let Ok(parent) = self.parents.get(part) else {
            return;
        };
        let Ok(mut picker) = self.pickers.get_mut(parent.parent()) else {
            return;
        };
        change(&mut picker.hsv);
        let value = picked_color(picker.hsv);
        let text = value.map(|part| part.to_string()).join(" ");
        if self.writer.store(picker.field, &text) {
            // The picker's own change must not read back as a new hue.
            picker.value = Some(value);
        }
    }

    fn report(&mut self, part: Entity) {
        if let Ok(parent) = self.parents.get(part)
            && let Ok(picker) = self.pickers.get(parent.parent())
        {
            let value = picked_color(picker.hsv);
            self.writer.report(
                picker.field,
                "value",
                HookValue::Array(value.into_iter().map(HookValue::Float).collect()),
            );
        }
    }

    /// Take the colour under the pointer.
    fn point(&mut self, area: Entity, pointer: Vec2) {
        let Ok((kind, node, transform, target, _)) = self.areas.get(area) else {
            return;
        };
        let kind = *kind;
        let Some(at) = node.normalize_point(
            *transform,
            pointer * target.scale_factor() / self.ui_scale.0,
        ) else {
            return;
        };
        let at = (at + 0.5).clamp(Vec2::ZERO, Vec2::ONE);
        self.change(area, |hsv| match kind {
            ColorArea::Shade => {
                hsv.saturation = at.x;
                hsv.value = 1.0 - at.y;
            }
            ColorArea::Hue => hsv.hue = at.x * 360.0,
        });
        self.commands.entity(area).insert(ColorPending);
    }

    /// Report the gesture that ends, once.
    fn finish(&mut self, area: Entity) {
        if self.areas.get(area).is_ok_and(|(.., pending)| pending) {
            self.commands.entity(area).remove::<ColorPending>();
            self.report(area);
        }
    }
}

fn press_color(mut event: On<PointerPress>, mut picker: PickerWriter) {
    if event.button == PointerButton::Primary {
        event.propagate(false);
        picker.point(event.entity, event.pointer.position);
    }
}

fn drag_color(mut event: On<PointerDrag>, mut picker: PickerWriter) {
    if event.button == PointerButton::Primary {
        event.propagate(false);
        picker.point(event.entity, event.pointer.position);
    }
}

/// A pointer released over the area ends the gesture; one released elsewhere
/// ends it with the drag.
fn release_color(mut event: On<PointerRelease>, mut picker: PickerWriter) {
    event.propagate(false);
    picker.finish(event.entity);
}

fn end_color_drag(mut event: On<PointerDragEnd>, mut picker: PickerWriter) {
    event.propagate(false);
    picker.finish(event.entity);
}

fn color_key(mut event: On<FocusedInput<KeyboardInput>>, mut picker: PickerWriter) {
    if event.input.state != ButtonState::Pressed {
        return;
    }
    let area = event.focused_entity;
    let Ok((kind, ..)) = picker.areas.get(area) else {
        return;
    };
    let (x, y) = match event.input.key_code {
        KeyCode::ArrowLeft => (-1.0, 0.0),
        KeyCode::ArrowRight => (1.0, 0.0),
        KeyCode::ArrowUp => (0.0, 1.0),
        KeyCode::ArrowDown => (0.0, -1.0),
        _ => return,
    };
    let kind = *kind;
    event.propagate(false);
    picker.change(area, |hsv| match kind {
        ColorArea::Shade => {
            hsv.saturation = (hsv.saturation + x * 0.01).clamp(0.0, 1.0);
            hsv.value = (hsv.value + y * 0.01).clamp(0.0, 1.0);
        }
        ColorArea::Hue => hsv.hue = (hsv.hue + x + y).clamp(0.0, 360.0),
    });
    picker.report(area);
}

fn code_key(
    mut event: On<FocusedInput<KeyboardInput>>,
    mut codes: Query<&mut EditableText>,
    mut picker: PickerWriter,
) {
    if event.input.state == ButtonState::Pressed
        && matches!(event.input.key_code, KeyCode::Enter | KeyCode::NumpadEnter)
    {
        // The swatch around the picker would close it on Enter.
        event.propagate(false);
        take_code(event.focused_entity, &codes.as_readonly(), &mut picker);
        if let Ok(mut code) = codes.get_mut(event.focused_entity) {
            code.queue_edit(bevy::text::TextEdit::SelectAll);
        }
    }
}

fn leave_code(event: On<FocusLost>, codes: Query<&EditableText>, mut picker: PickerWriter) {
    take_code(event.entity, &codes, &mut picker);
}

/// Take a typed colour code; text that is none is marked and changes nothing.
fn take_code(code: Entity, codes: &Query<&EditableText>, picker: &mut PickerWriter) {
    let (Ok(text), Ok(parent)) = (codes.get(code), picker.parents.get(code)) else {
        return;
    };
    let Ok(open) = picker.pickers.get(parent.parent()) else {
        return;
    };
    let text = text.value().to_string();
    if text == color_code(open.value) {
        return;
    }
    let Ok(color) = Srgba::hex(text.trim()) else {
        picker
            .commands
            .entity(code)
            .insert(ClassList::new("color-code invalid"));
        return;
    };
    picker.change(code, |hsv| *hsv = Color::from(color).into());
    picker.report(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colour_is_three_linear_numbers() {
        assert_eq!(stored_color(None), Ok(None));
        assert_eq!(stored_color(Some("0.25 0 1.5")), Ok(Some([0.25, 0.0, 1.5])));
        assert!(stored_color(Some("0.25 0")).is_err());
        assert!(stored_color(Some("-1 0 0")).is_err());
        assert!(stored_color(Some("red")).is_err());
    }

    #[test]
    fn a_colour_code_reads_back_as_itself() {
        for code in ["#000000", "#3a6ea5", "#ffffff", "#010203"] {
            let color = picked_color(Srgba::hex(code).unwrap());
            assert_eq!(color_code(Some(color)), code);
        }
    }
}
