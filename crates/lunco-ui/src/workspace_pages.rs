//! Tabbed pages inside a workspace surface.

use super::*;

#[derive(Debug)]
pub(crate) struct RuntimeUiWorkspace {
    pub(crate) host: String,
    pub(crate) default_page: String,
    pub(crate) selection_setting: Option<String>,
    pub(crate) pages: Vec<RuntimeUiWorkspacePage>,
}

#[derive(Debug)]
pub(crate) struct RuntimeUiWorkspacePage {
    pub(crate) id: String,
    pub(crate) namespace: String,
    pub(crate) setting: Option<String>,
    pub(crate) setting_default: bool,
    pub(crate) bindings: HashMap<String, RuntimeUiBindingDefinition>,
    pub(crate) template: Handle<HtmlTemplate>,
    pub(crate) stylesheet: Handle<StyleSheet>,
    pub(crate) collections: Vec<RuntimeUiCollection>,
}

#[derive(Component, Debug)]
pub(crate) struct RuntimeUiWorkspacePageRoot {
    pub(crate) owner: Entity,
    pub(crate) page_id: String,
    pub(crate) namespace: String,
    pub(crate) bindings: HashMap<String, RuntimeUiBindingDefinition>,
    pub(crate) applied_revision: Option<u64>,
}

pub(crate) fn selected_workspace_page_id<'a>(
    page_ids: impl Iterator<Item = &'a str> + Clone,
    selection: Option<&str>,
    default_page: &'a str,
) -> String {
    let selected = selection
        .and_then(|selection| page_ids.clone().find(|page_id| *page_id == selection))
        .unwrap_or(default_page);
    selected.to_owned()
}

pub(crate) fn selected_workspace_page<'a>(
    workspace: &'a RuntimeUiWorkspace,
    twin: Option<&WorkspaceResource>,
) -> Option<&'a RuntimeUiWorkspacePage> {
    if let Some(setting) = &workspace.selection_setting {
        let selection = active_twin_setting_text(twin, setting);
        let page_id = selected_workspace_page_id(
            workspace.pages.iter().map(|page| page.id.as_str()),
            selection.as_deref(),
            &workspace.default_page,
        );
        return workspace.pages.iter().find(|page| page.id == page_id);
    }
    workspace
        .pages
        .iter()
        .find(|page| {
            page.setting
                .as_deref()
                .is_some_and(|setting| active_twin_setting_value(twin, setting) == Some(true))
        })
        .or_else(|| {
            workspace.pages.iter().find(|page| {
                page.setting.as_deref().is_some_and(|setting| {
                    active_twin_setting_value(twin, setting).is_none() && page.setting_default
                })
            })
        })
        .or_else(|| {
            workspace
                .pages
                .iter()
                .find(|page| page.id == workspace.default_page)
        })
}

pub(crate) fn selected_workspace_page_definition<'a>(
    workspace: &'a RuntimeUiWorkspaceDefinition,
    twin: Option<&WorkspaceResource>,
) -> Option<&'a RuntimeUiWorkspacePageDefinition> {
    if let Some(setting) = &workspace.selection_setting {
        let selection = active_twin_setting_text(twin, setting);
        let page_id = selected_workspace_page_id(
            workspace.pages.iter().map(|page| page.id.as_str()),
            selection.as_deref(),
            &workspace.default_page,
        );
        return workspace.pages.iter().find(|page| page.id == page_id);
    }
    workspace
        .pages
        .iter()
        .find(|page| {
            page.setting
                .as_deref()
                .is_some_and(|setting| active_twin_setting_value(twin, setting) == Some(true))
        })
        .or_else(|| {
            workspace.pages.iter().find(|page| {
                page.setting.as_deref().is_some_and(|setting| {
                    active_twin_setting_value(twin, setting).is_none() && page.setting_default
                })
            })
        })
        .or_else(|| {
            workspace
                .pages
                .iter()
                .find(|page| page.id == workspace.default_page)
        })
}

/// Resolve the Twin's authored route setting to one page before the retained
/// surface projects its current exposure. Rhai owns the meaning and exclusivity
/// of settings; this generic adapter only mounts the matching template.
pub(crate) fn sync_runtime_ui_workspace_selection(
    workspace: Option<Res<WorkspaceResource>>,
    mut roots: Query<&mut RuntimeUiSurface>,
) {
    for mut surface in &mut roots {
        let selected = surface.workspace.as_ref().and_then(|workspace_definition| {
            selected_workspace_page(workspace_definition, workspace.as_deref()).map(|page| {
                (
                    page.id.clone(),
                    page.namespace.clone(),
                    page.bindings.clone(),
                    page.collections.clone(),
                )
            })
        });
        let Some((page_id, namespace, bindings, collections)) = selected else {
            continue;
        };
        if surface.active_workspace_page.as_deref() == Some(page_id.as_str()) {
            continue;
        }
        surface.active_workspace_page = Some(page_id);
        surface.namespace = namespace;
        surface.bindings = bindings;
        surface.collections = collections;
        let base_collections = surface.base_collections.clone();
        surface.collections.extend(base_collections);
        surface.has_projected_exposure = false;
        surface.applied_revision = 0;
        surface.presentation_ready = false;
    }
}

/// Replace the selected page beneath the authored shell's stable HUI host.
/// The page entity owns the ordinary HUI template lifecycle; the draggable,
/// resizable root and its persisted layout identity remain unchanged.
pub(crate) fn mount_runtime_ui_workspace_page(
    theme: Option<Res<lunco_theme::Theme>>,
    mut commands: Commands,
    roots: Query<(Entity, &RuntimeUiSurface, &Visibility)>,
    ids: Query<(Entity, &UiId)>,
    parents: Query<&ChildOf>,
    page_roots: Query<(Entity, &RuntimeUiWorkspacePageRoot)>,
) {
    for (root, surface, visibility) in &roots {
        let Some(workspace) = surface.workspace.as_ref() else {
            continue;
        };
        let Some(page) = surface
            .active_workspace_page
            .as_deref()
            .and_then(|active| workspace.pages.iter().find(|page| page.id == active))
        else {
            continue;
        };
        let existing = page_roots
            .iter()
            .find(|(_, page_root)| page_root.owner == root);
        if existing
            .as_ref()
            .is_some_and(|(_, page_root)| page_root.page_id == page.id)
        {
            continue;
        }
        if let Some((entity, _)) = existing {
            commands
                .entity(entity)
                .despawn_related::<Children>()
                .try_despawn();
        }
        if !surface.mounted || !matches!(*visibility, Visibility::Visible) {
            continue;
        }
        let Some(host) = ids.iter().find_map(|(entity, id)| {
            (id.id() == &workspace.host
                && is_descendant_of_runtime_surface(entity, &HashSet::from([root]), &parents))
            .then_some(entity)
        }) else {
            continue;
        };
        commands.spawn((
            Node::default(),
            HtmlNode(page.template.clone()),
            Styled::new(page.stylesheet.clone()),
            themed_inline_style(theme.as_deref()),
            TemplateProperties::default(),
            RuntimeUiWorkspacePageRoot {
                owner: root,
                page_id: page.id.clone(),
                namespace: page.namespace.clone(),
                bindings: page.bindings.clone(),
                applied_revision: None,
            },
            ChildOf(host),
        ));
    }
}

/// Keep the selected tab indicator in Twin CSS while its action and navigation
/// policy remain authored in the page's HTML and Rhai.
pub(crate) fn sync_runtime_ui_workspace_tab_states(
    roots: Query<(Entity, &RuntimeUiSurface)>,
    mut nodes: Query<(Entity, &mut Tags), With<Node>>,
    parents: Query<&ChildOf>,
) {
    for (root, surface) in &roots {
        if surface.workspace.is_none() {
            continue;
        }
        let Some(active_page) = surface.active_workspace_page.as_deref() else {
            continue;
        };
        for (entity, mut tags) in &mut nodes {
            let belongs_to_workspace =
                runtime_ui_surface_ancestor(entity, &roots, &parents) == Some(root);
            if !belongs_to_workspace {
                continue;
            }
            let Some(tab_id) = tags.get("ui_tab_id").cloned() else {
                continue;
            };
            let current = tags.get("class").cloned().unwrap_or_default();
            let mut classes = current
                .split_whitespace()
                .filter(|class| *class != "is-active")
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if tab_id == active_page {
                classes.push("is-active".to_owned());
            }
            let next = classes.join(" ");
            if next != current {
                if next.is_empty() {
                    tags.remove("class");
                } else {
                    tags.insert("class".to_owned(), next);
                }
            }
        }
    }
}

/// Project the active Twin page's typed exposure into its own HUI template
/// scope. The shell surface keeps geometry and input ownership; each composed
/// page still declares its own properties and bindings in Twin assets.
pub(crate) fn apply_runtime_ui_workspace_page_exposures(
    mut commands: Commands,
    exposures: Res<EngineExposures>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut pages: Query<(
        Entity,
        &mut RuntimeUiWorkspacePageRoot,
        Option<&mut TemplateProperties>,
        Option<&mut InlineStyle>,
    )>,
) {
    for (entity, mut page, properties, existing_style) in &mut pages {
        let theme_changed = theme.as_ref().is_some_and(|theme| theme.is_changed());
        if page.applied_revision == Some(exposures.revision) && !theme_changed {
            continue;
        }
        let Some(exposure) = exposures.surfaces.get(&page.namespace) else {
            continue;
        };
        let Some(mut properties) = properties else {
            continue;
        };
        let mut style = existing_style.as_deref().cloned().unwrap_or_default();
        let mut properties_changed = false;
        let mut style_changed = false;
        let default_theme;
        let theme = if let Some(theme) = theme.as_deref() {
            theme
        } else {
            default_theme = lunco_theme::Theme::default();
            &default_theme
        };
        apply_runtime_theme(theme, &mut style, &mut style_changed);
        if page.bindings.is_empty() {
            for (name, value) in &exposure.properties {
                if let Some(rendered) = value.scalar_render() {
                    apply_runtime_ui_property(
                        name,
                        rendered,
                        false,
                        &mut properties,
                        &mut style,
                        &mut properties_changed,
                        &mut style_changed,
                    );
                }
            }
        } else {
            for (target, binding) in &page.bindings {
                let Some(value) = exposure.properties.get(binding.source_key().as_ref()) else {
                    continue;
                };
                let Some(source_value) = value.scalar_render() else {
                    continue;
                };
                let rendered = if binding.map.is_empty() {
                    source_value
                } else {
                    let Some(mapped) = binding.map.get(&source_value) else {
                        continue;
                    };
                    mapped.clone()
                };
                apply_runtime_ui_property(
                    target,
                    rendered,
                    binding.css,
                    &mut properties,
                    &mut style,
                    &mut properties_changed,
                    &mut style_changed,
                );
            }
        }
        if style_changed {
            commands.entity(entity).try_insert(style);
        }
        if properties_changed {
            commands.queue(move |world: &mut World| compile_runtime_ui_context(world, entity));
        }
        page.applied_revision = Some(exposures.revision);
    }
}
