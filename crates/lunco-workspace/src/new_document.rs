//! Which document kind a `NewDocument` creates.
//!
//! The document's own domain crate creates it. This module resolves the empty
//! kind to the default one and refuses a kind no loaded domain can create, so
//! every `NewDocument` reaches a terminal result.

use bevy::prelude::*;
use lunco_command_contracts::Reject;
use lunco_core::{ActiveCommandId, CommandOutcome, CommandResults, on_command, register_commands};
use lunco_doc_bevy::NewDocument;
use lunco_twin::{DocumentKindId, DocumentKindRegistry};

pub(crate) fn build(app: &mut App) {
    app.init_resource::<DocumentKindRegistry>();
    register_all_commands(app);
}

register_commands!(on_new_document);

#[on_command(NewDocument)]
fn on_new_document(
    trigger: On<NewDocument>,
    kinds: Res<DocumentKindRegistry>,
    active: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
    mut commands: Commands,
) {
    let kind = &trigger.event().kind;
    let creatable = kinds.creatable();
    let refusal = if kind.is_empty() {
        // The order File → New shows, so the default is its first entry.
        if let Some((id, _)) = creatable.first() {
            let event = NewDocument {
                kind: id.as_str().to_owned(),
            };
            let active = active.clone();
            // The resolved kind's own domain records the result.
            if let Some(id) = active.get() {
                results.insert(id, CommandOutcome::Pending);
            }
            commands.queue(move |world: &mut World| {
                let previous =
                    std::mem::replace(&mut *world.resource_mut::<ActiveCommandId>(), active);
                world.trigger(event);
                *world.resource_mut::<ActiveCommandId>() = previous;
            });
            return;
        }
        "no loaded document kind can be created".to_owned()
    } else if creatable
        .iter()
        .any(|(id, _)| **id == DocumentKindId::new(kind))
    {
        return;
    } else {
        let known: Vec<_> = creatable.iter().map(|(id, _)| id.as_str()).collect();
        format!(
            "cannot create a `{kind}` document; the kinds are: {}",
            known.join(", ")
        )
    };
    warn!("[NewDocument] {refusal}");
    if let Some(id) = active.get() {
        results.insert(id, CommandOutcome::Rejected(Reject::InvalidOp(refusal)));
    }
}
