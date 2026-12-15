//! `<select>` for Twin-authored surfaces.
//!
//! A select is a form field whose choices come from a published data source. It
//! is drawn with the same retained nodes as the rest of the surface, so the
//! surface's stylesheet styles it:
//!
//! ```html
//! <select tag:ui_form="farm" tag:ui_field="block" tag:ui_source="blocks"
//!         tag:ui_action="farm.pick" tag:ui_placeholder="Choose a block"/>
//! ```
//!
//! Source rows carry `key` and `label`. Choosing a row stores its key as the
//! field's form value and, when `ui_action` is set, emits that action with the
//! select's tags, `key` and the form's fields. Classes: `select`,
//! `select-label`, `select-chevron`, `select-popup`, `select-option`, and
//! `selected` on the chosen option.

use super::*;
use bevy::picking::events::PointerPress;

const POPUP_MAX_HEIGHT: f32 = 320.0;
const OPTION_HEIGHT: f32 = 40.0;
const POPUP_Z: i32 = 9000;

#[derive(Component)]
pub(super) struct RuntimeUiHtmlSelect;

/// One choosable row of an open select list.
#[derive(Component)]
pub(super) struct RuntimeUiSelectOption;

/// The nodes a select owns once attached.
#[derive(Component)]
struct SelectParts {
    label: Entity,
    chevron: Entity,
}

/// Root of an open list; `backdrop` catches presses outside it.
#[derive(Component)]
struct SelectPopup {
    select: Entity,
    backdrop: Entity,
}

pub(super) fn install(app: &mut App) {
    app.world_mut()
        .resource_mut::<bevy_hui::prelude::ComponentBindings>()
        .register("select", |mut entity| {
            entity.insert((
                Node::default(),
                HtmlStyle::default(),
                // Selects compile their tags the way inputs do.
                RuntimeUiHtmlInput,
                RuntimeUiHtmlSelect,
            ));
        });
    app.add_systems(
        Update,
        (
            attach_selects
                .after(resolve_runtime_ui_html_input_attributes)
                .after(sync_runtime_ui_html_classes)
                .before(bevy_hui::HuiSystems::Style),
            sync_select_labels.after(attach_selects),
            close_select_popups,
        ),
    );
}

/// `(key, label)` of every usable row, in published order.
pub(super) fn options(rows: Option<&[ExposureValue]>) -> Vec<(String, String)> {
    rows.unwrap_or_default()
        .iter()
        .filter_map(|row| {
            let fields = collection_item_fields(row, "key")?;
            let field = |name: &str| {
                fields
                    .iter()
                    .find(|(field, _)| field == name)
                    .map(|(_, value)| value.clone())
            };
            Some((field("key")?, field("label")?))
        })
        .collect()
}

fn chosen_label<'a>(options: &'a [(String, String)], value: Option<&str>) -> Option<&'a str> {
    let value = value?;
    options
        .iter()
        .find(|(key, _)| key == value)
        .map(|(_, label)| label.as_str())
}

fn attach_selects(
    mut commands: Commands,
    selects: Query<(Entity, &Tags, Option<&SelectParts>), With<RuntimeUiHtmlSelect>>,
    existing: Query<(), With<Text>>,
) {
    for (entity, tags, parts) in &selects {
        if !tags.tags().contains_key("ui_source")
            || parts.is_some_and(|parts| existing.contains(parts.label))
        {
            continue;
        }
        if let Some(parts) = parts {
            commands.entity(parts.chevron).try_despawn();
        }
        let label = commands
            .spawn((
                Node::default(),
                Text::new(""),
                ClassList::new("select-label"),
                Pickable::IGNORE,
                ChildOf(entity),
            ))
            .id();
        // Two borders of a turned square; the surface fonts have no arrow glyph.
        let chevron = commands
            .spawn((
                Node {
                    width: px(9),
                    height: px(9),
                    flex_shrink: 0.0,
                    margin: UiRect::horizontal(px(4)),
                    border: UiRect {
                        right: px(2),
                        bottom: px(2),
                        ..default()
                    },
                    ..default()
                },
                UiTransform::from_rotation(Rot2::degrees(45.0)),
                BorderColor::all(Color::WHITE),
                ClassList::new("select-chevron"),
                Pickable::IGNORE,
                ChildOf(entity),
            ))
            .id();
        let first = parts.is_none();
        // Keep the authored classes beside the element's own.
        let classes = match tags.tags().get("class") {
            Some(classes) => format!("{classes} select"),
            None => "select".to_owned(),
        };
        commands
            .entity(entity)
            .insert((SelectParts { label, chevron }, ClassList::new(&classes)))
            .insert(Pickable::default());
        if first {
            commands.entity(entity).observe(toggle_select);
        }
    }
}

fn sync_select_labels(
    selects: Query<(Entity, &Tags, &SelectParts)>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    forms: Res<RuntimeUiForms>,
    mut texts: Query<&mut Text>,
) {
    for (entity, tags, parts) in &selects {
        let tags = tags.tags();
        let Some(root) = runtime_ui_surface_ancestor(entity, &roots, &parents) else {
            continue;
        };
        let Ok((_, surface)) = roots.get(root) else {
            continue;
        };
        let rows = tags
            .get("ui_source")
            .and_then(|source| forms.published_rows(&surface.namespace, source));
        let value = tags
            .get("ui_form")
            .zip(tags.get("ui_field"))
            .and_then(|(form, field)| forms.forms.get(form)?.values.get(field));
        let options = options(rows);
        let shown = chosen_label(&options, value.map(String::as_str))
            .or_else(|| tags.get("ui_placeholder").map(String::as_str))
            .unwrap_or("Choose");
        if let Ok(mut text) = texts.get_mut(parts.label)
            && text.0 != shown
        {
            text.0 = shown.to_owned();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn toggle_select(
    mut press: On<PointerPress>,
    mut commands: Commands,
    selects: Query<(&Tags, &ComputedNode, &UiGlobalTransform)>,
    boxes: Query<(&ComputedNode, &UiGlobalTransform)>,
    popups: Query<(Entity, &SelectPopup)>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    forms: Res<RuntimeUiForms>,
    theme: Option<Res<lunco_theme::Theme>>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let select = press.entity;
    let mut was_open = false;
    for (entity, popup) in &popups {
        was_open |= popup.select == select;
        commands.entity(popup.backdrop).try_despawn();
        commands.entity(entity).try_despawn();
    }
    if was_open {
        return;
    }
    let Ok((tags, node, transform)) = selects.get(select) else {
        return;
    };
    let Some(root) = runtime_ui_surface_ancestor(select, &roots, &parents) else {
        return;
    };
    let (Ok((_, surface)), Ok((root_node, root_transform))) = (roots.get(root), boxes.get(root))
    else {
        return;
    };
    let tags = tags.tags();
    let options = options(
        tags.get("ui_source")
            .and_then(|source| forms.published_rows(&surface.namespace, source)),
    );
    let value = tags
        .get("ui_form")
        .zip(tags.get("ui_field"))
        .and_then(|(form, field)| forms.forms.get(form)?.values.get(field));

    // The list is a child of the surface root, so no scrolling card clips it.
    let scale = node.inverse_scale_factor;
    let origin = root_transform.translation - root_node.size / 2.0;
    let top_left = transform.translation - node.size / 2.0 - origin;
    let width = node.size.x * scale;
    let below = (top_left.y + node.size.y) * scale + 4.0;
    let height = (options.len().max(1) as f32 * OPTION_HEIGHT + 10.0).min(POPUP_MAX_HEIGHT);
    let top = if below + height <= root_node.size.y * scale {
        below
    } else {
        (top_left.y * scale - height - 4.0).max(0.0)
    };

    let default_theme;
    let theme = match theme.as_deref() {
        Some(theme) => theme,
        None => {
            default_theme = lunco_theme::Theme::default();
            &default_theme
        }
    };
    let color = |c: egui::Color32| Color::srgba_u8(c.r(), c.g(), c.b(), c.a());

    let backdrop = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
                ..default()
            },
            GlobalZIndex(POPUP_Z),
            Pickable::default(),
            ChildOf(root),
        ))
        .observe(close_on_backdrop)
        .id();
    let popup = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(top_left.x * scale),
                top: px(top),
                width: px(width),
                max_height: px(POPUP_MAX_HEIGHT),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::scroll_y(),
                padding: UiRect::all(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(theme.rounding.button)),
                ..default()
            },
            BackgroundColor(color(theme.tokens.surface_raised)),
            BorderColor::all(color(theme.tokens.surface_raised_border)),
            ClassList::new("select-popup"),
            GlobalZIndex(POPUP_Z + 1),
            ScrollPosition::default(),
            bevy_ui_widgets::ScrollArea,
            Pickable::default(),
            SelectPopup { select, backdrop },
            ChildOf(root),
        ))
        .id();
    let empty = options.is_empty();
    let rows = if empty {
        let text = tags
            .get("ui_empty")
            .cloned()
            .unwrap_or_else(|| "Nothing to choose yet".to_owned());
        vec![(String::new(), text)]
    } else {
        options
    };
    for (key, label) in rows {
        let selected = !empty && value == Some(&key);
        let classes = if selected {
            "select-option selected"
        } else {
            "select-option"
        };
        let option = commands
            .spawn((
                Node {
                    align_items: AlignItems::Center,
                    min_height: px(OPTION_HEIGHT),
                    flex_shrink: 0.0,
                    padding: UiRect::horizontal(px(12)),
                    ..default()
                },
                ClassList::new(classes),
                Pickable::default(),
                RuntimeUiSelectOption,
                ChildOf(popup),
            ))
            .with_child((
                Node::default(),
                Text::new(label),
                ClassList::new("select-option-label"),
                Pickable::IGNORE,
            ))
            .id();
        if !empty {
            commands.entity(option).observe(
                move |mut press: On<PointerPress>,
                      mut commands: Commands,
                      popups: Query<(Entity, &SelectPopup)>,
                      tags: Query<&Tags>,
                      mut forms: ResMut<RuntimeUiForms>,
                      roots: Query<(Entity, &RuntimeUiSurface)>,
                      parents: Query<&ChildOf>,
                      mut diagnostics: Option<ResMut<RuntimeUiDiagnostics>>,
                      workspace: Option<Res<WorkspaceResource>>,
                      scene: Option<Res<lunco_core::SceneTransitionCoordinator>>| {
                    if press.button != PointerButton::Primary {
                        return;
                    }
                    press.propagate(false);
                    for (entity, popup) in &popups {
                        commands.entity(popup.backdrop).try_despawn();
                        commands.entity(entity).try_despawn();
                    }
                    choose(
                        &mut commands,
                        &tags,
                        &mut forms,
                        ChoiceOwner::find(select, &roots, &parents),
                        diagnostics.as_deref_mut(),
                        select,
                        &key,
                        RuntimeUiActionScope::capture(workspace.as_deref(), scene.as_deref()),
                    );
                },
            );
        }
    }
}

/// The surface id and manifest file a select or choice belongs to, named by
/// its diagnostics.
pub(super) struct ChoiceOwner {
    surface: String,
    file: String,
}

impl ChoiceOwner {
    pub(super) fn find(
        control: Entity,
        roots: &Query<(Entity, &RuntimeUiSurface)>,
        parents: &Query<&ChildOf>,
    ) -> Option<Self> {
        let root = runtime_ui_surface_ancestor(control, roots, parents)?;
        let (_, surface) = roots.get(root).ok()?;
        Some(Self {
            surface: surface.layout_id.clone(),
            file: surface.source.clone(),
        })
    }
}

/// Store the chosen key in the form and report it through the authored action.
/// A form the Twin has not published drops the value and raises a
/// `form-missing` diagnostic, withdrawn when the form is published.
#[allow(clippy::too_many_arguments)]
pub(super) fn choose(
    commands: &mut Commands,
    tags: &Query<&Tags>,
    forms: &mut RuntimeUiForms,
    owner: Option<ChoiceOwner>,
    diagnostics: Option<&mut RuntimeUiDiagnostics>,
    select: Entity,
    key: &str,
    scope: RuntimeUiActionScope,
) {
    let Ok(tags) = tags.get(select) else {
        return;
    };
    let values = tags.tags();
    let mut missing = None;
    let form_values =
        values
            .get("ui_form")
            .zip(values.get("ui_field"))
            .and_then(|(form_id, field)| {
                let Some(form) = forms.forms.get_mut(form_id) else {
                    missing = Some((form_id.clone(), field.clone()));
                    return None;
                };
                form.values.insert(field.clone(), key.to_owned());
                Some(form.values.clone())
            });
    if let (Some((form_id, field)), Some(owner), Some(diagnostics)) = (missing, owner, diagnostics)
    {
        diagnostics.report(RuntimeUiDiagnostic {
            surface: owner.surface,
            kind: RuntimeUiDiagnosticKind::FormMissing,
            file: owner.file,
            subject: format!("form:{form_id}"),
            reason: format!(
                "the choice `{key}` for `{field}` was not stored: the Twin has not published \
                 form `{form_id}` with SetRuntimeUiFormValues"
            ),
        });
    }
    let Some(action) = values.get("ui_action") else {
        return;
    };
    let mut parameters = runtime_ui_action_parameters(tags, form_values.as_ref());
    if let HookValue::Map(fields) = &mut parameters {
        fields.push(("key".to_owned(), HookValue::str(key)));
    }
    commands.trigger(RuntimeUiAction {
        scope,
        action: action.clone(),
        parameters,
        source: select,
    });
}

fn close_on_backdrop(
    mut press: On<PointerPress>,
    mut commands: Commands,
    popups: Query<(Entity, &SelectPopup)>,
) {
    press.propagate(false);
    for (entity, popup) in &popups {
        commands.entity(popup.backdrop).try_despawn();
        commands.entity(entity).try_despawn();
    }
}

/// Escape, or a select that is gone or hidden, closes its list.
fn close_select_popups(
    mut commands: Commands,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    popups: Query<(Entity, &SelectPopup)>,
    selects: Query<&InheritedVisibility, With<RuntimeUiHtmlSelect>>,
) {
    let escape = keys.is_some_and(|keys| keys.just_pressed(KeyCode::Escape));
    for (entity, popup) in &popups {
        let shown = selects
            .get(popup.select)
            .is_ok_and(|visibility| visibility.get());
        if escape || !shown {
            commands.entity(popup.backdrop).try_despawn();
            commands.entity(entity).try_despawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, label: &str) -> ExposureValue {
        ExposureValue::Map(vec![
            ("key".to_owned(), ExposureValue::Text(key.to_owned())),
            ("label".to_owned(), ExposureValue::Text(label.to_owned())),
        ])
    }

    #[test]
    fn a_select_shows_the_label_of_its_stored_key() {
        let rows = [row("a", "Block A"), row("b", "Block B")];
        let options = options(Some(&rows));
        assert_eq!(chosen_label(&options, Some("b")), Some("Block B"));
        assert_eq!(chosen_label(&options, Some("gone")), None);
        assert_eq!(chosen_label(&options, None), None);
    }
}
