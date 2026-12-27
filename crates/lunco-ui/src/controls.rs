//! What the form controls share: storing a field value, reporting it to the
//! Twin, naming a control for tests and assistive technology, and keyboard focus.

use super::*;
use bevy::a11y::AccessibilityNode;
use bevy::ecs::system::SystemParam;
use bevy::input_focus::{InputFocus, InputFocusVisible};

/// The kind of a drawn control, as the UI test commands list it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ControlKind {
    Checkbox,
    Slider,
    Select,
    Menu,
    MenuItem,
    Button,
    Chart,
    Color,
    Code,
}

/// A control that takes keyboard focus and handles its own keys.
#[derive(Component, Clone, Debug, PartialEq)]
pub(super) struct RuntimeUiControl {
    pub(super) kind: ControlKind,
    pub(super) label: String,
    /// The value or text the control shows.
    pub(super) text: String,
}

/// The id and label by which the UI test commands find one part of a control
/// that has several.
#[derive(Component)]
pub(super) struct RuntimeUiPartName {
    pub(super) id: String,
    pub(super) label: String,
}

/// Stores a control's value in its form and reports it through the authored
/// action.
#[derive(SystemParam)]
pub(super) struct FieldWriter<'w, 's> {
    commands: Commands<'w, 's>,
    tags: Query<'w, 's, &'static Tags>,
    forms: ResMut<'w, RuntimeUiForms>,
    roots: Query<'w, 's, (Entity, &'static RuntimeUiSurface)>,
    parents: Query<'w, 's, &'static ChildOf>,
    diagnostics: Option<ResMut<'w, RuntimeUiDiagnostics>>,
    workspace: Option<Res<'w, WorkspaceResource>>,
    scene: Option<Res<'w, lunco_core::SceneTransitionCoordinator>>,
    exposures: Option<Res<'w, EngineExposures>>,
    catalog: Option<Res<'w, RuntimeUiCommandCatalog>>,
}

impl FieldWriter<'_, '_> {
    /// Store `value` in the control's form field and show it in the text inputs
    /// of that field. A form the Twin has not published drops the value and raises a `form-missing` diagnostic,
    /// withdrawn when the form is published. Returns whether it was stored.
    pub(super) fn store(&mut self, control: Entity, value: &str) -> bool {
        let Ok(tags) = self.tags.get(control) else {
            return false;
        };
        let Some((form_id, field)) = form_field(tags) else {
            return false;
        };
        if let Some(form) = self.forms.form_mut(form_id) {
            if form.values.get(field).map(String::as_str) != Some(value) {
                form.values.insert(field.to_owned(), value.to_owned());
                form.pending_fields.insert(field.to_owned());
            }
            form.held.insert(field.to_owned(), HeldField::new(false));
            return true;
        }
        if let Some(diagnostics) = &mut self.diagnostics
            && let Some(root) = runtime_ui_surface_ancestor(control, &self.roots, &self.parents)
            && let Ok((_, surface)) = self.roots.get(root)
        {
            diagnostics.report(RuntimeUiDiagnostic {
                surface: surface.layout_id.clone(),
                kind: RuntimeUiDiagnosticKind::FormMissing,
                file: surface.source.clone(),
                subject: format!("form:{form_id}"),
                reason: format!(
                    "the choice `{value}` for `{field}` was not stored: the Twin has not \
                     published form `{form_id}` with SetRuntimeUiFormValues"
                ),
            });
        }
        false
    }

    /// End a gesture: live values may replace the field's value again.
    pub(super) fn settle(&mut self, control: Entity) {
        if let Ok(tags) = self.tags.get(control)
            && let Some((form_id, field)) = form_field(tags)
            && let Some(form) = self.forms.form_mut(form_id)
            && let Some(held) = form.held.get_mut(field)
        {
            *held = HeldField::new(true);
        }
    }

    /// End a gesture and emit the control's `ui_action` or run its `ui_command`,
    /// if it has one, with its tags, the form's fields and one typed parameter.
    pub(super) fn report(&mut self, control: Entity, name: &str, value: HookValue) {
        self.report_fields(control, vec![(name.to_owned(), value)]);
    }

    /// Report the row with `key` that the user chose from the control's
    /// `ui_source`: its `key`, and its published fields as `choice`.
    pub(super) fn report_chosen(&mut self, control: Entity, key: &str) {
        let row = self.chosen_row(control, key).unwrap_or_default();
        let row = row
            .into_iter()
            .map(|(name, value)| (name, HookValue::str(value)));
        self.report_fields(
            control,
            vec![
                ("key".to_owned(), HookValue::str(key)),
                ("choice".to_owned(), HookValue::map(row)),
            ],
        );
    }

    fn chosen_row(&self, control: Entity, key: &str) -> Option<Vec<(String, String)>> {
        let source = self.tags.get(control).ok()?.tags().get("ui_source")?;
        let root = runtime_ui_surface_ancestor(control, &self.roots, &self.parents)?;
        let (_, surface) = self.roots.get(root).ok()?;
        let published = self.forms.published_rows(&surface.namespace, source);
        let rows = published.or_else(|| {
            let exposure = self.exposures.as_ref()?.surfaces.get(&surface.namespace)?;
            match exposure.properties.get(source)? {
                ExposureValue::Array(rows) => Some(rows.as_slice()),
                _ => None,
            }
        })?;
        rows.iter()
            .filter_map(|row| collection_item_fields(row, "key"))
            .find(|fields| {
                fields
                    .iter()
                    .any(|(name, value)| name == "key" && value == key)
            })
    }

    fn report_fields(&mut self, control: Entity, more: Vec<(String, HookValue)>) {
        self.settle(control);
        let Ok(tags) = self.tags.get(control) else {
            return;
        };
        let (action, command) = (tags.tags().get("ui_action"), tags.tags().get("ui_command"));
        if action.is_none() && command.is_none() {
            return;
        }
        let Some(root) = runtime_ui_surface_ancestor(control, &self.roots, &self.parents) else {
            return;
        };
        let Ok((_, surface)) = self.roots.get(root) else {
            return;
        };
        let scope = surface.action_scope(
            self.workspace.as_deref(),
            self.scene.as_deref(),
            self.exposures.as_deref(),
        );
        let form_values = form_field(tags)
            .and_then(|(form, _)| self.forms.form_in_scope(&scope, form))
            .map(|form| &form.values);
        let mut parameters = runtime_ui_action_parameters(tags, form_values);
        if let HookValue::Map(fields) = &mut parameters {
            fields.extend(more);
        }
        if let Some(command) = command {
            let parameters =
                commands::command_parameters(self.catalog.as_deref(), command, tags, &parameters);
            self.commands.trigger(RuntimeUiCommand {
                scope,
                command: command.clone(),
                parameters,
                source: control,
            });
        } else if let Some(action) = action {
            self.commands.trigger(RuntimeUiAction {
                scope,
                action: action.clone(),
                parameters,
                source: control,
            });
        }
    }
}

/// The form and field a control is authored for.
fn form_field(tags: &Tags) -> Option<(&str, &str)> {
    let tags = tags.tags();
    Some((
        tags.get("ui_form")?.as_str(),
        tags.get("ui_field")?.as_str(),
    ))
}

/// The value a control's field holds; `None` while the field is unset.
pub(super) fn stored_value<'a>(tags: &Tags, forms: &'a RuntimeUiForms) -> Option<&'a str> {
    let (form, field) = form_field(tags)?;
    forms
        .form(form)?
        .values
        .get(field)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
}

/// The element's own classes beside the authored ones.
pub(super) fn control_classes(tags: &Tags, own: &str) -> ClassList {
    match tags.tags().get("class") {
        Some(authored) => ClassList::new(&format!("{authored} {own}")),
        None => ClassList::new(own),
    }
}

/// Raise or withdraw the `control-invalid` diagnostic of one control.
#[derive(SystemParam)]
pub(super) struct ControlFaults<'w, 's> {
    roots: Query<'w, 's, (Entity, &'static RuntimeUiSurface)>,
    parents: Query<'w, 's, &'static ChildOf>,
    ids: Query<'w, 's, &'static UiId>,
    diagnostics: Option<ResMut<'w, RuntimeUiDiagnostics>>,
}

impl ControlFaults<'_, '_> {
    pub(super) fn set(&mut self, control: Entity, tags: &Tags, element: &str, fault: Option<&str>) {
        let Some(diagnostics) = &mut self.diagnostics else {
            return;
        };
        let Some(root) = runtime_ui_surface_ancestor(control, &self.roots, &self.parents) else {
            return;
        };
        let Ok((_, surface)) = self.roots.get(root) else {
            return;
        };
        let name = match (self.ids.get(control), form_field(tags)) {
            (Ok(id), _) => id.id().clone(),
            (_, Some((form, field))) => format!("{form}.{field}"),
            _ => element.to_owned(),
        };
        let subject = format!("control:{name}");
        let kind = RuntimeUiDiagnosticKind::ControlInvalid;
        match fault {
            Some(fault) => diagnostics.report(RuntimeUiDiagnostic {
                surface: surface.layout_id.clone(),
                kind,
                file: surface.source.clone(),
                subject,
                reason: format!("<{element}> `{name}` takes no input: {fault}"),
            }),
            None => diagnostics.resolve(&surface.layout_id, kind, &subject),
        }
    }
}

/// Why a control without a complete form field cannot work.
pub(super) fn field_fault(tags: &Tags) -> Option<String> {
    form_field(tags)
        .is_none()
        .then(|| "it needs both tag:ui_form and tag:ui_field".to_owned())
}

/// The accessibility node and tab order of a control.
pub(super) fn control_focus(
    tags: &Tags,
    mut node: accesskit::Node,
    label: &str,
) -> (
    AccessibilityNode,
    bevy::input_focus::tab_navigation::TabIndex,
) {
    if !label.is_empty() {
        node.set_label(label);
    }
    if let Some(description) = tags.tags().get("aria_description") {
        node.set_description(description.clone());
    }
    let index = tags
        .tags()
        .get("ui_tab_index")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    (
        AccessibilityNode(node),
        bevy::input_focus::tab_navigation::TabIndex(index),
    )
}

/// A control used with the pointer gives the keys back to the scene; one
/// reached with the keyboard keeps them.
pub(super) fn release_pointer_focus(focus: &mut InputFocus, visible: &InputFocusVisible) {
    if !visible.0 {
        focus.clear();
    }
}

/// An egui text field takes the keys, so a focused control lets go of them.
fn yield_focus_to_egui(
    mut contexts: Query<&mut bevy_egui::EguiContext, With<PrimaryEguiContext>>,
    controls: Query<(), With<RuntimeUiControl>>,
    mut focus: ResMut<InputFocus>,
) {
    if focus.get().is_some_and(|entity| controls.contains(entity))
        && contexts
            .single_mut()
            .is_ok_and(|mut context| context.get_mut().egui_wants_keyboard_input())
    {
        focus.clear();
    }
}

pub(super) fn install(app: &mut App) {
    macro_rules! widget_plugins {
        ($($plugin:path),+ $(,)?) => {$(
            if !app.is_plugin_added::<$plugin>() {
                app.add_plugins($plugin);
            }
        )+};
    }
    widget_plugins!(
        bevy_ui_widgets::ButtonPlugin,
        bevy_ui_widgets::CheckboxPlugin,
        bevy_ui_widgets::MenuPlugin,
        bevy_ui_widgets::SliderPlugin,
        bevy_ui_widgets::popover::PopoverPlugin,
    );
    app.add_systems(Update, yield_focus_to_egui);
    checkbox::install(app);
    slider::install(app);
    menu::install(app);
    select::install(app);
    number::install(app);
    color::install(app);
    popup::install(app);
    shortcut::install(app);
    tooltip::install(app);
    anchors::install(app);
    folds::install(app);
}

/// Bind `tag` to a control element whose tags compile the way inputs do.
pub(super) fn register_element<M: Component + Default>(app: &mut App, tag: &str) {
    app.world_mut()
        .resource_mut::<bevy_hui::prelude::ComponentBindings>()
        .register(tag, |mut entity| {
            entity.insert((
                Node::default(),
                HtmlStyle::default(),
                RuntimeUiHtmlInput,
                M::default(),
            ));
        });
}
