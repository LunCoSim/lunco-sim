//! Admission, layering and publication of the engine and Twin manifests.

use super::*;

pub(crate) struct RuntimeUiManifestPlugin;

impl Plugin for RuntimeUiManifestPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_assets_runtime::TextAssetPlugin>() {
            app.add_plugins(lunco_assets_runtime::TextAssetPlugin);
        }
        app.add_message::<RuntimeUiSurfaceDragged>()
            .add_message::<RuntimeUiSurfaceResized>()
            .add_message::<RuntimeUiSurfaceReset>()
            .add_observer(emit_runtime_ui_surface_reset);
    }
}

#[derive(Resource, Default)]
pub struct RuntimeUiManifestState {
    // Application source survives scene teardown; Twin sources survive restart
    // and are retired by exact TwinClosed identity.
    pub(crate) scopes: HashMap<Option<TwinId>, Result<Option<RuntimeUiManifest>, String>>,
    /// The interface of the scene that a host sent. It is used while no Twin is
    /// open here; a Twin open here keeps its own.
    pub(crate) scene_layer: Option<Result<RuntimeUiManifest, String>>,
    /// The user chose the application's interface for the joined scene.
    pub(crate) scene_layer_set_aside: bool,
    pub(crate) revision: u64,
    pub(crate) application_revision: u64,
    pub(crate) applied_application: Option<u64>,
    /// Compiled panel ids the applied manifest was checked against.
    pub(crate) applied_compiled_panels: u64,
    pub(crate) selected: Option<TwinId>,
    /// The user chose the application's interface for the selected Twin.
    pub(crate) default_interface: bool,
    pub(crate) manifest: Option<RuntimeUiManifest>,
    /// The surfaces with instances, whose copies `manifest` has.
    pub(crate) instance_templates: Vec<RuntimeUiSurfaceDefinition>,
    pub(crate) error: Option<String>,
    pub(crate) applied: Option<u64>,
    pub(crate) rebuild_pending: bool,
    pub(crate) hud_visibility_overrides: HashMap<String, bool>,
}

impl lunco_core::SceneResource for RuntimeUiManifestState {
    fn clear_scene(&mut self) {
        self.manifest = None;
        self.hud_visibility_overrides.clear();
        self.applied = None;
        self.error = None;
        self.rebuild_pending = true;
    }
}

impl RuntimeUiManifestState {
    /// Application declarations remain discoverable while scene composition is pending.
    pub(crate) fn menu_surfaces(
        &self,
        group: lunco_workbench_core::HudMenuGroup,
        workspace: Option<&WorkspaceResource>,
    ) -> impl Iterator<Item = &RuntimeUiSurfaceDefinition> {
        let application = self
            .scopes
            .get(&None)
            .and_then(|layer| layer.as_ref().ok())
            .and_then(Option::as_ref);
        let mut rows = Vec::new();
        match group {
            lunco_workbench_core::HudMenuGroup::BuiltIn => {
                if let Some(application) = application {
                    for definition in application
                        .surfaces
                        .iter()
                        .filter(|s| s.built_in_hud && dismissible_hud(s))
                    {
                        rows.push(
                            self.manifest()
                                .and_then(|manifest| {
                                    manifest.surfaces.iter().find(|s| s.id == definition.id)
                                })
                                .unwrap_or(definition),
                        );
                    }
                } else if let Some(manifest) = self.manifest() {
                    rows.extend(
                        manifest
                            .surfaces
                            .iter()
                            .filter(|s| s.built_in_hud && dismissible_hud(s)),
                    );
                }
            }
            lunco_workbench_core::HudMenuGroup::Twin => {
                if self.selected.is_some_and(|id| {
                    workspace
                        .and_then(|workspace| workspace.twin(id))
                        .is_some_and(|twin| twin.manifest.is_some())
                }) && let Some(manifest) = self.manifest()
                {
                    rows.extend(
                        manifest
                            .surfaces
                            .iter()
                            .filter(|s| !s.built_in_hud && dismissible_hud(s)),
                    );
                }
            }
        }
        rows.into_iter()
    }

    pub(crate) fn hud_admitted(&self, id: &str) -> bool {
        self.manifest().is_some_and(|manifest| {
            manifest
                .surfaces
                .iter()
                .any(|surface| surface.id == id && dismissible_hud(surface))
        })
    }

    pub(crate) fn set_hud_visibility(
        &mut self,
        id: &str,
        visible: Option<bool>,
    ) -> Result<(), lunco_command_contracts::Reject> {
        if !self.hud_admitted(id) {
            return Err(lunco_command_contracts::Reject::InvalidOp(format!(
                "no dismissible HUD named {id:?} in the active scene"
            )));
        }
        if let Some(visible) = visible {
            self.hud_visibility_overrides.insert(id.to_owned(), visible);
        } else {
            self.hud_visibility_overrides.remove(id);
        }
        Ok(())
    }

    pub(crate) fn hud_enabled(
        &self,
        id: &str,
        setting: Option<&str>,
        default: bool,
        workspace: Option<&WorkspaceResource>,
    ) -> bool {
        self.hud_visibility_overrides
            .get(id)
            .copied()
            .unwrap_or_else(|| {
                setting.is_none_or(|key| active_twin_setting_is_true(workspace, key, default))
            })
    }

    pub(crate) fn hud_visibility(
        &self,
        surface: &RuntimeUiSurfaceDefinition,
        exposures: &EngineExposures,
        layout: Option<&WorkbenchSnapshot>,
        gates: Option<&RuntimeUiGates>,
        workspace: Option<&lunco_workspace::WorkspaceResource>,
    ) -> lunco_workbench_core::HudVisibility {
        lunco_workbench_core::HudVisibility {
            enabled: self.hud_enabled(
                &surface.id,
                surface.setting.as_deref(),
                surface.setting_default,
                workspace,
            ),
            available: runtime_surface_available(surface, exposures, layout, gates, workspace),
        }
    }

    pub fn manifest(&self) -> Option<&RuntimeUiManifest> {
        self.manifest.as_ref()
    }

    pub(crate) fn workspace_layer(
        &self,
        selected: Option<TwinId>,
    ) -> Result<Option<&RuntimeUiManifest>, String> {
        if selected.is_none() {
            return self
                .scene_layer
                .as_ref()
                .map(|layer| layer.as_ref().map_err(Clone::clone))
                .transpose();
        }
        selected
            .and_then(|id| self.scopes.get(&Some(id)))
            .map(|layer| layer.as_ref().map(Option::as_ref).map_err(Clone::clone))
            .transpose()
            .map(Option::flatten)
    }

    /// Whether a workspace surface or page of the composed manifest uses
    /// `namespace`; `None` before any manifest layer is known.
    pub(crate) fn declares_namespace(
        &self,
        selected: Option<TwinId>,
        namespace: &str,
    ) -> Result<Option<bool>, String> {
        self.resolve_manifest(selected, |manifest| {
            manifest.surfaces.iter().any(|surface| {
                surface.owner == RuntimeUiSurfaceOwner::Workspace
                    && (surface.namespace == namespace
                        || surface.workspace.as_ref().is_some_and(|workspace| {
                            workspace
                                .pages
                                .iter()
                                .any(|page| page.namespace == namespace)
                        }))
            })
        })
    }

    /// The limits of a data source by what shows it: a table mounts only the
    /// rows in view, everything else mounts them all.
    pub(crate) fn data_source_limits(
        &self,
        selected: Option<TwinId>,
        namespace: &str,
        source: &str,
    ) -> Result<DataSourceLimits, String> {
        let only_tables = self.resolve_manifest(selected, |manifest| {
            let surfaces = || {
                manifest
                    .surfaces
                    .iter()
                    .filter(|surface| surface.namespace == namespace)
            };
            surfaces().any(|surface| surface.tables.iter().any(|table| table.source == source))
                && surfaces().all(|surface| {
                    !surface
                        .collections
                        .iter()
                        .any(|collection| collection.source == source)
                        && !surface
                            .diagrams
                            .iter()
                            .any(|diagram| diagram.nodes == source || diagram.wires == source)
                })
        })?;
        Ok(if only_tables == Some(true) {
            DataSourceLimits::TABLE
        } else {
            DataSourceLimits::MOUNTED
        })
    }

    pub(crate) fn find_data_source(
        &self,
        selected: Option<TwinId>,
        namespace: &str,
        source: &str,
    ) -> Result<Option<Option<String>>, String> {
        self.resolve_manifest(selected, |manifest| {
            manifest.surfaces.iter().find_map(|surface| {
                if surface.owner != RuntimeUiSurfaceOwner::Workspace {
                    return None;
                }
                if surface.namespace == namespace {
                    if let Some(collection) = surface
                        .collections
                        .iter()
                        .find(|collection| collection.source == source)
                    {
                        return Some(collection.key.clone());
                    }
                    if let Some(data_source) = surface
                        .data_sources
                        .iter()
                        .find(|data_source| data_source.source == source)
                    {
                        return Some(data_source.key.clone());
                    }
                }
                surface.workspace.as_ref().and_then(|workspace| {
                    workspace.pages.iter().find_map(|page| {
                        if page.namespace != namespace {
                            return None;
                        }
                        page.collections
                            .iter()
                            .find(|collection| collection.source == source)
                            .map(|collection| collection.key.clone())
                            .or_else(|| {
                                page.data_sources
                                    .iter()
                                    .find(|data_source| data_source.source == source)
                                    .map(|data_source| data_source.key.clone())
                            })
                    })
                })
            })
        })
    }

    /// Answer `resolve` from the manifest composed for `selected`: the mounted
    /// one, or for early Twin publication the same composition as retained
    /// roots. `None` while no layer for it is known.
    pub(crate) fn resolve_manifest<T>(
        &self,
        selected: Option<TwinId>,
        resolve: impl Fn(&RuntimeUiManifest) -> T,
    ) -> Result<Option<T>, String> {
        // A Twin whose surfaces are set aside still publishes their data.
        if self.selected == selected
            && !self.default_interface
            && let Some(manifest) = &self.manifest
        {
            return Ok(Some(resolve(manifest)));
        }

        let app = self.scopes.get(&None);
        let layered = match selected {
            Some(id) => self.scopes.contains_key(&Some(id)),
            None => self.scene_layer.is_some(),
        };
        if app.is_none() && !layered {
            return Ok(None);
        }
        let mut manifest = app
            .map(|layer| layer.as_ref().map_err(Clone::clone))
            .transpose()?
            .and_then(Option::as_ref)
            .cloned()
            .unwrap_or_default();
        if let Some(layer) = self.workspace_layer(selected)? {
            manifest.apply_workspace_layer(layer)?;
        }
        Ok(Some(resolve(&manifest)))
    }

    pub fn dropdown_key_for_action(
        &self,
        action: &str,
        owner: RuntimeUiSurfaceOwner,
    ) -> Option<String> {
        self.manifest()?.dropdown_key_for_action(action, owner)
    }
}

/// What this application can show in the surfaces of the engine library's
/// manifest. A UI plugin provides its entry while the app is built, and a
/// surface whose `requires` names an absent entry is left out.
#[derive(Resource, Default, Debug)]
pub struct RuntimeUiCapabilities(HashSet<String>);

impl RuntimeUiCapabilities {
    /// Declare that `app` produces the data of surfaces that require `name`.
    pub fn provide(app: &mut App, name: &str) {
        app.init_resource::<Self>()
            .world_mut()
            .resource_mut::<Self>()
            .0
            .insert(name.to_owned());
    }

    /// Leave the surfaces this application can show in an engine manifest.
    fn admit(&self, manifest: &mut RuntimeUiManifest) {
        manifest.surfaces.retain(|surface| {
            surface
                .requires
                .as_ref()
                .is_none_or(|name| self.0.contains(name))
        });
    }
}

/// Read the interface document of a scope and qualify its files with the scope's
/// root. `application` is what the engine library's manifest may require; a Twin
/// has none.
fn read_manifest(
    document: Option<&lunco_assets_runtime::JsonAssetRecord>,
    asset_root_uri: &str,
    application: Option<&RuntimeUiCapabilities>,
) -> Result<Option<RuntimeUiManifest>, String> {
    let Some(document) = document else {
        if application.is_some() {
            return Err(format!(
                "{} declares no {} document",
                lunco_twin::ENGINE_DOCUMENTS_FILENAME,
                lunco_twin::DocumentRole::RuntimeUi
            ));
        }
        return Ok(None);
    };
    let text = document.checked_text()?;
    let parts = document.parts.iter().map(|part| {
        let content = part.content.as_deref().map_err(String::as_str);
        (part.asset_uri.as_str(), content)
    });
    let mut manifest = parse_runtime_ui_manifest_parts(&document.asset_uri, text, parts)?;
    if let Some(capabilities) = application {
        capabilities.admit(&mut manifest);
    } else if let Some(surface) = manifest.surfaces.iter().find(|s| s.requires.is_some()) {
        return Err(format!(
            "surface `{}` declares `requires`, which only the engine library's manifest may use",
            surface.id
        ));
    }
    for surface in &manifest.surfaces {
        require_application_files(surface)?;
    }
    for surface in &mut manifest.surfaces {
        for path in [&mut surface.template, &mut surface.stylesheet] {
            if !path.contains("://") {
                *path = format!("{}{path}", asset_root_uri);
            }
        }
        for collection in &mut surface.collections {
            for template in collection.templates_mut() {
                if !template.contains("://") {
                    *template = format!("{}{template}", asset_root_uri);
                }
            }
        }
        for template in surface
            .diagrams
            .iter_mut()
            .flat_map(|diagram| diagram.kinds.values_mut())
            .filter_map(|kind| kind.template.as_mut())
        {
            if !template.contains("://") {
                *template = format!("{}{template}", asset_root_uri);
            }
        }
        if let Some(workspace) = &mut surface.workspace {
            for page in &mut workspace.pages {
                for path in [&mut page.template, &mut page.stylesheet] {
                    if !path.contains("://") {
                        *path = format!("{}{path}", asset_root_uri);
                    }
                }
                for collection in &mut page.collections {
                    for template in collection.templates_mut() {
                        if !template.contains("://") {
                            *template = format!("{}{template}", asset_root_uri);
                        }
                    }
                }
            }
        }
    }
    Ok(Some(manifest))
}

/// The interface of the host's Twin comes with the joined scene and leaves with
/// it.
pub(crate) fn admit_scene_runtime_ui_manifest(
    event: On<lunco_assets_runtime::SceneDocumentsChanged>,
    mut state: ResMut<RuntimeUiManifestState>,
) {
    let layer = read_manifest(
        event.document(lunco_twin::DocumentRole::RuntimeUi),
        &event.asset_root_uri,
        None,
    );
    let layer = layer.transpose();
    if layer.is_none() && state.scene_layer.is_none() {
        return;
    }
    state.scene_layer = layer;
    state.scene_layer_set_aside = false;
    state.revision += 1;
}

pub(crate) fn admit_runtime_ui_manifest(
    event: On<JsonAssetScopeChanged>,
    capabilities: Res<RuntimeUiCapabilities>,
    workspace: Option<Res<WorkspaceResource>>,
    mut state: ResMut<RuntimeUiManifestState>,
    mut settings: ResMut<lunco_workspace::settings_check::TwinSettingDeclarations>,
) {
    let scope = event.event();
    if let Some(id) = scope.twin_id {
        if !workspace.as_ref().is_some_and(|w| w.twin(id).is_some()) {
            return;
        }
    }
    let result = read_manifest(
        scope.document(lunco_twin::DocumentRole::RuntimeUi),
        &scope.asset_root_uri,
        scope.twin_id.is_none().then_some(&*capabilities),
    );
    // The Twin settings check needs the keys this manifest names.
    match &result {
        Ok(manifest) => settings.declare(
            TWIN_SETTINGS_PROVIDER,
            scope.twin_id,
            manifest
                .as_ref()
                .map(manifest_setting_keys)
                .unwrap_or_default(),
            true,
        ),
        Err(_) => settings.declare(TWIN_SETTINGS_PROVIDER, scope.twin_id, Vec::new(), false),
    }
    state.scopes.insert(scope.twin_id, result);
    state.revision += 1;
    if scope.twin_id.is_none() {
        state.application_revision = state.revision;
    }
}

/// The system layer loads its files from the application only: paths relative to
/// its manifest, which a Twin cannot write.
pub(crate) fn require_application_files(
    surface: &RuntimeUiSurfaceDefinition,
) -> Result<(), String> {
    if surface.owner != RuntimeUiSurfaceOwner::System {
        return Ok(());
    }
    let mut collections = surface.collections.clone();
    let templates = collections
        .iter_mut()
        .flat_map(|collection| collection.templates_mut())
        .map(|template| template.clone());
    [surface.template.clone(), surface.stylesheet.clone()]
        .into_iter()
        .chain(templates)
        .find(|path| path.contains("://"))
        .map_or(Ok(()), |path| {
            Err(format!(
                "system surface `{}` must name application files by relative path, not `{path}`",
                surface.id
            ))
        })
}

/// Provider name of the runtime UI in the Twin settings check.
pub(crate) const TWIN_SETTINGS_PROVIDER: &str = "runtime-ui";

/// The `[settings]` keys a manifest reads: surface and page switches are
/// booleans, a workspace page selection is text.
pub(crate) fn manifest_setting_keys(
    manifest: &RuntimeUiManifest,
) -> Vec<(String, lunco_twin::TwinSettingKind)> {
    use lunco_twin::TwinSettingKind::{Bool, Text};
    let mut keys = Vec::new();
    for surface in &manifest.surfaces {
        keys.extend(surface.setting.iter().map(|key| (key.clone(), Bool)));
        if let Some(workspace) = &surface.workspace {
            keys.extend(
                workspace
                    .selection_setting
                    .iter()
                    .map(|key| (key.clone(), Text)),
            );
            for page in &workspace.pages {
                keys.extend(page.setting.iter().map(|key| (key.clone(), Bool)));
            }
        }
    }
    keys.sort();
    keys.dedup();
    keys
}

pub(crate) fn retire_runtime_ui_manifest(
    event: On<TwinClosed>,
    mut state: ResMut<RuntimeUiManifestState>,
) {
    state.scopes.remove(&Some(event.twin));
    state.revision += 1;
    if state.selected == Some(event.twin) {
        state.hud_visibility_overrides.clear();
        state.manifest = None;
        state.applied = None;
    }
}

pub(crate) fn sync_runtime_ui_manifest(
    mut commands: Commands,
    workspace: Option<Res<WorkspaceResource>>,
    mut state: ResMut<RuntimeUiManifestState>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    server: Res<AssetServer>,
    instances: Res<RuntimeUiInstances>,
    mut functions: HtmlFunctions,
    mut surface_layouts: ResMut<RuntimeSurfaceLayouts>,
    mut faults: ResMut<lunco_core::PresentationFaults>,
    mut panels: ResMut<lunco_workbench_core::AuthoredPanels>,
    default_interface: Res<lunco_workbench_core::DefaultInterface>,
    mut twin_interface: ResMut<lunco_workbench_core::TwinInterface>,
) {
    let selected = workspace.as_ref().and_then(|w| w.active_twin);
    let set_aside = default_interface.covers(selected.map(TwinId::raw))
        || (selected.is_none() && state.scene_layer_set_aside);
    if state.applied == Some(state.revision)
        && state.selected == selected
        && state.default_interface == set_aside
        && state.applied_compiled_panels == panels.compiled_revision()
    {
        return;
    }
    let Some(application) = state.scopes.get(&None) else {
        return;
    };
    let application = application
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|manifest| {
            manifest
                .clone()
                .ok_or_else(|| "application UI manifest is missing".to_string())
        })
        .and_then(|manifest| {
            dock_panels::refuse_compiled_ids(&manifest, &panels)?;
            Ok(manifest)
        });
    let resolved = application
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|application| {
            let mut manifest = application.clone();
            if !set_aside && let Some(layer) = state.workspace_layer(selected)? {
                manifest.apply_workspace_layer(layer)?;
                dock_panels::refuse_compiled_ids(&manifest, &panels)?;
            }
            Ok(manifest)
        });
    let keep_application = state.applied_application == Some(state.application_revision);
    if state.selected != selected {
        state.hud_visibility_overrides.clear();
    }
    state.selected = selected;
    state.default_interface = set_aside;
    state.applied_compiled_panels = panels.compiled_revision();
    state.applied = Some(state.revision);
    state.applied_application = application
        .as_ref()
        .ok()
        .map(|_| state.application_revision);
    state.rebuild_pending = true;
    twin_interface.set_if_neq(lunco_workbench_core::TwinInterface(
        resolved
            .as_ref()
            .is_ok_and(|manifest| manifest.mode == RuntimeUiMode::Replace),
    ));
    // What the Twin changes about a surface of the application: hidden, or moved.
    let arranged: HashMap<_, _> = resolved
        .iter()
        .flat_map(|manifest| &manifest.surfaces)
        .filter(|surface| surface.owner.is_application())
        .map(|surface| {
            (
                surface.id.clone(),
                (surface.replaced, RuntimeUiPlacement::of(surface)),
            )
        })
        .collect();
    let mut retained = HashSet::new();
    for (entity, surface) in &roots {
        if keep_application
            && surface.owner.is_application()
            && arranged
                .get(&surface.layout_id)
                .is_none_or(|(replaced, placement)| {
                    surface.replaced == *replaced && surface.placement == *placement
                })
        {
            retained.insert(surface.layout_id.as_str());
        } else {
            commands.entity(entity).try_despawn();
        }
    }
    let mut manifest = match resolved {
        Ok(manifest) => {
            state.error = None;
            manifest
        }
        Err(error) => {
            state.error = Some(error.clone());
            faults.raise(
                "runtime-ui-manifest-invalid",
                None,
                "active runtime UI manifest",
                &error,
            );
            lunco_core::trigger_runtime_error(&mut commands, "runtime-ui-manifest-invalid", error);
            let Ok(mut application) = application else {
                state.manifest = None;
                panels.publish(selected.map(TwinId::raw), Vec::new());
                return;
            };
            // A rejected workspace layer cannot retire independent app controls.
            application
                .surfaces
                .retain(|surface| surface.owner.is_application());
            application
        }
    };
    // The dock waits for a Twin's own document before it restores tabs. A folder
    // opened without a Twin manifest declares no documents and has no scope.
    if selected.is_none_or(|twin| {
        state.scopes.contains_key(&Some(twin))
            || workspace
                .as_ref()
                .and_then(|w| w.twin(twin))
                .is_some_and(|twin| twin.manifest.is_none())
    }) {
        panels.publish(
            selected.map(TwinId::raw),
            dock_panels::declarations(&manifest),
        );
    }
    state.instance_templates = surface_instances::expand(&mut manifest, &instances);
    state.manifest = Some(manifest.clone());
    register_dynamic_action(&mut functions);
    let ids = manifest
        .surfaces
        .iter()
        .map(|surface| surface.id.clone())
        .collect::<HashSet<_>>();
    surface_layouts.retain_ids(&ids);
    let dismissible_ids: HashSet<_> = manifest
        .surfaces
        .iter()
        .filter(|surface| dismissible_hud(surface))
        .map(|surface| surface.id.as_str())
        .collect();
    state
        .hud_visibility_overrides
        .retain(|id, _| dismissible_ids.contains(id.as_str()));
    for surface in &manifest.surfaces {
        for action in &surface.actions {
            register_action(
                &mut functions,
                action.callback.clone(),
                action.action.clone(),
            );
        }
        if !retained.contains(surface.id.as_str()) {
            spawn_runtime_ui_surface(&mut commands, surface, &server);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_surface_needs_the_capability_it_requires() {
        let surface = |id: &str, requires: &str| {
            format!(
                r#"{{"id":"{id}","title":"{id}","namespace":"{id}","template":"t.html",
                "stylesheet":"t.css","placement":{{"mode":"viewport"}}{requires}}}"#
            )
        };
        let text = format!(
            r#"{{"kind":"lunco.runtime-ui-manifest.v1","surfaces":[{},{},{}]}}"#,
            surface("everywhere", ""),
            surface("here", r#","requires":"modelica""#),
            surface("elsewhere", r#","requires":"simulator""#),
        );
        let mut manifest = parse_runtime_ui_manifest("test.json", &text).expect("a valid manifest");
        let mut app = App::new();
        RuntimeUiCapabilities::provide(&mut app, "modelica");
        app.world()
            .resource::<RuntimeUiCapabilities>()
            .admit(&mut manifest);
        let left: Vec<_> = manifest.surfaces.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(left, ["everywhere", "here"]);
    }

    #[test]
    fn a_joined_scene_brings_its_interface_unless_a_twin_is_open_here() {
        let mut app = App::new();
        app.init_resource::<RuntimeUiManifestState>()
            .add_observer(admit_scene_runtime_ui_manifest);
        let text = r#"{"kind":"lunco.runtime-ui-manifest.v1","mode":"replace","surfaces":[
            {"id":"host-top","title":"Top","namespace":"host-top","template":"ui/top.html",
             "stylesheet":"ui/hud.css","placement":{"mode":"viewport"}}]}"#;
        let document = lunco_assets_runtime::JsonAssetRecord {
            role: lunco_twin::DocumentRole::RuntimeUi,
            declared: "twin.toml [documents] runtime_ui = \"ui/surfaces.json\"".into(),
            asset_uri: "twin://host/ui/surfaces.json".into(),
            content: Ok(text.into()),
            parts: Vec::new(),
        };
        app.world_mut()
            .trigger(lunco_assets_runtime::SceneDocumentsChanged {
                asset_root_uri: "twin://host/".into(),
                documents: vec![document],
            });
        let state = app.world().resource::<RuntimeUiManifestState>();
        let layer = state.workspace_layer(None).unwrap().expect("the host's");
        assert_eq!(layer.surfaces[0].template, "twin://host/ui/top.html");
        assert_eq!(state.declares_namespace(None, "host-top"), Ok(Some(true)));
        let open = Some(TwinId::new(7));
        assert!(state.workspace_layer(open).unwrap().is_none());

        app.world_mut()
            .trigger(lunco_assets_runtime::SceneDocumentsChanged::default());
        let state = app.world().resource::<RuntimeUiManifestState>();
        assert!(state.workspace_layer(None).unwrap().is_none());
    }
}
