//! Panels that are one list of values, each with the edit it makes.
//!
//! A panel's owner describes its subject with one call per value, such as
//! [`Rows::number`], and passes the edit as a closure. The kind of the row chooses
//! its template from `assets/ui/property_*.html`, so a new property needs no new
//! markup and no new command. [`publish_property_panel`] shows the rows; the
//! `runtime_ui` action policy brings an answer back by the row's key with
//! [`EditPropertyRow`].

use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, SceneResource, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_workbench_core::PanelCtx;

use crate::RuntimeUiForms;

/// What one panel shows, and which of its sections the user opened or closed.
#[derive(Default)]
struct PropertyPanel {
    open: HashMap<String, bool>,
    edits: HashMap<String, EditableRow>,
}

/// The property panels by panel id.
#[derive(Resource, Default)]
struct PropertyPanels(HashMap<&'static str, PropertyPanel>);

impl SceneResource for PropertyPanels {}

/// Show the rows `describe` adds in `panel`, which is also the exposure namespace
/// and the form id. Call it while the panel is visible. `subject` names what the
/// rows belong to and has no `/`.
pub fn publish_property_panel(
    world: &mut World,
    panel: &'static str,
    subject: String,
    describe: impl FnOnce(&mut Rows, &mut PanelCtx),
) {
    let mut state = world
        .resource_mut::<PropertyPanels>()
        .0
        .remove(panel)
        .unwrap_or_default();
    let mut rows = Rows::new(panel, subject, &state.open);
    let mut ctx = PanelCtx::new(world);
    describe(&mut rows, &mut ctx);
    let intents = ctx.take_intents();
    let Rows {
        rows,
        choices,
        fields,
        edits,
        ..
    } = rows;
    state.edits = edits;
    world
        .resource_mut::<PropertyPanels>()
        .0
        .insert(panel, state);
    intents.apply(world);

    world.resource_scope(|world, mut exposures: Mut<EngineExposures>| {
        exposures.retain_across_scenes(panel);
        let mut surface = exposures.writer(panel);
        surface.property("rows", ExposureValue::Array(rows));
        surface.property("choices", ExposureValue::Array(choices));
        surface.visible(true);
        let mut forms = world.resource_mut::<RuntimeUiForms>();
        let shown: HashSet<&str> = fields.iter().map(|(key, _)| key.as_str()).collect();
        forms.retain_application_fields(panel, |field| shown.contains(field));
        forms.follow_application(
            panel,
            fields
                .iter()
                .map(|(key, value)| (key.as_str(), value.clone())),
        );
    });
}

/// Change one row of a property panel, such as the Inspector, or press it. The
/// row's owner turns the value into its own command, such as a USD edit. A row that
/// is not shown, or a value the row cannot hold, is refused.
#[Command(default, window)]
pub struct EditPropertyRow {
    /// Id of the panel, such as `sandbox_inspector`.
    pub panel: String,
    /// Key of the row, as published in the panel's `rows`.
    pub row: String,
    /// The new value as text; empty for a button.
    pub value: String,
}

#[on_command(EditPropertyRow)]
fn on_edit_property_row(
    trigger: On<EditPropertyRow>,
    panels: Res<PropertyPanels>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let key = trigger.row.clone();
    let (panel, shown) = panels
        .0
        .get_key_value(trigger.panel.as_str())
        .ok_or_else(|| format!("`{}` is not a property panel in use", trigger.panel))?;
    let value = shown
        .edits
        .get(&key)
        .ok_or_else(|| format!("`{panel}` shows no editable row `{key}`"))?
        .read(&trigger.value)?;
    let panel = *panel;
    commands.queue(move |world: &mut World| {
        let edits = |world: &mut World, change: &mut dyn FnMut(&mut PropertyPanel)| {
            if let Some(state) = world.resource_mut::<PropertyPanels>().0.get_mut(panel) {
                change(state);
            }
        };
        let mut taken = None;
        edits(world, &mut |state| taken = state.edits.remove(&key));
        let Some(row) = taken else {
            return;
        };
        let mut ctx = PanelCtx::new(world);
        (row.edit)(&mut ctx, &value);
        ctx.take_intents().apply(world);
        let mut row = Some(row);
        edits(world, &mut |state| {
            if let Some(row) = row.take() {
                state.edits.insert(key.clone(), row);
            }
        });
    });
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_edit_property_row);

pub(crate) fn install(app: &mut App) {
    use lunco_core::AppSceneExt;
    register_all_commands(app);
    app.init_scene_resource::<PropertyPanels>();
}

/// What the user set a row to.
#[derive(Clone, Debug, PartialEq)]
enum RowValue {
    Number(f64),
    Numbers(Vec<f64>),
    Flag(bool),
    Text(String),
    Pressed,
}

/// What a row accepts.
enum Accepts {
    Number(Limits),
    Numbers(usize),
    Flag,
    /// One of these keys.
    Key(Vec<String>),
    Text,
    /// Text for which the check finds no problem.
    Checked(Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>),
    Press,
}

/// The limits, step and unit of a number.
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    min: Option<f64>,
    max: Option<f64>,
    step: f64,
    unit: String,
    whole: bool,
    slider: bool,
}

impl Limits {
    /// A number without limits.
    pub fn free(step: f64) -> Self {
        Self {
            min: None,
            max: None,
            step,
            unit: String::new(),
            whole: false,
            slider: false,
        }
    }

    /// A number between two limits, with a slider beside it.
    pub fn range(min: f64, max: f64) -> Self {
        Self {
            slider: max > min,
            ..Self::free(step_for(max - min)).within(Some(min), Some(max))
        }
    }

    pub fn within(mut self, min: Option<f64>, max: Option<f64>) -> Self {
        (self.min, self.max) = (min, max);
        self
    }

    pub fn unit(mut self, unit: &str) -> Self {
        self.unit = unit.to_owned();
        self
    }

    pub fn whole(mut self) -> Self {
        self.whole = true;
        self.step = self.step.max(1.0).round();
        self
    }

    fn check(&self, value: f64) -> Result<(), String> {
        if self.whole && value.fract() != 0.0 {
            return Err(format!("{value} is not a whole number"));
        }
        if self.min.is_some_and(|min| value < min) || self.max.is_some_and(|max| value > max) {
            let end = |limit: Option<f64>| limit.map_or("no limit".to_owned(), |v| v.to_string());
            return Err(format!(
                "{value} is outside {} to {}",
                end(self.min),
                end(self.max)
            ));
        }
        Ok(())
    }
}

/// A power of ten that divides a range into 100 to 1000 steps.
fn step_for(range: f64) -> f64 {
    if range.is_finite() && range > 0.0 {
        10f64.powi((range / 100.0).log10().floor() as i32)
    } else {
        0.01
    }
}

/// A number type that a row can hold.
pub trait RowNumber: Copy + Send + Sync + 'static {
    /// The least and greatest value, for a type of whole numbers.
    const WHOLE: Option<(f64, f64)>;
    /// The value as the user reads it.
    fn shown(self) -> f64;
    /// The value for an entry within the row's limits.
    fn entered(value: f64) -> Self;
}

impl RowNumber for f64 {
    const WHOLE: Option<(f64, f64)> = None;
    fn shown(self) -> f64 {
        self
    }
    fn entered(value: f64) -> Self {
        value
    }
}

/// For the settings a render API takes as `f32`.
impl RowNumber for f32 {
    const WHOLE: Option<(f64, f64)> = None;
    /// The shortest decimal that means this number: 0.1, not 0.10000000149.
    fn shown(self) -> f64 {
        self.to_string().parse().unwrap_or(f64::from(self))
    }
    fn entered(value: f64) -> Self {
        value as f32
    }
}

macro_rules! whole_row_number {
    ($($number:ty)*) => {$(
        impl RowNumber for $number {
            const WHOLE: Option<(f64, f64)> = Some((<$number>::MIN as f64, <$number>::MAX as f64));
            fn shown(self) -> f64 {
                self as f64
            }
            fn entered(value: f64) -> Self {
                value as $number
            }
        }
    )*};
}
whole_row_number!(u8 u16 u32 u64 usize);

/// An edit of one field of the resource `R`, as the rows take it.
pub fn change<R, V>(
    apply: impl Fn(&mut R, V) + Send + Sync + 'static,
) -> impl Fn(&mut PanelCtx, V) + Send + Sync + 'static
where
    R: Resource<Mutability = bevy::ecs::component::Mutable> + Clone,
{
    move |ctx, value| {
        if let Some(mut resource) = ctx.resource::<R>().cloned() {
            apply(&mut resource, value);
            ctx.set_resource(resource);
        }
    }
}

type Edit = Box<dyn Fn(&mut PanelCtx, &RowValue) + Send + Sync>;

/// A row the user can change.
struct EditableRow {
    accepts: Accepts,
    edit: Edit,
}

impl EditableRow {
    /// Read the text of an edit, or say why the row does not take it.
    fn read(&self, text: &str) -> Result<RowValue, String> {
        let number = |text: &str| {
            text.parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("`{text}` must be a finite number"))
        };
        match &self.accepts {
            Accepts::Number(limits) => {
                let value = number(text)?;
                limits.check(value)?;
                Ok(RowValue::Number(value))
            }
            Accepts::Numbers(parts) => {
                let values: Vec<f64> = text
                    .split_whitespace()
                    .map(number)
                    .collect::<Result<_, _>>()?;
                if values.len() != *parts {
                    return Err(format!("expected {parts} numbers, got {}", values.len()));
                }
                Ok(RowValue::Numbers(values))
            }
            Accepts::Flag => text
                .parse()
                .map(RowValue::Flag)
                .map_err(|_| format!("`{text}` must be true or false")),
            Accepts::Key(keys) => keys
                .iter()
                .any(|key| key == text)
                .then(|| RowValue::Text(text.to_owned()))
                .ok_or_else(|| format!("`{text}` is not one of the choices")),
            Accepts::Text => Ok(RowValue::Text(text.to_owned())),
            Accepts::Checked(check) => {
                check(text)?;
                Ok(RowValue::Text(text.to_owned()))
            }
            Accepts::Press => Ok(RowValue::Pressed),
        }
    }
}

/// The rows of one publication. Every key starts with the subject, so an edit
/// that arrives after the selection changed finds no row and is refused.
pub struct Rows<'a> {
    panel: &'static str,
    subject: String,
    section: String,
    hint: String,
    section_start: usize,
    open: &'a HashMap<String, bool>,
    rows: Vec<ExposureValue>,
    choices: Vec<ExposureValue>,
    fields: Vec<(String, String)>,
    edits: HashMap<String, EditableRow>,
}

impl<'a> Rows<'a> {
    fn new(panel: &'static str, subject: String, open: &'a HashMap<String, bool>) -> Self {
        Self {
            panel,
            subject,
            section: String::new(),
            hint: String::new(),
            section_start: 0,
            open,
            rows: Vec::new(),
            choices: Vec::new(),
            fields: Vec::new(),
            edits: HashMap::default(),
        }
    }

    fn row(&mut self, kind: &str, name: &str, label: &str, more: &[(&str, &str)]) -> String {
        let key = format!("{}/{}/{name}", self.subject, self.section);
        let mut fields = vec![
            ("key".to_owned(), ExposureValue::from(key.clone())),
            ("panel".to_owned(), self.panel.into()),
            ("hint".to_owned(), std::mem::take(&mut self.hint).into()),
            ("kind".to_owned(), kind.into()),
            ("label".to_owned(), label.into()),
        ];
        for (name, value) in more {
            fields.push(((*name).to_owned(), (*value).into()));
        }
        self.rows.push(ExposureValue::Map(fields));
        key
    }

    fn field(&mut self, key: String, value: String, accepts: Accepts, edit: Edit) {
        self.fields.push((key.clone(), value));
        self.edits.insert(key, EditableRow { accepts, edit });
    }

    /// Start a section. False when the user closed it: its rows are then not
    /// wanted.
    pub fn section(&mut self, id: &str, title: &str, open: bool) -> bool {
        self.titled("group", id, title, open, &[])
    }

    fn titled(
        &mut self,
        kind: &str,
        id: &str,
        title: &str,
        open: bool,
        more: &[(&str, &str)],
    ) -> bool {
        self.section = id.to_owned();
        self.section_start = self.rows.len();
        let open = self.open.get(id).copied().unwrap_or(open);
        let sign = if open { "–" } else { "+" };
        let more = [&[("sign", sign)], more].concat();
        let key = self.row(kind, "", title, &more);
        let (panel, id) = (self.panel, id.to_owned());
        let toggle: Edit = Box::new(move |ctx, _| {
            ctx.resource_scope::<PropertyPanels, _>(|_, panels| {
                panels
                    .0
                    .entry(panel)
                    .or_default()
                    .open
                    .insert(id.clone(), !open);
            });
        });
        self.edits.insert(
            key,
            EditableRow {
                accepts: Accepts::Press,
                edit: toggle,
            },
        );
        open
    }

    /// Start a section for one thing of a list, such as a run, with a checkbox in
    /// its title and a mark in a CSS colour. False while the section is closed, as
    /// it is at first.
    pub fn item(
        &mut self,
        id: &str,
        title: &str,
        mark: &str,
        (shown_label, shown): (&str, bool),
        show: impl Fn(&mut PanelCtx, bool) + Send + Sync + 'static,
    ) -> bool {
        let shown_key = format!("{}/{id}/shown", self.subject);
        let open = self.titled(
            "item",
            id,
            title,
            false,
            &[
                ("mark", mark),
                ("shown_key", &shown_key),
                ("shown_label", shown_label),
            ],
        );
        self.flag_field(shown_key, shown, show);
        open
    }

    /// Explain the row that is added next.
    pub fn hint(&mut self, text: &str) -> &mut Self {
        self.hint = text.trim().to_owned();
        self
    }

    /// Text the user types to narrow the rows down. Returns it as typed so far;
    /// [`Rows::clear_search`] empties it.
    pub fn search(&mut self, ctx: &PanelCtx, name: &str, label: &str) -> String {
        let key = self.row("search", name, label, &[]);
        let typed = ctx
            .resource::<RuntimeUiForms>()
            .and_then(|forms| forms.application_value(self.panel, &key))
            .unwrap_or_default()
            .to_owned();
        self.fields.push((key, typed.clone()));
        typed
    }

    /// A button that empties the search `name` of the same section.
    pub fn clear_search(&mut self, name: &str, label: &str) {
        let panel = self.panel;
        let key = format!("{}/{}/{name}", self.subject, self.section);
        self.action(&format!("clear-{name}"), label, move |ctx| {
            ctx.resource_scope::<RuntimeUiForms, _>(|_, forms| {
                forms.publish_application(panel, [(key.as_str(), String::new())]);
            });
        });
    }

    /// Plain text. Rows without an edit are told apart by their position in
    /// the section.
    pub fn note(&mut self, text: impl AsRef<str>) {
        let name = format!("note-{}", self.rows.len() - self.section_start);
        self.row("note", &name, text.as_ref(), &[]);
    }

    pub fn heading(&mut self, text: impl AsRef<str>) {
        let name = format!("heading-{}", self.rows.len() - self.section_start);
        self.row("heading", &name, text.as_ref(), &[]);
    }

    pub fn problem(&mut self, text: impl AsRef<str>) {
        let name = format!("problem-{}", self.rows.len() - self.section_start);
        self.row("problem", &name, text.as_ref(), &[]);
    }

    /// A value the user cannot change here.
    pub fn value(&mut self, name: &str, label: &str, value: impl AsRef<str>) {
        self.row("value", name, label, &[("value", value.as_ref())]);
    }

    /// A row for a number; a whole number type takes whole numbers it can hold.
    pub fn number<N: RowNumber>(
        &mut self,
        name: &str,
        label: &str,
        value: N,
        limits: Limits,
        edit: impl Fn(&mut PanelCtx, N) + Send + Sync + 'static,
    ) {
        let limits = match N::WHOLE {
            Some((min, max)) => {
                let (from, to) = (limits.min.unwrap_or(min), limits.max.unwrap_or(max));
                limits.whole().within(Some(from), Some(to))
            }
            None => limits,
        };
        let text = |limit: Option<f64>| limit.map(|value| value.to_string()).unwrap_or_default();
        let key = self.row(
            if limits.slider { "slider" } else { "number" },
            name,
            label,
            &[
                ("min", &text(limits.min)),
                ("max", &text(limits.max)),
                ("step", &limits.step.to_string()),
                ("unit", &limits.unit),
                ("whole", if limits.whole { "true" } else { "false" }),
            ],
        );
        self.field(
            key,
            (value.shown() + 0.0).to_string(),
            Accepts::Number(limits),
            Box::new(move |ctx, value| {
                if let RowValue::Number(value) = value {
                    edit(ctx, N::entered(*value));
                }
            }),
        );
    }

    /// Two to four numbers; `axes` names them.
    pub fn vector(
        &mut self,
        name: &str,
        label: &str,
        values: &[f64],
        axes: &str,
        limits: Limits,
        edit: impl Fn(&mut PanelCtx, &[f64]) + Send + Sync + 'static,
    ) {
        let key = self.row(
            "vector",
            name,
            label,
            &[
                ("axes", axes),
                ("step", &limits.step.to_string()),
                ("unit", &limits.unit),
            ],
        );
        self.numbers(key, values, edit);
    }

    /// Linear red, green and blue.
    pub fn color(
        &mut self,
        name: &str,
        label: &str,
        values: &[f64; 3],
        edit: impl Fn(&mut PanelCtx, &[f64]) + Send + Sync + 'static,
    ) {
        let key = self.row("color", name, label, &[]);
        self.numbers(key, values, edit);
    }

    fn numbers(
        &mut self,
        key: String,
        values: &[f64],
        edit: impl Fn(&mut PanelCtx, &[f64]) + Send + Sync + 'static,
    ) {
        let text: Vec<String> = values
            .iter()
            .map(|value| (value + 0.0).to_string())
            .collect();
        self.field(
            key,
            text.join(" "),
            Accepts::Numbers(values.len()),
            Box::new(move |ctx, value| {
                if let RowValue::Numbers(values) = value {
                    edit(ctx, values);
                }
            }),
        );
    }

    pub fn flag(
        &mut self,
        name: &str,
        label: &str,
        value: bool,
        edit: impl Fn(&mut PanelCtx, bool) + Send + Sync + 'static,
    ) {
        let key = self.row("flag", name, label, &[]);
        self.flag_field(key, value, edit);
    }

    fn flag_field(
        &mut self,
        key: String,
        value: bool,
        edit: impl Fn(&mut PanelCtx, bool) + Send + Sync + 'static,
    ) {
        self.field(
            key,
            value.to_string(),
            Accepts::Flag,
            Box::new(move |ctx, value| {
                if let RowValue::Flag(value) = value {
                    edit(ctx, *value);
                }
            }),
        );
    }

    /// One of `options`, given as key and label.
    pub fn choice(
        &mut self,
        name: &str,
        label: &str,
        chosen: &str,
        options: impl IntoIterator<Item = (String, String)>,
        edit: impl Fn(&mut PanelCtx, &str) + Send + Sync + 'static,
    ) {
        let key = self.row("choice", name, label, &[]);
        let mut keys = Vec::new();
        for (option, label) in options {
            self.choices.push(ExposureValue::Map(vec![
                ("list".to_owned(), key.clone().into()),
                ("key".to_owned(), option.clone().into()),
                ("label".to_owned(), label.into()),
            ]));
            keys.push(option);
        }
        self.field(
            key,
            chosen.to_owned(),
            Accepts::Key(keys),
            Box::new(move |ctx, value| {
                if let RowValue::Text(value) = value {
                    edit(ctx, value);
                }
            }),
        );
    }

    /// One of `options`, given as value and label. The label is also the key.
    pub fn pick<T: PartialEq + Clone + Send + Sync + 'static>(
        &mut self,
        name: &str,
        label: &str,
        chosen: &T,
        options: impl IntoIterator<Item = (T, String)>,
        edit: impl Fn(&mut PanelCtx, T) + Send + Sync + 'static,
    ) {
        let options: Vec<_> = options.into_iter().collect();
        let shown = options.iter().find(|(value, _)| value == chosen);
        let shown = shown.map_or("", |(_, label)| label).to_owned();
        let keys: Vec<_> = options
            .iter()
            .map(|(_, label)| (label.clone(), label.clone()))
            .collect();
        self.choice(name, label, &shown, keys, move |ctx, key| {
            if let Some((value, _)) = options.iter().find(|(_, label)| label == key) {
                edit(ctx, value.clone());
            }
        });
    }

    pub fn text(
        &mut self,
        name: &str,
        label: &str,
        value: &str,
        edit: impl Fn(&mut PanelCtx, &str) + Send + Sync + 'static,
    ) {
        let key = self.row("text", name, label, &[]);
        self.field(
            key,
            value.to_owned(),
            Accepts::Text,
            Box::new(move |ctx, value| {
                if let RowValue::Text(value) = value {
                    edit(ctx, value);
                }
            }),
        );
    }

    /// Text that is refused with the reason `check` gives.
    pub fn checked_text(
        &mut self,
        name: &str,
        label: &str,
        value: &str,
        check: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
        edit: impl Fn(&mut PanelCtx, &str) + Send + Sync + 'static,
    ) {
        self.text(name, label, value, edit);
        let key = format!("{}/{}/{name}", self.subject, self.section);
        if let Some(row) = self.edits.get_mut(&key) {
            row.accepts = Accepts::Checked(Box::new(check));
        }
    }

    pub fn action(
        &mut self,
        name: &str,
        label: &str,
        edit: impl Fn(&mut PanelCtx) + Send + Sync + 'static,
    ) {
        let key = self.row("action", name, label, &[]);
        self.press(key, edit);
    }

    /// A value with a button beside it, such as the state of a download.
    pub fn task(
        &mut self,
        name: &str,
        label: &str,
        value: &str,
        button: &str,
        edit: impl Fn(&mut PanelCtx) + Send + Sync + 'static,
    ) {
        let more = [("value", value), ("button", button)];
        let key = self.row("task", name, label, &more);
        self.press(key, edit);
    }

    fn press(&mut self, key: String, edit: impl Fn(&mut PanelCtx) + Send + Sync + 'static) {
        self.edits.insert(
            key,
            EditableRow {
                accepts: Accepts::Press,
                edit: Box::new(move |ctx, _| edit(ctx)),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(accepts: Accepts, text: &str) -> Result<RowValue, String> {
        EditableRow {
            accepts,
            edit: Box::new(|_, _| {}),
        }
        .read(text)
    }

    #[test]
    fn a_number_keeps_every_digit_and_its_limits() {
        let limits = Limits::range(0.0, 1.0);
        assert_eq!(limits.step, 0.01);
        let row = |text| read(Accepts::Number(limits.clone()), text);
        assert_eq!(
            row("0.1234567890123456"),
            Ok(RowValue::Number(0.1234567890123456))
        );
        assert!(row("1.5").unwrap_err().contains("outside 0 to 1"));
        assert!(row("NaN").is_err());
        assert!(read(Accepts::Number(Limits::free(1.0).whole()), "2.5").is_err());
    }

    #[test]
    fn a_number_type_sets_what_its_row_takes() {
        assert_eq!(0.1f32.shown(), 0.1);
        assert_eq!(f32::entered(0.1), 0.1f32);
        assert_eq!(u16::WHOLE, Some((0.0, 65535.0)));
        let open = HashMap::default();
        let mut rows = Rows::new("panel", "subject".to_owned(), &open);
        rows.number("count", "Count", 3u16, Limits::free(1.0), |_, _: u16| {});
        let row = &rows.edits["subject//count"];
        assert_eq!(row.read("7"), Ok(RowValue::Number(7.0)));
        for refused in ["7.5", "-1", "65536"] {
            assert!(row.read(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn other_rows_refuse_what_they_cannot_hold() {
        assert!(read(Accepts::Numbers(3), "1 2").is_err());
        assert_eq!(
            read(Accepts::Numbers(2), "1 -2"),
            Ok(RowValue::Numbers(vec![1.0, -2.0]))
        );
        assert!(read(Accepts::Flag, "yes").is_err());
        assert!(read(Accepts::Key(vec!["X".to_owned()]), "W").is_err());
    }
}
