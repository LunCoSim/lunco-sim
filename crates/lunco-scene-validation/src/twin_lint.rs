//! Twin-wide namespace facts for the explicit lint/preflight paths.
//!
//! A Twin is not one flat basename directory. Modelica classes and Rhai tool
//! libraries have resolver scopes; USD, shader, and other asset references are
//! addressed by their complete source path. This module records those
//! boundaries and only groups names in a resolver that can actually be
//! ambiguous. Rhai policy decides the severity and final finding text.

use lunco_hooks::HookValue as H;
use lunco_usd_bevy_stage::UsdRead;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

const MODELICA_NAMESPACE: &str = "modelica-class";
const USD_DEFAULT_NAMESPACE: &str = "usd-default-prim";
const USD_NAMESPACE: &str = "usd-prim";
const SHADER_NAMESPACE: &str = "shader-module";
const ASSET_NAMESPACE: &str = "asset-stem";
const RHAI_NAMESPACE: &str = "rhai-tool-library";
const RHAI_SCOPE: &str = "active Twin tool modules";

/// One name that participates in a real resolver namespace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NamespaceEntry {
    /// Resolver family, such as `modelica-class` or `rhai-tool-library`.
    pub namespace: String,
    /// Name used by that resolver.
    pub name: String,
    /// Owning domain or runtime layer.
    pub owner: String,
    /// Twin-relative source path or an explicit runtime source description.
    pub source: String,
    /// Resolution scope in which the name is looked up.
    pub scope: String,
    /// Human-readable rule used to resolve the name.
    pub resolution: String,
}

/// A deterministic group of entries that share one ambiguous resolver key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NamespaceCollision {
    /// Resolver family.
    pub namespace: String,
    /// Colliding name.
    pub name: String,
    /// Resolver scope.
    pub scope: String,
    /// Rule the author must follow to remove the ambiguity.
    pub resolution: String,
    /// Every owner, source, domain and scope participating in the collision.
    pub entries: Vec<NamespaceEntry>,
}

/// JSON documents of one role that `twin.toml` does not declare, so no owner
/// reads them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UndeclaredDocument {
    /// The missing `[documents]` key.
    pub role: String,
    /// The `kind` the files carry.
    pub kind: String,
    /// Twin-relative paths of every file of that kind.
    pub files: Vec<String>,
}

/// Read-only snapshot used by both live `RunLint { scope: "twin" }` and
/// `ValidateTwin`. The snapshot is also the serializable preflight payload.
#[derive(Debug, Clone, Serialize)]
pub struct TwinNamespaceSnapshot {
    /// Twin display name.
    pub twin: String,
    /// Absolute root used for native source reads.
    pub root: String,
    /// Resolver entries whose names can be ambiguous.
    pub entries: Vec<NamespaceEntry>,
    /// Deterministic collisions in those resolver scopes.
    pub collisions: Vec<NamespaceCollision>,
    /// Source reads that could not be completed. These stay visible to policy;
    /// the inspector never treats an unreadable source as an empty namespace.
    pub read_errors: Vec<String>,
    /// Documents whose role the Twin does not declare. A second file of a
    /// declared role is a draft or copy and is not listed.
    pub undeclared_documents: Vec<UndeclaredDocument>,
    /// `lint.runtime_ui` facts for each runtime UI manifest of the Twin.
    #[serde(skip)]
    pub runtime_ui: Vec<H>,
}

/// Normalize the only supported Twin namespace severity policies.
pub fn policy_name(policy: &str) -> Result<&'static str, String> {
    match policy.trim() {
        "" | "warn" => Ok("warn"),
        "error" => Ok("error"),
        invalid => Err(format!(
            "unknown Twin namespace policy `{invalid}`; use `warn` or `error`"
        )),
    }
}

/// Immutable indexed facts admitted before any source I/O.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TwinInspectionInput {
    pub root: PathBuf,
    pub name: String,
    pub source_name: String,
    pub files: Vec<PathBuf>,
    /// The Twin's loadable scenes, validated scene by scene by `ValidateTwin`.
    pub scenes: Vec<PathBuf>,
    /// The document `twin.toml` declares for the `runtime_ui` role.
    runtime_ui: Option<PathBuf>,
    /// The Twin-scoped roles `twin.toml` does not mention.
    undeclared_roles: Vec<lunco_twin::DocumentRole>,
    modelica_roots: Vec<PathBuf>,
    engine_tools: Vec<NamespaceEntry>,
    pub registry_errors: Vec<String>,
}

impl TwinInspectionInput {
    pub(crate) fn capture(tools: &lunco_tools::ToolRegistry, twin: &lunco_workspace::Twin) -> Self {
        let mut engine_tools = Vec::new();
        let mut known_tools = HashSet::new();
        for tool in tools.index() {
            if tool.scope.starts_with("twin:") {
                continue;
            }
            known_tools.insert(tool.name.clone());
            engine_tools.push(tool_entry(
                tool.name.clone(),
                "engine tool library",
                "engine scripting tool source".to_string(),
            ));
        }
        for tool in tools.all() {
            if known_tools.contains(tool.name()) {
                continue;
            }
            engine_tools.push(tool_entry(
                tool.name().to_owned(),
                format!("runtime {} tool", tool.backend()),
                if tool.source().is_some() {
                    "runtime source registration"
                } else {
                    "runtime native registration"
                }
                .to_string(),
            ));
        }
        let mut registry_errors = twin
            .verification_registry_errors()
            .into_iter()
            .map(|error| format!("Twin verification registry: {error}"))
            .collect::<Vec<_>>();
        registry_errors.extend(
            twin.component_registry_errors()
                .into_iter()
                .map(|error| format!("Twin component registry: {error}")),
        );
        let documents = twin.document_declarations();
        registry_errors.extend(documents.problems);
        let runtime_ui = documents
            .documents
            .into_iter()
            .find(|document| document.role == lunco_twin::DocumentRole::RuntimeUi)
            .map(|document| PathBuf::from(document.path));
        Self {
            source_name: lunco_assets_core::twin_source::logical_twin_source_identity(twin),
            root: twin.root.clone(),
            name: twin_name(twin),
            files: twin
                .files()
                .iter()
                .map(|file| file.relative_path.clone())
                .collect(),
            scenes: twin
                .loadable_scenes()
                .into_iter()
                .map(|file| file.relative_path.clone())
                .collect(),
            runtime_ui,
            undeclared_roles: twin.undeclared_document_roles(),
            modelica_roots: modelica_roots(twin),
            engine_tools,
            registry_errors,
        }
    }
}

/// Native live-lint adapter. Runtime preflight uses the same pure inspector with
/// asynchronously prepared source bytes and recipes.
pub fn inspect_twin(
    tools: &lunco_tools::ToolRegistry,
    twin: &lunco_workspace::Twin,
) -> TwinNamespaceSnapshot {
    inspect_input(
        &TwinInspectionInput::capture(tools, twin),
        |relative| read_twin_text(twin, relative),
        |relative, entries, errors| inspect_usd_file(twin, relative, entries, errors),
    )
}

pub(crate) fn inspect_input(
    input: &TwinInspectionInput,
    read_text: impl Fn(&Path) -> Result<String, String>,
    inspect_usd: impl Fn(&Path, &mut Vec<NamespaceEntry>, &mut Vec<String>),
) -> TwinNamespaceSnapshot {
    let mut entries = Vec::new();
    let mut read_errors = Vec::new();
    let twin_name = input.name.clone();

    let modelica_roots = &input.modelica_roots;
    for rel in &input.files {
        if !has_extension(rel, "mo") {
            continue;
        }
        let source = match read_text(rel) {
            Ok(source) => source,
            Err(error) => {
                read_errors.push(format!("{}: {error}", slashed(rel)));
                continue;
            }
        };
        let scope = modelica_scope(rel, &modelica_roots);
        for name in lunco_modelica_ast::ast_extract::declared_class_names(&source, &slashed(rel)) {
            entries.push(NamespaceEntry {
                namespace: MODELICA_NAMESPACE.to_string(),
                name,
                owner: "Modelica source root".to_string(),
                source: slashed(rel),
                scope: scope.clone(),
                resolution: "qualified class lookup within one Twin Modelica source root"
                    .to_string(),
            });
        }
    }

    for rel in &input.files {
        add_asset_entry(rel, &mut entries);
        if has_extension(rel, "wesl") {
            entries.push(NamespaceEntry {
                namespace: SHADER_NAMESPACE.to_string(),
                name: file_stem(rel),
                owner: "Twin shader module".to_string(),
                source: slashed(rel),
                scope: format!(
                    "shader directory `{}`",
                    slashed(rel.parent().unwrap_or_else(|| Path::new("")))
                ),
                resolution: "shader module lookup by stem within one Twin shader directory"
                    .to_string(),
            });
            let checked = read_text(rel).and_then(|source| {
                lunco_materials::validate_shader_syntax(&source).map_err(|error| error.to_string())
            });
            if let Err(error) = checked {
                read_errors.push(format!("{}: {error}", slashed(rel)));
            }
        }
        if crate::validate::is_usd_path(rel) {
            inspect_usd(rel, &mut entries, &mut read_errors);
        }
    }

    entries.extend(input.engine_tools.iter().cloned().filter(|entry| {
        entry.owner == "engine tool library"
            || !input.files.iter().any(|relative| {
                relative.parent() == Some(Path::new("tools"))
                    && has_extension(relative, "rhai")
                    && relative.file_stem().and_then(|stem| stem.to_str())
                        == Some(entry.name.as_str())
            })
    }));
    for rel in &input.files {
        if rel.parent() != Some(Path::new("tools")) || !has_extension(rel, "rhai") {
            continue;
        }
        let Some(name) = rel.file_stem().and_then(|stem| stem.to_str()) else {
            read_errors.push(format!("{}: filename is not valid UTF-8", slashed(rel)));
            continue;
        };
        entries.push(tool_entry(
            name.to_string(),
            format!("Twin `{twin_name}` tool library"),
            slashed(rel),
        ));
    }

    let mut runtime_ui = Vec::new();
    if let Some(rel) = &input.runtime_ui {
        let declared = format!(
            "{} [documents] {} = \"{}\"",
            lunco_twin::MANIFEST_FILENAME,
            lunco_twin::DocumentRole::RuntimeUi,
            slashed(rel)
        );
        let path = slashed(rel);
        let whole = |text: &str| -> Result<String, String> {
            lunco_twin::DocumentRole::RuntimeUi.check_kind(&declared, text)?;
            let parts = lunco_twin::document_part_paths(&path, text)?
                .into_iter()
                .map(|part| (read_text(Path::new(&part)), part))
                .collect();
            crate::runtime_ui_lint::with_parts(text, parts)
        };
        match read_text(rel) {
            Ok(text) => match whole(&text) {
                Ok(text) => runtime_ui.extend(crate::runtime_ui_lint::manifest_facts(
                    &path,
                    &text,
                    &input.files,
                    &read_text,
                )),
                Err(error) => read_errors.push(error),
            },
            Err(error) => read_errors.push(format!("{declared}: {error}")),
        }
    }

    let undeclared_documents = undeclared_documents(input, &read_text, &mut read_errors);

    entries.sort_by(|a, b| {
        (&a.namespace, &a.scope, &a.name, &a.source).cmp(&(
            &b.namespace,
            &b.scope,
            &b.name,
            &b.source,
        ))
    });
    let collisions = collisions(&entries);

    TwinNamespaceSnapshot {
        twin: twin_name,
        root: input.root.to_string_lossy().into_owned(),
        entries,
        collisions,
        read_errors,
        undeclared_documents,
        runtime_ui,
    }
}

/// Find the JSON documents of each role the Twin leaves undeclared.
fn undeclared_documents(
    input: &TwinInspectionInput,
    read_text: impl Fn(&Path) -> Result<String, String>,
    read_errors: &mut Vec<String>,
) -> Vec<UndeclaredDocument> {
    if input.undeclared_roles.is_empty() {
        return Vec::new();
    }
    let mut files = BTreeMap::<lunco_twin::DocumentRole, Vec<String>>::new();
    for rel in input.files.iter().filter(|rel| has_extension(rel, "json")) {
        let text = match read_text(rel) {
            Ok(text) => text,
            Err(error) => {
                read_errors.push(format!("{}: {error}", slashed(rel)));
                continue;
            }
        };
        let path = slashed(rel);
        // Most JSON files of a Twin are data; parse only a possible document.
        let role = input
            .undeclared_roles
            .iter()
            .find(|role| text.contains(role.kind()) && role.check_kind(&path, &text).is_ok());
        if let Some(role) = role {
            files.entry(*role).or_default().push(path);
        }
    }
    files
        .into_iter()
        .map(|(role, mut files)| {
            files.sort();
            UndeclaredDocument {
                role: role.key().to_owned(),
                kind: role.kind().to_owned(),
                files,
            }
        })
        .collect()
}

/// Convert the typed snapshot to the language-neutral facts consumed by the
/// authored `lint.twin` policy.
pub fn facts(snapshot: &TwinNamespaceSnapshot, policy: &str) -> H {
    let entry_facts = snapshot.entries.iter().map(entry_fact).collect::<Vec<_>>();
    let collision_facts = snapshot
        .collisions
        .iter()
        .map(|collision| {
            H::map([
                ("namespace", H::str(collision.namespace.clone())),
                ("name", H::str(collision.name.clone())),
                ("scope", H::str(collision.scope.clone())),
                ("resolution", H::str(collision.resolution.clone())),
                (
                    "entries",
                    H::Array(collision.entries.iter().map(entry_fact).collect()),
                ),
            ])
        })
        .collect::<Vec<_>>();
    H::map([
        ("twin", H::str(snapshot.twin.clone())),
        ("root", H::str(snapshot.root.clone())),
        ("policy", H::str(policy.to_string())),
        ("entries", H::Array(entry_facts)),
        ("collisions", H::Array(collision_facts)),
        (
            "read_errors",
            H::Array(snapshot.read_errors.iter().cloned().map(H::str).collect()),
        ),
        (
            "undeclared_documents",
            H::Array(
                snapshot
                    .undeclared_documents
                    .iter()
                    .map(|document| {
                        H::map([
                            ("role", H::str(document.role.clone())),
                            ("kind", H::str(document.kind.clone())),
                            (
                                "files",
                                H::Array(document.files.iter().cloned().map(H::str).collect()),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

fn entry_fact(entry: &NamespaceEntry) -> H {
    H::map([
        ("namespace", H::str(entry.namespace.clone())),
        ("name", H::str(entry.name.clone())),
        ("owner", H::str(entry.owner.clone())),
        ("source", H::str(entry.source.clone())),
        ("scope", H::str(entry.scope.clone())),
        ("resolution", H::str(entry.resolution.clone())),
    ])
}

fn tool_entry(name: String, owner: impl Into<String>, source: String) -> NamespaceEntry {
    NamespaceEntry {
        namespace: RHAI_NAMESPACE.to_string(),
        name,
        owner: owner.into(),
        source,
        scope: RHAI_SCOPE.to_string(),
        resolution: "one `name::function(...)` module in the active tool registry".to_string(),
    }
}

fn add_asset_entry(rel: &Path, entries: &mut Vec<NamespaceEntry>) {
    let Some(stem) = rel.file_stem().and_then(|stem| stem.to_str()) else {
        return;
    };
    let parent = rel.parent().unwrap_or_else(|| Path::new(""));
    let extension = rel
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    entries.push(NamespaceEntry {
        namespace: ASSET_NAMESPACE.to_string(),
        name: stem.to_string(),
        owner: "Twin asset file".to_string(),
        source: slashed(rel),
        scope: format!(
            "asset directory `{}` with extension `.{extension}`",
            slashed(parent)
        ),
        resolution: "relative asset lookup within one Twin directory, with the extension selecting the file format".to_string(),
    });
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_string()
}

/// Composing a Twin's layers from its folder reads files synchronously, which a
/// browser has no way to do.
#[cfg(target_arch = "wasm32")]
fn inspect_usd_file(
    _twin: &lunco_workspace::Twin,
    rel: &Path,
    _entries: &mut Vec<NamespaceEntry>,
    read_errors: &mut Vec<String>,
) {
    read_errors.push(format!(
        "{}: checking the names of a USD file needs the desktop app",
        slashed(rel)
    ));
}

#[cfg(not(target_arch = "wasm32"))]
fn inspect_usd_file(
    twin: &lunco_workspace::Twin,
    rel: &Path,
    entries: &mut Vec<NamespaceEntry>,
    read_errors: &mut Vec<String>,
) {
    let path = match lunco_assets_core::existing_path_within_root(&twin.root, rel) {
        Ok(Some(path)) => path,
        Ok(None) => {
            read_errors.push(format!(
                "{}: indexed USD source was not found",
                slashed(rel)
            ));
            return;
        }
        Err(error) => {
            read_errors.push(format!("{}: {error}", slashed(rel)));
            return;
        }
    };
    let engine_root = match crate::validate::engine_assets_root() {
        Ok(root) => root,
        Err(error) => {
            read_errors.push(format!("engine asset root: {error}"));
            return;
        }
    };
    let route_scope = lunco_assets_datasets::DatasetScope::Twin {
        source_identity: lunco_assets_core::logical_twin_source_identity(twin),
        authority: None,
        display_name: twin.display_name(),
        root: twin.root.clone(),
    };
    let routes = match lunco_assets_catalog::read_twin_asset_routes(&route_scope) {
        Ok(routes) => routes,
        Err(error) => {
            read_errors.push(error);
            return;
        }
    };
    let read_scope = match lunco_assets_core::TwinReadScope::for_twin(twin, routes) {
        Ok(scope) => scope,
        Err(error) => {
            read_errors.push(error.to_string());
            return;
        }
    };
    let stage = match lunco_usd_compose::compose_file_to_stage_with_roots(
        &path,
        Some(engine_root.as_path()),
        Some(&read_scope),
        lunco_usd_authoring::schema::native_registry(),
    ) {
        Ok(stage) => stage,
        Err(error) => {
            read_errors.push(format!("{}: {error}", slashed(rel)));
            return;
        }
    };
    let canonical =
        lunco_usd_bevy_stage::canonical::CanonicalStage::from_stage(stage, slashed(rel));
    inspect_usd_stage(&canonical, rel, entries);
}

pub(crate) fn inspect_usd_stage(
    canonical: &lunco_usd_bevy_stage::canonical::CanonicalStage,
    rel: &Path,
    entries: &mut Vec<NamespaceEntry>,
) {
    let view = canonical.view();
    let scope = format!("composed USD stage `{}`", slashed(rel));
    if let Some(default_prim) = view.default_prim() {
        entries.push(NamespaceEntry {
            namespace: USD_DEFAULT_NAMESPACE.to_string(),
            name: default_prim,
            owner: "USD composed defaultPrim".to_string(),
            source: slashed(rel),
            scope: scope.clone(),
            resolution: "one defaultPrim selects the root identity mounted from this USD stage"
                .to_string(),
        });
    }
    for prim in view.prim_paths() {
        let Some(name) = prim
            .as_str()
            .strip_prefix('/')
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let type_name = view.prim_type_name(&prim);
        let owner = match type_name.as_deref() {
            Some("Shader") => "USD composed Shader prim",
            _ => "USD composed prim",
        };
        entries.push(NamespaceEntry {
            namespace: USD_NAMESPACE.to_string(),
            name: name.to_string(),
            owner: owner.to_string(),
            source: slashed(rel),
            scope: scope.clone(),
            resolution: "full USD prim path within one composed stage".to_string(),
        });
    }
}

fn collisions(entries: &[NamespaceEntry]) -> Vec<NamespaceCollision> {
    let mut groups: BTreeMap<(String, String, String), Vec<NamespaceEntry>> = BTreeMap::new();
    for entry in entries {
        groups
            .entry((
                entry.namespace.clone(),
                entry.scope.clone(),
                entry.name.clone(),
            ))
            .or_default()
            .push(entry.clone());
    }
    groups
        .into_iter()
        .filter_map(|((namespace, scope, name), mut entries)| {
            (entries.len() > 1).then(|| {
                entries.sort_by(|a, b| (&a.owner, &a.source).cmp(&(&b.owner, &b.source)));
                let resolution = entries[0].resolution.clone();
                NamespaceCollision {
                    namespace,
                    name,
                    scope,
                    resolution,
                    entries,
                }
            })
        })
        .collect()
}

fn twin_name(twin: &lunco_workspace::Twin) -> String {
    twin.manifest
        .as_ref()
        .map(|manifest| manifest.name.clone())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            twin.root
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "Twin".to_string())
}

fn modelica_roots(twin: &lunco_workspace::Twin) -> Vec<PathBuf> {
    let declared = twin
        .manifest
        .as_ref()
        .and_then(|manifest| manifest.modelica.as_ref())
        .map(|modelica| modelica.paths.clone());
    let paths = declared.unwrap_or_else(|| twin.discover_indexed_file_roots("mo"));
    paths
        .into_iter()
        .filter(|path| lunco_twin::is_safe_relative_path(path))
        .map(|path| lunco_assets_path::normalize(&path))
        .collect()
}

fn modelica_scope(rel: &Path, roots: &[PathBuf]) -> String {
    let parent = rel.parent().unwrap_or_else(|| Path::new(""));
    let root = roots
        .iter()
        .filter(|root| root.as_os_str().is_empty() || parent.starts_with(root))
        .max_by_key(|root| root.components().count())
        .map(|root| slashed(root))
        .unwrap_or_else(|| slashed(parent));
    format!("modelica source root `{root}`")
}

/// Whether the Twin inspector reads `path` as text: Modelica sources, shaders and the
/// runtime UI manifests, templates and stylesheets.
pub(crate) fn is_inspected_text(path: &Path) -> bool {
    ["mo", "json", "html", "css", "wesl"]
        .iter()
        .any(|extension| has_extension(path, extension))
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(extension))
}

fn slashed(path: &Path) -> String {
    lunco_assets_path::slashed(path)
}

fn read_twin_text(twin: &lunco_workspace::Twin, rel: &Path) -> Result<String, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let id = format!("twin://namespace-lint/{}", slashed(rel));
        let bytes = lunco_assets_core::read_asset_bytes_in_scope(
            &id,
            None,
            Some(
                &lunco_assets_core::TwinReadScope::declared("namespace-lint", &twin.root)
                    .map_err(|error| error.to_string())?,
            ),
            lunco_usd_compose::recipe::StageClosureLimits::default().max_bytes,
        )
        .map_err(|error| error.to_string())?;
        String::from_utf8(bytes).map_err(|error| error.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (twin, rel);
        Err("Twin source inspection is unavailable without a native Twin file reader".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(namespace: &str, scope: &str, name: &str, source: &str) -> NamespaceEntry {
        NamespaceEntry {
            namespace: namespace.to_string(),
            name: name.to_string(),
            owner: "test".to_string(),
            source: source.to_string(),
            scope: scope.to_string(),
            resolution: "test resolver".to_string(),
        }
    }

    #[test]
    fn collision_index_is_deterministic_and_scope_aware() {
        let entries = vec![
            entry("modelica-class", "root-a", "Drive", "a.mo"),
            entry("modelica-class", "root-b", "Drive", "b.mo"),
            entry("modelica-class", "root-a", "Drive", "c.mo"),
            entry("rhai-tool-library", "global", "Drive", "drive.rhai"),
        ];
        let found = collisions(&entries);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].namespace, "modelica-class");
        assert_eq!(found[0].scope, "root-a");
        assert_eq!(found[0].entries.len(), 2);
        assert_eq!(found[0].entries[0].source, "a.mo");
    }

    #[test]
    fn a_shader_that_does_not_parse_is_reported_with_its_line() {
        let temp = tempfile::tempdir().expect("temporary Twin root");
        for (file, text) in [
            ("good.wesl", "fn level() -> f32 { return 1.0; }"),
            (
                "bad.wesl",
                "fn level() -> f32 {\n    let patch = 1.0;\n    return patch;\n}",
            ),
        ] {
            lunco_storage::write_file_sync(&temp.path().join(file), text.as_bytes())
                .expect("shader source");
        }
        let mode = lunco_twin::TwinMode::open(temp.path()).expect("open Twin folder");
        let lunco_twin::TwinMode::Folder(twin) = mode else {
            panic!("a folder without a manifest opens as a folder");
        };
        let snapshot = inspect_twin(&lunco_tools::ToolRegistry::default(), &twin);
        assert_eq!(snapshot.read_errors.len(), 1, "{:?}", snapshot.read_errors);
        // The live query prepares only these files.
        assert!(is_inspected_text(Path::new("bad.wesl")));
        assert!(
            snapshot.read_errors[0].starts_with("bad.wesl: line 2: "),
            "{:?}",
            snapshot.read_errors
        );
    }

    #[test]
    fn indexed_twin_reports_real_same_root_collision_without_cross_root_false_positive() {
        let temp = tempfile::tempdir().expect("temporary Twin root");
        lunco_storage::ensure_directory_sync(&temp.path().join("other"))
            .expect("nested source root");
        lunco_storage::write_file_sync(&temp.path().join("a.mo"), b"model Drive end Drive;")
            .expect("first Modelica source");
        lunco_storage::write_file_sync(&temp.path().join("b.mo"), b"model Drive end Drive;")
            .expect("second Modelica source");
        lunco_storage::write_file_sync(
            &temp.path().join("other/Drive.mo"),
            b"model Drive end Drive;",
        )
        .expect("independent Modelica source root");

        let mode = lunco_twin::TwinMode::open(temp.path()).expect("open Twin folder");
        let twin = match mode {
            lunco_twin::TwinMode::Folder(twin) | lunco_twin::TwinMode::Twin(twin) => twin,
            lunco_twin::TwinMode::Orphan(_) => panic!("temporary path is a folder"),
        };
        let snapshot = inspect_twin(&lunco_tools::ToolRegistry::default(), &twin);
        let collisions = snapshot
            .collisions
            .iter()
            .filter(|collision| {
                collision.namespace == MODELICA_NAMESPACE && collision.name == "Drive"
            })
            .collect::<Vec<_>>();
        assert_eq!(collisions.len(), 1);
        assert_eq!(collisions[0].entries.len(), 2);
        assert_eq!(collisions[0].scope, "modelica source root ``");
        assert!(
            collisions[0]
                .entries
                .iter()
                .all(|entry| entry.source == "a.mo" || entry.source == "b.mo")
        );
        assert!(
            snapshot
                .entries
                .iter()
                .any(|entry| { entry.namespace == ASSET_NAMESPACE && entry.source == "a.mo" })
        );
    }
}
