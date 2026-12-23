//! Dock host for panels declared as data.
//!
//! [`AuthoredPanels`] carries the declarations of the application and the
//! active Twin. Each one becomes an ordinary dock panel here, so tabs, saved
//! layouts, the View menu and perspective policies treat it like any compiled
//! panel. Its body stays unpainted while the retained surface that owns it is
//! on screen; until then, and when it fails, the host says why.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_workbench_core::{
    AuthoredPanel, AuthoredPanelBody, AuthoredPanels, Panel, PanelCtx, PanelId, PanelMenuGroup,
    PanelScrollPolicy, PanelSlot, PerspectiveId,
};
use lunco_workbench_layout::WorkbenchLayout;

/// Declarations currently registered in the dock.
#[derive(Resource, Default)]
pub(crate) struct AuthoredPanelHosts {
    docked: Vec<AuthoredPanel>,
    applied_revision: Option<u64>,
    resolved_for: Option<Option<u64>>,
}

impl AuthoredPanelHosts {
    /// Whether the dock holds every panel declared for `twin`.
    pub(crate) fn ready_for(&self, twin: Option<u64>) -> bool {
        self.resolved_for == Some(twin)
    }
}

struct AuthoredPanelHost(AuthoredPanel);

impl Panel for AuthoredPanelHost {
    fn id(&self) -> PanelId {
        self.0.id
    }
    fn title(&self) -> String {
        self.0.title.clone()
    }
    fn default_slot(&self) -> PanelSlot {
        self.0.slot
    }
    fn menu_group(&self) -> PanelMenuGroup {
        self.0.menu_group
    }
    fn preferred_perspective(&self) -> Option<PerspectiveId> {
        self.0.perspective.clone()
    }
    fn visible_in_perspective(&self, perspective: PerspectiveId) -> Option<PanelSlot> {
        (self.0.perspective.as_ref() == Some(&perspective)).then_some(self.0.slot)
    }
    fn closable(&self) -> bool {
        self.0.closable
    }
    fn can_float(&self) -> bool {
        false
    }
    fn scroll_policy(&self) -> PanelScrollPolicy {
        PanelScrollPolicy::SelfManaged
    }
    fn shows_retained_body(&self, world: &World) -> bool {
        world
            .get_resource::<AuthoredPanels>()
            .is_some_and(|panels| *panels.body(self.0.id) == AuthoredPanelBody::Shown)
    }
    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx) {
        let Some(panels) = ctx.resource::<AuthoredPanels>() else {
            return;
        };
        if ui.layer_id().order != egui::Order::Background {
            ui.weak("Dock this panel to show it.");
            return;
        }
        let tokens = ctx
            .resource::<lunco_theme::Theme>()
            .map(|theme| &theme.tokens);
        let (text, color) = match panels.body(self.0.id) {
            AuthoredPanelBody::Preparing | AuthoredPanelBody::Shown => return,
            AuthoredPanelBody::AwaitingData => (
                "Waiting for data".to_owned(),
                tokens.map(|tokens| tokens.text_subdued),
            ),
            AuthoredPanelBody::Failed(reason) => {
                (reason.clone(), tokens.map(|tokens| tokens.error))
            }
        };
        ctx.panel_content_frame().show(ui, |ui| {
            ui.colored_label(color.unwrap_or(ui.visuals().text_color()), text);
        });
    }
}

/// Tell retained panel bodies which fill the dock paints behind its tabs.
pub(crate) fn publish_body_fill(
    mut commands: Commands,
    theme: Option<Res<lunco_theme::Theme>>,
    appearance: Res<crate::WorkbenchAppearanceSettings>,
    published: Option<Res<lunco_workbench_core::DockBodyFill>>,
) {
    let Some(theme) = theme else {
        return;
    };
    if published.is_some() && !theme.is_changed() && !appearance.is_changed() {
        return;
    }
    let fill = lunco_workbench_core::DockBodyFill(crate::panel_surface_fill(
        &theme,
        appearance.translucent_tab_content,
    ));
    if published.as_deref() != Some(&fill) {
        commands.insert_resource(fill);
    }
}

/// Bring the dock in line with the published declarations. Runs after compiled
/// panels register, so the surface owner can refuse a declaration that takes a
/// compiled panel's id.
pub(crate) fn reconcile(
    authored: Option<ResMut<AuthoredPanels>>,
    mut layout: ResMut<WorkbenchLayout>,
    mut hosts: ResMut<AuthoredPanelHosts>,
    repaint: Option<Res<crate::UiRepaint>>,
) {
    let Some(mut authored) = authored else {
        return;
    };
    if authored.is_changed()
        && let Some(repaint) = repaint
    {
        repaint.request();
    }
    let compiled = layout.panels.len() - hosts.docked.len();
    if compiled != authored.compiled().len() {
        let ids = layout
            .panels
            .keys()
            .filter(|id| !hosts.docked.iter().any(|panel| panel.id == **id))
            .copied()
            .collect();
        authored.set_compiled(ids);
    }
    if hosts.applied_revision == Some(authored.revision()) {
        return;
    }
    hosts.applied_revision = Some(authored.revision());
    hosts.resolved_for = authored.resolved_for();
    let declared = authored.declared().to_vec();
    if declared == hosts.docked {
        return;
    }
    for retired in &hosts.docked {
        if !declared.iter().any(|panel| panel.id == retired.id) {
            layout.unregister_panel(retired.id);
        }
    }
    for panel in &declared {
        if !hosts.docked.contains(panel) {
            layout.register_authored_panel(Box::new(AuthoredPanelHost(panel.clone())));
        }
    }
    hosts.docked = declared;
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_workbench_core::TabId;

    struct Compiled;
    impl Panel for Compiled {
        fn id(&self) -> PanelId {
            PanelId("compiled")
        }
        fn title(&self) -> String {
            "Compiled".into()
        }
        fn default_slot(&self) -> PanelSlot {
            PanelSlot::Center
        }
        fn render(&mut self, _: &mut egui::Ui, _: &mut PanelCtx) {}
    }

    fn declared(id: &str, title: &str) -> AuthoredPanel {
        AuthoredPanel {
            id: PanelId::intern(id),
            title: title.into(),
            slot: PanelSlot::RightInspector,
            menu_group: PanelMenuGroup::Analysis,
            perspective: None,
            closable: true,
        }
    }

    #[test]
    fn declarations_dock_beside_compiled_panels_and_retire_with_their_owner() {
        let mut app = App::new();
        app.init_resource::<WorkbenchLayout>()
            .init_resource::<AuthoredPanels>()
            .init_resource::<AuthoredPanelHosts>()
            .add_systems(Update, reconcile);
        app.world_mut()
            .resource_mut::<WorkbenchLayout>()
            .register(Compiled);
        app.update();
        let world = app.world_mut();
        assert!(
            world
                .resource::<AuthoredPanels>()
                .compiled()
                .contains(&PanelId("compiled"))
        );
        assert!(!world.resource::<AuthoredPanelHosts>().ready_for(None));

        world
            .resource_mut::<AuthoredPanels>()
            .publish(Some(4), vec![declared("notes", "Notes")]);
        app.update();
        let world = app.world();
        assert!(world.resource::<AuthoredPanelHosts>().ready_for(Some(4)));
        let layout = world.resource::<WorkbenchLayout>();
        let notes = PanelId::intern("notes");
        for id in [notes, PanelId("compiled")] {
            assert!(layout.dock.find_tab(&TabId::Singleton(id)).is_some());
        }
        assert_eq!(world.resource::<AuthoredPanels>().compiled().len(), 1);

        app.world_mut()
            .resource_mut::<AuthoredPanels>()
            .publish(None, Vec::new());
        app.update();
        let layout = app.world().resource::<WorkbenchLayout>();
        assert!(!layout.panels.contains_key(&notes));
        assert!(layout.dock.find_tab(&TabId::Singleton(notes)).is_none());
        assert!(layout.panels.contains_key(&PanelId("compiled")));
    }
}
