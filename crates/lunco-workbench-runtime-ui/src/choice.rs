//! `<choice>`: a segmented choice for Twin-authored surfaces.
//!
//! A choice is a form field whose options come from a published data source,
//! like `<select>`, but every option is drawn inline so the current one is
//! always visible. A source with two rows makes an on/off toggle:
//!
//! ```html
//! <choice tag:ui_form="farm" tag:ui_field="mode" tag:ui_source="modes"
//!         tag:ui_action="farm.mode"/>
//! ```
//!
//! Source rows carry `key` and `label`. Pressing an option stores its key as the
//! field's form value and, when `ui_action` is set, emits that action with the
//! choice's tags, `key` and the form's fields, through the same path as a
//! select. Classes: `choice`, `choice-option`, `choice-option-label`,
//! `selected` on the stored option, and `choice-empty` for the `ui_empty` text
//! shown while the source has no rows.

use super::select::{ChoiceOwner, RuntimeUiSelectOption, choose, options};
use super::*;
use bevy::picking::events::PointerPress;

#[derive(Component)]
pub(super) struct RuntimeUiHtmlChoice;

/// What a choice draws: its rows, the stored key and the empty text.
#[derive(Clone, PartialEq)]
struct ChoiceView {
    rows: Vec<(String, String)>,
    value: Option<String>,
    empty: String,
}

/// The drawn view and the option nodes that show it. Options are rebuilt only
/// when the rows, the stored key or the empty text change.
#[derive(Component)]
struct ChoiceShown {
    view: ChoiceView,
    nodes: Vec<Entity>,
}

pub(super) fn install(app: &mut App) {
    app.world_mut()
        .resource_mut::<bevy_hui::prelude::ComponentBindings>()
        .register("choice", |mut entity| {
            entity.insert((
                Node::default(),
                HtmlStyle::default(),
                // Choices compile their tags the way inputs do.
                RuntimeUiHtmlInput,
                RuntimeUiHtmlChoice,
            ));
        });
    app.add_systems(
        Update,
        sync_choices
            .after(resolve_runtime_ui_html_input_attributes)
            .after(sync_runtime_ui_html_classes)
            .before(bevy_hui::HuiSystems::Style),
    );
}

fn choice_view(
    tags: &bevy::platform::collections::HashMap<String, String>,
    forms: &RuntimeUiForms,
    namespace: &str,
) -> ChoiceView {
    let rows = options(
        tags.get("ui_source")
            .and_then(|source| forms.published_rows(namespace, source)),
    );
    let value = tags
        .get("ui_form")
        .zip(tags.get("ui_field"))
        .and_then(|(form, field)| forms.forms.get(form)?.values.get(field))
        .cloned();
    let empty = tags
        .get("ui_empty")
        .cloned()
        .unwrap_or_else(|| "Nothing to choose yet".to_owned());
    ChoiceView { rows, value, empty }
}

fn sync_choices(
    mut commands: Commands,
    choices: Query<(Entity, &Tags, Option<&ChoiceShown>), With<RuntimeUiHtmlChoice>>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    forms: Res<RuntimeUiForms>,
) {
    for (entity, tags, shown) in &choices {
        let tags = tags.tags();
        if !tags.contains_key("ui_source") {
            continue;
        }
        let Some(root) = runtime_ui_surface_ancestor(entity, &roots, &parents) else {
            continue;
        };
        let Ok((_, surface)) = roots.get(root) else {
            continue;
        };
        let view = choice_view(tags, &forms, &surface.namespace);
        if shown.is_some_and(|shown| shown.view == view) {
            continue;
        }
        for node in shown.into_iter().flat_map(|shown| &shown.nodes) {
            commands.entity(*node).try_despawn();
        }
        let nodes = if view.rows.is_empty() {
            vec![
                commands
                    .spawn((
                        Node::default(),
                        Text::new(view.empty.clone()),
                        ClassList::new("choice-empty"),
                        Pickable::IGNORE,
                        ChildOf(entity),
                    ))
                    .id(),
            ]
        } else {
            view.rows
                .iter()
                .map(|(key, label)| spawn_option(&mut commands, entity, key, label, &view))
                .collect()
        };
        // Keep the authored classes beside the element's own.
        let classes = match tags.get("class") {
            Some(classes) => format!("{classes} choice"),
            None => "choice".to_owned(),
        };
        commands
            .entity(entity)
            .insert((ChoiceShown { view, nodes }, ClassList::new(&classes)));
    }
}

fn spawn_option(
    commands: &mut Commands,
    choice: Entity,
    key: &str,
    label: &str,
    view: &ChoiceView,
) -> Entity {
    let classes = if view.value.as_deref() == Some(key) {
        "choice-option selected"
    } else {
        "choice-option"
    };
    let key = key.to_owned();
    commands
        .spawn((
            Node {
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                ..default()
            },
            ClassList::new(classes),
            Pickable::default(),
            RuntimeUiSelectOption,
            ChildOf(choice),
        ))
        .with_child((
            Node::default(),
            Text::new(label),
            ClassList::new("choice-option-label"),
            Pickable::IGNORE,
        ))
        .observe(
            move |mut press: On<PointerPress>,
                  mut commands: Commands,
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
                choose(
                    &mut commands,
                    &tags,
                    &mut forms,
                    ChoiceOwner::find(choice, &roots, &parents),
                    diagnostics.as_deref_mut(),
                    choice,
                    &key,
                    RuntimeUiActionScope::capture(workspace.as_deref(), scene.as_deref()),
                );
            },
        )
        .id()
}
