//! Controls that run a typed command.
//!
//! ```html
//! <button on_press="runtime_ui_authored_action" tag:command="AddCameraView"/>
//! <menu tag:ui_source="cameras" tag:ui_command="ShowCameraInView"
//!       tag:arg_feed="{feed}" tag:arg_camera="$key"/>
//! ```
//!
//! A pressed element names its command in `command`, a control that reports a
//! value in `ui_command`. Each `arg_<field>` tag gives one field of the
//! command: its text, or with `$name` a parameter of the press, such as `$key`,
//! `$value` or `$choice.width`. The text is read as the field's type.
//!
//! The host publishes its commands in [`RuntimeUiCommandCatalog`]. A control
//! that names a command or a field the catalog does not have raises
//! `control-invalid` when it is drawn, before anyone presses it.

use super::*;
use controls::ControlFaults;

/// The commands a control may run, each with the name and type of its fields.
/// The host fills it from its command registry; controls are checked from then
/// on.
#[derive(Resource, Default)]
pub struct RuntimeUiCommandCatalog {
    commands: Option<HashMap<String, Vec<(String, String)>>>,
}

impl RuntimeUiCommandCatalog {
    /// Replace the catalog with `commands`: a name and its `(field, type)`s.
    pub fn set(&mut self, commands: impl IntoIterator<Item = (String, Vec<(String, String)>)>) {
        self.commands = Some(commands.into_iter().collect());
    }

    fn fields(&self, command: &str) -> Result<&[(String, String)], String> {
        let commands = self
            .commands
            .as_ref()
            .ok_or("this application runs no commands from HTML")?;
        commands
            .get(command)
            .map(Vec::as_slice)
            .ok_or_else(|| format!("there is no command `{command}`"))
    }
}

/// A command a control asks the host to run for the user.
#[derive(Event, Clone, Debug, PartialEq)]
pub struct RuntimeUiCommand {
    /// Owner captured when input emitted the command.
    pub scope: RuntimeUiActionScope,
    pub command: String,
    /// The command's fields, or why the control could not give them.
    pub parameters: Result<HookValue, String>,
    /// HUI node that emitted the command.
    pub source: Entity,
}

const ARGUMENT: &str = "arg_";

/// What the text of a tag can become.
#[derive(Clone, Copy)]
enum FieldKind {
    Unsigned,
    Signed,
    Float,
    Bool,
    Text,
}

/// The kind of a field of type `type_name` and whether it may be left out.
fn field_kind(type_name: &str) -> Option<(FieldKind, bool)> {
    let name: String = type_name.chars().filter(|c| !c.is_whitespace()).collect();
    // The registry spells the type with its path: `core::option::Option<u32>`.
    let inner = name
        .strip_suffix('>')
        .and_then(|name| name.split_once("Option<"))
        .filter(|(path, _)| path.is_empty() || path.ends_with("::"))
        .map(|(_, inner)| inner);
    let kind = match inner.unwrap_or(&name).rsplit("::").next()? {
        "u8" | "u16" | "u32" | "u64" | "usize" | "GlobalEntityId" | "DocumentId" => {
            FieldKind::Unsigned
        }
        "i8" | "i16" | "i32" | "i64" | "isize" => FieldKind::Signed,
        "f32" | "f64" => FieldKind::Float,
        "bool" => FieldKind::Bool,
        "String" => FieldKind::Text,
        _ => return None,
    };
    Some((kind, inner.is_some()))
}

/// `value` as a field of `kind`; `None` leaves an optional field out.
fn field_value(
    value: &HookValue,
    kind: FieldKind,
    optional: bool,
) -> Result<Option<HookValue>, String> {
    let text = match (value, kind) {
        (HookValue::Unit, _) if optional => return Ok(None),
        (HookValue::Str(text), _) if optional && text.is_empty() => return Ok(None),
        (HookValue::Str(text), FieldKind::Text) => return Ok(Some(HookValue::str(text.clone()))),
        (HookValue::Str(text), _) => text.trim().to_owned(),
        (HookValue::Bool(_), FieldKind::Bool)
        | (HookValue::UInt(_), FieldKind::Unsigned | FieldKind::Signed | FieldKind::Float)
        | (HookValue::Int(_), FieldKind::Unsigned | FieldKind::Signed | FieldKind::Float)
        | (HookValue::Float(_), FieldKind::Float) => return Ok(Some(value.clone())),
        // A slider reports a float also for a whole number.
        (HookValue::Float(number), FieldKind::Unsigned | FieldKind::Signed)
            if number.fract() == 0.0 =>
        {
            format!("{number:.0}")
        }
        (HookValue::Int(number), FieldKind::Text) => number.to_string(),
        (HookValue::UInt(number), FieldKind::Text) => number.to_string(),
        (HookValue::Float(number), FieldKind::Text) => number.to_string(),
        (HookValue::Bool(flag), FieldKind::Text) => flag.to_string(),
        _ => return Err(format!("a {} does not fit", value.type_name())),
    };
    let parsed = match kind {
        FieldKind::Unsigned => text.parse().map(HookValue::UInt).ok(),
        FieldKind::Signed => text.parse().map(HookValue::Int).ok(),
        FieldKind::Float => text
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map(HookValue::Float),
        FieldKind::Bool => text.parse().map(HookValue::Bool).ok(),
        FieldKind::Text => Some(HookValue::str(text.clone())),
    };
    parsed
        .map(Some)
        .ok_or_else(|| format!("`{text}` is not a value of its type"))
}

/// The parameter of a press that `$path` names.
fn parameter<'a>(parameters: &'a HookValue, path: &str) -> Option<&'a HookValue> {
    path.split('.').try_fold(parameters, |value, name| {
        let HookValue::Map(fields) = value else {
            return None;
        };
        fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value)
    })
}

/// The arguments a control authors: each field with its text.
fn arguments(tags: &Tags) -> impl Iterator<Item = (&str, &str)> {
    tags.tags().iter().filter_map(|(tag, text)| {
        tag.strip_prefix(ARGUMENT)
            .map(|field| (field, text.as_str()))
    })
}

/// The fields of `command` from the control's `arg_*` tags and the parameters
/// of the press.
pub(crate) fn command_parameters(
    catalog: Option<&RuntimeUiCommandCatalog>,
    command: &str,
    tags: &Tags,
    parameters: &HookValue,
) -> Result<HookValue, String> {
    let fields = catalog
        .ok_or("this application runs no commands from HTML")?
        .fields(command)?;
    let mut given = Vec::new();
    for (field, text) in arguments(tags) {
        let (kind, optional) = argument_kind(command, fields, field)?;
        let literal = HookValue::str(text);
        let value = match text.strip_prefix('$') {
            Some(path) => parameter(parameters, path)
                .ok_or_else(|| format!("`{command}` got no `{path}` for its `{field}`"))?,
            None => &literal,
        };
        if let Some(value) = field_value(value, kind, optional)
            .map_err(|fault| format!("`{field}` of `{command}`: {fault}"))?
        {
            given.push((field.to_owned(), value));
        }
    }
    // Tags iterate in no fixed order; the command gets its fields by name.
    given.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(HookValue::Map(given))
}

fn argument_kind(
    command: &str,
    fields: &[(String, String)],
    field: &str,
) -> Result<(FieldKind, bool), String> {
    let (_, type_name) = fields
        .iter()
        .find(|(name, _)| name == field)
        .ok_or_else(|| format!("`{command}` has no field `{field}`"))?;
    field_kind(type_name).ok_or_else(|| {
        format!(
            "`{field}` of `{command}` is a `{type_name}`, which a tag cannot give; use an action"
        )
    })
}

/// Why a control cannot run the command it names, as far as its tags show.
fn command_fault(catalog: &RuntimeUiCommandCatalog, tags: &Tags) -> Option<String> {
    let named = tags.tags();
    let command = match (named.get("command"), named.get("ui_command")) {
        (Some(_), Some(_)) => return Some("it names both `command` and `ui_command`".into()),
        (Some(command), None) if named.contains_key("action") => {
            return Some(format!(
                "it names both the action and the command `{command}`"
            ));
        }
        (None, Some(command)) if named.contains_key("ui_action") => {
            return Some(format!(
                "it names both the action and the command `{command}`"
            ));
        }
        (Some(command), None) | (None, Some(command)) => command,
        (None, None) => return None,
    };
    let fields = match catalog.fields(command) {
        Ok(fields) => fields,
        Err(fault) => return Some(fault),
    };
    arguments(tags).find_map(|(field, text)| {
        let (kind, optional) = match argument_kind(command, fields, field) {
            Ok(kind) => kind,
            Err(fault) => return Some(fault),
        };
        if text.starts_with('$') {
            return None;
        }
        field_value(&HookValue::str(text), kind, optional)
            .err()
            .map(|fault| format!("`{field}` of `{command}`: {fault}"))
    })
}

/// A control that names a command.
#[derive(Component)]
pub(crate) struct CommandControl;

/// Check every control that names a command against the catalog when one of
/// them or the catalog changes.
pub(crate) fn check_command_controls(
    mut commands: Commands,
    catalog: Res<RuntimeUiCommandCatalog>,
    changed: Query<(Entity, &Tags, Has<CommandControl>), Changed<Tags>>,
    known: Query<(Entity, &Tags), With<CommandControl>>,
    mut faults: ControlFaults,
) {
    let names =
        |tags: &Tags| tags.tags().contains_key("command") || tags.tags().contains_key("ui_command");
    let mut any = catalog.is_changed() && !known.is_empty();
    for (entity, tags, marked) in &changed {
        if names(tags) {
            any = true;
            if !marked {
                commands.entity(entity).try_insert(CommandControl);
            }
        }
    }
    if !any || catalog.commands.is_none() {
        return;
    }
    let new = changed
        .iter()
        .filter(|(_, tags, marked)| !marked && names(tags))
        .map(|(entity, tags, _)| (entity, tags));
    let checked: Vec<_> = known
        .iter()
        .chain(new)
        .map(|(entity, tags)| (entity, tags, command_fault(&catalog, tags)))
        .collect();
    // Controls without an id share one diagnostic by command: a sound one
    // withdraws it first, so that a faulty one of the same name keeps it.
    for faulty in [false, true] {
        for (entity, tags, fault) in &checked {
            if fault.is_some() == faulty {
                let named = tags.tags();
                let command = named.get("command").or_else(|| named.get("ui_command"));
                let element = format!("command {}", command.map_or("", String::as_str));
                faults.set(*entity, tags, &element, fault.as_deref());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> RuntimeUiCommandCatalog {
        let mut catalog = RuntimeUiCommandCatalog::default();
        catalog.set([(
            "Resize".to_owned(),
            vec![
                ("feed".to_owned(), "u64".to_owned()),
                ("fit".to_owned(), "bool".to_owned()),
                ("width".to_owned(), "core::option::Option<u32>".to_owned()),
                ("area".to_owned(), "Vec<f64>".to_owned()),
            ],
        )]);
        catalog
    }

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        let mut tags = Tags::default();
        for (name, value) in pairs {
            tags.insert((*name).to_owned(), (*value).to_owned());
        }
        tags
    }

    #[test]
    fn arguments_take_the_type_of_their_field() {
        let press = HookValue::map([(
            "choice",
            HookValue::map([
                ("fit", HookValue::str("false")),
                ("width", HookValue::str("")),
            ]),
        )]);
        let control = tags(&[
            ("ui_command", "Resize"),
            ("arg_feed", "4"),
            ("arg_fit", "$choice.fit"),
            ("arg_width", "$choice.width"),
        ]);
        assert_eq!(command_fault(&catalog(), &control), None);
        assert_eq!(
            command_parameters(Some(&catalog()), "Resize", &control, &press),
            Ok(HookValue::Map(vec![
                ("feed".to_owned(), HookValue::UInt(4)),
                ("fit".to_owned(), HookValue::Bool(false)),
            ]))
        );
    }

    #[test]
    fn a_control_with_a_wrong_command_is_faulty_before_a_press() {
        let fault = |pairs: &[(&str, &str)]| command_fault(&catalog(), &tags(pairs)).unwrap();
        assert!(fault(&[("command", "Resise")]).contains("no command `Resise`"));
        assert!(fault(&[("command", "Resize"), ("arg_wide", "1")]).contains("no field `wide`"));
        assert!(fault(&[("command", "Resize"), ("arg_feed", "four")]).contains("`four`"));
        assert!(fault(&[("command", "Resize"), ("arg_area", "1")]).contains("use an action"));
        assert!(fault(&[("command", "Resize"), ("action", "resize")]).contains("both"));
        let missing = command_parameters(
            Some(&catalog()),
            "Resize",
            &tags(&[("arg_feed", "$key")]),
            &HookValue::Map(Vec::new()),
        );
        assert!(missing.unwrap_err().contains("no `key`"));
    }
}
