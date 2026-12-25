//! Declared JSON documents: the `[documents]` table of `twin.toml` and of the
//! engine library's `documents.toml`.
//!
//! A scope (the engine library or one Twin) names each JSON document it
//! provides by role. Every engine owner reads only the document declared for
//! its role and checks the document's `kind` as its format version, so two
//! files of one kind never compete and a draft or test copy may sit beside the
//! declared file.
//!
//! A document of a role with parts ([`DocumentRole::has_parts`]) may be kept in
//! several files: it names the others in `parts`, and each part is a document
//! of the same kind that its owner reads with it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// File at the root of the engine asset library that declares its documents.
pub const ENGINE_DOCUMENTS_FILENAME: &str = "documents.toml";

/// The role a declared JSON document plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DocumentRole {
    /// Keyboard, mouse and gamepad bindings (`lunco.input-bindings.v1`).
    InputBindings,
    /// Runtime UI surfaces (`lunco.runtime-ui-manifest.v1`).
    RuntimeUi,
    /// The tutorial catalog behind the Scenarios menu (`lunco.tutorial-catalog.v1`).
    TutorialCatalog,
    /// Rhai program contracts for the program picker (`lunco.program-contracts.v1`).
    ProgramContracts,
    /// Modelica examples on the welcome panel (`lunco.modelica-example-paths.v1`).
    ModelicaExamplePaths,
}

impl DocumentRole {
    /// Every role, in declaration order.
    pub const ALL: [DocumentRole; 5] = [
        DocumentRole::InputBindings,
        DocumentRole::RuntimeUi,
        DocumentRole::TutorialCatalog,
        DocumentRole::ProgramContracts,
        DocumentRole::ModelicaExamplePaths,
    ];

    /// The `[documents]` key naming this role.
    pub fn key(self) -> &'static str {
        match self {
            DocumentRole::InputBindings => "input_bindings",
            DocumentRole::RuntimeUi => "runtime_ui",
            DocumentRole::TutorialCatalog => "tutorial_catalog",
            DocumentRole::ProgramContracts => "program_contracts",
            DocumentRole::ModelicaExamplePaths => "modelica_example_paths",
        }
    }

    /// The `kind` a document of this role carries: its format version.
    pub fn kind(self) -> &'static str {
        match self {
            DocumentRole::InputBindings => "lunco.input-bindings.v1",
            DocumentRole::RuntimeUi => "lunco.runtime-ui-manifest.v1",
            DocumentRole::TutorialCatalog => "lunco.tutorial-catalog.v1",
            DocumentRole::ProgramContracts => "lunco.program-contracts.v1",
            DocumentRole::ModelicaExamplePaths => "lunco.modelica-example-paths.v1",
        }
    }

    /// Whether a Twin may declare this role. Program contracts and Modelica
    /// examples are read from the engine library only.
    pub fn twin_scoped(self) -> bool {
        matches!(
            self,
            DocumentRole::InputBindings | DocumentRole::RuntimeUi | DocumentRole::TutorialCatalog
        )
    }

    /// Whether a document of this role may name parts: further files of the
    /// same kind, read with it. See [`document_part_paths`].
    pub fn has_parts(self) -> bool {
        matches!(self, DocumentRole::RuntimeUi)
    }

    /// The role named by a `[documents]` key.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.key() == key)
    }

    /// Check that `text` is a document of this role: valid JSON whose `kind`
    /// is [`Self::kind`]. `declared` names the declaration for the message,
    /// for example `twin.toml [documents] runtime_ui = "ui/surfaces.json"`.
    pub fn check_kind(self, declared: &str, text: &str) -> Result<(), String> {
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| format!("{declared}: the file is not valid JSON: {error}"))?;
        match value.get("kind").and_then(serde_json::Value::as_str) {
            Some(kind) if kind == self.kind() => Ok(()),
            Some(kind) => Err(format!(
                "{declared}: the file's kind is `{kind}`, expected `{}`",
                self.kind()
            )),
            None => Err(format!(
                "{declared}: the file has no `kind`, expected `{}`",
                self.kind()
            )),
        }
    }
}

impl std::fmt::Display for DocumentRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.key())
    }
}

/// The files a declared document names in `parts`, as paths in the form of
/// `document_path`. Each part is a `.json` path relative to the document's
/// folder that stays inside it; a document without `parts` has none.
pub fn document_part_paths(document_path: &str, text: &str) -> Result<Vec<String>, String> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|error| format!("{document_path}: the file is not valid JSON: {error}"))?;
    let Some(parts) = value.get("parts") else {
        return Ok(Vec::new());
    };
    let folder = document_path
        .rfind('/')
        .map_or("", |slash| &document_path[..=slash]);
    let mut paths = Vec::new();
    for part in parts
        .as_array()
        .ok_or_else(|| format!("{document_path}: `parts` must be a list of file paths"))?
    {
        let relative = part
            .as_str()
            .ok_or_else(|| format!("{document_path}: `parts` must be a list of file paths"))?;
        let path = Path::new(relative);
        if relative.is_empty() || relative.contains('\\') || !crate::is_safe_child_path(path) {
            return Err(format!(
                "{document_path}: part `{relative}` must be a relative path with `/` that stays inside the document's folder"
            ));
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            return Err(format!(
                "{document_path}: part `{relative}` must be a .json file"
            ));
        }
        let path = format!("{folder}{relative}");
        if path == document_path || paths.contains(&path) {
            return Err(format!("{document_path}: part `{relative}` is named twice"));
        }
        paths.push(path);
    }
    Ok(paths)
}

/// The engine library's `documents.toml`: its `[documents]` table.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EngineDocuments {
    /// Role key to engine-asset-relative path.
    #[serde(default)]
    pub documents: BTreeMap<String, String>,
}

/// One admitted declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredDocument {
    /// The role the document plays.
    pub role: DocumentRole,
    /// The scope-relative path, `/`-separated.
    pub path: String,
}

/// The `[documents]` declarations of one scope, split into admitted documents
/// and problems.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentDeclarations {
    /// Declarations that name a known role and a safe `.json` path.
    pub documents: Vec<DeclaredDocument>,
    /// One message per rejected declaration, naming `manifest`, the role and
    /// the path.
    pub problems: Vec<String>,
}

impl DocumentDeclarations {
    /// Admit the `[documents]` table of `manifest` (`twin.toml` or the engine
    /// `documents.toml`). `twin` selects the Twin rules: a Twin may declare
    /// only Twin-scoped roles.
    pub fn admit(manifest: &str, table: &BTreeMap<String, String>, twin: bool) -> Self {
        let mut admitted = Self::default();
        for (key, path) in table {
            let declared = format!("{manifest} [documents] {key} = \"{path}\"");
            let Some(role) = DocumentRole::from_key(key) else {
                let known = DocumentRole::ALL
                    .iter()
                    .filter(|role| !twin || role.twin_scoped())
                    .map(|role| role.key())
                    .collect::<Vec<_>>()
                    .join(", ");
                admitted
                    .problems
                    .push(format!("{declared}: unknown role; known roles: {known}"));
                continue;
            };
            if twin && !role.twin_scoped() {
                admitted.problems.push(format!(
                    "{declared}: the engine library owns this role; a Twin cannot declare it"
                ));
                continue;
            }
            let relative = Path::new(path);
            if path.is_empty() || !crate::is_safe_child_path(relative) {
                admitted.problems.push(format!(
                    "{declared}: the path must be relative and stay inside the folder"
                ));
                continue;
            }
            if relative.extension().and_then(|ext| ext.to_str()) != Some("json") {
                admitted.problems.push(format!(
                    "{declared}: a declared document must be a .json file"
                ));
                continue;
            }
            admitted.documents.push(DeclaredDocument {
                role,
                path: path.replace('\\', "/"),
            });
        }
        admitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, path)| ((*key).to_owned(), (*path).to_owned()))
            .collect()
    }

    #[test]
    fn admission_keeps_known_roles_and_names_every_rejection() {
        let admitted = DocumentDeclarations::admit(
            "twin.toml",
            &table(&[
                ("runtime_ui", "ui/surfaces.json"),
                ("input_binding", "input.json"),
                ("program_contracts", "contracts.json"),
                ("tutorial_catalog", "../outside.json"),
                ("input_bindings", "input.toml"),
            ]),
            true,
        );
        assert_eq!(
            admitted.documents,
            vec![DeclaredDocument {
                role: DocumentRole::RuntimeUi,
                path: "ui/surfaces.json".into()
            }]
        );
        assert_eq!(admitted.problems.len(), 4, "{:?}", admitted.problems);
        for (problem, fragment) in admitted.problems.iter().zip([
            "input_binding = \"input.json\": unknown role",
            "input_bindings = \"input.toml\": a declared document must be a .json file",
            "program_contracts = \"contracts.json\": the engine library owns this role",
            "tutorial_catalog = \"../outside.json\": the path must be relative",
        ]) {
            assert!(problem.starts_with("twin.toml [documents] "), "{problem}");
            assert!(problem.contains(fragment), "{problem}");
        }
    }

    #[test]
    fn parts_are_paths_beside_the_document() {
        let parts = |text: &str| document_part_paths("twin://probe/ui/surfaces.json", text);
        assert_eq!(parts(r#"{"kind":"k"}"#), Ok(Vec::new()));
        assert_eq!(
            parts(r#"{"parts":["camera.json","hud/status.json"]}"#),
            Ok(vec![
                "twin://probe/ui/camera.json".to_owned(),
                "twin://probe/ui/hud/status.json".to_owned()
            ])
        );
        for (text, fragment) in [
            (r#"{"parts":"camera.json"}"#, "must be a list"),
            (r#"{"parts":["../camera.json"]}"#, "stays inside"),
            (r#"{"parts":["camera.toml"]}"#, ".json file"),
            (r#"{"parts":["a.json","a.json"]}"#, "named twice"),
            (r#"{"parts":["surfaces.json"]}"#, "named twice"),
        ] {
            let error = parts(text).unwrap_err();
            assert!(error.contains(fragment), "{error}");
        }
    }

    #[test]
    fn the_engine_library_may_declare_every_role() {
        let admitted = DocumentDeclarations::admit(
            ENGINE_DOCUMENTS_FILENAME,
            &table(&[("program_contracts", "config/program_contracts.json")]),
            false,
        );
        assert!(admitted.problems.is_empty());
        assert_eq!(admitted.documents[0].role, DocumentRole::ProgramContracts);
    }

    #[test]
    fn kind_is_checked_as_the_format_version() {
        let declared = "twin.toml [documents] runtime_ui = \"ui.json\"";
        assert!(
            DocumentRole::RuntimeUi
                .check_kind(declared, r#"{"kind":"lunco.runtime-ui-manifest.v1"}"#)
                .is_ok()
        );
        let wrong = DocumentRole::RuntimeUi
            .check_kind(declared, r#"{"kind":"lunco.input-bindings.v1"}"#)
            .unwrap_err();
        assert!(wrong.starts_with(declared) && wrong.contains("lunco.input-bindings.v1"));
        assert!(
            DocumentRole::RuntimeUi
                .check_kind(declared, "{}")
                .unwrap_err()
                .contains("has no `kind`")
        );
    }
}
