//! Workbench rendering and UI composition.
//!
//! The shell lifecycle stays in the parent module; this module owns the
//! egui dock, menus, status presentation, and graphics/settings rendering.

use super::*;
use lunco_viz::{TelemetrySparklineOptions, render_values_sparkline, telemetry_values_stats};
use lunco_workbench_core::{DeferredWorldTriggers, trigger_or_defer};
use lunco_workbench_perf_ui::{PerfHudSettings, PerfStats};
use std::borrow::Cow;

#[derive(Resource)]
pub(crate) struct WorkbenchVisualsCache {
    revision: u64,
    theme: Arc<lunco_theme::Theme>,
    visuals: egui::Visuals,
}

impl Default for WorkbenchVisualsCache {
    fn default() -> Self {
        Self {
            revision: u64::MAX,
            theme: Arc::new(lunco_theme::Theme::default()),
            visuals: egui::Visuals::dark(),
        }
    }
}

/// Apply the persisted opt-in before any egui pass can paint diagnostics.
#[cfg(debug_assertions)]
pub(crate) fn sync_egui_debug_overlays(
    settings: Res<WorkbenchAppearanceSettings>,
    mut contexts: Query<&mut bevy_egui::EguiContext>,
) {
    for mut context in &mut contexts {
        apply_egui_debug_overlays(context.get_mut(), settings.egui_debug_overlays);
    }
}

/// Both light and dark styles must agree, including after a theme switch.
#[cfg(debug_assertions)]
fn apply_egui_debug_overlays(ctx: &egui::Context, enabled: bool) {
    if ctx.options(|options| options.warn_on_id_clash != enabled) {
        ctx.options_mut(|options| options.warn_on_id_clash = enabled);
    }
    let debug = egui::style::DebugOptions {
        debug_on_hover_with_all_modifiers: enabled
            && egui::style::DebugOptions::default().debug_on_hover_with_all_modifiers,
        warn_if_rect_changes_id: enabled,
        show_unaligned: enabled,
        ..Default::default()
    };
    if ctx
        .options(|options| options.dark_style.debug != debug || options.light_style.debug != debug)
    {
        ctx.all_styles_mut(|style| style.debug = debug);
    }
}

pub(crate) fn render_workbench(
    world: &mut World,
    state: &mut bevy::ecs::system::SystemState<(
        EguiContexts,
        Res<WorkbenchMenuRegistry>,
        Query<Entity, With<lunco_workbench_core::SceneOverlayEguiContext>>,
    )>,
    mut menu_snapshot: Local<Option<WorkbenchMenuRegistry>>,
    mut direct_menu_labels: Local<Vec<String>>,
    mut direct_menu_twin: Local<Option<u64>>,
    mut direct_menu_initialized: Local<bool>,
    mut anchor_rects: Local<Vec<(Cow<'static, str>, egui::Rect)>>,
) {
    let (ctx, menu_registry_changed, backdrop_camera) = {
        let Ok((mut contexts, menus, backdrop)) = state.get_mut(world) else {
            return;
        };
        let ctx = match contexts.ctx_mut() {
            Ok(ctx) => ctx.clone(),
            Err(_) => return,
        };
        (ctx, menus.is_changed(), backdrop.single().ok())
    };
    if menu_registry_changed || menu_snapshot.is_none() {
        let snapshot = world.resource::<WorkbenchMenuRegistry>().clone();
        *menu_snapshot = Some(snapshot);
    }
    let active_twin_id = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|workspace| workspace.active_twin)
        .map(lunco_workspace::TwinId::raw);
    if menu_registry_changed || !*direct_menu_initialized || *direct_menu_twin != active_twin_id {
        *direct_menu_labels = direct_menu_width_labels(
            menu_snapshot
                .as_ref()
                .expect("menu snapshot is initialized above"),
            active_twin_id,
        );
        *direct_menu_twin = active_twin_id;
        *direct_menu_initialized = true;
    }

    if !world.contains_resource::<WorkbenchLayout>()
        || !world.contains_resource::<WorkbenchMenuRegistry>()
    {
        return;
    }

    let _span = bevy::log::info_span!("workbench_shell_render").entered();
    // Panel and menu callbacks need mutable access to both their owner state
    // and the rest of the world. The private dock state is the only resource
    // scoped out for that split; the menu registry stays installed in the
    // world and is snapshotted below. Typed events emitted by callbacks are
    // queued until the layout scope ends, so observers never see a transiently
    // missing workbench resource.
    world.insert_resource(DeferredWorldTriggers::default());

    // Clear stale anchor rects at the start of each frame; menu /
    // panel writers refresh them as they render.
    if let Some(mut anchors) = world.get_resource_mut::<HelpAnchors>() {
        anchors.clear();
    }

    // Drop last pass's panel rects; the panels in the active layout refill them as
    // they paint. A panel that left the layout (closed tab, perspective switch)
    // must not keep driving its consumer (`resize_viewport_image`) from a stale
    // rect. Cleared HERE rather than in `First` because the consumers run in
    // `Update` — i.e. before this pass — and would otherwise always see an empty
    // map.
    if let Some(mut rects) = world.get_resource_mut::<PanelRects>() {
        rects.clear();
    }

    // Tell the pick gate its per-frame inputs are real this frame. (The inputs
    // themselves were cleared in `First` by `reset_scene_pick_gate`, which — unlike
    // this pass — is guaranteed to run every frame. See `ScenePickGate`.)
    if let Some(mut gate) = world.get_resource_mut::<ScenePickGate>() {
        gate.mark_rendered();
    }

    anchor_rects.clear();

    let (theme_revision, theme_changed) = {
        let theme_ref = world
            .get_resource_ref::<lunco_theme::Theme>()
            .expect("WorkbenchPlugin requires ThemePlugin");
        (theme_ref.revision(), theme_ref.is_changed())
    };
    let cache_needs_refresh = world
        .get_resource::<WorkbenchVisualsCache>()
        .is_none_or(|cache| cache.revision != theme_revision);
    let updated_theme = if theme_changed || cache_needs_refresh {
        Some(
            world
                .get_resource::<lunco_theme::Theme>()
                .expect("WorkbenchPlugin requires ThemePlugin")
                .clone(),
        )
    } else {
        None
    };
    let theme = {
        let mut cache =
            world.get_resource_or_insert_with::<WorkbenchVisualsCache>(Default::default);
        // The revision is the normal invalidation contract. Bevy change
        // detection also covers the existing public Theme fields when a host
        // mutates one directly; that keeps the derived snapshot correct while
        // those fields remain part of the public resource API. Keep the
        // immutable snapshot in an Arc so a stable frame does not deep-clone
        // the complete Theme merely to pass it through the exclusive egui
        // renderer.
        let theme_changed = cache.revision != theme_revision || theme_changed;
        if theme_changed {
            let source = updated_theme
                .as_ref()
                .expect("theme changed without a refreshed Theme snapshot");
            cache.theme = Arc::new(source.clone());
            cache.visuals = cache.theme.to_visuals();
            cache.revision = theme_revision;
        }
        if theme_changed {
            // Context visuals are global egui state. Reapplying the same copy
            // on every frame needlessly clones and invalidates style state
            // while the workbench is otherwise only reading the cached
            // presentation.
            ctx.set_visuals(cache.visuals.clone());
        }
        Arc::clone(&cache.theme)
    };

    // The menu registry remains installed in the world while the layout is
    // scoped out. Its local snapshot is refreshed only when the typed resource
    // changes, so stable frames do not clone the contribution vectors.
    let menus = menu_snapshot
        .as_ref()
        .expect("the menu snapshot is initialized before the render pass");
    world.resource_scope(|world, mut layout: Mut<WorkbenchLayout>| {
        layout_render::render_layout(
            &ctx,
            &mut layout,
            world,
            backdrop_camera,
            &theme,
            &menus,
            &direct_menu_labels,
            &mut anchor_rects,
        );
    });

    let deferred = world
        .remove_resource::<DeferredWorldTriggers>()
        .expect("workbench render queue was installed above");
    deferred.apply(world);
    if let Some(gate) = world.get_resource::<ScenePickGate>() {
        viewport::reserve_overlay_pointer(&ctx, gate.overlay_regions());
    }
    // No scene-pointer gate is computed here: scene picking is bevy_picking-driven
    // and egui occlusion is handled by bevy_egui's picking backend.
}

/// Build the unique top-level labels used to measure the responsive menu row.
/// The registry snapshot is stable until its owner changes, so this projection
/// is prepared with that snapshot instead of allocating a vector and set on
/// every egui pass.
fn direct_menu_width_labels(
    menus: &WorkbenchMenuRegistry,
    active_twin_id: Option<u64>,
) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut labels = Vec::with_capacity(6 + menus.custom_menus.len() + menus.scripted_menus.len());
    for label in ["File", "Edit", "View"]
        .into_iter()
        .chain(menus.custom_menus.iter().map(|(name, _)| name.as_str()))
        .chain(menus.scripted_menu_labels_for_active_twin(active_twin_id))
        .chain(["Settings", "Help", "Time"])
    {
        if seen.insert(label) {
            labels.push(label.to_owned());
        }
    }
    labels
}

/// Return the screen rect occupied by the dock leaves containing any panel in
/// each requested group. Generic guided anchors describe authored
/// workbench slots, not particular tabs, so a stacked slot is represented by
/// the union of its leaves. The dock tree is walked once for all three groups;
/// anchor publication must not turn one layout pass into three full scans.
pub(crate) fn dock_group_rects(
    dock: &egui_dock::DockState<TabId>,
    side_browser: &[PanelId],
    right_inspector: &[PanelId],
    bottom: &[PanelId],
) -> (Option<egui::Rect>, Option<egui::Rect>, Option<egui::Rect>) {
    if side_browser.is_empty() && right_inspector.is_empty() && bottom.is_empty() {
        return (None, None, None);
    }

    let mut side_rect = None;
    let mut right_rect = None;
    let mut bottom_rect = None;
    for node in dock.main_surface().iter() {
        let egui_dock::Node::Leaf(leaf) = node else {
            continue;
        };
        let contains = |ids: &[PanelId]| {
            !ids.is_empty()
                && leaf.tabs.iter().any(|tab| match tab {
                    TabId::Singleton(id) => ids.contains(id),
                    TabId::Instance { kind, .. } => ids.contains(kind),
                })
        };
        if contains(side_browser) {
            side_rect =
                Some(side_rect.map_or(leaf.rect, |current: egui::Rect| current.union(leaf.rect)));
        }
        if contains(right_inspector) {
            right_rect =
                Some(right_rect.map_or(leaf.rect, |current: egui::Rect| current.union(leaf.rect)));
        }
        if contains(bottom) {
            bottom_rect =
                Some(bottom_rect.map_or(leaf.rect, |current: egui::Rect| current.union(leaf.rect)));
        }
    }
    (side_rect, right_rect, bottom_rect)
}

/// The largest laid-out dock leaf that holds no tab: the only work area no
/// panel paints. Perspective guidance is drawn there and nowhere else.
pub(crate) fn vacant_leaf_rect(dock: &egui_dock::DockState<TabId>) -> Option<egui::Rect> {
    dock.main_surface()
        .iter()
        .filter_map(|node| match node {
            egui_dock::Node::Leaf(leaf) if leaf.tabs.is_empty() && leaf.rect.is_positive() => {
                Some(leaf.rect)
            }
            _ => None,
        })
        .max_by(|a, b| a.area().total_cmp(&b.area()))
}

/// Record a docked panel's blocked region into the scene-pick gate.
///
/// `body` is the whole leaf content area the panel was given. What it *blocks*
/// depends on its background:
/// - **Transparent** leaf → egui_dock paints nothing, so only the card the panel
///   actually drew (`ui.min_rect()`) blocks; `body − card` is see-through and the
///   full-window 3D behind it must stay clickable.
/// - **Opaque** leaf (the default: egui_dock fills it with `tab_body.bg_fill`) →
///   the WHOLE body blocks. Recording `min_rect()` here was the bug: any panel
///   whose content is shorter than its leaf turned its own painted background into
///   a "transparent gap", so clicking the empty lower half of a Modelica panel
///   picked in the hidden 3D scene behind it. (Worse for a panel that early-returns
///   without allocating: `min_rect()` is then a zero-size rect at the leaf's
///   top-left and the entire body read as gap.)
fn record_chrome(world: &mut World, ui: &egui::Ui, body: egui::Rect, transparent: bool) {
    let card = if transparent { ui.min_rect() } else { body };
    if let Some(mut gate) = world.get_resource_mut::<ScenePickGate>() {
        gate.record_chrome_panel(body, card);
    }
}

/// `egui_dock::TabViewer` impl that delegates each tab's render to
/// the matching `Panel` (for singletons) or `InstancePanel` (for
/// multi-instance tabs), looking them up by the tab's [`TabId`].
pub(crate) struct PanelTabViewer<'a> {
    pub(crate) panels: &'a mut HashMap<PanelId, Box<dyn Panel>>,
    pub(crate) instance_panels: &'a mut HashMap<PanelId, Box<dyn InstancePanel>>,
    pub(crate) world: &'a mut World,
    pub(crate) surface: PanelSurfaceStyle,
}

/// Publish the exact screen rect for a registered panel. Generic dock-slot
/// anchors remain available for lessons about a whole slot, while named panel
/// lessons use this one registry-owned key in every Workbench render mode.
pub(crate) fn publish_panel_anchor(world: &mut World, id: PanelId, rect: egui::Rect) {
    if let Some(mut anchors) = world.get_resource_mut::<HelpAnchors>() {
        anchors.set_panel(id, rect);
    }
}

impl<'a> TabViewer for PanelTabViewer<'a> {
    type Tab = TabId;

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        match *tab {
            TabId::Singleton(id) => match self.panels.get(&id) {
                Some(p) => p.dynamic_title(self.world).into(),
                None => format!("?{}?", id.as_str()).into(),
            },
            TabId::Instance { kind, instance } => match self.instance_panels.get(&kind) {
                Some(p) => p.title(self.world, instance).into(),
                None => format!("?{}#{}?", kind.as_str(), instance).into(),
            },
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        // Publish this panel's rect so feature-tour overlays can
        // spotlight it by id (`panel.<panel_id>`). Done before
        // render so even early-returning panels still register an
        // anchor for the current frame.
        let panel_rect = ui.max_rect();
        let measured_panel_rect = PanelRects::panel_rect_from_ui(ui);
        let panel_id = match *tab {
            TabId::Singleton(id) => id,
            TabId::Instance { kind, .. } => kind,
        };
        // Keep one named child zone per visible panel so a slow workbench
        // frame can be attributed to its UI owner in Tracy.
        let panel_span = match *tab {
            TabId::Singleton(id) => {
                bevy::log::info_span!("workbench_panel_render", panel = %id.as_str())
            }
            TabId::Instance { kind, instance } => bevy::log::info_span!(
                "workbench_panel_render",
                panel = %kind.as_str(),
                instance
            ),
        };
        let _panel_span = panel_span.enter();
        publish_panel_anchor(self.world, panel_id, panel_rect);

        // Publish the active tab's authoritative screen rect before rendering
        // its contents. Camera/image panels and runtime-authored surfaces both
        // consume this same geometry; neither needs to infer dock positions.
        if let Some(mut rects) = self.world.get_resource_mut::<PanelRects>() {
            match *tab {
                TabId::Singleton(_) => rects.record(panel_id, measured_panel_rect),
                TabId::Instance { instance, .. } => {
                    rects.record_instance(panel_id, instance, measured_panel_rect)
                }
            }
        }

        match *tab {
            TabId::Singleton(id) => {
                let panels = &mut *self.panels;
                let world = &mut *self.world;
                match panels.get_mut(&id) {
                    Some(panel) => {
                        // Capability-narrowed context (no raw &mut World).
                        // Mutations the panel emits are queued and applied
                        // after paint (WP-8 structural prevention).
                        let is_main_scene =
                            panel.scene_target() == Some(PanelRenderTarget::MainViewport);
                        let transparent = panel_body_is_transparent(
                            world,
                            panel.transparent_background(),
                            is_main_scene,
                        );
                        // Full leaf body (egui_dock clips the tab-content ui to the
                        // whole leaf area, below the tab bar) — NOT `max_rect()`, which
                        // only spans the growable content and misses the transparent
                        // area below a short card.
                        let body = ui.clip_rect();
                        let scroll_policy = panel.scroll_policy();
                        let intents = {
                            let mut ctx = PanelCtx::with_surface(world, self.surface);
                            match scroll_policy {
                                PanelScrollPolicy::Vertical => {
                                    egui::ScrollArea::vertical()
                                        .id_salt(("workbench_panel_body", id.as_str()))
                                        .auto_shrink([false; 2])
                                        .show(ui, |ui| panel.render(ui, &mut ctx));
                                }
                                PanelScrollPolicy::SelfManaged => panel.render(ui, &mut ctx),
                            }
                            ctx.take_intents()
                        };
                        intents.apply(world);
                        if !is_main_scene {
                            record_chrome(world, ui, body, transparent);
                        }
                    }
                    _ => {
                        let error_color = world
                            .get_resource::<lunco_theme::Theme>()
                            .map(|t| t.tokens.error)
                            .unwrap_or(egui::Color32::LIGHT_RED);
                        ui.colored_label(
                            error_color,
                            format!("Panel `{}` not registered", id.as_str()),
                        );
                    }
                }
            }
            TabId::Instance { kind, instance } => {
                let instance_panels = &mut *self.instance_panels;
                let world = &mut *self.world;
                match instance_panels.get_mut(&kind) {
                    Some(panel) => {
                        // Instance tabs are always chrome — no `InstancePanel` hosts a
                        // live scene (the scene viewport and the USD preview are both
                        // singleton `Panel`s).
                        let transparent =
                            panel_body_is_transparent(world, panel.transparent_background(), false);
                        let body = ui.clip_rect();
                        let scroll_policy = panel.scroll_policy();
                        let intents = {
                            let mut ctx = PanelCtx::with_surface(world, self.surface);
                            match scroll_policy {
                                PanelScrollPolicy::Vertical => {
                                    egui::ScrollArea::vertical()
                                        .id_salt((
                                            "workbench_instance_panel_body",
                                            kind.as_str(),
                                            instance,
                                        ))
                                        .auto_shrink([false; 2])
                                        .show(ui, |ui| panel.render(ui, &mut ctx, instance));
                                }
                                PanelScrollPolicy::SelfManaged => {
                                    panel.render(ui, &mut ctx, instance)
                                }
                            }
                            ctx.take_intents()
                        };
                        intents.apply(world);
                        record_chrome(world, ui, body, transparent);
                    }
                    _ => {
                        let error_color = world
                            .get_resource::<lunco_theme::Theme>()
                            .map(|t| t.tokens.error)
                            .unwrap_or(egui::Color32::LIGHT_RED);
                        ui.colored_label(
                            error_color,
                            format!("InstancePanel kind `{}` not registered", kind.as_str()),
                        );
                    }
                }
            }
        }
    }

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        egui::Id::new(("lunco_workbench_tab", tab.debug_id()))
    }

    /// Disable egui_dock's per-tab ScrollArea wrapper. Panels that
    /// need scrolling (code editor, docs view, telemetry lists) own
    /// their own ScrollArea internally; the dock-level wrapper would
    /// otherwise pull panel-local toolbars / sticky headers into the
    /// scrollable region and hide them when the body scrolls.
    fn scroll_bars(&self, _tab: &Self::Tab) -> [bool; 2] {
        [false, false]
    }

    fn clear_background(&self, tab: &Self::Tab) -> bool {
        match *tab {
            TabId::Singleton(id) => {
                let Some(panel) = self.panels.get(&id) else {
                    return true;
                };
                let is_main_scene = panel.scene_target() == Some(PanelRenderTarget::MainViewport);
                if panel.shows_retained_body(self.world) {
                    return false;
                }
                !panel_body_is_transparent(
                    self.world,
                    panel.transparent_background(),
                    is_main_scene,
                )
            }
            TabId::Instance { kind, instance } => {
                let Some(panel) = self.instance_panels.get(&kind) else {
                    return true;
                };
                if panel.shows_retained_body(self.world, instance) {
                    return false;
                }
                !panel_body_is_transparent(self.world, panel.transparent_background(), false)
            }
        }
    }

    /// A retained body lies behind egui, where the fill of a dock window hides it.
    fn allowed_in_windows(&self, tab: &mut Self::Tab) -> bool {
        match *tab {
            TabId::Singleton(id) => self.panels.get(&id).is_none_or(|panel| panel.can_float()),
            TabId::Instance { kind, instance } => self
                .instance_panels
                .get(&kind)
                .is_none_or(|panel| !panel.shows_retained_body(self.world, instance)),
        }
    }

    fn is_closeable(&self, tab: &Self::Tab) -> bool {
        match *tab {
            TabId::Singleton(id) => match self.panels.get(&id) {
                Some(panel) => panel.closable(),
                None => true,
            },
            TabId::Instance { kind, .. } => match self.instance_panels.get(&kind) {
                Some(panel) => panel.closable(),
                None => true,
            },
        }
    }

    /// Called when the user clicks the tab's × button. Returning
    /// [`OnCloseResponse::Ignore`] cancels the close; the tab stays.
    /// For multi-instance tabs we queue the id and cancel, so
    /// domain crates can confirm-on-unsaved-changes before the tab
    /// actually goes away. Singleton panels close immediately.
    fn on_close(&mut self, tab: &mut Self::Tab) -> OnCloseResponse {
        match *tab {
            TabId::Singleton(id) => {
                if self.panels.get(&id).is_some_and(|panel| !panel.closable()) {
                    return OnCloseResponse::Ignore;
                }
                self.world
                    .resource_mut::<PendingLayoutRequests>()
                    .0
                    .push(LayoutRequest::RemoveSingleton(id));
                OnCloseResponse::Close
            }
            TabId::Instance { .. } => {
                // `WorkbenchLayout` is extracted during render, so we
                // use the standalone `PendingTabCloses` resource. A
                // domain-side system drains it each frame, prompts
                // if needed, and fires `CloseTab` on user confirmation.
                self.world.resource_mut::<PendingTabCloses>().push(*tab);
                OnCloseResponse::Ignore
            }
        }
    }

    fn on_tab_button(&mut self, tab: &mut Self::Tab, response: &egui::Response) {
        if let TabId::Instance { kind, instance } = *tab {
            if let Some(source) = self
                .instance_panels
                .get(&kind)
                .and_then(|panel| panel.navigation_source(self.world, instance))
            {
                let display_path = lunco_assets_core::asset_path::display_source_path(
                    &source.uri,
                    self.world.get_resource::<lunco_assets_core::TwinRoots>(),
                );
                response
                    .clone()
                    .on_hover_text(format!("{}\n{}", source.mode, display_path));
            }
        }
    }

    fn context_menu(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab, _path: egui_dock::NodePath) {
        // Domain hook: dispatch to the registered InstancePanel so it
        // can draw its own menu items (Pin, Open in new view, …).
        // Singletons and unknown-kind instance tabs get no extras —
        // egui_dock still surfaces its built-in "Close" item below.
        if let TabId::Instance { kind, instance } = *tab {
            if let Some(source) = self
                .instance_panels
                .get(&kind)
                .and_then(|panel| panel.navigation_source(self.world, instance))
            {
                ui.label(&source.mode);
                let display_path = lunco_assets_core::asset_path::display_source_path(
                    &source.uri,
                    self.world.get_resource::<lunco_assets_core::TwinRoots>(),
                );
                ui.label(display_path);
                if ui.button("Reveal in Twin").clicked() {
                    trigger_or_defer(
                        self.world,
                        lunco_workbench_core::commands::RevealNavigationSource { uri: source.uri },
                    );
                    ui.close();
                }
                ui.separator();
            }
            // Take the panel out so it can mutably borrow `self.world`
            // freely while drawing its menu, then put it back. Mirrors
            // how `tab_ui` swaps panels in/out for render to dodge the
            // self-borrow conflict.
            if let Some(mut panel) = self.instance_panels.remove(&kind) {
                let mut ctx = PanelCtx::with_surface(self.world, self.surface);
                panel.tab_context_menu(ui, &mut ctx, instance);
                let intents = ctx.take_intents();
                self.instance_panels.insert(kind, panel);
                intents.apply(self.world);
            }
        }
    }

    fn tab_style_override(
        &self,
        tab: &Self::Tab,
        global_style: &egui_dock::TabStyle,
    ) -> Option<egui_dock::TabStyle> {
        // The viewport tab's header is dead space (the panel itself
        // renders nothing — the 3D scene shows behind). Make the tab
        // header fully invisible: transparent background, outline, and
        // text. The bar still occupies its 24-px row because
        // egui_dock 0.18 has no per-leaf hide-bar option.
        if *tab == TabId::Singleton(VIEWPORT_PANEL_ID) {
            let mut style = global_style.clone();
            let invisible = egui::Color32::TRANSPARENT;
            for s in [
                &mut style.active,
                &mut style.inactive,
                &mut style.focused,
                &mut style.hovered,
            ] {
                s.bg_fill = invisible;
                s.outline_color = invisible;
                s.text_color = invisible;
            }
            return Some(style);
        }
        // A retained body paints the whole tab, so the dock leaves no margin
        // around it that nobody would paint.
        if let TabId::Singleton(id) = *tab
            && self
                .panels
                .get(&id)
                .is_some_and(|panel| panel.shows_retained_body(self.world))
        {
            let mut style = global_style.clone();
            style.tab_body.inner_margin = egui::Margin::ZERO;
            return Some(style);
        }
        None
    }
}

/// One menu row in the top-bar drop-downs: label + optional shortcut,
/// greys out when `enabled` is false and then explains itself via
/// `disabled_hint` ("No document open", "Nothing to undo", …).
///
/// Extracted because the `add_enabled(…, Button::new("Label\tShortcut"))`
/// pattern is shared by Save / Close / Undo / Redo and every copy needs the
/// disabled hint — with the hint a
/// required parameter it can't be forgotten on the next menu item.
/// Returns the [`egui::Response`] so callers can still chain
/// `.on_hover_text(…)` and `.clicked()`.
pub(crate) fn menu_item(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    shortcut: &str,
    disabled_hint: &str,
) -> egui::Response {
    let text = if shortcut.is_empty() {
        label.to_owned()
    } else {
        format!("{label}\t{shortcut}")
    };
    ui.add_enabled(enabled, egui::Button::new(text))
        .on_disabled_hover_text(disabled_hint)
}

pub(crate) fn configured_command_shortcut(world: &World, id: &str) -> String {
    world
        .get_resource::<lunco_input_core::ActiveInputBindings>()
        .and_then(|settings| settings.label(id))
        .unwrap_or_default()
}

pub(crate) fn new_document_menu_label(index: usize, display: &str, shortcut: &str) -> String {
    if index == 0 && !shortcut.is_empty() {
        format!("{display}\t{shortcut}")
    } else {
        display.to_owned()
    }
}

pub(crate) fn settings_choice_menu<T>(
    ui: &mut egui::Ui,
    label: String,
    current: &mut T,
    choices: impl IntoIterator<Item = (T, String)>,
) -> bool
where
    T: Copy + PartialEq,
{
    let mut changed = false;
    ui.menu_button(label, |ui| {
        for (choice, text) in choices {
            if ui.selectable_label(*current == choice, text).clicked() {
                *current = choice;
                changed = true;
                ui.close();
            }
        }
    });
    changed
}

/// Run one contributed menu callback behind the capability-limited
/// [`MenuCtx`], then apply its typed intent. Observer triggers are deferred by
/// the active render queue until the workbench layout has been restored.
pub(crate) fn run_menu_callback(
    ui: &mut egui::Ui,
    world: &mut World,
    callback: &(dyn Fn(&mut egui::Ui, &mut MenuCtx) + Send + Sync),
) {
    let mut menu = MenuCtx::new(world);
    callback(ui, &mut menu);
    menu.take_intents().apply(world);
}

/// Edit the saved display name through its owner's command. The field keeps
/// its own draft while focused, because the saved name returns a frame or more
/// after each edit when the simulation runs in another World.
fn render_profile_name(ui: &mut egui::Ui, saved: String, world: &mut World) {
    let draft_id = ui.make_persistent_id("lunco_network_menu_username");
    let mut username = ui
        .data(|data| data.get_temp::<String>(draft_id))
        .unwrap_or(saved);
    let response = ui
        .horizontal(|ui| {
            ui.label("Name:");
            ui.add(lunco_workbench_widgets::text_editor::singleline(
                &mut username,
            ))
        })
        .inner;
    if let Some(mut anchors) =
        world.get_resource_mut::<lunco_workbench_core::presentation::HelpAnchors>()
    {
        anchors.set_static("menu.network.name", response.rect);
    }
    if response.changed() {
        trigger_or_defer(
            world,
            lunco_core_session::commands::SetUserProfile {
                username: username.clone(),
            },
        );
    }
    // Read the focus first: it takes the same egui lock as `data_mut`.
    let editing = response.has_focus();
    ui.data_mut(|data| {
        if editing {
            data.insert_temp(draft_id, username);
        } else {
            data.remove::<String>(draft_id);
        }
    });
}

/// Render the network controls shared by the File → Network submenu.
///
/// The workbench owns only the menu surface; the networking adapter in the
/// simulation serves the `JoinServer` and `LeaveServer` commands.
pub(crate) fn render_network_menu(ui: &mut egui::Ui, world: &mut World) {
    use lunco_core_session::{
        NetStatus, NetworkRole, PUBLIC_SERVER_ADDRESS,
        commands::{JoinServer, LeaveServer},
    };

    let status = world
        .get_resource::<NetStatus>()
        .cloned()
        .unwrap_or_default();

    // The host that owns the user's profile edits it; a host without one
    // offers no name field.
    if let Some(profile) = world.get_resource::<lunco_settings::ProfileSettings>() {
        render_profile_name(ui, profile.username.clone(), world);
        ui.separator();
    }

    let Some((tone, state)) = net_state(&status) else {
        ui.label("This build has no networking");
        return;
    };
    let color = net_tone_color(tone, &world.resource::<lunco_theme::Theme>().tokens);
    ui.label(egui::RichText::new(state).color(color));
    if !status.last_error.is_empty() {
        ui.label(&status.last_error);
    }
    ui.separator();
    render_session_users(ui, world);

    match status.role {
        NetworkRole::Host => {
            // Copy invite link. The address a guest should dial isn't
            // knowable from the host side (which interface?), so it's
            // editable — prefilled with the best-guess LAN IP:port the
            // adapter detected (`invite_hint`). The link carries the
            // self-signed cert digest in its `#fragment` so a browser
            // guest can pin it. Built inline (workbench keeps no
            // networking dep, D7); the canonical format lives in
            // `lunco_networking::connect_link`.
            let addr_id = ui.make_persistent_id("lunco_network_invite_address");
            let mut invite_addr = ui.data_mut(|d| {
                d.get_temp::<String>(addr_id)
                    .unwrap_or_else(|| status.invite_hint.clone())
            });
            ui.horizontal(|ui| {
                ui.label("Guest dials:");
                ui.add(lunco_workbench_widgets::text_editor::singleline(
                    &mut invite_addr,
                ));
            });
            let digest = status.invite_digest.trim();
            let frag = if digest.is_empty() {
                String::new()
            } else {
                format!("#{digest}")
            };
            let a = invite_addr.trim();
            let enabled = !a.is_empty();
            // The public server's host also serves the browser application.
            let site = PUBLIC_SERVER_ADDRESS
                .rsplit_once(':')
                .map_or(PUBLIC_SERVER_ADDRESS, |(host, _)| host);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(enabled, egui::Button::new("Copy web link"))
                    .on_hover_text(format!("https://{site}/?connect=… — opens in a browser"))
                    .on_disabled_hover_text("Enter the address guests should dial first")
                    .clicked()
                {
                    let link = format!("https://{site}/?connect={a}{frag}");
                    ui.ctx().copy_text(link);
                }
                let app_q = if digest.is_empty() {
                    String::new()
                } else {
                    format!("&digest={digest}")
                };
                if ui
                    .add_enabled(enabled, egui::Button::new("Copy app link"))
                    .on_hover_text("luncosim://connect?… — opens the desktop app")
                    .on_disabled_hover_text("Enter the address guests should dial first")
                    .clicked()
                {
                    let link = format!("luncosim://connect?address={a}{app_q}");
                    ui.ctx().copy_text(link);
                }
            });
            ui.data_mut(|d| d.insert_temp(addr_id, invite_addr));
        }
        NetworkRole::Client => {
            if !status.last_error.is_empty() && ui.button("Try again").clicked() {
                trigger_or_defer(
                    world,
                    JoinServer {
                        address: status.endpoint.clone(),
                        digest: String::new(),
                    },
                );
                ui.close();
            }
            if ui.button("Disconnect").clicked() {
                trigger_or_defer(world, LeaveServer {});
                ui.close();
            }
        }
        NetworkRole::Standalone => {
            if ui
                .button("Connect to the global server")
                .on_hover_text(format!(
                    "Join everyone on {PUBLIC_SERVER_ADDRESS}. Its scene replaces the open one."
                ))
                .clicked()
            {
                trigger_or_defer(
                    world,
                    JoinServer {
                        address: PUBLIC_SERVER_ADDRESS.to_owned(),
                        digest: String::new(),
                    },
                );
                ui.close();
            }
            ui.separator();
            // Editable address persisted in egui temp memory so it
            // survives across frames while the menu is open. Seeded
            // from the adapter's `connect_hint` (page origin / local).
            let id = ui.make_persistent_id("lunco_network_menu_address");
            let mut address = ui.data_mut(|d| {
                d.get_temp::<String>(id)
                    .unwrap_or_else(|| status.connect_hint.clone())
            });
            ui.horizontal(|ui| {
                ui.label("Server:");
                ui.add(lunco_workbench_widgets::text_editor::singleline(
                    &mut address,
                ));
            });
            // Optional self-signed cert digest to pin. A browser
            // joining a self-signed LAN/dev host by IP needs this
            // (it can't skip TLS validation); paste the digest the
            // host prints (`🔐 WebTransport cert digest: …`). Leave
            // blank for a CA-cert host or a native bare-IP dial.
            let digest_id = ui.make_persistent_id("lunco_network_menu_digest");
            let mut digest = ui
                .data_mut(|d| d.get_temp::<String>(digest_id))
                .unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label("Cert digest:");
                ui.add(
                    text_editor::singleline(&mut digest).hint_text("optional — self-signed host"),
                );
            });
            let enabled = !address.trim().is_empty();
            if ui
                .add_enabled(enabled, egui::Button::new("Connect"))
                .on_disabled_hover_text("Enter a server address first")
                .clicked()
            {
                trigger_or_defer(
                    world,
                    JoinServer {
                        address: address.trim().to_owned(),
                        digest: digest.trim().to_owned(),
                    },
                );
                ui.close();
            }
            ui.data_mut(|d| d.insert_temp(id, address));
            ui.data_mut(|d| d.insert_temp(digest_id, digest));
        }
    }
}

/// Render the document-editing commands used by both the direct Edit menu and
/// the compact title-bar overflow menu.
pub(crate) fn render_edit_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    menus: &WorkbenchMenuRegistry,
) {
    let has_active = world
        .resource::<WorkspaceResource>()
        .active_document
        .is_some();
    // Ask the domain probes whether the active document's undo/redo stacks are
    // actually non-empty; first probe to recognise the document wins (same
    // contract as the EditorIntent resolvers). No probe answering falls back
    // to plain "a document is active" so a domain that registered no probe
    // keeps working entries.
    let (can_undo, can_redo) = menus
        .undo_probes
        .iter()
        .find_map(|probe| probe(&UndoProbeCtx::new(world)))
        .unwrap_or((has_active, has_active));
    let undo_hint = if has_active {
        "Nothing to undo"
    } else {
        "No document open"
    };
    let redo_hint = if has_active {
        "Nothing to redo"
    } else {
        "No document open"
    };
    if menu_item(
        ui,
        can_undo,
        "Undo",
        &configured_command_shortcut(world, "editor.undo"),
        undo_hint,
    )
    .clicked()
    {
        trigger_or_defer(world, lunco_doc_bevy::EditorIntent::Undo);
        ui.close();
    }
    if menu_item(
        ui,
        can_redo,
        "Redo",
        &configured_command_shortcut(world, "editor.redo"),
        redo_hint,
    )
    .clicked()
    {
        trigger_or_defer(world, lunco_doc_bevy::EditorIntent::Redo);
        ui.close();
    }

    // Domain plugins (e.g. the Modelica code editor) contribute Cut/Copy/
    // Paste/Select-All here via `register_edit_menu`. The capability-limited
    // MenuCtx keeps the command path shared with the direct menu.
    if !menus.edit_menu.is_empty() {
        ui.separator();
        for cb in &menus.edit_menu {
            run_menu_callback(ui, world, cb.as_ref());
        }
    }
}

/// Render Settings in either its direct top-level menu or the compact
/// overflow menu. Settings submenu sizing remains owned by the existing
/// viewport-bounded helper.
pub(crate) fn render_settings_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    menus: &WorkbenchMenuRegistry,
) {
    ui.label(
        egui::RichText::new("Theme")
            .text_style(lunco_theme::TypographyRole::Label.text_style())
            .weak(),
    );
    let mut request = None;
    if let Some(selection) = world.get_resource::<crate::theme_command::ThemeSelection>() {
        for choice in selection.choices() {
            let selected = selection.selected() == Some(choice.id.as_str());
            if ui.radio(selected, &choice.label).clicked() && !selected {
                request = Some(choice.id.clone());
            }
        }
    }
    if let Some(name) = request {
        world.trigger(crate::theme_command::SetTheme {
            name,
            persist: None,
        });
    }
    ui.separator();

    // Feature areas stay discoverable without forcing the root Settings menu
    // to contain every row or fill the viewport. Script settings use the same
    // replaceable provider and Twin lifetimes as scripted workbench menus.
    let active_twin_id = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|workspace| workspace.active_twin)
        .map(lunco_workspace::TwinId::raw);
    let mut labels = Vec::new();
    for (label, _) in &menus.settings_submenus {
        if !labels.contains(label) {
            labels.push(label.clone());
        }
    }
    for submenu in &menus.scripted_settings_submenus {
        if submenu.is_visible_for_active_twin(active_twin_id) && !labels.contains(&submenu.label) {
            labels.push(submenu.label.clone());
        }
    }
    for label in labels {
        ui.menu_button(&label, |ui| {
            let max_width = settings_submenu_max_width(ui.ctx().content_rect().width());
            let max_height = ui.spacing().interact_size.y * 24.0;
            egui::ScrollArea::vertical()
                .max_width(max_width)
                .max_height(max_height)
                .auto_shrink([true, true])
                .show(ui, |ui| {
                    let native_callbacks = menus
                        .settings_submenus
                        .iter()
                        .filter(|(native_label, _)| native_label == &label)
                        .flat_map(|(_, callbacks)| callbacks.iter())
                        .collect::<Vec<_>>();
                    let mut scripted = menus
                        .scripted_settings_submenus
                        .iter()
                        .filter(|submenu| {
                            submenu.label == label
                                && submenu.is_visible_for_active_twin(active_twin_id)
                        })
                        .collect::<Vec<_>>();
                    scripted.sort_by(|left, right| {
                        left.order
                            .cmp(&right.order)
                            .then_with(|| left.provider.cmp(&right.provider))
                    });
                    for (index, callback) in native_callbacks.iter().enumerate() {
                        if index > 0 {
                            ui.separator();
                        }
                        run_menu_callback(ui, world, callback.as_ref());
                    }
                    let mut has_previous = !native_callbacks.is_empty();
                    for submenu in scripted {
                        if has_previous && submenu.separator_before {
                            ui.separator();
                        }
                        run_menu_callback(ui, world, submenu.callback.as_ref());
                        has_previous = true;
                    }
                });
        });
    }
}

/// Render Help in either its direct top-level menu or the compact overflow
/// menu.
pub(crate) fn render_help_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    menus: &WorkbenchMenuRegistry,
    layout: &WorkbenchLayout,
) {
    ui.menu_button("Perspective help", |ui| {
        for perspective in &layout.perspectives {
            if ui.button(perspective.title()).clicked() {
                trigger_or_defer(
                    world,
                    lunco_workbench_help_ui::OpenPerspectiveHelp {
                        perspective: perspective.id().as_str().to_owned(),
                    },
                );
                ui.close();
            }
        }
    });
    ui.hyperlink_to(
        "LunCoSim documentation",
        "https://luncosim.github.io/luncosim-docs/#current-status",
    );
    ui.separator();
    if let Some(identity) = world.get_resource::<lunco_core::BuildIdentity>() {
        ui.label(format!(
            "{} · {}",
            running_app_name(),
            identity.version_label()
        ));
        if let Some(source_url) = identity.source_url() {
            ui.hyperlink_to("View source commit on GitHub", source_url);
        } else {
            ui.label(
                egui::RichText::new("Source commit unavailable")
                    .weak()
                    .italics(),
            );
        }
    }
    if !menus.help_menu.is_empty() {
        ui.separator();
        for cb in &menus.help_menu {
            run_menu_callback(ui, world, cb.as_ref());
        }
    }
}

/// Render Time in either its direct top-level menu or the compact overflow
/// menu. Every rate still uses the single TimeTransport command authority.
pub(crate) fn render_time_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    menus: &WorkbenchMenuRegistry,
) {
    ui.label(
        egui::RichText::new("Simulation rate")
            .text_style(lunco_theme::TypographyRole::Label.text_style())
            .weak(),
    );
    let (paused, rate) = world
        .get_resource::<lunco_time::TimeTransport>()
        .map(|t| (matches!(t.mode, lunco_time::TransportMode::Paused), t.rate))
        .unwrap_or((false, 1.0));
    if let Some(transport) = world.get_resource::<lunco_time::TimeTransport>() {
        let achieved = world
            .get_resource::<lunco_time::TransportThroughput>()
            .and_then(|throughput| throughput.achieved_rate(transport));
        let target = lunco_time::realtime_rate_label(rate);
        let status = if paused {
            format!("Target {target} · Paused")
        } else if let Some(achieved) = achieved {
            format!("Target {target} · Actual {achieved:.2}x")
        } else {
            format!("Target {target} · Actual —")
        };
        ui.label(status).on_hover_text("Measured completed simulation time per real second. The target does not change the physics timestep; limited compute can reduce the achieved rate.");
    }

    // Every listed rate uses the same causal fixed-step path. Higher rates
    // drain more fixed iterations per render frame while the fixed timestep
    // and solver fidelity stay unchanged.
    ui.label(
        egui::RichText::new("Physics realtime")
            .text_style(lunco_theme::TypographyRole::Label.text_style())
            .weak(),
    );
    ui.horizontal(|ui| {
        for &m in lunco_time::REALTIME_RATE_OPTIONS {
            let on = !paused && (rate - m).abs() < f64::EPSILON;
            if ui
                .selectable_label(on, lunco_time::realtime_rate_label(m))
                .on_hover_text("Request this simulation rate (physics included)")
                .clicked()
            {
                trigger_or_defer(
                    world,
                    lunco_time::SetTimeTransport {
                        playing: Some(true),
                        rate: Some(m),
                    },
                );
            }
        }
    });
    if !rate.is_finite() || rate > lunco_time::MAX_REALTIME_RATE {
        // `Res<Theme>`, NOT `lunco_theme::active(ctx)`: the latter reads a
        // per-frame copy that only the Modelica canvas ever publishes, so
        // everywhere else it silently returns the system theme.
        let warn = world
            .get_resource::<lunco_theme::Theme>()
            .map(|t| t.tokens.warning)
            .unwrap_or(egui::Color32::YELLOW);
        ui.label(egui::RichText::new(format!("Unsupported live rate: {rate:.0}x")).color(warn))
            .on_hover_text("Live transport is bounded to 64x; higher rates are rejected.");
    }

    if !menus.time_menu.is_empty() {
        ui.separator();
        for cb in &menus.time_menu {
            run_menu_callback(ui, world, cb.as_ref());
        }
    }
}

/// Render registered custom menus without creating a second callback path.
pub(crate) fn render_custom_menus(
    ui: &mut egui::Ui,
    world: &mut World,
    menus: &WorkbenchMenuRegistry,
    mut anchors: Option<&mut Vec<(Cow<'static, str>, egui::Rect)>>,
) {
    let active_twin_id = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|workspace| workspace.active_twin)
        .map(lunco_workspace::TwinId::raw);
    let _span = bevy::log::info_span!(
        "workbench_custom_menus_render",
        custom_menu_count = menus.custom_menus.len(),
        scripted_menu_count = menus.scripted_menus.len(),
    )
    .entered();
    for (name, cb) in &menus.custom_menus {
        let response = ui.menu_button(name, |ui| {
            run_menu_callback(ui, world, cb.as_ref());
            let mut contributions = menus
                .scripted_menus
                .iter()
                .filter(|contribution| {
                    contribution.label == *name
                        && contribution.is_visible_for_active_twin(active_twin_id)
                })
                .collect::<Vec<_>>();
            contributions.sort_by(|left, right| {
                left.order
                    .cmp(&right.order)
                    .then_with(|| left.provider.cmp(&right.provider))
            });
            let mut has_previous = true;
            for contribution in &contributions {
                if has_previous && contribution.separator_before {
                    ui.separator();
                }
                run_menu_callback(ui, world, contribution.callback.as_ref());
                has_previous = true;
            }
        });
        if let Some(anchors) = anchors.as_deref_mut() {
            anchors.push((Cow::Owned(name.clone()), response.response.rect));
        }
    }
    for (index, menu) in menus.scripted_menus.iter().enumerate() {
        if !menu.is_visible_for_active_twin(active_twin_id) {
            continue;
        }
        if menus
            .custom_menus
            .iter()
            .any(|(name, _)| name == &menu.label)
            || menus.scripted_menus[..index].iter().any(|earlier| {
                earlier.label == menu.label && earlier.is_visible_for_active_twin(active_twin_id)
            })
        {
            continue;
        }
        let response = ui.menu_button(&menu.label, |ui| {
            let mut contributions = menus
                .scripted_menus
                .iter()
                .filter(|contribution| {
                    contribution.label == menu.label
                        && contribution.is_visible_for_active_twin(active_twin_id)
                })
                .collect::<Vec<_>>();
            contributions.sort_by(|left, right| {
                left.order
                    .cmp(&right.order)
                    .then_with(|| left.provider.cmp(&right.provider))
            });
            let mut has_previous = false;
            for contribution in &contributions {
                if has_previous && contribution.separator_before {
                    ui.separator();
                }
                run_menu_callback(ui, world, contribution.callback.as_ref());
                has_previous = true;
            }
        });
        if let Some(anchors) = anchors.as_deref_mut() {
            anchors.push((Cow::Owned(menu.label.clone()), response.response.rect));
        }
    }
}

/// The title-bar policy is based on measured widget widths and the same
/// available width that egui gives the menu row. File and View remain direct
/// on compact windows; the registered domain menus plus secondary application
/// menus move together under More so no command is duplicated or lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopMenuMode {
    Direct,
    Overflow,
}

fn measured_menu_button_width(ui: &egui::Ui, label: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(label.to_owned(), font, ui.visuals().text_color())
        .size()
        .x
        + 2.0 * ui.spacing().button_padding.x
}

pub(crate) fn measured_menu_row_width<'a>(
    ui: &egui::Ui,
    labels: impl IntoIterator<Item = &'a str>,
) -> f32 {
    let (buttons, count) = labels
        .into_iter()
        .fold((0.0, 0usize), |(buttons, count), label| {
            (buttons + measured_menu_button_width(ui, label), count + 1)
        });
    buttons + ui.spacing().item_spacing.x * count.saturating_sub(1) as f32
}

pub(crate) fn top_menu_mode(
    available_width: f32,
    direct_menu_width: f32,
    right_controls_width: f32,
) -> TopMenuMode {
    if available_width >= direct_menu_width + right_controls_width {
        TopMenuMode::Direct
    } else {
        TopMenuMode::Overflow
    }
}

pub(crate) fn measured_titlebar_right_width(
    ui: &egui::Ui,
    tabs: &[(PerspectiveId, String, bool)],
    titlebar_control_size: egui::Vec2,
) -> f32 {
    let tab_width = measured_menu_row_width(ui, tabs.iter().map(|(_, title, _)| title.as_str()));
    let transport_width = titlebar_control_size.x;
    #[cfg(all(not(target_os = "macos"), not(target_arch = "wasm32")))]
    let window_controls_width = titlebar_control_size.x * 3.0;
    #[cfg(any(target_os = "macos", target_arch = "wasm32"))]
    let window_controls_width = 0.0;
    #[cfg(all(not(target_os = "macos"), not(target_arch = "wasm32")))]
    let window_control_count = 3;
    #[cfg(any(target_os = "macos", target_arch = "wasm32"))]
    let window_control_count = 0;
    let buttons = tabs.len() + 1 + window_control_count;
    let gaps = buttons.saturating_sub(1) as f32 * ui.spacing().item_spacing.x;
    tab_width + transport_width + window_controls_width + gaps + ui.spacing().item_spacing.x * 2.0
}

pub(crate) fn truncate_title_to_width(ui: &egui::Ui, title: &str, max_width: f32) -> String {
    let font = lunco_theme::TypographyRole::Label.font_id(ui.style().as_ref());
    let color = ui.visuals().text_color();
    if max_width <= 0.0 {
        return String::new();
    }
    let width = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font.clone(), color)
            .size()
            .x
    };
    if width(title) <= max_width {
        return title.to_owned();
    }
    // The listening endpoint is the operational part of the title. Preserve
    // it ahead of the decorative application name when a compact gap cannot
    // fit the complete window title.
    if let Some(index) = title.find("Listening on") {
        let listening = &title[index..];
        if width(listening) <= max_width {
            return listening.to_owned();
        }
    }
    let ellipsis = "…";
    let ellipsis_width = width(ellipsis);
    if ellipsis_width > max_width {
        return String::new();
    }
    let mut chars: Vec<char> = title.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let mut candidate: String = chars.iter().collect();
        candidate.push_str(ellipsis);
        if width(&candidate) <= max_width {
            return candidate;
        }
    }
    String::new()
}

pub(crate) fn needs_full_backdrop(
    layout: &WorkbenchLayout,
    viewport_empty: bool,
    no_active_scene_camera: bool,
) -> bool {
    let scene_backed_perspective = layout.active_perspective_scene_visible_when_docked();
    (!scene_backed_perspective
        && !viewport::layout_is_empty(layout)
        && !viewport::layout_contains_panel(layout, VIEWPORT_PANEL_ID))
        || viewport_empty
        || no_active_scene_camera
}

/// Return whether the camera bound by the viewport is exposed to the user.
///
/// `SceneViewport::active_camera` is the selection binding, while
/// `Camera::is_active` is the renderer's actual state. A perspective switch
/// can publish a new visible layout before the camera reconciler has activated
/// the bound camera, and a bound camera stays inactive behind the loading
/// backdrop.
pub(crate) fn scene_camera_is_exposed(world: &World) -> bool {
    let Some(active_camera) = world
        .get_resource::<lunco_viewport_core::SceneViewport>()
        .and_then(lunco_viewport_core::SceneViewport::exposed_camera)
    else {
        return false;
    };

    world
        .get_entity(active_camera)
        .ok()
        .and_then(|entity| entity.get::<Camera>())
        .is_some_and(|camera| camera.is_active)
}

/// Build the title-bar perspective entries from the registered perspectives.
/// Registration controls availability for authored flows and API commands;
/// [`Perspective::show_in_switcher`] controls only everyday navigation chrome.
pub(crate) fn perspective_switcher_tabs(
    layout: &WorkbenchLayout,
) -> Vec<(PerspectiveId, String, bool)> {
    let active = layout.active_perspective.as_ref();
    layout
        .perspectives
        .iter()
        .filter(|perspective| perspective.show_in_switcher())
        .map(|perspective| {
            let id = perspective.id();
            (id.clone(), perspective.title(), active == Some(&id))
        })
        // Iterate in reverse so right-to-left layout still puts them in
        // registration order from left to right.
        .rev()
        .collect()
}

/// Stable help-anchor key for a perspective tab in the title bar.
pub(crate) fn perspective_help_anchor(id: PerspectiveId) -> String {
    format!("menu.perspective.{}", id.as_str())
}

/// One-line menu hint for a perspective: the first sentence of its authored
/// description. The help popup shows the full description.
pub(crate) fn perspective_hint(description: &str) -> &str {
    let description = description.trim();
    description
        .match_indices(". ")
        .next()
        .map_or(description, |(end, _)| &description[..=end])
}

/// Perspective picker shared by View → Perspectives and the compact title-bar
/// picker. Each entry shows its one-line hint and a help action; pinned tasks
/// come first, specialist perspectives (hidden from the switcher) follow.
pub(crate) fn render_perspective_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    layout: &WorkbenchLayout,
) {
    // Keeps the wrapped hints to a readable column inside the menu popup.
    const HINT_WIDTH: f32 = 300.0;
    let theme = lunco_theme::active(ui.ctx());
    let muted = theme.tokens.text_subdued;
    let help_shortcut = configured_command_shortcut(world, "workbench.help");
    ui.set_max_width(HINT_WIDTH);
    for (pinned, heading) in [(true, "Tasks"), (false, "Specialist")] {
        let mut entries = layout
            .perspectives
            .iter()
            .filter(|perspective| perspective.show_in_switcher() == pinned)
            .peekable();
        if entries.peek().is_none() {
            continue;
        }
        ui.label(egui::RichText::new(heading).small().color(muted));
        for perspective in entries {
            let id = perspective.id();
            let title = perspective.title();
            let active = layout.active_perspective.as_ref() == Some(&id);
            ui.horizontal(|ui| {
                let activate = ui
                    .selectable_label(active, title.as_str())
                    .on_hover_text(perspective.description());
                let help = lunco_workbench_widgets::icon_button(
                    ui,
                    lunco_workbench_widgets::UiIcon::Info,
                    &format!("What can I do in {title}?"),
                );
                if activate.clicked() {
                    world
                        .resource_mut::<PendingLayoutRequests>()
                        .0
                        .push(LayoutRequest::ActivatePerspective(id.as_str().to_owned()));
                    ui.close();
                }
                if help.clicked() {
                    trigger_or_defer(
                        world,
                        lunco_workbench_help_ui::OpenPerspectiveHelp {
                            perspective: id.as_str().to_owned(),
                        },
                    );
                    ui.close();
                }
            });
            ui.add(
                egui::Label::new(
                    egui::RichText::new(perspective_hint(perspective.description()))
                        .small()
                        .color(muted),
                )
                .wrap(),
            );
            ui.add_space(theme.spacing.item_spacing);
        }
        ui.separator();
    }
    if menu_item(
        ui,
        layout.active_perspective.is_some(),
        "Help for this view",
        &help_shortcut,
        "No perspective is active yet",
    )
    .clicked()
    {
        trigger_or_defer(
            world,
            lunco_workbench_help_ui::OpenPerspectiveHelp::default(),
        );
        ui.close();
    }
}

/// Render the bottom status strip, its active-progress notice, and the
/// recent-history popup. The progress notice is a non-exclusive overlay so it
/// never occupies egui's single open-popup slot: menus and other user-opened
/// popups stay usable while a scene loads. Expanding the notice opens the
/// discrete recent history. Live progress stays out of the history list.
pub(crate) fn render_status_bar_inner(
    ui: &mut egui::Ui,
    world: &mut World,
    theme: &lunco_theme::Theme,
) {
    use lunco_status_core::status_bus::{StatusBarAction, StatusBus, StatusLevel};

    let popup_id = ui.make_persistent_id("lunco_workbench_status_bar_popup");
    let runtime_fault = world
        .get_resource::<lunco_core::RuntimeFaults>()
        .and_then(|faults| faults.first.clone());
    let popup_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let history_surface_open = popup_open;
    let scene_transition_active = world
        .get_resource::<lunco_core::SceneTransitionCoordinator>()
        .is_some_and(|coordinator| coordinator.active().is_some() || coordinator.has_admitted());
    let scene_transition_is_clearing = world
        .get_resource::<lunco_core::SceneTransitionCoordinator>()
        .is_some_and(|coordinator| {
            matches!(
                coordinator.active(),
                Some(lunco_core::SceneTransition::Clear)
            )
        });

    let viewport_loading = world
        .get_resource::<lunco_viewport_core::SceneViewport>()
        .and_then(viewport_loading_event);
    let scene_loading_elapsed = viewport_loading.as_ref().map(|event| event.at.elapsed());
    // The covered main view is loading from the request to its first frame,
    // which starts before the scene transition and ends after it.
    let scene_loading = scene_transition_active || viewport_loading.is_some();

    // Snapshot the compact status strip before painting. The event history is
    // collected only after the popup is known to be open below.
    let (mut notification, primary_progress) = {
        let bus = world.resource::<StatusBus>();
        let faulted = runtime_fault.is_some();
        let notification = status_bar_notification_snapshot(
            bus,
            history_surface_open,
            scene_loading,
            faulted,
            viewport_loading.as_ref(),
        );
        let primary_progress = bus
            .active_progress()
            .filter(|event| {
                status_progress_visible_for_scene_lifecycle(*event, scene_loading, faulted)
            })
            .min_by_key(|event| event.at)
            .or(viewport_loading.as_ref().filter(|_| !faulted))
            .cloned();
        (notification, primary_progress)
    };
    if let StatusBarNotificationSnapshot::Event(event) = &mut notification {
        event.message = display_status_message(world, &event.message);
    }
    let primary_progress_message = primary_progress
        .as_ref()
        .map(|event| display_status_message(world, &event.message));
    let mut history = Vec::new();
    #[cfg(feature = "api")]
    if let Some(mut presentation) =
        world.get_resource_mut::<lunco_capture::presentation::CaptureUiPresentation>()
    {
        let loading_visible = primary_progress.is_some()
            || matches!(&notification, StatusBarNotificationSnapshot::Event(event) if event.level == StatusLevel::Progress);
        presentation.set_loading_visible(loading_visible);
    }
    let mut history_loaded = false;
    let latest = match &notification {
        StatusBarNotificationSnapshot::Event(event) => Some(event),
        StatusBarNotificationSnapshot::Hidden | StatusBarNotificationSnapshot::Ready => None,
    };
    let perf_stats = world.resource::<PerfStats>().clone();
    let perf_enabled = world.resource::<PerfHudSettings>().enabled.unwrap_or(false);
    // Engine frame health advances with rendered frames, including before a
    // Twin is active. Its shared snapshot owns this history; simulation
    // telemetry remains sampled on its fixed simulation clock.
    let frame_time_samples = if perf_enabled {
        world
            .get_resource::<lunco_core_runtime::EngineHealthSnapshot>()
            .map(|health| {
                health
                    .frame_time_history
                    .iter()
                    .copied()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let frame_time_p99 = telemetry_values_stats(&frame_time_samples).map(|stats| stats.p99 as f32);
    let perf_readout = PerfReadout {
        fps: perf_stats.fps,
        frame_ms: perf_stats.frame_ms,
        frame_p99_ms: frame_time_p99,
        physics_hz: perf_stats.physics_hz,
        physics_ms: perf_stats.physics_ms,
        modelica_ms_per_physics_step: perf_stats.modelica_ms_per_physics_step,
    };
    let perf_segments = perf_readout.full();
    let compact_perf_segments = perf_readout.compact();
    let perf_text = perf_segments.joined();
    let required_perf_width = perf_text_width(ui, &perf_text)
        + STATUS_BAR_PERF_EDGE_INSET
        + ui.spacing().item_spacing.x
        + STATUS_BAR_SEPARATOR_RESERVE;
    let desired_perf_width = perf_text_width(ui, &perf_text)
        + 120.0
        + ui.spacing().item_spacing.x
        + STATUS_BAR_PERF_EDGE_INSET;
    let mut perf_tooltip = perf_text.clone();
    if perf_stats.modelica_ms_per_physics_step.is_some() {
        perf_tooltip.push_str("\nModelica: total measured worker service time per completed physics step, averaged over the latest one-second window. Includes all models; parallel worker contributions overlap. Excludes queue waiting and render delays.");
    }
    if let Some(ms) = perf_stats.modelica_worker_step_ms {
        perf_tooltip.push_str(&format!("\nModelica worker: {ms:.3} ms, largest instance mean over the latest wall-clock window."));
    }
    perf_tooltip.push_str(&perf_memory_text(
        perf_stats.process_memory_gib,
        perf_stats.gpu_memory_gib,
    ));
    // Reserve room for the networking chip on the right so the clickable
    // status region doesn't overlap it.
    let net_active = world
        .get_resource::<lunco_core_session::NetStatus>()
        .is_some_and(lunco_core_session::NetStatus::available);
    let scene_name = world
        .get_resource::<CurrentSceneName>()
        .map(|s| s.0.clone())
        .unwrap_or_default();
    let scene_path = world
        .get_resource::<CurrentScenePath>()
        .map(|s| s.0.clone())
        .unwrap_or_default();
    let scene_label = loaded_scene_display_name(world, &scene_name, &scene_path);
    let scene_source_label = lunco_assets_core::asset_path::display_source_path(
        &scene_path,
        world.get_resource::<lunco_assets_core::TwinRoots>(),
    );
    let scene_visible = !scene_label.is_empty();
    let scene_popup_id = ui.make_persistent_id("lunco_workbench_loaded_scene_popup");
    let recent_events_width = status_popup_width(ui.ctx().content_rect().width());
    let mut status_action = None;
    let mut expand_status_history = false;

    ui.horizontal(|ui| {
        let bar_width = ui.available_width();
        // Reserve the exact bounded footprint of every control to the right of
        // the status scope. The controls shrink together on compact windows;
        // the left scope never competes with an unbounded label.
        let right_widths = status_bar_right_widths(
            bar_width,
            if perf_enabled {
                desired_perf_width
            } else {
                0.0
            },
            required_perf_width,
            net_active,
        );
        let right_reserve = right_widths.total();
        let scene_left_width = if scene_visible {
            STATUS_BAR_SCENE_MAX_WIDTH.min((bar_width * 0.22).max(0.0))
        } else {
            0.0
        };
        let scene_left_gap = if scene_visible {
            STATUS_BAR_SEPARATOR_RESERVE
        } else {
            0.0
        };
        let notification_width = status_bar_notification_width(
            bar_width,
            right_reserve + scene_left_width + scene_left_gap,
            recent_events_width,
        );
        let status_width = notification_width + scene_left_width + scene_left_gap;

        // The status message scope on the left
        let latest_attention = latest
            .as_ref()
            .is_some_and(|event| event.level == StatusLevel::Attention);
        let mut attention_clicked = false;
        let mut history_clicked = false;
        let response = ui
            .allocate_ui_with_layout(
                egui::vec2(notification_width, 18.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    if let StatusBarNotificationSnapshot::Event(l) = &notification {
                        let dot_color = match l.level {
                            StatusLevel::Error => theme.tokens.error,
                            StatusLevel::Attention => theme.tokens.error,
                            StatusLevel::Warn => theme.tokens.warning,
                            StatusLevel::Progress | StatusLevel::Info => theme.tokens.success,
                        };
                        let attention = l.level == StatusLevel::Attention;
                        // The strip is a single-line summary surface. Keep the
                        // complete event in the tooltip and history popup, but
                        // never let diagnostic/newline-heavy payloads define
                        // the button or label's intrinsic width.
                        let scene_progress = l.level == StatusLevel::Progress
                            && l.source == lunco_status_core::status_bus::SCENE_SOURCE;
                        let display_message = if scene_progress {
                            ""
                        } else {
                            status_message_summary(&l.message)
                        };
                        let display_source = if scene_progress {
                            status_progress_source_label(l.source, scene_transition_is_clearing)
                        } else {
                            l.source
                        };
                        if attention {
                            attention_clicked = ui
                                .add_sized(
                                    [ui.available_width(), 18.0],
                                    egui::Button::new(
                                        egui::RichText::new(display_message)
                                            .text_style(
                                                lunco_theme::TypographyRole::Caption.text_style(),
                                            )
                                            .strong()
                                            .color(theme.tokens.error),
                                    )
                                    .right_text(egui::Atom::grow())
                                    .truncate(),
                                )
                                .on_hover_text(&l.message)
                                .clicked();
                        } else {
                            // Painted circle instead of `●` so we don't depend
                            // on a font that ships U+25CF (the wasm build's
                            // egui font fallback chain doesn't, hence "tofu"
                            // boxes for that glyph).
                            let (rect, _) = ui
                                .allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                            ui.painter().circle_filled(rect.center(), 4.0, dot_color);
                            let notification = status_notification_layout_job(
                                ui.style(),
                                l.level,
                                display_source,
                                display_message,
                                dot_color,
                            );
                            let notification_width = status_bar_message_width(
                                ui.available_width(),
                                l.progress_pct.is_some(),
                                ui.spacing().item_spacing.x,
                            );
                            history_clicked = ui
                                .add_sized(
                                    [notification_width, 18.0],
                                    egui::Button::new(notification)
                                        .right_text(egui::Atom::grow())
                                        .frame(false)
                                        .truncate(),
                                )
                                .on_hover_text(&l.message)
                                .clicked();
                            if l.level == StatusLevel::Progress {
                                if let Some(pct) = l.progress_pct {
                                    ui.add(
                                        egui::ProgressBar::new((pct as f32) / 100.0)
                                            .desired_width(120.0)
                                            .desired_height(6.0),
                                    );
                                } else {
                                    ui.spinner();
                                }
                            }
                        }
                    } else {
                        let text = if matches!(&notification, StatusBarNotificationSnapshot::Ready)
                        {
                            "ready"
                        } else {
                            ""
                        };
                        history_clicked = ui
                            .add_sized(
                                [ui.available_width(), 18.0],
                                egui::Button::new(
                                    egui::RichText::new(text)
                                        .text_style(
                                            lunco_theme::TypographyRole::Caption.text_style(),
                                        )
                                        .weak(),
                                )
                                .right_text(egui::Atom::grow())
                                .frame(false),
                            )
                            .clicked();
                    }
                },
            )
            .response
            .on_hover_text(if history_surface_open {
                "Click to close recent status events"
            } else {
                "Click to view recent status events"
            });

        let mut scene_response = None;
        if scene_visible {
            ui.separator();
            let response = ui
                .allocate_ui_with_layout(
                    egui::vec2(scene_left_width, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add_sized(
                            [scene_left_width, 18.0],
                            egui::Label::new(egui::RichText::new(&scene_label).small())
                                .truncate()
                                .sense(egui::Sense::click()),
                        )
                    },
                )
                .inner
                .on_hover_text(format!(
                    "Loaded scene: {scene_label}\nClick to show the full path"
                ));
            if response.clicked() {
                egui::Popup::toggle_id(ui.ctx(), scene_popup_id);
            }
            scene_response = Some(response);
        }

        // Keep the notification compact without pulling the right-hand
        // controls away from the edge of the status bar. Mark the end of the
        // clickable notification before the spacer so the alignment gap
        // cannot be mistaken for part of the recent-event surface.
        let spacer_width = (bar_width - status_width - right_reserve).max(0.0);
        if spacer_width > 0.0 {
            ui.separator();
            ui.add_space(spacer_width);
        }

        if attention_clicked {
            if let Some(source) = latest
                .as_ref()
                .filter(|event| event.level == StatusLevel::Attention)
                .map(|event| event.source)
            {
                status_action = Some(StatusBarAction { source });
            } else {
                unreachable!("attention status button rendered without an attention event");
            }
        } else if !latest_attention && history_clicked {
            if egui::Popup::is_id_open(ui.ctx(), popup_id) {
                egui::Popup::close_id(ui.ctx(), popup_id);
            } else {
                egui::Popup::open_id(ui.ctx(), popup_id);
            }
        }

        if !history_loaded && egui::Popup::is_id_open(ui.ctx(), popup_id) {
            history = status_history_snapshot(world.resource::<StatusBus>());
            for (_, event) in &mut history {
                event.message = display_status_message(world, &event.message);
            }
            history_loaded = true;
        }

        let popup_width = recent_events_width;

        if let Some(scene_response) = scene_response {
            if !scene_path.is_empty() {
                egui::Popup::from_response(&scene_response)
                    .id(scene_popup_id)
                    .align(egui::RectAlign::BOTTOM_START)
                    .open_memory(None)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(520.0);
                        ui.heading("Loaded scene source");
                        ui.separator();
                        ui.add(
                            egui::Label::new(egui::RichText::new(&scene_source_label).monospace())
                                .wrap(),
                        );
                    });
            }
        }

        ui.separator();

        render_net_chip(ui, world, theme, right_widths.net);

        // Right-aligned perf segment. Hidden when the HUD is off so
        // we don't show stale zeroes; toggled via `TogglePerfHud` or
        // the Settings menu.
        if perf_enabled {
            let perf_width = status_bar_perf_width(ui.available_width(), right_widths.perf);
            if perf_width > 0.0 {
                ui.allocate_ui_with_layout(
                    egui::vec2(perf_width, 18.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        let item_spacing = ui.spacing().item_spacing.x;
                        let full_width = perf_text_width(ui, &perf_text);
                        let available_text_width = (ui.available_width() - item_spacing).max(1.0);
                        let segments = if full_width <= available_text_width {
                            &perf_segments
                        } else {
                            &compact_perf_segments
                        };
                        let required_width = perf_text_width(ui, &segments.joined());
                        let sparkline_width =
                            perf_hud_sparkline_width(perf_width, required_width, item_spacing);
                        let label_width =
                            (ui.available_width() - sparkline_width - item_spacing).max(1.0);
                        let mut font =
                            lunco_theme::TypographyRole::DenseCode.font_id(ui.style().as_ref());
                        if required_width > label_width {
                            font.size *= (label_width / required_width * 0.95).min(1.0);
                        }
                        ui.add_sized(
                            [label_width, 18.0],
                            egui::Label::new(segments.layout(font, theme)),
                        )
                        .on_hover_text(&perf_tooltip);
                        render_values_sparkline(
                            ui,
                            &frame_time_samples,
                            "engine.frame_time",
                            theme,
                            TelemetrySparklineOptions {
                                width: sparkline_width,
                                height: 18.0,
                                reference_y: Some(16.67),
                                reference_color: None,
                                line_color: None,
                            },
                        );
                    },
                );
            }
        }

        egui::Popup::from_response(&response)
            .id(popup_id)
            .width(popup_width)
            .align(egui::RectAlign::TOP_START)
            .gap(5.0)
            .layout(egui::Layout::top_down_justified(egui::Align::LEFT))
            .open_memory(None)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .frame(
                egui::Frame::new()
                    .fill(theme.tokens.overlay_backdrop)
                    .stroke(egui::Stroke::new(1.0, theme.tokens.overlay_border))
                    .corner_radius(theme.rounding.window)
                    .inner_margin(egui::Margin::same(
                        theme.spacing.window_padding.round() as i8
                    )),
            )
            .show(|ui| {
                ui.set_min_width(popup_width);
                ui.set_max_width(popup_width);
                ui.set_max_height(360.0);
                // The open history covers the notice's place, so it carries
                // the notice for as long as the main view is covered.
                if let Some(progress) = primary_progress
                    .as_ref()
                    .filter(|_| scene_loading_elapsed.is_some())
                {
                    render_status_progress_summary(
                        ui,
                        progress,
                        primary_progress_message
                            .as_deref()
                            .unwrap_or(&progress.message),
                        theme,
                        scene_transition_is_clearing,
                        scene_loading_elapsed,
                    );
                    ui.separator();
                }
                let history_text = status_history_copy_text(&history);
                ui.horizontal(|ui| {
                    ui.heading("Recent events");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!history.is_empty(), egui::Button::new("Copy all"))
                            .on_hover_text(
                                "Copy all retained events, including complete diagnostics",
                            )
                            .on_disabled_hover_text("No events yet")
                            .clicked()
                        {
                            ui.ctx().copy_text(history_text.clone());
                        }
                        ui.label(format!("{} events", history.len()));
                    });
                });
                ui.separator();
                let history_scroll = egui::ScrollArea::vertical()
                    .id_salt("recent_status_history")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if history.is_empty() {
                            ui.label(egui::RichText::new("(no events yet)").weak());
                            return None;
                        }
                        Some(render_status_history_log(
                            ui,
                            &history_text,
                            &history,
                            theme,
                        ))
                    });
                if let Some(log_response) = history_scroll.inner.as_ref() {
                    autoscroll_status_history_selection(
                        ui.ctx(),
                        log_response.id,
                        history_scroll.id,
                        history_scroll.state,
                        history_scroll.inner_rect,
                        history_scroll.content_size,
                    );
                }
            });
        if let Some(progress) = primary_progress.as_ref()
            && !history_surface_open
        {
            let card_width = status_progress_card_width(ui.ctx().content_rect().width());
            egui::Area::new(popup_id.with("progress_notice"))
                .order(lunco_theme::UI_ORDER)
                .pivot(egui::Align2::LEFT_BOTTOM)
                .fixed_pos(response.rect.left_top() - egui::vec2(0.0, 5.0))
                .interactable(true)
                .show(ui.ctx(), |ui| {
                    egui::Frame::new()
                        .fill(theme.tokens.overlay_backdrop)
                        .stroke(egui::Stroke::new(1.0, theme.tokens.overlay_border))
                        .corner_radius(theme.rounding.window)
                        .inner_margin(egui::Margin::same(
                            theme.spacing.window_padding.round() as i8
                        ))
                        .show(ui, |ui| {
                            ui.set_min_width(card_width);
                            ui.set_max_width(card_width);
                            expand_status_history = render_status_progress_notice(
                                ui,
                                progress,
                                primary_progress_message
                                    .as_deref()
                                    .unwrap_or(&progress.message),
                                theme,
                                scene_transition_is_clearing,
                                scene_loading_elapsed,
                            );
                        });
                });
        }
    });
    if expand_status_history {
        egui::Popup::open_id(ui.ctx(), popup_id);
    }
    if let Some(action) = status_action {
        trigger_or_defer(world, action);
    }
}

/// The loading state of a covered main view, shown while no subsystem reports
/// more specific progress. `None` once the view is exposed.
fn viewport_loading_event(
    viewport: &lunco_viewport_core::SceneViewport,
) -> Option<lunco_status_core::status_bus::StatusEvent> {
    use lunco_status_core::status_bus::{BusyScope, SCENE_SOURCE, StatusEvent, StatusLevel};
    Some(StatusEvent {
        scope: BusyScope::Global,
        source: SCENE_SOURCE,
        level: StatusLevel::Progress,
        message: if viewport.rendering_behind_cover {
            "drawing the first frame"
        } else {
            "preparing the scene"
        }
        .to_owned(),
        progress: Some((0, 0)),
        at: viewport.loading_since?,
        busy_id: None,
        cancel: None,
    })
}

/// Render the compact active-progress notice above the status strip.
fn render_status_progress_notice(
    ui: &mut egui::Ui,
    event: &lunco_status_core::status_bus::StatusEvent,
    display_message: &str,
    theme: &lunco_theme::Theme,
    scene_transition_is_clearing: bool,
    scene_loading_elapsed: Option<std::time::Duration>,
) -> bool {
    ui.spacing_mut().item_spacing.y = theme.spacing.item_spacing;
    render_status_progress_summary(
        ui,
        event,
        display_message,
        theme,
        scene_transition_is_clearing,
        scene_loading_elapsed,
    );
    ui.link("Recent status details").clicked()
}

/// Source, message and elapsed time of one active progress entry.
fn render_status_progress_summary(
    ui: &mut egui::Ui,
    event: &lunco_status_core::status_bus::StatusEvent,
    display_message: &str,
    theme: &lunco_theme::Theme,
    scene_transition_is_clearing: bool,
    scene_loading_elapsed: Option<std::time::Duration>,
) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new(status_progress_source_label(
                    event.source,
                    scene_transition_is_clearing,
                ))
                .strong(),
            );
            ui.add(egui::Label::new(display_message).wrap())
                .on_hover_text(display_message);
            let (elapsed_label, elapsed) = match scene_loading_elapsed {
                Some(elapsed) => ("Scene elapsed", elapsed),
                None => ("Elapsed", event.at.elapsed()),
            };
            let seconds = elapsed.as_secs();
            ui.label(
                egui::RichText::new(format!(
                    "{elapsed_label}: {:02}:{:02}",
                    seconds / 60,
                    seconds % 60
                ))
                .color(theme.tokens.text_subdued),
            );
        });
    });
}

fn display_status_message(world: &World, message: &str) -> String {
    lunco_assets_core::asset_path::display_source_text(
        message,
        world.get_resource::<lunco_assets_core::TwinRoots>(),
    )
}

fn status_progress_source_label(
    source: &'static str,
    scene_transition_is_clearing: bool,
) -> &'static str {
    if source == lunco_status_core::status_bus::SCENE_SOURCE {
        if scene_transition_is_clearing {
            "Scene unloading…"
        } else {
            "Scene loading…"
        }
    } else {
        source
    }
}

const STATUS_BAR_PROGRESS_WIDTH: f32 = 120.0;

fn status_bar_message_width(available_width: f32, has_progress: bool, item_spacing: f32) -> f32 {
    let progress_reserve = if has_progress {
        STATUS_BAR_PROGRESS_WIDTH + item_spacing
    } else {
        0.0
    };
    (available_width - progress_reserve).max(1.0)
}

fn status_notification_layout_job(
    style: &egui::Style,
    level: lunco_status_core::status_bus::StatusLevel,
    source: &str,
    message: &str,
    level_color: egui::Color32,
) -> egui::text::LayoutJob {
    let font_id = lunco_theme::TypographyRole::Caption.font_id(style);
    let normal = egui::TextFormat {
        font_id: font_id.clone(),
        color: style.visuals.text_color(),
        ..Default::default()
    };
    let source_format = egui::TextFormat {
        font_id: font_id.clone(),
        color: style.visuals.strong_text_color(),
        ..Default::default()
    };
    let level_format = egui::TextFormat {
        font_id,
        color: level_color,
        ..Default::default()
    };
    let mut job = egui::text::LayoutJob::default();
    job.append(status_level_label(level), 0.0, level_format);
    if !source.is_empty() {
        job.append(" ", 0.0, normal.clone());
        job.append(source, 0.0, source_format);
    }
    if !message.is_empty() {
        job.append(
            if source.is_empty() { " " } else { ": " },
            0.0,
            normal.clone(),
        );
        job.append(message, 0.0, normal);
    }
    job
}

fn status_level_label(level: lunco_status_core::status_bus::StatusLevel) -> &'static str {
    match level {
        lunco_status_core::status_bus::StatusLevel::Info => "INFO",
        lunco_status_core::status_bus::StatusLevel::Warn => "WARN",
        lunco_status_core::status_bus::StatusLevel::Error => "ERROR",
        lunco_status_core::status_bus::StatusLevel::Attention => "ACTION",
        lunco_status_core::status_bus::StatusLevel::Progress => "PROGRESS",
    }
}

fn status_level_color(
    level: lunco_status_core::status_bus::StatusLevel,
    theme: &lunco_theme::Theme,
) -> egui::Color32 {
    match level {
        lunco_status_core::status_bus::StatusLevel::Error
        | lunco_status_core::status_bus::StatusLevel::Attention => theme.tokens.error,
        lunco_status_core::status_bus::StatusLevel::Warn => theme.tokens.warning,
        lunco_status_core::status_bus::StatusLevel::Info
        | lunco_status_core::status_bus::StatusLevel::Progress => theme.tokens.success,
    }
}

fn status_message_summary(message: &str) -> &str {
    message
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(message)
}

const STATUS_POPUP_VIEWPORT_MARGIN: f32 = 24.0;
const STATUS_POPUP_VIEWPORT_RATIO: f32 = 0.5;
const STATUS_POPUP_MIN_WIDTH: f32 = 420.0;
const STATUS_POPUP_MAX_WIDTH: f32 = 960.0;
const SETTINGS_SUBMENU_MAX_WIDTH: f32 = 640.0;

/// Bound a menu's requested width to the usable egui content viewport.
///
/// Menu callbacks use the result with `Ui::set_width`, which keeps the popup
/// from growing back to an intrinsic long-label width after the callback has
/// established its content policy.
pub fn menu_popup_max_width(content_width: f32, requested_max_width: f32) -> f32 {
    let available = (content_width - STATUS_POPUP_VIEWPORT_MARGIN).max(1.0);
    available.min(requested_max_width.max(1.0))
}

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
enum StatusEventKey {
    Discrete(u64),
}

/// Owned status event fields needed after releasing the
/// [`StatusBus`](lunco_status_core::status_bus::StatusBus) borrow.
struct StatusBarEventSnapshot {
    source: &'static str,
    message: String,
    level: lunco_status_core::status_bus::StatusLevel,
    progress_pct: Option<f64>,
}

/// The status strip's left segment while its shared history popup is open.
enum StatusBarNotificationSnapshot {
    Hidden,
    Ready,
    Event(StatusBarEventSnapshot),
}

/// Select the strip content, suppressing its event summary while history is open.
fn status_bar_notification_snapshot(
    bus: &lunco_status_core::status_bus::StatusBus,
    history_surface_open: bool,
    scene_loading: bool,
    runtime_faulted: bool,
    viewport_loading: Option<&lunco_status_core::status_bus::StatusEvent>,
) -> StatusBarNotificationSnapshot {
    if history_surface_open {
        return StatusBarNotificationSnapshot::Hidden;
    }

    let latest = bus.display_latest_with_progress_filter(|event| {
        status_progress_visible_for_scene_lifecycle(event, scene_loading, runtime_faulted)
    });
    // A covered view is still loading: a routine past event or "ready" must
    // not stand in for it. Warnings and errors keep the strip.
    let loading = viewport_loading.filter(|_| {
        !runtime_faulted
            && latest
                .is_none_or(|event| event.level == lunco_status_core::status_bus::StatusLevel::Info)
    });
    loading
        .or(latest)
        .map(|event| {
            StatusBarNotificationSnapshot::Event(StatusBarEventSnapshot {
                source: event.source,
                message: event.message.clone(),
                level: event.level,
                progress_pct: event.progress_pct(),
            })
        })
        .unwrap_or(StatusBarNotificationSnapshot::Ready)
}

/// Scene streaming is useful as a load indicator only while the scene loads:
/// its transition is pending or the main view is still covered. Keep its live
/// status in StatusBus for visual readiness consumers without presenting
/// camera-driven terrain streaming as a new scene load afterwards.
///
/// A runtime fault ends the scene: holds that were waiting on it never
/// complete, so their progress must not keep presenting the scene as loading.
/// The fault's own error event becomes the status instead.
fn status_progress_visible_for_scene_lifecycle(
    event: &lunco_status_core::status_bus::StatusEvent,
    scene_loading: bool,
    runtime_faulted: bool,
) -> bool {
    !runtime_faulted
        && (scene_loading
            || ![
                lunco_status_core::status_bus::TERRAIN_SOURCE,
                lunco_status_core::status_bus::TERRAIN_DERIVED_SOURCE,
                lunco_status_core::status_bus::SCENE_VISUAL_SOURCE,
                lunco_status_core::status_bus::DOME_SOURCE,
            ]
            .contains(&event.source))
}

fn discrete_status_event_key(
    history_total: u64,
    history_len: usize,
    offset: usize,
) -> StatusEventKey {
    StatusEventKey::Discrete(
        history_total
            .saturating_sub(history_len as u64)
            .saturating_add(offset as u64),
    )
}

fn status_history_snapshot(
    bus: &lunco_status_core::status_bus::StatusBus,
) -> Vec<(StatusEventKey, lunco_status_core::status_bus::StatusEvent)> {
    let history = bus.history();
    let history_len = history.len();
    let history_total = bus.history_total();
    history
        .enumerate()
        .map(|(offset, event)| {
            (
                discrete_status_event_key(history_total, history_len, offset),
                event.clone(),
            )
        })
        .collect()
}

/// Build the plain-text history shared by the selectable log and Copy all.
fn status_history_copy_text(
    history: &[(StatusEventKey, lunco_status_core::status_bus::StatusEvent)],
) -> String {
    let mut text = String::new();
    for (_, event) in history.iter().rev() {
        text.push('[');
        text.push_str(status_level_label(event.level));
        text.push_str("] ");
        text.push_str(event.source);
        text.push('\n');
        text.push_str(&event.message);
        if !event.message.ends_with('\n') {
            text.push('\n');
        }
        text.push('\n');
    }
    text
}

/// Lay out the full retained log with semantic colors on each event level.
fn status_history_layout_job(
    history: &[(StatusEventKey, lunco_status_core::status_bus::StatusEvent)],
    style: &egui::Style,
    theme: &lunco_theme::Theme,
) -> egui::text::LayoutJob {
    let font_id = lunco_theme::TypographyRole::Body.font_id(style);
    let normal = egui::TextFormat {
        font_id: font_id.clone(),
        color: style.visuals.text_color(),
        ..Default::default()
    };
    let mut job = egui::text::LayoutJob::default();
    for (_, event) in history.iter().rev() {
        job.append("[", 0.0, normal.clone());
        job.append(
            status_level_label(event.level),
            0.0,
            egui::TextFormat {
                font_id: font_id.clone(),
                color: status_level_color(event.level, theme),
                ..Default::default()
            },
        );
        job.append("] ", 0.0, normal.clone());
        job.append(&event.source, 0.0, normal.clone());
        job.append("\n", 0.0, normal.clone());
        job.append(&event.message, 0.0, normal.clone());
        if !event.message.ends_with('\n') {
            job.append("\n", 0.0, normal.clone());
        }
        job.append("\n", 0.0, normal.clone());
    }
    job
}

/// Show the whole retained log in one read-only editor so selection can span entries.
fn render_status_history_log(
    ui: &mut egui::Ui,
    history_text: &str,
    history: &[(StatusEventKey, lunco_status_core::status_bus::StatusEvent)],
    theme: &lunco_theme::Theme,
) -> egui::Response {
    let mut text = history_text;
    let mut layouter = |ui: &egui::Ui, _buffer: &dyn egui::TextBuffer, wrap_width: f32| {
        let mut job = status_history_layout_job(history, ui.style(), theme);
        job.wrap.max_width = wrap_width;
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    };
    ui.add(
        lunco_workbench_widgets::text_editor::multiline(&mut text)
            .id_salt("recent_status_history_text")
            .desired_width(ui.available_width())
            .desired_rows(1)
            .font(lunco_theme::TypographyRole::Body.text_style())
            .layouter(&mut layouter)
            .frame(egui::Frame::NONE),
    )
    .on_hover_text(concat!(
        "Shift-click or drag to extend a selection. Drag near the top or bottom ",
        "edge to scroll through the retained events while selecting.",
    ))
}

const STATUS_HISTORY_DRAG_EDGE_ZONE: f32 = 24.0;
const STATUS_HISTORY_DRAG_MIN_SPEED: f32 = 90.0;
const STATUS_HISTORY_DRAG_MAX_SPEED: f32 = 810.0;
const STATUS_HISTORY_DRAG_MAX_FRAME_DT: f32 = 0.1;

fn status_history_drag_scroll_delta(pointer_y: f32, viewport: egui::Rect, stable_dt: f32) -> f32 {
    let edge_zone = (viewport.height() * 0.5).min(STATUS_HISTORY_DRAG_EDGE_ZONE);
    if edge_zone <= 0.0 {
        return 0.0;
    }

    let (direction, distance) = if pointer_y < viewport.top() + edge_zone {
        (-1.0, viewport.top() + edge_zone - pointer_y)
    } else if pointer_y > viewport.bottom() - edge_zone {
        (1.0, pointer_y - (viewport.bottom() - edge_zone))
    } else {
        return 0.0;
    };

    let edge_pressure = (distance / edge_zone).clamp(0.0, 1.0);
    let speed = STATUS_HISTORY_DRAG_MIN_SPEED
        + (STATUS_HISTORY_DRAG_MAX_SPEED - STATUS_HISTORY_DRAG_MIN_SPEED)
            * edge_pressure
            * edge_pressure;
    direction * speed * stable_dt.clamp(0.0, STATUS_HISTORY_DRAG_MAX_FRAME_DT)
}

fn autoscroll_status_history_selection(
    ctx: &egui::Context,
    log_widget_id: egui::Id,
    scroll_id: egui::Id,
    mut scroll_state: egui::scroll_area::State,
    viewport: egui::Rect,
    content_size: egui::Vec2,
) {
    if !ctx.is_being_dragged(log_widget_id) || !ctx.input(|input| input.pointer.primary_down()) {
        return;
    }
    let Some(pointer_pos) = ctx.input(|input| input.pointer.interact_pos()) else {
        return;
    };

    let delta = status_history_drag_scroll_delta(
        pointer_pos.y,
        viewport,
        ctx.input(|input| input.stable_dt),
    );
    let max_offset = (content_size.y - viewport.height()).max(0.0);
    let next_offset = (scroll_state.offset.y + delta).clamp(0.0, max_offset);
    if next_offset != scroll_state.offset.y {
        scroll_state.offset.y = next_offset;
        scroll_state.store(ctx, scroll_id);
        ctx.request_repaint();
    }
}

fn status_popup_width(content_width: f32) -> f32 {
    let available = (content_width - STATUS_POPUP_VIEWPORT_MARGIN).max(0.0);
    (available * STATUS_POPUP_VIEWPORT_RATIO)
        .clamp(STATUS_POPUP_MIN_WIDTH, STATUS_POPUP_MAX_WIDTH)
        .min(available)
}

const STATUS_PROGRESS_CARD_MAX_WIDTH: f32 = 380.0;

fn status_progress_card_width(content_width: f32) -> f32 {
    (content_width - STATUS_POPUP_VIEWPORT_MARGIN)
        .max(0.0)
        .min(STATUS_PROGRESS_CARD_MAX_WIDTH)
        .max(1.0)
}

fn settings_submenu_max_width(content_width: f32) -> f32 {
    menu_popup_max_width(content_width, SETTINGS_SUBMENU_MAX_WIDTH)
}

const STATUS_BAR_MIN_SCOPE_WIDTH: f32 = 48.0;
const STATUS_BAR_NOTIFICATION_MAX_WIDTH: f32 = 336.0;
const STATUS_BAR_NOTIFICATION_POPUP_RATIO: f32 = 0.36;
const STATUS_BAR_NOTIFICATION_MIN_WIDTH: f32 = 168.0;
const STATUS_BAR_SEPARATOR_RESERVE: f32 = 12.0;
const STATUS_BAR_BASE_OVERHEAD: f32 = 16.0;
const STATUS_BAR_SCENE_MAX_WIDTH: f32 = 180.0;
const STATUS_BAR_NET_MAX_WIDTH: f32 = 220.0;
const STATUS_BAR_PERF_EDGE_INSET: f32 = 8.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct StatusBarRightWidths {
    net: f32,
    perf: f32,
    overhead: f32,
}

impl StatusBarRightWidths {
    fn total(self) -> f32 {
        self.net + self.perf + self.overhead
    }
}

fn status_bar_segment_width(available_width: f32, requested_width: f32) -> f32 {
    available_width.max(0.0).min(requested_width.max(0.0))
}

fn status_bar_perf_width(available_width: f32, requested_width: f32) -> f32 {
    status_bar_segment_width(
        (available_width - STATUS_BAR_PERF_EDGE_INSET).max(0.0),
        requested_width,
    )
}

/// The status bar's performance readout. Graphics (the window's frame rate
/// and frame time) and simulation (the achieved physics step rate and the
/// cost of a step) are separate readouts: the simulation runs on its own
/// thread and clock, so neither number implies the other.
struct PerfReadout {
    fps: f32,
    frame_ms: f32,
    frame_p99_ms: Option<f32>,
    physics_hz: Option<f32>,
    physics_ms: Option<f32>,
    modelica_ms_per_physics_step: Option<f64>,
}

/// The two labelled readouts of [`PerfReadout`] as text.
#[derive(Debug, PartialEq)]
struct PerfSegments {
    graphics: String,
    simulation: Option<String>,
}

impl PerfReadout {
    /// Fixed-width numbers, so the readout does not jitter while it updates.
    fn full(&self) -> PerfSegments {
        let mut graphics = format!("FPS {:05.1} · {:05.1}ms", self.fps, self.frame_ms);
        if let Some(ms) = self.frame_p99_ms {
            graphics.push_str(&format!(" · p99 {ms:05.1}ms"));
        }
        let simulation = self.simulation_text(
            |hz| format!("Physics {hz:05.1}Hz"),
            |ms| format!("{ms:05.1}ms/step"),
            |ms| format!("Modelica {ms:.3}ms/step"),
        );
        PerfSegments {
            graphics,
            simulation,
        }
    }

    /// The same metrics at their natural width, for a narrow status bar.
    fn compact(&self) -> PerfSegments {
        let mut graphics = format!("FPS {:.1} · {:.1}ms", self.fps, self.frame_ms);
        if let Some(ms) = self.frame_p99_ms {
            graphics.push_str(&format!(" · p99 {ms:.1}ms"));
        }
        let simulation = self.simulation_text(
            |hz| format!("Physics {hz:.1}Hz"),
            |ms| format!("{ms:.1}ms"),
            |ms| format!("Modelica {ms:.3}ms"),
        );
        PerfSegments {
            graphics,
            simulation,
        }
    }

    fn simulation_text(
        &self,
        rate: impl Fn(f32) -> String,
        step: impl Fn(f32) -> String,
        modelica: impl Fn(f64) -> String,
    ) -> Option<String> {
        let parts: Vec<String> = [
            self.physics_hz.map(&rate),
            self.physics_ms.map(&step),
            self.modelica_ms_per_physics_step.map(&modelica),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

impl PerfSegments {
    fn joined(&self) -> String {
        match &self.simulation {
            Some(simulation) => format!("{} │ {simulation}", self.graphics),
            None => self.graphics.clone(),
        }
    }

    /// Graphics in the body text colour, simulation in the accent colour.
    fn layout(&self, font: egui::FontId, theme: &lunco_theme::Theme) -> egui::text::LayoutJob {
        let mut job = egui::text::LayoutJob::default();
        let format = |color| egui::TextFormat {
            font_id: font.clone(),
            color,
            ..Default::default()
        };
        job.append(&self.graphics, 0.0, format(theme.tokens.text));
        if let Some(simulation) = &self.simulation {
            job.append(" │ ", 0.0, format(theme.tokens.text_subdued));
            job.append(simulation, 0.0, format(theme.tokens.accent));
        }
        job
    }
}

/// Memory lines for the performance tooltip. An unmeasured value is named
/// unavailable rather than shown as zero.
fn perf_memory_text(process_gib: Option<f64>, gpu_gib: Option<f64>) -> String {
    let process =
        process_gib.map_or_else(|| "unavailable".to_owned(), |gib| format!("{gib:.2} GiB"));
    let gpu = gpu_gib.map_or_else(
        || "unavailable (the graphics backend reports no allocator data)".to_owned(),
        |gib| format!("{gib:.2} GiB reserved by the renderer"),
    );
    format!(
        "
RAM: {process}
GPU memory: {gpu}"
    )
}

fn perf_hud_sparkline_width(perf_width: f32, required_width: f32, item_spacing: f32) -> f32 {
    (perf_width - required_width - item_spacing)
        .max(0.0)
        .min(120.0)
}

fn perf_text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = lunco_theme::TypographyRole::DenseCode.font_id(ui.style().as_ref());
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, ui.visuals().text_color())
        .size()
        .x
}

/// Give the latest-event notification a compact, stable footprint while
/// preserving enough room for a readable single-line summary. The full event
/// remains available through the strip tooltip and history popup.
fn status_bar_notification_width(
    available_width: f32,
    right_reserve: f32,
    recent_events_width: f32,
) -> f32 {
    let available = (available_width - right_reserve).max(1.0);
    let proportional = (recent_events_width * STATUS_BAR_NOTIFICATION_POPUP_RATIO)
        .max(STATUS_BAR_NOTIFICATION_MIN_WIDTH);
    available.min(proportional.min(STATUS_BAR_NOTIFICATION_MAX_WIDTH))
}

fn loaded_scene_display_name(world: &World, scene_name: &str, scene_path: &str) -> String {
    let authored_name = world
        .get_resource::<lunco_core::SceneMountState>()
        .and_then(|mount| mount.active_root())
        .and_then(|root| world.get::<lunco_core::markers::Callsign>(root))
        .map(|callsign| callsign.0.trim())
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    authored_name
        .or_else(|| {
            (!scene_name.is_empty() && scene_name != "Scene").then(|| scene_name.to_owned())
        })
        .or_else(|| {
            std::path::Path::new(scene_path)
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

/// Keep every right-hand status control inside the width reserved from the
/// left status scope. On compact windows the controls shrink together and
/// truncate their low-priority text instead of colliding with one another.
fn status_bar_right_widths(
    available_width: f32,
    desired_perf_width: f32,
    required_perf_width: f32,
    net_active: bool,
) -> StatusBarRightWidths {
    let separator_count = 2.0 + if net_active { 1.0 } else { 0.0 };
    let overhead = STATUS_BAR_BASE_OVERHEAD + separator_count * STATUS_BAR_SEPARATOR_RESERVE;
    let net = if net_active {
        STATUS_BAR_NET_MAX_WIDTH
    } else {
        0.0
    };
    let perf = desired_perf_width;
    let max_controls = net + perf;
    let budget = (available_width - STATUS_BAR_MIN_SCOPE_WIDTH - overhead).max(0.0);
    let perf_proportional = if max_controls > 0.0 {
        (budget * perf / max_controls).min(perf)
    } else {
        0.0
    };
    let perf = if perf > 0.0 {
        budget
            .min(perf)
            .max(perf_proportional.max(required_perf_width.min(budget)))
    } else {
        0.0
    };
    let other_controls = net;
    let other_scale = if other_controls > 0.0 {
        ((budget - perf).max(0.0) / other_controls).min(1.0)
    } else {
        0.0
    };

    StatusBarRightWidths {
        net: net * other_scale,
        perf,
        overhead,
    }
}

/// How the network state reads at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NetTone {
    /// Not in a session, by choice.
    Idle,
    /// Hosting, or connected to a host.
    Live,
    /// Waiting for the host's answer.
    Waiting,
    /// The session could not start, or it ended.
    Failed,
}

fn net_tone_color(tone: NetTone, tokens: &lunco_theme::DesignTokens) -> egui::Color32 {
    match tone {
        NetTone::Idle => tokens.text_subdued,
        NetTone::Live => tokens.success,
        NetTone::Waiting => tokens.warning,
        NetTone::Failed => tokens.error,
    }
}

/// The network state in words, for the status bar and the Network menu.
/// `None` when this build has no networking.
fn net_state(status: &lunco_core_session::NetStatus) -> Option<(NetTone, String)> {
    use lunco_core_session::NetworkRole;
    if !status.available() {
        return None;
    }
    let failed = !status.last_error.is_empty();
    Some(match status.role {
        NetworkRole::Host => {
            let s = if status.peers == 1 { "" } else { "s" };
            (
                if failed {
                    NetTone::Failed
                } else {
                    NetTone::Live
                },
                format!("Hosting {} · {} peer{s}", status.endpoint, status.peers),
            )
        }
        NetworkRole::Client if status.connected => match status.host_rate_share {
            // The whole session runs at the pace the server reaches.
            Some(share) => (
                NetTone::Waiting,
                format!(
                    "Connected to {} · server at {:.0}% speed",
                    status.endpoint,
                    share * 100.0
                ),
            ),
            None => (NetTone::Live, format!("Connected to {}", status.endpoint)),
        },
        NetworkRole::Client if failed => (
            NetTone::Failed,
            format!("Not connected to {}", status.endpoint),
        ),
        NetworkRole::Client => (
            NetTone::Waiting,
            format!("Connecting to {}…", status.endpoint),
        ),
        NetworkRole::Standalone if failed => (NetTone::Failed, "Not connected".to_owned()),
        NetworkRole::Standalone => (NetTone::Idle, "Not connected".to_owned()),
    })
}

/// The name of the user this window follows, if any.
fn followed_user_name(world: &World) -> Option<String> {
    let user = world
        .get_resource::<lunco_core_session::FollowedUser>()?
        .session?;
    Some(user_name(world, user))
}

fn user_name(world: &World, session: u64) -> String {
    world
        .get_resource::<lunco_core_session::SessionProfiles>()
        .and_then(|profiles| profiles.profiles.get(&session))
        .filter(|name| !name.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| format!("User {session}"))
}

/// Everyone else in the session, each with a button that shows this window
/// what that user sees.
fn render_session_users(ui: &mut egui::Ui, world: &mut World) {
    use lunco_core_session::{LocalSession, SessionProfiles, commands::FollowUserView};
    let local = world.get_resource::<LocalSession>().map(|local| local.0.0);
    let mut users: Vec<u64> = world
        .get_resource::<SessionProfiles>()
        .map(|profiles| profiles.profiles.keys().copied().collect())
        .unwrap_or_default();
    users.retain(|user| Some(*user) != local);
    if users.is_empty() {
        return;
    }
    users.sort_unstable();
    let followed = world
        .get_resource::<lunco_core_session::FollowedUser>()
        .and_then(|followed| followed.session);
    for user in users {
        let name = user_name(world, user);
        ui.horizontal(|ui| {
            let session = if followed == Some(user) {
                ui.strong(&name);
                ui.button("Stop following")
                    .on_hover_text("Moving the camera also stops it")
                    .clicked()
                    .then_some(None)
            } else {
                ui.label(&name);
                ui.button("Follow")
                    .on_hover_text(format!("See what {name} sees, until you move"))
                    .clicked()
                    .then_some(Some(user))
            };
            if let Some(session) = session {
                trigger_or_defer(world, FollowUserView { session });
                ui.close();
            }
        });
    }
    ui.separator();
}

/// Render the networking chip in the status bar: a coloured dot and the state
/// in words, or the followed user, with the rest on hover. A build without
/// networking has none.
fn render_net_chip(ui: &mut egui::Ui, world: &World, theme: &lunco_theme::Theme, width: f32) {
    let Some(status) = world.get_resource::<lunco_core_session::NetStatus>() else {
        return;
    };
    let Some((tone, label)) = net_state(status) else {
        return;
    };
    let dot = net_tone_color(tone, &theme.tokens);
    let hover = if status.last_error.is_empty() {
        format!("{label}\nFile ▸ Network connects, disconnects and follows users")
    } else {
        format!("{label}\n{}", status.last_error)
    };
    let label = followed_user_name(world).map_or(label, |name| format!("Following {name}"));
    ui.allocate_ui_with_layout(
        egui::vec2(width, 18.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 4.0, dot);
            let label_width = (ui.available_width() - ui.spacing().item_spacing.x).max(1.0);
            ui.add_sized(
                [label_width, 18.0],
                egui::Label::new(egui::RichText::new(label).small()).truncate(),
            )
            .on_hover_text(hover);
        },
    );
    ui.separator();
}

/// Interface scales offered in Settings ▸ Appearance, as multipliers on the
/// operating-system scale factor.
const INTERFACE_SCALE_PRESETS: [f32; 7] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

pub(crate) fn register_workbench_appearance_settings_menu(world: &mut World) {
    use bevy_egui::egui;
    let Some(mut menus) = world.get_resource_mut::<WorkbenchMenuRegistry>() else {
        return;
    };
    menus.register_settings_submenu("Appearance", |ui, ctx| {
        let Some(mut settings) = ctx
            .resource::<WorkbenchAppearanceSettings>()
            .copied()
        else {
            return;
        };
        let original = settings;
        ui.checkbox(
            &mut settings.translucent_tab_content,
            "Translucent tab content",
        )
        .on_hover_text(
            "Keep the 3D scene visible behind every tab body and its standard panel surface. "
                .to_string(),
        );
        ui.label(
            egui::RichText::new(
                "On uses a themed translucent surface; off uses the same opaque background in every tab.",
            )
            .weak()
            .text_style(lunco_theme::TypographyRole::Body.text_style()),
        );
        ui.separator();
        ui.label("Interface scale");
        ui.horizontal_wrapped(|ui| {
            for preset in INTERFACE_SCALE_PRESETS {
                ui.selectable_value(
                    &mut settings.interface_scale,
                    preset,
                    format!("{:.0}%", preset * 100.0),
                );
            }
        });
        let system = ui.ctx().native_pixels_per_point().unwrap_or(1.0);
        ui.label(
            egui::RichText::new(format!(
                "Multiplies the system scale ({:.0}%), giving {:.0}% for menus, panels and scene HUDs alike. Ctrl + and Ctrl − change it too.",
                system * 100.0,
                system * settings.interface_scale * 100.0,
            ))
            .weak()
            .text_style(lunco_theme::TypographyRole::Body.text_style()),
        );
        ui.separator();
        #[cfg(debug_assertions)]
        ui.checkbox(&mut settings.egui_debug_overlays, "Egui debug overlays")
            .on_hover_text("Show developer diagnostics for widget alignment and changing widget IDs.");
        if settings != original {
            ctx.set_resource(settings);
        }
        if let Some(mut diagrams) = ctx.resource::<lunco_theme::DiagramPresentationSettings>().cloned() {
            let controls_changed = ui.checkbox(&mut diagrams.show_controls, "Diagram editing and navigation controls")
                .on_hover_text("Hide toolbars, connection-view controls and zoom buttons for a presentation; model contents and live values stay visible.").changed();
            let colors_changed = ui.checkbox(&mut diagrams.use_authored_colors, "Preserve authored diagram colors")
                .on_hover_text("Use the model's own icon and connection colors, including authored dark backgrounds.").changed();
            let hover_changed = ui.checkbox(&mut diagrams.show_hover_values, "Diagram hover values").changed();
            let semantic_changed = ui.checkbox(&mut diagrams.semantic_zoom, "Modelica semantic zoom")
                .on_hover_text("Scroll into components to reveal their nested diagrams and source equations. Double-click still opens a component for editing.").changed();
            if controls_changed || colors_changed || hover_changed || semantic_changed {
                ctx.trigger(crate::theme_command::ConfigureDiagramPresentation {
                    show_controls: Some(diagrams.show_controls),
                    semantic_zoom: Some(diagrams.semantic_zoom),
                    use_authored_colors: Some(diagrams.use_authored_colors),
                    show_hover_values: Some(diagrams.show_hover_values),
                });
            }
        }
    });
}

pub(crate) fn register_graphics_settings_menu(world: &mut World) {
    use bevy_egui::egui;
    let Some(mut menus) = world.get_resource_mut::<WorkbenchMenuRegistry>() else {
        return;
    };
    menus.register_settings_submenu("Graphics", |ui, ctx| {
        if let Some(current) = ctx.resource::<lunco_render::RendererSettings>() {
            let mut settings = *current;
            let changed = settings_choice_menu(
                ui,
                format!("Renderer: {}", settings.backend.label()),
                &mut settings.backend,
                [lunco_render::RenderingBackend::Raster, lunco_render::RenderingBackend::PathTracer]
                    .into_iter().map(|backend| (backend, backend.label().to_owned())),
            );
            let samples_changed = ui.add(bevy_egui::egui::DragValue::new(&mut settings.samples_per_pixel).range(1..=u32::MAX).prefix("Samples per video frame: ")).changed();
            if changed || samples_changed { ctx.set_resource(settings); }
            if let Some(project) = ctx.resource::<lunco_render::TwinRendererOverride>()
                && (project.backend.is_some() || project.samples_per_pixel.is_some()) {
                ui.label("The active Twin overrides renderer preferences.");
            }
            if let Some(status) = ctx.resource::<lunco_render::RendererStatus>()
                && let Some(error) = &status.error { ui.colored_label(bevy_egui::egui::Color32::YELLOW, error); }
            ui.separator();
        }
        ui.label(
            egui::RichText::new("Rendering")
                .text_style(lunco_theme::TypographyRole::Label.text_style())
                .weak(),
        );
        if let Some(current) = ctx.resource::<lunco_render::RenderingQualitySettings>().copied() {
            let Some(profiles) = ctx.resource::<lunco_render::RenderingQualityProfiles>() else {
                ui.label("Rendering profiles are unavailable until the authored policy loads.");
                return;
            };
            if !profiles.is_available() {
                ui.label(format!(
                    "Rendering profiles are unavailable: {}",
                    profiles.error().unwrap_or("the profile catalog is incomplete")
                ));
                return;
            }
            let Some(default_quality) = profiles.default_quality() else {
                ui.label("Rendering profiles are unavailable: the authored default is missing.");
                return;
            };
            let mut settings = current;
            let current_preset = settings.preset(&profiles);
            let mut selected_preset = current_preset.unwrap_or(default_quality);
            let preset_label = current_preset.map_or("Custom", |preset| preset.label());
            let preset_changed = settings_choice_menu(
                ui,
                format!("Rendering quality: {preset_label}"),
                &mut selected_preset,
                lunco_render::RenderingQuality::all()
                    .into_iter()
                    .map(|quality| (quality, quality.label().to_owned())),
            );
            if preset_changed {
                if let Some(profile) = profiles.get(selected_preset) {
                    settings.apply_profile(profile);
                }
            }
            let shadow_map_sizes = ctx
                .resource::<lunco_render_recovery::RenderCapabilities>()
                .and_then(|capabilities| capabilities.supported_shadow_map_sizes());
            ui.label(
                egui::RichText::new(
                    "High is the highest shipped visual budget; USD-authored sky and lunar surface shaders remain authoritative.",
                )
                .weak()
                .text_style(lunco_theme::TypographyRole::Body.text_style()),
            );
            ui.label(
                egui::RichText::new(
                    "Presets only suggest values. The fields below are authoritative and are never silently downgraded to another preset.",
                )
                .weak()
                .text_style(lunco_theme::TypographyRole::Body.text_style()),
            );
            ui.collapsing("Shadow edge filtering", |ui| {
                settings_choice_menu(
                    ui,
                    format!(
                        "Shadow filter: {}",
                        settings.shadow_filtering_quality.label()
                    ),
                    &mut settings.shadow_filtering_quality,
                    lunco_render::ShadowFilteringQuality::all()
                        .into_iter()
                        .map(|quality| (quality, quality.label().to_owned())),
                );
                ui.label(
                    egui::RichText::new(
                        "Gaussian smooths shadow-map edges with a wider filter; Hardware 2×2 is faster and sharper.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
            });
            ui.collapsing("Shadow allocation", |ui| {
                if let Some(sizes) = shadow_map_sizes.as_deref() {
                    settings_choice_menu(
                        ui,
                        format!(
                            "Directional map: {} px",
                            settings.directional_shadow_map_size
                        ),
                        &mut settings.directional_shadow_map_size,
                        sizes
                            .iter()
                            .copied()
                            .map(|size| (size, format!("{size} px"))),
                    );
                    settings_choice_menu(
                        ui,
                        format!("Point map: {} px", settings.point_shadow_map_size),
                        &mut settings.point_shadow_map_size,
                        sizes
                            .iter()
                            .copied()
                            .map(|size| (size, format!("{size} px"))),
                    );
                } else {
                    ui.label(
                        egui::RichText::new(
                            "Shadow-map sizes are unavailable until the render device reports its limits.",
                        )
                        .weak()
                        .text_style(lunco_theme::TypographyRole::Body.text_style()),
                    );
                }
                ui.add(
                    egui::DragValue::new(&mut settings.directional_cascades)
                        .speed(1.0)
                        .range(1..=bevy::pbr::MAX_CASCADES_PER_LIGHT)
                        .prefix("Directional cascades: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.max_directional_shadow_casters)
                        .speed(1.0)
                        .range(0..=bevy::pbr::MAX_DIRECTIONAL_LIGHTS)
                        .prefix("Directional shadow casters: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.max_point_shadow_casters)
                        .speed(1.0)
                        .prefix("Point shadow casters: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.max_spot_shadow_casters)
                        .speed(1.0)
                        .prefix("Spot shadow casters: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.shadow_depth_bias)
                        .speed(0.005)
                        .prefix("Shadow depth bias: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.shadow_normal_bias)
                        .speed(0.1)
                        .prefix("Shadow normal bias: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.shadow_budget_bytes)
                        .speed(1024.0 * 1024.0)
                        .range(1..=u64::MAX)
                        .prefix("Logical shadow byte ceiling: ")
                        .suffix(" bytes"),
                );
                ui.label(
                    egui::RichText::new(
                        "This explicit Depth32 shadow-storage ceiling must cover the configured caster limits. It never changes map sizes, cascades, or caster limits automatically; adapter limits are reported separately.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.shadow_minimum_distance)
                        .speed(0.1)
                        .prefix("Shadow minimum distance: ")
                        .suffix(" m"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.shadow_first_cascade_far_bound)
                        .speed(1.0)
                        .prefix("First cascade far bound: ")
                        .suffix(" m"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.shadow_maximum_distance)
                        .speed(10.0)
                        .prefix("Maximum shadow distance: ")
                        .suffix(" m"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.shadow_cascade_overlap)
                        .speed(0.01)
                        .prefix("Cascade overlap: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.local_light_default_range)
                        .speed(1.0)
                        .prefix("Local-light default range: ")
                        .suffix(" m"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.local_shadow_map_near_z)
                        .speed(0.01)
                        .prefix("Local shadow near Z: ")
                        .suffix(" m"),
                );
            });
            ui.collapsing("Horizon terrain shadows", |ui| {
                ui.checkbox(
                    &mut settings.horizon_shadow_cache_enabled,
                    "Draw terrain shadows into a shared image",
                );
                ui.add(
                    egui::DragValue::new(&mut settings.horizon_shadow_cache_sun_threshold_deg)
                        .speed(0.01)
                        .range(0.001..=179.0)
                        .prefix("Redraw when the Sun has turned by: ")
                        .suffix("°"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.horizon_march_steps)
                        .speed(1.0)
                        .range(1..=4096)
                        .prefix("Live march steps: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.horizon_cache_samples_per_axis)
                        .speed(1.0)
                        .range(1..=8)
                        .prefix("Cache samples per axis: "),
                );
                ui.label(
                    egui::RichText::new(
                        "These are explicit terrain-shadow quality controls. Image use and sampling are never changed automatically by the platform or memory budget.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
            });
            ui.collapsing("Preview lighting and dome resolution", |ui| {
                ui.label(
                    egui::RichText::new(
                        "Preview illumination applies to editor helper lights. USD light intensity and exposure come from the composed scene.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.editor_preview_illuminance)
                        .speed(1_000.0)
                        .prefix("Editor preview illumination: ")
                        .suffix(" lx"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.dome_cubemap_face_size)
                        .speed(128.0)
                        .range(1..=4096)
                        .prefix("Dome cubemap face size: ")
                        .suffix(" px (power of two)"),
                );
            });
            ui.collapsing("Parametric surfaces", |ui| {
                ui.label(
                    egui::RichText::new(
                        "NURBS tessellation controls mesh detail only; USD control nets, orders, and authored trim data remain authoritative.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.nurbs_surface_samples_per_control_span)
                        .speed(1.0)
                        .range(1..=64)
                        .prefix("Samples per control span: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.nurbs_surface_minimum_subdivisions)
                        .speed(1.0)
                        .range(1..=4096)
                        .prefix("Surface minimum subdivisions: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.nurbs_surface_maximum_subdivisions)
                        .speed(1.0)
                        .range(1..=4096)
                        .prefix("Surface maximum subdivisions: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.nurbs_trim_curve_samples)
                        .speed(1.0)
                        .range(1..=4096)
                        .prefix("Trim-curve samples: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.nurbs_trim_minimum_subdivisions)
                        .speed(1.0)
                        .range(1..=4096)
                        .prefix("Trim minimum subdivisions: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.nurbs_trim_maximum_subdivisions)
                        .speed(1.0)
                        .range(1..=4096)
                        .prefix("Trim maximum subdivisions: "),
                );
            });
            ui.collapsing("Primitive meshes", |ui| {
                ui.label(
                    egui::RichText::new(
                        "These settings control viewer tessellation for USD spheres, cylinders, cones, and capsules; USD dimensions remain authoritative.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.primitive_sphere_longitudes)
                        .speed(1.0)
                        .range(3..=4096)
                        .prefix("Sphere longitudes: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.primitive_sphere_latitudes)
                        .speed(1.0)
                        .range(2..=4096)
                        .prefix("Sphere latitudes: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.primitive_radial_segments)
                        .speed(1.0)
                        .range(3..=4096)
                        .prefix("Cylinder/cone radial segments: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.primitive_capsule_longitudes)
                        .speed(1.0)
                        .range(3..=4096)
                        .prefix("Capsule longitudes: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.primitive_capsule_latitudes)
                        .speed(1.0)
                        .range(2..=4096)
                        .prefix("Capsule latitudes: "),
                );
            });
            ui.collapsing("Curve tubes", |ui| {
                ui.label(
                    egui::RichText::new(
                        "These settings control only the viewer tessellation of USD curve tubes; curve points, widths, and topology remain authored USD data.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.curve_samples_per_segment)
                        .speed(1.0)
                        .range(1..=4096)
                        .prefix("Samples per curve segment: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.curve_radial_segments)
                        .speed(1.0)
                        .range(3..=4096)
                        .prefix("Tube radial segments: "),
                );
            });
            ui.collapsing("Camera look", |ui| {
                ui.label(
                    egui::RichText::new(
                        "These settings apply to scene cameras when USD does not author an environment bloom override.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
                let tone_map_label = match settings.camera_tone_map {
                    lunco_render::ToneMap::Linear => "Linear",
                    lunco_render::ToneMap::TonyMcMapface => "TonyMcMapface",
                    lunco_render::ToneMap::AgX => "AgX",
                    lunco_render::ToneMap::AcesFitted => "ACES fitted",
                    lunco_render::ToneMap::Reinhard => "Reinhard",
                };
                settings_choice_menu(
                    ui,
                    format!("Tone map: {tone_map_label}"),
                    &mut settings.camera_tone_map,
                    [
                        (lunco_render::ToneMap::Linear, "Linear"),
                        (lunco_render::ToneMap::TonyMcMapface, "TonyMcMapface"),
                        (lunco_render::ToneMap::AgX, "AgX"),
                        (lunco_render::ToneMap::AcesFitted, "ACES fitted"),
                        (lunco_render::ToneMap::Reinhard, "Reinhard"),
                    ]
                    .into_iter()
                    .map(|(tone_map, label)| (tone_map, label.to_owned())),
                );
                let msaa_label = match settings.camera_msaa {
                    lunco_render::MsaaLevel::Off => "Off",
                    lunco_render::MsaaLevel::X2 => "2x",
                    lunco_render::MsaaLevel::X4 => "4x",
                };
                settings_choice_menu(
                    ui,
                    format!("Camera MSAA: {msaa_label}"),
                    &mut settings.camera_msaa,
                    [
                        (lunco_render::MsaaLevel::Off, "Off"),
                        (lunco_render::MsaaLevel::X2, "2x"),
                        (lunco_render::MsaaLevel::X4, "4x"),
                    ]
                    .into_iter()
                    .map(|(msaa, label)| (msaa, label.to_owned())),
                );
                crate::twin_settings::render_viewport_exposure(ui, ctx);
                ui.add(
                    egui::DragValue::new(&mut settings.camera_bloom_intensity)
                        .speed(0.01)
                        .prefix("Bloom intensity: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.camera_bloom_low_frequency_boost)
                        .speed(0.01)
                        .prefix("Bloom low-frequency boost: "),
                );
                ui.label(
                    egui::RichText::new(
                        "A positive bloom intensity enables HDR. An authored USD environment value wins over this default; no automatic quality downgrade is applied.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
            });
            ui.collapsing("Presentation recovery", |ui| {
                ui.label(
                    egui::RichText::new(
                        "These are safety timings for render failures, not quality fallbacks. The renderer never changes quality automatically.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.render_failure_quiet_period_secs)
                        .speed(0.1)
                        .range(0.01..=settings.render_failure_give_up_after_secs)
                        .prefix("Failure quiet period: ")
                        .suffix(" s"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.render_failure_give_up_after_secs)
                        .speed(0.5)
                        .range(settings.render_failure_quiet_period_secs..=3600.0)
                        .prefix("Stop presentation after: ")
                        .suffix(" s"),
                );
            });
            ui.collapsing("Terrain mesh cache", |ui| {
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_mesh_cache_bytes)
                        .speed(16.0 * 1024.0 * 1024.0)
                        .range(1..=u64::MAX)
                        .prefix("Mesh-cache byte ceiling: ")
                        .suffix(" bytes"),
                );
                ui.label(
                    egui::RichText::new(
                        "The cache evicts least-recently-used meshes at this explicit ceiling; terrain detail is not silently downgraded.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
            });
            ui.collapsing("Terrain derived maps", |ui| {
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_derived_map_resolution)
                        .speed(128.0)
                        .range(1..=4096)
                        .prefix("Map resolution: ")
                        .suffix(" px/side (power of two)"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_derived_ao_directions)
                        .speed(1.0)
                        .range(1..=64)
                        .prefix("AO directions: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_derived_ao_steps)
                        .speed(1.0)
                        .range(1..=64)
                        .prefix("AO steps per direction: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_derived_ao_radius_fraction)
                        .speed(0.01)
                        .range(0.01..=1.0)
                        .prefix("AO radius fraction: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_derived_roughness_base)
                        .speed(0.01)
                        .range(0.0..=1.0)
                        .prefix("Flat-ground roughness: "),
                );
                ui.add(
                    egui::DragValue::new(
                        &mut settings.terrain_derived_roughness_saturation_radians,
                    )
                    .speed(0.01)
                    .range(0.01..=std::f32::consts::FRAC_PI_2)
                    .prefix("Roughness saturation slope: ")
                    .suffix(" rad"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_derived_texture_anisotropy)
                        .speed(1.0)
                        .range(1..=16)
                        .prefix("Derived-texture anisotropy: "),
                );
                ui.label(
                    egui::RichText::new(
                        "These settings control the baked terrain roughness, ambient-occlusion, normal textures, and filtering. Changes rebake off-thread and keep the previous maps visible until ready.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
            });
            ui.collapsing("Terrain rocks", |ui| {
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_rock_max_instances)
                        .speed(128.0)
                        .range(1..=1_000_000)
                        .prefix("Maximum rock instances: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_rock_mesh_buckets)
                        .speed(1.0)
                        .range(2..=64)
                        .prefix("Rock size buckets: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_rock_mesh_cube_count)
                        .speed(1.0)
                        .range(1..=64)
                        .prefix("Boxes per rock mesh: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_rock_lod_start_distance)
                        .speed(10.0)
                        .range(0.0..=100_000.0)
                        .prefix("Rock LOD start: ")
                        .suffix(" m"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_rock_lod_fade_distance)
                        .speed(10.0)
                        .range(0.1..=100_000.0)
                        .prefix("Rock LOD fade: ")
                        .suffix(" m"),
                );
                ui.label(
                    egui::RichText::new(
                        "The instance limit is explicit: authored density is never silently reduced by a hidden renderer cap. Mesh detail and native visibility distances are Graphics settings.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
            });
            ui.collapsing("Terrain LOD", |ui| {
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_tile_resolution)
                        .speed(2.0)
                        .range(3..=4097)
                        .prefix("Streamed tile resolution: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_cinematic_resolution)
                        .speed(2.0)
                        .range(3..=4097)
                        .prefix("Cinematic tile resolution: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_pixel_error)
                        .speed(0.1)
                        .range(0.1..=32.0)
                        .prefix("Screen error: ")
                        .suffix(" px"),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_max_depth)
                        .speed(1.0)
                        .range(1..=20)
                        .prefix("Max depth: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_probe_resolution)
                        .speed(2.0)
                        .range(3..=257)
                        .prefix("Error probe resolution: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_bakes_per_frame)
                        .speed(1.0)
                        .range(1..=256)
                        .prefix("Bakes per frame: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_max_inflight_bakes)
                        .speed(1.0)
                        .range(1..=512)
                        .prefix("In-flight bakes: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_tile_budget)
                        .speed(16.0)
                        .range(1..=8192)
                        .prefix("Selected tile budget: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_cover_edits_per_frame)
                        .speed(4.0)
                        .range(1..=4096)
                        .prefix("Cover edits per frame: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_hysteresis_ratio)
                        .speed(0.01)
                        .range(1.01..=4.0)
                        .prefix("LOD hysteresis ratio: "),
                );
                ui.add(
                    egui::DragValue::new(&mut settings.terrain_lod_morph_start_ratio)
                        .speed(0.01)
                        .range(0.0..=0.99)
                        .prefix("Geomorph start ratio: "),
                );
                ui.label(
                    egui::RichText::new(
                        "These are explicit terrain rendering controls. A custom value is applied as authored; the renderer does not silently choose a lower preset.",
                    )
                    .weak()
                    .text_style(lunco_theme::TypographyRole::Body.text_style()),
                );
            });
            let validation_error = settings.validate().err().map(str::to_owned).or_else(|| {
                let capabilities = ctx
                    .resource::<lunco_render_recovery::RenderCapabilities>()
                    .filter(|capabilities| capabilities.is_ready())?;
                lunco_render_recovery::validate_profile_for_capabilities(
                    settings.profile(),
                    capabilities,
                )
                .err()
            });
            if let Some(reason) = validation_error {
                let error_color = ctx
                    .resource::<lunco_theme::Theme>()
                    .map(|theme| theme.tokens.error)
                    .unwrap_or(egui::Color32::LIGHT_RED);
                ui.colored_label(
                    error_color,
                    format!("Graphics settings rejected: {reason}"),
                );
            }
            // Keep invalid edits in memory so dependent fields can be corrected
            // over multiple UI interactions. Runtime consumers validate at their
            // own boundaries and preserve the last applied quality; the settings
            // persister likewise refuses to replace the last valid disk value.
            if settings != current {
                ctx.set_resource(settings);
            }
        }

        ui.separator();
        if let Some(current) = ctx.resource::<lunco_render::CommunicationLineSettings>() {
            let mut settings = *current;
            ui.horizontal(|ui| {
                use lunco_render::CommunicationLines;
                ui.label("Communication lines").on_hover_text(
                    "Beams between connected communication endpoints. \
                     The setting affects only this viewer.",
                );
                for (choice, label) in [
                    (CommunicationLines::SceneDefault, "As the scene"),
                    (CommunicationLines::Shown, "Show"),
                    (CommunicationLines::Hidden, "Hide"),
                ] {
                    ui.selectable_value(&mut settings.lines, choice, label);
                }
            });
            if settings != *current {
                ctx.set_resource(settings);
            }
        }

        ui.separator();
        ui.label(
            egui::RichText::new("Terrain")
                .text_style(lunco_theme::TypographyRole::Label.text_style())
                .weak(),
        );
        let Some(mut settings) = ctx.resource::<lunco_settings::TerrainSettings>().cloned() else {
            return;
        };
        let original = settings.clone();
        ui.add(
            egui::Slider::new(&mut settings.visual_detail_radius_m, 5.0..=200.0)
                .text("Camera detail radius (m)"),
        )
        .on_hover_text(
            "Distance around each active terrain camera that requests the finest \
             available terrain geometry. Persisted to the shared LunCoSim settings file.",
        );
        ui.add(
            egui::Slider::new(&mut settings.visual_detail_hysteresis_m, 0.0..=200.0)
                .text("Camera detail retention (m)"),
        )
        .on_hover_text(
            "Extra distance that keeps already-refined tiles resident while the \
             camera moves away, preventing fine-to-coarse-to-fine flicker. \
             Persisted to the shared LunCoSim settings file.",
        );
        ui.add(
            egui::Slider::new(&mut settings.visual_lead_time_s, 0.0..=10.0)
                .text("Prepare ahead of moving cameras (s)"),
        )
        .on_hover_text(
            "How far ahead of a moving camera terrain detail is prepared, in \
             seconds of its present motion. Zero prepares only around the camera. \
             Persisted to the shared LunCoSim settings file.",
        );
        ui.checkbox(&mut settings.show_streaming_events, "Record terrain streaming in Recent Events")
            .on_hover_text("Record completed terrain streaming updates in Recent Events. Live progress and warnings remain visible.");
        if settings != original {
            ctx.set_resource(settings);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_dock::DockState;
    use lunco_workbench_core::PerspectiveLayoutPlan;
    use lunco_workbench_core::PerspectiveSlotPlan;
    use lunco_workbench_layout::heal_non_finite_nulls;

    #[test]
    #[cfg(debug_assertions)]
    fn egui_debug_overlays_require_explicit_opt_in() {
        let settings: WorkbenchAppearanceSettings =
            serde_json::from_str(r#"{"translucent_tab_content":true}"#).unwrap();
        assert!(!settings.egui_debug_overlays);
        let ctx = egui::Context::default();
        let draw = |id: u64| {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.interact(
                    egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(40.0, 40.0)),
                    ui.id().with(id),
                    egui::Sense::hover(),
                );
            });
            // This headless fixture examines shapes, not the texture atlas.
            output.textures_delta.clear();
            output
        };
        let red_outlines =
            |output: &egui::FullOutput| {
                output.shapes.iter().filter(|shape| matches!(
                &shape.shape,
                egui::epaint::Shape::Rect(rect) if rect.stroke.color == egui::Color32::RED
            )).count()
            };

        // Replacing a widget at the same rect reproduces the egui ID warning.
        apply_egui_debug_overlays(&ctx, true);
        let _ = draw(1);
        assert!(red_outlines(&draw(2)) > 0);

        apply_egui_debug_overlays(&ctx, settings.egui_debug_overlays);
        assert_eq!(red_outlines(&draw(3)), 0);
        assert!(!ctx.options(|options| options.warn_on_id_clash));
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let debug = ctx.style_of(theme).debug;
            assert!(!debug.warn_if_rect_changes_id);
            assert!(!debug.show_unaligned);
            assert!(!debug.debug_on_hover_with_all_modifiers);
        }
    }

    #[test]
    fn tab_content_setting_uses_translucent_default_for_panel_chrome() {
        let mut world = World::new();

        // Standalone panel harnesses retain the panel declaration when the
        // workbench appearance resource is not installed.
        assert!(panel_body_is_transparent(&world, true, false));

        world.insert_resource(WorkbenchAppearanceSettings::default());
        // The application default uses a translucent body, which still blocks
        // scene input across the complete panel leaf.
        assert!(!panel_body_is_transparent(&world, true, false));

        world
            .resource_mut::<WorkbenchAppearanceSettings>()
            .translucent_tab_content = false;
        assert!(!panel_body_is_transparent(&world, true, false));
        // The scene host is always transparent, independent of the preference.
        assert!(panel_body_is_transparent(&world, false, true));
    }

    #[test]
    fn tab_content_setting_deserializes_empty_section() {
        let settings: WorkbenchAppearanceSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, WorkbenchAppearanceSettings::default());
    }

    #[test]
    fn panel_surface_fill_uses_themed_translucency() {
        let theme = lunco_theme::Theme::default();
        let translucent = panel_surface_fill(&theme, true);

        assert_eq!(translucent, theme.tokens.overlay_backdrop);
        assert!(translucent.a() > 0 && translucent.a() < u8::MAX);
        assert_eq!(panel_surface_fill(&theme, false), theme.colors.mantle);
    }

    #[test]
    fn build_identity_formats_the_shared_version_label() {
        let identity = lunco_core::BuildIdentity::new(
            "0.6.0-nightly.37.1",
            "abc12345-dirty",
            "https://github.com/LunCoSim/lunco-sim",
        );

        assert_eq!(
            identity.version_label(),
            "Version 0.6.0-nightly.37.1 (abc12345-dirty)"
        );
        assert_eq!(
            identity.source_url().as_deref(),
            Some("https://github.com/LunCoSim/lunco-sim/commit/abc12345")
        );
    }

    #[test]
    fn new_document_shortcut_only_labels_the_default_entry() {
        assert_eq!(
            new_document_menu_label(0, "Modelica Model", "Ctrl+N"),
            "Modelica Model\tCtrl+N"
        );
        assert_eq!(
            new_document_menu_label(1, "USD Stage", "Ctrl+N"),
            "USD Stage"
        );
    }

    /// `FocusPanel` can arrive from another UI/domain plugin before (or without)
    /// `WorkbenchPlugin`; an absent dock is a valid no-op state, not a fatal
    /// observer-parameter error.
    #[test]
    fn focus_panel_without_workbench_layout_does_not_panic() {
        let mut app = App::new();
        app.add_observer(on_focus_panel);
        app.world_mut().trigger(FocusPanel {
            id: "not_mounted".into(),
        });
    }

    #[test]
    fn backdrop_waits_for_the_bound_camera_to_be_active() {
        let mut world = World::new();
        let camera = world
            .spawn(Camera {
                is_active: false,
                ..default()
            })
            .id();
        world.insert_resource(lunco_viewport_core::SceneViewport {
            active_camera: Some(camera),
            ..default()
        });

        assert!(!scene_camera_is_exposed(&world));

        world
            .entity_mut(camera)
            .get_mut::<Camera>()
            .unwrap()
            .is_active = true;
        assert!(scene_camera_is_exposed(&world));
        world
            .resource_mut::<lunco_viewport_core::SceneViewport>()
            .loading_since = Some(bevy::platform::time::Instant::now());
        assert!(!scene_camera_is_exposed(&world));
    }

    struct SceneBackedTestPerspective;

    impl Perspective for SceneBackedTestPerspective {
        fn id(&self) -> PerspectiveId {
            PerspectiveId::new("scene_backed_test")
        }

        fn title(&self) -> String {
            "Scene-backed test".into()
        }

        fn scene_visible_when_docked(&self) -> bool {
            true
        }

        fn layout(&self) -> PerspectiveLayoutPlan {
            PerspectiveLayoutPlan::new()
        }
    }

    #[test]
    fn scene_backed_dock_does_not_paint_opaque_backdrop() {
        let mut layout = WorkbenchLayout::default();
        layout.register_perspective(SceneBackedTestPerspective);
        layout.right_inspector.push(PanelId("command_deck"));

        assert!(!needs_full_backdrop(&layout, false, false));
        assert!(needs_full_backdrop(&layout, true, false));
        assert!(needs_full_backdrop(&layout, false, true));
    }

    #[test]
    fn status_popup_width_is_compact_but_uses_available_viewport() {
        assert_eq!(status_popup_width(200.0), 176.0);
        assert_eq!(status_popup_width(320.0), 296.0);
        assert_eq!(status_popup_width(1024.0), 500.0);
        assert_eq!(status_popup_width(1920.0), 948.0);
        assert_eq!(status_popup_width(4000.0), STATUS_POPUP_MAX_WIDTH);
    }

    #[test]
    fn settings_submenu_width_is_content_bounded_by_the_viewport() {
        assert_eq!(settings_submenu_max_width(200.0), 176.0);
        assert_eq!(
            settings_submenu_max_width(1024.0),
            SETTINGS_SUBMENU_MAX_WIDTH
        );
        assert_eq!(
            settings_submenu_max_width(4000.0),
            SETTINGS_SUBMENU_MAX_WIDTH
        );
    }

    #[test]
    fn menu_popup_width_never_exceeds_the_content_viewport() {
        assert_eq!(menu_popup_max_width(200.0, 420.0), 176.0);
        assert_eq!(menu_popup_max_width(1024.0, 420.0), 420.0);
        assert_eq!(menu_popup_max_width(4000.0, 420.0), 420.0);
    }

    #[test]
    fn top_menu_overflow_starts_before_right_controls_can_collide() {
        assert_eq!(top_menu_mode(800.0, 500.0, 300.0), TopMenuMode::Direct);
        assert_eq!(top_menu_mode(799.0, 500.0, 300.0), TopMenuMode::Overflow);
    }

    #[test]
    fn status_event_keys_survive_newer_entries_and_ring_eviction() {
        let existing = discrete_status_event_key(3, 3, 1);
        let after_append = discrete_status_event_key(4, 4, 1);
        assert_eq!(existing, after_append);

        let retained_after_eviction = discrete_status_event_key(201, 200, 0);
        let retained_after_another_eviction = discrete_status_event_key(202, 200, 0);
        assert_ne!(retained_after_eviction, retained_after_another_eviction);
    }

    #[test]
    fn recent_history_copy_text_contains_all_details_newest_first() {
        let mut bus = lunco_status_core::status_bus::StatusBus::default();
        bus.push(
            "terrain",
            lunco_status_core::status_bus::StatusLevel::Warn,
            "missing prim /World/Terrain\ncaused by: /twins/apollo15/terrain",
        );
        bus.push(
            "physics",
            lunco_status_core::status_bus::StatusLevel::Error,
            "step failed",
        );

        assert_eq!(
            status_history_copy_text(&status_history_snapshot(&bus)),
            "[ERROR] physics\nstep failed\n\n[WARN] terrain\nmissing prim /World/Terrain\ncaused by: /twins/apollo15/terrain\n\n"
        );
    }

    fn recent_history_test_events()
    -> Vec<(StatusEventKey, lunco_status_core::status_bus::StatusEvent)> {
        let mut bus = lunco_status_core::status_bus::StatusBus::default();
        for event in 0..40 {
            bus.push(
                "runtime",
                lunco_status_core::status_bus::StatusLevel::Info,
                format!("event-{event:02}"),
            );
        }
        status_history_snapshot(&bus)
    }

    #[test]
    fn recent_history_log_extends_and_copies_offscreen_text_read_only() {
        let history = recent_history_test_events();
        let history_text = status_history_copy_text(&history);
        let theme = lunco_theme::Theme::default();
        let context = egui::Context::default();
        let frame = |events: Vec<egui::Event>| {
            let mut response = None;
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 120.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    response = Some(
                        egui::ScrollArea::vertical()
                            .id_salt("recent_history_log_test")
                            .max_height(80.0)
                            .show(ui, |ui| {
                                render_status_history_log(ui, &history_text, &history, &theme)
                            })
                            .inner,
                    );
                },
            );
            output.textures_delta.clear();
            (output, response.expect("history log was rendered"))
        };

        let (_, response) = frame(Vec::new());
        response.request_focus();
        assert!(context.memory(|memory| memory.has_focus(response.id)));
        let select_all = egui::Event::Key {
            key: egui::Key::A,
            physical_key: Some(egui::Key::A),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        let _ = frame(vec![select_all]);
        let copied_all = frame(vec![egui::Event::Copy]).0;

        assert!(
            copied_all
                .platform_output
                .commands
                .contains(&egui::OutputCommand::CopyText(history_text.clone())),
            "clipboard commands: {:?}",
            copied_all.platform_output.commands
        );

        let _ = frame(vec![egui::Event::Key {
            key: egui::Key::ArrowLeft,
            physical_key: Some(egui::Key::ArrowLeft),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        for _ in 0..50 {
            let _ = frame(vec![egui::Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: Some(egui::Key::ArrowDown),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::SHIFT,
            }]);
        }
        let shifted_selection = frame(vec![egui::Event::Copy]).0;
        let copied_selection = shifted_selection
            .platform_output
            .commands
            .iter()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
            .expect("Shift+ArrowDown leaves a copyable text selection");
        assert!(copied_selection.starts_with("[INFO] runtime\nevent-39\n\n"));
        assert!(copied_selection.contains("event-30"));
        assert!(!copied_selection.contains("event-00"));
        assert!(copied_selection.len() < history_text.len());
    }

    #[test]
    fn recent_history_log_shift_click_extends_the_existing_selection() {
        let history = recent_history_test_events();
        let history_text = status_history_copy_text(&history);
        let theme = lunco_theme::Theme::default();
        let context = egui::Context::default();
        let mut time = 0.0_f64;
        let mut frame = |events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            let mut viewport = None;
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 120.0),
                    )),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let scroll = egui::ScrollArea::vertical()
                        .id_salt("recent_history_shift_click_test")
                        .max_height(80.0)
                        .show(ui, |ui| {
                            Some(render_status_history_log(
                                ui,
                                &history_text,
                                &history,
                                &theme,
                            ))
                        });
                    viewport = Some(scroll.inner_rect);
                },
            );
            output.textures_delta.clear();
            viewport.expect("history log was rendered")
        };

        let viewport = frame(Vec::new());
        let anchor = egui::pos2(viewport.left() + 4.0, viewport.top() + 2.0);
        let extend_to = egui::pos2(viewport.left() + 200.0, viewport.top() + 70.0);
        frame(vec![
            egui::Event::PointerMoved(anchor),
            egui::Event::PointerButton {
                pos: anchor,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        frame(vec![egui::Event::PointerButton {
            pos: anchor,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        frame(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::SHIFT),
            egui::Event::PointerMoved(extend_to),
            egui::Event::PointerButton {
                pos: extend_to,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::SHIFT,
            },
        ]);
        frame(vec![egui::Event::PointerButton {
            pos: extend_to,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::SHIFT,
        }]);
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 120.0),
                )),
                time: Some(time + 1.0 / 60.0),
                events: vec![
                    egui::Event::ModifiersChanged(egui::Modifiers::NONE),
                    egui::Event::Copy,
                ],
                ..Default::default()
            },
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("recent_history_shift_click_test")
                    .max_height(80.0)
                    .show(ui, |ui| {
                        render_status_history_log(ui, &history_text, &history, &theme)
                    });
            },
        );
        output.textures_delta.clear();
        let copied = output
            .platform_output
            .commands
            .iter()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            });
        assert!(copied.is_some(), "Shift-click leaves a copyable selection");
        let copied = copied.expect("Shift-click leaves a copyable selection");
        assert!(copied.contains("INFO] runtime\nevent-39\n\n"));
        assert!(copied.contains("event-38"));
        assert!(!copied.contains("event-37"));
    }

    #[test]
    fn recent_history_log_drag_autoscrolls_and_extends_selection_offscreen() {
        let history = recent_history_test_events();
        let history_text = status_history_copy_text(&history);
        let theme = lunco_theme::Theme::default();
        let context = egui::Context::default();
        let mut time = 0.0_f64;
        let mut frame = |events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            let mut snapshot = None;
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 120.0),
                    )),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let scroll = egui::ScrollArea::vertical()
                        .id_salt("recent_history_autoscroll_test")
                        .max_height(80.0)
                        .show(ui, |ui| {
                            render_status_history_log(ui, &history_text, &history, &theme)
                        });
                    snapshot = Some((
                        scroll.inner_rect,
                        scroll.inner.id,
                        scroll.id,
                        scroll.state,
                        scroll.content_size,
                        scroll.state.offset.y,
                    ));
                    let (viewport, log_widget_id, scroll_id, state, content_size, _) =
                        snapshot.expect("history log was rendered");
                    autoscroll_status_history_selection(
                        ui.ctx(),
                        log_widget_id,
                        scroll_id,
                        state,
                        viewport,
                        content_size,
                    );
                },
            );
            output.textures_delta.clear();
            snapshot.expect("history log was rendered")
        };

        let initial = frame(Vec::new());
        let viewport = initial.0;
        let anchor = egui::pos2(viewport.left() + 4.0, viewport.top() + 2.0);
        let edge = egui::pos2(viewport.left() + 4.0, viewport.bottom() - 1.0);
        frame(vec![
            egui::Event::PointerMoved(anchor),
            egui::Event::PointerButton {
                pos: anchor,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let mut offset_while_selecting = 0.0;
        for _ in 0..240 {
            let state = frame(vec![egui::Event::PointerMoved(edge)]);
            offset_while_selecting = state.5;
        }
        frame(vec![egui::Event::PointerButton {
            pos: edge,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 120.0),
                )),
                time: Some(time + 1.0 / 60.0),
                events: vec![egui::Event::Copy],
                ..Default::default()
            },
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("recent_history_autoscroll_test")
                    .max_height(80.0)
                    .show(ui, |ui| {
                        render_status_history_log(ui, &history_text, &history, &theme)
                    });
            },
        );
        output.textures_delta.clear();
        let copied = output
            .platform_output
            .commands
            .iter()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
            .expect("drag leaves a copyable selection");
        assert!(offset_while_selecting > 500.0);
        assert!(copied.contains("INFO] runtime\nevent-39\n\n"));
        assert!(copied.contains("event-00"));
    }

    #[test]
    fn recent_history_drag_scroll_responds_to_both_viewport_edges() {
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.0, 100.0));
        assert!(status_history_drag_scroll_delta(1.0, viewport, 1.0 / 60.0) < 0.0);
        assert_eq!(
            status_history_drag_scroll_delta(50.0, viewport, 1.0 / 60.0),
            0.0
        );
        assert!(status_history_drag_scroll_delta(99.0, viewport, 1.0 / 60.0) > 0.0);
    }

    #[test]
    fn recent_history_hides_the_entire_status_strip_notification() {
        let mut bus = lunco_status_core::status_bus::StatusBus::default();
        bus.set_progress("terrain", "Preparing terrain visuals", 1, 2);
        bus.push(
            "terrain",
            lunco_status_core::status_bus::StatusLevel::Info,
            "Terrain streaming ready (2/2)",
        );

        assert!(matches!(
            status_bar_notification_snapshot(&bus, true, false, false, None),
            StatusBarNotificationSnapshot::Hidden
        ));
        assert!(matches!(
            status_bar_notification_snapshot(&bus, false, false, false, None),
            StatusBarNotificationSnapshot::Event(_)
        ));
        assert!(matches!(
            status_bar_notification_snapshot(
                &lunco_status_core::status_bus::StatusBus::default(),
                false,
                false,
                false,
                None,
            ),
            StatusBarNotificationSnapshot::Ready
        ));
    }

    #[test]
    fn a_covered_view_reports_loading_without_subsystem_progress() {
        use lunco_status_core::status_bus::{SCENE_SOURCE, StatusBus, StatusLevel};
        let mut viewport = lunco_viewport_core::SceneViewport::default();
        assert!(viewport_loading_event(&viewport).is_none(), "exposed view");
        viewport.loading_since = Some(bevy::platform::time::Instant::now());
        let loading = viewport_loading_event(&viewport).expect("covered view");

        let strip = |bus: &StatusBus, faulted: bool| {
            let StatusBarNotificationSnapshot::Event(event) =
                status_bar_notification_snapshot(bus, false, true, faulted, Some(&loading))
            else {
                return None;
            };
            Some((event.source, event.level))
        };
        let mut bus = StatusBus::default();
        assert_eq!(
            strip(&bus, false),
            Some((SCENE_SOURCE, StatusLevel::Progress))
        );
        assert_eq!(strip(&bus, true), None, "a fault ends the load");
        bus.push("modelica", StatusLevel::Info, "Compile finished");
        assert_eq!(
            strip(&bus, false),
            Some((SCENE_SOURCE, StatusLevel::Progress))
        );
        bus.set_progress("terrain", "Preparing terrain visuals", 1, 2);
        assert_eq!(strip(&bus, false), Some(("terrain", StatusLevel::Progress)));
        bus.push("modelica", StatusLevel::Warn, "Slow compile");
        assert_eq!(strip(&bus, false), Some(("modelica", StatusLevel::Warn)));
    }

    #[test]
    fn runtime_fault_replaces_stalled_scene_progress() {
        use lunco_status_core::status_bus::{StatusBus, StatusLevel};
        let mut bus = StatusBus::default();
        bus.set_progress("modelica", "Preparing Modelica participant `Lander`", 0, 1);
        bus.push(
            "Simulation",
            StatusLevel::Error,
            "Simulation stopped: EnvironmentProbe Sun [environment-sun-unavailable]",
        );
        let progress = bus.active_progress().next().unwrap().clone();
        assert!(status_progress_visible_for_scene_lifecycle(
            &progress, true, false
        ));
        assert!(!status_progress_visible_for_scene_lifecycle(
            &progress, true, true
        ));
        let StatusBarNotificationSnapshot::Event(event) =
            status_bar_notification_snapshot(&bus, false, true, true, None)
        else {
            panic!("a faulted scene must present its fault");
        };
        assert_eq!(event.level, StatusLevel::Error);
    }

    #[test]
    fn status_message_summary_keeps_diagnostic_lines_for_expanded_detail() {
        let message = "\nmissing prim /World/Terrain\ncaused by: /twins/apollo15/terrain";
        assert_eq!(
            status_message_summary(message),
            "missing prim /World/Terrain"
        );
        assert!(message.contains("caused by: /twins/apollo15/terrain"));
    }

    #[test]
    fn latest_status_message_width_is_bounded_by_remaining_space() {
        assert_eq!(status_bar_message_width(500.0, false, 4.0), 500.0);
        assert_eq!(status_bar_message_width(500.0, true, 4.0), 376.0);
        assert_eq!(status_bar_message_width(80.0, true, 4.0), 1.0);
    }

    #[test]
    fn latest_status_notification_tracks_popup_and_yields_to_right_controls() {
        assert_eq!(
            status_bar_notification_width(1600.0, 120.0, 960.0),
            STATUS_BAR_NOTIFICATION_MAX_WIDTH
        );
        assert_eq!(status_bar_notification_width(520.0, 120.0, 960.0), 336.0);
        assert_eq!(status_bar_notification_width(400.0, 120.0, 420.0), 168.0);
        assert_eq!(status_bar_notification_width(120.0, 160.0, 420.0), 1.0);
    }

    #[test]
    fn latest_status_notification_is_one_flowing_string() {
        let job = status_notification_layout_job(
            &egui::Style::default(),
            lunco_status_core::status_bus::StatusLevel::Warn,
            "updates",
            "updates unavailable",
            egui::Color32::YELLOW,
        );

        assert_eq!(job.text, "WARN updates: updates unavailable");
    }

    #[test]
    fn network_state_names_every_connection_state() {
        use lunco_core_session::{NetStatus, NetworkRole};
        let status = |role, connected, last_error: &str| NetStatus {
            role,
            connected,
            endpoint: "host:5888".to_owned(),
            connect_hint: "127.0.0.1:5888".to_owned(),
            last_error: last_error.to_owned(),
            ..Default::default()
        };
        let state = |status: NetStatus| net_state(&status).expect("networking is available");
        assert_eq!(net_state(&NetStatus::default()), None);
        assert_eq!(
            state(status(NetworkRole::Standalone, false, "")),
            (NetTone::Idle, "Not connected".to_owned())
        );
        assert_eq!(
            state(status(NetworkRole::Client, false, "")),
            (NetTone::Waiting, "Connecting to host:5888…".to_owned())
        );
        assert_eq!(
            state(status(NetworkRole::Client, true, "")),
            (NetTone::Live, "Connected to host:5888".to_owned())
        );
        assert_eq!(
            state(NetStatus {
                host_rate_share: Some(0.4),
                ..status(NetworkRole::Client, true, "")
            }),
            (
                NetTone::Waiting,
                "Connected to host:5888 · server at 40% speed".to_owned()
            )
        );
        assert_eq!(
            state(status(NetworkRole::Client, false, "offline")),
            (NetTone::Failed, "Not connected to host:5888".to_owned())
        );
    }

    #[test]
    fn status_bar_right_controls_fit_the_reserved_compact_width() {
        let compact = status_bar_right_widths(960.0, 540.0, 450.0, true);
        assert!(compact.total() <= 912.0);
        assert!(compact.net <= STATUS_BAR_NET_MAX_WIDTH);
        assert!(compact.perf <= 540.0);

        let wide = status_bar_right_widths(1600.0, 540.0, 450.0, true);
        assert_eq!(wide.net, STATUS_BAR_NET_MAX_WIDTH);
        assert_eq!(wide.perf, 540.0);
    }

    #[test]
    fn status_bar_segment_never_exceeds_remaining_width() {
        assert_eq!(status_bar_segment_width(472.0, 480.0), 472.0);
        assert_eq!(status_bar_segment_width(640.0, 480.0), 480.0);
        assert_eq!(status_bar_segment_width(-1.0, 480.0), 0.0);
    }

    #[test]
    fn status_bar_perf_segment_keeps_a_right_edge_inset() {
        assert_eq!(status_bar_perf_width(472.0, 480.0), 464.0);
        assert_eq!(status_bar_perf_width(640.0, 480.0), 480.0);
        assert_eq!(status_bar_perf_width(4.0, 480.0), 0.0);
    }

    #[test]
    fn perf_hud_separates_graphics_from_simulation() {
        let readout = PerfReadout {
            fps: 22.3,
            frame_ms: 44.8,
            frame_p99_ms: Some(92.4),
            physics_hz: Some(0.5),
            physics_ms: Some(0.5),
            modelica_ms_per_physics_step: Some(0.125),
        };
        assert_eq!(
            readout.full(),
            PerfSegments {
                graphics: "FPS 022.3 · 044.8ms · p99 092.4ms".into(),
                simulation: Some("Physics 000.5Hz · 000.5ms/step · Modelica 0.125ms/step".into()),
            }
        );
        assert_eq!(
            readout.compact().joined(),
            "FPS 22.3 · 44.8ms · p99 92.4ms │ Physics 0.5Hz · 0.5ms · Modelica 0.125ms"
        );
    }

    #[test]
    fn perf_hud_without_physics_shows_only_graphics() {
        let readout = PerfReadout {
            fps: 60.0,
            frame_ms: 16.7,
            frame_p99_ms: None,
            physics_hz: None,
            physics_ms: None,
            modelica_ms_per_physics_step: None,
        };
        assert_eq!(readout.full().joined(), "FPS 060.0 · 016.7ms");
    }

    #[test]
    fn perf_memory_is_unavailable_rather_than_zero() {
        assert_eq!(
            perf_memory_text(Some(1.234), Some(0.5)),
            "
RAM: 1.23 GiB
GPU memory: 0.50 GiB reserved by the renderer"
        );
        let missing = perf_memory_text(None, None);
        assert!(missing.contains("RAM: unavailable"), "{missing}");
        assert!(missing.contains("GPU memory: unavailable"), "{missing}");
        assert!(!missing.contains('0'), "{missing}");
    }

    #[test]
    fn perf_hud_sparkline_reserves_space_before_history_arrives() {
        assert_eq!(perf_hud_sparkline_width(360.0, 220.0, 8.0), 120.0);
        assert_eq!(perf_hud_sparkline_width(300.0, 220.0, 8.0), 72.0);
        assert_eq!(perf_hud_sparkline_width(220.0, 220.0, 8.0), 0.0);
    }

    #[test]
    fn status_bar_right_controls_prioritize_readable_perf_metrics() {
        let compact = status_bar_right_widths(960.0, 540.0, 450.0, true);

        assert!(compact.perf >= 450.0);
        assert!(compact.total() <= 912.0);
    }

    #[test]
    fn focus_panel_is_queued_while_layout_is_scoped_out() {
        let mut app = App::new();
        app.init_resource::<PendingPanelFocus>();
        app.add_observer(on_focus_panel);
        app.world_mut().trigger(FocusPanel {
            id: "source_viewer".into(),
        });
        assert_eq!(
            app.world().resource::<PendingPanelFocus>().0,
            ["source_viewer"]
        );
    }

    struct NavigationInstancePanel;

    impl InstancePanel for NavigationInstancePanel {
        fn kind(&self) -> PanelId {
            PanelId("navigation_instance")
        }

        fn default_slot(&self) -> PanelSlot {
            PanelSlot::Center
        }

        fn title(&self, _world: &World, instance: u64) -> String {
            format!("Instance {instance}")
        }

        fn render(&mut self, _ui: &mut egui::Ui, _ctx: &mut PanelCtx, _instance: u64) {}
    }

    #[test]
    fn deferred_navigation_applies_perspective_before_tab() {
        let mut app = App::new();
        app.init_resource::<PendingLayoutRequests>()
            .init_resource::<PendingTabRequests>()
            .init_resource::<CommandResults>()
            .init_resource::<ActiveCommandId>();

        let mut layout = WorkbenchLayout::default();
        layout.register(DockPanel(PanelId("center")));
        layout.register_instance_panel(NavigationInstancePanel);
        layout.register_perspective(CenterPerspective {
            id: PerspectiveId::new("source"),
        });
        layout.register_perspective(CenterPerspective {
            id: PerspectiveId::new("destination"),
        });

        // Match the render-time state: the workbench has queued both intents
        // while its layout was unavailable, then receives the live layout
        // before the next Update drain.
        app.insert_resource(layout);
        app.world_mut()
            .resource_mut::<PendingLayoutRequests>()
            .0
            .push(LayoutRequest::ActivatePerspective("destination".into()));
        app.world_mut()
            .resource_mut::<PendingTabRequests>()
            .0
            .push(TabRequest::Open(
                OpenTab {
                    kind: PanelId("navigation_instance").as_str().to_owned(),
                    instance: 7,
                },
                None,
            ));
        app.add_systems(
            Update,
            (drain_pending_layout_requests, drain_pending_tab_requests).chain(),
        );

        app.update();

        let layout = app.world().resource::<WorkbenchLayout>();
        assert_eq!(
            layout.active_perspective(),
            Some(PerspectiveId::new("destination"))
        );
        assert!(layout.dock.iter_all_tabs().any(|(_, tab)| {
            *tab == TabId::Instance {
                kind: PanelId("navigation_instance"),
                instance: 7,
            }
        }));
    }

    #[test]
    fn open_tab_is_queued_while_layout_is_scoped_out() {
        let mut app = App::new();
        app.init_resource::<PendingTabRequests>()
            .init_resource::<CommandResults>()
            .init_resource::<ActiveCommandId>();
        app.add_observer(on_open_tab);
        app.world_mut().trigger(OpenTab {
            kind: PanelId("navigation_instance").as_str().to_owned(),
            instance: 7,
        });

        assert_eq!(app.world().resource::<PendingTabRequests>().0.len(), 1);
    }

    struct FocusPanelFixture;

    impl Panel for FocusPanelFixture {
        fn id(&self) -> PanelId {
            PanelId("focus_fixture")
        }

        fn title(&self) -> String {
            "Focus fixture".into()
        }

        fn default_slot(&self) -> PanelSlot {
            PanelSlot::SideBrowser
        }

        fn preferred_perspective(&self) -> Option<PerspectiveId> {
            Some(PerspectiveId::new("focus_home"))
        }

        fn render(&mut self, _ui: &mut egui::Ui, _ctx: &mut PanelCtx) {}
    }

    #[test]
    fn focus_panel_mounts_a_registered_closed_panel_in_its_authored_slot() {
        let mut layout = WorkbenchLayout::default();
        layout.register(FocusPanelFixture);
        // Simulate the viewport-only perspective: the panel remains registered
        // globally, but its tab is not part of this perspective's dock.
        layout.side_browser.clear();
        layout.rebuild_dock();
        assert!(
            layout
                .dock
                .find_tab(&TabId::Singleton(PanelId("focus_fixture")))
                .is_none()
        );

        focus_panel_now(&mut layout, "focus_fixture");

        assert!(
            layout
                .dock
                .find_tab(&TabId::Singleton(PanelId("focus_fixture")))
                .is_some()
        );
        assert_eq!(layout.side_browser, [PanelId("focus_fixture")]);
    }

    #[test]
    fn focus_panel_activates_its_declared_perspective_before_opening() {
        let mut layout = WorkbenchLayout::default();
        layout.register(FocusPanelFixture);
        layout.register(DockPanel(PanelId("center")));
        layout.register_perspective(CenterPerspective {
            id: PerspectiveId::new("focus_home"),
        });
        layout.register_perspective(CenterPerspective {
            id: PerspectiveId::new("other"),
        });
        layout.activate_perspective(PerspectiveId::new("other"));

        focus_registered_panel(&mut layout, "focus_fixture");

        assert_eq!(
            layout.active_perspective(),
            Some(PerspectiveId::new("focus_home"))
        );
        assert_eq!(
            layout.focused_tab(),
            Some(&TabId::Singleton(PanelId("focus_fixture")))
        );
    }

    struct DockPanel(PanelId);

    impl Panel for DockPanel {
        fn id(&self) -> PanelId {
            self.0
        }

        fn title(&self) -> String {
            self.0.0.to_string()
        }

        fn default_slot(&self) -> PanelSlot {
            PanelSlot::Center
        }

        fn render(&mut self, _ui: &mut egui::Ui, _ctx: &mut PanelCtx) {}
    }

    #[test]
    fn closing_the_last_center_panel_leaves_the_center_empty() {
        let center_panel = PanelId("closeable_center_panel");
        let mut layout = WorkbenchLayout::default();
        layout.register(DockPanel(center_panel));
        assert!(layout.has_central_content());

        let mut app = App::new();
        app.init_resource::<PendingLayoutRequests>();
        app.insert_resource(layout);
        app.world_mut()
            .resource_mut::<PendingLayoutRequests>()
            .0
            .push(LayoutRequest::RemoveSingleton(center_panel));
        app.add_systems(Update, drain_pending_layout_requests);
        app.update();

        let layout = app.world().resource::<WorkbenchLayout>();
        assert!(!layout.center.contains(&center_panel));
        assert!(!layout.has_central_content());
        assert!(
            layout
                .dock
                .find_tab(&TabId::Singleton(center_panel))
                .is_none()
        );
    }

    #[test]
    fn singleton_close_queues_layout_cleanup() {
        let closeable_id = PanelId("closeable_singleton");
        let mut app = App::new();
        app.init_resource::<PendingLayoutRequests>();
        let mut panels: HashMap<PanelId, Box<dyn Panel>> = HashMap::new();
        panels.insert(closeable_id, Box::new(DockPanel(closeable_id)));
        let mut instance_panels: HashMap<PanelId, Box<dyn InstancePanel>> = HashMap::new();

        let close_response = {
            let mut viewer = PanelTabViewer {
                panels: &mut panels,
                instance_panels: &mut instance_panels,
                world: app.world_mut(),
                surface: PanelSurfaceStyle::default(),
            };
            viewer.on_close(&mut TabId::Singleton(closeable_id))
        };

        assert!(matches!(close_response, OnCloseResponse::Close));
        let pending = &app.world().resource::<PendingLayoutRequests>().0;
        assert_eq!(pending.len(), 1);
        assert!(matches!(
            pending.first(),
            Some(LayoutRequest::RemoveSingleton(id)) if *id == closeable_id
        ));
    }

    #[test]
    fn stacked_side_slots_build_independent_top_and_bottom_leaves() {
        let mut layout = WorkbenchLayout::default();
        for id in ["entities", "telemetry", "viewport", "inspector", "spawn"] {
            layout.register(DockPanel(PanelId(id)));
        }

        let mut plan = PerspectiveLayoutPlan::new();
        plan.side_browser =
            PerspectiveSlotPlan::new().stacked([PanelId("entities")], [PanelId("telemetry")]);
        plan.center = PerspectiveSlotPlan::new().single(Some(PanelId("viewport")));
        plan.right_inspector =
            PerspectiveSlotPlan::new().stacked([PanelId("inspector")], [PanelId("spawn")]);
        layout.apply_perspective_plan(PerspectiveId::new("test"), plan);

        let leaves: Vec<Vec<TabId>> = layout
            .dock
            .main_surface()
            .iter()
            .filter_map(|node| match node {
                egui_dock::Node::Leaf(leaf) => Some(leaf.tabs.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(leaves.len(), 5, "center plus two stacked side regions");
        for id in ["entities", "telemetry", "viewport", "inspector", "spawn"] {
            assert!(
                leaves
                    .iter()
                    .any(|tabs| tabs.contains(&TabId::Singleton(PanelId(id)))),
                "missing dock panel {id}"
            );
        }
    }

    #[test]
    fn registering_a_predeclared_stacked_panel_keeps_its_declared_slot() {
        let mut layout = WorkbenchLayout::default();
        let mut plan = PerspectiveLayoutPlan::new();
        plan.side_browser =
            PerspectiveSlotPlan::new().stacked([PanelId("entities")], [PanelId("telemetry")]);
        plan.center = PerspectiveSlotPlan::new().single(Some(PanelId("viewport")));
        plan.right_inspector =
            PerspectiveSlotPlan::new().stacked([PanelId("inspector")], [PanelId("spawn")]);
        layout.apply_perspective_plan(PerspectiveId::new("test"), plan);

        layout.register(DockPanel(PanelId("entities")));
        layout.register(DockPanel(PanelId("telemetry")));
        layout.register(DockPanel(PanelId("viewport")));
        layout.register(DockPanel(PanelId("inspector")));
        layout.register(DockPanel(PanelId("spawn")));

        assert_eq!(layout.side_browser, [PanelId("entities")]);
        assert_eq!(layout.side_browser_bottom, [PanelId("telemetry")]);
        assert_eq!(layout.right_inspector, [PanelId("inspector")]);
        assert_eq!(layout.right_inspector_bottom, [PanelId("spawn")]);
        assert!(layout.bottom.is_empty());
    }

    #[test]
    fn late_panel_registration_does_not_mutate_active_perspective() {
        let mut layout = WorkbenchLayout::default();
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("view"),
            title: "View",
            marker: PanelId("side_panel"),
        });
        assert!(layout.center.is_empty());

        layout.register(DockPanel(PanelId("late_center")));

        assert_eq!(
            layout.active_perspective(),
            Some(PerspectiveId::new("view"))
        );
        assert!(layout.center.is_empty());
        assert!(
            !layout
                .dock
                .iter_all_tabs()
                .any(|(_, tab)| *tab == TabId::Singleton(PanelId("late_center")))
        );
        assert!(layout.panels.contains_key(&PanelId("late_center")));
    }

    struct TestPerspective {
        id: PerspectiveId,
        title: &'static str,
        marker: PanelId,
    }

    impl Perspective for TestPerspective {
        fn id(&self) -> PerspectiveId {
            self.id.clone()
        }
        fn title(&self) -> String {
            self.title.to_string()
        }
        fn show_in_switcher(&self) -> bool {
            self.id != PerspectiveId::new("hidden")
        }
        fn layout(&self) -> PerspectiveLayoutPlan {
            let mut plan = PerspectiveLayoutPlan::new();
            plan.side_browser = PerspectiveSlotPlan::new().single(Some(self.marker));
            plan
        }
    }

    struct CenterPerspective {
        id: PerspectiveId,
    }

    impl Perspective for CenterPerspective {
        fn id(&self) -> PerspectiveId {
            self.id.clone()
        }

        fn title(&self) -> String {
            self.id.0.to_string()
        }

        fn layout(&self) -> PerspectiveLayoutPlan {
            let mut plan = PerspectiveLayoutPlan::new();
            plan.center = PerspectiveSlotPlan::new().tabs([PanelId("center")]);
            plan
        }
    }

    #[test]
    fn first_registered_perspective_auto_activates() {
        let mut layout = WorkbenchLayout::default();
        assert!(layout.active_perspective().is_none());

        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("a"),
            title: "A",
            marker: PanelId("panel_a"),
        });

        assert_eq!(layout.active_perspective(), Some(PerspectiveId::new("a")));
        assert_eq!(layout.side_browser, vec![PanelId("panel_a")]);
    }

    #[test]
    fn second_perspective_does_not_override_active() {
        let mut layout = WorkbenchLayout::default();
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("a"),
            title: "A",
            marker: PanelId("panel_a"),
        });
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("b"),
            title: "B",
            marker: PanelId("panel_b"),
        });

        assert_eq!(layout.active_perspective(), Some(PerspectiveId::new("a")));
        assert_eq!(layout.side_browser, vec![PanelId("panel_a")]);
    }

    #[test]
    fn hidden_perspective_stays_registered_but_is_not_a_switcher_tab() {
        let mut layout = WorkbenchLayout::default();
        for (id, marker) in [
            ("a", "panel_a"),
            ("hidden", "panel_hidden"),
            ("b", "panel_b"),
        ] {
            layout.register_perspective(TestPerspective {
                id: PerspectiveId::new(id),
                title: id,
                marker: PanelId(marker),
            });
        }

        let ids = perspective_switcher_tabs(&layout)
            .into_iter()
            .map(|(id, _, _)| id)
            .collect::<Vec<_>>();
        assert_eq!(ids, vec![PerspectiveId::new("b"), PerspectiveId::new("a")]);

        // Hiding navigation chrome must not remove the activation/API path.
        layout.activate_perspective(PerspectiveId::new("hidden"));
        assert_eq!(
            layout.active_perspective(),
            Some(PerspectiveId::new("hidden"))
        );
    }

    #[test]
    fn perspective_help_anchor_uses_the_registered_id() {
        assert_eq!(
            perspective_help_anchor(PerspectiveId::new(
                lunco_workbench_core::VIEW_PERSPECTIVE_ID,
            )),
            "menu.perspective.sandbox_view"
        );
    }

    #[test]
    fn perspective_hint_is_the_first_sentence_of_the_description() {
        assert_eq!(
            perspective_hint("Observe the running Twin. Right-drag to orbit."),
            "Observe the running Twin."
        );
        assert_eq!(perspective_hint("  Single sentence  "), "Single sentence");
        assert_eq!(
            perspective_hint("Ends with a period."),
            "Ends with a period."
        );
    }

    #[test]
    fn help_uses_registered_perspective_title_as_its_canonical_label() {
        let mut layout = WorkbenchLayout::default();
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("visible"),
            title: "Build",
            marker: PanelId("visible_panel"),
        });
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("hidden"),
            title: "Hidden",
            marker: PanelId("hidden_panel"),
        });

        assert_eq!(
            lunco_workbench_help_ui::registered_perspective_title(
                &layout,
                PerspectiveId::new("visible")
            ),
            Some("Build".to_owned())
        );
        assert_eq!(
            lunco_workbench_help_ui::registered_perspective_title(
                &layout,
                PerspectiveId::new("hidden")
            ),
            Some("Hidden".to_owned())
        );
    }

    #[test]
    fn activate_perspective_applies_preset() {
        let mut layout = WorkbenchLayout::default();
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("a"),
            title: "A",
            marker: PanelId("panel_a"),
        });
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("b"),
            title: "B",
            marker: PanelId("panel_b"),
        });

        layout.activate_perspective(PerspectiveId::new("b"));
        assert_eq!(layout.active_perspective(), Some(PerspectiveId::new("b")));
        assert_eq!(layout.side_browser, vec![PanelId("panel_b")]);
    }

    #[test]
    fn activate_unknown_perspective_is_noop() {
        let mut layout = WorkbenchLayout::default();
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("a"),
            title: "A",
            marker: PanelId("panel_a"),
        });

        layout.activate_perspective(PerspectiveId::new("ghost"));
        assert_eq!(layout.active_perspective(), Some(PerspectiveId::new("a")));
        assert_eq!(layout.side_browser, vec![PanelId("panel_a")]);
    }

    #[test]
    fn perspectives_keep_separate_docks() {
        let mut layout = WorkbenchLayout::default();
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("a"),
            title: "A",
            marker: PanelId("panel_a"),
        });
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("b"),
            title: "B",
            marker: PanelId("panel_b"),
        });
        // A is active (first-registered). Simulate a tab open only in A.
        let only_a = TabId::Singleton(PanelId("only_in_a"));
        layout.dock = DockState::new(vec![only_a]);

        // A → B: B must NOT inherit A's tab.
        layout.activate_perspective(PerspectiveId::new("b"));
        assert_eq!(layout.active_perspective(), Some(PerspectiveId::new("b")));
        assert!(
            !layout.dock.iter_all_tabs().any(|(_, t)| *t == only_a),
            "B inherited A's tab — each perspective must keep its own dock"
        );

        // B → A: A's tab must come back from the per-perspective cache.
        layout.activate_perspective(PerspectiveId::new("a"));
        assert_eq!(layout.active_perspective(), Some(PerspectiveId::new("a")));
        assert!(
            layout.dock.iter_all_tabs().any(|(_, t)| *t == only_a),
            "A's tab was not restored on return"
        );
    }

    #[test]
    fn reset_to_default_layout_drops_cached_tabs() {
        let mut layout = WorkbenchLayout::default();
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("a"),
            title: "A",
            marker: PanelId("panel_a"),
        });
        let only_a = TabId::Singleton(PanelId("only_in_a"));
        layout.dock = DockState::new(vec![only_a]);
        // Round-trip through another perspective so A's tab is cached, then
        // a reset of A must produce a clean preset, not the cached tab.
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("b"),
            title: "B",
            marker: PanelId("panel_b"),
        });
        layout.activate_perspective(PerspectiveId::new("b"));
        layout.activate_perspective(PerspectiveId::new("a"));
        assert!(layout.dock.iter_all_tabs().any(|(_, t)| *t == only_a));

        layout.reset_to_default_layout();
        assert!(
            !layout.dock.iter_all_tabs().any(|(_, t)| *t == only_a),
            "reset restored the cached tab instead of a clean preset"
        );
        assert_eq!(layout.side_browser, vec![PanelId("panel_a")]);
    }

    #[test]
    fn reset_to_default_perspective_discards_current_view_and_all_caches() {
        let mut layout = WorkbenchLayout::default();
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("a"),
            title: "A",
            marker: PanelId("panel_a"),
        });
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("b"),
            title: "B",
            marker: PanelId("panel_b"),
        });

        layout.activate_perspective(PerspectiveId::new("b"));
        layout.dock = DockState::new(vec![TabId::Singleton(PanelId("stale"))]);
        layout.activate_perspective(PerspectiveId::new("a"));
        assert_eq!(layout.active_perspective(), Some(PerspectiveId::new("a")));
        assert!(layout.dock_cache.contains_key(&PerspectiveId::new("b")));

        layout.reset_to_default_perspective();

        assert_eq!(layout.active_perspective(), Some(PerspectiveId::new("a")));
        assert!(layout.dock_cache.is_empty());
        assert!(
            !layout
                .dock
                .iter_all_tabs()
                .any(|(_, tab)| *tab == TabId::Singleton(PanelId("stale")))
        );
        assert_eq!(layout.side_browser, vec![PanelId("panel_a")]);
    }

    #[test]
    fn required_perspective_keeps_guided_presentations_in_their_authored_layout() {
        let mut layout = WorkbenchLayout::default();
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("view"),
            title: "View",
            marker: PanelId("view_panel"),
        });
        layout.register_perspective(TestPerspective {
            id: PerspectiveId::new("build"),
            title: "Build",
            marker: PanelId("build_panel"),
        });

        layout.set_required_perspective(Some("build"));
        layout.activate_perspective(PerspectiveId::new("view"));

        assert_eq!(
            layout.active_perspective(),
            Some(PerspectiveId::new("build"))
        );
        assert_eq!(layout.side_browser, [PanelId("build_panel")]);

        layout.set_required_perspective(None);
        layout.activate_perspective(PerspectiveId::new("view"));
        assert_eq!(
            layout.active_perspective(),
            Some(PerspectiveId::new("view"))
        );
    }

    /// Perspective guidance may only use a laid-out leaf that holds no tab,
    /// so it can never paint over a docked panel.
    #[test]
    fn vacant_leaf_rect_picks_the_largest_empty_leaf() {
        let rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
            egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1))
        };
        let lay_out = |dock: &mut DockState<TabId>, node: egui_dock::NodeIndex, rect| {
            if let egui_dock::Node::Leaf(leaf) = &mut dock.main_surface_mut()[node] {
                leaf.rect = rect;
            }
        };
        // egui_dock only splits off leaves that hold a tab; a leaf becomes
        // vacant when its last tab is closed.
        let vacate = |dock: &mut DockState<TabId>, node: egui_dock::NodeIndex| {
            if let egui_dock::Node::Leaf(leaf) = &mut dock.main_surface_mut()[node] {
                leaf.tabs.clear();
            }
        };

        // Panel "a" on the left with an empty leaf below it, and a wide
        // empty leaf on the right.
        let mut dock: DockState<TabId> = DockState::new(vec![TabId::Singleton(PanelId("a"))]);
        let [left, right] = dock.main_surface_mut().split_right(
            egui_dock::NodeIndex::root(),
            0.3,
            vec![TabId::Singleton(PanelId("closed-right"))],
        );
        let [panel, below] = dock.main_surface_mut().split_below(
            left,
            0.5,
            vec![TabId::Singleton(PanelId("closed-below"))],
        );
        vacate(&mut dock, right);
        vacate(&mut dock, below);
        let narrow = rect(0.0, 400.0, 300.0, 800.0);
        let wide = rect(300.0, 0.0, 1000.0, 800.0);
        lay_out(&mut dock, panel, rect(0.0, 0.0, 300.0, 400.0));
        lay_out(&mut dock, below, narrow);
        lay_out(&mut dock, right, wide);
        assert_eq!(vacant_leaf_rect(&dock), Some(wide));

        // A leaf that has not been laid out is never a work area.
        lay_out(&mut dock, right, egui::Rect::NOTHING);
        assert_eq!(vacant_leaf_rect(&dock), Some(narrow));

        // When every leaf holds a tab there is no vacant area at all.
        let mut full: DockState<TabId> = DockState::new(vec![TabId::Singleton(PanelId("a"))]);
        let [a, b] = full.main_surface_mut().split_right(
            egui_dock::NodeIndex::root(),
            0.5,
            vec![TabId::Singleton(PanelId("b"))],
        );
        lay_out(&mut full, a, rect(0.0, 0.0, 500.0, 800.0));
        lay_out(&mut full, b, wide);
        assert_eq!(vacant_leaf_rect(&full), None);
    }

    /// A NaN split fraction (egui_dock poisons the tree from inside `show`)
    /// serializes to JSON `null`, which used to fail `from_value` outright —
    /// so the user's whole dock silently reset on every launch. Build a real
    /// split, poison it, and round-trip through serde rather than asserting on
    /// a hand-written JSON literal, so this stays honest if egui_dock changes
    /// its wire format.
    #[test]
    fn nan_split_fraction_survives_a_dock_json_round_trip() {
        let mut dock: DockState<TabId> = DockState::new(vec![TabId::Singleton(PanelId("a"))]);
        dock.main_surface_mut().split_right(
            egui_dock::NodeIndex::root(),
            0.5,
            vec![TabId::Singleton(PanelId("b"))],
        );

        // Reproduce the upstream `0.0 / 0.0` poisoning.
        for (_surface, node) in dock.iter_all_nodes_mut() {
            if let egui_dock::Node::Horizontal(s) | egui_dock::Node::Vertical(s) = node {
                s.fraction = f32::NAN;
            }
        }

        let mut value = serde_json::to_value(&dock).expect("dock serializes");
        assert!(
            serde_json::from_value::<DockState<TabId>>(value.clone()).is_err(),
            "expected non-finite floats to serialize as null and fail to parse \
             — if this now succeeds, serde_json changed and the heal is dead code"
        );

        heal_non_finite_nulls(&mut value);
        let restored: DockState<TabId> =
            serde_json::from_value(value).expect("healed dock must parse");

        let fractions: Vec<f32> = restored
            .iter_all_nodes()
            .filter_map(|(_surface, node)| match node {
                egui_dock::Node::Horizontal(s) | egui_dock::Node::Vertical(s) => Some(s.fraction),
                _ => None,
            })
            .collect();
        assert!(
            !fractions.is_empty(),
            "split node did not survive the round trip"
        );
        assert!(
            fractions.iter().all(|f| (*f - 0.5).abs() < f32::EPSILON),
            "healed fractions should default to 0.5, got {fractions:?}"
        );
    }

    #[test]
    fn perspective_plan_materializes_center_tabs_in_order() {
        let mut layout = WorkbenchLayout::default();
        let mut plan = PerspectiveLayoutPlan::new();
        plan.center = PerspectiveSlotPlan::new().tabs([PanelId("a"), PanelId("b")]);
        layout.apply_perspective_plan(PerspectiveId::new("test"), plan);
        assert_eq!(layout.center, vec![PanelId("a"), PanelId("b")]);
    }

    #[test]
    fn perspective_plan_selects_the_requested_center_tab() {
        let mut layout = WorkbenchLayout::default();
        let mut plan = PerspectiveLayoutPlan::new();
        plan.center = PerspectiveSlotPlan::new().tabs([PanelId("code"), PanelId("diagram")]);
        plan.active_center_tab = Some(1);
        layout.apply_perspective_plan(PerspectiveId::new("test"), plan);
        assert_eq!(layout.active_center_tab, 1);
    }

    #[test]
    fn perspective_plan_clamps_an_out_of_range_center_tab() {
        let mut layout = WorkbenchLayout::default();
        let mut plan = PerspectiveLayoutPlan::new();
        plan.center = PerspectiveSlotPlan::new().tabs([PanelId("x")]);
        plan.active_center_tab = Some(2);
        layout.apply_perspective_plan(PerspectiveId::new("test"), plan);
        assert_eq!(layout.active_center_tab, 0);
    }
}
