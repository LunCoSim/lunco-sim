//! Mounting retained surfaces and applying exposed values to them.

use super::*;

/// Root marker for a retained runtime-authored HTML surface. The namespace is
/// the only contract between an engine exposure producer and a template.
#[derive(Component, Debug)]
pub struct RuntimeUiSurface {
    pub(crate) layout_id: String,
    /// Authored surface title, shown where the surface is named to users.
    pub(crate) title: Option<String>,
    /// Manifest file that declared the surface, named by diagnostics.
    pub(crate) source: String,
    pub(crate) namespace: String,
    /// The manifest namespace is replaced by the selected page namespace while
    /// a composed workspace is mounted. `layout_id` remains the one stable
    /// geometry and persistence identity across every page change.
    pub(crate) workspace: Option<RuntimeUiWorkspace>,
    pub(crate) active_workspace_page: Option<String>,
    pub(crate) owner: RuntimeUiSurfaceOwner,
    pub(crate) overlay: bool,
    /// Declared by the active Twin's manifest.
    pub(crate) twin_authored: bool,
    /// The active Twin's own interface takes its place.
    pub(crate) replaced: bool,
    pub(crate) template: Handle<HtmlTemplate>,
    pub(crate) stylesheet: Handle<StyleSheet>,
    pub(crate) bindings: HashMap<String, RuntimeUiBindingDefinition>,
    pub(crate) base_collections: Vec<RuntimeUiCollection>,
    pub(crate) collections: Vec<RuntimeUiCollection>,
    pub(crate) visible_in_perspective: Option<RuntimeUiPerspectiveFilter>,
    pub(crate) gate: Option<String>,
    pub(crate) interface: Option<RuntimeUiInterface>,
    pub(crate) setting: Option<String>,
    pub(crate) setting_default: bool,
    pub(crate) interactive: bool,
    pub(crate) modal: bool,
    pub(crate) dismiss_action: Option<String>,
    pub(crate) draggable: bool,
    pub(crate) resizable: bool,
    pub(crate) resize_min_size: Vec2,
    pub(crate) mounted: bool,
    /// For a surface required by offline recording, set after the retained tree
    /// has a camera target, a computed non-zero render target, a computed
    /// layout, and an exposure snapshot projected into HUI. This is a
    /// presentation lifecycle state, not a frame counter: later exposure
    /// revisions update the mounted tree in place and must not hide it while
    /// live values change. Interactive surfaces do not wait for this
    /// render-world acknowledgement.
    pub(crate) presentation_ready: bool,
    /// Whether the required surface was visible in the last readiness pass.
    /// A visibility transition starts a new render acknowledgement lifecycle,
    /// including when a surface is shown again after a perspective or gate
    /// change.
    pub(crate) presentation_visible: bool,
    pub(crate) presentation_generation: u64,
    pub(crate) placement: RuntimeUiPlacement,
    /// The retained tree has consumed a real exposure snapshot. Its initial
    /// readiness must not race later global exposure revisions in PostUpdate.
    pub(crate) has_projected_exposure: bool,
    pub(crate) applied_revision: u64,
    pub(crate) applied_placement: Option<ResolvedRuntimeUiPlacement>,
}

/// A domain image provider has not yet published the exact image requested by
/// an authored runtime node. Recording must wait for this descendant too.
#[derive(Component, Debug)]
pub struct RuntimeUiImagePending(pub String);

impl RuntimeUiSurface {
    pub(crate) fn action_scope(
        &self,
        workspace: Option<&WorkspaceResource>,
        scene: Option<&lunco_core::SceneTransitionCoordinator>,
        exposures: Option<&EngineExposures>,
    ) -> RuntimeUiActionScope {
        if self.owner.is_application() {
            RuntimeUiActionScope::application()
        } else if exposures.is_some_and(|values| values.is_application_surface(&self.namespace)) {
            RuntimeUiActionScope::capture_owner(workspace)
        } else {
            RuntimeUiActionScope::capture(workspace, scene)
        }
    }

    /// The layer above the dock shell this surface draws in, if it does.
    pub(crate) fn overlay_layer(&self) -> Option<WorkbenchOverlayCamera> {
        if self.owner == RuntimeUiSurfaceOwner::System {
            Some(WorkbenchOverlayCamera::System)
        } else {
            self.overlay.then_some(WorkbenchOverlayCamera::Interface)
        }
    }

    pub(crate) fn from_definition(
        definition: &RuntimeUiSurfaceDefinition,
        template: Handle<HtmlTemplate>,
        stylesheet: Handle<StyleSheet>,
        server: Option<&AssetServer>,
    ) -> Result<Self, String> {
        let mut workspace_runtime = if let Some(workspace) = &definition.workspace {
            let pages = workspace
                .pages
                .iter()
                .map(|page| {
                    let template = match server {
                        Some(server) => server.load(
                            lunco_assets_core::asset_path::load_asset_path(
                                &page.template,
                                None,
                                None,
                                None,
                            )
                            .map_err(|error| error.to_string())?,
                        ),
                        None => Handle::default(),
                    };
                    let stylesheet = match server {
                        Some(server) => load_runtime_ui_stylesheet(
                            server,
                            lunco_assets_core::asset_path::load_asset_path(
                                &page.stylesheet,
                                None,
                                None,
                                None,
                            )
                            .map_err(|error| error.to_string())?,
                        ),
                        None => Handle::default(),
                    };
                    Ok(RuntimeUiWorkspacePage {
                        id: page.id.clone(),
                        namespace: page.namespace.clone(),
                        setting: page.setting.clone(),
                        setting_default: page.setting_default,
                        bindings: page.bindings.clone(),
                        template,
                        stylesheet,
                        collections: load_runtime_ui_collections(&page.collections, server)?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            Some(RuntimeUiWorkspace {
                host: workspace.host.clone(),
                default_page: workspace.default_page.clone(),
                selection_setting: workspace.selection_setting.clone(),
                pages,
            })
        } else {
            None
        };
        let initial_page = workspace_runtime.as_ref().and_then(|workspace| {
            workspace
                .pages
                .iter()
                .find(|page| page.id == workspace.default_page)
        });
        let initial_namespace = initial_page.map(|page| page.namespace.clone());
        let initial_page_id = initial_page.map(|page| page.id.clone());
        let initial_bindings = initial_page.map(|page| page.bindings.clone());
        let initial_collections = initial_page.map(|page| page.collections.clone());
        let base_collections = load_runtime_ui_collections(&definition.collections, server)?;
        let mut collections = initial_collections.unwrap_or_default();
        collections.extend(base_collections.iter().cloned());
        Ok(Self {
            layout_id: definition.id.clone(),
            title: definition.title.clone(),
            source: definition.source.clone(),
            namespace: initial_namespace.unwrap_or_else(|| definition.namespace.clone()),
            active_workspace_page: initial_page_id,
            workspace: workspace_runtime.take(),
            owner: definition.owner,
            overlay: definition.overlay || definition.owner == RuntimeUiSurfaceOwner::System,
            twin_authored: definition.twin_authored,
            replaced: definition.replaced,
            template,
            stylesheet,
            bindings: initial_bindings.unwrap_or_else(|| definition.bindings.clone()),
            base_collections,
            collections,
            visible_in_perspective: definition.visible_in_perspective.clone(),
            gate: definition.gate.clone(),
            interface: definition.interface,
            setting: definition.setting.clone(),
            setting_default: definition.setting_default,
            interactive: definition.interactive,
            modal: definition.modal,
            dismiss_action: definition.dismiss_action.clone(),
            draggable: definition.draggable,
            resizable: definition.resizable,
            resize_min_size: definition
                .resize_min_size
                .map(Vec2::from_array)
                .unwrap_or(Vec2::new(320.0, 200.0)),
            mounted: false,
            presentation_ready: false,
            presentation_visible: false,
            presentation_generation: 0,
            placement: RuntimeUiPlacement::of(definition),
            has_projected_exposure: false,
            applied_revision: 0,
            applied_placement: None,
        })
    }

    /// Return the exposure namespace owned by this surface.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Stable authored identity and persisted geometry key.
    pub fn id(&self) -> &str {
        &self.layout_id
    }

    /// Return whether HUI has mounted the retained surface tree.
    pub fn is_mounted(&self) -> bool {
        self.mounted
    }

    /// Return the last resolved outer rectangle, if placement has completed.
    pub fn applied_rect(&self) -> Option<egui::Rect> {
        self.applied_placement.map(|placement| placement.rect)
    }
}

/// The parts of the retained surfaces that paint something. A surface reserves a
/// rectangle for all it may show; most of it can be empty.
#[derive(bevy::ecs::system::SystemParam)]
pub struct PaintedSurfaces<'w, 's> {
    roots: Query<'w, 's, Entity, With<RuntimeUiSurface>>,
    nodes: Query<
        'w,
        's,
        (
            &'static ComputedNode,
            &'static UiGlobalTransform,
            &'static InheritedVisibility,
            Option<&'static BackgroundColor>,
            Has<ImageNode>,
            Has<Text>,
            Option<&'static Children>,
        ),
    >,
}

impl PaintedSurfaces<'_, '_> {
    /// The rectangle of each outermost painted node, in retained-UI points.
    pub fn rects(&self) -> Vec<egui::Rect> {
        let mut rects = Vec::new();
        let mut open: Vec<Entity> = self.roots.iter().collect();
        while let Some(entity) = open.pop() {
            let Ok((node, transform, visibility, background, image, text, children)) =
                self.nodes.get(entity)
            else {
                continue;
            };
            if !visibility.get() {
                continue;
            }
            if image || text || background.is_some_and(|color| color.0.alpha() > 0.0) {
                rects.extend(runtime_ui_input_rect(node, transform));
            } else {
                open.extend(children.into_iter().flatten().copied());
            }
        }
        rects
    }
}

/// Where each surface is drawn, by surface id, in logical pixels. A surface
/// that is hidden, not mounted or not placed yet has no entry. Command and
/// query handlers read this instead of the surface entities.
#[derive(Resource, Default, Debug, PartialEq)]
pub struct RuntimeUiSurfaceRects(HashMap<String, egui::Rect>);

impl RuntimeUiSurfaceRects {
    /// Where the surface `id` is drawn; `None` while it is not.
    pub fn get(&self, id: &str) -> Option<egui::Rect> {
        self.0.get(id).copied()
    }

    /// Every drawn surface with its rectangle.
    pub fn iter(&self) -> impl Iterator<Item = (&str, egui::Rect)> {
        self.0.iter().map(|(id, rect)| (id.as_str(), *rect))
    }
}

/// Keep [`RuntimeUiSurfaceRects`] to the surfaces as they are drawn. It reads
/// the surfaces only when one of them, or what is in sight, has changed.
pub(crate) fn publish_runtime_ui_surface_rects(
    changed: Query<
        (),
        (
            With<RuntimeUiSurface>,
            Or<(Changed<RuntimeUiSurface>, Changed<Visibility>)>,
        ),
    >,
    mut removed: RemovedComponents<RuntimeUiSurface>,
    roots: Query<(&RuntimeUiSurface, &Visibility)>,
    mut rects: ResMut<RuntimeUiSurfaceRects>,
) {
    let gone = removed.read().count() > 0;
    if !gone && changed.is_empty() {
        return;
    }
    let drawn = || {
        roots
            .iter()
            .filter(|(root, shown)| root.mounted && **shown == Visibility::Visible)
            .filter_map(|(root, _)| Some((&root.layout_id, root.applied_placement?.rect)))
    };
    let same = drawn().count() == rects.0.len()
        && drawn().all(|(id, rect)| rects.0.get(id) == Some(&rect));
    if !same {
        rects.0 = drawn().map(|(id, rect)| (id.clone(), rect)).collect();
    }
}

pub(crate) fn compile_runtime_ui_context(world: &mut World, root: Entity) {
    let mut nodes = vec![root];
    let mut index = 0;
    while index < nodes.len() {
        if let Some(children) = world.get::<Children>(nodes[index]) {
            nodes.extend(children.iter());
        }
        index += 1;
    }
    for entity in &nodes {
        if world.get::<HtmlStyle>(*entity).is_none() {
            if let Some(style) = world.get::<RuntimeUiTemplateStyle>(*entity) {
                let style = style.0.clone();
                world.entity_mut(*entity).insert(style);
            }
        }
    }
    world.trigger(CompileContextEvent { entity: root });
    world.flush();
    for entity in &nodes {
        // One that is not compiled yet is when it mounts.
        if world
            .get::<RuntimeUiHtmlInputAttributesCompiled>(*entity)
            .is_some()
            && world
                .get::<TemplateScope>(*entity)
                .is_some_and(|scope| **scope == root)
        {
            compile_html_input(world, *entity);
        }
    }
    for entity in nodes {
        if let Some(style) = world.get::<HtmlStyle>(entity).cloned() {
            world
                .entity_mut(entity)
                .insert(RuntimeUiTemplateStyle(style))
                .remove::<HtmlStyle>();
        }
    }
}

/// Load an authored surface stylesheet so that a CSS error fails the load and
/// becomes a surface diagnostic, rather than a partly applied style.
pub(crate) fn load_runtime_ui_stylesheet(
    server: &AssetServer,
    path: bevy::asset::AssetPath<'static>,
) -> Handle<StyleSheet> {
    server
        .load_builder()
        .with_settings(|settings: &mut bevy_flair::parser::CssStyleLoaderSetting| {
            settings.error_mode = bevy_flair::parser::CssStyleLoaderErrorMode::ReturnError;
        })
        .load(path)
}

pub(crate) fn spawn_runtime_ui_surface(
    commands: &mut Commands,
    definition: &RuntimeUiSurfaceDefinition,
    server: &AssetServer,
) {
    let admitted = (|| -> Result<_, String> {
        let template = server.load(
            lunco_assets_core::asset_path::load_asset_path(&definition.template, None, None, None)
                .map_err(|error| error.to_string())?,
        );
        let stylesheet = load_runtime_ui_stylesheet(
            server,
            lunco_assets_core::asset_path::load_asset_path(
                &definition.stylesheet,
                None,
                None,
                None,
            )
            .map_err(|error| error.to_string())?,
        );
        RuntimeUiSurface::from_definition(definition, template, stylesheet, Some(server))
    })();
    let surface = match admitted {
        Ok(surface) => surface,
        Err(error) => {
            lunco_core::trigger_runtime_error(commands, "ui-asset-address-invalid", error);
            return;
        }
    };
    let mut entity = commands.spawn((Node::default(), surface, Visibility::Hidden));
    if definition.draggable {
        entity.observe(emit_runtime_ui_surface_drag);
    }
    if definition.resizable {
        entity.observe(emit_runtime_ui_surface_resize);
    }
    if let RuntimeUiPlacementDefinition::Window {
        fit_content: true,
        height,
        ..
    } = &definition.placement
    {
        entity.insert(fit::FitsContent {
            max_height: *height,
        });
    }
}

/// Attach HUI/Flair only to surfaces that can currently be shown. Runtime
/// manifests may describe many optional overlays, but hidden trees still incur
/// HUI compilation, CSS matching, and Bevy UI layout cost if they are mounted.
/// A hidden surface has no presentation root. When its exposure becomes
/// visible again, this system creates a fresh root from the authoritative
/// manifest before HUI builds it. This keeps HUI's private build state and all
/// template-owned presentation components within one lifecycle.
pub fn mount_runtime_ui_surfaces(
    theme: SurfaceTheme,
    mut commands: Commands,
    manifest_state: Res<RuntimeUiManifestState>,
    server: Res<AssetServer>,
    exposures: Res<EngineExposures>,
    layout: Option<Res<WorkbenchSnapshot>>,
    gates: Option<Res<RuntimeUiGates>>,
    surface_layouts: Res<RuntimeSurfaceLayouts>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    rects: Option<Res<PanelRects>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_scale: Option<Res<UiScale>>,
    mut roots: Query<(
        Entity,
        &mut RuntimeUiSurface,
        Option<&ComputedUiRenderTargetInfo>,
    )>,
) {
    if manifest_state.rebuild_pending {
        return;
    }
    let ui_scale = live_ui_scale(ui_scale.as_deref());

    let Some(manifest) = manifest_state.manifest() else {
        return;
    };
    let existing_ids: HashSet<String> = roots
        .iter()
        .map(|(_, surface, _)| surface.layout_id.clone())
        .collect();
    for definition in &manifest.surfaces {
        if existing_ids.contains(&definition.id)
            || !manifest_state.hud_enabled(
                &definition.id,
                definition.setting.as_deref(),
                definition.setting_default,
                workspace.as_deref(),
            )
        {
            continue;
        }
        let namespace = definition
            .workspace
            .as_ref()
            .and_then(|workspace_definition| {
                selected_workspace_page_definition(workspace_definition, workspace.as_deref())
            })
            .map(|page| page.namespace.as_str())
            .unwrap_or(definition.namespace.as_str());
        if !exposures
            .surfaces
            .get(namespace)
            .is_some_and(|exposure| exposure.visible)
        {
            continue;
        }
        spawn_runtime_ui_surface(&mut commands, definition, &server);
    }

    let window = windows.iter().next();
    for (entity, mut surface, target) in &mut roots {
        if surface.mounted {
            continue;
        }
        let Some(exposure) = exposures.surfaces.get(&surface.namespace) else {
            continue;
        };
        if !exposure.visible
            || !manifest_state.hud_enabled(
                &surface.layout_id,
                surface.setting.as_deref(),
                surface.setting_default,
                workspace.as_deref(),
            )
            || !runtime_ui_is_allowed(&surface, layout.as_deref(), gates.as_deref())
            || resolve_surface_placement(
                &surface,
                &surface_layouts,
                rects.as_deref(),
                target,
                window,
                ui_scale,
            )
            .is_none()
        {
            continue;
        }

        commands.entity(entity).try_insert((
            HtmlNode(surface.template.clone()),
            Styled::new(surface.stylesheet.clone()),
            theme.inline_style(surface.owner),
        ));
        surface.mounted = true;
    }
}

/// Keep retained HTML surfaces on the presentation camera.
///
/// Windowed runs have a `PrimaryEguiContext` camera. Windowless recording does
/// not create a window or egui host, so the same authored surface is bound to
/// the active authored `SceneCamera` instead. This is what makes a runtime HUD
/// part of the captured render target rather than editor chrome.
pub(crate) fn bind_runtime_ui_to_camera(
    mut commands: Commands,
    viewport: Option<Res<SceneViewport>>,
    cameras: Query<
        (Entity, &Camera, Has<PrimaryEguiContext>, Has<SceneCamera>),
        Without<WorkbenchOverlayCamera>,
    >,
    mut overlays: Query<(Entity, &mut Camera, &WorkbenchOverlayCamera)>,
    ui_picking_cameras: Query<(), With<UiPickingCamera>>,
    roots: Query<(
        Entity,
        &RuntimeUiSurface,
        &Visibility,
        Option<&UiTargetCamera>,
    )>,
) {
    // Windowed runtime UI is owned by the single egui host. Windowless
    // recording has no host and therefore uses the viewport's explicitly
    // resolved authored scene camera. Neither branch selects by ECS order.
    let mut egui_cameras = cameras
        .iter()
        .filter(|(_, _, is_egui, _)| *is_egui)
        .map(|(entity, _, _, _)| entity);
    let egui_camera = match (egui_cameras.next(), egui_cameras.next()) {
        (None, None) => None,
        (Some(camera), None) => Some(camera),
        (Some(_), Some(_)) => {
            error!("runtime UI binding refused: multiple PrimaryEguiContext cameras");
            return;
        }
        (None, Some(_)) => unreachable!("an iterator cannot yield a second item without a first"),
    };
    let camera = egui_camera.or_else(|| {
        let entity = viewport.as_deref()?.active_camera?;
        cameras
            .get(entity)
            .ok()
            .filter(|(_, camera, _, is_scene)| *is_scene && camera.is_active)
            .map(|(entity, _, _, _)| entity)
    });
    let Some(camera) = camera else {
        return;
    };
    if ui_picking_cameras.get(camera).is_err() {
        commands.entity(camera).insert(UiPickingCamera);
    }

    let layer_cameras = WorkbenchOverlayCamera::ALL.map(|layer| {
        let active = egui_camera.is_some()
            && roots.iter().any(|(_, surface, visibility, _)| {
                surface.overlay_layer() == Some(layer) && *visibility == Visibility::Visible
            });
        let camera = if let Some((entity, mut camera, _)) =
            overlays.iter_mut().find(|(_, _, found)| **found == layer)
        {
            if camera.is_active != active {
                camera.is_active = active;
            }
            egui_camera.map(|_| entity)
        } else if active {
            Some(
                commands
                    .spawn((
                        Camera2d,
                        Camera {
                            order: layer.order(),
                            clear_color: bevy::camera::ClearColorConfig::None,
                            ..default()
                        },
                        // It paints over a picture whose colors are finished.
                        bevy::core_pipeline::tonemapping::Tonemapping::None,
                        bevy::camera::visibility::RenderLayers::none(),
                        UiPickingCamera,
                        layer,
                        Name::new(format!("WorkbenchOverlayCamera::{layer:?}")),
                    ))
                    .id(),
            )
        } else {
            None
        };
        (layer, camera)
    });

    for (entity, surface, _, target) in &roots {
        let camera = surface
            .overlay_layer()
            .and_then(|wanted| {
                layer_cameras
                    .iter()
                    .find(|(layer, _)| *layer == wanted)
                    .and_then(|(_, camera)| *camera)
            })
            .unwrap_or(camera);
        if target.is_none_or(|target| target.entity() != camera) {
            commands.entity(entity).try_insert(UiTargetCamera(camera));
        }
    }
}

/// Bridge HUI's stable IDs to Bevy names, which is the selector identity used
/// by Flair. This is shared by all runtime-authored templates.
pub(crate) fn attach_runtime_ui_names(
    mut commands: Commands,
    ids: Query<(Entity, &UiId), (With<Node>, Or<(Added<UiId>, Changed<UiId>)>)>,
) {
    for (entity, id) in &ids {
        commands
            .entity(entity)
            .try_insert(Name::new(id.id().clone()));
    }
}

/// Apply only changed exposure snapshots to retained HUI properties and Flair
/// custom properties. Parsing, entity creation, and style writes therefore do
/// not run on idle render frames.
pub(crate) fn apply_runtime_ui_exposures(
    mut commands: Commands,
    exposures: Res<EngineExposures>,
    mut manifest_state: ResMut<RuntimeUiManifestState>,
    layout: Option<Res<WorkbenchSnapshot>>,
    gates: Option<Res<RuntimeUiGates>>,
    surface_layouts: Res<RuntimeSurfaceLayouts>,
    recording_contract: Option<Res<RuntimeUiRecordingContract>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    rects: Option<Res<PanelRects>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_scale: Option<Res<UiScale>>,
    theme: SurfaceTheme,
    system_layer: Res<system_layer::SystemLayer>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
    mut roots: Query<(
        Entity,
        &mut RuntimeUiSurface,
        &mut Node,
        &mut Visibility,
        Option<&mut TemplateProperties>,
        Option<&InlineStyle>,
        Option<&ComputedUiRenderTargetInfo>,
    )>,
) {
    // Manifest replacement despawns the previous retained roots and queues new
    // ones. Bevy applies those commands after the schedule; skip this one
    // presentation pass so no system queues a style command for a root that is
    // already scheduled for despawn.
    if manifest_state.rebuild_pending {
        manifest_state.rebuild_pending = false;
        return;
    }

    let layout_changed = layout.as_ref().is_some_and(|layout| layout.is_changed());
    let gates_changed = gates.as_ref().is_some_and(|gates| gates.is_changed());
    let surface_layouts_changed = surface_layouts.is_changed();
    let workspace_changed = workspace
        .as_ref()
        .is_some_and(|workspace| workspace.is_changed());
    let theme_changed = theme.is_changed();
    let window = windows.iter().next();
    let ui_scale = live_ui_scale(ui_scale.as_deref());

    for (entity, mut surface, mut node, mut visibility, properties, existing_style, target) in
        &mut roots
    {
        let placement = resolve_surface_placement(
            &surface,
            &surface_layouts,
            rects.as_deref(),
            target,
            window,
            ui_scale,
        );
        let placement_changed = surface.applied_placement != placement;
        let exposure = exposures.surfaces.get(&surface.namespace);
        let revision = exposures.namespace_revision(&surface.namespace);
        let visibility_state = lunco_workbench_core::HudVisibility {
            enabled: manifest_state.hud_enabled(
                &surface.layout_id,
                surface.setting.as_deref(),
                surface.setting_default,
                workspace.as_deref(),
            ),
            available: exposure.is_some_and(|exposure| exposure.visible)
                && runtime_ui_is_allowed(&surface, layout.as_deref(), gates.as_deref())
                && placement.is_some()
                && !system_layer.covers(&surface),
        };
        let should_be_visible = visibility_state.visible();
        // Only recording surfaces need to wait for the cross-world render
        // acknowledgement. Ordinary runtime UI remains a live presentation
        // surface once its exposure, placement, and authored visibility rules
        // allow it. `presentation_ready` is intentionally maintained only for
        // the recording contract; applying it to every surface leaves normal
        // HUDs hidden forever because `report_runtime_ui_readiness` does not
        // arm non-recording surfaces.
        let capture_required = recording_contract
            .as_deref()
            .is_some_and(|contract| contract.required_namespaces.contains(&surface.namespace));
        let presentation_visible =
            should_be_visible && (!capture_required || surface.presentation_ready);
        // Scene teardown and HUI template rebuilds can reset the root's Bevy
        // visibility without changing the engine exposure revision. The
        // revision remains the property/style fast path, but visibility is a
        // presentation lifecycle invariant and must be repaired independently.
        let visibility_matches = if presentation_visible {
            matches!(*visibility, Visibility::Visible)
        } else {
            matches!(*visibility, Visibility::Hidden)
        };
        let visibility_changed = !visibility_matches;
        let has_retained_presentation =
            surface.mounted || properties.is_some() || existing_style.is_some();
        if !should_be_visible && has_retained_presentation {
            // HUI builds the template root on this entity itself and keeps
            // private build-state components on it. Despawn the complete
            // presentation root whenever any retained HUI state exists, not
            // only when our lifecycle flag says it is mounted. The latter can
            // be false after a scene teardown or a deferred HUI rebuild while
            // the root is still present; leaving that tree alive is how a
            // completed terrain overlay remained visible after its exposure
            // had become false.
            //
            // Visibility is changed in the main world before the deferred
            // despawn is applied. Render extraction runs after Update, so a
            // root that is already in the render world's previous frame
            // cannot leak one more visible frame while the command queue is
            // being flushed.
            *visibility = Visibility::Hidden;
            commands.entity(entity).try_despawn();
            continue;
        }
        if surface.applied_revision == revision
            && !layout_changed
            && !gates_changed
            && !surface_layouts_changed
            && !workspace_changed
            && !theme_changed
            && !placement_changed
            && !visibility_changed
        {
            continue;
        }

        if let Some(placement) = placement {
            if placement_changed {
                apply_placement(&mut node, placement.rect);
            }
        }
        // Writes below go through equality checks: a live HUD advances its
        // revision every frame, and an identical write would still mark every surface and its visibility changed for downstream
        // change-driven consumers (visibility propagation, accessibility).
        if placement_changed {
            surface.applied_placement = placement;
        }

        let Some(exposure) = exposure else {
            visibility.set_if_neq(Visibility::Hidden);
            // `applied_revision` is this system's private projection cache key.
            surface.bypass_change_detection().applied_revision = revision;
            continue;
        };

        visibility.set_if_neq(if presentation_visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        });

        let Some(mut properties) = properties else {
            // The root is intentionally unmounted until its exposure becomes
            // visible. Do not advance the exposure revision before HUI has
            // supplied TemplateProperties, or the first mounted frame would
            // skip its initial projection.
            continue;
        };

        // `InterfaceTimings` reports each projection as `surface <id>`, and
        // names what asked for it when that was not a newly published value.
        let cause = if surface.applied_revision != revision {
            "values"
        } else if visibility_changed {
            "visibility"
        } else if placement_changed {
            "placement"
        } else if layout_changed {
            "dock layout"
        } else if gates_changed {
            "gates"
        } else if surface_layouts_changed {
            "window layouts"
        } else if workspace_changed {
            "workspace"
        } else {
            "theme"
        };
        let _projection = bevy::log::info_span!(
            "workbench_surface_apply",
            surface = %surface.layout_id,
            cause
        )
        .entered();
        let mut properties_changed = false;
        let mut style = existing_style.as_deref().cloned().unwrap_or_default();
        let mut style_changed = false;
        theme.apply(surface.owner, &mut style, &mut style_changed);
        apply_named_properties(
            &surface.bindings,
            exposure,
            &mut properties,
            &mut style,
            &mut properties_changed,
            &mut style_changed,
        );
        for (target, binding) in &surface.bindings {
            let source = binding.source_key();
            let Some(value) = exposure.properties.get(source.as_ref()) else {
                continue;
            };
            let dropped = |reason: String| RuntimeUiDiagnostic {
                surface: surface.layout_id.clone(),
                kind: RuntimeUiDiagnosticKind::ValueDropped,
                file: surface.source.clone(),
                subject: target.clone(),
                reason,
            };
            let Some(source_value) = value.scalar_render() else {
                diagnostics.report(dropped(format!(
                    "binding `{target}` reads `{source}`, a {}; bind a scalar value",
                    diagnostics::value_shape(value)
                )));
                continue;
            };
            let rendered = if binding.map.is_empty() {
                source_value
            } else {
                let Some(mapped) = binding.map.get(&source_value) else {
                    diagnostics.report(dropped(format!(
                        "binding `{target}` has no map entry for `{source_value}` from `{source}`"
                    )));
                    continue;
                };
                mapped.clone()
            };
            diagnostics.resolve(
                &surface.layout_id,
                RuntimeUiDiagnosticKind::ValueDropped,
                target,
            );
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

        if style_changed {
            commands.entity(entity).try_insert(style);
        }
        if properties_changed {
            commands.queue(move |world: &mut World| compile_runtime_ui_context(world, entity));
        }
        if !surface.has_projected_exposure {
            surface.has_projected_exposure = true;
        }
        surface.bypass_change_detection().applied_revision = revision;
    }
}

/// Give every template property the published value of its own name. A
/// property a binding targets takes its value from the binding instead.
pub(crate) fn apply_named_properties(
    bindings: &HashMap<String, RuntimeUiBindingDefinition>,
    exposure: &lunco_exposure_core::ExposureSurface,
    properties: &mut TemplateProperties,
    style: &mut InlineStyle,
    properties_changed: &mut bool,
    style_changed: &mut bool,
) {
    for (name, value) in &exposure.properties {
        if bindings.contains_key(name) {
            continue;
        }
        if let Some(rendered) = value.scalar_render() {
            apply_runtime_ui_property(
                name,
                rendered,
                false,
                properties,
                style,
                properties_changed,
                style_changed,
            );
        }
    }
}

pub(crate) fn apply_runtime_ui_property(
    name: &str,
    rendered: String,
    css: bool,
    properties: &mut TemplateProperties,
    style: &mut InlineStyle,
    properties_changed: &mut bool,
    style_changed: &mut bool,
) {
    // A capability is only projected when the authored template declares the
    // property. This prevents raw engine facts from becoming write-only UI
    // state and keeps the manifest the reader boundary.
    if properties.get(name).is_none() {
        return;
    }
    if properties.get(name).map(String::as_str) != Some(rendered.as_str()) {
        properties.set(name, &rendered);
        *properties_changed = true;
    }
    let css_name = format!("--ui-{}", name.replace('_', "-"));
    if !css || rendered.trim().is_empty() {
        // Text-only bindings stay outside Flair's token stream. Empty authored
        // CSS values also remove their override.
        // Keep the text property authoritative (an empty text value is valid),
        // but remove the inline CSS override so the authored stylesheet value
        // becomes effective again. This is an invariant at the presentation
        // boundary, not a replacement value or a producer-side fallback.
        if style.get(&css_name).is_some() {
            style.remove(&css_name);
            *style_changed = true;
        }
    } else if style.get(&css_name) != Some(rendered.as_str()) {
        style.set(css_name, rendered);
        *style_changed = true;
    }
}
