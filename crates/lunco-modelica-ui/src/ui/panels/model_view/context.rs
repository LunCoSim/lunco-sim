//! Helpers for syncing tab state with global workspace state.

use crate::model_tabs::ModelTabs;
use crate::ui::document_context::ModelicaDocuments;
use crate::ui::workbench_state::WorkbenchState;
use bevy::prelude::*;
use lunco_doc::DocumentId;

// `drilled_class_for_doc`, `default_simulation_class`, `RunTargetOverrides`,
// and `set_run_target_for_doc` moved to the egui-free `crate::sim_default`
// module so the headless build can resolve the default simulation class.

pub fn resolve_tab_target(world: &World, instance: u64) -> (DocumentId, Option<String>) {
    if let Some(state) = world
        .get_resource::<ModelTabs>()
        .and_then(|t| t.get(instance))
    {
        return (state.doc, state.drilled_class.clone());
    }
    (DocumentId::new(instance), None)
}

pub fn resolve_tab_title(
    world: &World,
    doc: DocumentId,
    drilled_class: Option<&str>,
) -> (String, bool, bool) {
    // Generated documents carry a readable network/unit contract beside the
    // exact compiler class name. Resolve this before the ordinary document
    // origin so generated tabs never expose encoded USD paths as their title.
    if let Some(entry) = world
        .get_resource::<lunco_modelica_runtime::generated_source::GeneratedModelicaSources>()
        .and_then(|sources| sources.entries.iter().find(|entry| entry.document == doc))
    {
        let base = drilled_class
            .map(crate::ui::generated_source::class_display_name)
            .unwrap_or_else(|| {
                crate::ui::generated_source::network_display_name(&entry.network_root)
            });
        return (base, false, true);
    }

    if let Some(host) = world
        .get_resource::<ModelicaDocuments>()
        .and_then(|r| r.host(doc))
    {
        let document = host.document();
        let base = drilled_class
            .and_then(|qualified| qualified.rsplit('.').next().map(str::to_string))
            .unwrap_or_else(|| {
                // No explicit drill — title reflects the *container*
                // (file name for on-disk docs, origin slug for
                // Untitled drafts), not the inner class name.
                // Renaming the doc row updates the origin and is
                // visible immediately without touching source.
                // The inner class can be renamed separately via the
                // M-badge row → `RenameModelicaClass`.
                let raw = document.origin().display_name();
                if raw == "package" {
                    if let lunco_doc::DocumentOrigin::File { path, .. } = document.origin() {
                        if let Some(parent) = path
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|s| s.to_str())
                        {
                            return parent.to_string();
                        }
                    }
                }
                raw
            });
        return (base, document.is_dirty(), document.is_read_only());
    }

    let active_doc = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|ws| ws.active_document);
    if active_doc == Some(doc) {
        if let Some(name) = crate::ui::document_context::display_name_for(world, doc) {
            return (
                name,
                false,
                crate::ui::document_context::read_only_for(world, doc),
            );
        }
    }
    (format!("Model #{}", doc.raw()), false, false)
}

/// Make the document of the tab that is worked in the active one.
pub fn sync_active_tab_to_doc(world: &mut World, doc: DocumentId) {
    let active = world.resource::<lunco_workspace::WorkspaceResource>();
    if active.active_document != Some(doc) {
        let resident = world.resource::<ModelicaDocuments>().host(doc).is_some();
        let opening = || {
            let openings =
                world.get_resource::<crate::ui::document_openings::DocumentOpenings>()?;
            openings.drill_in_qualified(doc).map(|_| ())
        };
        if !resident && opening().is_none() {
            return;
        }
        let mut workspace = world.resource_mut::<lunco_workspace::WorkspaceResource>();
        workspace.active_document = Some(doc);
    }
    refresh_selected_entity_for(world, doc);
}

pub fn refresh_selected_entity_for(world: &mut World, doc: DocumentId) {
    let entity = world
        .resource::<ModelicaDocuments>()
        .entities_linked_to(doc)
        .into_iter()
        .next();
    if let Some(entity) = entity {
        if let Some(mut state) = world.get_resource_mut::<WorkbenchState>() {
            if state.selected_entity != Some(entity) {
                state.selected_entity = Some(entity);
            }
        }
    }
}
