//! File/Twin preflight facts with one-shot runtime preparation and native CLI.
//!
//! Runtime file queries admit a typed source once, read and prepare pure facts
//! through the existing asynchronous asset boundary, then consume the exact
//! operation. Pure policy over immutable facts prepares in that job.
//! Publication checks exact source,
//! runtime, mount and policy bindings. Browser tasks use its cooperative executor.
//! Native CLI and source-session constructors retain their bounded synchronous
//! transport. Validation does not launch a solver, scene, physics, or rendering.

use bevy::prelude::*;
use lunco_api::queries::{ApiQueryProvider, ApiQueryRegistry};
use lunco_api::{ApiQueryError, ApiQueryResult};
use lunco_api_core::ApiErrorCode;
use lunco_api_core::{ApiValue, api_value};
use lunco_doc::{Diagnostic, DiagnosticSeverity};
use lunco_hooks::HookValue as H;
use lunco_usd_bevy_stage::{UsdRead, canonical::CanonicalStage};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The structured verdict on one asset file. Serialized verbatim as the
/// query's `data` payload.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ValidationReport {
    /// The path as the caller gave it.
    pub path: String,
    /// Asset kind, from the extension: `modelica` | `usd` | `sysml` | `wesl` |
    /// `rhai` | `runtime_ui` (`.css`).
    pub kind: String,
    /// True iff `errors` is empty — the file would survive the load path.
    pub ok: bool,
    /// Human-readable, with `line N:` prefixes where the parser gives them.
    pub errors: Vec<String>,
    /// Non-fatal diagnostics produced by the loader or authored lint policy.
    pub warnings: Vec<String>,
    /// The severity of each line of `warnings` that is lighter than a warning.
    #[serde(skip)]
    pub(crate) notes: BTreeMap<String, DiagnosticSeverity>,
    /// Structured findings produced by the authored lint policy. `errors` and
    /// `warnings` remain the concise display surface; automation should use
    /// these stable rule identifiers and fields instead of parsing prose.
    pub findings: Vec<ValidationFinding>,
    /// Kind-specific extras: `model`/`params`/`inputs` (.mo),
    /// `wheel_prims` (.usda), `shader_params` (.wesl).
    pub info: serde_json::Value,
    /// Domain-shaped facts handed to the authored lint rules for this kind
    /// (`apply_lint_policy`). Not part of the API payload — it is the linter's
    /// input, not the caller's answer — so it is skipped on serialization and
    /// taken (not cloned) when the rules run.
    #[serde(skip)]
    pub(crate) lint_facts: Option<H>,
    /// The immutable semantic snapshot backing this report. Kept in-process
    /// for typed query projections; never serialized through `info`/JSON.
    #[serde(skip)]
    pub sysml_analysis: Option<std::sync::Arc<lunco_sysml_ast::SysmlAnalysis>>,
    /// The WESL sources this asset draws with, for a caller that can compile
    /// them (see [`crate::shader_check`]).
    #[serde(skip)]
    pub(crate) shaders: Vec<String>,
    /// The Rhai sources this asset's programs run (see [`crate::script_check`]).
    #[serde(skip)]
    pub(crate) scripts: Vec<String>,
    /// Wires that need their shader file before the lint policy runs (see
    /// [`crate::shader_wires::read_shaders`]).
    #[serde(skip)]
    pub(crate) shader_wires: lunco_usd_sim_shader::wires::StageShaderWires,
}

impl ValidationReport {
    pub(crate) fn new(path: &str, kind: &str) -> Self {
        Self {
            path: path.to_string(),
            kind: kind.to_string(),
            ok: true,
            errors: Vec::new(),
            warnings: Vec::new(),
            notes: BTreeMap::new(),
            findings: Vec::new(),
            info: json!({}),
            lint_facts: None,
            sysml_analysis: None,
            shaders: Vec::new(),
            scripts: Vec::new(),
            shader_wires: Default::default(),
        }
    }

    pub(crate) fn error(mut self, msg: impl Into<String>) -> Self {
        self.errors.push(msg.into());
        self.ok = false;
        self
    }

    pub(crate) fn finish(mut self) -> Self {
        self.ok = self.errors.is_empty();
        self
    }

    /// Record one finding of the authored lint policy.
    fn add_finding(&mut self, finding: Diagnostic) {
        let line = finding.summary();
        match finding.severity {
            DiagnosticSeverity::Error => self.errors.push(line),
            DiagnosticSeverity::Warning => self.warnings.push(line),
            lighter => {
                self.notes.insert(line.clone(), lighter);
                self.warnings.push(line);
            }
        }
        self.findings.push(ValidationFinding {
            domain: finding.domain.expect("run_lint sets the requested domain"),
            rule: finding.code.expect("run_lint validates every rule id"),
            severity: finding.severity.as_str().to_owned(),
            subject: finding
                .subject
                .expect("run_lint preserves the subject field"),
            message: finding.message,
        });
    }
}

/// Machine-readable finding emitted by a source or asset lint policy.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ValidationFinding {
    pub domain: String,
    pub rule: String,
    pub severity: String,
    pub subject: String,
    pub message: String,
}

/// Resolve the caller's reference to a disk file, mirroring the engine's
/// `lunco://` mount (`lunco-assets`): a path that exists as given (absolute or
/// cwd-relative — the CLI case) wins; otherwise `lunco://x` and bare library
/// paths resolve against `<cwd>/assets` exactly as the `AssetServer` would.
/// Native-only by construction — there is no local filesystem on wasm.
#[cfg(not(target_arch = "wasm32"))]
fn resolve(reference: &str) -> Result<PathBuf, String> {
    lunco_assets_core::resolve_asset_input(reference, lunco_storage::StorageEntryKind::File)
        .map_err(|error| error.to_string())
}

/// Validate one asset file, dispatching on its extension. Pure: reads the
/// file (and, for `.usda`, its referenced layers) and applies the authored lint
/// policy. A file below a `twin.toml` is read as a file of that Twin, so its
/// `twin:/` paths and the Twins it uses resolve. This is an explicit validation
/// entry point for the CLI and API; a startup subsystem that only needs loader
/// acceptance should use [`validate_asset_loadability`].
#[cfg(not(target_arch = "wasm32"))]
pub fn validate_asset(hooks: &lunco_hooks::HookRegistry, reference: &str) -> ValidationReport {
    validate_file(hooks, reference).0
}

/// [`validate_asset`], and the folder of the Twin that owns the file.
#[cfg(not(target_arch = "wasm32"))]
fn validate_file(
    hooks: &lunco_hooks::HookRegistry,
    reference: &str,
) -> (ValidationReport, Option<PathBuf>) {
    // A reference that names no file is reported by the validation itself.
    let twin = match resolve(reference).map_or(Ok(None), |path| owning_twin(&path)) {
        Ok(twin) => twin,
        Err(error) => {
            return (
                ValidationReport::new(reference, "unknown").error(error),
                None,
            );
        }
    };
    let scope = twin.as_ref().map(|twin| &twin.scope);
    let report = validate_asset_with_policy(reference, Some(hooks), scope);
    (report, twin.map(|twin| twin.root))
}

/// A Twin whose files are read from disk.
pub(crate) struct NativeTwin {
    pub(crate) root: PathBuf,
    pub(crate) logical_identity: String,
    pub(crate) scope: lunco_assets_core::TwinReadScope,
}

/// The Twin that owns `file`: the one with the nearest `twin.toml` above it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn owning_twin(file: &Path) -> Result<Option<NativeTwin>, String> {
    let Some(root) = file
        .parent()
        .and_then(|folder| lunco_workspace::dependency_edit::find_twin_root(folder).ok())
    else {
        return Ok(None);
    };
    let manifest_path = root.join(lunco_twin::MANIFEST_FILENAME);
    let manifest = lunco_twin::TwinManifest::read(&manifest_path)
        .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?;
    let folder = root.file_name().unwrap_or_default().to_string_lossy();
    let name = if manifest.name.is_empty() {
        &*folder
    } else {
        &manifest.name
    };
    let logical_identity =
        lunco_assets_core::twin_source::twin_source_identity(name, manifest.uuid);
    let scope = twin_read_scope(&logical_identity, &root)?;
    Ok(Some(NativeTwin {
        root,
        logical_identity,
        scope,
    }))
}

/// Check whether the runtime loader accepts one asset, without running authored
/// lint policies. Use this from automatic discovery/startup paths that need to
/// hide assets which cannot load; policy lint remains an explicit user action.
/// A Twin source owner supplies its admitted root so authored Twin-qualified
/// composition dependencies use the same context as scene loading.
#[cfg(not(target_arch = "wasm32"))]
pub fn validate_asset_loadability(
    reference: &str,
    twin_root: Option<&lunco_assets_core::TwinReadScope>,
) -> ValidationReport {
    validate_asset_with_policy(reference, None, twin_root)
}

#[cfg(not(target_arch = "wasm32"))]
fn validate_asset_with_policy(
    reference: &str,
    authored_policy: Option<&lunco_hooks::HookRegistry>,
    twin_root: Option<&lunco_assets_core::TwinReadScope>,
) -> ValidationReport {
    let path = match resolve(reference) {
        Ok(p) => p,
        Err(e) => return ValidationReport::new(reference, "unknown").error(e),
    };
    let mut bytes = match read_native_bytes_bounded(&path) {
        Ok(bytes) => bytes,
        Err(error) => return ValidationReport::new(reference, "unknown").error(error.to_string()),
    };
    let recipe = if is_usd_path(&path) {
        let id = match lunco_storage::file_path_to_uri(&path) {
            Ok(id) => id,
            Err(error) => return ValidationReport::new(reference, "usd").error(error.to_string()),
        };
        let engine_root = match engine_assets_root() {
            Ok(root) => root,
            Err(error) => return ValidationReport::new(reference, "usd").error(error.to_string()),
        };
        match lunco_usd_compose::recipe_from_bytes_with_roots(
            &id,
            std::mem::take(&mut bytes),
            Some(engine_root.as_path()),
            twin_root,
            lunco_usd_compose::recipe::StageClosureLimits::default(),
        ) {
            Ok(recipe) => Some(recipe),
            Err(error) => return ValidationReport::new(reference, "usd").error(error.to_string()),
        }
    } else {
        None
    };
    let companions = if crate::runtime_ui_lint::is_stylesheet(&path) {
        bevy::tasks::futures_lite::future::block_on(crate::runtime_ui_lint::read_companions(
            &path.to_string_lossy().replace('\\', "/"),
            |companion| Box::pin(async move { read_native_bytes_bounded(Path::new(&companion)) }),
        ))
    } else {
        crate::runtime_ui_lint::UiCompanions::default()
    };
    let assets = twin_root.map_or(AssetLookup::File, AssetLookup::Twin);
    let (mut report, text) =
        validate_prepared_bytes(reference, &path, bytes, recipe, companions, assets);
    if let Some(hooks) = authored_policy {
        let root = twin_root.map(|scope| scope.root().to_path_buf());
        bevy::tasks::futures_lite::future::block_on(crate::shader_wires::read_shaders(
            &mut report,
            |shader| {
                let file = native_asset_file(&shader, root.as_deref());
                Box::pin(async move { read_native_bytes_bounded(&file?) })
            },
        ));
        apply_lint_policy(hooks, report, &text)
    } else {
        report
    }
}

pub(crate) fn is_usd_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "usd" | "usda" | "usdc"
            )
        })
}

/// Pure facts over the actual read bytes and their composed closure. Transport
/// and authored policy execution belong to the admitting caller.
/// Where the asset paths of a scene are looked up.
#[derive(Clone, Copy)]
pub(crate) enum AssetLookup<'a> {
    /// A source of the running application.
    Mounted {
        origin: &'a bevy::asset::AssetPath<'static>,
        roots: Option<&'a lunco_assets_core::TwinRoots>,
    },
    /// Files of a Twin that is not opened.
    #[cfg(not(target_arch = "wasm32"))]
    Twin(&'a lunco_assets_core::TwinReadScope),
    /// A file outside every known Twin.
    #[cfg(not(target_arch = "wasm32"))]
    File,
}

impl AssetLookup<'_> {
    /// Compose `recipe` and resolve its search paths, as a scene load does.
    pub(crate) fn open(
        self,
        recipe: &lunco_usd_compose::recipe::StageRecipe,
    ) -> anyhow::Result<CanonicalStage> {
        use lunco_assets_core::asset_path::PreparedAssetPaths;
        let mut stage = CanonicalStage::from_recipe(recipe)?;
        let view = stage.view();
        let references = || {
            lunco_usd_bevy_stage::native_paths::native_references_for_prims(
                &view,
                view.prim_paths(),
            )
        };
        let paths = match self {
            Self::Mounted { origin, roots } => {
                PreparedAssetPaths::prepare_on_worker(references(), Some(origin.clone()), roots)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::Twin(scope) => PreparedAssetPaths::prepare_in_scope(references(), scope),
            #[cfg(not(target_arch = "wasm32"))]
            Self::File => return Ok(stage),
        };
        stage.set_native_asset_paths(std::sync::Arc::new(paths));
        Ok(stage)
    }
}

pub(crate) fn validate_prepared_bytes(
    reference: &str,
    path: &Path,
    bytes: Vec<u8>,
    recipe: Option<lunco_usd_compose::recipe::StageRecipe>,
    companions: crate::runtime_ui_lint::UiCompanions,
    assets: AssetLookup<'_>,
) -> (ValidationReport, String) {
    if is_usd_path(path) {
        let report = ValidationReport::new(reference, "usd");
        let Some(recipe) = recipe else {
            return (
                report.error("USD validation requires its prepared layer closure"),
                String::new(),
            );
        };
        let stage = match assets.open(&recipe) {
            Ok(stage) => stage,
            Err(error) => return (report.error(format!("compose: {error}")), String::new()),
        };
        return (
            validate_composed_usd(reference, &stage, &recipe),
            String::new(),
        );
    }
    let text = match lunco_storage::decode_text(bytes) {
        Ok(text) => text,
        Err(error) => {
            return (
                ValidationReport::new(reference, "unknown")
                    .error(format!("source is not UTF-8: {error}")),
                String::new(),
            );
        }
    };
    let ext = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let report = match ext.as_str() {
        "mo" => validate_modelica(reference, path, &text),
        "sysml" | "kerml" => validate_sysml(reference, path, &text),
        "wesl" => validate_wesl(reference, &text),
        "rhai" => validate_rhai(reference, &text),
        "css" => validate_stylesheet(reference, path, &text, &companions),
        other => ValidationReport::new(reference, "unknown").error(format!(
            "unsupported extension `.{other}` — supported: .mo, .usd, .usda, .usdc, .sysml, .kerml, .wesl, .rhai, .css"
        )),
    };
    (report, text)
}

/// The folder that dependency names lead to from the Twin in `root`. A name can
/// also be the own name of the Twin that uses it.
#[cfg(not(target_arch = "wasm32"))]
fn twin_folder<'a>(
    root: &Path,
    names: impl Iterator<Item = &'a str>,
) -> Result<Option<PathBuf>, String> {
    let dependencies =
        lunco_twin::TwinDependencies::read(root).map_err(|error| error.to_string())?;
    let mut folder = root.to_path_buf();
    let mut used = Vec::new();
    for name in names {
        used.push(name);
        if let Some(dependency) = dependencies.folder(used.iter().copied()) {
            folder = dependency.to_path_buf();
            continue;
        }
        used.pop();
        let own = lunco_twin::TwinManifest::read(&folder.join(lunco_twin::MANIFEST_FILENAME))
            .map_err(|error| error.to_string())?
            .name;
        if lunco_assets_core::twin_source_identity(&own, None) != name {
            return Ok(None);
        }
    }
    Ok(Some(folder))
}

/// The file of an asset identifier. An address of the Twin is below `twin`, one
/// of a Twin it uses below that Twin's folder.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn native_asset_file(identifier: &str, twin: Option<&Path>) -> Result<PathBuf, String> {
    match lunco_assets_core::parse_twin_uri(identifier) {
        Some((address, relative)) => {
            let root = twin.ok_or_else(|| format!("`{identifier}` needs its Twin folder"))?;
            let Some((_, names)) = address.split_once(lunco_assets_path::TWIN_DEPENDENCY_SEPARATOR)
            else {
                return Ok(root.join(relative));
            };
            let names = names.split(lunco_assets_path::TWIN_DEPENDENCY_SEPARATOR);
            twin_folder(root, names)?
                .map(|folder| folder.join(relative))
                .ok_or_else(|| {
                    format!(
                        "`{identifier}` names neither its own Twin nor a usable dependency; \
                         `luncosim twin status` lists the names"
                    )
                })
        }
        None => resolve(identifier).map_err(|error| format!("{identifier}: {error}")),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read_native_bytes_bounded(path: &Path) -> Result<Vec<u8>, String> {
    bevy::tasks::futures_lite::future::block_on(lunco_storage::FileStorage::new().read_bounded(
        &lunco_storage::StorageHandle::File(path.to_path_buf()),
        lunco_usd_compose::recipe::StageClosureLimits::default().max_bytes,
    ))
    .map_err(|error| error.to_string())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_native_text_bounded(path: &Path) -> Result<String, String> {
    String::from_utf8(read_native_bytes_bounded(path)?).map_err(|error| error.to_string())
}

// ─── .sysml / .kerml ───────────────────────────────────────────────────────

/// Parse and resolve one SysML source file through the same pure AST boundary
/// used by the runtime document. Standard-library diagnostics are excluded from
/// the report because this pre-flight call concerns only the supplied file.
fn validate_sysml(reference: &str, path: &Path, text: &str) -> ValidationReport {
    let analysis = std::sync::Arc::new(lunco_sysml_ast::SysmlAnalysis::build(
        [(path.to_string_lossy().to_string(), text.to_owned())],
        true,
        lunco_hash::fnv1a64(text.as_bytes()),
    ));
    finish_sysml_report(reference, analysis)
}

fn sysml_diagnostic_messages(analysis: &lunco_sysml_ast::SysmlAnalysis) -> Vec<String> {
    analysis
        .diagnostics()
        .iter()
        .map(|diagnostic| {
            format!(
                "{}:{}..{}: {}",
                diagnostic.file, diagnostic.start, diagnostic.end, diagnostic.message
            )
        })
        .collect()
}

pub(crate) fn finish_sysml_report(
    reference: &str,
    analysis: std::sync::Arc<lunco_sysml_ast::SysmlAnalysis>,
) -> ValidationReport {
    let mut report = ValidationReport::new(reference, "sysml");
    report.errors.extend(sysml_diagnostic_messages(&analysis));
    // The validated report intentionally contains no second, JSON-shaped copy
    // of the semantic AST. `sysml_analysis` is the typed in-process snapshot;
    // the generic AnalyzeSysml query projects only the tables a caller asks
    // for, and Rhai policies own interpretation.
    // Structural validation projects its full lint facts only when it executes
    // policy. Analysis queries project their requested tables from this snapshot.
    report.sysml_analysis = Some(analysis);
    report.finish()
}

/// One Twin-level lint finding in the pre-flight response.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TwinValidationFinding {
    /// Stable authored rule id.
    pub rule: String,
    /// Policy severity.
    pub severity: String,
    /// Name or Twin subject involved.
    pub subject: String,
    /// Actionable diagnostic text.
    pub message: String,
}

/// Read-only Twin-wide resolver namespace pre-flight report.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TwinValidationReport {
    /// Folder supplied by the caller.
    pub path: String,
    /// Twin display name, or the folder name for an unmanifested folder.
    pub twin: String,
    /// Absolute root inspected by the namespace reader.
    pub root: String,
    /// `warn` by default; `error` makes collisions fail the report.
    pub policy: String,
    /// True iff no policy finding has error severity and the Twin opened.
    pub ok: bool,
    /// Error-severity policy findings and open/read failures.
    pub errors: Vec<String>,
    /// Warning/info policy findings.
    pub warnings: Vec<String>,
    /// The severity of each line of `warnings` that is lighter than a warning.
    #[serde(skip)]
    pub(crate) notes: BTreeMap<String, DiagnosticSeverity>,
    /// Every resolver entry used to form the collision index.
    pub entries: Vec<crate::twin_lint::NamespaceEntry>,
    /// Only names ambiguous in an actual resolver scope.
    pub collisions: Vec<crate::twin_lint::NamespaceCollision>,
    /// Source files the read-only index could not inspect.
    pub read_errors: Vec<String>,
    /// Structured policy findings, for callers that do not parse display lines.
    pub findings: Vec<TwinValidationFinding>,
    /// Every loadable scene of the Twin, validated as `ValidateAsset` validates
    /// one `.usda` file. A scene error fails the Twin report.
    pub scenes: Vec<ValidationReport>,
}

#[cfg(not(target_arch = "wasm32"))]
fn twin_validation_error(
    reference: &str,
    policy: &str,
    message: impl Into<String>,
) -> TwinValidationReport {
    let message = message.into();
    TwinValidationReport {
        path: reference.to_string(),
        twin: String::new(),
        root: String::new(),
        policy: policy.to_string(),
        ok: false,
        errors: vec![message],
        warnings: Vec::new(),
        notes: BTreeMap::new(),
        entries: Vec::new(),
        collisions: Vec::new(),
        read_errors: Vec::new(),
        findings: Vec::new(),
        scenes: Vec::new(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_twin_root(reference: &str) -> Result<PathBuf, String> {
    lunco_assets_core::resolve_asset_input(reference, lunco_storage::StorageEntryKind::Directory)
        .map_err(|error| error.to_string())
}

/// Validate all resolver namespaces visible from one Twin folder.
///
/// This is the pure pre-flight counterpart of `RunLint { scope: "twin" }`:
/// both call the same Twin inspector and authored `lint.twin` policy. The
/// explicit folder argument keeps this API independent of an active ECS
/// workspace and makes it suitable for CI. `functions` are what the scripting
/// engine of this program offers to the Twin's scripts.
#[cfg(not(target_arch = "wasm32"))]
pub fn validate_twin(
    hooks: &lunco_hooks::HookRegistry,
    tools: &lunco_tools::ToolRegistry,
    functions: &crate::script_check::ScriptFunctions,
    reference: &str,
    requested_policy: &str,
) -> TwinValidationReport {
    let policy = match crate::twin_lint::policy_name(requested_policy) {
        Ok(policy) => policy,
        Err(message) => return twin_validation_error(reference, requested_policy, message),
    };
    let root = match resolve_twin_root(reference) {
        Ok(root) => root,
        Err(message) => return twin_validation_error(reference, policy, message),
    };
    let mode = match lunco_twin::TwinMode::open(&root) {
        Ok(mode) => mode,
        Err(error) => return twin_validation_error(reference, policy, error.to_string()),
    };
    let twin = match mode {
        lunco_twin::TwinMode::Folder(twin) | lunco_twin::TwinMode::Twin(twin) => twin,
        lunco_twin::TwinMode::Orphan(path) => {
            return twin_validation_error(
                reference,
                policy,
                format!(
                    "Twin validation requires a folder, got file `{}`",
                    path.display()
                ),
            );
        }
    };
    let snapshot = crate::twin_lint::inspect_twin(tools, &twin);
    let mut findings =
        lunco_lint::run_lint(hooks, "twin", crate::twin_lint::facts(&snapshot, policy));
    for manifest in &snapshot.runtime_ui {
        findings.extend(lunco_lint::run_lint(hooks, "runtime_ui", manifest.clone()));
    }
    let source_name = lunco_assets_core::twin_source::logical_twin_source_identity(&twin);
    let scope = match twin_read_scope(&source_name, &twin.root) {
        Ok(scope) => scope,
        Err(message) => return twin_validation_error(reference, policy, message),
    };
    let mut scenes = crate::parallel::map(&twin.loadable_scenes(), |scene| {
        let mut report = validate_asset_with_policy(
            &twin.root.join(&scene.relative_path).to_string_lossy(),
            Some(hooks),
            Some(&scope),
        );
        report.path = scene.relative_path.to_string_lossy().replace('\\', "/");
        report
    });
    crate::script_check::check_reports(
        &mut scenes.iter_mut().collect::<Vec<_>>(),
        Some(&twin.root),
        functions,
    );
    let observers = twin
        .manifest
        .as_ref()
        .and_then(|manifest| manifest.verification.as_ref())
        .map(|verification| {
            verification
                .cases
                .iter()
                .map(|case| case.script.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut registry_errors =
        crate::twin_lint::TwinInspectionInput::capture(tools, &twin).registry_errors;
    registry_errors.extend(crate::script_check::check_files(
        &twin.root,
        &source_name,
        observers,
        functions,
    ));
    finish_twin_report(
        reference,
        policy,
        snapshot,
        registry_errors,
        findings,
        scenes,
    )
}

/// The read scope Twin validation composes scenes under, so `twin:/` and
/// `twin://` references bind to the Twin, the Twins it uses, and the asset
/// routes each of them declares.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn twin_read_scope(
    source_name: &str,
    root: &Path,
) -> Result<lunco_assets_core::TwinReadScope, String> {
    lunco_assets_catalog::read_twin_scope(source_name, root)
}

pub(crate) fn finish_twin_report(
    reference: &str,
    policy: &str,
    snapshot: crate::twin_lint::TwinNamespaceSnapshot,
    registry_errors: Vec<String>,
    lint_findings: Vec<Diagnostic>,
    scenes: Vec<ValidationReport>,
) -> TwinValidationReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut notes = BTreeMap::new();
    let mut findings = Vec::with_capacity(lint_findings.len());
    for finding in lint_findings {
        let line = finding.summary();
        match finding.severity {
            DiagnosticSeverity::Error => errors.push(line),
            DiagnosticSeverity::Warning => warnings.push(line),
            lighter => {
                notes.insert(line.clone(), lighter);
                warnings.push(line);
            }
        }
        findings.push(TwinValidationFinding {
            rule: finding.code.expect("run_lint validates every rule id"),
            severity: finding.severity.as_str().to_string(),
            subject: finding
                .subject
                .expect("run_lint preserves the subject field"),
            message: finding.message,
        });
    }
    errors.extend(registry_errors);
    errors.extend(snapshot.read_errors.iter().cloned());
    for scene in &scenes {
        errors.extend(
            scene
                .errors
                .iter()
                .map(|error| format!("scene {}: {error}", scene.path)),
        );
        warnings.extend(
            scene
                .warnings
                .iter()
                .map(|warning| format!("scene {}: {warning}", scene.path)),
        );
        notes.extend(
            scene
                .notes
                .iter()
                .map(|(note, severity)| (format!("scene {}: {note}", scene.path), *severity)),
        );
    }
    TwinValidationReport {
        path: reference.to_string(),
        twin: snapshot.twin,
        root: snapshot.root,
        policy: policy.to_string(),
        ok: errors.is_empty(),
        errors,
        warnings,
        notes,
        entries: snapshot.entries,
        collisions: snapshot.collisions,
        read_errors: snapshot.read_errors,
        findings,
        scenes,
    }
}

/// Consult the DOMAIN's authored lint rules and fold their findings into the
/// report.
///
/// The checks above are what the LOADER itself would refuse — compiled, because
/// they are the loader's own code paths. This is the other half: rules about what
/// is merely WRONG, authored in `assets/scripting/policy/lint_<domain>.rhai` and
/// installed through deterministic application/Twin policy manifests. One linter per
/// domain: a USD rule, a Modelica rule and a script rule share no vocabulary.
///
/// The facts are the ones the pre-flight already computed — `report.info` per
/// kind, plus the source text for the text-shaped domains — so a rule author gets
/// the same picture the validator has. The USD domain additionally hands over the
/// full physics projection (see [`usd_lint_facts`]).
///
/// Findings never fail a file that the loader would accept: `error` severities
/// join `errors` (and flip `ok`), everything else joins `warnings`.
pub(crate) fn apply_lint_policy(
    hooks: &lunco_hooks::HookRegistry,
    report: ValidationReport,
    text: &str,
) -> ValidationReport {
    let registration = hooks.get(&lunco_lint::hook_id(&report.kind));
    apply_lint_policy_with_registration(
        report,
        text,
        lunco_hooks::RuntimeExecutionContext::unclassified(),
        registration.as_deref(),
    )
}

pub(crate) fn apply_lint_policy_with_registration(
    mut report: ValidationReport,
    text: &str,
    context: lunco_hooks::RuntimeExecutionContext,
    registration: Option<&lunco_hooks::RegisteredHook>,
) -> ValidationReport {
    if report.kind == "unknown" {
        return report;
    }
    if report.kind == "sysml"
        && let Some(analysis) = report.sysml_analysis.as_deref()
    {
        report.lint_facts = Some(lunco_sysml_ast::lint_facts::sysml_facts(analysis));
    }
    let mut facts = vec![
        ("path".to_string(), H::str(report.path.clone())),
        ("kind".to_string(), H::str(report.kind.clone())),
        ("ok".to_string(), H::Bool(report.ok)),
        (
            "errors".to_string(),
            H::Array(report.errors.iter().cloned().map(H::str).collect()),
        ),
        // The source itself, for the text-shaped domains: a rule about a script
        // ("a test scenario that never emits a verdict") needs the text, and
        // shipping it costs one clone of a file already in memory.
        ("source".to_string(), H::str(text.to_string())),
    ];
    // The domain's own facts are MERGED IN AT TOP LEVEL, not nested under a key.
    // A rule must see the identical shape whether it was reached from here or
    // from `RunLint` on the live scene — nest them here and `facts.bodies` is
    // suddenly `facts.subject.bodies`, every USD rule silently matches nothing,
    // and the linter reports a clean bill of health for a broken file. That is
    // exactly what happened the first time this was wired, and what
    // `the_deliberately_broken_scene_still_fails_the_same_gate` now pins.
    if let Some(H::Map(domain_facts)) = report.lint_facts.take() {
        facts.extend(domain_facts);
    }

    for finding in
        lunco_lint::run_lint_with_registration(&report.kind, H::Map(facts), context, registration)
    {
        report.add_finding(finding);
    }
    report.finish()
}

// ─── .mo ────────────────────────────────────────────────────────────────────

/// Rumoca PARSE phase only — the same call + extraction the USD-cosim
/// dispatcher makes (`dispatch_loaded_modelica_sources`). The authored
/// `lint.modelica` policy receives the resulting AST facts. No compile.
fn validate_modelica(reference: &str, path: &Path, text: &str) -> ValidationReport {
    let mut report = ValidationReport::new(reference, "modelica");

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("validate.mo");
    let syntax = rumoca_phase_parse::parse_to_syntax(text, file_name);
    if syntax.has_errors() {
        match syntax.parse_error() {
            Some(joined) => report.errors.extend(joined.lines().map(|l| l.to_string())),
            None => report
                .errors
                .push("parse failed (no diagnostic text from rumoca)".to_string()),
        }
    }

    // Lenient parsing still yields usable name/parameter/input snapshots —
    // same recovery semantics the cosim dispatcher relies on. The lint facts
    // below are projected from this exact AST, not from a second parse.
    let ast = syntax.best_effort();
    let interface = lunco_modelica_ast::ast_extract::parse_model_interface_from_ast(ast);
    let model_name = interface.model_name.clone();
    let parameters: std::collections::BTreeMap<String, f64> = interface
        .parameters
        .iter()
        .map(|(name, value)| (name.clone(), *value))
        .collect();
    let inputs = &interface.inputs;

    // The domain's own facts, for the authored rules. Merged at TOP LEVEL by
    // `apply_lint_policy` — see the warning there about nesting. All
    // declaration and equation facts come from the already-recovered AST.
    report.lint_facts =
        Some(lunco_modelica_ast::lint_facts::modelica_facts_from_interface(ast, &interface));

    report.info = json!({
        "model": model_name,
        "params": parameters,
        "inputs": inputs,
        "input_defaults": interface.input_defaults,
        // Outputs are not knowable at the parse phase — they are the model's
        // variables, which exist only after a compile.
        "outputs": serde_json::Value::Null,
    });
    report.finish()
}

// ─── .usda ──────────────────────────────────────────────────────────────────

/// The `ValidateAsset` checks of one composed USD stage, before its lint
/// policy: the shared reader for single files and for the scenes of a Twin.
pub(crate) fn validate_composed_usd(
    reference: &str,
    stage: &CanonicalStage,
    recipe: &lunco_usd_compose::recipe::StageRecipe,
) -> ValidationReport {
    let mut report = validate_usd_stage(ValidationReport::new(reference, "usd"), stage);
    report.errors.extend(
        recipe
            .dependency_diagnostics
            .iter()
            .map(ToString::to_string),
    );
    report.finish()
}

fn validate_usd_stage(mut report: ValidationReport, stage: &CanonicalStage) -> ValidationReport {
    let view = stage.view();

    // The physics projection the `lint.usd` rules read — the SAME complete facts
    // the live lint command hands them, including USD-sim gear drives, so a rule
    // cannot pass here and fire at load, or the reverse.
    let (lint_facts, control_binding_info, shader_wires) =
        match crate::lint_command::usd_physics_facts_with_control_info(&view) {
            Ok(facts) => facts,
            Err(error) => return report.error(format!("native USD read failed: {error}")),
        };
    report.lint_facts = Some(lint_facts);
    report.shader_wires = shader_wires;
    #[cfg(not(target_arch = "wasm32"))]
    match crate::shader_check::stage_shaders(&view) {
        Ok(shaders) => report.shaders = shaders,
        Err(error) => report.errors.push(error),
    }
    #[cfg(not(target_arch = "wasm32"))]
    match crate::script_check::stage_scripts(&view) {
        Ok(scripts) => report.scripts = scripts,
        Err(error) => report.errors.push(error),
    }

    // Every composed wheel must satisfy the ONE reader both wheel kinds spawn
    // through — `Err(missing)` here is exactly the refusal the spawner logs.
    let attachment_topology = lunco_usd_sim_authoring::collect_wheel_attachment_topology(&view);
    let mut wheel_prims = Vec::new();
    for prim in view.prim_paths() {
        if !view.has_api_schema(&prim, "PhysxVehicleWheelAPI") {
            continue;
        }
        let Some(attachment) = attachment_topology.binding_for(prim.as_str()) else {
            let reason = if attachment_topology.is_invalid(prim.as_str()) {
                "has malformed or ambiguous PhysxVehicleWheelAttachmentAPI topology"
            } else {
                "has no PhysxVehicleWheelAttachmentAPI binding"
            };
            report.errors.push(format!(
                "wheel {} would refuse to spawn — {}",
                prim.as_str(),
                reason
            ));
            wheel_prims.push(json!({
                "prim": prim.as_str(),
                "ok": false,
                "missing": [reason],
            }));
            continue;
        };
        let suspension = openusd::sdf::Path::new(&attachment.suspension).ok();
        let tire = openusd::sdf::Path::new(&attachment.tire).ok();
        match lunco_usd_sim_authoring::WheelParams::read(
            &view,
            &prim,
            suspension.as_ref(),
            tire.as_ref(),
        ) {
            Ok(_) => wheel_prims.push(json!({ "prim": prim.as_str(), "ok": true })),
            Err(missing) => {
                report.errors.push(format!(
                    "wheel {} would refuse to spawn — missing required attributes: {}",
                    prim.as_str(),
                    missing.join(", ")
                ));
                wheel_prims.push(json!({
                    "prim": prim.as_str(),
                    "ok": false,
                    "missing": missing,
                }));
            }
        }
    }
    program_parameter_errors(&view, &mut report.errors);
    report.info = json!({
        "wheel_prims": wheel_prims,
        "control_bindings": control_binding_info,
    });
    report.finish()
}

/// `parameters:*` on program prims, with the rule set the runtime applies:
/// typed scalar values, never connected, never also an input; only Modelica
/// programs take them, and a standalone Modelica program only numeric ones.
/// Whether the model declares each name with that type needs the compiled
/// interface, so the runtime checks it when it admits the program.
fn program_parameter_errors(
    view: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    errors: &mut Vec<String>,
) {
    use lunco_usd_bevy_core::program::{
        ModelicaParameterValue, ProgramBackend, authored_modelica_parameters,
        modelica_network_member_paths, resolve_program,
    };
    let programs = view.prim_paths_matching(&[], &["LunCoProgramAPI"]);
    let mut members = None;
    for prim in programs {
        let values = match authored_modelica_parameters(view, &prim) {
            Ok(values) => values,
            Err(issues) => {
                errors.extend(
                    issues
                        .into_iter()
                        .map(|issue| format!("{}: {}", issue.property, issue.message)),
                );
                continue;
            }
        };
        if values.is_empty() {
            continue;
        }
        // An unresolved source is the program resolver's own diagnostic.
        let Ok(program) = resolve_program(view, &prim) else {
            continue;
        };
        if program.backend != ProgramBackend::Modelica {
            errors.push(format!(
                "{prim}: parameters:* are Modelica parameters, but this program is {:?}",
                program.backend
            ));
            continue;
        }
        let members = members.get_or_insert_with(|| modelica_network_member_paths(view));
        if members.contains(prim.as_str()) {
            continue;
        }
        for (name, value) in &values {
            if matches!(value, ModelicaParameterValue::String(_)) {
                errors.push(format!(
                    "{prim}.parameters:{name}: a standalone Modelica program takes numeric \
                     (Integer, Real, Boolean) parameters only"
                ));
            }
        }
    }
}

/// The shipped `lunco://` root for a parse-only tool.
///
/// Asset-root discovery is shared with the runtime AssetServer. Keeping this
/// function as a thin owner call means validation never guesses a repository
/// layout from the crate's manifest directory.
pub(crate) fn engine_assets_root() -> std::io::Result<PathBuf> {
    lunco_assets_core::assets_dir_abs()
}

// ─── .wesl ──────────────────────────────────────────────────────────────────

/// Parse WESL with Bevy's shared frontend and reflect the material schema.
/// Compiling it needs the engine's shader modules: [`crate::shader_check`].
fn validate_wesl(reference: &str, text: &str) -> ValidationReport {
    let mut report = ValidationReport::new(reference, "wesl");
    if let Err(error) = lunco_materials::validate_shader_syntax(text) {
        report.errors.push(error);
        return report.finish();
    }
    report.shaders = vec![reference.to_owned()];
    match lunco_materials::ParamSchema::parse(text) {
        Some(schema) => {
            let params: Vec<serde_json::Value> = schema
                .fields
                .iter()
                .map(|f| {
                    json!({
                        "name": f.name,
                        "type": format!("{:?}", f.ty),
                        "offset": f.offset,
                        "ui": format!("{:?}", f.ui),
                        "default": f.default.as_ref().map(|d| format!("{d:?}")),
                    })
                })
                .collect();
            if !lunco_materials::is_prop_pickable_source(text) {
                report.warnings.push(
                    "not prop-pickable: declares an `//!@engine` field that is not \
                     prop-fillable per the engine-param registry — the picker will \
                     skip it (it still loads as a scene shader)"
                        .to_string(),
                );
            }
            report.info = json!({
                "shader_params": params,
                "uniform_size": schema.size,
            });
        }
        None => {
            report.warnings.push(
                "no reflectable `Material` struct — the shader exposes no tunable \
                 params and cannot be driven by SetObjectProperty"
                    .to_string(),
            );
            report.info = json!({ "shader_params": [] });
        }
    }
    report.finish()
}

// ─── .css ───────────────────────────────────────────────────────────────────

/// A runtime UI stylesheet: its rules, paired with the manifest beside it and
/// the templates that manifest renders under it, for `lint.runtime_ui`.
fn validate_stylesheet(
    reference: &str,
    path: &Path,
    text: &str,
    companions: &crate::runtime_ui_lint::UiCompanions,
) -> ValidationReport {
    let mut report = ValidationReport::new(reference, "runtime_ui");
    match crate::runtime_ui_lint::parse_stylesheet(text) {
        Ok(rules) => {
            report.info = json!({ "rules": rules.len() });
            report.lint_facts = Some(crate::runtime_ui_lint::facts(
                &path.to_string_lossy().replace('\\', "/"),
                &rules,
                companions,
            ));
            report.finish()
        }
        Err(error) => report.error(error),
    }
}

// ─── .rhai ──────────────────────────────────────────────────────────────────

/// Compile-only — a bare engine with no bindings; nothing runs. Scripts using
/// LunCo's registered functions still compile: rhai resolves names at call
/// time, not compile time. Checking the calls needs the functions of the
/// scripting engine: `script_check`.
fn validate_rhai(reference: &str, text: &str) -> ValidationReport {
    let mut report = ValidationReport::new(reference, "rhai");
    // Preflight and live execution must share the same parser/resource policy.
    // The comparison scenario uses the supported function depth; a bare Rhai
    // engine would reject it before the production scripting engine sees it.
    match compile_rhai(text) {
        Ok(_) => {
            report.scripts = vec![reference.to_owned()];
            report.finish()
        }
        Err(error) => report.error(error),
    }
}

/// Compile a Rhai source with the parser limits of the running engine. The
/// result keeps every call as written; nothing is optimized away. rhai's
/// Display of an error includes "line N, position M".
pub(crate) fn compile_rhai(text: &str) -> Result<rhai::AST, String> {
    let mut engine = lunco_hooks_rhai::new_engine();
    engine.set_optimization_level(rhai::OptimizationLevel::None);
    lunco_hooks_rhai::rhai_limits::apply(&mut engine);
    engine
        .compile(text)
        .map_err(|error| format!("rhai compile: {error}"))
}

// ─── CLI ────────────────────────────────────────────────────────────────────

/// One-shot CLI leg (`luncosim --validate <path>…`): print each report
/// human-readably, return the process exit code (0 = all ok, 1 = any failed).
/// `functions` are what the scripting engine of this program offers to the
/// scripts. A build with the renderer passes `shaders` to compile the shaders
/// that the assets use; without it they are only parsed.
#[cfg(not(target_arch = "wasm32"))]
pub fn run_cli(
    hooks: &lunco_hooks::HookRegistry,
    functions: &crate::script_check::ScriptFunctions,
    paths: &[String],
    shaders: Option<crate::shader_check::ShaderCheck>,
) -> i32 {
    let mut failed = false;
    for p in paths {
        if Path::new(p).is_dir() {
            let mut report = validate_twin(
                hooks,
                &lunco_tools::ToolRegistry::default(),
                functions,
                p,
                "warn",
            );
            if let Some(check) = shaders {
                let root = PathBuf::from(&report.root);
                let mut scenes: Vec<_> = report.scenes.iter_mut().collect();
                let known: Vec<_> = scenes.iter().map(|scene| scene.errors.len()).collect();
                crate::shader_check::check_reports(&mut scenes, Some(&root), check);
                for (scene, known) in report.scenes.iter().zip(known) {
                    let found = scene.errors[known..].iter();
                    report
                        .errors
                        .extend(found.map(|error| format!("scene {}: {error}", scene.path)));
                }
                report.ok = report.errors.is_empty();
            }
            let verdict = if report.ok { "OK" } else { "FAIL" };
            println!(
                "{verdict}  {} (twin, {} scenes)",
                report.path,
                report.scenes.len()
            );
            for e in &report.errors {
                println!("  error: {e}");
            }
            for w in &report.warnings {
                println!("  {}: {w}", warning_label(&report.notes, w));
            }
            failed |= !report.ok;
            continue;
        }
        let (mut report, twin) = validate_file(hooks, p);
        crate::script_check::check_reports(&mut [&mut report], twin.as_deref(), functions);
        if let Some(check) = shaders {
            crate::shader_check::check_reports(&mut [&mut report], twin.as_deref(), check);
        }
        let verdict = if report.ok { "OK" } else { "FAIL" };
        println!("{verdict}  {} ({})", report.path, report.kind);
        for e in &report.errors {
            println!("  error: {e}");
        }
        for w in &report.warnings {
            println!("  {}: {w}", warning_label(&report.notes, w));
        }
        failed |= !report.ok;
    }
    if failed { 1 } else { 0 }
}

/// The severity word in front of one line of a report's `warnings`.
#[cfg(not(target_arch = "wasm32"))]
fn warning_label(notes: &BTreeMap<String, DiagnosticSeverity>, line: &str) -> &'static str {
    notes
        .get(line)
        .copied()
        .unwrap_or(DiagnosticSeverity::Warning)
        .as_str()
}

// ─── API registration ───────────────────────────────────────────────────────

/// `ValidateAsset { path }` admits once; `{ operation_id }` consumes its report.
struct ValidateAssetProvider;

impl ApiQueryProvider for ValidateAssetProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ValidateAsset"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        use crate::preparation::{PreparationPoll, QueryKind};
        match crate::preparation::poll(world, QueryKind::Asset, params)? {
            PreparationPoll::Pending { operation_id } => {
                Ok(Some(crate::preparation::pending(operation_id)))
            }
            PreparationPoll::Failed {
                operation_id,
                diagnostic,
            } => Ok(Some(crate::preparation::failed(operation_id, diagnostic))),
            PreparationPoll::ReadyTwin { .. } => Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "File preparation returned a Twin report",
            )),
            PreparationPoll::Ready {
                operation_id,
                report,
                revisions,
                ..
            } => Ok(Some(crate::preparation::report_envelope(
                operation_id,
                lunco_api_core::api_value_from_serializable(&report)?,
                revisions,
            ))),
        }
    }
}

/// SysML source validation and structural `lint.sysml` policy. Semantic fact
/// selection is provided separately by policy-neutral `AnalyzeSysml`;
/// workflow-specific interpretation belongs to Rhai policies.
struct ValidateSysmlProvider;

impl ApiQueryProvider for ValidateSysmlProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ValidateSysml"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        use crate::preparation::{PreparationPoll, QueryKind};
        let (operation_id, report, revisions) =
            match crate::preparation::poll(world, QueryKind::Sysml, params)? {
                PreparationPoll::Pending { operation_id } => {
                    return Ok(Some(crate::preparation::pending(operation_id)));
                }
                PreparationPoll::Failed {
                    operation_id,
                    diagnostic,
                } => return Ok(Some(crate::preparation::failed(operation_id, diagnostic))),
                PreparationPoll::ReadyTwin { .. } => {
                    return Err(ApiQueryError::new(
                        ApiErrorCode::InternalError,
                        "File preparation returned a Twin report",
                    ));
                }
                PreparationPoll::Ready {
                    operation_id,
                    report,
                    revisions,
                    ..
                } => (operation_id, report, revisions),
            };
        let analysis = report.sysml_analysis.as_deref();
        let source_files: Vec<_> = analysis
            .into_iter()
            .flat_map(|analysis| analysis.files())
            .map(|file| ApiValue::str(file.name.clone()))
            .collect();
        let source_revision = analysis
            .map(|analysis| ApiValue::UInt(analysis.source_revision()))
            .unwrap_or(ApiValue::Unit);
        let findings = lunco_api_core::api_value_from_serializable(&report.findings)?;
        let value = api_value!({
            "path": report.path,
            "kind": report.kind,
            "ok": report.ok,
            "errors": report.errors,
            "warnings": report.warnings,
            "findings": findings,
            "source_files": ApiValue::Array(source_files),
            "source_revision": source_revision,
        });
        Ok(Some(crate::preparation::report_envelope(
            operation_id,
            value,
            revisions,
        )))
    }
}

pub fn analyze_sysml_reference(world: &World, reference: &str) -> ValidationReport {
    validate_sysml_reference(world, reference, false)
}

pub(crate) fn validate_sysml_reference(
    world: &World,
    reference: &str,
    apply_structural_policy: bool,
) -> ValidationReport {
    if let Some(name) = lunco_assets_core::parse_twin_root_uri(reference) {
        return validate_sysml_twin(world, name, reference, apply_structural_policy);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some((name, relative)) = lunco_assets_core::parse_twin_uri(reference) else {
            return validate_asset_with_policy(
                reference,
                apply_structural_policy.then(|| world.resource::<lunco_hooks::HookRegistry>()),
                None,
            );
        };
        let (_, _, roots, authority) = match mounted_sysml_twin(world, name, reference) {
            Ok(twin) => twin,
            Err(report) => return report,
        };
        let path = match roots.resolve_file(&authority, Path::new(relative)) {
            Ok(Some(path)) => path,
            Ok(None) => {
                return ValidationReport::new(reference, "sysml")
                    .error(format!("Twin `{name}` is not mounted"));
            }
            Err(error) => {
                return ValidationReport::new(reference, "sysml")
                    .error(format!("cannot resolve {reference}: {error}"));
            }
        };
        let text = match read_native_text_bounded(&path) {
            Ok(text) => text,
            Err(error) => {
                return ValidationReport::new(reference, "sysml")
                    .error(format!("cannot read {}: {error}", path.display()));
            }
        };
        let kind = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default();
        if !matches!(kind.to_ascii_lowercase().as_str(), "sysml" | "kerml") {
            return ValidationReport::new(reference, "unknown")
                .error("SysML twin:// source path must end in .sysml or .kerml");
        }
        let report = validate_sysml(reference, &path, &text);
        if apply_structural_policy {
            apply_lint_policy(world.resource::<lunco_hooks::HookRegistry>(), report, &text)
        } else {
            report
        }
    }
    #[cfg(target_arch = "wasm32")]
    ValidationReport::new(reference, "sysml").error(
        "Single-file SysML facts are not prepared; use the one-shot AnalyzeSysml/ValidateSysml query or a mounted twin:// source-set snapshot",
    )
}

/// Resolve a stable `twin://<source-identity>` SysML reference to its current
/// mounted Workspace Twin and keep the load lease inside this owner.
pub(crate) fn mounted_sysml_twin<'w>(
    world: &'w World,
    name: &str,
    reference: &str,
) -> Result<
    (
        lunco_workspace::TwinId,
        &'w lunco_twin::Twin,
        &'w lunco_assets_core::TwinRoots,
        String,
    ),
    ValidationReport,
> {
    let Some(workspace) = world.get_resource::<lunco_workspace::WorkspaceResource>() else {
        return Err(ValidationReport::new(reference, "sysml").error(
            "SysML twin:// source query requires the mounted WorkspaceResource; open the Twin first",
        ));
    };
    let Some(roots) = world.get_resource::<lunco_assets_core::TwinRoots>() else {
        return Err(ValidationReport::new(reference, "sysml")
            .error("SysML twin:// source query requires the TwinRoots asset registry"));
    };
    let Some((twin_id, twin)) = workspace
        .twins()
        .find(|(_, twin)| lunco_assets_core::logical_twin_source_identity(twin) == name)
    else {
        return Err(ValidationReport::new(reference, "sysml")
            .error(format!("Twin source `{name}` is not open in the Workspace")));
    };
    let authority = roots
        .authority_for_root(&twin.root)
        .map_err(|_| {
            ValidationReport::new(reference, "sysml")
                .error(format!("Twin source `{name}` is unavailable"))
        })?
        .ok_or_else(|| {
            ValidationReport::new(reference, "sysml")
                .error(format!("Twin source `{name}` is not mounted"))
        })?;
    Ok((twin_id, twin, roots, authority))
}

/// The prepared, revision-pinned analysis of a mounted Twin's SysML source set.
#[cfg(feature = "sysml-runtime")]
pub(crate) fn prepared_twin_sysml_analysis(
    analyses: &lunco_sysml::TwinSysmlAnalyses,
    name: &str,
    reference: &str,
    twin_id: lunco_workspace::TwinId,
    twin: &lunco_twin::Twin,
) -> Result<std::sync::Arc<lunco_sysml_ast::SysmlAnalysis>, ValidationReport> {
    match analyses.state_for_source_identity(name, twin_id, &twin.root) {
        Some(lunco_sysml::TwinSysmlAnalysisState::Ready(analysis)) => Ok(analysis),
        Some(lunco_sysml::TwinSysmlAnalysisState::Pending) => {
            Err(ValidationReport::new(reference, "sysml").error(format!(
                "Twin `{name}` SysML analysis is preparing asynchronously"
            )))
        }
        Some(lunco_sysml::TwinSysmlAnalysisState::Failed(errors)) => {
            let mut report = ValidationReport::new(reference, "sysml");
            report.errors.extend(errors);
            Err(report.finish())
        }
        None => Err(ValidationReport::new(reference, "sysml").error(format!(
            "Twin `{name}` SysML source set has not been prepared for the current Twin identity"
        ))),
    }
}

/// Typed model access for one SysML reference. A mounted Twin returns its
/// prepared, revision-pinned analysis directly; validation-only lint facts
/// are not rebuilt for each model read. Source diagnostics still reject the
/// model, exactly as they fail [`analyze_sysml_reference`].
pub fn sysml_model_analysis(
    world: &World,
    reference: &str,
) -> Result<std::sync::Arc<lunco_sysml_ast::SysmlAnalysis>, Vec<String>> {
    #[cfg(feature = "sysml-runtime")]
    if let Some(name) = lunco_assets_core::parse_twin_root_uri(reference)
        && let Some(analyses) = world.get_resource::<lunco_sysml::TwinSysmlAnalyses>()
    {
        let (twin_id, twin, _, _) =
            mounted_sysml_twin(world, name, reference).map_err(|report| report.errors)?;
        let analysis = prepared_twin_sysml_analysis(analyses, name, reference, twin_id, twin)
            .map_err(|report| report.errors)?;
        let diagnostics = sysml_diagnostic_messages(&analysis);
        return if diagnostics.is_empty() {
            Ok(analysis)
        } else {
            Err(diagnostics)
        };
    }
    let report = analyze_sysml_reference(world, reference);
    if !report.ok {
        return Err(report.errors);
    }
    report
        .sysml_analysis
        .ok_or_else(|| vec!["SysML source analysis is unavailable".to_owned()])
}

fn validate_sysml_twin(
    world: &World,
    name: &str,
    reference: &str,
    apply_structural_policy: bool,
) -> ValidationReport {
    #[cfg(all(target_arch = "wasm32", not(feature = "sysml-runtime")))]
    let _ = apply_structural_policy;
    let (_twin_id, _twin, roots, authority) = match mounted_sysml_twin(world, name, reference) {
        Ok(twin) => twin,
        Err(report) => return report,
    };
    #[cfg(any(target_arch = "wasm32", feature = "sysml-runtime"))]
    let _ = roots;

    #[cfg(feature = "sysml-runtime")]
    if let Some(analyses) = world.get_resource::<lunco_sysml::TwinSysmlAnalyses>() {
        return match prepared_twin_sysml_analysis(analyses, name, reference, _twin_id, _twin) {
            Ok(analysis) if apply_structural_policy => {
                let policy_source = analysis
                    .files()
                    .iter()
                    .map(|file| file.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                apply_lint_policy(
                    world.resource::<lunco_hooks::HookRegistry>(),
                    finish_sysml_report(reference, analysis),
                    &policy_source,
                )
            }
            Ok(analysis) => finish_sysml_report(reference, analysis),
            Err(report) => report,
        };
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let relative_sources = match _twin.discover_sysml_sources_checked() {
            Ok(sources) => sources,
            Err(errors) => {
                let mut report = ValidationReport::new(reference, "sysml");
                report.errors.extend(
                    errors
                        .into_iter()
                        .map(|error| format!("Twin `{name}` SysML source set: {error}")),
                );
                return report.finish();
            }
        };

        let mut sources = Vec::with_capacity(relative_sources.len());
        let mut policy_source = String::new();
        let mut revision_input = Vec::new();
        for relative in relative_sources {
            let text = match roots.overlay_bytes(&authority, &relative) {
                Ok(Some(bytes)) => match String::from_utf8((*bytes).clone()) {
                    Ok(text) => text,
                    Err(error) => {
                        return ValidationReport::new(reference, "sysml").error(format!(
                            "Twin `{name}` SysML overlay `{}` is not UTF-8: {error}",
                            relative.display()
                        ));
                    }
                },
                Ok(None) => {
                    let path = match roots.resolve_file(&authority, &relative) {
                        Ok(Some(path)) => path,
                        Ok(None) => {
                            return ValidationReport::new(reference, "sysml").error(format!(
                                "Twin `{name}` SysML source `{}` cannot be resolved by TwinRoots",
                                relative.display()
                            ));
                        }
                        Err(error) => {
                            return ValidationReport::new(reference, "sysml").error(format!(
                                "cannot resolve Twin `{name}` SysML source `{}`: {error}",
                                relative.display()
                            ));
                        }
                    };
                    match read_native_text_bounded(&path) {
                        Ok(text) => text,
                        Err(error) => {
                            return ValidationReport::new(reference, "sysml")
                                .error(format!("cannot read {}: {error}", path.display()));
                        }
                    }
                }
                Err(error) => {
                    return ValidationReport::new(reference, "sysml").error(format!(
                        "cannot read Twin `{name}` SysML source `{}`: {error}",
                        relative.display()
                    ));
                }
            };
            let logical = lunco_assets_core::twin_uri(name, &relative);
            revision_input.extend_from_slice(logical.as_bytes());
            revision_input.push(0);
            revision_input.extend_from_slice(text.as_bytes());
            policy_source.push_str(&text);
            policy_source.push('\n');
            sources.push((logical, text));
        }
        let analysis = lunco_sysml_ast::SysmlAnalysis::build_cached(
            sources,
            true,
            lunco_hash::fnv1a64(&revision_input),
        );
        let report = finish_sysml_report(reference, analysis);
        if apply_structural_policy {
            apply_lint_policy(
                world.resource::<lunco_hooks::HookRegistry>(),
                report,
                &policy_source,
            )
        } else {
            report
        }
    }
    #[cfg(target_arch = "wasm32")]
    ValidationReport::new(reference, "sysml").error(format!(
        "Twin `{name}` SysML source set has no prepared analysis for its current owner; install the SysML runtime and prepare the mounted source set",
    ))
}

/// `ValidateTwin { path, policy? }` admits once; `{ operation_id }` consumes its report.
struct ValidateTwinProvider;

impl ApiQueryProvider for ValidateTwinProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ValidateTwin"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        use crate::preparation::{PreparationPoll, QueryKind};
        match crate::preparation::poll(world, QueryKind::Twin, params)? {
            PreparationPoll::Pending { operation_id } => {
                Ok(Some(crate::preparation::pending(operation_id)))
            }
            PreparationPoll::Failed {
                operation_id,
                diagnostic,
            } => Ok(Some(crate::preparation::failed(operation_id, diagnostic))),
            PreparationPoll::ReadyTwin {
                operation_id,
                result: crate::preparation::PreparedTwinResult::Query { report, revisions },
                permit: _permit,
            } => Ok(Some(crate::preparation::report_envelope(
                operation_id,
                report,
                revisions,
            ))),
            PreparationPoll::ReadyTwin { .. } => Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "Twin validation returned a live lint result",
            )),
            PreparationPoll::Ready { .. } => Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "Twin preparation returned an asset report",
            )),
        }
    }
}

/// Register the providers. Called by [`crate::SceneValidationPlugin`], so any
/// host that installs validation answers `ValidateAsset`, `ValidateSysml`, and
/// `ValidateTwin`.
pub fn register(app: &mut App) {
    app.init_resource::<ApiQueryRegistry>();
    app.init_resource::<crate::preparation::QueryPreparations>();
    app.init_resource::<crate::preparation::QueryPreparationLimits>();
    if !app.is_plugin_added::<lunco_core_runtime::AsyncWorkAdmissionPlugin>() {
        app.add_plugins(lunco_core_runtime::AsyncWorkAdmissionPlugin);
    }
    app.add_systems(Update, crate::preparation::retire);
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(ValidateAssetProvider);
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(ValidateSysmlProvider);
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(ValidateTwinProvider);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::script_check::ScriptFunctions;

    /// Write an authored fixture through storage and retain its temporary
    /// directory for the duration of the validation call.
    fn temp_usda(name: &str, body: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(name);
        lunco_storage::write_file_sync(&path, body.as_bytes()).expect("write temp usda");
        (dir, path)
    }

    #[test]
    fn a_script_address_can_use_the_twins_own_name() {
        let temp = tempfile::tempdir().unwrap();
        let root = lunco_storage::canonicalize_file_path(temp.path()).unwrap();
        for (folder, manifest) in [
            (
                "site",
                "name = \"Moon Site\"\nversion = \"1.0.0\"\n\
                 [[dependencies]]\nname = \"lander\"\npath = \"../griffin\"\n",
            ),
            ("griffin", "name = \"griffin\"\nversion = \"1.0.0\"\n"),
        ] {
            std::fs::create_dir(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("twin.toml"), manifest).unwrap();
        }
        let file = |names: &str| {
            native_asset_file(
                &format!("twin://uuid-1{names}/a.rhai"),
                Some(&root.join("site")),
            )
        };
        for (names, folder) in [
            ("", "site"),
            ("+Moon%20Site", "site"),
            ("+lander", "griffin"),
            ("+lander+griffin", "griffin"),
        ] {
            assert_eq!(
                file(names).unwrap(),
                root.join(folder).join("a.rhai"),
                "{names}"
            );
        }
        for names in ["+griffin", "+lander+lander"] {
            assert!(file(names).unwrap_err().contains("luncosim twin status"));
        }
    }

    #[test]
    fn external_twin_scene_resolves_lunco_references_for_preflight() {
        let (_dir, path) = temp_usda(
            "external_twin.usda",
            "#usda 1.0\n\
def Xform \"Battery\" (\n\
    prepend references = @lunco://components/power/battery.usda@</Battery>\n\
)\n{\n}\n",
        );
        let report = validate_asset(
            &lunco_hooks::HookRegistry::default(),
            path.to_str().unwrap(),
        );
        assert!(
            report.ok,
            "an external Twin gets the same lunco:// mount as runtime: {:?}",
            report.errors
        );
    }

    #[test]
    fn twin_validation_composes_scenes_with_twin_root_references() {
        let dir = tempfile::tempdir().expect("temp dir");
        for (relative, body) in [
            (
                "twin.toml",
                "name = \"fixture\"\nversion = \"0.1.0\"\n[usd]\nscenes = [\"scenes/*.usda\"]\n",
            ),
            (
                "scenes/surface.usda",
                "#usda 1.0\n(\n    metersPerUnit = 1\n    subLayers = [@twin:/environments/world.usda@]\n)\n",
            ),
            (
                "environments/world.usda",
                "#usda 1.0\ndef Scope \"World\" {}\n",
            ),
        ] {
            let path = dir.path().join(relative);
            lunco_storage::ensure_directory_sync(path.parent().expect("parent")).expect("parent");
            lunco_storage::write_file_sync(&path, body.as_bytes()).expect("write fixture");
        }

        let report = validate_twin(
            &lunco_hooks::HookRegistry::default(),
            &lunco_tools::ToolRegistry::default(),
            &ScriptFunctions::of_engine(&rhai::Engine::new()),
            dir.path().to_str().unwrap(),
            "warn",
        );

        assert_eq!(report.scenes.len(), 1, "{:?}", report.errors);
        assert!(
            report.scenes[0].errors.is_empty(),
            "{:?}",
            report.scenes[0].errors
        );
    }

    #[test]
    fn twin_validation_finds_a_search_path_like_a_scene_load() {
        let dir = tempfile::tempdir().expect("temp dir");
        for (relative, body) in [
            (
                "twin.toml",
                "name = \"fixture\"\nversion = \"0.1.0\"\n[usd]\nscenes = [\"scenes/*.usda\"]\n"
                    .to_owned(),
            ),
            (
                "scripts/shared.rhai",
                "fn on_tick(me, ctx) { }\n".to_owned(),
            ),
            // Beside the scene, so it hides the broken one below the Twin root.
            (
                "scenes/scripts/near.rhai",
                "fn on_tick(me, ctx) { }\n".to_owned(),
            ),
            ("scripts/near.rhai", "fn on_tick( {\n".to_owned()),
        ]
        .into_iter()
        .chain(["shared", "near", "absent"].map(|script| {
            (
                match script {
                    "shared" => "scenes/shared.usda",
                    "near" => "scenes/near.usda",
                    _ => "scenes/absent.usda",
                },
                format!(
                    "#usda 1.0\n(\n    metersPerUnit = 1\n)\n\
def Scope \"Guide\" (prepend apiSchemas = [\"LunCoProgramAPI\"])\n{{\n\
    uniform token info:implementationSource = \"sourceAsset\"\n\
    uniform asset info:sourceAsset = @scripts/{script}.rhai@\n}}\n"
                ),
            )
        })) {
            let path = dir.path().join(relative);
            lunco_storage::ensure_directory_sync(path.parent().expect("parent")).expect("parent");
            lunco_storage::write_file_sync(&path, body.as_bytes()).expect("write fixture");
        }
        let report = validate_twin(
            &lunco_hooks::HookRegistry::default(),
            &lunco_tools::ToolRegistry::default(),
            &ScriptFunctions::of_engine(&rhai::Engine::new()),
            dir.path().to_str().unwrap(),
            "warn",
        );
        assert_eq!(report.scenes.len(), 3, "{:?}", report.errors);
        assert!(
            matches!(report.errors.as_slice(), [error]
                if error.starts_with("scene scenes/absent.usda: script scripts/absent.rhai:")),
            "{:?}",
            report.errors
        );
        // One of its files by itself is still a file of the Twin.
        for (scene, ok) in [("shared", true), ("near", true), ("absent", false)] {
            let path = dir.path().join(format!("scenes/{scene}.usda"));
            let code = run_cli(
                &lunco_hooks::HookRegistry::default(),
                &ScriptFunctions::of_engine(&rhai::Engine::new()),
                &[path.to_string_lossy().into_owned()],
                None,
            );
            assert_eq!(code == 0, ok, "{scene}");
        }
    }

    #[test]
    fn a_single_file_is_validated_as_a_file_of_its_twin() {
        let dir = tempfile::tempdir().expect("temp dir");
        let scene = dir.path().join("scenes/yard.usda");
        for (relative, body) in [
            ("twin.toml", "name = \"fixture\"\nversion = \"0.1.0\"\n"),
            ("parts/crate.usda", "#usda 1.0\ndef Xform \"Crate\"\n{\n}\n"),
            (
                "scenes/yard.usda",
                "#usda 1.0\ndef Xform \"Yard\" (\n\
    prepend references = @twin:/parts/crate.usda@</Crate>\n)\n{\n}\n",
            ),
        ] {
            let path = dir.path().join(relative);
            lunco_storage::ensure_directory_sync(path.parent().expect("parent")).expect("parent");
            lunco_storage::write_file_sync(&path, body.as_bytes()).expect("write fixture");
        }
        let validate = || {
            validate_asset(
                &lunco_hooks::HookRegistry::default(),
                scene.to_str().unwrap(),
            )
        };
        let report = validate();
        assert!(report.ok, "{:?}", report.errors);

        lunco_storage::write_file_sync(&dir.path().join("twin.toml"), b"name = ")
            .expect("break the manifest");
        let report = validate();
        assert!(
            matches!(report.errors.as_slice(), [error] if error.contains("twin.toml")),
            "{:?}",
            report.errors
        );
    }

    #[test]
    fn twin_validation_reports_a_script_that_cannot_run() {
        let dir = tempfile::tempdir().expect("temp dir");
        let scene = |script: &str| {
            format!(
                "#usda 1.0\n(\n    metersPerUnit = 1\n)\n\
def Scope \"Guide\" (prepend apiSchemas = [\"LunCoProgramAPI\"])\n{{\n\
    uniform token info:implementationSource = \"sourceAsset\"\n\
    uniform asset info:sourceAsset = @../scripts/{script}@\n}}\n"
            )
        };
        for (relative, body) in [
            (
                "twin.toml",
                "name = \"fixture\"\nversion = \"0.1.0\"\n[usd]\nscenes = [\"scenes/*.usda\"]\n\
[verification]\n[[verification.cases]]\nname = \"Fixture::Checked\"\nscene = \"scenes/good.usda\"\nscript = \"scripts/observer.rhai\"\n"
                    .to_owned(),
            ),
            ("scenes/good.usda", scene("good.rhai")),
            ("scenes/bad.usda", scene("bad.rhai")),
            ("scenes/typo.usda", scene("typo.rhai")),
            ("scripts/good.rhai", "const FAR = 2.0;\nfn on_tick(me, ctx) { }\n".to_owned()),
            // A doc comment may only stand before a function.
            ("scripts/bad.rhai", "/// how far\nconst FAR = 2.0;\nfn on_tick(me, ctx) { }\n".to_owned()),
            (
                "scripts/typo.rhai",
                "import \"./lib/gear.rhai\" as gear;\n\
fn on_tick(me, ctx) { gear::lower(me); gear::raise(me); }\n"
                    .to_owned(),
            ),
            ("scripts/lib/gear.rhai", "fn lower(rover) { }\n".to_owned()),
            ("scripts/observer.rhai", "fn on_tick(me, ctx) { let x = ; }\n".to_owned()),
        ] {
            let path = dir.path().join(relative);
            lunco_storage::ensure_directory_sync(path.parent().expect("parent")).expect("parent");
            lunco_storage::write_file_sync(&path, body.as_bytes()).expect("write fixture");
        }

        let report = validate_twin(
            &lunco_hooks::HookRegistry::default(),
            &lunco_tools::ToolRegistry::default(),
            &ScriptFunctions::of_engine(&rhai::Engine::new()),
            dir.path().to_str().unwrap(),
            "warn",
        );

        assert!(!report.ok, "a script that does not parse fails the Twin");
        let of = |name: &str| {
            report
                .scenes
                .iter()
                .find(|scene| scene.path.ends_with(name))
                .unwrap_or_else(|| panic!("scene {name}: {:?}", report.errors))
        };
        assert!(
            of("good.usda").errors.is_empty(),
            "{:?}",
            of("good.usda").errors
        );
        let typo = &of("typo.usda").errors;
        assert!(
            matches!(typo.as_slice(), [error]
                if error.starts_with("script scripts/typo.rhai: rhai call: `gear::raise`")
                    && error.contains("line 2")),
            "{typo:?}"
        );
        let bad = &of("bad.usda").errors;
        assert!(
            bad.iter().any(
                |error| error.starts_with("script scripts/bad.rhai: rhai compile:")
                    && error.contains("line 1")
            ),
            "{bad:?}"
        );
        assert!(
            report
                .errors
                .iter()
                .any(|error| error.starts_with("script scripts/observer.rhai: rhai compile:")),
            "{:?}",
            report.errors
        );
    }

    #[test]
    fn a_finding_is_printed_with_its_own_severity() {
        let finding = |severity, subject: &str| {
            Diagnostic::new(severity, "message", None, None)
                .with_domain("usd")
                .with_code("rule")
                .with_subject(subject)
        };
        let mut report = ValidationReport::new("scene.usda", "usd");
        report.add_finding(finding(DiagnosticSeverity::Error, "/E"));
        report.add_finding(finding(DiagnosticSeverity::Warning, "/W"));
        report.add_finding(finding(DiagnosticSeverity::Info, "/I"));
        report.warnings.push("a loader note".to_owned());

        let labels: Vec<_> = report
            .warnings
            .iter()
            .map(|line| warning_label(&report.notes, line))
            .collect();
        assert_eq!(labels, ["warning", "info", "warning"]);
        assert_eq!(report.errors.len(), 1);
    }

    fn program_scene(body: &str) -> String {
        format!(
            "#usda 1.0\n(\n    metersPerUnit = 1\n)\n\
def Scope \"Hall\" (prepend apiSchemas = [\"LunCoProgramAPI\"])\n{{\n\
    uniform token info:implementationSource = \"sourceAsset\"\n\
    uniform asset info:sourceAsset = @Hall.mo@\n\
    double inputs:autoDosing = 0\n\
    double outputs:packed = 0\n\
{body}}}\n"
        )
    }

    #[test]
    fn program_parameters_pass_validation_when_typed_and_unconnected() {
        let (_dir, path) = temp_usda(
            "program_parameters.usda",
            &program_scene(
                "    int parameters:binMovers = 1\n    double parameters:cardErrorRate = 0.02\n",
            ),
        );
        let report = validate_asset(
            &lunco_hooks::HookRegistry::default(),
            path.to_str().unwrap(),
        );
        assert!(report.ok, "{:?}", report.errors);
    }

    #[test]
    fn invalid_program_parameters_fail_validation() {
        for (body, expected) in [
            (
                "    double parameters:rate.connect = </Hall.outputs:packed>\n",
                "cannot be connected",
            ),
            (
                "    double parameters:autoDosing = 1\n",
                "both an input and a Modelica parameter",
            ),
            ("    token parameters:mode = \"x\"\n", "scalar int, double"),
            (
                "    string parameters:label = \"x\"\n",
                "numeric (Integer, Real, Boolean) parameters only",
            ),
        ] {
            let (_dir, path) = temp_usda("bad_program_parameters.usda", &program_scene(body));
            let report = validate_asset(
                &lunco_hooks::HookRegistry::default(),
                path.to_str().unwrap(),
            );
            assert!(!report.ok, "{body} should fail validation");
            assert!(
                report.errors.iter().any(|error| error.contains(expected)),
                "{body}: {:?}",
                report.errors
            );
        }
    }

    #[test]
    fn unknown_extension_lists_supported() {
        let report = validate_asset(&lunco_hooks::HookRegistry::default(), "no/such/file.xyz");
        assert!(!report.ok);
    }
}
