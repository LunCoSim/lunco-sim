//! # lunco-doc
//!
//! Document System foundation for LunCoSim.
//!
//! Defines the core traits and machinery for **canonical, mutable, observable**
//! structured artifacts — everything the user edits (Modelica models, USD
//! scenes, SysML blocks, missions) is a Document.
//!
//! This crate is **UI-free and headless-capable.** It has zero runtime
//! dependencies. Apps that need UI build `DocumentView`s on top (typically in
//! `lunco-ui`); apps that need the ECS integration wire Documents as Bevy
//! components or resources themselves.
//!
//! ## Core concepts
//!
//! - [`Document`] — a typed, mutable artifact with a unique id and generation.
//! - [`DocumentOp`] — a typed, reversible mutation.
//! - [`ForkableDocument`] — an independently editable untitled snapshot of a
//!   file-backed document.
//! - [`DocumentHost`] — holds a Document and runs the op/apply/undo/redo loop.
//! - [`DocumentError`] — the fallible-apply error type.
//! - [`crate::DocumentId`] — stable identifier for a Document.
//!
//! ## Example
//!
//! ```
//! use lunco_doc::{Document, DocumentOp, DocumentHost, DocumentError, DocumentId, Mutation};
//!
//! // Define a minimal document type:
//! struct Counter { id: DocumentId, value: i32, generation: u64 }
//!
//! #[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
//! enum CounterOp { Inc(i32) }
//! impl DocumentOp for CounterOp {}
//!
//! impl Document for Counter {
//!     type Op = CounterOp;
//!     fn id(&self) -> DocumentId { self.id }
//!     fn generation(&self) -> u64 { self.generation }
//!     fn apply(&mut self, op: CounterOp) -> Result<CounterOp, DocumentError> {
//!         let CounterOp::Inc(n) = op;
//!         self.value += n;
//!         self.generation += 1;
//!         Ok(CounterOp::Inc(-n))   // the inverse
//!     }
//! }
//!
//! let mut host = DocumentHost::new(Counter { id: DocumentId::new(1), value: 0, generation: 0 });
//! host.apply(Mutation::local(CounterOp::Inc(5))).unwrap();
//! assert_eq!(host.document().value, 5);
//! host.undo().unwrap();
//! assert_eq!(host.document().value, 0);
//! host.redo().unwrap();
//! assert_eq!(host.document().value, 5);
//! ```

use std::collections::VecDeque;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use lunco_command_contracts::{Ack, Mutation, OpId, Reject, SessionId};

// ─────────────────────────────────────────────────────────────────────────────
// Submodules: domain engine abstraction + cross-doc reference index
// ─────────────────────────────────────────────────────────────────────────────

pub mod diagnostics;
pub mod diagram_view;
pub mod domain_engine;
pub mod refindex;

pub use diagnostics::{
    DiagnosticSourceReport, DiagnosticSourceState, DiagnosticStatus, DocDiagnostics, DocStatus,
    document_status,
};
pub use domain_engine::{
    CompileState, Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, DomainEngine,
    DomainEngineError, NodeId, ResolvedRef, SymbolRef, TextRange, line_col_to_offset,
    offset_to_line_col,
};
pub use refindex::RefIndex;

// ─────────────────────────────────────────────────────────────────────────────
// SymbolPath — opaque cross-document reference
// ─────────────────────────────────────────────────────────────────────────────

/// A domain-agnostic path into a [`Document`].
///
/// Examples — each format interprets the string in its own syntax:
///
/// - Modelica: `"Rocket.engine.thrust"` (dotted qualified name)
/// - USD: `"/World/Rocket.xformOp:translate"` (prim path + attribute)
/// - SysML v2: `"Rocket::engine::thrust"` (double-colon qualified name)
///
/// `lunco-doc` treats the string as opaque. Resolution is the owning
/// Document's job via the [`Resolver`] trait. This type exists so that
/// **binding documents** (cross-format links) can store
/// `(DocumentId, SymbolPath)` pairs without depending on domain crates.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct SymbolPath(String);

impl SymbolPath {
    /// Wrap a string as a symbol path. No validation — format-specific.
    pub fn new(path: impl Into<String>) -> Self {
        Self(path.into())
    }

    /// The raw path string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// True when the path is the empty string.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Display for SymbolPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for SymbolPath {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for SymbolPath {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Resolver — symbol lookup within a document
// ─────────────────────────────────────────────────────────────────────────────

/// Resolves a [`SymbolPath`] to a domain-specific handle inside one document.
///
/// Implemented by each Document type using its own AST / scene graph / model.
/// Binding documents call this to validate that both ends of a cross-document
/// link still exist after edits.
///
/// `Target` is domain-defined (e.g. an AST node handle, a USD prim path,
/// a SysML element id). Callers that only need to know whether the symbol
/// resolves can ignore the value.
pub trait Resolver {
    /// The domain-specific handle returned by a successful resolution.
    type Target;

    /// Look up `path` inside this document. Returns `None` when the symbol
    /// does not exist.
    fn resolve(&self, path: &SymbolPath) -> Option<Self::Target>;
}

// ─────────────────────────────────────────────────────────────────────────────
// DocumentId
// ─────────────────────────────────────────────────────────────────────────────

/// Stable identifier for a [`Document`].
///
/// Live documents allocate their opaque, process-wide unique handle with
/// [`DocumentId::fresh`]. File identity remains the document origin; a handle
/// must not be derived from an entity, file path, or domain-local counter.
///
/// Derives `Reflect` so commands and other reflect-aware structs can carry
/// `DocumentId` directly instead of repeating raw `u64` conversions at every
/// API boundary. `bevy_reflect` is already in our dep tree via `lunco-core`,
/// so this adds no new dependency cost.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    bevy_reflect::Reflect,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct DocumentId(pub u64);

impl DocumentId {
    /// Allocate a JS-safe live-document handle through the shared core ID
    /// generator, independent of domain and registry lifetime. Session restore
    /// remaps stored references to freshly allocated handles.
    pub fn fresh() -> Self {
        Self(lunco_id::make_id_53())
    }

    /// Construct a [`crate::DocumentId`] from a raw `u64`.
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Extract the raw `u64` value.
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// True when this id is the default / unassigned sentinel (`0`).
    pub const fn is_unassigned(self) -> bool {
        self.0 == 0
    }
}

impl fmt::Display for DocumentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DocumentId({})", self.0)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// DocumentOrigin — where a document came from + whether it can be saved
// ─────────────────────────────────────────────────────────────────────────────

/// Where a document originated, which drives save behavior +
/// UI affordances (tab title, read-only badge, Save button).
///
/// Deliberately minimal: two variants. Fancier classifications
/// (source library / bundled / third-party library / user project) are a
/// *Package Browser* concern — at the document level, all that
/// matters is "does it have a path we can write to?".
///
/// Architectural seed: when documents can come from a remote Nucleus
/// server or a URL-addressed library, a `Remote { url }` variant slots
/// in here without touching Document trait surface.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DocumentOrigin {
    /// Never written to disk; `name` is the in-session display id
    /// (e.g. `"Untitled1"`). Saving requires Save-As to bind a path.
    Untitled {
        /// Human-readable identifier (shown on the tab until saved).
        name: String,
    },
    /// Bundled example shipped inside the app binary. `filename` is
    /// the `.mo` file's name (e.g. `"AnnotatedRocketStage.mo"`) —
    /// not a filesystem path. Read-only: source comes from
    /// `include_dir!()` at compile time. Distinct from
    /// [`File`](Self::File) because there's no on-disk path to
    /// canonicalise, save to, or hand to the engine sync's
    /// filesystem-cache lookup.
    Bundled {
        /// Original `.mo` filename. Used for dedup, display, and
        /// engine-session URI synthesis.
        filename: String,
    },
    /// Backed by a filesystem path. `writable` gates the Save button
    /// so library assets stay read-only even though they have a
    /// concrete path.
    File {
        /// Canonical filesystem path (absolute preferred).
        path: PathBuf,
        /// Whether writes are permitted. `false` for library
        /// entries opened read-only.
        writable: bool,
    },
}

/// An origin that **cannot express a filesystem path**, by construction.
///
/// This is the type `DocumentRegistry::allocate` accepts, and the whole point
/// is what it *can't* say. **Identity of a file-backed document is its path**,
/// so a file-backed document may only be created through `open_file`, which
/// enforces one-document-per-path. When `allocate` took a full
/// [`DocumentOrigin`], any caller could hand it a `File` origin and mint a
/// second document for an already-open path — two tabs, two undo stacks, both
/// saving over each other. That rule used to live in review comments; now the
/// signature carries it, so a doc type added next year gets it for free.
///
/// The two legitimate path-less cases:
/// - `Untitled` — never written; needs Save-As to bind a path.
/// - `Bundled` — shipped in the binary; has a filename, but no on-disk path.
///
/// Session restore is the one caller that must reinstate a stored `File`
/// origin verbatim; it uses `DocumentRegistry::restore` and says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathlessOrigin {
    /// See [`DocumentOrigin::Untitled`].
    Untitled {
        /// Human-readable identifier (shown on the tab until saved).
        name: String,
    },
    /// See [`DocumentOrigin::Bundled`].
    Bundled {
        /// Original filename. Used for dedup, display, and URI synthesis.
        filename: String,
    },
}

impl PathlessOrigin {
    /// Shorthand for [`PathlessOrigin::Untitled`].
    pub fn untitled(name: impl Into<String>) -> Self {
        Self::Untitled { name: name.into() }
    }

    /// Shorthand for [`PathlessOrigin::Bundled`].
    pub fn bundled(filename: impl Into<String>) -> Self {
        Self::Bundled {
            filename: filename.into(),
        }
    }
}

impl From<PathlessOrigin> for DocumentOrigin {
    fn from(o: PathlessOrigin) -> Self {
        match o {
            PathlessOrigin::Untitled { name } => DocumentOrigin::Untitled { name },
            PathlessOrigin::Bundled { filename } => DocumentOrigin::Bundled { filename },
        }
    }
}

impl DocumentOrigin {
    /// Shorthand: a user-writable filesystem document.
    pub fn writable_file(path: impl Into<PathBuf>) -> Self {
        Self::File {
            path: path.into(),
            writable: true,
        }
    }

    /// Shorthand: a read-only filesystem document (library entry,
    /// bundled example).
    pub fn readonly_file(path: impl Into<PathBuf>) -> Self {
        Self::File {
            path: path.into(),
            writable: false,
        }
    }

    /// Shorthand: an in-memory untitled scratch document.
    pub fn untitled(name: impl Into<String>) -> Self {
        Self::Untitled { name: name.into() }
    }

    /// Shorthand: a bundled example doc.
    pub fn bundled(filename: impl Into<String>) -> Self {
        Self::Bundled {
            filename: filename.into(),
        }
    }

    /// Filesystem path, if any. `None` for [`Untitled`](Self::Untitled)
    /// and [`Bundled`](Self::Bundled) — neither has an on-disk path.
    pub fn canonical_path(&self) -> Option<&Path> {
        match self {
            Self::File { path, .. } => Some(path.as_path()),
            Self::Untitled { .. } | Self::Bundled { .. } => None,
        }
    }

    /// Whether this document is a bundled example.
    pub fn is_bundled(&self) -> bool {
        matches!(self, Self::Bundled { .. })
    }

    /// Whether Save may write to this origin. `false` for read-only
    /// library entries and for untitled docs without a bound path
    /// (Save-As is required for the latter).
    pub fn is_writable(&self) -> bool {
        matches!(self, Self::File { writable: true, .. })
    }

    /// Whether the document is read-only (cannot be mutated or saved
    /// in place). Includes bundled examples and read-only file
    /// origins.
    pub fn is_read_only(&self) -> bool {
        match self {
            Self::Bundled { .. } => true,
            Self::File { writable, .. } => !writable,
            Self::Untitled { .. } => false,
        }
    }

    /// Whether the document accepts mutating ops. **Different from
    /// [`is_writable`](Self::is_writable)**: Untitled docs *cannot save*
    /// without a Save-As (so `is_writable() == false`), but they
    /// absolutely *can be edited* — they are the canonical scratch
    /// surface. Read-only library origins (`File { writable: false }`)
    /// are the only kind that refuse mutations.
    ///
    /// `ModelicaDocument::apply` (and any other [`Document`] impl that
    /// wants to enforce origin-level read-only) calls this — never
    /// `is_writable`. Conflating the two silently bricks every
    /// duplicate-to-workspace flow.
    pub fn accepts_mutations(&self) -> bool {
        match self {
            Self::Untitled { .. } => true,
            Self::Bundled { .. } => false,
            Self::File { writable, .. } => *writable,
        }
    }

    /// Whether this document has never been written to disk in this
    /// session (Save-As is required before Save can work).
    pub fn is_untitled(&self) -> bool {
        matches!(self, Self::Untitled { .. })
    }

    /// Stable, unique URI identifying this document inside a compile
    /// session — the document's TRUE identity, distinct from both its
    /// human label ([`display_name`](Self::display_name)) and the
    /// qualified name of any class it defines.
    ///
    /// This is what a rumoca session keys a document by. It must be:
    /// - **stable** across recompiles of the same document (so
    ///   `update_document` replaces the slot in place rather than
    ///   registering a second copy), and
    /// - **unique** per document (so two open files never collide).
    ///
    /// It is deliberately *not* a class name: a single file can declare
    /// several top-level classes (`model A; model B;`), so the file —
    /// not any one class — is the unit rumoca dedups. Keying by class
    /// name would register the whole file twice when two of its classes
    /// are compiled, tripping the merge pass's duplicate-class guard.
    ///
    /// `File` uses its full path (not the stem — `a/Foo.mo` and
    /// `b/Foo.mo` must differ); `Bundled` its filename; `Untitled` its
    /// already-unique `Untitled-<id>` name.
    pub fn session_uri(&self) -> String {
        match self {
            Self::Untitled { name } => name.clone(),
            Self::Bundled { filename } => filename.clone(),
            Self::File { path, .. } => path.to_string_lossy().into_owned(),
        }
    }

    /// Best-effort display name — the tab title before any
    /// domain-specific overrides. File stem for `File`, the stashed
    /// `name` for `Untitled`, the filename stem for `Bundled`.
    pub fn display_name(&self) -> String {
        match self {
            Self::Untitled { name } => name.clone(),
            Self::Bundled { filename } => filename
                .strip_suffix(".mo")
                .unwrap_or(filename.as_str())
                .to_string(),
            Self::File { path, .. } => path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// DocumentError
// ─────────────────────────────────────────────────────────────────────────────

/// Error produced when applying a [`DocumentOp`] fails.
///
/// This enum is `#[non_exhaustive]` — forward-compatible with new variants
/// in future releases.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DocumentError {
    /// The operation is invalid for the current document state.
    ValidationFailed(String),
    /// The document is read-only — its origin (e.g. a source-library
    /// class or a bundled example) does not allow mutation. Callers
    /// should surface this as "duplicate to workspace first" rather
    /// than retry. The document layer is the single source of truth
    /// for this invariant; UI panels (palette, inspector, canvas) do
    /// NOT pre-check — they fire ops and observe the error.
    ReadOnly,
    /// An internal error occurred during application.
    Internal(String),
}

impl fmt::Display for DocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ValidationFailed(msg) => write!(f, "Validation failed: {}", msg),
            Self::ReadOnly => write!(f, "document is read-only — duplicate to workspace to edit"),
            Self::Internal(msg) => write!(f, "Internal error: {}", msg),
        }
    }
}

impl std::error::Error for DocumentError {}

// ─────────────────────────────────────────────────────────────────────────────
// DocumentOp
// ─────────────────────────────────────────────────────────────────────────────

/// Trait for a typed, reversible mutation to a [`Document`].
///
/// The serde bounds are part of the contract, not a convenience. An op only
/// counts as a mutation the system can *replay* if it survives a round trip:
/// journalled to disk and read back as the SAME typed op, or sent to a peer and
/// applied there. Without the bound the journal can only keep an erased
/// `serde_json::Value` — enough to render a history entry, not enough to
/// re-apply or invert one, which is what blocks collaboration and replay.
/// Requiring it here means no op type can enter the system that cannot make the
/// trip.
pub trait DocumentOp:
    Clone + fmt::Debug + Send + Sync + serde::Serialize + serde::de::DeserializeOwned + 'static
{
}

// ─────────────────────────────────────────────────────────────────────────────
// Document
// ─────────────────────────────────────────────────────────────────────────────

/// A structured, mutable, observable piece of user intent.
///
/// Every editable artifact in the Twin (Modelica models, missions, etc)
/// implements this trait.
pub trait Document: Send + Sync + 'static {
    /// The specific operation type that can mutate this document.
    type Op: DocumentOp;

    /// Stable identifier for this document.
    fn id(&self) -> DocumentId;

    /// Current generation of the document. Incremented on every change.
    fn generation(&self) -> u64;

    /// Apply an operation to the document.
    ///
    /// On success, returns the **inverse operation** which, when applied
    /// back to the resulting state, restores the document to its exact
    /// previous state.
    fn apply(&mut self, op: Self::Op) -> Result<Self::Op, DocumentError>;

    /// Apply an ordered sequence, returning one inverse per input in application order.
    ///
    /// Owners may share local preparation across operations. The caller owns
    /// the atomic candidate and discards it if any operation rejects.
    fn apply_sequence(&mut self, ops: &[Self::Op]) -> Result<Vec<Self::Op>, DocumentError> {
        ops.iter().cloned().map(|op| self.apply(op)).collect()
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// FileBacked — the identity contract
// ─────────────────────────────────────────────────────────────────────────────

/// What [`FileBacked::open_file`]-style callers did with an open request.
///
/// Exists so "already open" can't quietly mean "keep whatever's in memory":
/// every branch is a decision the caller can see and surface to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenOutcome {
    /// No document existed for this path — a fresh one was allocated.
    Allocated,
    /// Already open and clean: the base was refreshed from `source`, so the
    /// document matches disk again.
    Refreshed,
    /// Already open with UNSAVED edits — kept as-is and `source` discarded.
    /// Disk and memory now disagree; **the caller owns that conflict** and must
    /// tell the user (prompt / badge). Never resolved here: reloading would
    /// destroy work undo cannot recover.
    ///
    /// This is deliberately NOT what `SdfLayer::Reload()` does — USD's primitive
    /// discards a dirty layer's edits (the mtime check is skipped *because* it's
    /// dirty). USD leaves the policy to the app; this is that policy. Maya spells
    /// the destructive form "Revert to File" and makes the user ask for it.
    KeptDirty,
    /// Already open and clean, but `source` did not parse — the resident content
    /// was kept rather than half-applied. The file on disk is broken.
    KeptUnparsable,
}

/// Whether two paths denote the same file. Cheap comparison first; only pays for
/// `canonicalize` (which touches the filesystem) when the raw paths differ, so
/// `/a/./b.usda`, `../a/b.usda` and a symlink resolve to ONE document — the
/// split-brain (two undo stacks, two journals, racing saves onto one path) that
/// document identity exists to prevent.
pub fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        // Unreadable/missing (synthetic test paths, files that vanish) — the raw
        // comparison above was already the honest answer.
        _ => false,
    }
}

/// A [`Document`] that can be backed by a file, and therefore has an identity
/// **that is its path** and content that can diverge from disk.
///
/// Splitting this out of [`Document`] keeps purely in-memory documents free of
/// file semantics, and gives the registry the three things it needs to enforce
/// one-document-per-file without knowing any language:
///
/// * where it came from ([`origin`](Self::origin))
/// * whether memory has deliberately diverged ([`is_dirty`](Self::is_dirty))
/// * how to re-read it ([`reload_base`](Self::reload_base))
///
/// WHY THIS EXISTS. Every document type reimplemented open-by-path, and each got
/// it wrong differently: USD deduped by path but never refreshed (re-opening an
/// edited `.usda` replayed the OLD scene until an app restart), while Modelica
/// never deduped at all (opening the same `.mo` twice minted TWO documents, two
/// tabs, two undo stacks, both saving over each other). One missing concept —
/// "open a file as a document" — two opposite bugs. It lives here now, once.
pub trait FileBacked: Document + Sized {
    /// Build a document from `source` with an explicit origin.
    fn with_origin(id: DocumentId, source: String, origin: DocumentOrigin) -> Self;

    /// Where this document came from (drives save behaviour, tab title,
    /// read-only badge).
    fn origin(&self) -> &DocumentOrigin;

    /// Whether the document has unsaved changes — i.e. whether memory has
    /// **deliberately** diverged from disk. A clean document is a *cache* of the
    /// file and must never be trusted over it; a dirty one IS the truth and disk
    /// is the stale copy. Everything about reload policy follows from this.
    fn is_dirty(&self) -> bool;

    /// Mark the current in-memory state as the persisted baseline after a
    /// successful save.
    fn mark_saved(&mut self);

    /// Replace the content with `source` re-read from disk — a RE-OPEN, not an
    /// edit. Returns `false` (leaving content untouched) if `source` doesn't
    /// parse: a half-applied document is worse than a stale one.
    ///
    /// The text came FROM disk, so implementors must leave the document CLEAN.
    ///
    /// Callers go through the registry's `open_file`, which checks
    /// [`is_dirty`](Self::is_dirty) first — this silently discards unsaved edits
    /// and undo cannot bring them back.
    fn reload_base(&mut self, source: &str) -> bool;

    /// Deliberately discard local state and restore `source` as the complete
    /// document state. This is the explicit, user-confirmed counterpart to
    /// [`reload_base`](Self::reload_base): implementations with transient
    /// layers must clear those too.
    ///
    /// The default is appropriate for single-layer documents. Multi-layer
    /// documents override it so “full reset” has one unambiguous meaning.
    fn reset_to_source(&mut self, source: &str) -> bool {
        self.reload_base(source)
    }
}

/// File-backed documents that can accept immutable source preparation produced
/// away from the document owner thread.
///
/// Parsing and other source-only work may run on a worker. The registry still
/// owns path identity, dirty-document preservation, reload policy, and the
/// point where the prepared result becomes live.
pub trait PreparedFileBacked: FileBacked {
    /// Send-safe result of preparing one exact source revision.
    type PreparedSource: Send + Sync + 'static;

    /// Construct a document from prepared source and its authoritative origin.
    fn with_prepared_origin(
        id: DocumentId,
        source: Self::PreparedSource,
        origin: DocumentOrigin,
    ) -> Self;

    /// Replace a clean document's base from prepared source.
    fn reload_prepared_source(&mut self, source: Self::PreparedSource) -> bool;

    /// Replace all local state from prepared source after explicit user consent.
    fn reset_prepared_source(&mut self, source: Self::PreparedSource) -> bool;
}

/// A file-backed document that can create an independently editable,
/// untitled snapshot with a new [`DocumentId`].
///
/// A fork has not been written to a destination file, so binding it to a path
/// before Save-As would make file identity ambiguous and could create two
/// documents that save over one another. Implementations must create an
/// [`DocumentOrigin::Untitled`] origin from `name`, copy all mutable authored
/// state, and invalidate private derived state; the caller remains responsible
/// for installing the returned document in its registry and journal scope.
pub trait ForkableDocument: FileBacked + Clone {
    /// Create an editable fork with a fresh identity and untitled name.
    fn fork(&self, id: DocumentId, name: String) -> Result<Self, DocumentError>;
}

// ─────────────────────────────────────────────────────────────────────────────
// DocumentHost
// ─────────────────────────────────────────────────────────────────────────────

/// Sink for the `(forward, inverse)` op pair of every successful
/// [`apply`](DocumentHost::apply) / [`undo`](DocumentHost::undo) /
/// [`redo`](DocumentHost::redo) on a [`DocumentHost`].
///
/// This is the **auto-bridge** seam: a host with a recorder installed records
/// *every* state change — including undo and redo — with no per-domain or
/// per-call wiring. `lunco-doc` stays journal-free; the concrete recorder
/// (e.g. one that writes into the Twin journal) lives in the ECS layer and is
/// injected via [`DocumentHost::set_recorder`]. Recording is best-effort: the
/// edit has already committed to the document by the time `record` is called,
/// so a recorder must not be able to fail the edit (hence no return value).
pub trait OpRecorder<O>: Send + Sync {
    /// Record one applied edit. `forward` is the op that was applied;
    /// `inverse` is the op that would undo it (as returned by
    /// [`Document::apply`]). Undo and redo are themselves edits, so they are
    /// recorded too — the recorder cannot tell them apart, by design.
    fn record(&self, forward: &O, inverse: &O);

    /// Set the provenance for the *next* recorded edit (one shot — the
    /// recorder consumes it on the following [`record`](Self::record) and
    /// reverts to its default). Provenance is two plain strings — a `user`
    /// and a `tool` — so `lunco-doc` stays free of any journal/author type;
    /// the concrete recorder maps them onto its own author representation.
    ///
    /// Default is a no-op so recorders that don't track provenance, and the
    /// no-recorder path, pay nothing. Domain apply funnels call this (via
    /// [`DocumentHost::set_next_edit_author`]) right before each forward
    /// apply so API-, tool-, and reload-originated edits are attributed
    /// correctly instead of all collapsing to the local user.
    fn set_next_author(&self, user: &str, tool: &str) {
        let _ = (user, tool);
    }
}

/// Manager for a [`Document`] that provides undo/redo and change tracking.
///
/// Applications typically do not hold documents directly; they hold
/// a `DocumentHost` inside their own Bevy component or resource.
///
/// ## Undo / redo
///
/// - [`apply`](Self::apply) runs one document op, pushes its inverse as one
///   history group, and clears the redo stack.
/// - [`apply_group`](Self::apply_group) validates and commits several local
///   ops as one history group, so one undo reverses the complete authored
///   intent.
/// - [`fork`](Self::fork) creates a new document identity with copied history
///   and a fresh document-owned derived-state cache.
/// - [`undo`](Self::undo) applies the most recent inverse group and pushes the
///   resulting forward group onto the redo stack.
/// - [`redo`](Self::redo) applies the most recently undone forward group and
///   pushes its inverse group back onto the undo stack.
///
/// This symmetric design means undo and redo are just "apply a group" — the
/// document itself doesn't know whether an edit is forward, undo, or redo.
pub struct DocumentHost<D: Document> {
    document: D,
    undo_stack: Vec<Vec<D::Op>>,
    redo_stack: Vec<Vec<D::Op>>,
    /// Bounded ring buffer of recently-applied [`OpId`]s for
    /// idempotent replay. A duplicate op-id (same client retrying
    /// after a flaky network drop, or a wire frame redelivered) is
    /// dropped silently and reported as [`Reject::Duplicate`]. Cap
    /// of 256 is enough to absorb realistic retry windows without
    /// growing unbounded; older ids age out.
    seen_ops: VecDeque<OpId>,
    /// Optional sink that records every applied/undone/redone op pair into an
    /// external history (the Twin journal). See [`OpRecorder`]. `None` (the
    /// default) = no recording, so headless tests and journal-free apps pay
    /// nothing.
    recorder: Option<Arc<dyn OpRecorder<D::Op>>>,
    /// Undo and redo depths of the owning host, for a read-only replica of a
    /// document another World edits. A replica holds no history groups: it
    /// reports the owner's depths and refuses undo and redo.
    mirrored_history: Option<(usize, usize)>,
}

/// How many recent op-ids the dedupe ring keeps. 256 covers one to
/// two seconds of sustained edit traffic at typical user rates and
/// is well over any realistic retry window.
const SEEN_OPS_CAP: usize = 256;

impl<D: Document> DocumentHost<D> {
    /// Create a new host wrapping the given document. Undo/redo stacks
    /// start empty.
    pub fn new(document: D) -> Self {
        Self {
            document,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            seen_ops: VecDeque::with_capacity(SEEN_OPS_CAP),
            recorder: None,
            mirrored_history: None,
        }
    }

    /// A read-only replica of a document whose owning host, in another
    /// World, has `undo_depth` undo and `redo_depth` redo history groups.
    pub fn mirror(document: D, undo_depth: usize, redo_depth: usize) -> Self {
        Self {
            mirrored_history: Some((undo_depth, redo_depth)),
            ..Self::new(document)
        }
    }

    /// Create an independent host snapshot around a typed document fork.
    ///
    /// Undo/redo groups and replay ids are copied as owned values so the fork
    /// can continue from the same edit point without sharing mutable state.
    /// The recorder is deliberately not copied: a registry must install a new
    /// recorder bound to the fork's document id while retaining the one
    /// Twin-level journal as the canonical history.
    pub fn fork(&self, id: DocumentId, name: String) -> Result<Self, DocumentError>
    where
        D: ForkableDocument,
    {
        let document = self.document.fork(id, name)?;
        Ok(Self {
            document,
            undo_stack: self.undo_stack.clone(),
            redo_stack: self.redo_stack.clone(),
            seen_ops: self.seen_ops.clone(),
            recorder: None,
            mirrored_history: None,
        })
    }

    /// Install the op recorder that mirrors every apply/undo/redo into an
    /// external history. See [`OpRecorder`]. Replaces any prior recorder.
    pub fn set_recorder(&mut self, recorder: Arc<dyn OpRecorder<D::Op>>) {
        self.recorder = Some(recorder);
    }

    /// Attribute the *next* applied edit to `(user, tool)`. One shot: the
    /// recorder consumes it on the next apply and reverts to its default
    /// author. No-op when no recorder is installed. Domain apply funnels
    /// call this immediately before each forward `apply` so API / tool /
    /// reload edits are journaled under their real provenance.
    pub fn set_next_edit_author(&self, user: &str, tool: &str) {
        if let Some(rec) = &self.recorder {
            rec.set_next_author(user, tool);
        }
    }

    /// Whether a recorder is installed. Lets the ECS layer attach one exactly
    /// once per host without re-wrapping.
    pub fn has_recorder(&self) -> bool {
        self.recorder.is_some()
    }

    /// Access the wrapped document immutably. Views read through here.
    pub fn document(&self) -> &D {
        &self.document
    }

    /// Direct mutable access to the wrapped document, **bypassing** the
    /// op / undo machinery.
    ///
    /// Only the minimum is exposed because direct mutations defeat the
    /// point of the Document System — use [`apply`](Self::apply) for
    /// anything that should be undoable. The legitimate callers are
    /// bookkeeping fields that aren't part of the document's
    /// user-visible state: cached layout, "last saved at generation N"
    /// markers, telemetry counters. The caller is responsible for not
    /// touching fields that should flow through ops.
    pub fn document_mut(&mut self) -> &mut D {
        &mut self.document
    }

    /// The document's current generation. See [`Document::generation`].
    pub fn generation(&self) -> u64 {
        self.document.generation()
    }

    /// Apply a mutation envelope. The single entry point for forward
    /// edits: dedupes by [`OpId`] (silently absorbed as
    /// [`Reject::Duplicate`]) and validates `parent_gen` when the
    /// caller supplies one.
    ///
    /// Accepts anything `Into<Mutation<Op>>` — by default a bare
    /// `Op` converts to a fresh local envelope, so `host.apply(op)`
    /// just works. Pass an explicit `Mutation::local_against(...)`
    /// to assert a parent generation.
    ///
    /// On success returns an [`Ack`] reporting the post-apply
    /// generation. Domain-specific command data is added by the owning
    /// command handler, not by this generic document layer.
    ///
    /// On any failure the document is unchanged, the undo/redo
    /// stacks are untouched, and the op-id is **not** added to the
    /// seen-ops ring (so a retry of the same op-id can succeed once
    /// the underlying problem is fixed).
    pub fn apply<M: Into<Mutation<D::Op>>>(&mut self, mutation: M) -> Result<Ack, Reject> {
        let mutation: Mutation<D::Op> = mutation.into();
        if self.seen_ops.contains(&mutation.id) {
            return Err(Reject::Duplicate);
        }
        if let Some(parent) = mutation.parent_gen {
            let current = self.document.generation();
            if parent != current {
                return Err(Reject::StaleParent {
                    current_gen: current,
                });
            }
        }
        // Clone the forward op for the recorder *before* it's consumed by
        // `document.apply` — but only when a recorder is installed, so the
        // common (no-journal) path pays nothing.
        let forward_for_record = self.recorder.as_ref().map(|_| mutation.payload.clone());
        let inverse = match self.document.apply(mutation.payload) {
            Ok(inv) => inv,
            Err(DocumentError::ReadOnly) => return Err(Reject::ReadOnly),
            Err(DocumentError::ValidationFailed(msg)) => return Err(Reject::InvalidOp(msg)),
            Err(DocumentError::Internal(msg)) => return Err(Reject::InvalidOp(msg)),
        };
        if let (Some(rec), Some(fwd)) = (&self.recorder, &forward_for_record) {
            rec.record(fwd, &inverse);
        }
        self.undo_stack.push(vec![inverse]);
        self.redo_stack.clear();
        if self.seen_ops.len() == SEEN_OPS_CAP {
            self.seen_ops.pop_front();
        }
        self.seen_ops.push_back(mutation.id);
        let mut ack = Ack::new(mutation.id);
        ack.new_gen = Some(self.document.generation());
        Ok(ack)
    }

    /// Apply several local ops as one undo/redo group.
    ///
    /// The cloneable document is validated on a private candidate first. The
    /// live document is replaced only after every op succeeds, so a compound
    /// intent cannot leave a half-authored state. The inverses are stored in
    /// reverse order because undo must reverse the original sequence.
    ///
    /// This is intentionally a generic document primitive. Domain command
    /// handlers decide which authored intent forms a group; the document
    /// system only supplies the atomic history boundary.
    pub fn apply_group<I>(&mut self, ops: I) -> Result<Ack, Reject>
    where
        D: Clone,
        I: IntoIterator<Item = D::Op>,
    {
        self.apply_group_against(None, ops)
    }

    /// Apply several local ops as one undo/redo group, optionally requiring a
    /// specific parent generation.
    ///
    /// The generation check happens before the private candidate is built, so
    /// a stale compound edit cannot spend work or partially affect history.
    /// This is the group counterpart to [`Mutation::local_against`] and keeps
    /// optimistic UI/API edits on the same causal contract as single ops.
    pub fn apply_group_against<I>(&mut self, parent_gen: Option<u64>, ops: I) -> Result<Ack, Reject>
    where
        D: Clone,
        I: IntoIterator<Item = D::Op>,
    {
        if let Some(parent) = parent_gen {
            let current = self.document.generation();
            if parent != current {
                return Err(Reject::StaleParent {
                    current_gen: current,
                });
            }
        }
        let ops: Vec<D::Op> = ops.into_iter().collect();
        if ops.is_empty() {
            let mut ack = Ack::new(OpId::new());
            ack.new_gen = Some(self.document.generation());
            return Ok(ack);
        }
        if ops.len() == 1 {
            let op = ops.into_iter().next().expect("one operation was checked");
            let mutation = match parent_gen {
                Some(parent) => Mutation::local_against(parent, op),
                None => Mutation::local(op),
            };
            return self.apply(mutation);
        }

        let mut candidate = self.document.clone();
        let inverses = match candidate.apply_sequence(&ops) {
            Ok(inverses) => inverses,
            Err(DocumentError::ReadOnly) => return Err(Reject::ReadOnly),
            Err(DocumentError::ValidationFailed(msg)) | Err(DocumentError::Internal(msg)) => {
                return Err(Reject::InvalidOp(msg));
            }
        };

        self.document = candidate;
        if let Some(rec) = &self.recorder {
            for (forward, inverse) in ops.iter().zip(&inverses) {
                rec.record(forward, inverse);
            }
        }
        self.undo_stack.push(inverses.into_iter().rev().collect());
        self.redo_stack.clear();

        let mut ack = Ack::new(OpId::new());
        ack.new_gen = Some(self.document.generation());
        Ok(ack)
    }

    /// Apply a compound edit to the document state without adding a user
    /// undo/redo entry or recording it in the external journal.
    ///
    /// The typed operation log still advances with the document, so live
    /// projections can replay the transient view edit and later document
    /// edits keep an exact generation boundary. This is for disposable,
    /// derived presentation state; durable user intent must use
    /// [`apply_group`](Self::apply_group).
    pub fn apply_group_transient<I>(&mut self, ops: I) -> Result<Ack, Reject>
    where
        D: Clone,
        I: IntoIterator<Item = D::Op>,
    {
        let ops: Vec<D::Op> = ops.into_iter().collect();
        if ops.is_empty() {
            let mut ack = Ack::new(OpId::new());
            ack.new_gen = Some(self.document.generation());
            return Ok(ack);
        }
        if ops.len() == 1 {
            let op = ops.into_iter().next().expect("one operation was checked");
            self.document.apply(op).map_err(|error| match error {
                DocumentError::ReadOnly => Reject::ReadOnly,
                DocumentError::ValidationFailed(message) | DocumentError::Internal(message) => {
                    Reject::InvalidOp(message)
                }
            })?;
            let mut ack = Ack::new(OpId::new());
            ack.new_gen = Some(self.document.generation());
            return Ok(ack);
        }

        let mut candidate = self.document.clone();
        match candidate.apply_sequence(&ops) {
            Ok(_) => {}
            Err(DocumentError::ReadOnly) => return Err(Reject::ReadOnly),
            Err(DocumentError::ValidationFailed(msg)) | Err(DocumentError::Internal(msg)) => {
                return Err(Reject::InvalidOp(msg));
            }
        }
        self.document = candidate;

        let mut ack = Ack::new(OpId::new());
        ack.new_gen = Some(self.document.generation());
        Ok(ack)
    }

    /// Apply a history group to the live document, rolling back already
    /// applied members if a later member rejects. The returned pairs are in
    /// application order and are recorded only after the whole group commits.
    fn apply_history_group(
        &mut self,
        group: &[D::Op],
    ) -> Result<Vec<(D::Op, D::Op)>, DocumentError> {
        let mut applied = Vec::with_capacity(group.len());
        for op in group {
            match self.document.apply(op.clone()) {
                Ok(inverse) => applied.push((op.clone(), inverse)),
                Err(error) => {
                    for (_, inverse) in applied.iter().rev() {
                        if let Err(rollback_error) = self.document.apply(inverse.clone()) {
                            return Err(DocumentError::Internal(format!(
                                "history group failed ({error:?}) and rollback failed ({rollback_error:?})"
                            )));
                        }
                    }
                    return Err(error);
                }
            }
        }
        Ok(applied)
    }

    /// Undo the most recent history group. Returns `Ok(false)` if the undo
    /// stack is empty (nothing to undo), `Ok(true)` if a group was undone.
    pub fn undo(&mut self) -> Result<bool, DocumentError> {
        self.refuse_mirrored_history()?;
        // Peek first, pop only on success — a failed apply must leave the group
        // on the stack so the user can retry.
        let Some(group) = self.undo_stack.last().cloned() else {
            return Ok(false);
        };
        let applied = self.apply_history_group(&group)?;
        self.undo_stack.pop();
        if let Some(rec) = &self.recorder {
            for (forward, inverse) in &applied {
                rec.record(forward, inverse);
            }
        }
        self.redo_stack.push(
            applied
                .into_iter()
                .map(|(_, inverse)| inverse)
                .rev()
                .collect(),
        );
        Ok(true)
    }

    /// Redo the most recently undone history group. Returns `Ok(false)` if the
    /// redo stack is empty, `Ok(true)` if a group was redone.
    pub fn redo(&mut self) -> Result<bool, DocumentError> {
        self.refuse_mirrored_history()?;
        // Peek first, pop only on success — mirrors `undo`.
        let Some(group) = self.redo_stack.last().cloned() else {
            return Ok(false);
        };
        let applied = self.apply_history_group(&group)?;
        self.redo_stack.pop();
        if let Some(rec) = &self.recorder {
            for (forward, inverse) in &applied {
                rec.record(forward, inverse);
            }
        }
        self.undo_stack.push(
            applied
                .into_iter()
                .map(|(_, inverse)| inverse)
                .rev()
                .collect(),
        );
        Ok(true)
    }

    /// Whether there is at least one history group available to undo.
    pub fn can_undo(&self) -> bool {
        self.undo_depth() > 0
    }

    /// Whether there is at least one history group available to redo.
    pub fn can_redo(&self) -> bool {
        self.redo_depth() > 0
    }

    /// Number of history groups on the undo stack, or the owner's for a
    /// replica.
    pub fn undo_depth(&self) -> usize {
        self.mirrored_history
            .map_or(self.undo_stack.len(), |(undo, _)| undo)
    }

    /// Number of history groups on the redo stack, or the owner's for a
    /// replica.
    pub fn redo_depth(&self) -> usize {
        self.mirrored_history
            .map_or(self.redo_stack.len(), |(_, redo)| redo)
    }

    /// A replica's history belongs to the owning World, which undoes and
    /// redoes there.
    fn refuse_mirrored_history(&self) -> Result<(), DocumentError> {
        match self.mirrored_history {
            Some(_) => Err(DocumentError::ValidationFailed(
                "a mirrored document is undone and redone in its owning World".into(),
            )),
            None => Ok(()),
        }
    }

    /// Forget undo/redo and replay ids after an explicitly destructive reset.
    /// Keeping inverses across a “discard changes” operation would let a later
    /// undo resurrect state the user asked to remove.
    pub fn discard_history(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.seen_ops.clear();
    }

    /// Consume the host and return the underlying document.
    pub fn into_document(self) -> D {
        self.document
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct TextDocument {
        id: DocumentId,
        text: String,
        generation: u64,
    }

    #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    enum TextOp {
        /// Insert `text` at byte position `pos`.
        Insert { pos: usize, text: String },
        /// Delete `len` bytes starting at byte position `pos`.
        Delete { pos: usize, len: usize },
    }

    impl DocumentOp for TextOp {}

    impl Document for TextDocument {
        type Op = TextOp;

        fn id(&self) -> DocumentId {
            self.id
        }

        fn generation(&self) -> u64 {
            self.generation
        }

        fn apply(&mut self, op: TextOp) -> Result<TextOp, DocumentError> {
            match op {
                TextOp::Insert { pos, text } => {
                    if pos > self.text.len() {
                        return Err(DocumentError::ValidationFailed(format!(
                            "Insert position {} out of bounds (len={})",
                            pos,
                            self.text.len()
                        )));
                    }
                    self.text.insert_str(pos, &text);
                    self.generation += 1;
                    Ok(TextOp::Delete {
                        pos,
                        len: text.len(),
                    })
                }
                TextOp::Delete { pos, len } => {
                    if pos + len > self.text.len() {
                        return Err(DocumentError::ValidationFailed(format!(
                            "Delete range {}..{} out of bounds (len={})",
                            pos,
                            pos + len,
                            self.text.len()
                        )));
                    }
                    let old_text = self.text[pos..pos + len].to_string();
                    self.text.replace_range(pos..pos + len, "");
                    self.generation += 1;
                    Ok(TextOp::Insert {
                        pos,
                        text: old_text,
                    })
                }
            }
        }
    }

    #[test]
    fn test_document_host_undo_redo() {
        let mut host = DocumentHost::new(TextDocument {
            id: DocumentId::new(1),
            text: "Hello".to_string(),
            generation: 0,
        });

        host.apply(Mutation::local(TextOp::Insert {
            pos: 5,
            text: " World".to_string(),
        }))
        .unwrap();
        assert_eq!(host.document().text, "Hello World");
        assert_eq!(host.generation(), 1);

        host.undo().unwrap();
        assert_eq!(host.document().text, "Hello");
        assert_eq!(host.generation(), 2);

        host.redo().unwrap();
        assert_eq!(host.document().text, "Hello World");
        assert_eq!(host.generation(), 3);
    }

    #[test]
    fn test_document_host_group_is_one_undo_redo_unit() {
        let mut host = DocumentHost::new(TextDocument {
            id: DocumentId::new(2),
            text: "Hello".to_string(),
            generation: 0,
        });

        host.apply_group([
            TextOp::Insert {
                pos: 5,
                text: " World".to_string(),
            },
            TextOp::Insert {
                pos: 11,
                text: "!".to_string(),
            },
        ])
        .unwrap();
        assert_eq!(host.document().text, "Hello World!");
        assert_eq!(host.undo_depth(), 1);
        assert_eq!(host.redo_depth(), 0);

        assert!(host.undo().unwrap());
        assert_eq!(host.document().text, "Hello");
        assert_eq!(host.undo_depth(), 0);
        assert_eq!(host.redo_depth(), 1);

        assert!(host.redo().unwrap());
        assert_eq!(host.document().text, "Hello World!");
        assert_eq!(host.undo_depth(), 1);
        assert_eq!(host.redo_depth(), 0);
    }

    #[test]
    fn single_operation_group_uses_the_document_apply_path_without_cloning() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountedDocument {
            id: DocumentId,
            generation: u64,
            clones: Arc<AtomicUsize>,
        }

        impl Clone for CountedDocument {
            fn clone(&self) -> Self {
                self.clones.fetch_add(1, Ordering::Relaxed);
                Self {
                    id: self.id,
                    generation: self.generation,
                    clones: self.clones.clone(),
                }
            }
        }

        #[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
        struct Increment;
        impl DocumentOp for Increment {}

        impl Document for CountedDocument {
            type Op = Increment;

            fn id(&self) -> DocumentId {
                self.id
            }

            fn generation(&self) -> u64 {
                self.generation
            }

            fn apply(&mut self, _op: Self::Op) -> Result<Self::Op, DocumentError> {
                self.generation += 1;
                Ok(Increment)
            }
        }

        let clones = Arc::new(AtomicUsize::new(0));
        let mut host = DocumentHost::new(CountedDocument {
            id: DocumentId::new(10),
            generation: 0,
            clones: clones.clone(),
        });

        host.apply_group_against(None, [Increment]).unwrap();

        assert_eq!(host.generation(), 1);
        assert_eq!(host.undo_depth(), 1);
        assert_eq!(clones.load(Ordering::Relaxed), 0);

        host.apply_group_transient([Increment]).unwrap();

        assert_eq!(host.generation(), 2);
        assert_eq!(host.undo_depth(), 1);
        assert_eq!(clones.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn stale_compound_parent_is_rejected_before_mutation() {
        let mut host = DocumentHost::new(TextDocument {
            id: DocumentId::new(3),
            text: "Hello".to_string(),
            generation: 0,
        });
        host.apply(TextOp::Insert {
            pos: 5,
            text: "!".to_string(),
        })
        .unwrap();

        let result = host.apply_group_against(
            Some(0),
            [TextOp::Insert {
                pos: 0,
                text: "stale ".to_string(),
            }],
        );

        assert!(matches!(
            result,
            Err(Reject::StaleParent { current_gen: 1 })
        ));
        assert_eq!(host.document().text, "Hello!");
        assert_eq!(host.generation(), 1);
        assert_eq!(host.undo_depth(), 1);
    }

    /// A3 auto-bridge: an installed [`OpRecorder`] captures the
    /// `(forward, inverse)` pair of apply **and** undo **and** redo — the
    /// single seam that journals every state change with no per-call wiring.
    #[test]
    fn test_recorder_captures_apply_undo_redo() {
        use std::sync::Mutex;

        #[derive(Default)]
        struct VecRecorder(Mutex<Vec<(TextOp, TextOp)>>);
        impl OpRecorder<TextOp> for VecRecorder {
            fn record(&self, forward: &TextOp, inverse: &TextOp) {
                self.0
                    .lock()
                    .unwrap()
                    .push((forward.clone(), inverse.clone()));
            }
        }

        let rec = Arc::new(VecRecorder::default());
        let mut host = DocumentHost::new(TextDocument {
            id: DocumentId::new(1),
            text: "Hi".to_string(),
            generation: 0,
        });
        assert!(!host.has_recorder());
        host.set_recorder(rec.clone());
        assert!(host.has_recorder());

        host.apply(Mutation::local(TextOp::Insert {
            pos: 2,
            text: "!".into(),
        }))
        .unwrap();
        host.undo().unwrap();
        host.redo().unwrap();

        let log = rec.0.lock().unwrap();
        assert_eq!(log.len(), 3, "apply + undo + redo each record one pair");
        // apply: forward Insert, inverse Delete.
        assert_eq!(
            log[0].0,
            TextOp::Insert {
                pos: 2,
                text: "!".into()
            }
        );
        assert_eq!(log[0].1, TextOp::Delete { pos: 2, len: 1 });
        // undo: forward is the inverse Delete, inverse is the re-Insert.
        assert_eq!(log[1].0, TextOp::Delete { pos: 2, len: 1 });
        assert_eq!(
            log[1].1,
            TextOp::Insert {
                pos: 2,
                text: "!".into()
            }
        );
        // redo: forward Insert again.
        assert_eq!(
            log[2].0,
            TextOp::Insert {
                pos: 2,
                text: "!".into()
            }
        );
    }

    #[test]
    fn test_fork_copies_history_but_not_recorder_or_document_state() {
        use std::sync::Mutex;

        #[derive(Default)]
        struct VecRecorder(Mutex<Vec<(TextOp, TextOp)>>);

        impl OpRecorder<TextOp> for VecRecorder {
            fn record(&self, forward: &TextOp, inverse: &TextOp) {
                self.0
                    .lock()
                    .unwrap()
                    .push((forward.clone(), inverse.clone()));
            }
        }

        #[derive(Clone)]
        struct ForkableTextDocument {
            document: TextDocument,
            origin: DocumentOrigin,
        }

        impl Document for ForkableTextDocument {
            type Op = TextOp;

            fn id(&self) -> DocumentId {
                self.document.id()
            }

            fn generation(&self) -> u64 {
                self.document.generation()
            }

            fn apply(&mut self, op: TextOp) -> Result<TextOp, DocumentError> {
                self.document.apply(op)
            }
        }

        impl FileBacked for ForkableTextDocument {
            fn with_origin(id: DocumentId, source: String, origin: DocumentOrigin) -> Self {
                Self {
                    document: TextDocument {
                        id,
                        text: source,
                        generation: 0,
                    },
                    origin,
                }
            }

            fn origin(&self) -> &DocumentOrigin {
                &self.origin
            }

            fn is_dirty(&self) -> bool {
                true
            }

            fn mark_saved(&mut self) {}

            fn reload_base(&mut self, source: &str) -> bool {
                self.document.text = source.to_string();
                self.document.generation += 1;
                true
            }
        }

        impl ForkableDocument for ForkableTextDocument {
            fn fork(&self, id: DocumentId, name: String) -> Result<Self, DocumentError> {
                let mut fork = self.clone();
                fork.document.id = id;
                fork.origin = DocumentOrigin::untitled(name);
                Ok(fork)
            }
        }

        let source_recorder = Arc::new(VecRecorder::default());
        let mut source = DocumentHost::new(ForkableTextDocument::with_origin(
            DocumentId::new(10),
            "x".into(),
            DocumentOrigin::untitled("Source.txt"),
        ));
        source.set_recorder(source_recorder.clone());
        source
            .apply(Mutation::local(TextOp::Insert {
                pos: 1,
                text: "y".into(),
            }))
            .unwrap();

        let mut fork = source.fork(DocumentId::new(11), "Fork.txt".into()).unwrap();
        assert!(
            !fork.has_recorder(),
            "the source recorder must not be shared"
        );
        assert_eq!(
            fork.undo_depth(),
            1,
            "the fork starts at the same edit point"
        );

        let fork_recorder = Arc::new(VecRecorder::default());
        fork.set_recorder(fork_recorder.clone());
        assert!(fork.undo().unwrap());
        assert_eq!(fork.document().document.text, "x");
        assert_eq!(source.document().document.text, "xy");
        assert_eq!(source.undo_depth(), 1);
        assert_eq!(fork.redo_depth(), 1);

        assert!(fork.redo().unwrap());
        assert_eq!(fork.document().document.text, "xy");
        assert_eq!(source_recorder.0.lock().unwrap().len(), 1);
        assert_eq!(fork_recorder.0.lock().unwrap().len(), 2);
    }

    #[test]
    fn test_apply_dedupes_by_op_id() {
        let mut host = DocumentHost::new(TextDocument {
            id: DocumentId::new(1),
            text: "x".to_string(),
            generation: 0,
        });
        let m = Mutation::local(TextOp::Insert {
            pos: 1,
            text: "y".to_string(),
        });
        let id = m.id;
        let ack = host.apply(m.clone()).unwrap();
        assert_eq!(ack.op_id, id);
        assert_eq!(host.document().text, "xy");
        // Replaying the same envelope is a no-op, reported as Duplicate.
        let m2 = Mutation {
            id,
            origin: SessionId::LOCAL,
            parent_gen: None,
            payload: m.payload,
        };
        match host.apply(m2) {
            Err(Reject::Duplicate) => {}
            other => panic!("expected Duplicate, got {other:?}"),
        }
        assert_eq!(host.document().text, "xy");
    }

    #[test]
    fn test_apply_validates_parent_gen() {
        let mut host = DocumentHost::new(TextDocument {
            id: DocumentId::new(1),
            text: "x".to_string(),
            generation: 0,
        });
        let stale = Mutation::local_against(
            999,
            TextOp::Insert {
                pos: 1,
                text: "y".to_string(),
            },
        );
        match host.apply(stale) {
            Err(Reject::StaleParent { current_gen }) => assert_eq!(current_gen, 0),
            other => panic!("expected StaleParent, got {other:?}"),
        }
        assert_eq!(host.document().text, "x");
    }

    #[test]
    fn test_document_id() {
        let id = DocumentId::new(42);
        assert_eq!(id.raw(), 42);
        assert_eq!(format!("{}", id), "DocumentId(42)");
    }
}
