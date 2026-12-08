//! Modelica example models — the domain view.
//!
//! Model source is external authored data. The asset-owning crate provides the
//! storage-backed inventory; this module adds only Modelica-specific metadata
//! such as the optional tagline shown by the UI.
//!
//! This module adds the Modelica-specific interpretation on top: the
//! [`BundledModel`] view and per-model **tagline** parsing (one-liners shown
//! next to each entry on the Welcome screen), read from an optional header
//! comment of the form:
//!
//! ```modelica
//! // tagline: Two-stage RC low-pass filter — 6 source library blocks
//! model CascadedRCFilter ...
//! ```
//!
//! Without a `// tagline:` line the model is still listed, just with an empty
//! tagline string. The marker must appear before the first non-whitespace
//! Modelica keyword.

/// One bundled example.
#[derive(Clone, Debug)]
pub struct BundledModel {
    /// Filename (e.g. `"RocketEngine.mo"`), relative to
    /// `assets/models/`.
    pub filename: String,
    /// External source text read through the asset boundary.
    pub source: String,
    /// Short description for the Welcome tab / tooltips. Taken from
    /// the `// tagline: …` header marker when present; empty
    /// otherwise.
    pub tagline: String,
}

/// Extract the `// tagline: …` header from a `.mo` source, if
/// present. Scans the leading comment block only and stops at the
/// first real Modelica line.
fn extract_tagline(source: &str) -> String {
    for line in source.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        for prefix in ["// tagline:", "//! tagline:", "//tagline:"] {
            if let Some(rest) = t.strip_prefix(prefix) {
                return rest.trim().to_owned();
            }
        }
        if t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') {
            continue;
        }
        break;
    }
    String::new()
}

/// All bundled models, sorted by filename (stable across desktop/wasm). Builds
/// the list fresh every call and layers on the Modelica tagline parse.
pub fn bundled_models() -> Result<Vec<BundledModel>, String> {
    Ok(lunco_assets_runtime::models::model_files()?
        .into_iter()
        .map(|(filename, source)| BundledModel {
            filename,
            tagline: extract_tagline(&source),
            source,
        })
        .collect())
}

/// Get a bundled model's source by filename. Case-sensitive match on the
/// basename. Thin re-export of [`lunco_assets_runtime::models::model_source`].
pub fn get_model(filename: &str) -> Result<Option<String>, String> {
    lunco_assets_runtime::models::model_source(filename)
}

/// The bundled source of the top-level package that holds `qualified`, when
/// that package is bundled. Compiles of an editable copy that keeps the
/// package's `within` scope read sibling declarations from it.
pub fn bundled_package_source(qualified: &str) -> Result<Option<String>, String> {
    let parts = lunco_modelica_ast::modelica_path_parts(qualified);
    let head = parts.first().map(String::as_str).unwrap_or(qualified);
    get_model(&format!("{head}.mo"))
}

#[cfg(test)]
mod tests {
    use super::extract_tagline;

    #[test]
    fn extract_tagline_finds_leading_marker() {
        let src = "// tagline: hello world\nmodel Foo\nend Foo;\n";
        assert_eq!(extract_tagline(src), "hello world");
    }

    #[test]
    fn extract_tagline_handles_blank_and_plain_comments_before() {
        let src = "\n\n// some preamble\n// tagline: after preamble\nmodel F end F;";
        assert_eq!(extract_tagline(src), "after preamble");
    }

    #[test]
    fn extract_tagline_empty_when_missing() {
        assert_eq!(extract_tagline("model Foo\nend Foo;\n"), "");
    }
}
