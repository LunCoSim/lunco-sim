//! Perspective-based help system.
//!
//! Human-authored quick-reference for each [`Perspective`]: title,
//! description, keyboard shortcuts, mouse interactions, shown in a dialog of
//! [`lunco_ui::modal`] as a transient "what can I do here".
//!
//! The shell reads the live perspective registry for Help navigation. This
//! package describes its task and the optional owner-authored controls.

use std::sync::Arc;

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_ui::modal::{ModalBody, ModalButton, ModalId, ModalQueue, ModalRequest};
use lunco_ui::property_panel::Rows;
use lunco_workbench_core::{PanelCtx, PerspectiveId};
use lunco_workbench_layout::WorkbenchLayout;
use std::collections::HashMap;

/// A single keyboard shortcut entry.
#[derive(Debug, Clone, Default)]
pub struct HelpShortcut {
    /// The key combination (e.g. "Ctrl+S", "F5").
    pub keys: &'static str,
    /// What it does.
    pub description: &'static str,
}

/// A single mouse interaction entry.
#[derive(Debug, Clone, Default)]
pub struct HelpMouse {
    /// The input action (e.g. "Right Drag", "Scroll").
    pub interaction: &'static str,
    /// What it does.
    pub description: &'static str,
}

/// A runtime-produced group of help rows. Domains publish these into the
/// workbench rather than adding a bespoke help panel; for example, control
/// surfaces can show the ports of the entity currently held by this session.
#[derive(Debug, Clone, Default)]
pub struct LiveHelpSection {
    /// Heading shown above this group of rows.
    pub title: String,
    /// `(shortcut-or-port, explanation)` rows in display order.
    pub rows: Vec<(String, String)>,
}

/// Runtime help supplements keyed by perspective.
#[derive(Resource, Default)]
pub struct LiveHelpSections {
    entries: HashMap<PerspectiveId, Vec<LiveHelpSection>>,
}

impl LiveHelpSections {
    /// Replace the live help groups published for one perspective.
    pub fn set(&mut self, id: PerspectiveId, sections: Vec<LiveHelpSection>) {
        self.entries.insert(id, sections);
    }

    /// Read the currently published groups for one perspective.
    pub fn get(&self, id: PerspectiveId) -> &[LiveHelpSection] {
        self.entries.get(&id).map(Vec::as_slice).unwrap_or_default()
    }
}

/// Owner-authored control reference supplementing a perspective's description.
#[derive(Debug, Clone, Default)]
pub struct PerspectiveHelp {
    /// Primary keyboard shortcuts.
    pub shortcuts: Vec<HelpShortcut>,
    /// Primary mouse interactions.
    pub mouse: Vec<HelpMouse>,
}

/// Registry of help content for all perspectives in the app.
#[derive(Resource, Default)]
pub struct PerspectiveHelpRegistry {
    pub(crate) entries: HashMap<PerspectiveId, PerspectiveHelp>,
}

impl PerspectiveHelpRegistry {
    /// Register help for a perspective.
    pub fn register(&mut self, id: PerspectiveId, help: PerspectiveHelp) {
        self.entries.insert(id, help);
    }

    /// Get help for a perspective, if any.
    pub fn get(&self, id: PerspectiveId) -> Option<&PerspectiveHelp> {
        self.entries.get(&id)
    }
}

/// The help dialog that is open.
#[derive(Resource, Default)]
pub struct HelpDialog(Option<(PerspectiveId, ModalId)>);

impl HelpDialog {
    /// The perspective it explains.
    pub fn perspective(&self) -> Option<&PerspectiveId> {
        self.0.as_ref().map(|(id, _)| id)
    }
}

/// Explain a perspective. Bound to the `workbench.help` shortcut and sent by the
/// Help and View menus.
#[lunco_core::Command(default, window)]
pub struct OpenPerspectiveHelp {
    /// Id of the perspective; empty for the active one.
    pub perspective: String,
}

#[lunco_core::on_command(OpenPerspectiveHelp)]
fn open_perspective_help(
    trigger: On<OpenPerspectiveHelp>,
    layout: Res<WorkbenchLayout>,
    mut open: ResMut<HelpDialog>,
    mut dialogs: ResMut<ModalQueue>,
) -> Result<Ack, String> {
    let wanted = trigger.perspective.trim();
    let id = if wanted.is_empty() {
        layout
            .active_perspective
            .clone()
            .ok_or("no perspective is active yet")?
    } else {
        layout
            .perspectives
            .iter()
            .map(|perspective| perspective.id())
            .find(|id| id.as_str() == wanted)
            .ok_or_else(|| format!("there is no perspective `{wanted}`"))?
    };
    let title = registered_perspective_title(&layout, id.clone())
        .ok_or("the active perspective is not registered")?;
    // Titles may start with an icon of the tab font, which dialogs do not have.
    let title = title
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .to_owned();
    if let Some((_, dialog)) = open.0.take() {
        dialogs.cancel(dialog);
    }
    let subject = id.clone();
    let dialog = dialogs.request(ModalRequest {
        title,
        body: ModalBody::Rows(Arc::new(move |rows, ctx| describe(rows, ctx, &subject))),
        buttons: vec![ModalButton::Cancel("Close".into())],
    });
    open.0 = Some((id, dialog));
    Ok(Ack::new(OpId::new()))
}

fn forget_closed_dialog(mut open: ResMut<HelpDialog>, mut dialogs: ResMut<ModalQueue>) {
    if let Some((_, dialog)) = &open.0
        && dialogs.poll(*dialog).is_some()
    {
        open.0 = None;
    }
}

lunco_core::register_commands!(open_perspective_help);

/// Plugin that adds the perspective help system, registry, and dialog.
pub struct PerspectiveHelpPlugin;

impl Plugin for PerspectiveHelpPlugin {
    fn build(&self, app: &mut App) {
        register_all_commands(app);
        app.init_resource::<PerspectiveHelpRegistry>();
        app.init_resource::<HelpDialog>();
        app.init_resource::<LiveHelpSections>();
        app.add_systems(
            Update,
            forget_closed_dialog.run_if(resource_changed::<ModalQueue>),
        );
    }
}

/// Resolve a title from the live perspective registry, including perspectives
/// without a separately registered control reference.
pub fn registered_perspective_title(layout: &WorkbenchLayout, id: PerspectiveId) -> Option<String> {
    layout
        .perspectives
        .iter()
        .find(|perspective| perspective.id() == id)
        .map(|perspective| perspective.title())
}

fn describe(rows: &mut Rows, ctx: &mut PanelCtx, id: &PerspectiveId) {
    if let Some(perspective) = ctx
        .resource::<WorkbenchLayout>()
        .and_then(|layout| layout.perspectives.iter().find(|p| p.id() == *id))
    {
        rows.note(perspective.description());
    }
    let empty = PerspectiveHelp::default();
    let help = ctx
        .resource::<PerspectiveHelpRegistry>()
        .and_then(|registry| registry.get(id.clone()))
        .unwrap_or(&empty);
    let live = ctx
        .resource::<LiveHelpSections>()
        .map(|sections| sections.get(id.clone()))
        .unwrap_or_default();
    if help.shortcuts.is_empty() && help.mouse.is_empty() {
        rows.note("No shortcuts listed.");
    }
    let shortcuts = help.shortcuts.iter().map(|s| (s.keys, s.description));
    section(rows, "shortcuts", "Keyboard shortcuts", shortcuts);
    let mouse = help.mouse.iter().map(|m| (m.interaction, m.description));
    section(rows, "mouse", "Mouse", mouse);
    for (index, group) in live.iter().enumerate() {
        let entries = group.rows.iter().map(|(l, r)| (l.as_str(), r.as_str()));
        section(rows, &format!("live{index}"), &group.title, entries);
    }
}

fn section<'a>(
    rows: &mut Rows,
    id: &str,
    title: &str,
    entries: impl ExactSizeIterator<Item = (&'a str, &'a str)>,
) {
    if entries.len() == 0 || !rows.section(id, title, true) {
        return;
    }
    for (index, (keys, meaning)) in entries.enumerate() {
        rows.value(&index.to_string(), keys, meaning);
    }
}
