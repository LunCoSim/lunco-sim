//! Dock panels declared as data instead of Rust.
//!
//! An authored panel has an identity, a title and a home in the dock, and its
//! body is drawn by a retained surface that follows the panel's measured
//! [`PanelRects`](crate::viewport::PanelRects) entry. The surface owner
//! publishes the declarations and how far each body has got; the dock host
//! turns the declarations into panels that share tabs, saved layouts and
//! perspective policies with every compiled panel. Neither side names the
//! other.

use std::collections::{BTreeSet, HashMap};

use bevy::prelude::Resource;
use serde::Deserialize;

use crate::{PanelId, PanelMenuGroup, PanelSlot, PerspectiveId};

/// One dock panel whose body is drawn by a retained surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthoredPanel {
    /// Identity in the dock, in saved layouts and in perspective policies.
    pub id: PanelId,
    /// Tab title.
    pub title: String,
    /// Home slot when no perspective places the panel.
    pub slot: PanelSlot,
    /// View-menu group.
    pub menu_group: PanelMenuGroup,
    /// Perspective activated by an explicit request to focus the panel.
    pub perspective: Option<PerspectiveId>,
    /// Whether the user may close the tab.
    pub closable: bool,
}

/// How far the retained body of an authored panel has got.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AuthoredPanelBody {
    /// The surface is loading or being laid out.
    #[default]
    Preparing,
    /// Nothing presents the surface's data yet.
    AwaitingData,
    /// The surface cannot be drawn, with the reason to show in its place.
    Failed(String),
    /// The surface is on screen and owns the panel body.
    Shown,
}

/// The fill the dock paints behind the content of its tabs. The dock host
/// publishes it, and a retained panel body paints the same.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockBodyFill(pub egui::Color32);

/// Authored panels of the application and the active Twin.
#[derive(Resource, Debug, Default)]
pub struct AuthoredPanels {
    declared: Vec<AuthoredPanel>,
    revision: u64,
    resolved_for: Option<Option<u64>>,
    bodies: HashMap<PanelId, AuthoredPanelBody>,
    compiled: BTreeSet<PanelId>,
    compiled_revision: u64,
}

impl AuthoredPanels {
    /// Replace the declarations with those resolved for `twin` (`None` is the
    /// application without a Twin). An owner whose declarations are invalid
    /// still publishes, without them, so the dock does not wait forever.
    pub fn publish(&mut self, twin: Option<u64>, declared: Vec<AuthoredPanel>) {
        if self.declared != declared {
            self.bodies
                .retain(|id, _| declared.iter().any(|panel| panel.id == *id));
            self.declared = declared;
        }
        self.resolved_for = Some(twin);
        self.revision = self.revision.wrapping_add(1);
    }

    /// Current declarations in authored order.
    pub fn declared(&self) -> &[AuthoredPanel] {
        &self.declared
    }

    /// Changes with every publication.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Twin the declarations were resolved for; `None` before the
    /// first publication.
    pub fn resolved_for(&self) -> Option<Option<u64>> {
        self.resolved_for
    }

    /// State of one panel body.
    pub fn body(&self, id: PanelId) -> &AuthoredPanelBody {
        const PREPARING: &AuthoredPanelBody = &AuthoredPanelBody::Preparing;
        self.bodies.get(&id).unwrap_or(PREPARING)
    }

    /// Publish the state of one panel body; returns whether it changed.
    pub fn set_body(&mut self, id: PanelId, body: AuthoredPanelBody) -> bool {
        if *self.body(id) == body {
            return false;
        }
        self.bodies.insert(id, body);
        true
    }

    /// Panel ids owned by compiled panels, which a declaration cannot take.
    pub fn compiled(&self) -> &BTreeSet<PanelId> {
        &self.compiled
    }

    /// Published by the dock host after it registers compiled panels.
    pub fn set_compiled(&mut self, compiled: BTreeSet<PanelId>) {
        self.compiled = compiled;
        self.compiled_revision = self.compiled_revision.wrapping_add(1);
    }

    /// Changes whenever the set of compiled ids does.
    pub fn compiled_revision(&self) -> u64 {
        self.compiled_revision
    }
}

impl<'de> Deserialize<'de> for PanelSlot {
    /// Slot names as perspective policies write them.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Slot {
            Left,
            Center,
            Right,
            RightBottom,
            Bottom,
            Hidden,
        }
        Ok(match Slot::deserialize(deserializer)? {
            Slot::Left => Self::SideBrowser,
            Slot::Center => Self::Center,
            Slot::Right => Self::RightInspector,
            Slot::RightBottom => Self::RightInspectorBottom,
            Slot::Bottom => Self::Bottom,
            Slot::Hidden => Self::Hidden,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(id: &str) -> AuthoredPanel {
        AuthoredPanel {
            id: PanelId::intern(id),
            title: id.to_owned(),
            slot: PanelSlot::RightInspector,
            menu_group: PanelMenuGroup::Other,
            perspective: None,
            closable: true,
        }
    }

    #[test]
    fn a_withdrawn_panel_leaves_no_body_state_for_its_successor() {
        let id = PanelId::intern("notes");
        let mut panels = AuthoredPanels::default();
        panels.publish(Some(1), vec![panel("notes")]);
        assert!(panels.set_body(id, AuthoredPanelBody::Shown));
        assert!(!panels.set_body(id, AuthoredPanelBody::Shown));

        panels.publish(Some(2), Vec::new());
        assert_eq!(panels.resolved_for(), Some(Some(2)));
        assert_eq!(panels.body(id), &AuthoredPanelBody::Preparing);
    }

    #[test]
    fn interned_ids_equal_compiled_ids() {
        assert_eq!(
            PanelId::intern("workbench::viewport"),
            crate::viewport::VIEWPORT_PANEL_ID
        );
    }
}
