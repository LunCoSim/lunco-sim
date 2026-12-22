//! Repaints every egui context when a document changes.
//!
//! `egui_dock` only paints the focused tab per pane, so a background tab that
//! views the same document does not see its new generation. A queued repaint
//! makes every context paint one more frame, in which each panel re-derives
//! what is stale. Requests within one frame coalesce.

use bevy::prelude::*;
use lunco_doc_bevy::DocumentChanged;

/// Registers the repaint observer. Add once per app.
pub struct ViewSyncPlugin;

impl Plugin for ViewSyncPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(request_repaint_on_document_change);
    }
}

fn request_repaint_on_document_change(
    _trigger: On<DocumentChanged>,
    mut contexts: Query<&mut bevy_egui::EguiContext>,
) {
    for mut context in &mut contexts {
        context.get_mut().request_repaint();
    }
}
