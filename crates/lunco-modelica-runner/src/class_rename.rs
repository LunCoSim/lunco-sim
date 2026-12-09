//! Class renames applied to the simulation's own Modelica state.
//!
//! A rename edits a Modelica document; the live participants compiled from
//! it and the experiments that run its classes belong to the simulation, so
//! the simulation follows the rename in its own World. Editor state (tabs,
//! drafts) follows it in the window that shows it.

use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_doc_bevy::{DocumentChanged, DocumentRegistry};
use lunco_experiments::{ExperimentRegistry, ModelRef};
use lunco_modelica_document::{ModelicaChange, ModelicaDocument};
use lunco_modelica_runtime::ModelicaModel;
use std::collections::HashMap;

/// The newest change index of each document this owner has applied.
#[derive(Resource, Default)]
pub(crate) struct ClassRenameCursor(HashMap<DocumentId, u64>);

/// Keep the participants of a document and its experiments naming the class
/// they run after a rename. A running solver session keys off the class
/// definition, not this name, so it continues uninterrupted.
pub(crate) fn follow_class_renames(
    trigger: On<DocumentChanged>,
    documents: Option<Res<DocumentRegistry<ModelicaDocument>>>,
    mut cursor: ResMut<ClassRenameCursor>,
    mut experiments: ResMut<ExperimentRegistry>,
    mut models: Query<&mut ModelicaModel>,
) {
    let doc = trigger.event().doc;
    let Some(host) = documents
        .as_deref()
        .and_then(|documents| documents.host(doc))
    else {
        return;
    };
    let document = host.document();
    let last_seen = cursor.0.get(&doc).copied().unwrap_or(0);
    let mut newest = last_seen;
    let mut renames = Vec::new();
    match document.changes_since(last_seen) {
        Some(changes) => {
            for (index, change) in changes {
                newest = newest.max(*index);
                if let ModelicaChange::ClassRenamed { old, new } = change {
                    renames.push((old.clone(), new.clone()));
                }
            }
        }
        // The retention ring rolled past the cursor, so it holds no complete
        // record of the renames in between: re-anchor at the newest change.
        None => {
            let resident = document
                .changes_since(document.earliest_retained_generation().saturating_sub(1))
                .into_iter()
                .flatten();
            newest = resident.map(|(index, _)| *index).max().unwrap_or(newest);
        }
    }
    cursor.0.insert(doc, newest);
    let twin = lunco_modelica_core::sim_target::twin_id_for_doc(doc);
    for (old, new) in renames {
        let experiments_renamed =
            experiments.rename_model_ref(&twin, &ModelRef(old.clone()), &ModelRef(new.clone()));
        let mut participants_renamed = 0usize;
        for mut model in &mut models {
            if model.document == doc && model.model_name == old {
                model.model_name = new.clone();
                participants_renamed += 1;
            }
        }
        info!(
            "[modelica] class {old} renamed to {new}: {participants_renamed} participant(s), \
             {experiments_renamed} experiment(s)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rename_follows_into_participants_of_the_same_document() {
        let mut app = App::new();
        app.init_resource::<DocumentRegistry<ModelicaDocument>>()
            .init_resource::<ExperimentRegistry>()
            .init_resource::<ClassRenameCursor>()
            .add_observer(follow_class_renames);
        let (doc, other) = {
            let mut documents = app
                .world_mut()
                .resource_mut::<DocumentRegistry<ModelicaDocument>>();
            let pair = (
                documents.allocate_untitled("model Tank end Tank;".to_owned()),
                documents.allocate_untitled("model Tank end Tank;".to_owned()),
            );
            for doc in [pair.0, pair.1] {
                documents
                    .host_mut(doc)
                    .unwrap()
                    .document_mut()
                    .refresh_ast_now();
            }
            pair
        };
        let participant = app
            .world_mut()
            .spawn(ModelicaModel {
                model_name: "Tank".into(),
                document: doc,
                ..default()
            })
            .id();
        let unrelated = app
            .world_mut()
            .spawn(ModelicaModel {
                model_name: "Tank".into(),
                document: other,
                ..default()
            })
            .id();
        {
            let mut documents = app
                .world_mut()
                .resource_mut::<DocumentRegistry<ModelicaDocument>>();
            let host = documents.host_mut(doc).expect("allocated document");
            host.apply(lunco_modelica_document::ModelicaOp::ReplaceSource {
                new: "model Reservoir end Reservoir;".into(),
            })
            .expect("the edit applies");
            host.document_mut().refresh_ast_now();
        }
        app.world_mut().trigger(DocumentChanged {
            doc,
            origin: default(),
        });
        app.world_mut().flush();
        let name = |entity| {
            app.world()
                .get::<ModelicaModel>(entity)
                .unwrap()
                .model_name
                .clone()
        };
        assert_eq!(name(participant), "Reservoir");
        assert_eq!(name(unrelated), "Tank");
    }
}
