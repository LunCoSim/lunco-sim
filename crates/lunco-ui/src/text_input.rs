//! Editable text and number fields.

use super::*;

#[derive(Component, Clone, Debug)]
pub(crate) struct RuntimeUiTextInput {
    /// The Twin whose form this is; `None` for one of the application's.
    pub(crate) owner_twin_id: Option<u64>,
    pub(crate) form_id: String,
    pub(crate) field_id: String,
    /// The text last published to the field or reported through `ui_action`.
    pub(crate) reported: String,
}

#[derive(Component)]
pub(crate) struct RuntimeUiHtmlInput;

#[derive(Component)]
pub(crate) struct RuntimeUiHtmlInputAttributesCompiled;

pub(crate) fn attach_runtime_ui_text_inputs(
    theme: Option<Res<lunco_theme::Theme>>,
    mut commands: Commands,
    candidates: Query<
        (Entity, &Tags, Option<&Text>, Option<&TemplateProperties>),
        Without<RuntimeUiTextInput>,
    >,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    workspace: Option<Res<WorkspaceResource>>,
    forms: Res<RuntimeUiForms>,
) {
    let active_twin = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin)
        .map(TwinId::raw);
    for (entity, tags, text, properties) in &candidates {
        let tags = tags.tags();
        let (Some(form_id), Some(field_id)) = (tags.get("ui_form"), tags.get("ui_field")) else {
            continue;
        };
        let kind = tags.get("ui_input").map(String::as_str).or_else(|| {
            properties.and_then(|properties| properties.get("type").map(String::as_str))
        });
        let Some(kind) = kind else {
            continue;
        };
        if form_id.is_empty() || field_id.is_empty() || !matches!(kind, "text" | "number") {
            continue;
        }
        let Some(surface_root) = runtime_ui_surface_ancestor(entity, &roots, &parents) else {
            continue;
        };
        let Ok((_, surface)) = roots.get(surface_root) else {
            continue;
        };
        let Some(owner) = forms.owner(form_id, active_twin) else {
            continue;
        };
        if !surface.mounted {
            continue;
        }
        let initial = forms
            .form(form_id)
            .and_then(|form| form.values.get(field_id).cloned())
            .or_else(|| properties.and_then(|properties| properties.get("value").cloned()))
            .or_else(|| text.map(|text| text.0.clone()))
            .unwrap_or_default();
        let mut editable = EditableText::new(initial.clone());
        editable.max_characters = tags
            .get("ui_max_chars")
            .and_then(|value| value.parse::<usize>().ok())
            .or_else(|| match kind {
                "text" => Some(256),
                "number" => Some(32),
                _ => None,
            });
        let mut entity_commands = commands.entity(entity);
        // Older Twin templates used a Bevy `<text>` node as an editable input.
        // Remove its static text marker and renderer flags before attaching the
        // editable renderer; `TextLayout` still supplies the shared layout data.
        entity_commands
            .remove::<Text>()
            .remove::<bevy::ui::TextNodeFlags>();
        entity_commands.insert((
            RuntimeUiTextInput {
                owner_twin_id: owner,
                form_id: form_id.clone(),
                field_id: field_id.clone(),
                reported: initial,
            },
            bevy_ui_widgets::TextInput,
            bevy_ui_widgets::SelectAllOnFocus,
            editable,
            bevy::text::TextCursorStyle {
                color: bevy_color(theme.as_deref().map_or_else(
                    || lunco_theme::Theme::default().tokens.accent,
                    |t| t.tokens.accent,
                )),
                ..default()
            },
            Pickable::default(),
        ));
        // Pointer focus only lands on a `TabIndex` target, so every input has
        // one; `tag:ui_tab_index` orders it among the surface's controls.
        let tab_index = tags
            .get("ui_tab_index")
            .and_then(|value| value.parse::<i32>().ok());
        entity_commands.insert(bevy::input_focus::tab_navigation::TabIndex(
            tab_index.unwrap_or(0),
        ));
        if kind == "number" {
            entity_commands.insert(EditableTextFilter::new(|character| {
                character.is_ascii_digit() || matches!(character, '.' | '-')
            }));
        }
        drop(entity_commands);
        commands
            .entity(surface_root)
            .insert(bevy::input_focus::tab_navigation::TabGroup::default());
    }
}

/// Report the text of an input that has a `ui_action` when Enter is pressed.
/// Escape restores the text last reported.
pub(crate) fn text_input_key(
    event: On<bevy::input_focus::FocusedInput<bevy::input::keyboard::KeyboardInput>>,
    mut inputs: Query<(&mut RuntimeUiTextInput, &mut EditableText, &Tags)>,
    mut writer: controls::FieldWriter,
) {
    if event.input.state != bevy::input::ButtonState::Pressed {
        return;
    }
    match event.input.key_code {
        KeyCode::Enter | KeyCode::NumpadEnter => {
            report_text_input(event.focused_entity, &mut inputs, &mut writer);
        }
        KeyCode::Escape => {
            if let Ok((input, mut editable, tags)) = inputs.get_mut(event.focused_entity)
                && tags.tags().contains_key("ui_action")
            {
                editable.editor_mut().set_text(&input.reported);
            }
        }
        _ => {}
    }
}

/// An input that loses the keyboard reports what was typed.
pub(crate) fn leave_text_input(
    event: On<bevy::input_focus::FocusLost>,
    mut inputs: Query<(&mut RuntimeUiTextInput, &mut EditableText, &Tags)>,
    mut writer: controls::FieldWriter,
) {
    report_text_input(event.entity, &mut inputs, &mut writer);
}

fn report_text_input(
    entity: Entity,
    inputs: &mut Query<(&mut RuntimeUiTextInput, &mut EditableText, &Tags)>,
    writer: &mut controls::FieldWriter,
) {
    let Ok((mut input, editable, tags)) = inputs.get_mut(entity) else {
        return;
    };
    let text = editable.value().to_string();
    if !tags.tags().contains_key("ui_action") || text == input.reported {
        return;
    }
    input.reported.clone_from(&text);
    writer.store(entity, &text);
    writer.report(entity, "value", HookValue::str(text));
}

/// Publish whether retained UI owns the keyboard. A pointer press focuses any
/// control with a `TabIndex`, including buttons; only an editable text field, an
/// open menu or keyboard-navigated focus (the visible focus indicator) takes the
/// keys away from the scene and the controlled vehicle.
pub(crate) fn publish_retained_ui_keyboard(
    focus: Res<bevy::input_focus::InputFocus>,
    visible: Res<bevy::input_focus::InputFocusVisible>,
    key_owners: Query<(), RuntimeUiKeyOwner>,
    system_layer: Res<system_layer::SystemLayer>,
    mut keyboard: ResMut<lunco_control_core::RetainedUiKeyboard>,
) {
    let captured = system_layer.is_open() || retained_ui_has_keys(&focus, &visible, &key_owners);
    keyboard.set_if_neq(lunco_control_core::RetainedUiKeyboard { captured });
}

/// Controls that own the keyboard however they were focused.
pub(crate) type RuntimeUiKeyOwner = Or<(
    With<bevy_ui_widgets::TextInput>,
    With<bevy_ui_widgets::MenuItem>,
    With<color::ColorArea>,
    With<chart_control::ChartPlot>,
    With<shortcut::RuntimeUiShortcutRecording>,
)>;

fn retained_ui_has_keys(
    focus: &bevy::input_focus::InputFocus,
    visible: &bevy::input_focus::InputFocusVisible,
    key_owners: &Query<(), RuntimeUiKeyOwner>,
) -> bool {
    focus
        .get()
        .is_some_and(|entity| visible.0 || key_owners.contains(entity))
}

/// Give every key press to one UI. egui reads its own copy of the window's
/// keys, so a Tab that moves the retained focus would also move egui's, and a
/// typed character would reach both. Shortcuts with a command modifier stay
/// with egui, which owns the application menus, unless a shortcut is recorded.
pub(crate) fn keep_retained_ui_keys_from_egui(
    focus: Res<bevy::input_focus::InputFocus>,
    visible: Res<bevy::input_focus::InputFocusVisible>,
    key_owners: Query<(), RuntimeUiKeyOwner>,
    recording: Query<(), With<shortcut::RuntimeUiShortcutRecording>>,
    system_layer: Res<system_layer::SystemLayer>,
    mut contexts: Query<
        (&mut bevy_egui::EguiInput, &mut bevy_egui::EguiContext),
        With<PrimaryEguiContext>,
    >,
) {
    let system = system_layer.is_open();
    if !system && !retained_ui_has_keys(&focus, &visible, &key_owners) {
        return;
    }
    for (mut input, mut context) in &mut contexts {
        if !system && context.get_mut().egui_wants_keyboard_input() {
            continue;
        }
        input.0.events.retain(|event| match event {
            egui::Event::Key { modifiers, .. } => {
                !system
                    && recording.is_empty()
                    && (modifiers.ctrl || modifiers.command || modifiers.alt)
            }
            egui::Event::Text(_) => false,
            egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_) => {
                !system && recording.is_empty()
            }
            _ => true,
        });
    }
}

/// HUI 0.8 compiles template properties on custom nodes but leaves dynamic
/// `tag:*` attributes unresolved. Standard HTML `<input>` is a custom node in
/// HUI, so collection-backed field names and tab indices would otherwise stay
/// literal and never become editable form controls. Re-run HUI's normal node
/// compiler when an input mounts or its owning collection row changes.
pub(crate) fn resolve_runtime_ui_html_input_attributes(
    mut commands: Commands,
    inputs: Query<Entity, With<RuntimeUiHtmlInput>>,
    uncompiled_inputs: Query<
        Entity,
        (
            With<RuntimeUiHtmlInput>,
            Without<RuntimeUiHtmlInputAttributesCompiled>,
        ),
    >,
    changed_rows: Query<
        Entity,
        (
            With<RuntimeUiCollectionRow>,
            Or<(Added<TemplateProperties>, Changed<TemplateProperties>)>,
        ),
    >,
    row_entities: Query<Entity, With<RuntimeUiCollectionRow>>,
    parents: Query<&ChildOf>,
) {
    let changed_rows = changed_rows.iter().collect::<HashSet<_>>();
    let mut targets = uncompiled_inputs.iter().collect::<HashSet<_>>();
    if !changed_rows.is_empty() {
        for input in &inputs {
            let mut current = input;
            while let Ok(parent) = parents.get(current) {
                current = parent.parent();
                if row_entities.get(current).is_ok() {
                    if changed_rows.contains(&current) {
                        targets.insert(input);
                    }
                    break;
                }
            }
        }
    }

    for entity in targets {
        commands.queue(move |world: &mut World| {
            if let Some(style) = world
                .get::<RuntimeUiTemplateStyle>(entity)
                .map(|style| style.0.clone())
            {
                world
                    .entity_mut(entity)
                    .insert(style)
                    .remove::<RuntimeUiTemplateStyle>();
            }
            // HUI gives each custom `<input>` an isolated property map that
            // contains its own static attributes (such as `type`). Dynamic
            // field tags belong to the collection row's context, so compile
            // them against that scope and then restore the input's attributes.
            let own_properties = world.get::<TemplateProperties>(entity).cloned();
            world.entity_mut(entity).remove::<TemplateProperties>();
            world.trigger(CompileNodeEvent { entity });
            if let Some(own_properties) = own_properties {
                world.entity_mut(entity).insert(own_properties);
            }
            world
                .entity_mut(entity)
                .insert(RuntimeUiHtmlInputAttributesCompiled);
        });
    }
}
