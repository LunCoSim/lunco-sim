//! `<number>` and `<vector>`: exact number fields for Twin-authored surfaces.
//!
//! ```html
//! <number tag:ui_form="well" tag:ui_field="depth" tag:ui_label="Depth"
//!         tag:ui_unit="m" tag:ui_min="0" tag:ui_max="40" tag:ui_step="0.5"
//!         tag:ui_action="well.depth"/>
//! <vector tag:ui_form="part" tag:ui_field="position" tag:ui_unit="m"
//!         tag:ui_action="part.move"/>
//! ```
//!
//! Typed text is taken on Enter or when the field loses the keyboard. Up and
//! Down change it by one step, and dragging a label sideways changes it by a
//! step every few pixels. The form follows a drag; the action is emitted once,
//! at the end of the gesture, so one gesture is one command and one undo step.
//! An empty limit or step is the same as an omitted one, so a row template can
//! bind it. `value` is a float, or an array of floats for a vector. `tag:ui_whole="true"`
//! takes only whole numbers that `f64` holds exactly. Text that is no
//! number or is outside the limits is refused with a message under the field,
//! and changes neither the form nor anything else. Escape restores the field.
//!
//! The form holds the numbers as text, separated by spaces. `ui_axes` names the
//! two to four parts of a vector, `X Y Z` by default. Classes: `number` or
//! `vector`, `invalid` while refused, `number-label`, `number-input`,
//! `number-unit` and `number-error`.

use super::controls::*;
use super::*;
use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::tab_navigation::TabIndex;
use bevy::input_focus::{FocusLost, FocusedInput, InputFocus};
use bevy::picking::events::{PointerDrag, PointerDragEnd, PointerDragStart};
use bevy::text::TextReadWriteMode;
use bevy::ui::InteractionDisabled;

/// Pointer travel that changes a dragged value by one step, in logical pixels.
const DRAG_PX_PER_STEP: f32 = 4.0;
/// The largest whole number up to which `f64` holds every one.
const MAX_WHOLE: f64 = 9_007_199_254_740_991.0;

#[derive(Component, Default)]
pub(super) struct RuntimeUiHtmlNumber;
#[derive(Component, Default)]
pub(super) struct RuntimeUiHtmlVector;

/// What a field accepts.
#[derive(Clone, Debug, PartialEq)]
struct NumberSpec {
    /// The part names of a vector; empty for one number.
    axes: Vec<String>,
    unit: String,
    min: f64,
    max: f64,
    step: f64,
    /// Only whole numbers up to [`MAX_WHOLE`] are taken.
    whole: bool,
}

impl NumberSpec {
    fn from_tags(tags: &Tags, vector: bool) -> Result<Self, String> {
        let number = |name: &str, omitted: f64| match tags.tags().get(name) {
            None => Ok(omitted),
            Some(text) if text.is_empty() => Ok(omitted),
            Some(text) => {
                finite(text).ok_or_else(|| format!("tag:{name} `{text}` is not a number"))
            }
        };
        let axes: Vec<String> = match tags.tags().get("ui_axes") {
            _ if !vector => Vec::new(),
            Some(axes) => axes.split_whitespace().map(str::to_owned).collect(),
            None => ["X", "Y", "Z"].map(str::to_owned).to_vec(),
        };
        if vector && !(2..=4).contains(&axes.len()) {
            return Err(format!(
                "tag:ui_axes names {} parts; a vector has 2 to 4",
                axes.len()
            ));
        }
        let spec = Self {
            axes,
            unit: tags.tags().get("ui_unit").cloned().unwrap_or_default(),
            min: number("ui_min", f64::NEG_INFINITY)?,
            max: number("ui_max", f64::INFINITY)?,
            step: number("ui_step", 1.0)?,
            whole: tags.tags().get("ui_whole").map(String::as_str) == Some("true"),
        };
        if spec.max < spec.min {
            return Err(format!(
                "tag:ui_max {} is below tag:ui_min {}",
                spec.max, spec.min
            ));
        }
        if spec.step <= 0.0 {
            return Err(format!("tag:ui_step {} is not above zero", spec.step));
        }
        Ok(spec)
    }

    fn parts(&self) -> usize {
        self.axes.len().max(1)
    }

    /// The numbers of a stored form value; empty while the field is unset.
    fn stored(&self, stored: Option<&str>) -> Result<Vec<f64>, String> {
        let Some(text) = stored else {
            return Ok(Vec::new());
        };
        let values: Option<Vec<f64>> = text.split_whitespace().map(finite).collect();
        if self.whole && values.iter().flatten().any(|value| value.abs() > MAX_WHOLE) {
            return Err(format!(
                "its form value `{text}` is too large to edit exactly"
            ));
        }
        values
            .filter(|values| values.len() == self.parts())
            .ok_or_else(|| match self.parts() {
                1 => format!("its form value `{text}` is not a number"),
                parts => format!("its form value `{text}` is not {parts} numbers"),
            })
    }

    /// Read what the user typed in part `part`, or say why it is refused.
    fn typed(&self, part: usize, text: &str) -> Result<f64, String> {
        let of = self
            .axes
            .get(part)
            .map_or_else(String::new, |axis| format!("{axis}: "));
        let unit = |value: f64| {
            if self.unit.is_empty() {
                value.to_string()
            } else {
                format!("{value} {}", self.unit)
            }
        };
        let text = text.trim();
        let digits = match text.strip_suffix(self.unit.as_str()) {
            Some(digits) if !self.unit.is_empty() => digits.trim_end(),
            _ => text,
        };
        if digits.is_empty() {
            return Err(format!("{of}enter a number"));
        }
        let Some(value) = finite(digits) else {
            return Err(if self.unit.is_empty() {
                format!("{of}`{text}` is not a number")
            } else {
                format!("{of}`{text}` is not a number in {}", self.unit)
            });
        };
        if self.whole && (value.fract() != 0.0 || value.abs() > MAX_WHOLE) {
            return Err(format!("{of}`{text}` is not a whole number"));
        }
        if value < self.min {
            return Err(format!("{of}the least is {}", unit(self.min)));
        }
        if value > self.max {
            return Err(format!("{of}the most is {}", unit(self.max)));
        }
        Ok(value)
    }

    /// `value` moved by whole steps within the limits. The result keeps the
    /// decimals of the value and the step, without binary rounding noise.
    fn stepped(&self, value: f64, steps: f64) -> f64 {
        let decimals = |value: f64| {
            let text = value.to_string();
            text.split_once('.').map_or(0, |(_, digits)| digits.len())
        };
        let moved = value + steps * self.step;
        let places = decimals(value).max(decimals(self.step));
        let exact = format!("{moved:.places$}").parse().unwrap_or(moved);
        exact.clamp(self.min, self.max)
    }
}

fn finite(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

/// The form text of the numbers: the shortest that reads back as the same
/// `f64`s.
fn form_text(values: &[f64]) -> String {
    let texts: Vec<String> = values.iter().map(f64::to_string).collect();
    texts.join(" ")
}

/// The nodes and state a field shows.
#[derive(Component)]
struct NumberShown {
    inputs: Vec<Entity>,
    /// The message, while the text is refused.
    error: Option<Entity>,
    state: Result<(NumberSpec, Vec<f64>), String>,
}

/// Why the text in the field was refused.
#[derive(Component, Default, PartialEq)]
struct NumberError(Option<String>);

/// One editable part of a field.
#[derive(Component)]
struct NumberPart {
    field: Entity,
    index: usize,
}

/// The label or unit that drags one part, and the values the drag began with.
#[derive(Component)]
struct NumberGrip {
    field: Entity,
    index: usize,
    start: Option<Vec<f64>>,
}

pub(super) fn install(app: &mut App) {
    register_element::<RuntimeUiHtmlNumber>(app, "number");
    register_element::<RuntimeUiHtmlVector>(app, "vector");
    app.add_systems(
        Update,
        (sync_numbers, show_number_errors)
            .chain()
            .after(resolve_runtime_ui_html_input_attributes)
            .after(sync_runtime_ui_html_classes)
            .before(bevy_hui::HuiSystems::Style),
    );
}

#[allow(clippy::type_complexity)]
fn sync_numbers(
    mut commands: Commands,
    fields: Query<
        (
            Entity,
            Ref<Tags>,
            Option<&NumberShown>,
            Has<RuntimeUiHtmlVector>,
            Option<&UiId>,
        ),
        (
            Or<(With<RuntimeUiHtmlNumber>, With<RuntimeUiHtmlVector>)>,
            With<RuntimeUiHtmlInputAttributesCompiled>,
        ),
    >,
    mut texts: Query<&mut EditableText, With<NumberPart>>,
    forms: Res<RuntimeUiForms>,
    theme: Option<Res<lunco_theme::Theme>>,
    focus: Res<InputFocus>,
    mut faults: ControlFaults,
) {
    for (entity, tags, shown, vector, id) in &fields {
        let drawn = |shown: &&NumberShown| shown.inputs.iter().all(|i| texts.contains(*i));
        if !forms.is_changed() && !tags.is_changed() && shown.is_some_and(|shown| drawn(&shown)) {
            continue;
        }
        let state = match field_fault(&tags) {
            Some(fault) => Err(fault),
            None => NumberSpec::from_tags(&tags, vector).and_then(|spec| {
                let values = spec.stored(stored_value(&tags, &forms))?;
                Ok((spec, values))
            }),
        };
        let kept = shown.filter(|shown| !tags.is_changed() && drawn(shown));
        if kept.is_some_and(|shown| shown.state == state) {
            continue;
        }
        let element = if vector { "vector" } else { "number" };
        faults.set(
            entity,
            &tags,
            element,
            state.as_ref().err().map(String::as_str),
        );
        let same_spec = |shown: &&NumberShown| match (&shown.state, &state) {
            (Ok((before, _)), Ok((now, _))) => before == now,
            _ => false,
        };
        let shown_text = |index: usize| match &state {
            Ok((_, values)) => values.get(index).map(f64::to_string).unwrap_or_default(),
            Err(_) => String::new(),
        };
        if let Some(shown) = kept.filter(same_spec) {
            for (index, input) in shown.inputs.iter().enumerate() {
                // A live value does not replace text that is being typed.
                let before = shown.state.as_ref().ok();
                let before = before.and_then(|(_, values)| values.get(index));
                let before = before.map(f64::to_string).unwrap_or_default();
                if let Ok(mut text) = texts.get_mut(*input)
                    && (focus.get() != Some(*input) || text.value().to_string() == before)
                {
                    text.editor_mut().set_text(&shown_text(index));
                }
            }
            commands.entity(entity).insert((
                NumberError::default(),
                NumberShown {
                    inputs: shown.inputs.clone(),
                    error: shown.error,
                    state,
                },
            ));
            continue;
        }
        commands.entity(entity).despawn_related::<Children>();
        let name = id.map_or_else(
            || {
                let tag = |name| tags.tags().get(name).cloned().unwrap_or_default();
                format!("{}.{}", tag("ui_form"), tag("ui_field"))
            },
            |id| id.id().clone(),
        );
        let inputs = draw_number(
            &mut commands,
            entity,
            &tags,
            &name,
            state.as_ref().ok().map(|(spec, _)| spec),
            shown_text,
            theme.as_deref(),
        );
        commands.entity(entity).insert((
            NumberError::default(),
            NumberShown {
                inputs,
                error: None,
                state,
            },
        ));
    }
}

/// Draw the labels, inputs and unit of a field.
fn draw_number(
    commands: &mut Commands,
    field: Entity,
    tags: &Tags,
    name: &str,
    spec: Option<&NumberSpec>,
    text: impl Fn(usize) -> String,
    theme: Option<&lunco_theme::Theme>,
) -> Vec<Entity> {
    let theme = theme.cloned().unwrap_or_default();
    let tag = |name: &str| tags.tags().get(name).cloned().unwrap_or_default();
    let axes = spec.map(|spec| spec.axes.clone()).unwrap_or_default();
    let label = |commands: &mut Commands, text: String, class: &str, index: Option<usize>| {
        if text.is_empty() {
            return;
        }
        let mut label = commands.spawn((
            Node {
                flex_shrink: 0.0,
                margin: UiRect::right(px(6)),
                ..default()
            },
            Text::new(text),
            TextLayout::no_wrap(),
            ClassList::new(class),
            ChildOf(field),
        ));
        match index {
            Some(index) if spec.is_some() => {
                label
                    .insert((
                        Pickable::default(),
                        NumberGrip {
                            field,
                            index,
                            start: None,
                        },
                    ))
                    .observe(begin_number_drag)
                    .observe(drag_number)
                    .observe(end_number_drag);
            }
            _ => {
                label.insert(Pickable::IGNORE);
            }
        }
    };
    // A vector's own label names the whole, so only its axes are dragged.
    let whole = axes.is_empty().then_some(0);
    label(commands, tag("ui_label"), "number-label", whole);
    let accessible = tags
        .tags()
        .get("aria_label")
        .cloned()
        .unwrap_or_else(|| tag("ui_label"));
    let mut inputs = Vec::new();
    for index in 0..spec.map_or(1, NumberSpec::parts) {
        let axis = axes.get(index).cloned().unwrap_or_default();
        label(commands, axis.clone(), "number-label axis", Some(index));
        let (part, spoken) = if axis.is_empty() {
            ("value".to_owned(), accessible.clone())
        } else {
            (axis.to_lowercase(), format!("{accessible} {axis}"))
        };
        let mut editable = EditableText::new(text(index));
        editable.max_characters = Some(64);
        let mut input = commands.spawn((
            Node {
                width: px(72),
                min_height: px(22),
                margin: UiRect::right(px(6)),
                ..default()
            },
            bevy_ui_widgets::TextInput,
            bevy_ui_widgets::SelectAllOnFocus,
            editable,
            bevy::text::TextCursorStyle {
                color: bevy_color(theme.tokens.accent),
                ..default()
            },
            BackgroundColor(bevy_color(theme.tokens.surface_raised)),
            ClassList::new("number-input"),
            Pickable::default(),
            RuntimeUiPartName {
                id: format!("{name}.{part}"),
                label: spoken.trim().to_owned(),
            },
            NumberPart { field, index },
            ChildOf(field),
        ));
        let node = accesskit::Node::new(accesskit::Role::NumberInput);
        input.insert(control_focus(tags, node, spoken.trim()));
        if spec.is_some() {
            input.observe(number_key).observe(leave_number);
        } else {
            input
                .insert((InteractionDisabled, TextReadWriteMode::Static))
                .remove::<TabIndex>();
        }
        inputs.push(input.id());
    }
    label(commands, tag("ui_unit"), "number-unit", whole);
    // The error message takes its own line under the field.
    commands
        .entity(field)
        .entry::<Node>()
        .and_modify(|mut node| {
            node.flex_wrap = FlexWrap::Wrap;
            node.align_items = AlignItems::Center;
        });
    inputs
}

fn show_number_errors(
    mut commands: Commands,
    mut fields: Query<
        (
            Entity,
            &Tags,
            &mut NumberShown,
            &NumberError,
            Has<RuntimeUiHtmlVector>,
        ),
        Changed<NumberError>,
    >,
    theme: Option<Res<lunco_theme::Theme>>,
) {
    for (entity, tags, mut shown, error, vector) in &mut fields {
        if let Some(message) = shown.error.take() {
            commands.entity(message).try_despawn();
        }
        if let Some(text) = &error.0 {
            let theme = theme.as_deref().cloned().unwrap_or_default();
            let message = commands.spawn((
                Node {
                    width: percent(100),
                    ..default()
                },
                Text::new(text),
                TextColor(bevy_color(theme.tokens.error)),
                ClassList::new("number-error"),
                Pickable::IGNORE,
                ChildOf(entity),
            ));
            shown.error = Some(message.id());
        }
        let classes = match (vector, error.0.is_some() || shown.state.is_err()) {
            (false, false) => "number",
            (false, true) => "number invalid",
            (true, false) => "vector",
            (true, true) => "vector invalid",
        };
        commands
            .entity(entity)
            .insert(control_classes(tags, classes));
    }
}

/// Reads and writes the fields the observers act on.
#[derive(bevy::ecs::system::SystemParam)]
struct NumberFields<'w, 's> {
    fields: Query<'w, 's, (&'static NumberShown, &'static mut NumberError)>,
    texts: Query<'w, 's, &'static mut EditableText, With<NumberPart>>,
    writer: FieldWriter<'w, 's>,
}

impl NumberFields<'_, '_> {
    /// The field's limits, its stored values and the values typed in it, or
    /// why the typed ones are refused.
    #[allow(clippy::type_complexity)]
    fn read(&self, field: Entity) -> Option<(NumberSpec, Vec<f64>, Result<Vec<f64>, String>)> {
        let (shown, _) = self.fields.get(field).ok()?;
        let (spec, stored) = shown.state.as_ref().ok()?;
        let texts: Vec<String> = shown
            .inputs
            .iter()
            .filter_map(|input| self.texts.get(*input).ok())
            .map(|text| text.value().to_string())
            .collect();
        // A field that was never set may be left empty.
        let typed = if stored.is_empty() && texts.iter().all(|text| text.trim().is_empty()) {
            Ok(Vec::new())
        } else {
            texts
                .iter()
                .enumerate()
                .map(|(part, text)| spec.typed(part, text))
                .collect()
        };
        Some((spec.clone(), stored.clone(), typed))
    }

    fn write_texts(&mut self, field: Entity, values: &[f64]) {
        let Ok((shown, _)) = self.fields.get(field) else {
            return;
        };
        for (index, input) in shown.inputs.iter().enumerate() {
            let text = values.get(index).map(f64::to_string).unwrap_or_default();
            if let Ok(mut editable) = self.texts.get_mut(*input)
                && editable.value().to_string() != text
            {
                editable.editor_mut().set_text(&text);
            }
        }
    }

    fn set_error(&mut self, field: Entity, message: Option<String>) {
        if let Ok((_, mut error)) = self.fields.get_mut(field) {
            error.set_if_neq(NumberError(message));
        }
    }

    /// Store and report the typed values when they differ from the stored
    /// ones; refuse them all when one is unusable. True when they were taken.
    fn commit(&mut self, field: Entity) -> bool {
        let Some((_, stored, typed)) = self.read(field) else {
            return false;
        };
        match typed {
            Ok(values) => {
                self.set_error(field, None);
                self.write_texts(field, &values);
                if values != stored {
                    self.writer.store(field, &form_text(&values));
                    self.report(field, &values);
                }
                true
            }
            Err(message) => {
                self.set_error(field, Some(message));
                false
            }
        }
    }

    /// Select the text of an input, so that the next typed number replaces it.
    fn select(&mut self, input: Entity) {
        if let Ok(mut text) = self.texts.get_mut(input) {
            text.queue_edit(bevy::text::TextEdit::SelectAll);
        }
    }

    fn report(&mut self, field: Entity, values: &[f64]) {
        let value = match values {
            [one] => HookValue::Float(*one),
            many => HookValue::Array(many.iter().copied().map(HookValue::Float).collect()),
        };
        self.writer.report(field, "value", value);
    }
}

fn number_key(
    event: On<FocusedInput<KeyboardInput>>,
    parts: Query<&NumberPart>,
    mut fields: NumberFields,
) {
    let input = &event.input;
    let Ok(part) = parts.get(event.focused_entity) else {
        return;
    };
    if input.state != ButtonState::Pressed {
        return;
    }
    let steps = match input.key_code {
        KeyCode::ArrowUp => 1.0,
        KeyCode::ArrowDown => -1.0,
        KeyCode::Enter | KeyCode::NumpadEnter => {
            if fields.commit(part.field) {
                fields.select(event.focused_entity);
            }
            return;
        }
        KeyCode::Escape => {
            if let Some((_, stored, _)) = fields.read(part.field) {
                fields.write_texts(part.field, &stored);
                fields.set_error(part.field, None);
            }
            return;
        }
        _ => return,
    };
    let Some((spec, _, typed)) = fields.read(part.field) else {
        return;
    };
    if let Ok(mut values) = typed
        && let Some(value) = values.get_mut(part.index)
    {
        *value = spec.stepped(*value, steps);
        fields.write_texts(part.field, &values);
    }
    if fields.commit(part.field) {
        fields.select(event.focused_entity);
    }
}

/// A field that loses the keyboard takes what was typed.
fn leave_number(event: On<FocusLost>, parts: Query<&NumberPart>, mut fields: NumberFields) {
    if let Ok(part) = parts.get(event.entity) {
        fields.commit(part.field);
    }
}

fn begin_number_drag(
    mut event: On<PointerDragStart>,
    mut grips: Query<&mut NumberGrip>,
    fields: NumberFields,
) {
    if event.button != PointerButton::Primary {
        return;
    }
    let Ok(mut grip) = grips.get_mut(event.entity) else {
        return;
    };
    event.propagate(false);
    // Only a field with usable values can be dragged.
    grip.start = fields
        .read(grip.field)
        .and_then(|(_, _, typed)| typed.ok())
        .filter(|values| !values.is_empty());
}

fn drag_number(
    mut event: On<PointerDrag>,
    grips: Query<&NumberGrip>,
    mut fields: NumberFields,
    ui_scale: Res<UiScale>,
) {
    let Ok(grip) = grips.get(event.entity) else {
        return;
    };
    let Some(start) = &grip.start else {
        return;
    };
    event.propagate(false);
    let Some((spec, stored, _)) = fields.read(grip.field) else {
        return;
    };
    let steps = (event.distance.x / ui_scale.0 / DRAG_PX_PER_STEP).round();
    let mut values = start.clone();
    values[grip.index] = spec.stepped(start[grip.index], f64::from(steps));
    if values != stored {
        fields.write_texts(grip.field, &values);
        fields.writer.store(grip.field, &form_text(&values));
    }
}

fn end_number_drag(
    mut event: On<PointerDragEnd>,
    mut grips: Query<&mut NumberGrip>,
    mut fields: NumberFields,
) {
    let Ok(mut grip) = grips.get_mut(event.entity) else {
        return;
    };
    let Some(start) = grip.start.take() else {
        return;
    };
    event.propagate(false);
    match fields.read(grip.field) {
        Some((_, _, Ok(values))) if values != start => fields.report(grip.field, &values),
        _ => fields.writer.settle(grip.field),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn depth() -> NumberSpec {
        NumberSpec {
            axes: Vec::new(),
            unit: "m".to_owned(),
            min: 0.0,
            max: 40.0,
            step: 0.1,
            whole: false,
        }
    }

    #[test]
    fn a_typed_number_keeps_its_exact_value_and_may_carry_the_unit() {
        let exact = 0.123_456_789_012_345_67;
        assert_eq!(depth().typed(0, &exact.to_string()), Ok(exact));
        assert_eq!(depth().typed(0, " 2.5 m "), Ok(2.5));
        assert_eq!(depth().stored(Some(&form_text(&[exact]))), Ok(vec![exact]));
    }

    #[test]
    fn unusable_text_is_refused_with_the_reason() {
        let spec = depth();
        assert_eq!(spec.typed(0, "").unwrap_err(), "enter a number");
        assert_eq!(
            spec.typed(0, "2 ft").unwrap_err(),
            "`2 ft` is not a number in m"
        );
        assert_eq!(spec.typed(0, "-1").unwrap_err(), "the least is 0 m");
        assert_eq!(spec.typed(0, "41").unwrap_err(), "the most is 40 m");
        assert!(spec.typed(0, "NaN").is_err());
        let vector = NumberSpec {
            axes: vec!["X".to_owned(), "Y".to_owned()],
            ..depth()
        };
        assert_eq!(vector.typed(1, "").unwrap_err(), "Y: enter a number");
        assert!(vector.stored(Some("1 2 3")).is_err());
    }

    #[test]
    fn a_whole_number_takes_neither_fractions_nor_inexact_integers() {
        let spec = NumberSpec {
            unit: String::new(),
            max: f64::INFINITY,
            whole: true,
            ..depth()
        };
        assert_eq!(spec.typed(0, "9007199254740991"), Ok(MAX_WHOLE));
        assert_eq!(
            spec.typed(0, "7.5").unwrap_err(),
            "`7.5` is not a whole number"
        );
        assert!(spec.typed(0, "9007199254740993").is_err());
        assert!(spec.stored(Some("9007199254740993")).is_err());
    }

    #[test]
    fn steps_stay_exact_and_within_the_limits() {
        let spec = depth();
        assert_eq!(spec.stepped(0.1, 2.0), 0.3);
        assert_eq!(spec.stepped(2.25, 1.0), 2.35);
        assert_eq!(spec.stepped(39.95, 3.0), 40.0);
        assert_eq!(spec.stepped(0.05, -1.0), 0.0);
    }
}
