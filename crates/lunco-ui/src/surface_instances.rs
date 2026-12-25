//! Surfaces that are shown several times at once, such as one for each plot.
//!
//! A surface with `"instances": true` in the application's manifest is not
//! shown itself. Its owner names the copies with [`RuntimeUiInstances::set`],
//! and each copy is a surface of its own: [`instance_surface`] is its id, its
//! exposure namespace and, for `dock_panel` placement, the panel whose rectangle
//! it fills.

use super::*;

/// The copies of each surface that has instances, with their titles.
#[derive(Resource, Default)]
pub struct RuntimeUiInstances(BTreeMap<String, BTreeMap<String, Option<String>>>);

impl RuntimeUiInstances {
    /// Replace the copies of the surface `template`: instance name and title.
    pub fn set(
        mut instances: Mut<Self>,
        template: &str,
        copies: impl IntoIterator<Item = (String, Option<String>)>,
    ) {
        let copies: BTreeMap<_, _> = copies.into_iter().collect();
        let known = instances.0.get(template);
        if known == Some(&copies) || known.is_none() && copies.is_empty() {
            return;
        }
        instances.0.insert(template.to_owned(), copies);
    }

    /// The definitions of all copies of `templates`.
    fn definitions(
        &self,
        templates: &[RuntimeUiSurfaceDefinition],
    ) -> Vec<RuntimeUiSurfaceDefinition> {
        let copy = |template: &RuntimeUiSurfaceDefinition, name: &str, title: &Option<String>| {
            let mut surface = template.clone();
            surface.id = instance_surface(&template.id, name);
            surface.namespace.clone_from(&surface.id);
            surface.instances = false;
            if title.is_some() {
                surface.title.clone_from(title);
            }
            if let RuntimeUiPlacementDefinition::DockPanel { panel, .. } = &mut surface.placement {
                *panel = PanelId::intern(&surface.id);
            }
            surface
        };
        templates
            .iter()
            .flat_map(|template| {
                self.0
                    .get(&template.id)
                    .into_iter()
                    .flatten()
                    .map(move |(name, title)| copy(template, name, title))
            })
            .collect()
    }
}

/// Where the surface `id` is drawn, in logical pixels; `None` while it is not.
pub fn runtime_ui_surface_rect(world: &World, id: &str) -> Option<egui::Rect> {
    let mut roots = world.try_query::<(&RuntimeUiSurface, &Visibility)>()?;
    roots
        .iter(world)
        .find(|(root, shown)| {
            root.layout_id == id && root.mounted && **shown == Visibility::Visible
        })
        .and_then(|(root, _)| root.applied_placement)
        .map(|placement| placement.rect)
}

/// The surface id of the copy `instance` of `template`.
pub fn instance_surface(template: &str, instance: impl std::fmt::Display) -> String {
    format!("{template}-{instance}")
}

pub(super) fn validate(surface: &RuntimeUiSurfaceDefinition) -> Result<(), String> {
    if surface.instances
        && (surface.owner == RuntimeUiSurfaceOwner::Workspace
            || surface.workspace.is_some()
            || !surface.charts.is_empty()
            || matches!(
                surface.placement,
                RuntimeUiPlacementDefinition::Panel { .. }
            ))
    {
        return Err(format!(
            "surface `{}` has instances, so it belongs to the application and declares no pages, charts or dock tab",
            surface.id
        ));
    }
    Ok(())
}

/// Replace the surfaces with instances in `manifest` by their copies. Returns
/// the surfaces taken out.
pub(super) fn expand(
    manifest: &mut RuntimeUiManifest,
    instances: &RuntimeUiInstances,
) -> Vec<RuntimeUiSurfaceDefinition> {
    let (templates, single) = std::mem::take(&mut manifest.surfaces)
        .into_iter()
        .partition(|surface| surface.instances);
    manifest.surfaces = single;
    manifest.surfaces.extend(instances.definitions(&templates));
    templates
}

/// Show the copies that were added and take down the ones that are gone; the
/// other surfaces stay as they are.
pub(super) fn sync_runtime_ui_instances(
    mut commands: Commands,
    instances: Res<RuntimeUiInstances>,
    mut state: ResMut<RuntimeUiManifestState>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    mut layouts: ResMut<RuntimeSurfaceLayouts>,
    server: Res<AssetServer>,
) {
    if !instances.is_changed() || state.manifest.is_none() || state.instance_templates.is_empty() {
        return;
    }
    let wanted = instances.definitions(&state.instance_templates);
    let state = &mut *state;
    let prefixes: Vec<_> = state
        .instance_templates
        .iter()
        .map(|template| instance_surface(&template.id, ""))
        .collect();
    let is_copy = |id: &str| prefixes.iter().any(|prefix| id.starts_with(prefix));
    let Some(manifest) = &mut state.manifest else {
        return;
    };
    let shown: HashSet<String> = manifest
        .surfaces
        .iter()
        .filter(|surface| is_copy(&surface.id))
        .map(|surface| surface.id.clone())
        .collect();
    manifest.surfaces.retain(|surface| !is_copy(&surface.id));
    for (entity, root) in &roots {
        if is_copy(&root.layout_id) && !wanted.iter().any(|copy| copy.id == root.layout_id) {
            commands.entity(entity).try_despawn();
        }
    }
    for surface in &wanted {
        if !shown.contains(&surface.id) {
            spawn_runtime_ui_surface(&mut commands, surface, &server);
        }
    }
    manifest.surfaces.extend(wanted);
    let ids = manifest
        .surfaces
        .iter()
        .map(|surface| surface.id.clone())
        .collect();
    layouts.retain_ids(&ids);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_surface_with_instances_becomes_its_copies() {
        let text = r#"{"kind":"lunco.runtime-ui-manifest.v1","surfaces":[
            {"id":"plots","owner":"application","namespace":"plots","instances":true,
             "template":"t.html","stylesheet":"t.css",
             "placement":{"mode":"dock_panel","panel":"plots"}},
            {"id":"other","owner":"application","namespace":"other",
             "template":"t.html","stylesheet":"t.css","placement":{"mode":"viewport"}}]}"#;
        let mut manifest = parse_runtime_ui_manifest("test.json", text).expect("a valid manifest");
        let mut instances = RuntimeUiInstances::default();
        instances.0.insert(
            "plots".into(),
            [("2".into(), Some("Speed".into())), ("7".into(), None)].into(),
        );
        let templates = expand(&mut manifest, &instances);
        assert_eq!(templates.len(), 1);
        let ids: Vec<_> = manifest.surfaces.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["other", "plots-2", "plots-7"]);
        let copy = &manifest.surfaces[1];
        assert_eq!(copy.namespace, "plots-2");
        assert_eq!(copy.title.as_deref(), Some("Speed"));
        assert!(matches!(
            &copy.placement,
            RuntimeUiPlacementDefinition::DockPanel { panel, .. } if panel.as_str() == "plots-2"
        ));
        let twin = text.replace("\"application\"", "\"workspace\"");
        assert!(parse_runtime_ui_manifest("test.json", &twin).is_err());
    }
}
