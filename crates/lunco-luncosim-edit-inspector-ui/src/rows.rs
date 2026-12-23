//! The Inspector's rows: one ordered list of values, each with the edit it makes.
//!
//! A section describes a property with one call, such as [`Rows::number`], and
//! passes the edit as a closure. The kind of the row chooses its template from
//! `assets/ui/inspector_*.html`, so a new property needs no new markup and no new
//! command. `EditInspectorRow` brings an answer back by the row's key.

use bevy::platform::collections::HashMap;
use lunco_exposure_core::ExposureValue;
use lunco_workbench_core::PanelCtx;

/// What the user set a row to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowValue {
    Number(f64),
    Numbers(Vec<f64>),
    Flag(bool),
    Text(String),
    Pressed,
}

/// What a row accepts.
#[derive(Clone, Debug, PartialEq)]
enum Accepts {
    Number(Limits),
    Numbers(usize),
    Flag,
    /// One of these keys.
    Key(Vec<String>),
    Text,
    Press,
}

/// The limits, step and unit of a number.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Limits {
    min: Option<f64>,
    max: Option<f64>,
    step: f64,
    unit: String,
    whole: bool,
    slider: bool,
}

impl Limits {
    /// A number without limits.
    pub(crate) fn free(step: f64) -> Self {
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
    pub(crate) fn range(min: f64, max: f64) -> Self {
        Self {
            slider: max > min,
            ..Self::free(step_for(max - min)).within(Some(min), Some(max))
        }
    }

    pub(crate) fn within(mut self, min: Option<f64>, max: Option<f64>) -> Self {
        (self.min, self.max) = (min, max);
        self
    }

    pub(crate) fn unit(mut self, unit: &str) -> Self {
        self.unit = unit.to_owned();
        self
    }

    pub(crate) fn whole(mut self) -> Self {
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

pub(crate) type Edit = Box<dyn Fn(&mut PanelCtx, &RowValue) + Send + Sync>;

/// A row the user can change.
pub(crate) struct EditableRow {
    accepts: Accepts,
    pub(crate) edit: Edit,
}

impl EditableRow {
    /// Read the text of an edit, or say why the row does not take it.
    pub(crate) fn read(&self, text: &str) -> Result<RowValue, String> {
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
            Accepts::Press => Ok(RowValue::Pressed),
        }
    }
}

/// The rows of one publication. Every key starts with the subject, so an edit
/// that arrives after the selection changed finds no row and is refused.
pub(crate) struct Rows<'a> {
    subject: String,
    section: &'static str,
    section_start: usize,
    open: &'a HashMap<&'static str, bool>,
    pub(crate) rows: Vec<ExposureValue>,
    pub(crate) choices: Vec<ExposureValue>,
    pub(crate) fields: Vec<(String, String)>,
    pub(crate) edits: HashMap<String, EditableRow>,
}

impl<'a> Rows<'a> {
    pub(crate) fn new(subject: String, open: &'a HashMap<&'static str, bool>) -> Self {
        Self {
            subject,
            section: "",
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
    pub(crate) fn section(&mut self, id: &'static str, title: &str, open: bool) -> bool {
        self.section = id;
        self.section_start = self.rows.len();
        let open = self.open.get(id).copied().unwrap_or(open);
        let sign = if open { "–" } else { "+" };
        let key = self.row("group", "", title, &[("sign", sign)]);
        let toggle: Edit = Box::new(move |ctx, _| {
            ctx.resource_scope::<super::panel::InspectorPanel, _>(|_, panel| {
                panel.open.insert(id, !open);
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

    /// Plain text. Rows without an edit are told apart by their position in
    /// the section.
    pub(crate) fn note(&mut self, text: impl AsRef<str>) {
        let name = format!("note-{}", self.rows.len() - self.section_start);
        self.row("note", &name, text.as_ref(), &[]);
    }

    pub(crate) fn heading(&mut self, text: impl AsRef<str>) {
        let name = format!("heading-{}", self.rows.len() - self.section_start);
        self.row("heading", &name, text.as_ref(), &[]);
    }

    pub(crate) fn problem(&mut self, text: impl AsRef<str>) {
        let name = format!("problem-{}", self.rows.len() - self.section_start);
        self.row("problem", &name, text.as_ref(), &[]);
    }

    /// A value the user cannot change here.
    pub(crate) fn value(&mut self, name: &str, label: &str, value: impl AsRef<str>) {
        self.row("value", name, label, &[("value", value.as_ref())]);
    }

    pub(crate) fn number(
        &mut self,
        name: &str,
        label: &str,
        value: f64,
        limits: Limits,
        edit: impl Fn(&mut PanelCtx, f64) + Send + Sync + 'static,
    ) {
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
            (value + 0.0).to_string(),
            Accepts::Number(limits),
            Box::new(move |ctx, value| {
                if let RowValue::Number(value) = value {
                    edit(ctx, *value);
                }
            }),
        );
    }

    /// Two to four numbers; `axes` names them.
    pub(crate) fn vector(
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
    pub(crate) fn color(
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

    pub(crate) fn flag(
        &mut self,
        name: &str,
        label: &str,
        value: bool,
        edit: impl Fn(&mut PanelCtx, bool) + Send + Sync + 'static,
    ) {
        let key = self.row("flag", name, label, &[]);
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
    pub(crate) fn choice(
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

    pub(crate) fn text(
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

    pub(crate) fn action(
        &mut self,
        name: &str,
        label: &str,
        edit: impl Fn(&mut PanelCtx) + Send + Sync + 'static,
    ) {
        let key = self.row("action", name, label, &[]);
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
