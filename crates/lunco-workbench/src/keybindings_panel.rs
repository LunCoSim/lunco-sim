//! Data and editing commands of the Keybindings panel.
//!
//! The panel edits text in the application form `input_keybindings`; the
//! commands read that text, so a refused edit stays in its field. A *target* is
//! `intent:<name>` for a movement or action and `command:<name>` for a command
//! shortcut, the names the conflict list uses.

use super::keybindings::*;
use super::*;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_input_core::{
    ActiveInputBindings, ApplicationInputBindings, CommandBindingArgument, CommandBindingValue,
    CommandKeyBinding, InputBindingCollision, InputBindingConflicts, InputBindingsSettings,
    SceneInputBindings, key_label, parse_shortcut, shortcut_label,
};
use lunco_ui::RuntimeUiForms;

/// Commands offered at once; typing narrows them.
const OFFERED_COMMANDS: usize = 40;

/// Open a binding in the editor of the Keybindings panel.
#[lunco_core::Command(default, window)]
pub struct EditKeybinding {
    /// `intent:<name>` or `command:<name>`.
    pub target: String,
    /// Keys to start with instead of the current ones. Empty keeps the current.
    pub keys: String,
}

/// Save what the editor of the Keybindings panel holds.
#[lunco_core::Command(default, window)]
pub struct SaveKeybinding {
    /// `intent` for the movement or action being edited, `command` for the
    /// command shortcut.
    pub editor: String,
}

/// Remove the keys of a global binding.
#[lunco_core::Command(default, window)]
pub struct UnbindKeybinding {
    /// `intent:<name>` or `command:<name>`.
    pub target: String,
}

/// Give a global binding its shipped keys back.
#[lunco_core::Command(default, window)]
pub struct RestoreDefaultKeybinding {
    /// `intent:<name>` or `command:<name>`.
    pub target: String,
}

/// Add an empty parameter to the command shortcut being edited.
#[lunco_core::Command(default, window)]
pub struct AddKeybindingParameter {}

/// Remove a parameter of the command shortcut being edited.
#[lunco_core::Command(default, window)]
pub struct RemoveKeybindingParameter {
    /// The parameter's row key.
    pub parameter: String,
}

/// Change the type of a parameter being edited, which resets its value.
#[lunco_core::Command(default, window)]
pub struct SetKeybindingParameterType {
    /// The parameter's row key.
    pub parameter: String,
    /// `text`, `flag`, `integer`, `unsigned` or `number`.
    pub kind: String,
}

/// The parts of the edit that are not text of the form.
#[derive(Resource, Default)]
struct KeybindingDraft {
    /// The intent whose keys are edited.
    intent: Option<String>,
    /// Row keys of the parameters, in order.
    parameters: Vec<String>,
    next_parameter: u64,
}

fn field<'a>(forms: &'a RuntimeUiForms, name: &str) -> &'a str {
    forms
        .application_value(KEYBINDINGS, name)
        .unwrap_or_default()
}

fn name_field(parameter: &str) -> String {
    format!("parameter_name:{parameter}")
}

fn value_field(parameter: &str) -> String {
    format!("parameter_value:{parameter}")
}

fn type_field(parameter: &str) -> String {
    format!("parameter_type:{parameter}")
}

const PARAMETER_TYPES: [(&str, &str); 5] = [
    ("text", "Text"),
    ("flag", "Boolean"),
    ("integer", "Integer"),
    ("unsigned", "Unsigned"),
    ("number", "Number"),
];

/// A parameter value as its type and text.
fn value_text(value: &CommandBindingValue) -> (&'static str, String) {
    match value {
        CommandBindingValue::Text(value) => ("text", value.clone()),
        CommandBindingValue::Bool(value) => ("flag", value.to_string()),
        CommandBindingValue::Int(value) => ("integer", value.to_string()),
        CommandBindingValue::UInt(value) => ("unsigned", value.to_string()),
        CommandBindingValue::Float(value) => ("number", value.to_string()),
    }
}

fn typed_value(kind: &str, text: &str) -> Result<CommandBindingValue, String> {
    let trimmed = text.trim();
    let refused = |what: &str| format!("`{text}` is not {what}");
    match kind {
        "text" => Ok(CommandBindingValue::Text(text.to_owned())),
        "flag" => trimmed
            .parse()
            .map(CommandBindingValue::Bool)
            .map_err(|_| refused("true or false")),
        "integer" => trimmed
            .parse()
            .map(CommandBindingValue::Int)
            .map_err(|_| refused("a whole number")),
        "unsigned" => trimmed
            .parse()
            .map(CommandBindingValue::UInt)
            .map_err(|_| refused("a whole number of zero or more")),
        "number" => trimmed
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite())
            .map(CommandBindingValue::Float)
            .ok_or_else(|| refused("a number")),
        other => Err(format!("there is no parameter type `{other}`")),
    }
}

impl KeybindingDraft {
    fn add(&mut self, forms: &mut RuntimeUiForms, argument: &CommandBindingArgument) {
        let parameter = self.next_parameter.to_string();
        self.next_parameter += 1;
        let (kind, text) = value_text(&argument.value);
        forms.publish_application(
            KEYBINDINGS,
            [
                (name_field(&parameter).as_str(), argument.name.clone()),
                (value_field(&parameter).as_str(), text),
                (type_field(&parameter).as_str(), kind.to_owned()),
            ],
        );
        self.parameters.push(parameter);
    }

    /// Drop the form fields of parameters that are no longer edited.
    fn forget_removed(&self, forms: &mut RuntimeUiForms) {
        forms.retain_application_fields(KEYBINDINGS, |field| {
            match field.strip_prefix("parameter_") {
                Some(rest) => rest
                    .split_once(':')
                    .is_some_and(|(_, id)| self.parameters.iter().any(|parameter| parameter == id)),
                None => true,
            }
        });
    }

    fn known(&self, parameter: &str) -> Result<(), String> {
        if self.parameters.iter().any(|known| known == parameter) {
            return Ok(());
        }
        Err(format!("the shortcut has no parameter `{parameter}`"))
    }

    fn arguments(&self, forms: &RuntimeUiForms) -> Result<Vec<CommandBindingArgument>, String> {
        self.parameters
            .iter()
            .map(|parameter| {
                let name = field(forms, &name_field(parameter)).trim().to_owned();
                if name.is_empty() {
                    return Err("Every parameter needs a name".to_owned());
                }
                let value = typed_value(
                    field(forms, &type_field(parameter)),
                    field(forms, &value_field(parameter)),
                )
                .map_err(|error| format!("{name}: {error}"))?;
                Ok(CommandBindingArgument { name, value })
            })
            .collect()
    }

    /// The command shortcut the editor describes.
    fn binding(&self, forms: &RuntimeUiForms) -> Result<(String, CommandKeyBinding), String> {
        let id = field(forms, "id").trim();
        if id.is_empty() {
            return Err("Give the shortcut a name".to_owned());
        }
        Ok((
            id.to_owned(),
            CommandKeyBinding {
                keys: parse_shortcut(field(forms, "keys"))?,
                command: field(forms, "command").trim().to_owned(),
                arguments: self.arguments(forms)?,
                allow_in_text: field(forms, "allow_in_text") == "true",
            },
        ))
    }
}

/// Keys of an intent, one of which is enough to act.
fn alternatives(text: &str) -> Result<Vec<KeyCode>, String> {
    text.split(',')
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(|key| match parse_shortcut(key)?.as_slice() {
            [key] => Ok(*key),
            _ => Err(
                "Use single-key alternatives for movement; use a command shortcut for a chord"
                    .to_owned(),
            ),
        })
        .collect()
}

fn alternatives_text(keys: &[KeyCode]) -> String {
    keys.iter()
        .map(|key| format!("{key:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}

enum Target<'a> {
    Intent(&'a str),
    Command(&'a str),
}

fn target(text: &str) -> Result<Target<'_>, String> {
    match text.split_once(':') {
        Some(("intent", name)) => Ok(Target::Intent(name)),
        Some(("command", name)) => Ok(Target::Command(name)),
        _ => Err(format!(
            "`{text}` names no binding; use intent:<name> or command:<name>"
        )),
    }
}

/// The keys of an intent in `settings`, or why there are none to use.
fn intent_keys<'a>(
    settings: &'a InputBindingsSettings,
    name: &str,
) -> Result<&'a Vec<KeyCode>, String> {
    settings
        .bindings
        .get(name)
        .ok_or_else(|| format!("there is no action `{name}`"))
}

fn command_binding<'a>(
    settings: &'a InputBindingsSettings,
    name: &str,
) -> Result<&'a CommandKeyBinding, String> {
    settings
        .command_bindings
        .get(name)
        .ok_or_else(|| format!("there is no command shortcut `{name}`"))
}

#[on_command(EditKeybinding)]
fn on_edit(
    trigger: On<EditKeybinding>,
    settings: Res<InputBindingsSettings>,
    mut draft: ResMut<KeybindingDraft>,
    mut forms: ResMut<RuntimeUiForms>,
    mut error: ResMut<BindingUiError>,
) -> Result<Ack, String> {
    match target(&trigger.target)? {
        Target::Intent(name) => {
            let current = alternatives_text(intent_keys(&settings, name)?);
            let keys = if trigger.keys.is_empty() {
                current
            } else {
                trigger.keys.clone()
            };
            draft.intent = Some(name.to_owned());
            forms.publish_application(KEYBINDINGS, [("intent_keys", keys)]);
        }
        Target::Command(name) => {
            let binding = command_binding(&settings, name)?;
            let keys = if trigger.keys.is_empty() {
                shortcut_label(&binding.keys)
            } else {
                trigger.keys.clone()
            };
            draft.parameters.clear();
            draft.forget_removed(&mut forms);
            forms.publish_application(
                KEYBINDINGS,
                [
                    ("id", name.to_owned()),
                    ("command", binding.command.clone()),
                    ("keys", keys),
                    ("allow_in_text", binding.allow_in_text.to_string()),
                ],
            );
            for argument in &binding.arguments {
                draft.add(&mut forms, argument);
            }
        }
    }
    error.0 = None;
    Ok(Ack::new(OpId::new()))
}

#[on_command(SaveKeybinding)]
fn on_save(
    trigger: On<SaveKeybinding>,
    mut settings: ResMut<InputBindingsSettings>,
    checks: CommandChecks,
    mut commands: Commands,
    mut draft: ResMut<KeybindingDraft>,
    forms: Res<RuntimeUiForms>,
    mut error: ResMut<BindingUiError>,
) -> Result<Ack, String> {
    let result = match trigger.editor.as_str() {
        "intent" => draft
            .intent
            .clone()
            .ok_or_else(|| "Choose an action with Edit first".to_owned())
            .and_then(|intent| {
                let keys = alternatives(field(&forms, "intent_keys"))?;
                apply_intent(&mut settings, &mut commands, &intent, keys)?;
                draft.intent = None;
                Ok(())
            }),
        "command" => draft.binding(&forms).and_then(|(id, binding)| {
            apply_command(&mut settings, &mut commands, &checks, &id, binding)
        }),
        other => Err(format!("there is no editor `{other}`")),
    };
    error.0 = result.as_ref().err().cloned();
    result.map(|()| Ack::new(OpId::new()))
}

#[on_command(UnbindKeybinding)]
fn on_unbind(
    trigger: On<UnbindKeybinding>,
    mut settings: ResMut<InputBindingsSettings>,
    checks: CommandChecks,
    mut commands: Commands,
    mut draft: ResMut<KeybindingDraft>,
    mut error: ResMut<BindingUiError>,
) -> Result<Ack, String> {
    let result = target(&trigger.target).and_then(|target| match target {
        Target::Intent(name) => {
            intent_keys(&settings, name)?;
            apply_intent(&mut settings, &mut commands, name, Vec::new())?;
            draft.intent.take_if(|intent| intent == name);
            Ok(())
        }
        Target::Command(name) => {
            let mut binding = command_binding(&settings, name)?.clone();
            binding.keys.clear();
            apply_command(&mut settings, &mut commands, &checks, name, binding)
        }
    });
    error.0 = result.as_ref().err().cloned();
    result.map(|()| Ack::new(OpId::new()))
}

#[on_command(RestoreDefaultKeybinding)]
fn on_restore_default(
    trigger: On<RestoreDefaultKeybinding>,
    mut settings: ResMut<InputBindingsSettings>,
    defaults: Option<Res<ApplicationInputBindings>>,
    checks: CommandChecks,
    mut commands: Commands,
    mut draft: ResMut<KeybindingDraft>,
    mut error: ResMut<BindingUiError>,
) -> Result<Ack, String> {
    let defaults = defaults.and_then(|defaults| defaults.0.clone());
    let result = defaults
        .ok_or_else(|| "the shipped keybindings are not loaded".to_owned())
        .and_then(|defaults| match target(&trigger.target)? {
            Target::Intent(name) => {
                let keys = intent_keys(&defaults, name)?.clone();
                apply_intent(&mut settings, &mut commands, name, keys)?;
                draft.intent.take_if(|intent| intent == name);
                Ok(())
            }
            Target::Command(name) => {
                let binding = command_binding(&defaults, name)?.clone();
                apply_command(&mut settings, &mut commands, &checks, name, binding)
            }
        });
    error.0 = result.as_ref().err().cloned();
    result.map(|()| Ack::new(OpId::new()))
}

#[on_command(AddKeybindingParameter)]
fn on_add_parameter(
    _trigger: On<AddKeybindingParameter>,
    mut draft: ResMut<KeybindingDraft>,
    mut forms: ResMut<RuntimeUiForms>,
) {
    draft.add(
        &mut forms,
        &CommandBindingArgument {
            name: String::new(),
            value: CommandBindingValue::Text(String::new()),
        },
    );
}

#[on_command(RemoveKeybindingParameter)]
fn on_remove_parameter(
    trigger: On<RemoveKeybindingParameter>,
    mut draft: ResMut<KeybindingDraft>,
    mut forms: ResMut<RuntimeUiForms>,
) -> Result<Ack, String> {
    draft.known(&trigger.parameter)?;
    draft
        .parameters
        .retain(|parameter| *parameter != trigger.parameter);
    draft.forget_removed(&mut forms);
    Ok(Ack::new(OpId::new()))
}

#[on_command(SetKeybindingParameterType)]
fn on_set_parameter_type(
    trigger: On<SetKeybindingParameterType>,
    draft: Res<KeybindingDraft>,
    mut forms: ResMut<RuntimeUiForms>,
) -> Result<Ack, String> {
    draft.known(&trigger.parameter)?;
    let value = match trigger.kind.as_str() {
        "text" => "",
        "flag" => "false",
        "integer" | "unsigned" | "number" => "0",
        other => return Err(format!("there is no parameter type `{other}`")),
    };
    forms.publish_application(
        KEYBINDINGS,
        [
            (
                type_field(&trigger.parameter).as_str(),
                trigger.kind.clone(),
            ),
            (value_field(&trigger.parameter).as_str(), value.to_owned()),
        ],
    );
    Ok(Ack::new(OpId::new()))
}

lunco_core::register_commands!(
    on_edit,
    on_save,
    on_unbind,
    on_restore_default,
    on_add_parameter,
    on_remove_parameter,
    on_set_parameter_type,
);

fn row(fields: impl IntoIterator<Item = (&'static str, String)>) -> ExposureValue {
    ExposureValue::Map(
        fields
            .into_iter()
            .map(|(name, text)| (name.to_owned(), text.into()))
            .collect(),
    )
}

fn display(shown: bool) -> String {
    if shown { "flex" } else { "none" }.to_owned()
}

/// A binding's name as people read it.
fn action_label(name: &str) -> String {
    let name = name.split_once(':').map_or(name, |(_, name)| name);
    lunco_core::humanize_identifier(name)
}

/// Whom the edited binding would take its keys from.
fn conflict_text(collisions: &[InputBindingCollision]) -> String {
    collisions
        .iter()
        .map(|collision| {
            format!(
                "Applying {} removes this shortcut from {}.",
                collision.chord,
                action_label(&collision.displaced)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The commands that match what is typed; a last row counts those left out.
fn offered_commands(catalog: &[String], typed: &str) -> Vec<ExposureValue> {
    let typed = typed.trim().to_lowercase();
    let mut matching = catalog
        .iter()
        .filter(|name| name.to_lowercase().contains(&typed));
    let mut rows: Vec<ExposureValue> = matching
        .by_ref()
        .take(OFFERED_COMMANDS)
        .map(|name| row([("key", name.clone()), ("label", name.clone())]))
        .collect();
    let more = matching.count();
    if more > 0 {
        rows.push(row([
            ("key", "more".to_owned()),
            ("label", format!("{more} more; type a part of the name")),
            ("disabled", "true".to_owned()),
        ]));
    }
    rows
}

#[derive(bevy::ecs::system::SystemParam)]
struct Bindings<'w> {
    global: Res<'w, InputBindingsSettings>,
    defaults: Option<Res<'w, ApplicationInputBindings>>,
    active: Option<Res<'w, ActiveInputBindings>>,
    twin: Option<Res<'w, SceneInputBindings>>,
    conflicts: Option<Res<'w, InputBindingConflicts>>,
}

fn keybindings_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|workbench| workbench.is_panel_visible(PANEL))
}

fn publish_keybindings(
    mut exposures: ResMut<EngineExposures>,
    forms: Res<RuntimeUiForms>,
    draft: Res<KeybindingDraft>,
    bindings: Bindings,
    catalog: Res<CommandCatalog>,
    error: Res<BindingUiError>,
) {
    exposures.retain_across_scenes(KEYBINDINGS);
    let mut surface = exposures.writer(KEYBINDINGS);
    surface.visible(true);
    let global = &bindings.global;
    let defaults = bindings
        .defaults
        .as_ref()
        .and_then(|defaults| defaults.0.as_ref());
    let twin = bindings.twin.as_ref().and_then(|twin| twin.0.as_ref());
    let query = field(&forms, "filter").trim().to_lowercase();

    let mut intents = Vec::new();
    for (name, keys) in &global.bindings {
        if !format!("{name} {}", action_label(name))
            .to_lowercase()
            .contains(&query)
        {
            continue;
        }
        let overridden = twin.is_some_and(|twin| {
            twin.bindings.contains_key(name) || twin.key_chords.contains_key(name)
        }) || bindings
            .active
            .as_ref()
            .is_some_and(|active| active.bindings.get(name) != Some(keys));
        intents.push(row([
            ("key", format!("intent:{name}")),
            ("kind", "binding".to_owned()),
            ("label", action_label(name)),
            ("detail", name.clone()),
            (
                "keys",
                if keys.is_empty() {
                    "Unbound".to_owned()
                } else {
                    key_label(keys)
                },
            ),
            ("override_display", display(overridden)),
            (
                "restore_display",
                display(defaults.is_some_and(|defaults| defaults.bindings.contains_key(name))),
            ),
        ]));
        if draft.intent.as_ref() == Some(name) {
            let conflict =
                alternatives(field(&forms, "intent_keys")).map_or(String::new(), |keys| {
                    let mut change = InputBindingsSettings::default();
                    change.bindings.insert(name.clone(), keys);
                    conflict_text(&global.resolve_overrides(&change).1)
                });
            intents.push(row([
                ("key", format!("editor:{name}")),
                ("kind", "editor".to_owned()),
                ("label", format!("Keys for {}", action_label(name))),
                ("conflict_display", display(!conflict.is_empty())),
                ("conflict", conflict),
            ]));
        }
    }
    surface.property("intents_empty", intents.is_empty());
    surface.property("intents", ExposureValue::Array(intents));

    let shortcuts: Vec<ExposureValue> =
        global
            .command_bindings
            .iter()
            .filter(|(id, binding)| {
                format!("{id} {} {}", action_label(id), binding.command)
                    .to_lowercase()
                    .contains(&query)
            })
            .map(|(id, binding)| {
                row([
                    ("key", format!("command:{id}")),
                    ("label", action_label(id)),
                    ("detail", format!("{id} · {}", binding.command)),
                    (
                        "keys",
                        if binding.keys.is_empty() {
                            "Unbound".to_owned()
                        } else {
                            shortcut_label(&binding.keys)
                        },
                    ),
                    (
                        "override_display",
                        display(bindings.active.as_ref().is_some_and(|active| {
                            active.command_bindings.get(id) != Some(binding)
                        })),
                    ),
                    (
                        "restore_display",
                        display(
                            defaults
                                .is_some_and(|defaults| defaults.command_bindings.contains_key(id)),
                        ),
                    ),
                ])
            })
            .collect();
    surface.property("commands_empty", shortcuts.is_empty());
    surface.property("command_shortcuts", ExposureValue::Array(shortcuts));

    let twin_shortcuts: Vec<ExposureValue> = twin
        .into_iter()
        .flat_map(|twin| &twin.command_bindings)
        .map(|(id, binding)| {
            row([
                ("key", id.clone()),
                (
                    "text",
                    format!(
                        "{id}: {} → {}",
                        shortcut_label(&binding.keys),
                        binding.command
                    ),
                ),
            ])
        })
        .collect();
    surface.property("has_twin_shortcuts", !twin_shortcuts.is_empty());
    surface.property("twin_shortcuts", ExposureValue::Array(twin_shortcuts));

    let conflicts: Vec<ExposureValue> = bindings
        .conflicts
        .iter()
        .flat_map(|conflicts| &conflicts.0)
        .map(|conflict| {
            row([
                ("key", format!("{} {}", conflict.chord, conflict.displaced)),
                (
                    "text",
                    format!(
                        "{}: {} overrides {} — recorded in Recent Events",
                        conflict.chord, conflict.winner, conflict.displaced
                    ),
                ),
            ])
        })
        .collect();
    surface.property("conflicts", ExposureValue::Array(conflicts));

    let parameters = draft
        .parameters
        .iter()
        .map(|parameter| {
            let kind = field(&forms, &type_field(parameter));
            row([
                ("key", parameter.clone()),
                // Whole numbers are edited as text: an entity id is above what
                // a number field holds exactly.
                (
                    "kind",
                    if kind == "flag" { "flag" } else { "text" }.to_owned(),
                ),
                ("name_field", name_field(parameter)),
                ("value_field", value_field(parameter)),
                ("type_field", type_field(parameter)),
            ])
        })
        .collect();
    surface.property("parameters", ExposureValue::Array(parameters));
    surface.property(
        "parameter_types",
        ExposureValue::Array(
            PARAMETER_TYPES
                .map(|(key, label)| row([("key", key.to_owned()), ("label", label.to_owned())]))
                .to_vec(),
        ),
    );
    surface.property(
        "commands",
        ExposureValue::Array(offered_commands(&catalog.0, field(&forms, "command"))),
    );
    let conflict = parse_shortcut(field(&forms, "keys")).map_or(String::new(), |keys| {
        let mut change = InputBindingsSettings::default();
        change.command_bindings.insert(
            field(&forms, "id").trim().to_owned(),
            CommandKeyBinding {
                keys,
                command: String::new(),
                arguments: Vec::new(),
                allow_in_text: false,
            },
        );
        conflict_text(&global.resolve_overrides(&change).1)
    });
    surface.property("has_command_conflict", !conflict.is_empty());
    surface.property("command_conflict", conflict);
    surface.property("has_problem", error.0.is_some());
    surface.property("problem", error.0.clone().unwrap_or_default());
}

pub(super) fn install(app: &mut App) {
    use lunco_core::AppSceneExt;
    register_all_commands(app);
    app.init_scene_resource::<EngineExposures>();
    app.init_resource::<KeybindingDraft>()
        .init_resource::<RuntimeUiForms>();
    // The fields exist before the panel draws them.
    app.world_mut()
        .resource_mut::<RuntimeUiForms>()
        .publish_application(
            KEYBINDINGS,
            [
                ("filter", ""),
                ("intent_keys", ""),
                ("id", ""),
                ("command", ""),
                ("keys", ""),
                ("allow_in_text", "false"),
            ]
            .map(|(name, value)| (name, value.to_owned())),
        );
    app.add_systems(
        Update,
        publish_keybindings
            .run_if(panel_publication_due())
            .run_if(keybindings_visible)
            .after(WorkbenchSnapshotPublishSet),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movement_takes_single_keys_only() {
        assert_eq!(
            alternatives("W, ArrowUp,"),
            Ok(vec![KeyCode::KeyW, KeyCode::ArrowUp])
        );
        assert_eq!(alternatives(" "), Ok(Vec::new()));
        assert!(alternatives("Ctrl+W").is_err());
        assert!(alternatives("NoSuchKey").is_err());
        let keys = [KeyCode::Digit1, KeyCode::ShiftRight, KeyCode::F6];
        assert_eq!(alternatives(&alternatives_text(&keys)), Ok(keys.to_vec()));
    }

    #[test]
    fn a_parameter_keeps_its_exact_value_through_the_editor() {
        for value in [
            CommandBindingValue::Text(" two words ".into()),
            CommandBindingValue::Bool(true),
            CommandBindingValue::Int(i64::MIN),
            CommandBindingValue::UInt(u64::MAX),
            CommandBindingValue::Float(0.1),
        ] {
            let (kind, text) = value_text(&value);
            assert_eq!(typed_value(kind, &text), Ok(value));
        }
        assert!(typed_value("unsigned", "-1").is_err());
        assert!(typed_value("integer", "1.5").is_err());
        assert!(typed_value("number", "NaN").is_err());
        assert!(typed_value("flag", "yes").is_err());
    }

    #[test]
    fn the_command_list_says_how_many_it_leaves_out() {
        let catalog: Vec<String> = (0..OFFERED_COMMANDS + 3)
            .map(|index| format!("Command{index}"))
            .collect();
        let rows = offered_commands(&catalog, "command");
        assert_eq!(rows.len(), OFFERED_COMMANDS + 1);
        assert_eq!(
            rows.last(),
            Some(&row([
                ("key", "more".to_owned()),
                ("label", "3 more; type a part of the name".to_owned()),
                ("disabled", "true".to_owned()),
            ]))
        );
        assert_eq!(offered_commands(&catalog, "command42").len(), 1);
        assert!(offered_commands(&catalog, "nothing").is_empty());
    }
}
