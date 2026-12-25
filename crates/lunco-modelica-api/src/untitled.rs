//! Untitled Modelica models. `CreateNewScratchModel` allocates one in the
//! document registry and announces it with [`ScratchModelCreated`], which a
//! workbench answers by listing the model and opening its tab.
//!
//! The command acts on the document registry, so it runs in the World that
//! owns it; the announcement reaches the window's workbench in feed order,
//! after the document it names.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{
    ActiveCommandId, Command, CommandOutcome, CommandResults, on_command, register_commands,
};
use lunco_doc::DocumentId;
use lunco_doc_bevy::NewDocument;
use lunco_twin::{DocumentKindId, DocumentKindMeta, DocumentKindRegistry};

use crate::ModelicaDocuments;

/// Create a new untitled Modelica model.
///
/// Both fields default to `None` for the plain "New model" entry points
/// (File ▸ New, the package browser, the welcome screen). The URL-share
/// loader supplies `source` and `name`. The result carries the allocated
/// `doc_id`.
#[Command(default, simulation)]
pub struct CreateNewScratchModel {
    /// Initial source. `None` → a minimal `model <name> end <name>;` stub.
    pub source: Option<String>,
    /// Display name, made unique among the untitled documents.
    /// `None` → the model name parsed from `source`, else "Untitled".
    pub name: Option<String>,
}

/// [`CreateNewScratchModel`] allocated `doc` under the display name `name`;
/// `requested` is the name the command asked for, before it was made unique.
#[derive(Event, Clone, Debug)]
pub struct ScratchModelCreated {
    pub doc: DocumentId,
    pub name: String,
    pub requested: Option<String>,
}

/// Append `suffix` to a Modelica identifier, inside the quotes of a quoted
/// identifier (`'Part Name'` + `Copy` → `'Part NameCopy'`).
pub fn modelica_name_with_suffix(name: &str, suffix: &str) -> String {
    match name
        .strip_prefix('\'')
        .and_then(|_| name.strip_suffix('\''))
    {
        Some(prefix) => format!("{prefix}{suffix}'"),
        None => format!("{name}{suffix}"),
    }
}

/// `base`, or `base` with the first free numeric suffix (`Base2`, `Base3`, …)
/// when an untitled document already uses the name.
fn unique_untitled_name(registry: &ModelicaDocuments, base: &str) -> String {
    let taken: std::collections::HashSet<String> = registry
        .docs()
        .map(|(_, host)| host.document().origin())
        .filter(|origin| origin.is_untitled())
        .map(|origin| origin.display_name())
        .collect();
    let mut name = base.to_owned();
    let mut n: u32 = 2;
    while taken.contains(&name) {
        name = modelica_name_with_suffix(base, &n.to_string());
        n += 1;
    }
    name
}

#[on_command(CreateNewScratchModel)]
pub fn on_create_new_scratch_model(
    trigger: On<CreateNewScratchModel>,
    mut registry: ResMut<ModelicaDocuments>,
    mut workspace: Option<ResMut<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let request = trigger.event();
    let base = request
        .name
        .clone()
        .or_else(|| {
            request
                .source
                .as_deref()
                .and_then(lunco_modelica_ast::ast_extract::extract_model_name)
        })
        .unwrap_or_else(|| "Untitled".to_owned());
    let name = unique_untitled_name(&registry, &base);
    let source = request
        .source
        .clone()
        .unwrap_or_else(|| format!("model {name}\nend {name};\n"));
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let doc = lunco_modelica_core::doc_ops::allocate_scratch_document(
        &mut registry,
        workspace.as_deref_mut().map(|workspace| &mut workspace.0),
        replication.as_ref(),
        source,
        name.clone(),
    );
    commands.trigger(ScratchModelCreated {
        doc,
        name,
        requested: request.name.clone(),
    });
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({ "doc_id": doc.raw() }),
    ))
}

/// The Modelica kind of the generic `NewDocument`.
#[on_command(NewDocument)]
pub fn on_new_modelica_document(
    trigger: On<NewDocument>,
    active: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
    mut commands: Commands,
) {
    if trigger.event().kind == "modelica" {
        // The created model's result is this command's result.
        if let Some(id) = active.get() {
            results.insert(id, CommandOutcome::Pending);
        }
        let active = active.clone();
        commands.queue(move |world: &mut World| {
            lunco_api::executor::trigger_command_with_context(
                world,
                CreateNewScratchModel::default(),
                active,
                None,
            );
        });
    }
}

register_commands!(on_create_new_scratch_model, on_new_modelica_document);

/// Registers the Modelica document kind, [`CreateNewScratchModel`] and the
/// Modelica `NewDocument`.
pub struct UntitledModelCommandsPlugin;

impl Plugin for UntitledModelCommandsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DocumentKindRegistry>();
        app.world_mut()
            .resource_mut::<DocumentKindRegistry>()
            .register(
                DocumentKindId::new("modelica"),
                DocumentKindMeta {
                    display_name: "Modelica Model".into(),
                    extensions: vec!["mo"],
                    can_create_new: true,
                    default_filename: Some("NewModel.mo"),
                    uri_scheme: Some("modelica"),
                    manifest_section: Some("modelica"),
                },
            );
        register_all_commands(app);
    }
}
