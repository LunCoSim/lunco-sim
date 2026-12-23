//! `<slider>`: a number form field for Twin-authored surfaces.
//!
//! ```html
//! <slider tag:ui_form="rover" tag:ui_field="speed" tag:ui_min="0" tag:ui_max="2"
//!         tag:ui_step="0.1" tag:ui_action="rover.speed" tag:aria_label="Speed"/>
//! ```
//!
//! The range defaults to 0 to 100 in steps of 1. Pressing the track, dragging,
//! or Left, Right, Home and End on the focused slider store the value in the
//! field. When `ui_action` is set, the end of the gesture emits that action with
//! the slider's tags, the form's fields and `value` as a float. Classes:
//! `slider`, `slider-track`, `slider-fill` and `slider-thumb`.

use super::controls::*;
use super::*;
use bevy::input_focus::{InputFocus, InputFocusVisible};
use bevy::picking::events::PointerRelease;
use bevy::ui::InteractionDisabled;
use bevy_ui_widgets::{
    Slider, SliderDragState, SliderOrientation, SliderPrecision, SliderRange, SliderStep,
    SliderThumb, SliderValue, TrackClick, ValueChange,
};

/// Most steps a slider may have. The widget counts steps in `f32`, which holds
/// every whole number up to this one exactly.
const MAX_STEPS: f64 = 1_000_000.0;

#[derive(Component, Default)]
pub(super) struct RuntimeUiHtmlSlider;

/// An authored range. The widget only ever sees whole step counts, so values
/// stay `f64` and every one is an exact decimal of the authored precision.
#[derive(Clone, Debug, PartialEq)]
struct Steps {
    min: f64,
    step: f64,
    count: u32,
    decimals: usize,
}

impl Steps {
    fn from_tags(tags: &Tags) -> Result<Self, String> {
        let number = |name: &str, omitted: f64| match tags.tags().get(name) {
            None => Ok(omitted),
            Some(text) => text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("tag:{name} `{text}` is not a number")),
        };
        Self::new(
            number("ui_min", 0.0)?,
            number("ui_max", 100.0)?,
            number("ui_step", 1.0)?,
        )
    }

    fn new(min: f64, max: f64, step: f64) -> Result<Self, String> {
        if max <= min {
            return Err(format!("tag:ui_max {max} is not above tag:ui_min {min}"));
        }
        if step <= 0.0 {
            return Err(format!("tag:ui_step {step} is not above zero"));
        }
        // The tolerance keeps the last step of ranges such as 0 to 0.3 by 0.1.
        let count = ((max - min) / step + 1e-9).floor();
        if !(1.0..=MAX_STEPS).contains(&count) {
            return Err(format!(
                "its range holds {count} steps; it needs 1 to {MAX_STEPS}"
            ));
        }
        let decimals = |value: f64| {
            let text = value.to_string();
            text.split_once('.').map_or(0, |(_, digits)| digits.len())
        };
        Ok(Self {
            min,
            step,
            count: count as u32,
            decimals: decimals(min).max(decimals(step)),
        })
    }

    /// The value at `index` as the form stores it.
    fn text(&self, index: u32) -> String {
        let value = self.min + f64::from(index.min(self.count)) * self.step;
        format!("{value:.*}", self.decimals)
    }

    /// The value at `index`, equal to the number its text reads as.
    fn value(&self, index: u32) -> f64 {
        self.text(index).parse().unwrap_or(self.min)
    }

    /// The step nearest to a stored value; an unset field is at the start.
    fn index(&self, stored: Option<&str>) -> Result<u32, String> {
        let Some(text) = stored else {
            return Ok(0);
        };
        let value = text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("its form value `{text}` is not a number"))?;
        let index = ((value - self.min) / self.step).round();
        Ok(index.clamp(0.0, f64::from(self.count)) as u32)
    }

    /// Convert the widget's `f32` step count back to a step.
    fn index_from_widget(&self, value: f32) -> u32 {
        value.round().clamp(0.0, self.count as f32) as u32
    }
}

/// The nodes and state a slider shows.
#[derive(Component)]
struct SliderShown {
    fill: Entity,
    thumb: Entity,
    state: Result<(Steps, u32), String>,
}

/// A value stored by a gesture that has not ended, so not yet reported.
#[derive(Component)]
struct SliderPending(f64);

pub(super) fn install(app: &mut App) {
    register_element::<RuntimeUiHtmlSlider>(app, "slider");
    app.add_systems(
        Update,
        sync_sliders
            .after(resolve_runtime_ui_html_input_attributes)
            .after(sync_runtime_ui_html_classes)
            .before(bevy_hui::HuiSystems::Style),
    );
}

fn slider_state(tags: &Tags, forms: &RuntimeUiForms) -> Result<(Steps, u32), String> {
    if let Some(fault) = field_fault(tags) {
        return Err(fault);
    }
    let steps = Steps::from_tags(tags)?;
    let index = steps.index(stored_value(tags, forms))?;
    Ok((steps, index))
}

fn sync_sliders(
    mut commands: Commands,
    sliders: Query<
        (Entity, Ref<Tags>, Option<&SliderShown>),
        (
            With<RuntimeUiHtmlSlider>,
            With<RuntimeUiHtmlInputAttributesCompiled>,
        ),
    >,
    drawn: Query<(), With<SliderThumb>>,
    forms: Res<RuntimeUiForms>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut faults: ControlFaults,
) {
    for (entity, tags, shown) in &sliders {
        let kept = shown.filter(|shown| drawn.contains(shown.thumb));
        if !forms.is_changed() && !tags.is_changed() && kept.is_some() {
            continue;
        }
        let state = slider_state(&tags, &forms);
        if !tags.is_changed() && kept.is_some_and(|shown| shown.state == state) {
            continue;
        }
        let (fill, thumb) = match kept {
            Some(shown) => (shown.fill, shown.thumb),
            None => draw_slider(&mut commands, entity, theme.as_deref()),
        };
        let (count, index, value) = match &state {
            Ok((steps, index)) => (steps.count, *index, Some((steps, *index))),
            Err(_) => (1, 0, None),
        };
        // The thumb travels the track less its own width: the widget maps the
        // pointer the same way.
        let along = (f64::from(index) / f64::from(count) * 100.0) as f32;
        commands
            .entity(fill)
            .entry::<Node>()
            .and_modify(move |mut node| node.width = percent(along));
        commands
            .entity(thumb)
            .insert(UiTransform::from_translation(Val2::new(
                percent(-along),
                px(0),
            )))
            .entry::<Node>()
            .and_modify(move |mut node| node.left = percent(along));

        let fault = state.as_ref().err().cloned();
        faults.set(entity, &tags, "slider", fault.as_deref());
        let label = tags.tags().get("aria_label").cloned().unwrap_or_default();
        let mut node = accesskit::Node::new(accesskit::Role::Slider);
        if let Some((steps, index)) = value {
            node.set_min_numeric_value(steps.min);
            node.set_max_numeric_value(steps.value(steps.count));
            node.set_numeric_value_step(steps.step);
            node.set_numeric_value(steps.value(index));
        }
        let mut control = commands.entity(entity);
        if shown.is_none() {
            control
                .insert((
                    Slider {
                        track_click: TrackClick::Snap,
                        orientation: SliderOrientation::Horizontal,
                    },
                    SliderStep(1.0),
                    SliderPrecision(0),
                    Pickable::default(),
                ))
                .observe(store_slider)
                .observe(report_released_slider);
        }
        if fault.is_some() {
            control.insert(InteractionDisabled);
        } else {
            control.remove::<InteractionDisabled>();
        }
        control
            // Step counts up to MAX_STEPS are exact in the widget's f32.
            .insert((
                SliderRange::new(0.0, count as f32),
                SliderValue(index as f32),
            ))
            .insert((
                control_classes(&tags, "slider"),
                control_focus(&tags, node, &label),
                RuntimeUiControl {
                    kind: ControlKind::Slider,
                    label,
                    text: value.map_or_else(String::new, |(steps, index)| steps.text(index)),
                },
                SliderShown { fill, thumb, state },
            ));
    }
}

/// Draw the track with its fill, and the thumb. Returns the fill and thumb.
fn draw_slider(
    commands: &mut Commands,
    slider: Entity,
    theme: Option<&lunco_theme::Theme>,
) -> (Entity, Entity) {
    let theme = theme.cloned().unwrap_or_default();
    let track = commands
        .spawn((
            Node {
                width: percent(100),
                height: px(4),
                align_self: AlignSelf::Center,
                ..default()
            },
            BackgroundColor(bevy_color(theme.tokens.surface_raised_border)),
            ClassList::new("slider-track"),
            Pickable::IGNORE,
            ChildOf(slider),
        ))
        .id();
    let fill = commands
        .spawn((
            Node {
                height: percent(100),
                ..default()
            },
            BackgroundColor(bevy_color(theme.tokens.accent)),
            ClassList::new("slider-fill"),
            Pickable::IGNORE,
            ChildOf(track),
        ))
        .id();
    let thumb = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                align_self: AlignSelf::Center,
                width: px(14),
                height: px(14),
                border_radius: BorderRadius::MAX,
                ..default()
            },
            BackgroundColor(bevy_color(theme.tokens.accent)),
            ClassList::new("slider-thumb"),
            SliderThumb,
            // A press on the thumb is a press on the slider under it.
            Pickable::IGNORE,
            ChildOf(slider),
        ))
        .id();
    (fill, thumb)
}

fn store_slider(
    change: On<ValueChange<f32>>,
    mut commands: Commands,
    sliders: Query<&SliderShown>,
    mut writer: FieldWriter,
    mut focus: ResMut<InputFocus>,
    visible: Res<InputFocusVisible>,
) {
    let slider = change.source;
    let Ok(SliderShown {
        state: Ok((steps, _)),
        ..
    }) = sliders.get(slider)
    else {
        return;
    };
    let index = steps.index_from_widget(change.value);
    if writer.store(slider, &steps.text(index)) {
        // A drag that starts before the next Update continues from here.
        commands.entity(slider).insert(SliderValue(index as f32));
    }
    let value = steps.value(index);
    if change.is_final {
        commands.entity(slider).remove::<SliderPending>();
        writer.report(slider, "value", HookValue::Float(value));
        release_pointer_focus(&mut focus, &visible);
    } else {
        commands.entity(slider).insert(SliderPending(value));
    }
}

/// A press on the track without a drag ends when the pointer is released. A
/// drag ends with the widget's own final change.
fn report_released_slider(
    release: On<PointerRelease>,
    mut commands: Commands,
    sliders: Query<(&SliderPending, &SliderDragState)>,
    mut writer: FieldWriter,
    mut focus: ResMut<InputFocus>,
    visible: Res<InputFocusVisible>,
) {
    let Ok((pending, drag)) = sliders.get(release.entity) else {
        return;
    };
    if drag.dragging {
        return;
    }
    commands.entity(release.entity).remove::<SliderPending>();
    writer.report(release.entity, "value", HookValue::Float(pending.0));
    release_pointer_focus(&mut focus, &visible);
}

#[cfg(test)]
mod tests {
    use super::Steps;

    #[test]
    fn slider_values_are_exact_decimals_of_the_authored_step() {
        let steps = Steps::new(0.0, 0.3, 0.1).unwrap();
        assert_eq!(steps.count, 3);
        assert_eq!(steps.text(3), "0.3");
        assert_eq!(steps.value(3), 0.3);
        assert_eq!(steps.index(Some("0.2")), Ok(2));

        let offset = Steps::new(-1.5, 1.5, 0.25).unwrap();
        assert_eq!(offset.text(0), "-1.50");
        assert_eq!(offset.index(Some("9")), Ok(offset.count));
        assert_eq!(offset.index(None), Ok(0));
    }

    #[test]
    fn unusable_slider_ranges_and_values_are_refused() {
        assert!(Steps::new(5.0, 5.0, 1.0).is_err());
        assert!(Steps::new(0.0, 5.0, 0.0).is_err());
        assert!(Steps::new(0.0, 1.0, 1e-9).is_err());
        assert!(Steps::new(0.0, 1.0, 2.0).is_err());
        let steps = Steps::new(0.0, 5.0, 1.0).unwrap();
        assert!(steps.index(Some("fast")).is_err());
    }
}
