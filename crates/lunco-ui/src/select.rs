//! `<select>`: a form field whose choices come from a data source.
//!
//! ```html
//! <select tag:ui_form="farm" tag:ui_field="block" tag:ui_source="blocks"
//!         tag:ui_action="farm.pick" tag:ui_placeholder="Choose a block"/>
//! ```
//!
//! Source rows carry `key` and `label`; a row whose `disabled` is `true` is
//! shown but cannot be chosen. `tag:ui_list` offers only the rows whose `list`
//! field names it. Choosing a row stores its key as the field's form
//! value and, when `ui_action` is set, emits that action with the select's tags,
//! `key` and the form's fields. The list opens and takes keys as a `<menu>`
//! does. Classes: `select`, `select-label`, `select-chevron`, `select-popup`,
//! `select-option`, `select-option-label`, `selected` on the stored option,
//! `focused` on the one the keyboard is on, and `disabled`.

use super::controls::*;
use super::menu::{MenuRow, menu_rows, popup_rows, spawn_item};
use super::popup::PopupHost;
use super::*;
use bevy::ui::InteractionDisabled;
use bevy_ui_widgets::{Activate, MenuButton, MenuEvent};

#[derive(Component, Default)]
pub(super) struct RuntimeUiHtmlSelect;

/// The nodes and state a select shows.
#[derive(Component)]
struct SelectShown {
    label: Entity,
    text: String,
    /// What the text was found from: the publication of the rows and the key.
    published: u64,
    value: Option<String>,
}

pub(super) fn install(app: &mut App) {
    register_element::<RuntimeUiHtmlSelect>(app, "select");
    app.add_systems(
        Update,
        draw_selects
            .after(resolve_runtime_ui_html_input_attributes)
            .after(sync_runtime_ui_html_classes)
            .before(bevy_hui::HuiSystems::Style),
    );
}

fn chosen_label(rows: &[MenuRow], value: Option<&str>) -> Option<String> {
    let value = value?;
    rows.iter()
        .find(|row| row.key == value)
        .map(|row| row.label.clone())
}

fn draw_selects(
    mut commands: Commands,
    selects: Query<
        (Entity, Ref<Tags>, Option<&SelectShown>),
        (
            With<RuntimeUiHtmlSelect>,
            With<RuntimeUiHtmlInputAttributesCompiled>,
        ),
    >,
    drawn: Query<(), With<Text>>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    sources: SurfaceRows,
    mut faults: ControlFaults,
) {
    for (entity, tags, shown) in &selects {
        let kept = shown.filter(|shown| drawn.contains(shown.label));
        let redraw = kept.is_none() || tags.is_changed();
        if !redraw && !sources.is_changed() {
            continue;
        }
        let source = runtime_ui_surface_ancestor(entity, &roots, &parents)
            .and_then(|root| roots.get(root).ok())
            .and_then(|(_, surface)| Some((&surface.namespace, tags.tags().get("ui_source")?)));
        let published = source.map_or(0, |(namespace, source)| sources.revision(namespace, source));
        let value = stored_value(&tags, &sources.forms);
        if !redraw
            && kept.is_some_and(|shown| {
                shown.published == published && shown.value.as_deref() == value
            })
        {
            continue;
        }
        let rows = source.and_then(|(namespace, source)| sources.get(namespace, source));
        let list = tags.tags().get("ui_list").map(String::as_str);
        let text = chosen_label(&menu_rows(rows, list), value)
            .or_else(|| tags.tags().get("ui_placeholder").cloned())
            .unwrap_or_else(|| "Choose".to_owned());
        let value = value.map(str::to_owned);
        if let Some(shown) = kept.filter(|shown| !redraw && shown.text == text) {
            commands.entity(entity).insert(SelectShown {
                label: shown.label,
                text,
                published,
                value,
            });
            continue;
        }
        let label = match kept {
            Some(shown) => shown.label,
            None => {
                commands.entity(entity).despawn_related::<Children>();
                draw_parts(&mut commands, entity)
            }
        };
        commands.entity(label).insert(Text::new(text.clone()));
        let fault = field_fault(&tags).or_else(|| {
            (!tags.tags().contains_key("ui_source")).then(|| "it needs tag:ui_source".to_owned())
        });
        faults.set(entity, &tags, "select", fault.as_deref());
        let name = tags
            .tags()
            .get("aria_label")
            .cloned()
            .unwrap_or_else(|| text.clone());
        let mut control = commands.entity(entity);
        if shown.is_none() {
            control
                .insert((MenuButton, Pickable::default()))
                .observe(drive_select);
        }
        if fault.is_some() {
            control.insert(InteractionDisabled);
        } else {
            control.remove::<InteractionDisabled>();
        }
        let mut node = accesskit::Node::new(accesskit::Role::ComboBox);
        node.set_value(text.clone());
        control.insert((
            control_classes(&tags, "select"),
            control_focus(&tags, node, &name),
            RuntimeUiControl {
                kind: ControlKind::Select,
                label: name,
                text: text.clone(),
            },
            SelectShown {
                label,
                text,
                published,
                value,
            },
        ));
    }
}

/// Draw the label and the chevron. Returns the label. A box around the label
/// cuts a value longer than the select; a node does not clip its own text.
fn draw_parts(commands: &mut Commands, select: Entity) -> Entity {
    let clip = commands
        .spawn((
            Node {
                min_width: px(0),
                flex_shrink: 1.0,
                overflow: Overflow::clip(),
                ..default()
            },
            Pickable::IGNORE,
            ChildOf(select),
        ))
        .id();
    let label = commands
        .spawn((
            Node {
                flex_shrink: 0.0,
                ..default()
            },
            ClassList::new("select-label"),
            Pickable::IGNORE,
            ChildOf(clip),
        ))
        .id();
    // Two borders of a turned square; the surface fonts have no arrow glyph.
    commands.spawn((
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
        ChildOf(select),
    ));
    label
}

/// Open and close the list as the select, its popup and its options ask.
fn drive_select(
    mut event: On<MenuEvent>,
    mut commands: Commands,
    selects: Query<&Tags, With<RuntimeUiHtmlSelect>>,
    mut host: PopupHost,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    sources: SurfaceRows,
) {
    let select = event.source;
    let Ok(tags) = selects.get(select) else {
        return;
    };
    event.propagate(false);
    let Some(popup) = host.drive(select, event.action, "select-popup") else {
        return;
    };
    let popup = commands.spawn(popup).id();
    // The list is at least as wide as the field.
    commands
        .entity(popup)
        .entry::<Node>()
        .and_modify(|mut node| node.min_width = percent(100));
    let value = stored_value(tags, &sources.forms).map(str::to_owned);
    for row in popup_rows(select, tags, None, &roots, &parents, &sources) {
        let classes = match (row.enabled, value.as_deref() == Some(&row.key)) {
            (true, false) => "select-option",
            (true, true) => "select-option selected",
            (false, _) => "select-option disabled",
        };
        let key = row.key.clone();
        let enabled = row.enabled;
        let mut item = spawn_item(&mut commands, popup, row, classes, "select-option-label");
        if enabled {
            item.observe(move |_: On<Activate>, mut writer: FieldWriter| {
                writer.store(select, &key);
                writer.report(select, "key", HookValue::str(key.clone()));
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_select_shows_the_label_of_its_stored_key() {
        let row = |key: &str, label: &str| MenuRow {
            key: key.to_owned(),
            label: label.to_owned(),
            enabled: true,
            opens: None,
        };
        let rows = [row("a", "Block A"), row("b", "Block B")];
        assert_eq!(chosen_label(&rows, Some("b")).as_deref(), Some("Block B"));
        assert_eq!(chosen_label(&rows, Some("gone")), None);
        assert_eq!(chosen_label(&rows, None), None);
    }
}
