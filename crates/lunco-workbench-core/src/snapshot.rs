//! Read-only workbench state published by the concrete shell.

use bevy::prelude::Resource;

use crate::{PanelId, PerspectiveId, TabId};

/// Shell-independent view of the current workbench layout.
///
/// The concrete docking shell remains the source of truth. It publishes this
/// snapshot for domain systems that need layout facts without depending on
/// `egui_dock` or the shell's persistence/rendering implementation.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkbenchSnapshot {
    active_perspective: Option<PerspectiveId>,
    focused_tab: Option<TabId>,
    tabs: Vec<TabId>,
    visible_tabs: Vec<TabId>,
    visible_panels: Vec<PanelId>,
    registered_perspectives: Vec<PerspectiveId>,
    docked_panels: Vec<PanelId>,
}

/// The perspective that shows a floating scene window with this owner.
pub fn scene_window_perspective(owner: Option<&PerspectiveId>) -> &str {
    owner.map_or(crate::VIEW_PERSPECTIVE_ID, PerspectiveId::as_str)
}

impl WorkbenchSnapshot {
    /// Record a perspective registered by the concrete shell.
    ///
    /// Registration happens while plugins are being built, before the first
    /// shell update can publish a complete snapshot. Keeping this small
    /// registration seam here lets data-driven callers validate authored
    /// perspective ids at their launch boundary without reading the shell's
    /// dock resource.
    pub fn register_perspective(&mut self, id: PerspectiveId) {
        if !self.registered_perspectives.contains(&id) {
            self.registered_perspectives.push(id);
        }
    }

    /// Name a registered perspective, or say why it cannot own a scene window.
    pub fn registered_perspective(&self, id: &str) -> Result<PerspectiveId, String> {
        let perspective = PerspectiveId::new(id);
        if self.has_perspective(perspective.clone()) {
            Ok(perspective)
        } else {
            Err(format!("no registered perspective `{id}`"))
        }
    }

    /// Whether the active perspective shows a floating scene window with this
    /// owner. A window without an owner belongs to the View perspective.
    pub fn shows_scene_window(&self, owner: Option<&PerspectiveId>) -> bool {
        self.active_perspective
            .as_ref()
            .is_some_and(|active| active.as_str() == scene_window_perspective(owner))
    }

    /// Publish a new snapshot from the concrete shell.
    pub fn replace(
        &mut self,
        active_perspective: Option<PerspectiveId>,
        focused_tab: Option<TabId>,
        tabs: Vec<TabId>,
        visible_tabs: Vec<TabId>,
        visible_panels: Vec<PanelId>,
        registered_perspectives: Vec<PerspectiveId>,
        docked_panels: Vec<PanelId>,
    ) {
        self.active_perspective = active_perspective;
        self.focused_tab = focused_tab;
        self.tabs = tabs;
        self.visible_tabs = visible_tabs;
        self.visible_panels = visible_panels;
        self.registered_perspectives = registered_perspectives;
        self.docked_panels = docked_panels;
    }

    /// Compare the canonical layout inputs without allocating a replacement
    /// snapshot. The visible-panel and docked-panel lists are derived from the
    /// ordered visible-tab and tab iterators by the shell's publisher.
    pub fn matches_layout_projection(
        &self,
        active_perspective: Option<PerspectiveId>,
        focused_tab: Option<TabId>,
        tabs: impl IntoIterator<Item = TabId>,
        visible_tabs: impl IntoIterator<Item = (TabId, PanelId)>,
        registered_perspectives: impl IntoIterator<Item = PerspectiveId>,
    ) -> bool {
        self.active_perspective == active_perspective
            && self.focused_tab == focused_tab
            && self.tabs.iter().copied().eq(tabs)
            && self.visible_tabs.len() == self.visible_panels.len()
            && self
                .visible_tabs
                .iter()
                .copied()
                .zip(self.visible_panels.iter().copied())
                .eq(visible_tabs)
            && self.docked_panels_match_tabs()
            && self
                .registered_perspectives
                .iter()
                .cloned()
                .eq(registered_perspectives)
    }

    fn docked_panels_match_tabs(&self) -> bool {
        let mut docked = self.docked_panels.iter().copied();
        for (index, tab) in self.tabs.iter().copied().enumerate() {
            let panel = panel_id(tab);
            if self.tabs[..index]
                .iter()
                .copied()
                .any(|previous| panel_id(previous) == panel)
            {
                continue;
            }
            if docked.next() != Some(panel) {
                return false;
            }
        }
        docked.next().is_none()
    }

    /// Return the active perspective, if one is selected.
    pub fn active_perspective(&self) -> Option<PerspectiveId> {
        self.active_perspective.clone()
    }

    /// Return the currently focused tab, if any.
    pub fn focused_tab(&self) -> Option<TabId> {
        self.focused_tab
    }

    /// Return the focused instance tab, if the focused tab is an instance.
    pub fn active_tab_instance(&self) -> Option<u64> {
        match self.focused_tab {
            Some(TabId::Instance { instance, .. }) => Some(instance),
            _ => None,
        }
    }

    /// Return all open instances of a kind in dock order.
    pub fn instances_in_order(&self, kind: PanelId) -> Vec<u64> {
        self.tabs
            .iter()
            .filter_map(|tab| match tab {
                TabId::Instance {
                    kind: tab_kind,
                    instance,
                } if *tab_kind == kind => Some(*instance),
                _ => None,
            })
            .collect()
    }

    /// Return whether a panel is currently docked.
    pub fn is_panel_docked(&self, id: PanelId) -> bool {
        self.docked_panels.contains(&id)
    }

    /// Return whether a panel is the active tab in any visible dock leaf.
    pub fn is_panel_visible(&self, id: PanelId) -> bool {
        self.visible_panels.contains(&id)
    }

    /// Return whether this exact singleton or instance tab is visible in an
    /// active dock leaf.
    pub fn is_tab_visible(&self, id: TabId) -> bool {
        self.visible_tabs.contains(&id)
    }

    /// Return all singleton and instance tabs currently visible in dock leaves.
    pub fn visible_tabs(&self) -> &[TabId] {
        &self.visible_tabs
    }

    /// Return whether a perspective is registered with the shell.
    pub fn has_perspective(&self, id: PerspectiveId) -> bool {
        self.registered_perspectives.contains(&id)
    }

    /// Return whether a perspective with the authored raw id is registered.
    pub fn has_perspective_named(&self, id: &str) -> bool {
        self.registered_perspectives
            .iter()
            .any(|registered| registered.as_str() == id)
    }
}

fn panel_id(tab: TabId) -> PanelId {
    match tab {
        TabId::Singleton(id) => id,
        TabId::Instance { kind, .. } => kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_and_layout_facts_are_exposed_without_shell_types() {
        let editor = PerspectiveId::new("editor");
        let model = PanelId("model");
        let document = TabId::instance(model, 7);
        let mut snapshot = WorkbenchSnapshot::default();

        snapshot.register_perspective(editor.clone());
        snapshot.register_perspective(editor.clone());
        assert!(snapshot.has_perspective(editor.clone()));
        assert!(snapshot.has_perspective_named("editor"));

        snapshot.replace(
            Some(editor.clone()),
            Some(document),
            vec![TabId::singleton(PanelId("browser")), document],
            vec![document],
            vec![model],
            vec![editor.clone()],
            vec![model],
        );

        assert_eq!(snapshot.active_perspective(), Some(editor));
        assert_eq!(snapshot.focused_tab(), Some(document));
        assert_eq!(snapshot.active_tab_instance(), Some(7));
        assert_eq!(snapshot.instances_in_order(model), vec![7]);
        assert!(snapshot.is_panel_docked(model));
        assert!(snapshot.is_panel_visible(model));
        assert!(snapshot.is_tab_visible(document));
        assert!(!snapshot.is_tab_visible(TabId::instance(model, 8)));
    }
}
