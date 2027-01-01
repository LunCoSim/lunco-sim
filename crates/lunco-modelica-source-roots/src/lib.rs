//! Per-library / per-package source root registry.
//!
//! Inventory of every named source root the workbench knows how to
//! load into the rumoca compile session. A "source root" is any
//! qualified-path-root segment that compiles can depend on:
//!
//! - **Disk source roots**: any library or package explicitly registered by
//!   the application or an active Twin. They are loaded from their declared
//!   path; no cache-wide discovery is performed.
//! - **Bundled examples**: top-level `.mo` files supplied by the asset
//!   library. Loaded via
//!   [`lunco_assets_runtime::models::model_source`].
//! - **Workspace files**: user-authored `.mo` files in the active
//!   workspace tree.
//!
//! ## Design intent
//!
//! Generalises the source-bundle load path so that every source the compiler
//! needs goes through one registry with one state machine.
//! Adding a fourth system library, a new bundled example, or a
//! workspace folder becomes a data change, not new plumbing.

use bevy::prelude::*;
use lunco_assets_runtime::library::LibraryLoadState;
/// State of the library's editor index, which a presentation World mirrors
/// beside [`SourceRootLoadStatus`].
pub use lunco_modelica_library::LibrarySettings;
pub use lunco_modelica_library::source_library::LibraryEditorIndexState;
#[cfg(target_arch = "wasm32")]
use lunco_modelica_runtime::source_asset::read_text_sync;
use lunco_modelica_runtime::{LoadSourceRootPayload, ModelicaChannels, ModelicaCommand};
use rumoca_compile::parsing::ast::StoredDefinition;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use web_time::Instant;

/// Per-source-root state. Mirrors the `LibraryLoadState` shape, but
/// keyed at the entry level instead of being a singleton.
#[derive(Debug, Clone)]
pub enum LoadState {
    /// Discovered, but no load attempt yet. The default for every
    /// registered root at plugin start.
    NotLoaded,
    /// A background load is in flight. `progress` is `0.0..=1.0`
    /// when the loader reports it; phases without a known total
    /// keep it at 0.0.
    Loading { progress: f32, started: Instant },
    /// Source has been installed into the rumoca session. Compiles
    /// that depend on this root can dispatch.
    Ready,
    /// Last load attempt failed. Compile gate surfaces the message
    /// to the console / status bus and lets the dependent compile
    /// fail cleanly rather than retry indefinitely.
    Failed(String),
}

/// Load phase of one source root, free of World-local data so presentation
/// Worlds can receive it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceRootLoadPhase {
    NotLoaded,
    Loading,
    Ready,
    Failed(String),
}

/// The load phase of every registered source root, published by the
/// source-root host from [`SourceRootRegistry`] whenever the registry changes.
/// The status bar presents it; a split window receives it as a mirrored
/// resource.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceRootLoadStatus(pub std::collections::BTreeMap<String, SourceRootLoadPhase>);

fn publish_source_root_load_status(
    registry: Res<SourceRootRegistry>,
    mut status: ResMut<SourceRootLoadStatus>,
) {
    let phases = registry
        .roots
        .iter()
        .map(|(id, root)| {
            let phase = match &root.state {
                LoadState::NotLoaded => SourceRootLoadPhase::NotLoaded,
                LoadState::Loading { .. } => SourceRootLoadPhase::Loading,
                LoadState::Ready => SourceRootLoadPhase::Ready,
                LoadState::Failed(error) => SourceRootLoadPhase::Failed(error.clone()),
            };
            (id.clone(), phase)
        })
        .collect();
    status.set_if_neq(SourceRootLoadStatus(phases));
}

/// How to actually fetch + install the source for one root.
///
/// The source-root loader matches on this enum to pick the correct strategy.
#[derive(Debug, Clone)]
pub enum SourceRootKind {
    /// The installed library artifact, with namespaces from its file names.
    SourceLibrary,
    /// On-disk source root explicitly registered by the application or Twin.
    Disk {
        /// Absolute path to the package root directory containing
        /// `package.mo`.
        root_dir: PathBuf,
    },
    /// Bundled example shipped inside the binary. Source bytes come
    /// from [`lunco_assets_runtime::models::model_source`]; install path is the same
    /// document-registry pipeline used when the user opens a bundled
    /// model from the package browser, but driven by the compile
    /// gate instead of a UI gesture.
    Bundled {
        /// `.mo` filename inside the runtime `models/` asset directory
        /// (e.g. `"AnnotatedRocketStage.mo"`).
        filename: String,
    },
    /// Structured Modelica package below the runtime `assets/models/<root>`.
    /// The complete package tree is loaded from the asset owner, so package
    /// members resolve by their authored `within` names like any package on
    /// a normal Modelica search path.
    BundledPackage { root: String },
    /// User `.mo` file in the active workspace. Loaded by reading
    /// the file from disk and installing the resulting document.
    /// Populated when a workspace document contributes a source root.
    WorkspaceFile {
        /// Absolute path on disk.
        path: PathBuf,
    },
    /// Source already synchronized from an untitled editor document.
    ///
    /// This is deliberately distinct from [`SourceRootKind::Bundled`]: an
    /// untitled document has no runtime asset filename and must never be sent
    /// through the bundled-model loader.
    SessionDocument { id: String },
}

/// One admitted source set. Its identity is distinct from the namespaces
/// declared by its parsed sources.
#[derive(Debug, Clone)]
pub struct SourceRoot {
    /// Stable registration identity; document and Twin sets include their owner.
    pub id: String,
    /// Parsed authored namespaces installed by the current load operation.
    /// Scoped source-set IDs remain the authoritative lifetime owner.
    pub namespaces: Vec<String>,
    /// Per-file facts from admission and saved editor generations.
    pub source_files: Vec<lunco_modelica_ast::resource_uri::SourceFileFacts>,
    /// Current document generations overlaid at this same source-set owner.
    pub document_sources:
        HashMap<lunco_doc::DocumentId, lunco_modelica_ast::resource_uri::SourceFileFacts>,
    /// Saves which must survive an older in-flight source-set admission.
    pending_saved_sources: HashMap<String, lunco_modelica_ast::resource_uri::SourceFileFacts>,
    pub origin_document: Option<lunco_doc::DocumentId>,
    /// How to actually load this root when the gate decides to.
    pub kind: SourceRootKind,
    /// Scope that owns this registration. Shared application roots survive
    /// Twin close; Twin roots are removed at that ownership boundary.
    pub owner: SourceRootOwner,
    /// Latest operation issued for this root id.
    pub operation_id: u64,
    /// Current load state. Transitions:
    /// `NotLoaded` → `Loading` (gate kicks off bg task)
    /// `Loading` → `Ready` / `Failed` (loader completes).
    pub state: LoadState,
}

impl SourceRoot {
    fn relocate_sources(&mut self, rename: &lunco_workspace::FileRenamed) -> bool {
        fn relocate(path: &mut PathBuf, rename: &lunco_workspace::FileRenamed) -> bool {
            let Ok(relative) = path.strip_prefix(&rename.old_abs) else {
                return false;
            };
            *path = if relative.as_os_str().is_empty() {
                rename.new_abs.clone()
            } else {
                rename.new_abs.join(relative)
            };
            true
        }
        fn relocate_facts(
            facts: &mut lunco_modelica_ast::resource_uri::SourceFileFacts,
            rename: &lunco_workspace::FileRenamed,
        ) {
            let mut path = PathBuf::from(&facts.source_uri);
            if relocate(&mut path, rename) {
                facts.source_uri = path.to_string_lossy().into_owned();
            }
            for package in &mut facts.packages {
                let mut path = PathBuf::from(&package.source_uri);
                if relocate(&mut path, rename) {
                    package.source_uri = path.to_string_lossy().into_owned();
                }
            }
        }
        let affected = match &mut self.kind {
            SourceRootKind::Disk { root_dir } => {
                let contains_entry = rename.old_abs.starts_with(&*root_dir);
                relocate(root_dir, rename) || contains_entry
            }
            SourceRootKind::WorkspaceFile { path } => relocate(path, rename),
            _ => false,
        };
        if !affected {
            return false;
        }
        // Saved facts and live overlays share one relocated identity. In
        // particular, a parse pending during an automatic save must not leave
        // an invalid entry at the source's retired path.
        for facts in self
            .source_files
            .iter_mut()
            .chain(self.document_sources.values_mut())
        {
            relocate_facts(facts, rename);
        }
        self.pending_saved_sources = std::mem::take(&mut self.pending_saved_sources)
            .into_values()
            .map(|mut facts| {
                relocate_facts(&mut facts, rename);
                (facts.source_uri.clone(), facts)
            })
            .collect();
        true
    }

    pub fn effective_sources(&self) -> Vec<&lunco_modelica_ast::resource_uri::SourceFileFacts> {
        let overridden = self
            .document_sources
            .values()
            .map(|file| file.source_uri.as_str())
            .collect::<std::collections::HashSet<_>>();
        let mut files = self
            .source_files
            .iter()
            .filter(|file| !overridden.contains(file.source_uri.as_str()))
            .chain(self.document_sources.values())
            .collect::<Vec<_>>();
        files.sort_by(|left, right| left.source_uri.cmp(&right.source_uri));
        files
    }

    fn refresh_document_source(
        &mut self,
        id: lunco_doc::DocumentId,
        facts: lunco_modelica_ast::resource_uri::SourceFileFacts,
        saved: bool,
    ) {
        if saved {
            if matches!(self.state, LoadState::NotLoaded | LoadState::Loading { .. }) {
                self.pending_saved_sources
                    .insert(facts.source_uri.clone(), facts.clone());
            }
            self.source_files
                .retain(|file| file.source_uri != facts.source_uri);
            self.source_files.push(facts.clone());
        }
        self.document_sources.insert(id, facts);
    }

    fn effective_namespaces(&self) -> Vec<String> {
        // A document registers one entry per top-level namespace. Its file
        // facts may contain several declarations; sibling entries must not
        // claim each other's namespaces. Directory sets admit all their files.
        if self.origin_document.is_some() {
            return self.namespaces.clone();
        }
        let files = self.effective_sources();
        if files.is_empty() {
            return self.namespaces.clone();
        }
        let mut names = files
            .iter()
            .flat_map(|file| &file.classes)
            .filter_map(|name| {
                lunco_modelica_ast::modelica_path_parts(name)
                    .into_iter()
                    .next()
            })
            .collect::<Vec<_>>();
        names.sort();
        names.dedup();
        names
    }
}

/// Lifetime owner for one compiler source set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceRootOwner {
    Application,
    Twin(lunco_workspace::TwinId),
    Replicated(lunco_workspace::ReplicationOwner),
}

/// What this host knows about the packages of its installable source library.
/// They join the registry only when the library is installed and parsed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LibraryInventory {
    /// The registered roots are complete.
    #[default]
    Settled,
    /// The library is being looked for, downloaded or parsed.
    Pending,
    /// The library is not on this computer. Installing it provides these packages.
    Installable(std::collections::BTreeSet<String>),
    /// The library could not be installed.
    Failed(String),
}

/// Process-wide registry of every named source root. Owned by the
/// Modelica host/application; populated at host start by inventorying:
///  - Bundled examples via [`lunco_assets_runtime::models::model_filenames`].
///  - Structured packages via [`lunco_assets_runtime::models::package_roots`].
///
/// Loading remains demand-driven: inventory is cheap, and a root is installed
/// only when a compile or class lookup actually references it.
#[derive(Resource, Debug, Clone)]
pub struct SourceRootRegistry {
    /// Map of root id → entry. The AST source-root collector's qualified
    /// namespace results resolve here; the gate transitions state per entry.
    pub roots: HashMap<String, SourceRoot>,
    next_operation_id: u64,
    library: LibraryInventory,
    library_wanted: bool,
}

impl Default for SourceRootRegistry {
    fn default() -> Self {
        Self {
            roots: HashMap::new(),
            next_operation_id: 1,
            library: LibraryInventory::default(),
            library_wanted: false,
        }
    }
}

impl SourceRootRegistry {
    /// Build the inventory. Runs once at plugin start.
    ///
    /// Logs a one-line summary per kind so it's easy to confirm the
    /// registry contents match what the user has installed.
    pub fn build() -> Self {
        let mut roots: HashMap<String, SourceRoot> = HashMap::new();

        // Bundled examples — keyed by filename stem (the convention
        // every bundled `.mo` follows: `<Root>.mo` contains `package <Root>`
        // or `model <Root>`). External namespace roots extracted from AST names
        // resolve against this inventory.
        let bundled_models = match lunco_assets_runtime::models::model_filenames() {
            Ok(filenames) => filenames,
            Err(error) => {
                bevy::log::error!("[source-roots] Modelica example inventory failed: {error}");
                Vec::new()
            }
        };
        for filename in bundled_models {
            let Some(id) = filename.strip_suffix(".mo") else {
                continue;
            };
            // Keep the first explicit registration authoritative.
            if roots.contains_key(id) {
                continue;
            }
            roots.insert(
                id.to_string(),
                SourceRoot {
                    id: id.to_string(),
                    namespaces: Vec::new(),
                    source_files: Vec::new(),
                    document_sources: HashMap::new(),
                    pending_saved_sources: HashMap::new(),
                    origin_document: None,
                    kind: SourceRootKind::Bundled { filename },
                    owner: SourceRootOwner::Application,
                    operation_id: 0,
                    state: LoadState::NotLoaded,
                },
            );
        }

        // Structured packages — keyed by their Modelica root segment. A
        // desktop program reads the live package directory, so editor changes
        // are visible without rebuilding.
        // This is the standard root-segment search-path inventory, not a
        // library-specific registration.
        let package_roots = match lunco_assets_runtime::models::package_roots() {
            Ok(roots) => roots,
            Err(error) => {
                bevy::log::error!("[source-roots] Modelica package inventory failed: {error}");
                Vec::new()
            }
        };
        for root_name in package_roots {
            if roots.contains_key(&root_name) {
                continue;
            }
            let kind = match lunco_assets_core::models_package_root_path(&root_name) {
                // The worker of a page has none of the page's files, so the
                // load sends it the package.
                Ok(Some(_)) if cfg!(target_arch = "wasm32") => SourceRootKind::BundledPackage {
                    root: root_name.clone(),
                },
                Ok(Some(root_dir)) => SourceRootKind::Disk { root_dir },
                Ok(None) => SourceRootKind::BundledPackage {
                    root: root_name.clone(),
                },
                Err(error) => {
                    bevy::log::error!("[source-roots] model root `{root_name}` failed: {error}");
                    continue;
                }
            };
            roots.insert(
                root_name.clone(),
                SourceRoot {
                    id: root_name,
                    namespaces: Vec::new(),
                    source_files: Vec::new(),
                    document_sources: HashMap::new(),
                    pending_saved_sources: HashMap::new(),
                    origin_document: None,
                    kind,
                    owner: SourceRootOwner::Application,
                    operation_id: 0,
                    state: LoadState::NotLoaded,
                },
            );
        }

        let lib_count = roots
            .values()
            .filter(|r| matches!(r.kind, SourceRootKind::Disk { .. }))
            .count();
        let bundled_count = roots
            .values()
            .filter(|r| {
                matches!(
                    r.kind,
                    SourceRootKind::Bundled { .. } | SourceRootKind::BundledPackage { .. }
                )
            })
            .count();
        bevy::log::info!(
            "[source-roots] registry built: {} disk roots, {} bundled examples \
             (all NotLoaded)",
            lib_count,
            bundled_count,
        );

        Self {
            roots,
            next_operation_id: 1,
            ..Self::default()
        }
    }

    /// Take over the open documents that live in `root_dir`. A document opened
    /// before its directory was admitted registered its own namespaces; the
    /// directory owns them from now on, with the document as a live view.
    fn adopt_documents_under(
        &mut self,
        root_dir: &std::path::Path,
    ) -> HashMap<lunco_doc::DocumentId, lunco_modelica_ast::resource_uri::SourceFileFacts> {
        let mut adopted = HashMap::new();
        self.roots.retain(|_, root| {
            let (Some(document), SourceRootKind::WorkspaceFile { path }) =
                (root.origin_document, &root.kind)
            else {
                return true;
            };
            if !path.starts_with(root_dir) {
                return true;
            }
            if let Some(facts) = root.source_files.pop() {
                adopted.insert(document, facts);
            }
            false
        });
        adopted
    }

    /// Register one explicitly configured disk source root.
    pub fn register_disk_root(&mut self, id: impl Into<String>, root_dir: PathBuf) {
        let id = id.into();
        let document_sources = self.adopt_documents_under(&root_dir);
        self.roots.insert(
            id.clone(),
            SourceRoot {
                id,
                namespaces: Vec::new(),
                source_files: Vec::new(),
                document_sources,
                pending_saved_sources: HashMap::new(),
                origin_document: None,
                kind: SourceRootKind::Disk { root_dir },
                owner: SourceRootOwner::Application,
                operation_id: 0,
                state: LoadState::NotLoaded,
            },
        );
    }

    /// Register a source root selected by a Twin's authored lifecycle policy.
    pub fn register_twin_disk_root(
        &mut self,
        id: impl Into<String>,
        root_dir: PathBuf,
        twin: lunco_workspace::TwinId,
    ) {
        let id = id.into();
        let document_sources = self.adopt_documents_under(&root_dir);
        self.roots.insert(
            id.clone(),
            SourceRoot {
                id,
                namespaces: Vec::new(),
                source_files: Vec::new(),
                document_sources,
                pending_saved_sources: HashMap::new(),
                origin_document: None,
                kind: SourceRootKind::Disk { root_dir },
                owner: SourceRootOwner::Twin(twin),
                operation_id: 0,
                state: LoadState::NotLoaded,
            },
        );
    }

    /// Register a document-backed namespace without replacing an admitted asset
    /// root. Document facts carry their exact owner and retire with that document.
    pub fn register_open_doc_root(
        &mut self,
        namespace: String,
        path: Option<PathBuf>,
        document: lunco_doc::DocumentId,
        owner: SourceRootOwner,
    ) -> Option<String> {
        // A document view does not replace an explicitly admitted asset root.
        if let Some(existing) = self.roots.get(&namespace) {
            if existing.origin_document.is_none() {
                return None;
            }
        }
        let id = format!("document:{document}:{namespace}");
        let kind = match path {
            Some(p) => SourceRootKind::WorkspaceFile { path: p },
            None => SourceRootKind::SessionDocument {
                id: namespace.clone(),
            },
        };
        self.roots.insert(
            id.clone(),
            SourceRoot {
                id: id.clone(),
                namespaces: vec![namespace],
                source_files: Vec::new(),
                document_sources: HashMap::new(),
                pending_saved_sources: HashMap::new(),
                origin_document: Some(document),
                kind,
                owner,
                operation_id: 0,
                state: LoadState::Ready,
            },
        );
        Some(id)
    }

    /// Borrow an entry's load state.
    pub fn state(&self, id: &str) -> Option<&LoadState> {
        self.roots.get(id).map(|r| &r.state)
    }

    /// Commit parsed namespace facts only for the currently admitted load.
    /// Stale worker results cannot revive a retired/replaced source set.
    pub fn complete_load(
        &mut self,
        id: &str,
        operation_id: u64,
        mut namespaces: Vec<String>,
        source_files: Vec<lunco_modelica_ast::resource_uri::SourceFileFacts>,
        error: Option<String>,
    ) -> bool {
        let Some(entry) = self
            .roots
            .get_mut(id)
            .filter(|entry| entry.operation_id == operation_id)
        else {
            return false;
        };
        namespaces.sort_unstable();
        namespaces.dedup();
        let error = error.or_else(|| {
            (namespaces.is_empty() || namespaces.iter().any(|name| name.trim().is_empty())).then(
                || {
                    "source-root installation returned no valid authored namespace identities"
                        .to_owned()
                },
            )
        });
        match error {
            Some(error) => {
                entry.namespaces.clear();
                entry.source_files.clear();
                entry.pending_saved_sources.clear();
                entry.state = LoadState::Failed(error);
            }
            None => {
                entry.namespaces = namespaces;
                entry.source_files = source_files;
                for (uri, facts) in entry.pending_saved_sources.drain() {
                    entry.source_files.retain(|file| file.source_uri != uri);
                    entry.source_files.push(facts);
                }
                entry
                    .source_files
                    .sort_by(|left, right| left.source_uri.cmp(&right.source_uri));
                entry.state = LoadState::Ready;
            }
        }
        true
    }

    /// A Twin directory can declare arbitrary top-level Modelica namespaces.
    /// Before its load publishes those names, an apparently missing or
    /// uniquely owned namespace can still acquire another owner.
    fn twin_namespace_inventory_pending(&self) -> bool {
        self.roots.values().any(|root| {
            matches!(root.owner, SourceRootOwner::Twin(_))
                && matches!(root.kind, SourceRootKind::Disk { .. })
                && matches!(root.state, LoadState::Loading { .. })
        })
    }

    /// Whether one of `namespaces` may still get an owner without any change to
    /// the sources: a Twin directory or the source library is not published
    /// yet. A package of a library that is not installed asks for the library.
    pub fn namespaces_pending<'a>(
        &mut self,
        namespaces: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        if self.twin_namespace_inventory_pending() {
            return true;
        }
        if self.library == LibraryInventory::Settled {
            return false;
        }
        let mut pending = false;
        for namespace in namespaces {
            if !self.owners(namespace).is_empty() {
                continue;
            }
            match &self.library {
                LibraryInventory::Pending => pending = true,
                LibraryInventory::Installable(packages) if packages.contains(namespace) => {
                    self.library_wanted = true;
                    pending = true;
                }
                _ => {}
            }
        }
        pending
    }

    /// State of the installable source library.
    pub fn library(&self) -> &LibraryInventory {
        &self.library
    }

    /// Publish the state of the installable source library.
    pub fn set_library(&mut self, library: LibraryInventory) {
        self.library_wanted &= matches!(library, LibraryInventory::Installable(_));
        self.library = library;
    }

    /// Whether a model needs the library that is not installed.
    pub fn library_wanted(&self) -> bool {
        self.library_wanted
    }

    /// Registered source sets that own a top-level namespace, sorted.
    fn owners(&self, namespace: &str) -> Vec<String> {
        let mut owners = self
            .roots
            .iter()
            .filter(|(id, entry)| {
                *id == namespace
                    || entry
                        .effective_namespaces()
                        .iter()
                        .any(|name| name == namespace)
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        owners.sort_unstable();
        owners
    }

    fn unregistered(&self, namespace: &str) -> String {
        let missing = format!("Modelica source root `{namespace}` is not registered");
        match &self.library {
            LibraryInventory::Settled => missing,
            LibraryInventory::Pending => {
                format!("{missing}: the Modelica library is still being prepared, try again")
            }
            LibraryInventory::Installable(packages) if packages.contains(namespace) => {
                format!("{missing}: the Modelica library is not on this computer yet, try again")
            }
            LibraryInventory::Installable(_) => missing,
            LibraryInventory::Failed(error) => {
                format!("{missing}: the Modelica library is not available ({error})")
            }
        }
    }

    /// Resolve a qualified Modelica root to its unique source-set owner.
    /// Registration IDs identify ordinary application roots before first load;
    /// completed parsed namespaces identify Twin-scoped source sets.
    pub fn resolve_source_root(&self, namespace: &str) -> Result<String, String> {
        let owners = self.owners(namespace);
        match owners.as_slice() {
            [id] => Ok(id.clone()),
            [] => Err(self.unregistered(namespace)),
            _ => Err(format!(
                "Modelica namespace `{namespace}` has multiple registered source-set owners: {}",
                owners
                    .iter()
                    .map(|id| match &self.roots[id].kind {
                        SourceRootKind::WorkspaceFile { path } => path.display().to_string(),
                        SourceRootKind::Disk { root_dir } => root_dir.display().to_string(),
                        SourceRootKind::SessionDocument { id } =>
                            format!("unsaved document `{id}`"),
                        SourceRootKind::Bundled { filename } =>
                            lunco_assets_core::engine_asset_uri(&format!("models/{filename}")),
                        SourceRootKind::BundledPackage { root } =>
                            lunco_assets_core::engine_asset_uri(&format!("models/{root}")),
                        SourceRootKind::SourceLibrary => "installed source library".to_owned(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    fn allocate_operation_id(&mut self) -> Result<u64, String> {
        let id = self.next_operation_id;
        self.next_operation_id = id
            .checked_add(1)
            .ok_or_else(|| "Modelica source-root operation identity exhausted".to_owned())?;
        Ok(id)
    }

    /// Remove the registry entries owned by `twin` and allocate their ordered
    /// unload operations. Application roots and other Twin entries are retained.
    pub fn take_twin_roots(
        &mut self,
        twin: lunco_workspace::TwinId,
    ) -> Result<Vec<(String, u64)>, String> {
        let mut ids = self
            .roots
            .iter()
            .filter(|(_, root)| root.owner == SourceRootOwner::Twin(twin))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        let operation_ids = (0..ids.len())
            .map(|_| self.allocate_operation_id())
            .collect::<Result<Vec<_>, _>>()?;
        for id in &ids {
            self.roots.remove(id);
        }
        Ok(ids.into_iter().zip(operation_ids).collect())
    }
}

/// The background read of the generated editor index.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource, Default)]
struct NativeLibraryIndexLoad(
    Option<bevy::tasks::Task<Result<lunco_modelica_index::visual_diagram::LibraryIndex, String>>>,
);

/// Read the editor index off-thread while its state is `Loading`.
#[cfg(not(target_arch = "wasm32"))]
fn drive_native_library_index(
    mut index_load: ResMut<NativeLibraryIndexLoad>,
    state: Option<ResMut<LibraryEditorIndexState>>,
) {
    use bevy::tasks::futures_lite::future;

    let Some(mut state) = state else {
        return;
    };
    if *state != LibraryEditorIndexState::Loading {
        return;
    }
    if lunco_modelica_index::visual_diagram::library_index_available() {
        *state = LibraryEditorIndexState::Ready;
        return;
    }
    let Some(task) = index_load.0.as_mut() else {
        info!("[source library] loading editor index off-thread");
        index_load.0 = Some(bevy::tasks::AsyncComputeTaskPool::get().spawn(async {
            lunco_modelica_index::visual_diagram::load_library_index_from_assets()
        }));
        return;
    };
    let Some(result) = future::block_on(future::poll_once(task)) else {
        return;
    };
    index_load.0 = None;
    *state = match result {
        Ok(index) => {
            if lunco_modelica_index::visual_diagram::install_library_index(index) {
                info!("[source library] editor index loaded off-thread");
            }
            LibraryEditorIndexState::Ready
        }
        Err(error) => {
            error!("[source library] editor index load failed: {error}");
            LibraryEditorIndexState::Failed(error)
        }
    };
}

/// Registration identity of the installed source library.
pub const LIBRARY_ROOT_ID: &str = "source-bundle";

/// Top-level names of the installed library, or `None` while they are unknown.
#[cfg(not(target_arch = "wasm32"))]
fn installed_library_namespaces() -> Option<std::collections::BTreeSet<String>> {
    Some(lunco_modelica_library::source_library::library_namespaces())
}

/// Top-level names of the installed library, or `None` while they are unknown.
/// The browser keeps the sources compressed, so the names come from the index.
#[cfg(target_arch = "wasm32")]
fn installed_library_namespaces() -> Option<std::collections::BTreeSet<String>> {
    lunco_modelica_index::visual_diagram::library_index_available().then(|| {
        lunco_modelica_index::visual_diagram::library_class_library()
            .iter()
            .filter_map(|class| {
                lunco_modelica_ast::modelica_path_parts(&class.name)
                    .into_iter()
                    .next()
            })
            .collect()
    })
}

/// Register the installed library as a source root once it can compile. The
/// editor index is not needed for that.
fn register_library_source_root(
    mut registry: ResMut<SourceRootRegistry>,
    state: Option<ResMut<LibraryLoadState>>,
) {
    let Some(mut state) = state else {
        return;
    };
    if !state.is_ready() || registry.roots.contains_key(LIBRARY_ROOT_ID) {
        return;
    }
    let Some(namespaces) = installed_library_namespaces() else {
        return;
    };
    if namespaces.is_empty() {
        let error = "the installed library has no Modelica package";
        bevy::log::error!("[source-roots] {error}");
        *state = LibraryLoadState::Failed(error.to_owned());
        return;
    }
    let namespaces = namespaces.into_iter().collect();
    let id = LIBRARY_ROOT_ID;
    registry.set_library(LibraryInventory::Settled);
    registry.roots.insert(
        id.to_owned(),
        SourceRoot {
            id: id.to_owned(),
            namespaces,
            source_files: Vec::new(),
            document_sources: HashMap::new(),
            pending_saved_sources: HashMap::new(),
            origin_document: None,
            kind: SourceRootKind::SourceLibrary,
            owner: SourceRootOwner::Application,
            operation_id: 0,
            state: LoadState::NotLoaded,
        },
    );
}

#[derive(Resource, Default)]
struct PendingSourceRootUnloads {
    queued: VecDeque<(String, u64)>,
    terminal_error: Option<String>,
}

#[derive(Resource, Default)]
struct PendingSourceRootReloads(std::collections::BTreeSet<String>);

fn relocate_source_roots(
    trigger: On<lunco_workspace::FileRenamed>,
    mut registry: ResMut<SourceRootRegistry>,
    mut reloads: ResMut<PendingSourceRootReloads>,
    mut commands: Commands,
) {
    let rename = trigger.event();
    let mut ids = registry.roots.keys().cloned().collect::<Vec<_>>();
    ids.sort();
    for id in ids {
        let entry = registry.roots.get_mut(&id).expect("registered root");
        if !entry.relocate_sources(rename) || !matches!(entry.kind, SourceRootKind::Disk { .. }) {
            continue;
        }
        // Fence any admission captured before the filesystem transaction. The
        // existing worker reload replaces compiler sources and parsed facts.
        let operation = registry.allocate_operation_id();
        let entry = registry.roots.get_mut(&id).expect("registered root");
        match operation {
            Ok(operation_id) => {
                entry.operation_id = operation_id;
                entry.state = LoadState::NotLoaded;
                reloads.0.insert(id);
            }
            Err(error) => {
                entry.state = LoadState::Failed(error.clone());
                commands.trigger(lunco_core::RuntimeError {
                    name: "modelica-source-root-relocation-failed".into(),
                    message: error,
                });
            }
        }
    }
}

fn reload_relocated_source_roots(
    mut reloads: ResMut<PendingSourceRootReloads>,
    mut registry: ResMut<SourceRootRegistry>,
    channels: Option<Res<ModelicaChannels>>,
) {
    if reloads.0.is_empty() {
        return;
    }
    // PostUpdate follows the rename's document/class/save transaction. Source
    // preparation stays on the existing worker and observes its persisted text.
    for id in std::mem::take(&mut reloads.0) {
        let Some(channels) = channels.as_deref() else {
            if let Some(entry) = registry.roots.get_mut(&id) {
                entry.state = LoadState::Failed("Modelica worker is not installed".into());
            }
            continue;
        };
        ensure_loaded(&mut registry, &id, channels);
    }
}

/// Installs source-root inventory and document discovery for every Modelica
/// host, including headless execution. The inventory is application state;
/// editor panels only present its load lifecycle.
pub struct ModelicaSourceRootsPlugin;

impl Plugin for ModelicaSourceRootsPlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<SourceRootRegistry>() {
            app.insert_resource(SourceRootRegistry::build());
        }
        app.init_resource::<PendingSourceRootUnloads>();
        app.init_resource::<PendingSourceRootReloads>();
        app.init_resource::<resources::ResourceContextHandle>();
        app.init_resource::<SourceRootLoadStatus>();
        app.add_systems(
            Update,
            (
                resources::publish_resource_context,
                publish_source_root_load_status,
            )
                .run_if(resource_changed::<SourceRootRegistry>),
        );
        app.add_observer(register_open_document_source_root);
        app.add_observer(refresh_document_source_roots);
        app.add_observer(refresh_saved_document_source_roots);
        app.add_observer(retire_document_source_roots);
        app.add_observer(relocate_source_roots);
        app.add_systems(
            PostUpdate,
            reload_relocated_source_roots.run_if(resource_changed::<PendingSourceRootReloads>),
        );
        app.add_systems(Update, register_library_source_root);
        #[cfg(not(target_arch = "wasm32"))]
        app.init_resource::<NativeLibraryIndexLoad>()
            .add_systems(Update, drive_native_library_index);
        app.add_observer(unload_twin_modelica_source_roots);
        app.add_systems(PreUpdate, flush_pending_source_root_unloads);
        register_twin_modelica_commands(app);
        #[cfg(not(target_arch = "wasm32"))]
        library_versions::install(app);
    }
}

/// Publishes the `version` annotation of each bundled structured package as
/// the component `modelica.<Package>`, for the Twin `[requires]` check.
#[cfg(not(target_arch = "wasm32"))]
mod library_versions {
    use bevy::prelude::*;
    use bevy::tasks::{Task, block_on, poll_once};
    use lunco_workspace::requirements_check::ComponentVersions;

    const OWNER: &str = "modelica-libraries";

    type Versions = Vec<(String, Result<Option<String>, String>)>;

    #[derive(Resource)]
    struct LibraryVersionRead(Task<Versions>);

    /// Read each package's `package.mo` and its root class `version`.
    fn read_versions() -> Versions {
        let packages = match lunco_assets_runtime::models::package_roots() {
            Ok(packages) => packages,
            Err(error) => return vec![("*".to_owned(), Err(error))],
        };
        packages
            .into_iter()
            .map(|package| {
                let version = lunco_assets_runtime::models::package_declaration(&package)
                    .and_then(|source| {
                        lunco_modelica_ast::rumoca_adapter::parse_source_file(
                            format!("{package}/package.mo"),
                            source,
                        )
                    })
                    .map(|snapshot| {
                        snapshot
                            .definition
                            .classes
                            .get(package.as_str())
                            .and_then(|class| {
                                lunco_modelica_ast::ast_extract::class_annotation_string(
                                    &class.annotation,
                                    "version",
                                )
                            })
                    });
                (package, version)
            })
            .collect()
    }

    fn publish_versions(
        mut commands: Commands,
        read: Option<ResMut<LibraryVersionRead>>,
        mut versions: ResMut<ComponentVersions>,
    ) {
        let Some(mut read) = read else {
            return;
        };
        let Some(results) = block_on(poll_once(&mut read.0)) else {
            return;
        };
        commands.remove_resource::<LibraryVersionRead>();
        for (package, version) in results {
            let published = version.and_then(|version| match version {
                Some(version) => versions.publish(format!("modelica.{package}"), &version),
                None => Ok(()),
            });
            if let Err(error) = published {
                bevy::log::warn!("[source-roots] Modelica library `{package}` version: {error}");
            }
        }
        versions.finish(OWNER);
    }

    pub(super) fn install(app: &mut App) {
        app.init_resource::<ComponentVersions>();
        app.world_mut()
            .resource_mut::<ComponentVersions>()
            .expect(OWNER);
        let task = bevy::tasks::IoTaskPool::get().spawn(async { read_versions() });
        app.insert_resource(LibraryVersionRead(task))
            .add_systems(Update, publish_versions);
    }
}

/// Whether a document is already represented in a loaded source library and
/// must therefore be compiled by its canonical class name without overlaying
/// its source a second time.
pub fn is_library_document(document: &lunco_modelica_document::ModelicaDocument) -> bool {
    match document.origin() {
        lunco_doc::DocumentOrigin::File { path, writable } => {
            !writable || lunco_assets_runtime::library::owns_filesystem_path(path)
        }
        _ => false,
    }
}

/// Source text to overlay for a document compile. A library document compiles
/// from its own source root, which [`compile_dependency_roots`] admits; an
/// ordinary document needs its exact source snapshot overlaid.
pub fn compile_overlay_source(document: &lunco_modelica_document::ModelicaDocument) -> String {
    if is_library_document(document) {
        String::new()
    } else {
        document.source().to_string()
    }
}

/// Source roots a compile of `document` admits before dispatch: the external
/// roots its AST references and, for a library document, the roots of its own
/// classes, which the compiler reads from the session instead of an overlay.
pub fn compile_dependency_roots(
    document: &lunco_modelica_document::ModelicaDocument,
    ast: &StoredDefinition,
) -> std::collections::BTreeSet<String> {
    use lunco_modelica_ast::ModelicaDefinitionExt;
    let mut roots = lunco_modelica_ast::source_dependencies::required_source_roots(ast);
    if is_library_document(document) {
        roots.extend(ast.class_paths().iter().filter_map(|path| {
            lunco_modelica_ast::modelica_path_parts(path)
                .into_iter()
                .next()
        }));
    }
    roots
}

/// Register top-level source roots contributed by an opened Modelica document.
///
/// This observer belongs to the source-root host rather than the document core:
/// opening a document is a generic lifecycle event, while deciding that its
/// top-level classes are compiler source roots is a Modelica admission policy.
pub fn register_open_document_source_root(
    trigger: On<lunco_doc_bevy::DocumentOpened>,
    registry: Res<lunco_doc_bevy::DocumentRegistry<lunco_modelica_document::ModelicaDocument>>,
    source_roots: Option<ResMut<SourceRootRegistry>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
) {
    refresh_document_roots(
        trigger.event().doc,
        &registry,
        source_roots,
        workspace.as_deref(),
    );
}

fn refresh_document_source_roots(
    trigger: On<lunco_doc_bevy::DocumentChanged>,
    registry: Res<lunco_doc_bevy::DocumentRegistry<lunco_modelica_document::ModelicaDocument>>,
    source_roots: Option<ResMut<SourceRootRegistry>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
) {
    refresh_document_roots(
        trigger.event().doc,
        &registry,
        source_roots,
        workspace.as_deref(),
    );
}

fn refresh_saved_document_source_roots(
    trigger: On<lunco_doc_bevy::DocumentSaved>,
    registry: Res<lunco_doc_bevy::DocumentRegistry<lunco_modelica_document::ModelicaDocument>>,
    source_roots: Option<ResMut<SourceRootRegistry>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
) {
    refresh_document_roots(
        trigger.event().doc,
        &registry,
        source_roots,
        workspace.as_deref(),
    );
}

fn retire_document_source_roots(
    trigger: On<lunco_doc_bevy::DocumentClosed>,
    mut roots: ResMut<SourceRootRegistry>,
) {
    roots
        .roots
        .retain(|_, root| root.origin_document != Some(trigger.event().doc));
    for root in roots.roots.values_mut() {
        root.document_sources.remove(&trigger.event().doc);
    }
}

fn refresh_document_roots(
    id: lunco_doc::DocumentId,
    registry: &lunco_doc_bevy::DocumentRegistry<lunco_modelica_document::ModelicaDocument>,
    source_roots: Option<ResMut<SourceRootRegistry>>,
    workspace: Option<&lunco_workspace::WorkspaceResource>,
) {
    let Some(mut source_roots) = source_roots else {
        return;
    };
    let Some(host) = registry.host(id) else {
        return;
    };
    let document = host.document();
    source_roots
        .roots
        .retain(|_, root| root.origin_document != Some(id));
    let owner = match lunco_workspace::PinnedDocumentRuntimeOwner::for_document(
        id,
        workspace.map(|workspace| &workspace.0),
    ) {
        Ok(pin) => match pin.runtime {
            lunco_workspace::DocumentRuntimeOwner::Application => SourceRootOwner::Application,
            lunco_workspace::DocumentRuntimeOwner::LocalTwin(twin) => SourceRootOwner::Twin(twin),
            lunco_workspace::DocumentRuntimeOwner::Replicated(owner) => {
                SourceRootOwner::Replicated(owner)
            }
        },
        Err(error) => {
            bevy::log::warn!("cannot admit document source roots: {error}");
            return;
        }
    };
    let path = match document.origin() {
        lunco_doc::DocumentOrigin::File { path, .. } => Some(path.clone()),
        _ => None,
    };
    if path.as_ref().is_some_and(|path| {
        lunco_assets_runtime::library::global_library_sources()
            .iter()
            .any(|source| source.contains(path))
    }) {
        return;
    }
    let source_uri = path
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parsed = (!document.syntax_is_stale())
        .then(|| document.strict_ast())
        .flatten()
        .map(|ast| lunco_modelica_ast::resource_uri::SourceFileFacts::parsed(&ast, &source_uri));
    let invalid_facts = lunco_modelica_ast::resource_uri::SourceFileFacts {
        source_uri: source_uri.clone(),
        packages: Vec::new(),
        classes: Vec::new(),
        error: Some(format!("source `{source_uri}` has no valid current parse")),
    };
    // A view contributes current language facts to its existing directory
    // owner. Closing it drops only the unsaved overlay, never the Twin root.
    let mut represented = false;
    for root in source_roots.roots.values_mut() {
        if !path.as_ref().is_some_and(|path| root.origin_document.is_none() && matches!(&root.kind, SourceRootKind::Disk { root_dir } if path.starts_with(root_dir))) {
            root.document_sources.remove(&id);
            continue;
        }
        represented = true;
        let facts = parsed.clone().unwrap_or_else(|| {
            let mut facts = root
                .document_sources
                .get(&id)
                .or_else(|| {
                    root.source_files
                        .iter()
                        .find(|file| file.source_uri == source_uri)
                })
                .cloned()
                .unwrap_or_else(|| invalid_facts.clone());
            facts.error = invalid_facts.error.clone();
            facts
        });
        root.refresh_document_source(id, facts, !document.is_dirty());
    }
    if represented {
        return;
    }
    for class in document.index().classes.values() {
        if lunco_modelica_ast::modelica_path_parts(&class.name).len() == 1 {
            let registration = source_roots.register_open_doc_root(
                class.name.clone(),
                path.clone(),
                id,
                owner.clone(),
            );
            if let Some(entry) = registration.and_then(|id| source_roots.roots.get_mut(&id)) {
                if entry.origin_document == Some(id) {
                    entry.source_files =
                        vec![parsed.clone().unwrap_or_else(|| invalid_facts.clone())];
                }
            }
        }
    }
}

/// Source tag for progress entries during source-root loads.
pub const STATUS_BUS_SOURCE: &str = "source-roots";

/// Load one Twin-selected Modelica directory through the shared worker root
/// pipeline. Rhai owns which manifest/index paths to request; this command owns
/// only path admission and registration of the generic disk source.
#[lunco_core::Command(default, simulation)]
pub struct LoadTwinModelicaSourceRoot {
    /// Workspace identity of the Twin that declared the source root.
    pub twin_id: u64,
    /// Index in the selected Twin's ordered Modelica root list.
    pub source_index: u32,
    /// Twin-relative directory, or an external path that the manifest declares:
    /// an absolute one, or `twin://<dependency>/<directory>` of a used Twin.
    pub path: String,
}

#[lunco_core::on_command(LoadTwinModelicaSourceRoot)]
fn on_load_twin_modelica_source_root(
    trigger: bevy::ecs::observer::On<LoadTwinModelicaSourceRoot>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    roots: Option<Res<lunco_assets_core::twin_source::TwinRoots>>,
    channels: Option<Res<ModelicaChannels>>,
    registry: Option<ResMut<SourceRootRegistry>>,
    mut pending_unloads: ResMut<PendingSourceRootUnloads>,
) -> Result<lunco_command_contracts::Ack, String> {
    let request = trigger.event();
    let twin_id = lunco_workspace::TwinId::new(request.twin_id);
    let twin = workspace
        .as_deref()
        .and_then(|workspace| workspace.twin(twin_id))
        .ok_or_else(|| format!("workspace Twin {} is unavailable", request.twin_id))?;
    if workspace
        .as_deref()
        .is_none_or(|workspace| workspace.active_twin != Some(twin_id))
    {
        return Err(format!("Twin {} is not active", request.twin_id));
    }
    let roots = roots.ok_or_else(|| "TwinRoots is not installed".to_owned())?;
    let authority = roots
        .authority_for_root(&twin.root)
        .map_err(|_| "Twin asset source is unavailable".to_owned())?
        .ok_or_else(|| "Twin asset source is unavailable".to_owned())?;
    // The compiler persists this name in its admitted context. The runtime lease
    // is checked separately by the registry owner and its operation generation.
    let source = roots
        .logical_identity_for_authority(&authority)
        .map_err(|error| error.to_string())?;
    let source_root_id = format!("twin:{source}:modelica:{}", request.source_index);

    let authored_path = PathBuf::from(&request.path);
    let used_twin = lunco_assets_core::twin_source::parse_twin_uri(&request.path);
    if used_twin.is_some() || authored_path.is_absolute() {
        let declared = twin
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.modelica.as_ref())
            .is_some_and(|modelica| {
                modelica
                    .externals
                    .iter()
                    .any(|external| external.path == authored_path)
            });
        if !declared {
            return Err(format!(
                "Modelica source root `{}` is outside the Twin and is not declared in \
                 `[modelica].externals`",
                request.path
            ));
        }
    }
    let root_dir = if let Some((name, directory)) = used_twin {
        let directory = Path::new(directory);
        if !lunco_twin::is_safe_relative_path(directory) {
            return Err(format!(
                "Modelica source path `{}` must stay within the Twin `{name}`",
                request.path
            ));
        }
        let separator = lunco_assets_path::TWIN_DEPENDENCY_SEPARATOR;
        let used = roots
            .authority_for_address(&format!("{authority}{separator}{name}"))
            .map_err(|error| error.to_string())?
            .ok_or_else(|| {
                format!(
                    "Modelica source root `{}`: `{name}` must be a usable entry in \
                     [[dependencies]]",
                    request.path
                )
            })?;
        roots
            .resolve_directory(&used, directory)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("Modelica directory `{}` is unavailable", request.path))?
    } else if authored_path.is_absolute() {
        #[cfg(target_arch = "wasm32")]
        return Err("absolute Modelica source roots are unavailable in the browser".into());
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !authored_path.is_dir() {
                return Err(format!(
                    "absolute Modelica source root `{}` is not a directory",
                    authored_path.display()
                ));
            }
            authored_path
        }
    } else {
        if request.path.contains('\\') || !lunco_twin::is_safe_relative_path(&authored_path) {
            return Err(format!(
                "Modelica source path `{}` must stay within the Twin root",
                request.path
            ));
        }
        roots
            .resolve_directory(&authority, &authored_path)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("Twin Modelica directory `{}` is unavailable", request.path))?
    };

    let channels = channels.ok_or_else(|| "Modelica worker is not installed".to_owned())?;
    flush_source_root_unloads(&mut pending_unloads, |command| {
        channels.tx.send(command).is_ok()
    })
    .map_err(|error| format!("cannot retire previous Twin Modelica roots: {error}"))?;
    let mut registry =
        registry.ok_or_else(|| "Modelica source-root registry is not installed".to_owned())?;
    if let Some(existing) = registry.roots.get(&source_root_id) {
        if existing.owner != SourceRootOwner::Twin(twin_id) {
            return Err(format!(
                "Modelica source-root id `{}` is owned by another runtime scope",
                source_root_id
            ));
        }
        match &existing.kind {
            SourceRootKind::Disk {
                root_dir: existing_path,
            } if existing_path == &root_dir => match &existing.state {
                LoadState::Ready | LoadState::Loading { .. } => {
                    return Ok(lunco_command_contracts::Ack::new(
                        lunco_command_contracts::OpId::new(),
                    ));
                }
                LoadState::Failed(error) => {
                    return Err(format!(
                        "Modelica source root `{}` failed: {error}",
                        source_root_id
                    ));
                }
                LoadState::NotLoaded => {}
            },
            _ => {
                return Err(format!(
                    "Modelica source-root id `{}` is already assigned to another source",
                    source_root_id
                ));
            }
        }
    } else {
        registry.register_twin_disk_root(source_root_id.clone(), root_dir, twin_id);
    }

    if !ensure_loaded(&mut registry, &source_root_id, &channels) {
        let detail = match registry.state(&source_root_id) {
            Some(LoadState::Loading { .. }) | Some(LoadState::Ready) => None,
            Some(LoadState::Failed(error)) => Some(error.clone()),
            _ => Some("source-root load could not be queued".to_owned()),
        };
        if let Some(detail) = detail {
            return Err(format!("Modelica source root `{source_root_id}`: {detail}"));
        }
    }
    Ok(lunco_command_contracts::Ack::new(
        lunco_command_contracts::OpId::new(),
    ))
}

lunco_core::register_commands!(on_load_twin_modelica_source_root);

/// Register the typed command used by authored Twin loading policies.
pub fn register_twin_modelica_commands(app: &mut App) {
    register_all_commands(app);
}

pub fn ensure_loaded(
    registry: &mut SourceRootRegistry,
    id: &str,
    channels: &ModelicaChannels,
) -> bool {
    let Some(state) = registry.roots.get(id).map(|entry| entry.state.clone()) else {
        return false;
    };
    match &state {
        LoadState::Ready => return true,
        LoadState::Loading { .. } => return false,
        LoadState::Failed(_) => return false,
        LoadState::NotLoaded => {}
    }
    let operation_id = match registry.allocate_operation_id() {
        Ok(id) => id,
        Err(error) => {
            if let Some(entry) = registry.roots.get_mut(id) {
                entry.state = LoadState::Failed(error.clone());
            }
            bevy::log::error!("[source-roots] {error}");
            return false;
        }
    };
    let Some(entry) = registry.roots.get_mut(id) else {
        return false;
    };
    // Native workers resolve/read source files during immutable preparation.
    // The browser keeps its storage reads on the host that owns WebStorage and
    // sends the resulting text to the Modelica Web Worker.
    let (payload, summary) = match &entry.kind {
        SourceRootKind::SourceLibrary => (
            LoadSourceRootPayload::SourceLibrary,
            "installed paired source library".to_owned(),
        ),
        SourceRootKind::Disk { root_dir } => {
            let summary = format!("disk {}", root_dir.display());
            (
                LoadSourceRootPayload::Disk {
                    root_dir: root_dir.clone(),
                },
                summary,
            )
        }
        SourceRootKind::Bundled { filename } => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                (
                    LoadSourceRootPayload::BundledModel {
                        filename: filename.clone(),
                    },
                    format!("bundled {filename}"),
                )
            }
            #[cfg(target_arch = "wasm32")]
            {
                let source = match lunco_assets_runtime::models::model_source(filename) {
                    Ok(Some(source)) => source,
                    Ok(None) => {
                        let error = format!("Modelica asset `{filename}` was not found");
                        bevy::log::warn!("[source-roots] {error}");
                        entry.state = LoadState::Failed(error);
                        return false;
                    }
                    Err(error) => {
                        bevy::log::warn!("[source-roots] cannot load `{filename}`: {error}");
                        entry.state = LoadState::Failed(error);
                        return false;
                    }
                };
                (
                    LoadSourceRootPayload::InMemory {
                        label: format!("bundled:{filename}"),
                        files: vec![(filename.clone(), source.to_string())],
                    },
                    format!("bundled {filename}, {}B", source.len()),
                )
            }
        }
        SourceRootKind::BundledPackage { root } => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                (
                    LoadSourceRootPayload::BundledPackage { root: root.clone() },
                    format!("bundled package {root}"),
                )
            }
            #[cfg(target_arch = "wasm32")]
            {
                let files = match lunco_assets_runtime::models::package_files(root) {
                    Ok(files) if !files.is_empty() => files,
                    Ok(_) => {
                        let error = format!("Modelica package `{root}` has no source files");
                        bevy::log::warn!("[source-roots] {error}");
                        entry.state = LoadState::Failed(error);
                        return false;
                    }
                    Err(error) => {
                        bevy::log::warn!("[source-roots] cannot load package `{root}`: {error}");
                        entry.state = LoadState::Failed(error);
                        return false;
                    }
                };
                let file_count = files.len();
                (
                    LoadSourceRootPayload::InMemory {
                        label: format!("bundled:{root}"),
                        files,
                    },
                    format!("bundled package {root}, {file_count} files"),
                )
            }
        }
        SourceRootKind::WorkspaceFile { path } => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                (
                    LoadSourceRootPayload::WorkspaceFile { path: path.clone() },
                    format!("workspace {}", path.display()),
                )
            }
            #[cfg(target_arch = "wasm32")]
            {
                let source = match read_text_sync(path) {
                    Ok(source) => source,
                    Err(error) => {
                        let detail = format!(
                            "workspace file dep `{}` (path {}) read failed: {error}",
                            id,
                            path.display(),
                        );
                        bevy::log::warn!("[source-roots] {detail}");
                        entry.state = LoadState::Failed(detail);
                        return false;
                    }
                };
                let uri = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("workspace.mo")
                    .to_string();
                (
                    LoadSourceRootPayload::InMemory {
                        label: format!("workspace:{}", path.display()),
                        files: vec![(uri, source.clone())],
                    },
                    format!("workspace {}, {}B", path.display(), source.len()),
                )
            }
        }
        SourceRootKind::SessionDocument { id: document_id } => {
            let message =
                format!("session document source root `{document_id}` has no standalone loader");
            bevy::log::error!("[source-roots] {message}");
            entry.state = LoadState::Failed(message);
            return false;
        }
    };

    // The native worker prepares file-backed roots on its bounded pool, then
    // commits them to the session in command order. Dependent compile commands
    // remain queued until those commits return. The Web Worker owns its parse
    // and session-install path after receiving the in-memory payload.
    let cmd = ModelicaCommand::LoadSourceRoot {
        id: id.to_string(),
        operation_id,
        payload,
    };
    if channels.tx.send(cmd).is_err() {
        bevy::log::warn!(
            "[source-roots] failed to dispatch LoadSourceRoot for `{}`: \
             worker channel closed",
            id,
        );
        entry.state = LoadState::Failed("worker channel closed".into());
        return false;
    }
    bevy::log::info!(
        "[source-roots] dispatched LoadSourceRoot `{}` ({}) to worker",
        id,
        summary,
    );
    entry.state = LoadState::Loading {
        progress: 0.0,
        started: Instant::now(),
    };
    entry.operation_id = operation_id;
    // Status-bar feedback is presented from this `Loading` state through the
    // published `SourceRootLoadStatus`; core sets the state only.
    true
}

/// Retire every source root owned by the closed Twin. The worker receives the
/// unload in the same FIFO command stream as loads, and operation identities
/// reject any older source preparation that completes afterward.
fn unload_twin_modelica_source_roots(
    trigger: On<lunco_workspace::TwinClosed>,
    channels: Option<Res<ModelicaChannels>>,
    mut registry: Option<ResMut<SourceRootRegistry>>,
    mut pending_unloads: ResMut<PendingSourceRootUnloads>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    let Some(mut registry) = registry.take() else {
        return;
    };
    let twin = trigger.event().twin;
    let roots = match registry.take_twin_roots(twin) {
        Ok(roots) => roots,
        Err(error) => {
            bevy::log::error!(
                "[source-roots] cannot allocate Twin {} unloads: {error}",
                twin.raw()
            );
            return;
        }
    };
    for (id, operation_id) in roots {
        pending_unloads.queued.push_back((id, operation_id));
    }
    if let Some(channels) = channels {
        if let Err(error) = flush_source_root_unloads(&mut pending_unloads, |command| {
            channels.tx.send(command).is_ok()
        }) {
            report_source_root_unload_dispatch_failure(faults.as_deref_mut(), error);
        }
    }
}

fn flush_pending_source_root_unloads(
    channels: Option<Res<ModelicaChannels>>,
    mut pending_unloads: ResMut<PendingSourceRootUnloads>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    if pending_unloads.terminal_error.is_some() {
        return;
    }
    if let Some(channels) = channels {
        if let Err(error) = flush_source_root_unloads(&mut pending_unloads, |command| {
            channels.tx.send(command).is_ok()
        }) {
            report_source_root_unload_dispatch_failure(faults.as_deref_mut(), error);
        }
    }
}

fn flush_source_root_unloads(
    pending_unloads: &mut PendingSourceRootUnloads,
    mut send: impl FnMut(ModelicaCommand) -> bool,
) -> Result<(), String> {
    if let Some(error) = &pending_unloads.terminal_error {
        return Err(error.clone());
    }
    while let Some((id, operation_id)) = pending_unloads.queued.front().cloned() {
        if !send(ModelicaCommand::UnloadSourceRoot {
            id: id.clone(),
            operation_id,
        }) {
            let error = format!("cannot unload `{id}`: Modelica worker channel is closed");
            pending_unloads.terminal_error = Some(error.clone());
            bevy::log::error!("[source-roots] {error}");
            return Err(error);
        }
        pending_unloads.queued.pop_front();
        bevy::log::info!("[source-roots] queued unload for `{id}` operation={operation_id}");
    }
    Ok(())
}

fn report_source_root_unload_dispatch_failure(
    faults: Option<&mut lunco_core::RuntimeFaults>,
    error: String,
) {
    if let Some(faults) = faults {
        faults.raise(
            "modelica-source-root-unload-dispatch-failed",
            None,
            "Modelica source-root registry",
            error,
        );
    }
}

/// Admit the known source roots required by a compile before that compile is
/// sent to the worker. Root requests and compile requests share one ordered
/// channel; the worker holds compilation until all admitted root preparations
/// have committed. The return value contains the registered source-set
/// identities admitted for those namespaces. Unknown or failed roots are
/// terminal here instead of falling through to synchronous compiler-side
/// discovery.
pub fn admit_compile_roots(
    registry: &mut SourceRootRegistry,
    roots: impl IntoIterator<Item = String>,
    channels: &ModelicaChannels,
) -> Result<Vec<String>, String> {
    let namespaces = roots.into_iter().collect::<Vec<_>>();
    registry.namespaces_pending(namespaces.iter().map(String::as_str));
    let roots = namespaces
        .iter()
        .map(|namespace| registry.resolve_source_root(namespace))
        .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
    for id in &roots {
        let Some(state) = registry.state(id) else {
            return Err(format!("Modelica source root `{id}` is not registered"));
        };
        if let LoadState::Failed(error) = state {
            return Err(format!("Modelica source root `{id}` failed: {error}"));
        }
    }
    for id in &roots {
        ensure_loaded(registry, id, channels);
        match registry.state(&id) {
            Some(LoadState::Ready | LoadState::Loading { .. }) => {}
            Some(LoadState::Failed(error)) => {
                return Err(format!("Modelica source root `{id}` failed: {error}"));
            }
            Some(LoadState::NotLoaded) => {
                return Err(format!(
                    "Modelica source root `{id}` could not be queued for loading"
                ));
            }
            None => {
                return Err(format!(
                    "Modelica source root `{id}` was removed during admission"
                ));
            }
        }
    }
    Ok(roots.into_iter().collect())
}

/// Classify AST-derived external namespace roots against the registry and log
/// their admission state.
pub fn log_compile_deps(registry: &SourceRootRegistry, model_name: &str, ast: &StoredDefinition) {
    let deps = lunco_modelica_ast::source_dependencies::required_source_roots(ast);
    if deps.is_empty() {
        bevy::log::info!(
            "[source-roots] compile `{}`: no external library deps",
            model_name,
        );
        return;
    }
    let mut ready = Vec::new();
    let mut not_loaded = Vec::new();
    let mut loading = Vec::new();
    let mut failed = Vec::new();
    let mut unknown = Vec::new();
    for root in &deps {
        match registry
            .resolve_source_root(root)
            .ok()
            .as_deref()
            .and_then(|id| registry.state(id))
        {
            Some(LoadState::Ready) => ready.push(root.clone()),
            Some(LoadState::NotLoaded) => not_loaded.push(root.clone()),
            Some(LoadState::Loading { .. }) => loading.push(root.clone()),
            Some(LoadState::Failed(_)) => failed.push(root.clone()),
            None => unknown.push(root.clone()),
        }
    }
    bevy::log::info!(
        "[source-roots] compile `{}` deps: ready={:?} not_loaded={:?} \
         loading={:?} failed={:?} unknown={:?}",
        model_name,
        ready,
        not_loaded,
        loading,
        failed,
        unknown,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn twin_root(id: &str, twin: lunco_workspace::TwinId, operation_id: u64) -> SourceRoot {
        SourceRoot {
            id: id.to_owned(),
            namespaces: Vec::new(),
            source_files: Vec::new(),
            document_sources: HashMap::new(),
            pending_saved_sources: HashMap::new(),
            origin_document: None,
            kind: SourceRootKind::Disk {
                root_dir: PathBuf::from("/inline/test/root"),
            },
            owner: SourceRootOwner::Twin(twin),
            operation_id,
            state: LoadState::Loading {
                progress: 0.0,
                started: Instant::now(),
            },
        }
    }

    #[test]
    fn twin_retirement_removes_only_owned_roots_and_advances_operations() {
        let first = lunco_workspace::TwinId::new(17);
        let second = lunco_workspace::TwinId::new(23);
        let mut registry = SourceRootRegistry::default();
        registry.next_operation_id = 3;
        registry.roots.insert(
            "application:control".into(),
            SourceRoot {
                id: "application:control".into(),
                namespaces: Vec::new(),
                source_files: Vec::new(),
                document_sources: HashMap::new(),
                pending_saved_sources: HashMap::new(),
                origin_document: None,
                kind: SourceRootKind::Disk {
                    root_dir: PathBuf::from("/inline/application"),
                },
                owner: SourceRootOwner::Application,
                operation_id: 2,
                state: LoadState::Ready,
            },
        );
        registry.roots.insert(
            "twin:17:scenario:modelica:0".into(),
            twin_root("twin:17:scenario:modelica:0", first, 1),
        );
        registry.roots.insert(
            "twin:23:scenario:modelica:0".into(),
            twin_root("twin:23:scenario:modelica:0", second, 2),
        );

        let retired = registry
            .take_twin_roots(first)
            .expect("Twin root unload operations should be allocated");

        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0].0, "twin:17:scenario:modelica:0");
        assert!(retired[0].1 > 1);
        assert!(registry.roots.contains_key("application:control"));
        assert!(registry.roots.contains_key("twin:23:scenario:modelica:0"));
        assert!(!registry.roots.contains_key("twin:17:scenario:modelica:0"));
    }

    #[test]
    fn a_directory_admitted_after_its_open_document_is_the_only_owner() {
        let twin = lunco_workspace::TwinId::new(17);
        let document = lunco_doc::DocumentId::new(5);
        let elsewhere = lunco_doc::DocumentId::new(6);
        let mut registry = SourceRootRegistry::default();
        for (namespace, path, document) in [
            ("School", "/twin/models/School.mo", document),
            ("Other", "/elsewhere/Other.mo", elsewhere),
        ] {
            let id = registry
                .register_open_doc_root(
                    namespace.into(),
                    Some(path.into()),
                    document,
                    SourceRootOwner::Application,
                )
                .unwrap();
            registry.roots.get_mut(&id).unwrap().source_files =
                vec![lunco_modelica_ast::resource_uri::SourceFileFacts {
                    source_uri: path.into(),
                    packages: Vec::new(),
                    classes: vec![namespace.into()],
                    error: None,
                }];
        }

        registry.register_twin_disk_root("twin:models", "/twin/models".into(), twin);

        assert_eq!(
            registry.resolve_source_root("School").unwrap(),
            "twin:models"
        );
        assert!(
            registry.roots["twin:models"]
                .document_sources
                .contains_key(&document),
            "the open document stays a live view of its directory"
        );
        assert!(registry.resolve_source_root("Other").is_ok());
    }

    #[test]
    fn parsed_namespaces_follow_exact_source_set_admission_and_retirement() {
        let twin = lunco_workspace::TwinId::new(17);
        let first = "twin:17:scenario:modelica:first";
        let second = "twin:17:scenario:modelica:second";
        let mut registry = SourceRootRegistry::default();
        registry.next_operation_id = 3;
        registry
            .roots
            .insert(first.into(), twin_root(first, twin, 1));
        assert!(registry.twin_namespace_inventory_pending());
        assert!(registry.resolve_source_root("Shared").is_err());
        assert!(!registry.complete_load(first, 0, vec!["Stale".into()], Vec::new(), None));
        assert!(registry.twin_namespace_inventory_pending());
        assert!(registry.resolve_source_root("Stale").is_err());
        assert!(registry.complete_load(first, 1, vec!["Shared".into()], Vec::new(), None));
        assert_eq!(registry.resolve_source_root("Shared").unwrap(), first);
        assert!(matches!(registry.state(first), Some(LoadState::Ready)));
        assert!(!registry.twin_namespace_inventory_pending());

        registry
            .roots
            .insert(second.into(), twin_root(second, twin, 2));
        assert!(registry.twin_namespace_inventory_pending());
        assert!(registry.complete_load(second, 2, vec!["Shared".into()], Vec::new(), None));
        assert!(!registry.twin_namespace_inventory_pending());
        assert!(
            registry
                .resolve_source_root("Shared")
                .unwrap_err()
                .contains("multiple registered")
        );
        registry.take_twin_roots(twin).unwrap();
        assert!(registry.resolve_source_root("Shared").is_err());
        assert!(!registry.complete_load(first, 1, vec!["Shared".into()], Vec::new(), None));
    }

    #[test]
    fn compile_root_admission_loads_cold_root_and_reuses_ready_root() {
        let mut registry = SourceRootRegistry::default();
        registry.roots.insert(
            "LunCo".into(),
            SourceRoot {
                id: "LunCo".into(),
                namespaces: Vec::new(),
                source_files: Vec::new(),
                document_sources: HashMap::new(),
                pending_saved_sources: HashMap::new(),
                origin_document: None,
                kind: SourceRootKind::BundledPackage {
                    root: "LunCo".into(),
                },
                owner: SourceRootOwner::Application,
                operation_id: 0,
                state: LoadState::NotLoaded,
            },
        );
        let (tx, commands) = crossbeam_channel::unbounded();
        let (_results, rx) = crossbeam_channel::unbounded();
        let channels = ModelicaChannels {
            tx,
            rx,
            preparation_rx: crossbeam_channel::never(),
        };

        let admitted = admit_compile_roots(&mut registry, ["LunCo".into()], &channels)
            .expect("a registered cold root should be admitted");
        assert_eq!(admitted, vec!["LunCo"]);
        assert!(matches!(
            commands.try_recv(),
            Ok(ModelicaCommand::LoadSourceRoot {
                id,
                payload: LoadSourceRootPayload::BundledPackage { root },
                ..
            }) if id == "LunCo" && root == "LunCo"
        ));
        assert!(matches!(
            registry.state("LunCo"),
            Some(LoadState::Loading { .. })
        ));

        registry.roots.get_mut("LunCo").unwrap().state = LoadState::Ready;
        let admitted = admit_compile_roots(&mut registry, ["LunCo".into()], &channels)
            .expect("a registered ready root should be admitted");
        assert_eq!(admitted, vec!["LunCo"]);
        assert!(
            commands.try_recv().is_err(),
            "a ready root is not loaded twice"
        );
    }

    #[test]
    fn a_library_package_waits_for_the_library_and_asks_for_it() {
        let mut registry = SourceRootRegistry::default();
        assert!(!registry.namespaces_pending(["Modelica"]));

        registry.set_library(LibraryInventory::Pending);
        assert!(registry.namespaces_pending(["Modelica"]));
        assert!(!registry.library_wanted());

        registry.set_library(LibraryInventory::Installable(["Modelica".into()].into()));
        assert!(!registry.namespaces_pending(["Unknown"]));
        assert!(!registry.library_wanted());
        assert!(registry.namespaces_pending(["Modelica"]));
        assert!(registry.library_wanted());

        registry.set_library(LibraryInventory::Failed("no connection".into()));
        assert!(!registry.library_wanted());
        assert!(!registry.namespaces_pending(["Modelica"]));
        let error = registry.resolve_source_root("Modelica").unwrap_err();
        assert!(error.contains("not registered") && error.contains("no connection"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_library_state_does_not_follow_a_failed_editor_index() {
        let failed = LibraryEditorIndexState::Failed("unreadable index".into());
        let mut app = App::new();
        app.insert_resource(LibraryLoadState::Ready {
            file_count: 1,
            compressed_bytes: 0,
            uncompressed_bytes: 0,
        })
        .insert_resource(failed.clone())
        .init_resource::<NativeLibraryIndexLoad>()
        .add_systems(Update, drive_native_library_index);
        app.update();
        assert!(app.world().resource::<LibraryLoadState>().is_ready());
        assert_eq!(*app.world().resource::<LibraryEditorIndexState>(), failed);
        assert!(app.world().resource::<NativeLibraryIndexLoad>().0.is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_library_without_packages_is_a_failed_library() {
        let mut app = App::new();
        app.insert_resource(SourceRootRegistry::default())
            .insert_resource(LibraryLoadState::NotStarted)
            .add_systems(Update, register_library_source_root);
        app.update();
        assert!(matches!(
            app.world().resource::<LibraryLoadState>(),
            LibraryLoadState::NotStarted
        ));

        // No library is installed in this process, so it offers no names.
        app.insert_resource(LibraryLoadState::Ready {
            file_count: 0,
            compressed_bytes: 0,
            uncompressed_bytes: 0,
        });
        app.update();
        assert!(matches!(
            app.world().resource::<LibraryLoadState>(),
            LibraryLoadState::Failed(_)
        ));
        assert!(
            !app.world()
                .resource::<SourceRootRegistry>()
                .roots
                .contains_key(LIBRARY_ROOT_ID)
        );
    }

    #[test]
    fn missing_namespace_identity_cannot_publish_ready() {
        let id = "twin:17:scenario:modelica:first";
        let mut registry = SourceRootRegistry::default();
        registry.roots.insert(
            id.into(),
            twin_root(id, lunco_workspace::TwinId::new(17), 1),
        );
        assert!(registry.complete_load(id, 1, Vec::new(), Vec::new(), None));
        assert!(matches!(registry.state(id), Some(LoadState::Failed(error))
            if error.contains("namespace identities")));
        assert!(!registry.twin_namespace_inventory_pending());
    }

    #[test]
    fn pending_unloads_preserve_order_until_the_worker_accepts_them() {
        let mut pending = PendingSourceRootUnloads::default();
        pending
            .queued
            .push_back(("twin:17:scenario:modelica:0".into(), 8));
        pending
            .queued
            .push_back(("twin:17:scenario:modelica:1".into(), 9));

        let mut sent = Vec::new();
        flush_source_root_unloads(&mut pending, |command| {
            let ModelicaCommand::UnloadSourceRoot { id, operation_id } = command else {
                panic!("pending source-root operation must be an unload");
            };
            sent.push((id, operation_id));
            true
        })
        .expect("the worker accepts both unloads");
        assert!(pending.queued.is_empty());
        assert_eq!(
            sent,
            vec![
                ("twin:17:scenario:modelica:0".into(), 8),
                ("twin:17:scenario:modelica:1".into(), 9),
            ]
        );
    }

    #[test]
    fn failed_unload_dispatch_is_terminal_without_retrying_each_update() {
        let mut pending = PendingSourceRootUnloads::default();
        pending
            .queued
            .push_back(("twin:17:scenario:modelica:0".into(), 8));
        let attempts = std::cell::Cell::new(0);

        let first = flush_source_root_unloads(&mut pending, |_| {
            attempts.set(attempts.get() + 1);
            false
        })
        .expect_err("a closed worker channel rejects the unload");
        assert!(first.contains("worker channel is closed"));
        assert_eq!(pending.queued.len(), 1);

        let second = flush_source_root_unloads(&mut pending, |_| {
            attempts.set(attempts.get() + 1);
            true
        })
        .expect_err("terminal dispatch failure remains visible");
        assert_eq!(second, first);
        assert_eq!(attempts.get(), 1, "a terminal failure is not retried");
    }
}

pub mod resources;
