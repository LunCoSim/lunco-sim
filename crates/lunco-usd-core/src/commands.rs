//! Typed USD document mutation commands.
//!
//! These are the shared command contracts for applying authored USD operations.
//! The runtime observer lives in `lunco-usd-commands`; keeping the data types here lets
//! scene and authoring packages submit USD edits without depending on the
//! aggregate runtime package.

use crate::edit_session::{UsdEditScope, UsdProposalId};
use bevy::ecs::reflect::ReflectEvent;
use bevy::prelude::{App, Reflect, Resource};
use bevy::reflect::std_traits::ReflectDefault;
use lunco_core::Command;
use lunco_doc::{DocumentId, OpenOutcome};
use lunco_twin::{DocumentKindId, DocumentKindMeta, DocumentKindRegistry};
use lunco_usd_document::document::UsdOp;
use lunco_workspace::restored::{RestoredOrigin, RestoredOwner};

/// Open an addressable USD source as an editable document without loading a scene.
#[Command(default, simulation)]
pub struct OpenUsdSourceDocument {
    /// Exact registered asset URI or native file path.
    pub source: String,
}

/// Bring back a document of an earlier session from its saved buffer under the
/// reserved identity `doc`, admitted under `owner`. `dirty` records unsaved
/// edits.
///
/// A file or bundled source that is already open keeps its one document, under
/// whatever identity it has. That document takes the saved buffer only when
/// the buffer holds unsaved edits and the open document has none. A restore
/// whose `owner` is no longer current is refused. [`UsdDocumentRestored`]
/// answers every restore with the open document or the reason there is none.
#[Command(simulation)]
pub struct RestoreUsdDocument {
    /// Identity reserved by the caller.
    pub doc: DocumentId,
    /// Saved USDA text.
    pub source: String,
    /// Where the document came from.
    pub origin: RestoredOrigin,
    /// Lifetime the document is admitted under.
    pub owner: RestoredOwner,
    /// Whether the saved text holds unsaved edits.
    pub dirty: bool,
}

/// The outcome of a [`RestoreUsdDocument`].
#[derive(bevy::prelude::Event, Clone, Debug)]
pub struct UsdDocumentRestored {
    /// Identity the command reserved.
    pub requested: DocumentId,
    /// The open document, or why there is none.
    pub result: Result<DocumentId, String>,
}

/// Write a complete USD text layer to a file, in one step.
///
/// The text is checked first: it must parse, and every layer and prim it
/// references must exist. A refused layer is not written, the file keeps its
/// earlier content, and the answer gives the reason with its line. The file's
/// folders are created. An open document of that file takes the new content,
/// and one with unsaved edits refuses the write.
///
/// The answer arrives after the file is written: `path`, `created`, `doc_id`
/// when a document has the file open, and `warnings` for problems inside the
/// layers this one references. Requests are written one after another, so a
/// layer may reference the one written just before it.
#[Command(default, simulation)]
pub struct WriteUsdLayer {
    /// Absolute file path, `file://` URI, or registered asset address such as
    /// `twin://…`, ending in `.usda` or `.usd`. A `lunco://` address must name
    /// a file that exists.
    pub path: String,
    /// The whole layer as USDA text.
    pub text: String,
}

/// Pack one scene of the active Twin, with every file it depends on and with
/// relative asset paths, into the zip archive `path` for other USD tools.
/// Empty `path` asks the windowed workbench where to save it.
#[Command(default, simulation)]
pub struct ExportScene {
    /// Twin-relative USD layer. Empty means the Twin's default scene.
    pub scene: String,
    /// Destination `.zip` file.
    pub path: String,
    /// Overwrite an existing file at `path`.
    pub replace: bool,
}

/// Apply one [`UsdOp`] to a document through the typed command bus.
///
/// The `lunco-usd-commands` runtime observes this command and routes it through the
/// document registry so undo/redo, change notification, and read-only
/// enforcement remain centralized there.
#[Command(default, simulation)]
pub struct ApplyUsdOp {
    /// Target document.
    pub doc_id: DocumentId,
    /// Generation the caller edited from. When present, the operation is
    /// rejected if the document advanced before it arrived.
    pub parent_gen: Option<u64>,
    /// Operation to apply.
    pub op: UsdOp,
}

/// Apply one authored intent consisting of several USD operations.
///
/// The `lunco-usd-commands` runtime journals this list as one undo unit and observes it
/// only after the document reaches its complete shape.
#[Command(default, simulation)]
pub struct ApplyUsdOps {
    /// Target document.
    pub doc_id: DocumentId,
    /// Generation the caller edited from. When present, the complete compound
    /// edit is rejected if the document advanced before it arrived.
    pub parent_gen: Option<u64>,
    /// Human-readable undo/journal label.
    pub label: String,
    /// Ordered primitive USD operations comprising the one intent.
    pub ops: Vec<UsdOp>,
}

/// Apply a compound USD edit to the disposable view layer rather than to user-
/// authored history. The document and typed operation log still advance, so
/// the live canonical stage receives the same ordered delta; the view layer is
/// excluded from the runtime sidecar, source save, undo/redo, and journal.
#[Command(default, simulation)]
pub struct ApplyUsdTransientOps {
    /// Target document.
    pub doc_id: DocumentId,
    /// Generation the view was derived from.
    pub parent_gen: Option<u64>,
    /// Human-readable diagnostic label.
    pub label: String,
    /// Ordered view operations.
    pub ops: Vec<UsdOp>,
}

/// Stable id for the USD document kind in the shared document registry.
pub const USD_DOCUMENT_KIND: &str = "usd";

/// Tell the application that it can create and open USD documents. The World that
/// loads them and the one that offers them to the user each need to know.
pub fn register_usd_document_kind(app: &mut App) {
    app.init_resource::<DocumentKindRegistry>()
        .world_mut()
        .resource_mut::<DocumentKindRegistry>()
        .register(
            DocumentKindId::new(USD_DOCUMENT_KIND),
            DocumentKindMeta {
                display_name: "USD Stage".into(),
                extensions: vec!["usda", "usdc", "usd"],
                can_create_new: true,
                default_filename: Some("NewStage.usda"),
                uri_scheme: Some("usd"),
                manifest_section: Some("usd"),
            },
        );
}

/// An authored explanation for an intentionally empty USD viewport, read by
/// UI or headless hosts. Failed scene transitions remain diagnostics and do
/// not replace the ordinary empty-viewport presentation.
#[derive(Resource, Default, Clone)]
pub struct EmptyViewportReason(pub Option<String>);

/// Emitted after a USD document has been admitted to the canonical document
/// registry. Presentation adapters can claim a preview and surface a
/// non-fatal reload outcome; headless consumers can ignore it.
#[derive(bevy::prelude::Event, Clone, Copy, Debug)]
pub struct UsdDocumentReady {
    /// The admitted document.
    pub doc: DocumentId,
    /// Whether the registry allocated, refreshed, or retained the document.
    pub outcome: OpenOutcome,
}

/// Return whether `path` names a supported USD file extension.
pub fn is_usd_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    matches!(
        std::path::Path::new(&lower)
            .extension()
            .and_then(|extension| extension.to_str()),
        Some("usda") | Some("usdc") | Some("usd")
    )
}

/// Prepare a typed USD edit plan for review without mutating the document.
#[Command(simulation)]
pub struct CreateUsdProposal {
    /// Document that owns the authored target.
    pub doc_id: DocumentId,
    /// Explicit source-asset, assembly, or instance-override scope.
    pub scope: UsdEditScope,
    /// Human-readable intent and eventual journal change-set label.
    pub label: String,
    /// Generation read by the proposal author.
    pub parent_gen: u64,
    /// Complete typed plan, kept out of the document until commit.
    pub ops: Vec<UsdOp>,
}

/// Review-only actions for a pending proposal.
#[derive(Debug, Clone, Copy, Reflect, serde::Serialize, serde::Deserialize)]
pub enum UsdProposalReviewAction {
    /// Keep the plan but remove it from the active review queue.
    Mute,
    /// Return a muted plan to active review.
    Unmute,
    /// Discard the plan without touching authored USD.
    Reject,
}

/// Change review state without applying any USD operation.
#[Command(simulation)]
pub struct ReviewUsdProposal {
    /// Proposal allocated by [`CreateUsdProposal`].
    pub proposal: UsdProposalId,
    /// Review decision.
    pub action: UsdProposalReviewAction,
}

/// Merge one accepted proposal through the ordinary grouped USD edit path.
#[Command(simulation)]
pub struct CommitUsdProposal {
    /// Proposal to accept and merge into its explicit document target.
    pub proposal: UsdProposalId,
}

/// Attach one source-backed simulation program to an existing USD prim.
#[Command(default, simulation)]
pub struct AttachProgram {
    /// Target USD document.
    pub doc_id: DocumentId,
    /// Complete program attachment intent.
    pub spec: crate::program::ProgramAttachSpec,
}

/// Attach one component asset to a host body as one journalled USD change set.
#[Command(default, simulation)]
pub struct AttachComponent {
    /// Target document.
    pub doc_id: DocumentId,
    /// The attachment to perform.
    pub spec: crate::attach::AttachSpec,
}

/// Remove one attached component as one atomic authored intent.
#[Command(default, simulation)]
pub struct DetachComponent {
    /// Target document.
    pub doc_id: DocumentId,
    /// Exact component attachment to remove.
    pub spec: crate::attach::DetachSpec,
}
