//! # lunco-twin
//!
//! Twin is LunCoSim's top-level persistent artifact: a **folder** on disk
//! plus a **`twin.toml` manifest**. This crate defines the container shape
//! — what a Twin is, how to open one, how to discover the files inside,
//! and how to classify them (Document vs. file reference).
//!
//! This crate is **UI-free, ECS-free, headless-capable**. It depends only
//! on [`lunco-doc`] and standard serialization libs. Domain crates (Modelica,
//! USD, SysML) parse their own files; `lunco-twin` just tracks where those
//! files live and what kind they are.
//!
//! ## The three modes
//!
//! LunCoSim mirrors VS Code's Open File / Open Folder / Open Workspace
//! triad. See [`TwinMode`] for the enum.
//!
//! | Mode | What the user opened | What this crate returns |
//! |------|----------------------|-------------------------|
//! | [`Orphan`](TwinMode::Orphan) | a single file | path only |
//! | [`Folder`](TwinMode::Folder) | a folder without `twin.toml` | discovered file index |
//! | [`Twin`](TwinMode::Twin) | a folder *with* `twin.toml` | manifest + file index |
//!
//! ## Example
//!
//! ```no_run
//! use lunco_twin::{TwinMode, Twin};
//! use std::path::Path;
//!
//! match TwinMode::open(Path::new("./my_base")).unwrap() {
//!     TwinMode::Twin(twin) => {
//!         let manifest = twin.manifest.as_ref().expect("Twin mode implies a manifest");
//!         println!("Opened Twin: {}", manifest.name);
//!         for entry in twin.files() {
//!             println!("  {:?}  {}", entry.kind, entry.relative_path.display());
//!         }
//!     }
//!     TwinMode::Folder(twin) => {
//!         println!("Opened folder (no twin.toml); {} files discovered", twin.files().len());
//!     }
//!     TwinMode::Orphan(path) => {
//!         println!("Opened single file: {}", path.display());
//!     }
//! }
//! ```
//!
//! ## What this crate does NOT do (yet)
//!
//! - **Load / parse Documents.** Each domain crate owns its parser. Twin
//!   tracks file paths and classifications only.
//! - **Cross-Document transactions.** Planned as `TwinTransaction` when
//!   we have a multi-Document op site. Don't exist yet.
//! - **Caches.** DAE / AST caches will live on a `CacheRegistry` when we
//!   have a cache consumer. Not today.
//! - **File watching.** Manual reload via `Twin::reload`. Inotify/FSEvents
//!   can be added later behind a feature flag.
//! - **Save/export of Documents.** Manifest save only (`save_manifest`);
//!   Document serialization is each domain's responsibility.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

mod dependencies;
mod document_kind_registry;
mod documents;
mod error;
mod file_kind;
mod manifest;
pub mod overrides;
mod requirements;
mod settings_schema;

pub use dependencies::{
    DependencyStatus, DependencyTwin, TwinDependencies, TwinDependencyProblem, TwinDependencyReason,
};
#[cfg(feature = "bevy")]
pub use document_kind_registry::DocumentKindRegistryPlugin;
pub use document_kind_registry::{DocumentKindId, DocumentKindMeta, DocumentKindRegistry};
pub use documents::{
    DeclaredDocument, DocumentDeclarations, DocumentRole, ENGINE_DOCUMENTS_FILENAME,
    EngineDocuments, document_part_paths,
};
pub use error::TwinError;
pub use file_kind::{FileEntry, FileKind};
pub use manifest::{
    ComponentManifest, DEFAULT_SCENE_GLOBS, JournalManifest, MANIFEST_FILENAME, ModelicaExternal,
    ModelicaManifest, NativePluginManifest, NetworkHostList, NetworkManifest, RESULTS_DIR_NAME,
    SysmlManifest, TwinChildRef, TwinDependencyRef, TwinManifest, TwinSettingValue, UsdManifest,
    VerificationCase, VerificationManifest, glob_matches, https_host,
};
pub use requirements::{TwinRequirementProblem, check_twin_requirements};
pub use settings_schema::{
    __inventory, TwinSettingDeclaration, TwinSettingKind, TwinSettingProblem, check_twin_settings,
    declared_twin_setting, declared_twin_settings,
};

// Re-export lunco-doc and lunco-storage so downstream crates don't need
// to depend on them separately just to use the types Twin hands back.
pub use lunco_doc;
pub use lunco_storage;

use lunco_storage::StorageHandle;

/// Return the Twin-owned directory for persisted experiment results.
pub fn results_dir(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join(RESULTS_DIR_NAME)
}

/// A component together with the exact Twin-owned verification harness it
/// selects.  Returning the pair from one API keeps runners from reimplementing
/// manifest validation and accidentally selecting a different scene or
/// observer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentVerification {
    /// Component ownership record, including its requirement source and USD
    /// review path.
    pub component: ComponentManifest,
    /// Verification mapping selected by `component.verification`.
    pub verification: VerificationCase,
}

/// Whether a path can be joined to a Twin root without escaping it.
///
/// `.` is accepted because domain manifest sections use it to designate the
/// Twin root itself. Callers that require a concrete child entry (such as a
/// declared default scene or child Twin) can apply their stricter contract.
pub fn is_safe_relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.is_relative()
        && path.components().all(|component| {
            matches!(
                component,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
}

fn is_safe_child_path(path: &Path) -> bool {
    is_safe_relative_path(path)
        && path
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

// ─────────────────────────────────────────────────────────────────────────────
// TwinMode — what did the user open?
// ─────────────────────────────────────────────────────────────────────────────

/// The three ways a user can open content in LunCoSim.
///
/// Produced by [`TwinMode::open`] after inspecting a path on disk.
#[derive(Debug)]
pub enum TwinMode {
    /// A single file was opened, outside any folder context. No sibling
    /// files are known. Example: double-clicking `balloon.mo` in a file
    /// manager.
    Orphan(PathBuf),

    /// A folder was opened but it contains no `twin.toml`. The folder's
    /// files are indexed so the user can browse them, but there is no
    /// Twin manifest, no registered libraries, no cross-reference repair
    /// flow. This is the VS Code "Open Folder" analog.
    Folder(Twin),

    /// A full Twin — folder containing a `twin.toml`. Indexed + manifest
    /// loaded. This is the full experience.
    Twin(Twin),
}

/// Twin-relative folder holding the generated runtime overlay — live spawns and
/// moved transforms, written per document by `lunco_usd_core::runtime`.
///
/// Hidden, unlike the journal's visible `history/`, because it is a derived,
/// disposable cache rather than a durable record.
pub const RUNTIME_SUBDIR: &str = ".lunco/runtime";

/// The local settings of a project, which are never shared.
pub fn project_settings_path(root: &Path) -> PathBuf {
    root.join(".lunco").join("settings.json")
}

/// Optional environment marker for throwaway scene, render, and editor
/// acceptance runs. External launchers can set this before starting the process;
/// in-process launchers use [`request_isolated_run`]. These runs use a fresh
/// in-memory workspace and must never read or write runtime overlays from a
/// developer Twin.
pub const ISOLATED_RUN_ENV: &str = "LUNCOSIM_ISOLATED_RUN";

static ISOLATED_RUN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Mark this process as an isolated acceptance run.
pub fn request_isolated_run() {
    ISOLATED_RUN_REQUESTED.store(true, Ordering::Release);
}

/// Whether the current process is an isolated acceptance run.
pub fn isolated_run_requested() -> bool {
    ISOLATED_RUN_REQUESTED.load(Ordering::Acquire) || std::env::var_os(ISOLATED_RUN_ENV).is_some()
}

/// Is this twin-relative path **session state** rather than twin CONTENT?
///
/// One definition, because every consumer that gets this wrong gets it wrong in
/// a different and expensive way:
///
/// * **Scenario sync** — the content plane is content-addressed: a path's CID is
///   computed at manifest build time and the bytes are assumed immutable until
///   the next build. A file the running host keeps appending to breaks that
///   contract; the client fetches it, hashes it, gets a different digest than
///   the manifest promised, and (correctly) rejects it, forever.
///   `history/journal.json` is the concrete case — it grows on every authored
///   edit and is *already* replicated on the journal plane, so shipping it as a
///   file too was both a duplicate distribution and an unwinnable hash race.
/// * **Packaging** — `assets/` is itself an open twin, so an ordinary dev run
///   writes personal session state inside the library we ship. A `.lunco/`
///   overlay that reaches a release is layered over the authored scene on every
///   install, and testers then report bugs against someone else's recorded
///   mouse clicks. The build scripts exclude on this same rule.
///
/// Judge the path in its SEMANTIC form — twin-relative, slashed, before any
/// re-rooting a transport applies.
pub fn is_runtime_state(twin_rel: &str) -> bool {
    twin_rel.starts_with(".lunco/") || twin_rel.starts_with("history/")
}

/// The root folder that owns `file` — the nearest ancestor holding a
/// `twin.toml`, else the file's own parent directory.
///
/// A document opened by its file path still needs a *root*: USD references are
/// relative (`@terrain/apollo15@`, `@./wheel.usda@`), so without one a scene's
/// co-located assets cannot resolve. Falling back to the parent directory is
/// the [`TwinMode::Folder`] case — a folder with no manifest is a first-class
/// mode, not a degraded one — so a lone `.usda` anywhere on disk opens with its
/// siblings reachable and no `twin.toml` required.
///
/// Shared by the `--scene` boot path and the runtime scene-load commands so
/// both agree on what "the root" means for a given file.
pub fn root_for_file(file: &Path) -> PathBuf {
    let mut current = file.parent().map(|p| p.to_path_buf());
    while let Some(dir) = current {
        if dir.join(MANIFEST_FILENAME).is_file() {
            return dir;
        }
        current = dir.parent().map(|p| p.to_path_buf());
    }
    file.parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

impl TwinMode {
    /// Open a path, returning the appropriate mode.
    ///
    /// - If `path` is a file → `Orphan`.
    /// - If `path` is a directory containing `twin.toml` → `Twin`.
    /// - If `path` is a directory without `twin.toml` → `Folder`.
    pub fn open(path: &Path) -> Result<Self, TwinError> {
        let mut visited = HashSet::new();
        Self::open_with_visited(path, &mut visited)
    }

    /// Recursion body for [`TwinMode::open`], threading the set of
    /// canonical ancestor paths already on this open's DFS stack so
    /// multi-level cycles (a→b→a) are caught — not just a manifest that
    /// lists its own folder. Without this, a cyclic `twin.toml` graph
    /// recurses forever and overflows the stack (CQ-508).
    fn open_with_visited(path: &Path, visited: &mut HashSet<PathBuf>) -> Result<Self, TwinError> {
        let meta = std::fs::metadata(path).map_err(|e| TwinError::Io {
            path: path.to_path_buf(),
            source: e,
        })?;

        if meta.is_file() {
            return Ok(TwinMode::Orphan(path.to_path_buf()));
        }

        if !meta.is_dir() {
            return Err(TwinError::NotAFileOrFolder(path.to_path_buf()));
        }

        // Record this twin's canonical identity so any descendant that
        // points back at it (directly or transitively) is recognised. A
        // failed canonicalization is an invalid root, not a reason to fall
        // back to a lexical path for an ownership/cycle decision.
        let canonical_self = path.canonicalize().map_err(|source| TwinError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        visited.insert(canonical_self.clone());

        let manifest_path = canonical_self.join(MANIFEST_FILENAME);
        let has_manifest = manifest_path.is_file();
        let mut twin = Twin::index(canonical_self, has_manifest)?;

        if has_manifest {
            let (manifest, unknown_fields) = TwinManifest::read_with_diagnostics(&manifest_path)?;
            twin.manifest_unknown_fields = unknown_fields;

            if let Some(default_scene) = manifest
                .usd
                .as_ref()
                .and_then(|usd| usd.default_scene.as_deref())
            {
                let scene_path = twin.root.join(default_scene);
                if !is_safe_child_path(Path::new(default_scene)) {
                    return Err(TwinError::PathOutsideRoot {
                        path: scene_path,
                        root: twin.root,
                    });
                }
            }

            if let Some(modelica) = &manifest.modelica {
                for path in &modelica.paths {
                    if !is_safe_relative_path(path) {
                        return Err(TwinError::PathOutsideRoot {
                            path: twin.root.join(path),
                            root: twin.root.clone(),
                        });
                    }
                }
            }

            if let Some(sysml) = &manifest.sysml {
                if let Some(root) = &sysml.root {
                    if !is_safe_relative_path(root) {
                        return Err(TwinError::PathOutsideRoot {
                            path: twin.root.join(root),
                            root: twin.root.clone(),
                        });
                    }
                }
                for path in &sysml.paths {
                    if !is_safe_relative_path(path) {
                        return Err(TwinError::PathOutsideRoot {
                            path: twin.root.join(path),
                            root: twin.root.clone(),
                        });
                    }
                }
            }

            // Recursively open children with local paths. External URL
            // children are left for the future remote-twin pipeline;
            // they stay on the manifest but don't produce a loaded
            // sub-Twin today.
            let mut children = Vec::new();
            for child_ref in &manifest.children {
                let Some(rel) = &child_ref.path else { continue };
                if !is_safe_child_path(rel) {
                    return Err(TwinError::PathOutsideRoot {
                        path: twin.root.join(rel),
                        root: twin.root,
                    });
                }
                let child_root = twin.root.join(rel);
                // Skip silently if the child folder is missing — a Twin
                // opening with a broken reference should still load the
                // parent cleanly, and the UI can surface a warning. An
                // error here would cascade and prevent any editing.
                if !child_root.is_dir() {
                    continue;
                }
                // Cycle guard: skip any child that canonicalises to a
                // path already visited on this open (an ancestor or, for
                // a diamond graph, an already-loaded twin). Catches
                // multi-level cycles, not just direct self-reference.
                let canonical_child =
                    child_root.canonicalize().map_err(|source| TwinError::Io {
                        path: child_root.clone(),
                        source,
                    })?;
                if !canonical_child.starts_with(&twin.root) {
                    return Err(TwinError::PathOutsideRoot {
                        path: child_root,
                        root: twin.root,
                    });
                }
                if visited.contains(&canonical_child) {
                    continue;
                }
                match Self::open_with_visited(&child_root, visited)? {
                    TwinMode::Twin(t) | TwinMode::Folder(t) => children.push(t),
                    TwinMode::Orphan(_) => {}
                }
            }

            twin.dependencies = TwinDependencies::resolve(&twin.root, &manifest);
            twin.manifest = Some(manifest);
            twin.children = children;
            Ok(TwinMode::Twin(twin))
        } else {
            Ok(TwinMode::Folder(twin))
        }
    }
}

/// Depth-first iterator over a Twin and its sub-Twins.
struct TwinWalkIter<'a> {
    stack: Vec<&'a Twin>,
}

impl<'a> Iterator for TwinWalkIter<'a> {
    type Item = &'a Twin;
    fn next(&mut self) -> Option<&'a Twin> {
        let t = self.stack.pop()?;
        // Push children reversed so the iteration order is stable
        // left-to-right in declaration order.
        for c in t.children.iter().rev() {
            self.stack.push(c);
        }
        Some(t)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Twin — a loaded folder
// ─────────────────────────────────────────────────────────────────────────────

/// A folder that LunCoSim has indexed. May or may not have a `twin.toml`.
///
/// Both `TwinMode::Folder(Twin)` and `TwinMode::Twin(Twin)` return this
/// same struct — the distinction is whether `manifest` is `Some`.
///
/// All paths in [`files`](Self::files) are **relative to [`root`](Self::root)**
/// so the index survives the folder being moved.
///
/// # Recursion
///
/// If the manifest lists `[[twin.children]]` entries with local `path`s,
/// those child folders are eagerly opened as sub-Twins and stored in
/// [`children`](Self::children). External URL children are listed in
/// the manifest but not followed today.
#[derive(Debug, Clone)]
pub struct Twin {
    /// Absolute path to the folder on disk.
    pub root: PathBuf,
    /// The parsed `twin.toml`, if the folder has one.
    pub manifest: Option<TwinManifest>,
    /// Unknown `twin.toml` field paths found while reading this Twin.
    /// They are ignored by this version and surfaced by the workspace opener.
    manifest_unknown_fields: Vec<String>,
    /// Files discovered inside the folder, classified by extension.
    ///
    /// Excludes `twin.toml` itself and the hidden `.lunco/` directory.
    files: Vec<FileEntry>,
    /// Sub-Twins loaded from `[[twin.children]]` with local `path`.
    /// Empty for plain folders and for twins with no children.
    children: Vec<Twin>,
    /// The Twins declared in `[[dependencies]]`, read when this one opened.
    dependencies: TwinDependencies,
}

impl Twin {
    /// Human-readable name from the manifest, or the folder name for a plain
    /// directory Twin.
    pub fn display_name(&self) -> String {
        self.manifest
            .as_ref()
            .map(|manifest| manifest.name.clone())
            .filter(|name| !name.is_empty())
            .or_else(|| {
                self.root
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "Twin".to_string())
    }

    /// Whether this Twin persists its edit journal to
    /// `<root>/history/journal.json`.
    ///
    /// Off unless the manifest says `[journal] persist = true`. The same
    /// default covers a folder-Twin with no `twin.toml` at all and a manifest
    /// with no `[journal]` section, so nothing starts writing history into a
    /// folder the user merely opened.
    pub fn persists_journal(&self) -> bool {
        self.manifest
            .as_ref()
            .and_then(|m| m.journal.as_ref())
            .is_some_and(|j| j.persist)
    }

    /// Field paths in `twin.toml` that this version does not recognize.
    pub fn manifest_unknown_fields(&self) -> &[String] {
        &self.manifest_unknown_fields
    }

    /// The Twin's `[documents]` declarations. A declaration whose role,
    /// path or file is not admissible is a problem naming `twin.toml`, the
    /// role and the path; only admitted documents are read by their owners.
    pub fn document_declarations(&self) -> DocumentDeclarations {
        let Some(manifest) = &self.manifest else {
            return DocumentDeclarations::default();
        };
        let mut admitted =
            DocumentDeclarations::admit(MANIFEST_FILENAME, &manifest.documents, true);
        let files = &self.files;
        let mut missing = Vec::new();
        admitted.documents.retain(|document| {
            let present = files
                .iter()
                .any(|file| file.relative_path == Path::new(&document.path));
            if !present {
                missing.push(format!(
                    "{MANIFEST_FILENAME} [documents] {} = \"{}\": no such file in the Twin",
                    document.role, document.path
                ));
            }
            present
        });
        admitted.problems.extend(missing);
        admitted
    }

    /// The Twin-scoped document roles that `twin.toml` does not mention.
    ///
    /// A folder without a manifest has nowhere to declare a role, so it has none.
    pub fn undeclared_document_roles(&self) -> Vec<DocumentRole> {
        let Some(manifest) = &self.manifest else {
            return Vec::new();
        };
        DocumentRole::ALL
            .into_iter()
            .filter(|role| role.twin_scoped() && !manifest.documents.contains_key(role.key()))
            .collect()
    }

    /// Walk the folder and classify every file by extension.
    ///
    /// Does *not* touch the manifest; callers pre-load that if present.
    fn index(root: PathBuf, recursive: bool) -> Result<Self, TwinError> {
        let mut files = Vec::new();

        let walker = walkdir::WalkDir::new(&root);
        let walker = if recursive {
            walker
        } else {
            walker.max_depth(1)
        };
        for entry in walker.follow_links(false).into_iter().filter_entry(|e| {
            // Skip .lunco/ (session state), .git/, and any dotfile dir,
            // but never filter the root itself — it may legitimately live
            // under a dotfile parent (e.g. /tmp/.tmpXXXXXX on Linux).
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            !(e.file_type().is_dir() && name.starts_with('.'))
        }) {
            let entry = entry.map_err(|e| TwinError::WalkDir(e.to_string()))?;
            if !entry.file_type().is_file() {
                continue;
            }

            let abs = entry.path();
            let rel = abs
                .strip_prefix(&root)
                .map_err(|_| TwinError::PathOutsideRoot {
                    path: abs.to_path_buf(),
                    root: root.clone(),
                })?
                .to_path_buf();

            // Skip the manifest file itself — it's not a Document or
            // file reference, it's metadata about the Twin.
            if rel == Path::new(MANIFEST_FILENAME) {
                continue;
            }

            let kind = FileKind::classify(&rel);
            files.push(FileEntry {
                relative_path: rel,
                kind,
            });
        }

        // Stable order for reproducibility (tests, UI listings).
        files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

        Ok(Twin {
            root,
            manifest: None,
            manifest_unknown_fields: Vec::new(),
            files,
            children: Vec::new(),
            dependencies: TwinDependencies::default(),
        })
    }

    /// All files discovered inside the Twin, classified.
    pub fn files(&self) -> &[FileEntry] {
        &self.files
    }

    /// The indexed files that are loadable scenes: `.usda` files matching the
    /// `[usd] scenes` globs (or [`DEFAULT_SCENE_GLOBS`]), the declared
    /// `default_scene`, and, for a folder without `twin.toml`, USD files at its
    /// root. The order follows [`files`](Self::files).
    pub fn loadable_scenes(&self) -> Vec<&FileEntry> {
        let globs: Vec<String> = self
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.usd.as_ref())
            .and_then(|usd| usd.scenes.clone())
            .unwrap_or_else(|| {
                DEFAULT_SCENE_GLOBS
                    .iter()
                    .map(|g| (*g).to_owned())
                    .collect()
            });
        let default_scene = self
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.usd.as_ref())
            .and_then(|usd| usd.default_scene.as_deref())
            .map(|path| path.replace('\\', "/"));
        let is_usd = |rel: &str| {
            matches!(
                Path::new(&rel.to_ascii_lowercase())
                    .extension()
                    .and_then(|extension| extension.to_str()),
                Some("usda" | "usdc" | "usd")
            )
        };
        self.files
            .iter()
            .filter(|file| {
                let Some(rel) = file.relative_path.to_str() else {
                    return false;
                };
                let rel = rel.replace(std::path::MAIN_SEPARATOR, "/");
                (rel.ends_with(".usda") && globs.iter().any(|glob| glob_matches(glob, &rel)))
                    || (default_scene.as_deref() == Some(rel.as_str()) && is_usd(&rel))
                    || (self.manifest.is_none()
                        && file.relative_path.components().count() == 1
                        && is_usd(&rel))
            })
            .collect()
    }

    /// Discover the indexed parent directories for files with `extension`.
    ///
    /// The result is the smallest deterministic set of relative directories
    /// that covers the matching files: nested directories are folded into an
    /// already-selected ancestor, while files in separate directories remain
    /// separate roots. This is a file-index operation only; the extension is
    /// treated as an opaque domain selector and no file is opened or parsed.
    ///
    /// A leading dot is accepted (`"mo"` and `".mo"` are equivalent), and
    /// matching is case-insensitive. An extensionless file is selected only
    /// when `extension` is empty.
    pub fn discover_indexed_file_roots(&self, extension: &str) -> Vec<PathBuf> {
        let extension = extension.trim_start_matches('.');
        let mut candidates: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|entry| {
                let Some(actual) = entry
                    .relative_path
                    .extension()
                    .and_then(|value| value.to_str())
                else {
                    return extension.is_empty();
                };
                actual.eq_ignore_ascii_case(extension)
            })
            .filter_map(|entry| entry.relative_path.parent().map(Path::to_path_buf))
            .collect();

        candidates.sort_by_key(|path| {
            (
                path.components().count(),
                path.to_string_lossy().replace('\\', "/"),
            )
        });
        candidates.dedup();

        let mut roots = Vec::new();
        for candidate in candidates {
            if roots.iter().any(|root: &PathBuf| {
                root.as_os_str().is_empty() || candidate == *root || candidate.starts_with(root)
            }) {
                continue;
            }
            roots.push(candidate);
        }
        roots
    }

    /// Return the Twin-relative SysML/KerML sources in deterministic order.
    ///
    /// The indexed files remain the source of truth.  A manifest `[sysml]`
    /// section only narrows the search to declared `paths` and optionally
    /// places `root` first; it never causes the Twin layer to read or parse a
    /// document.  This keeps source-set discovery reusable by the SysML
    /// adapter and by asset-resolution code without introducing a second
    /// filesystem walk.
    pub fn discover_sysml_sources(&self) -> Vec<PathBuf> {
        let Some(sysml) = self
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.sysml.as_ref())
        else {
            return self
                .files
                .iter()
                .filter(|entry| is_sysml_path(&entry.relative_path))
                .map(|entry| entry.relative_path.clone())
                .collect();
        };

        let paths: Vec<&Path> = if sysml.paths.is_empty() {
            vec![Path::new(".")]
        } else {
            sysml.paths.iter().map(PathBuf::as_path).collect()
        };
        let mut sources: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|entry| is_sysml_path(&entry.relative_path))
            .filter(|entry| {
                paths.iter().any(|root| {
                    *root == Path::new(".")
                        || entry.relative_path == *root
                        || entry.relative_path.starts_with(root)
                })
            })
            .map(|entry| entry.relative_path.clone())
            .collect();
        sources.sort();

        if let Some(root) = &sysml.root {
            if let Some(index) = sources.iter().position(|path| path == root) {
                let entry = sources.remove(index);
                sources.insert(0, entry);
            }
        }
        sources
    }

    /// Discover the manifest-scoped SysML/KerML source set and reject a
    /// manifest that silently excludes a declared root or directory.
    ///
    /// [`discover_sysml_sources`](Self::discover_sysml_sources) remains a
    /// lightweight index accessor for browsers. Validation and execution
    /// callers should use this checked form so a typo in `[sysml]` cannot
    /// quietly select a different document set. The returned paths are still
    /// Twin-relative, deterministic, and owned by the indexed file list.
    pub fn discover_sysml_sources_checked(&self) -> Result<Vec<PathBuf>, Vec<String>> {
        let mut errors = Vec::new();
        if let Some(sysml) = self
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.sysml.as_ref())
        {
            if let Some(root) = &sysml.root {
                if !is_safe_relative_path(root) || root == Path::new(".") {
                    errors.push(format!(
                        "[sysml].root `{}` must be a safe Twin-relative file",
                        root.display()
                    ));
                } else if !is_sysml_path(root) {
                    errors.push(format!(
                        "[sysml].root `{}` must end in .sysml or .kerml",
                        root.display()
                    ));
                } else if !self.files.iter().any(|entry| entry.relative_path == *root) {
                    errors.push(format!("[sysml].root `{}` is not indexed", root.display()));
                }
            }

            for path in &sysml.paths {
                if !is_safe_relative_path(path) {
                    errors.push(format!(
                        "[sysml].paths entry `{}` must be a safe Twin-relative directory",
                        path.display()
                    ));
                    continue;
                }
                if path != Path::new(".")
                    && !self.files.iter().any(|entry| {
                        is_sysml_path(&entry.relative_path)
                            && (entry.relative_path == *path
                                || entry.relative_path.starts_with(path))
                    })
                {
                    errors.push(format!(
                        "[sysml].paths entry `{}` contains no indexed .sysml or .kerml source",
                        path.display()
                    ));
                }
            }

            if let Some(root) = &sysml.root {
                let selected = self.discover_sysml_sources();
                if !selected.iter().any(|path| path == root) {
                    errors.push(format!(
                        "[sysml].root `{}` is excluded by the declared [sysml].paths",
                        root.display()
                    ));
                }
            }
        }

        let sources = self.discover_sysml_sources();
        if errors.is_empty() {
            Ok(sources)
        } else {
            Err(errors)
        }
    }

    /// Return the Twin-owned verification registry in declaration order.
    ///
    /// The registry is metadata over the existing indexed files: it does not
    /// read or parse source and it never creates a second scene/test graph.
    pub fn verification_cases(&self) -> &[VerificationCase] {
        self.manifest
            .as_ref()
            .and_then(|manifest| manifest.verification.as_ref())
            .map(|registry| registry.cases.as_slice())
            .unwrap_or(&[])
    }

    /// Find one exact qualified SysML verification mapping.
    pub fn verification_case(&self, qualified_name: &str) -> Option<&VerificationCase> {
        self.verification_cases()
            .iter()
            .find(|case| case.name == qualified_name)
    }

    /// Return the explicit component ownership records in declaration order.
    pub fn components(&self) -> &[ComponentManifest] {
        self.manifest
            .as_ref()
            .map(|manifest| manifest.components.as_slice())
            .unwrap_or(&[])
    }

    /// Resolve one component to its exact, Twin-owned verification mapping.
    ///
    /// This is the single selection boundary for component runners.  Registry
    /// errors are returned before lookup, and an unknown or ambiguous component
    /// is an explicit error; callers must not fall back to a similarly named
    /// scene, script, or verification.
    pub fn component_verification(
        &self,
        component_name: &str,
    ) -> Result<ComponentVerification, Vec<String>> {
        let component_name = component_name.trim();
        if component_name.is_empty() {
            return Err(vec!["component name must not be empty".to_owned()]);
        }

        let mut errors = self.verification_registry_errors();
        errors.extend(self.component_registry_errors());
        if !errors.is_empty() {
            return Err(errors);
        }

        let matches: Vec<_> = self
            .components()
            .iter()
            .filter(|component| component.name == component_name)
            .collect();
        let component = match matches.as_slice() {
            [component] => *component,
            [] => {
                let available = self
                    .components()
                    .iter()
                    .map(|component| component.name.as_str())
                    .collect::<Vec<_>>();
                return Err(vec![format!(
                    "Twin has no component `{component_name}` (available: {})",
                    if available.is_empty() {
                        "none".to_owned()
                    } else {
                        available.join(", ")
                    }
                )]);
            }
            _ => {
                return Err(vec![format!(
                    "Twin declares duplicate component `{component_name}`"
                )]);
            }
        };

        let Some(verification) = self.verification_case(&component.verification) else {
            return Err(vec![format!(
                "component `{component_name}` references unregistered verification `{}`",
                component.verification
            )]);
        };
        Ok(ComponentVerification {
            component: component.clone(),
            verification: verification.clone(),
        })
    }

    /// Validate component ownership and its verification binding.
    ///
    /// Every declared component must own an indexed SysML/KerML requirement
    /// source and reference one exact verification mapping.  The mapped case
    /// in turn owns the indexed USD fixture and Rhai observer checked by
    /// [`verification_registry_errors`](Self::verification_registry_errors).
    /// Duplicate sources, verification cases, scenes, or scripts are rejected
    /// so a component cannot silently share another component's acceptance
    /// artifact.
    pub fn component_registry_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let selected_sources = self.discover_sysml_sources();
        let mut names = HashSet::new();
        let mut requirement_paths = HashSet::new();
        let mut verification_names = HashSet::new();
        let mut scene_paths = HashSet::new();
        let mut script_paths = HashSet::new();

        for component in self.components() {
            let name = component.name.trim();
            if name.is_empty() {
                errors.push("component record has an empty name".to_owned());
            } else if !names.insert(name.to_owned()) {
                errors.push(format!("duplicate component record `{name}`"));
            }

            let requirements = component.requirements.as_path();
            if !is_safe_relative_path(requirements) || requirements == Path::new(".") {
                errors.push(format!(
                    "component `{name}` requirements path `{}` must be a safe Twin-relative file",
                    requirements.display()
                ));
            } else if !is_sysml_path(requirements) {
                errors.push(format!(
                    "component `{name}` requirements must use .sysml or .kerml: `{}`",
                    requirements.display()
                ));
            } else if !self
                .files
                .iter()
                .any(|entry| entry.relative_path == requirements)
            {
                errors.push(format!(
                    "component `{name}` requirements are not indexed: `{}`",
                    requirements.display()
                ));
            } else if !selected_sources.iter().any(|path| path == requirements) {
                errors.push(format!(
                    "component `{name}` requirements `{}` are excluded by [sysml].paths",
                    requirements.display()
                ));
            }
            if !requirement_paths.insert(requirements.to_path_buf()) {
                errors.push(format!(
                    "multiple components share requirement source `{}`",
                    requirements.display()
                ));
            }

            let verification = component.verification.trim();
            if verification.is_empty() {
                errors.push(format!("component `{name}` has an empty verification name"));
            } else if !verification_names.insert(verification.to_owned()) {
                errors.push(format!(
                    "multiple components share verification `{verification}`"
                ));
            }
            let Some(case) = self.verification_case(verification) else {
                if !verification.is_empty() {
                    errors.push(format!(
                        "component `{name}` verification `{verification}` is not registered"
                    ));
                }
                continue;
            };
            if !scene_paths.insert(case.scene.clone()) {
                errors.push(format!(
                    "multiple components share verification scene `{}`",
                    case.scene.display()
                ));
            }
            if !script_paths.insert(case.script.clone()) {
                errors.push(format!(
                    "multiple components share verification script `{}`",
                    case.script.display()
                ));
            }

            if let Some(usd_path) = component.usd_path.as_deref() {
                let valid = usd_path.starts_with('/')
                    && !usd_path.trim().is_empty()
                    && !usd_path.trim_start_matches('/').is_empty()
                    && !usd_path
                        .trim_start_matches('/')
                        .split('/')
                        .any(|part| part == "." || part == ".." || part.is_empty());
                if !valid {
                    errors.push(format!(
                        "component `{name}` usd_path `{usd_path}` must be an absolute USD prim path"
                    ));
                }
            }
        }
        errors
    }

    /// Validate the Twin-owned verification registry against the indexed file
    /// set.  This is intentionally a structural check; SysML name resolution
    /// is owned by `lunco-sysml-ast` and is checked by `ValidateSysml`.
    pub fn verification_registry_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let mut names = HashSet::new();
        for case in self.verification_cases() {
            let name = case.name.trim();
            if name.is_empty() {
                errors.push("verification mapping has an empty SysML name".to_owned());
            } else if !names.insert(name.to_owned()) {
                errors.push(format!("duplicate verification mapping `{name}`"));
            }
            for (label, path, extension) in [
                ("scene", case.scene.as_path(), "usda"),
                ("script", case.script.as_path(), "rhai"),
            ] {
                if !is_safe_relative_path(path) || path == Path::new(".") {
                    errors.push(format!(
                        "verification `{name}` {label} path `{}` must be a safe Twin-relative file",
                        path.display()
                    ));
                    continue;
                }
                if path.extension().and_then(|value| value.to_str()) != Some(extension) {
                    errors.push(format!(
                        "verification `{name}` {label} must use .{extension}: `{}`",
                        path.display()
                    ));
                }
                if !self.files.iter().any(|entry| entry.relative_path == path) {
                    errors.push(format!(
                        "verification `{name}` {label} is not indexed: `{}`",
                        path.display()
                    ));
                }
            }
            if case
                .verdict_channel
                .as_deref()
                .is_some_and(|channel| channel.trim().is_empty())
            {
                errors.push(format!(
                    "verification `{name}` has an empty verdict channel"
                ));
            }
        }
        errors
    }

    /// Sub-Twins loaded from the manifest's `[[twin.children]]` with a
    /// local `path`. Read-only accessor so callers can't skip the
    /// open/load invariant. External-URL children are on the manifest
    /// but not here (not yet followed).
    pub fn children(&self) -> &[Twin] {
        &self.children
    }

    /// The Twins this one uses, and the entries that cannot be used.
    pub fn dependencies(&self) -> &TwinDependencies {
        &self.dependencies
    }

    /// Storage handle pointing at this Twin's root folder. Convenience
    /// for callers that work in `lunco-storage` terms (e.g. the
    /// Workspace layer) rather than raw `PathBuf`.
    pub fn root_handle(&self) -> StorageHandle {
        StorageHandle::File(self.root.clone())
    }

    /// Whether `handle` refers to a file inside this Twin's folder
    /// **or any of its sub-Twins**. This is the core predicate
    /// Workspace uses to decide which Twin owns an open Document —
    /// without materialising a document list on the Twin side.
    ///
    /// Only meaningful for [`StorageHandle::File`] today. Other
    /// backends always return `false`.
    pub fn owns(&self, handle: &StorageHandle) -> bool {
        handle.is_under(&self.root_handle()) || self.children.iter().any(|c| c.owns(handle))
    }

    /// Recursively walk every Twin in this tree (self first, then
    /// children depth-first). Useful for "save all", "find Twin owning
    /// this path", and similar workspace-level operations.
    pub fn walk(&self) -> impl Iterator<Item = &Twin> {
        TwinWalkIter { stack: vec![self] }
    }

    /// Locate the deepest Twin in this subtree whose folder contains
    /// `handle`. Returns `None` if no Twin in the tree owns it.
    pub fn find_owning(&self, handle: &StorageHandle) -> Option<&Twin> {
        // Depth-first so a sub-Twin wins over its parent when both
        // technically contain the file (matches the "enclosing twin"
        // rule — nearest twin.toml wins).
        for child in &self.children {
            if let Some(t) = child.find_owning(handle) {
                return Some(t);
            }
        }
        if handle.is_under(&self.root_handle()) {
            Some(self)
        } else {
            None
        }
    }

    /// Iterate only files classified as [`Document`](FileKind::Document).
    pub fn documents(&self) -> impl Iterator<Item = &FileEntry> {
        self.files
            .iter()
            .filter(|e| matches!(e.kind, FileKind::Document(_)))
    }

    /// Iterate only files classified as [`FileReference`](FileKind::FileReference).
    pub fn file_references(&self) -> impl Iterator<Item = &FileEntry> {
        self.files
            .iter()
            .filter(|e| matches!(e.kind, FileKind::FileReference))
    }

    /// Returns true if this Twin has a loaded manifest (i.e. `twin.toml`
    /// exists on disk).
    pub fn has_manifest(&self) -> bool {
        self.manifest.is_some()
    }

    /// Walk the folder again and replace the file index. Useful after
    /// external edits (creating / deleting files outside LunCoSim).
    pub fn reload(&mut self) -> Result<(), TwinError> {
        let fresh = Twin::index(self.root.clone(), self.manifest.is_some())?;
        self.files = fresh.files;
        Ok(())
    }

    /// Add the file at `path`, just created inside this Twin, to the index of
    /// this Twin and of the child that holds it. The index keeps the files a
    /// scan of the folder would list. Returns whether the index changed.
    pub fn index_file(&mut self, path: &Path) -> bool {
        let mut added = false;
        for child in &mut self.children {
            added |= child.index_file(path);
        }
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return added;
        };
        let folders = relative.parent().map_or(0, |dir| dir.components().count());
        let hidden = relative.parent().is_some_and(|dir| {
            dir.components()
                .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
        });
        if hidden
            || relative == Path::new(MANIFEST_FILENAME)
            || (folders > 0 && self.manifest.is_none())
        {
            return added;
        }
        if let Err(place) = self
            .files
            .binary_search_by(|entry| entry.relative_path.as_path().cmp(relative))
        {
            self.files.insert(
                place,
                FileEntry {
                    relative_path: relative.to_path_buf(),
                    kind: FileKind::classify(relative),
                },
            );
            added = true;
        }
        added
    }

    /// Write the current manifest to `<root>/twin.toml`. Returns an error
    /// if `self.manifest` is `None` (there is nothing to save).
    pub fn save_manifest(&self) -> Result<(), TwinError> {
        let manifest = self.manifest.as_ref().ok_or(TwinError::NoManifest)?;
        manifest.write(&self.root.join(MANIFEST_FILENAME))
    }

    /// Promote a plain folder to a Twin by writing an initial `twin.toml`.
    ///
    /// Sets `self.manifest` to the provided manifest and persists it. No-op
    /// on the file index (the files are the same; only the manifest
    /// appeared). Mints a [`uuid`](manifest::TwinManifest::uuid) on the
    /// manifest if absent so the promoted Twin has a stable cross-session
    /// identity from the moment it's saved.
    pub fn promote_to_twin(&mut self, manifest: TwinManifest) -> Result<(), TwinError> {
        let mut manifest = manifest;
        manifest.ensure_uuid();
        manifest.write(&self.root.join(MANIFEST_FILENAME))?;
        self.manifest = Some(manifest);
        Ok(())
    }
}

fn is_sysml_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("sysml") || extension.eq_ignore_ascii_case("kerml")
        })
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_joins_the_index_a_scan_would_build() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        write(
            &root.join(MANIFEST_FILENAME),
            "name = \"t\"\nversion = \"0.1.0\"\n",
        );
        write(&root.join("scenes/b.usda"), "#usda 1.0\n");
        let TwinMode::Twin(mut twin) = TwinMode::open(root).unwrap() else {
            panic!("a folder with a manifest is a Twin");
        };
        for name in ["scenes/a.usda", ".hidden/c.usda"] {
            write(&root.join(name), "#usda 1.0\n");
        }
        assert!(twin.index_file(&twin.root.join("scenes/a.usda")));
        assert!(!twin.index_file(&twin.root.join("scenes/a.usda")));
        assert!(!twin.index_file(&twin.root.join(".hidden/c.usda")));
        let mut scanned = twin.clone();
        scanned.reload().unwrap();
        let names = |twin: &Twin| -> Vec<PathBuf> {
            twin.files()
                .iter()
                .map(|file| file.relative_path.clone())
                .collect()
        };
        assert_eq!(names(&twin), names(&scanned));
    }

    fn write(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            lunco_storage::ensure_directory_sync(parent).unwrap();
        }
        lunco_storage::write_file_sync(path, contents.as_bytes()).unwrap();
    }

    #[test]
    fn orphan_file_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("lonely.mo");
        write(&file, "model Lonely end Lonely;");

        match TwinMode::open(&file).unwrap() {
            TwinMode::Orphan(p) => assert_eq!(p, file),
            _ => panic!("expected Orphan mode"),
        }
    }

    #[test]
    fn folder_mode_no_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("a.mo"), "model A end A;");
        write(&tmp.path().join("b.usda"), "#usda 1.0\n");
        write(&tmp.path().join("regolith.png"), "");
        write(&tmp.path().join("nested/twin.toml"), "invalid manifest [");
        write(
            &tmp.path().join("nested/hidden.mo"),
            "model Hidden end Hidden;",
        );

        match TwinMode::open(tmp.path()).unwrap() {
            TwinMode::Folder(twin) => {
                assert!(!twin.has_manifest());
                assert_eq!(twin.files().len(), 3);
                assert_eq!(twin.documents().count(), 2);
                assert_eq!(twin.file_references().count(), 1);
            }
            _ => panic!("expected Folder mode"),
        }
    }

    #[test]
    fn open_uses_canonical_root_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let expected = tmp.path().canonicalize().unwrap();
        let TwinMode::Folder(twin) = TwinMode::open(&tmp.path().join(".")).unwrap() else {
            panic!("expected Folder mode");
        };
        assert_eq!(twin.root, expected);

        #[cfg(unix)]
        {
            let alias_parent = tempfile::tempdir().unwrap();
            let alias = alias_parent.path().join("root-alias");
            lunco_storage::create_directory_symlink_sync(tmp.path(), &alias).unwrap();
            let TwinMode::Folder(twin) = TwinMode::open(&alias).unwrap() else {
                panic!("expected Folder mode");
            };
            assert_eq!(twin.root, expected);
        }
    }

    #[test]
    fn indexed_file_roots_are_extension_agnostic_and_minimal() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            &tmp.path().join("twin.toml"),
            "name = \"index\"\nversion = \"0.1.0\"\n",
        );
        write(&tmp.path().join("models/Vehicle/package.mo"), "");
        write(&tmp.path().join("models/Vehicle/Sub/Part.MO"), "");
        write(&tmp.path().join("examples/Example.mo"), "");
        write(&tmp.path().join("examples/Example.rhai"), "");

        let TwinMode::Twin(twin) = TwinMode::open(tmp.path()).unwrap() else {
            panic!("expected Twin mode");
        };

        assert_eq!(
            twin.discover_indexed_file_roots(".mo"),
            vec![PathBuf::from("examples"), PathBuf::from("models/Vehicle")]
        );
        assert_eq!(
            twin.discover_indexed_file_roots("rhai"),
            vec![PathBuf::from("examples")]
        );
    }

    #[test]
    fn checked_sysml_sources_are_manifest_scoped_and_root_first() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            &tmp.path().join("twin.toml"),
            r#"
name = "sysml_twin"
version = "0.1.0"

[sysml]
root = "requirements/main.sysml"
paths = ["requirements"]
"#,
        );
        write(
            &tmp.path().join("requirements/part.sysml"),
            "package Part {}",
        );
        write(
            &tmp.path().join("requirements/main.sysml"),
            "package Main {}",
        );
        write(
            &tmp.path().join("notes/ignored.sysml"),
            "package Ignored {}",
        );

        let TwinMode::Twin(twin) = TwinMode::open(tmp.path()).unwrap() else {
            panic!("expected Twin mode");
        };
        assert_eq!(
            twin.discover_sysml_sources_checked().unwrap(),
            vec![
                PathBuf::from("requirements/main.sysml"),
                PathBuf::from("requirements/part.sysml")
            ]
        );
    }

    #[test]
    fn checked_sysml_sources_reject_a_missing_or_excluded_root() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            &tmp.path().join("twin.toml"),
            r#"
name = "invalid_sysml_twin"
version = "0.1.0"

[sysml]
root = "requirements/missing.sysml"
paths = ["requirements"]
"#,
        );
        write(
            &tmp.path().join("requirements/actual.sysml"),
            "package Actual {}",
        );

        let TwinMode::Twin(twin) = TwinMode::open(tmp.path()).unwrap() else {
            panic!("expected Twin mode");
        };
        let errors = twin.discover_sysml_sources_checked().unwrap_err();
        assert!(
            errors.iter().any(|error| error.contains("is not indexed")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|error| error.contains("excluded by")),
            "{errors:?}"
        );
    }

    #[test]
    fn component_registry_requires_unique_owned_requirement_and_verification() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            &tmp.path().join("twin.toml"),
            r#"
name = "component_twin"
version = "0.1.0"

[sysml]
paths = ["requirements"]

[[components]]
name = "lander.bus"
requirements = "requirements/bus.sysml"
verification = "Bus::Verify"
usd_path = "/World/Lander/Bus"

[[components]]
name = "rover.wheels"
requirements = "requirements/wheels.sysml"
verification = "Wheels::Verify"
usd_path = "/World/Rover/Wheels"

[verification]
[[verification.cases]]
name = "Bus::Verify"
scene = "tests/bus.usda"
script = "tests/bus.rhai"

[[verification.cases]]
name = "Wheels::Verify"
scene = "tests/wheels.usda"
script = "tests/wheels.rhai"
"#,
        );
        for (path, contents) in [
            ("requirements/bus.sysml", "package Bus {}"),
            ("requirements/wheels.sysml", "package Wheels {}"),
            ("tests/bus.usda", "#usda 1.0\n"),
            ("tests/wheels.usda", "#usda 1.0\n"),
            ("tests/bus.rhai", ""),
            ("tests/wheels.rhai", ""),
        ] {
            write(&tmp.path().join(path), contents);
        }
        let TwinMode::Twin(twin) = TwinMode::open(tmp.path()).unwrap() else {
            panic!("expected Twin mode");
        };
        let errors = twin.component_registry_errors();
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn component_registry_rejects_shared_acceptance_artifacts() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            &tmp.path().join("twin.toml"),
            r#"
name = "invalid_component_twin"
version = "0.1.0"

[[components]]
name = "a"
requirements = "a.sysml"
verification = "A::Verify"

[[components]]
name = "b"
requirements = "a.sysml"
verification = "A::Verify"

[verification]
[[verification.cases]]
name = "A::Verify"
scene = "test.usda"
script = "test.rhai"
"#,
        );
        write(&tmp.path().join("a.sysml"), "package A {}");
        write(&tmp.path().join("test.usda"), "#usda 1.0\n");
        write(&tmp.path().join("test.rhai"), "");
        let TwinMode::Twin(twin) = TwinMode::open(tmp.path()).unwrap() else {
            panic!("expected Twin mode");
        };
        let errors = twin.component_registry_errors();
        assert!(
            errors
                .iter()
                .any(|error| error.contains("share requirement source"))
        );
        assert!(
            errors
                .iter()
                .any(|error| error.contains("share verification `A::Verify`"))
        );
        assert!(
            errors
                .iter()
                .any(|error| error.contains("share verification scene"))
        );
        assert!(
            errors
                .iter()
                .any(|error| error.contains("share verification script"))
        );
    }

    #[test]
    fn twin_mode_with_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            &tmp.path().join("twin.toml"),
            r#"
name = "test_twin"
version = "0.1.0"
"#,
        );
        write(&tmp.path().join("rover.mo"), "model Rover end Rover;");

        match TwinMode::open(tmp.path()).unwrap() {
            TwinMode::Twin(twin) => {
                assert!(twin.has_manifest());
                assert_eq!(twin.manifest.as_ref().unwrap().name, "test_twin");
                // twin.toml itself is NOT in the file index
                assert_eq!(twin.files().len(), 1);
                assert_eq!(twin.documents().count(), 1);
            }
            _ => panic!("expected Twin mode"),
        }
    }

    #[test]
    fn dotfile_directories_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("a.mo"), "model A end A;");
        write(&tmp.path().join(".lunco/layout.json"), "{}");
        write(&tmp.path().join(".git/config"), "");

        let TwinMode::Folder(twin) = TwinMode::open(tmp.path()).unwrap() else {
            panic!("expected Folder mode");
        };
        assert_eq!(twin.files().len(), 1, "dotfile dirs should not be indexed");
    }

    #[test]
    fn promote_folder_to_twin() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("thing.mo"), "model Thing end Thing;");

        let TwinMode::Folder(mut twin) = TwinMode::open(tmp.path()).unwrap() else {
            panic!("expected Folder mode");
        };
        assert!(!twin.has_manifest());

        let manifest = TwinManifest {
            name: "promoted".into(),
            description: None,
            version: "0.1.0".into(),
            uuid: None,
            default_perspective: None,
            children: vec![],
            dependencies: vec![],
            usd: None,
            sysml: None,
            verification: None,
            components: Vec::new(),
            modelica: None,
            journal: None,
            native_plugins: Vec::new(),
            settings: Default::default(),
            requires: Default::default(),
            network: None,
            documents: Default::default(),
        };
        twin.promote_to_twin(manifest).unwrap();
        assert!(twin.has_manifest());
        assert!(matches!(
            lunco_storage::entry_kind_file_sync(&tmp.path().join("twin.toml")),
            Ok(lunco_storage::StorageEntryKind::File)
        ));

        // Re-opening picks up the manifest → now in Twin mode.
        let TwinMode::Twin(twin2) = TwinMode::open(tmp.path()).unwrap() else {
            panic!("expected Twin mode after promotion");
        };
        let m = twin2.manifest.unwrap();
        assert_eq!(m.name, "promoted");
        assert!(m.uuid.is_some(), "promote_to_twin must mint a uuid");
    }

    #[test]
    fn reload_picks_up_new_files() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("one.mo"), "model One end One;");

        let TwinMode::Folder(mut twin) = TwinMode::open(tmp.path()).unwrap() else {
            panic!();
        };
        assert_eq!(twin.files().len(), 1);

        write(&tmp.path().join("two.mo"), "model Two end Two;");
        twin.reload().unwrap();
        assert_eq!(twin.files().len(), 2);
    }

    #[test]
    fn save_manifest_fails_without_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("a.mo"), "");
        let TwinMode::Folder(twin) = TwinMode::open(tmp.path()).unwrap() else {
            panic!();
        };
        assert!(matches!(twin.save_manifest(), Err(TwinError::NoManifest)));
    }

    #[test]
    fn missing_path_errors() {
        let err = TwinMode::open(Path::new("/definitely/does/not/exist/12345"));
        assert!(err.is_err());
    }

    fn write_manifest(path: &Path, toml_body: &str) {
        write(path, toml_body);
    }

    #[test]
    fn recursive_twin_loads_local_children() {
        // Layout:
        //   root/twin.toml  (children: rover/, lander/)
        //   root/rover/twin.toml
        //   root/rover/Rover.mo
        //   root/lander/Lander.mo   (no twin.toml — child still loads as Folder)
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_manifest(
            &root.join("twin.toml"),
            r#"
name = "mission"
version = "0.1.0"

[[children]]
name = "rover"
path = "rover"

[[children]]
name = "lander"
path = "lander"
"#,
        );
        write_manifest(
            &root.join("rover/twin.toml"),
            r#"
name = "rover"
version = "0.1.0"
"#,
        );
        write(&root.join("rover/Rover.mo"), "model Rover end Rover;");
        write(&root.join("lander/Lander.mo"), "model Lander end Lander;");

        let TwinMode::Twin(t) = TwinMode::open(root).unwrap() else {
            panic!("expected Twin mode");
        };
        assert_eq!(t.children().len(), 2);
        assert_eq!(t.children()[0].manifest.as_ref().unwrap().name, "rover");
        // Second child had no manifest — loaded as Folder-variant twin.
        assert!(t.children()[1].manifest.is_none());
    }

    #[test]
    fn missing_child_folder_is_tolerated() {
        let tmp = tempfile::tempdir().unwrap();
        write_manifest(
            &tmp.path().join("twin.toml"),
            r#"
name = "broken"
version = "0.1.0"

[[children]]
name = "ghost"
path = "does_not_exist"
"#,
        );
        let TwinMode::Twin(t) = TwinMode::open(tmp.path()).unwrap() else {
            panic!("expected Twin mode");
        };
        assert_eq!(t.children().len(), 0);
        // Manifest entry is still visible to the UI so it can surface
        // a "missing child" warning.
        assert_eq!(t.manifest.unwrap().children.len(), 1);
    }

    #[test]
    fn child_path_cannot_escape_the_parent_twin() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        lunco_storage::ensure_directory_sync(&outside).unwrap();
        write_manifest(
            &tmp.path().join("twin.toml"),
            r#"
name = "parent"
version = "0.1.0"

[[children]]
name = "outside"
path = "../outside"
"#,
        );

        assert!(matches!(
            TwinMode::open(tmp.path()),
            Err(TwinError::PathOutsideRoot { .. })
        ));
    }

    #[test]
    fn default_scene_cannot_escape_the_twin_root() {
        let tmp = tempfile::tempdir().unwrap();
        write_manifest(
            &tmp.path().join("twin.toml"),
            r#"
name = "parent"
version = "0.1.0"

[usd]
default_scene = "../outside.usda"
"#,
        );

        assert!(matches!(
            TwinMode::open(tmp.path()),
            Err(TwinError::PathOutsideRoot { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_child_cannot_escape_the_parent_twin() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        lunco_storage::create_directory_symlink_sync(outside.path(), &tmp.path().join("linked"))
            .unwrap();
        write_manifest(
            &tmp.path().join("twin.toml"),
            r#"
name = "parent"
version = "0.1.0"

[[children]]
name = "outside"
path = "linked"
"#,
        );

        assert!(matches!(
            TwinMode::open(tmp.path()),
            Err(TwinError::PathOutsideRoot { .. })
        ));
    }

    #[test]
    fn owns_predicate_respects_hierarchy() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_manifest(
            &root.join("twin.toml"),
            r#"
name = "parent"
version = "0.1.0"

[[children]]
name = "sub"
path = "sub"
"#,
        );
        write_manifest(
            &root.join("sub/twin.toml"),
            r#"
name = "sub"
version = "0.1.0"
"#,
        );
        write(&root.join("top.mo"), "model Top end Top;");
        write(&root.join("sub/inner.mo"), "model Inner end Inner;");

        let TwinMode::Twin(parent) = TwinMode::open(root).unwrap() else {
            panic!();
        };

        let top_handle = lunco_storage::StorageHandle::File(root.join("top.mo"));
        let inner_handle = lunco_storage::StorageHandle::File(root.join("sub/inner.mo"));
        let outside =
            lunco_storage::StorageHandle::File(tmp.path().parent().unwrap().join("elsewhere.mo"));

        assert!(parent.owns(&top_handle));
        assert!(parent.owns(&inner_handle));
        assert!(!parent.owns(&outside));

        // find_owning picks the deepest match: `sub` for the inner file.
        assert_eq!(
            parent.find_owning(&inner_handle).unwrap().root,
            root.join("sub")
                .canonicalize()
                .unwrap_or_else(|_| root.join("sub"))
        );
        assert_eq!(parent.find_owning(&top_handle).unwrap().root, parent.root);
        assert!(parent.find_owning(&outside).is_none());
    }

    #[test]
    fn owns_rejects_a_path_that_cannot_be_canonicalized() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_manifest(
            &root.join("twin.toml"),
            r#"
name = "parent"
version = "0.1.0"
"#,
        );
        let TwinMode::Twin(parent) = TwinMode::open(root).unwrap() else {
            panic!();
        };

        let missing = lunco_storage::StorageHandle::File(root.join("missing.mo"));
        assert!(!parent.owns(&missing));
        assert!(parent.find_owning(&missing).is_none());
    }

    #[test]
    fn walk_visits_every_twin_in_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_manifest(
            &root.join("twin.toml"),
            r#"
name = "a"
version = "0.1.0"

[[children]]
name = "b"
path = "b"

[[children]]
name = "c"
path = "c"
"#,
        );
        write_manifest(
            &root.join("b/twin.toml"),
            r#"
name = "b"
version = "0.1.0"
"#,
        );
        write_manifest(
            &root.join("c/twin.toml"),
            r#"
name = "c"
version = "0.1.0"
"#,
        );

        let TwinMode::Twin(t) = TwinMode::open(root).unwrap() else {
            panic!();
        };
        let names: Vec<String> = t
            .walk()
            .map(|t| t.manifest.as_ref().unwrap().name.clone())
            .collect();
        assert_eq!(names, vec!["a", "b", "c"]);
    }

    #[test]
    fn modelica_search_path_cannot_escape_twin_root() {
        let tmp = tempfile::tempdir().unwrap();
        write_manifest(
            &tmp.path().join(MANIFEST_FILENAME),
            r#"
name = "unsafe"
version = "0.1.0"

[modelica]
paths = ["../outside"]
"#,
        );

        let result = TwinMode::open(tmp.path());
        assert!(matches!(result, Err(TwinError::PathOutsideRoot { .. })));
    }
}
