//! Check a whole USD text layer against the place it will have.
//!
//! A writer of whole layers parses the text and composes it under the identity
//! that its file will get, so a broken reference is refused before the file
//! exists. The caller owns the file, its document and the asset roots.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use openusd::ar::ResolvedPath;
use openusd::pcp::CompositionDiagnostic;
use openusd::sdf::Data;
use openusd::usd::{PrimPredicate, SchemaRegistry};

use crate::canonicalize_at;

/// A parsed USD text layer that is not in a file yet.
pub struct LayerText {
    text: String,
    data: Data,
    references: Vec<String>,
}

impl LayerText {
    /// Parse `text` and list the layers it names.
    pub fn parse(text: String) -> Result<Self, String> {
        let data = crate::parse_usda(&text).map_err(|error| error.to_string())?;
        let references = crate::layer_dependency_paths(&data).map_err(|error| error.to_string())?;
        Ok(Self {
            text,
            data,
            references,
        })
    }

    /// The asset paths of the layers that the text names, as they are written.
    pub fn references(&self) -> &[String] {
        &self.references
    }

    /// Compose the layer as the file `root_id` will hold it, and return the
    /// warnings. A reference of this layer that leads to no layer or no prim is
    /// an error; a problem inside another layer is a warning.
    pub fn check(
        &self,
        root_id: &str,
        assets: Option<&Path>,
        scope: Option<&lunco_assets_core::TwinReadScope>,
        schemas: Arc<SchemaRegistry>,
    ) -> Result<Vec<String>, String> {
        let recipe = crate::recipe_from_bytes_with_roots(
            root_id,
            self.text.clone().into_bytes(),
            assets,
            scope,
            Default::default(),
        )
        .map_err(|error| error.to_string())?;
        // The recipe names the root layer by its canonical identity.
        let root_id = recipe.root_id.clone();
        let anchor = ResolvedPath::new(&root_id);
        let spelling = |layer: &str| {
            self.references
                .iter()
                .find(|written| canonicalize_at(written, Some(&anchor)).is_ok_and(|id| id == layer))
                .map(|written| format!("@{written}@"))
        };
        let mut errors = BTreeSet::new();
        let mut warnings = BTreeSet::new();
        for missing in &recipe.dependency_diagnostics {
            if missing.referring_layer == root_id {
                let written = spelling(&missing.dependency)
                    .unwrap_or_else(|| format!("@{}@", missing.dependency));
                errors.insert(at_line(
                    &self.text,
                    &written,
                    format!("the referenced layer {written} was not found"),
                ));
            } else {
                warnings.insert(missing.to_string());
            }
        }
        let (stage, _) = crate::open_recipe(recipe, schemas).map_err(|error| error.to_string())?;
        // Composition reports a prim's broken arcs once the prim is visited.
        stage
            .traverse(PrimPredicate::ALL, |_| {})
            .map_err(|error| error.to_string())?;
        for diagnostic in stage.composition_errors() {
            match &diagnostic {
                // The dependency scan above already reported missing layers.
                CompositionDiagnostic::UnresolvedLayer { .. } => {}
                CompositionDiagnostic::UnresolvedPrimPath {
                    target_layer,
                    prim_path,
                    introduced_by,
                    site_path,
                    ..
                } if *introduced_by == root_id => {
                    let layer = spelling(target_layer).unwrap_or_default();
                    let written = format!("{layer}<{prim_path}>");
                    errors.insert(at_line(
                        &self.text,
                        &written,
                        format!("{written}, referenced by {site_path}, has no such prim"),
                    ));
                }
                CompositionDiagnostic::UnresolvedDefaultPrim {
                    layer_id,
                    site_path,
                    ..
                } if self.data.spec(site_path).is_some() && spelling(layer_id).is_some() => {
                    let written = spelling(layer_id).unwrap_or_default();
                    errors.insert(at_line(
                        &self.text,
                        &written,
                        format!(
                            "{written}, referenced by {site_path}, has no default prim; \
                             name a prim, as in {written}</Name>"
                        ),
                    ));
                }
                other => {
                    warnings.insert(other.to_string());
                }
            }
        }
        if errors.is_empty() {
            Ok(warnings.into_iter().collect())
        } else {
            Err(errors.into_iter().collect::<Vec<_>>().join("; "))
        }
    }
}

/// Prefix `message` with the first line of `text` that writes `needle` outside
/// a comment line.
fn at_line(text: &str, needle: &str, message: String) -> String {
    let line = text
        .lines()
        .position(|line| !line.trim_start().starts_with('#') && line.contains(needle));
    match line {
        Some(index) => format!("line {}: {message}", index + 1),
        None => message,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_error_names_the_line_that_writes_the_reference() {
        let text = "#usda 1.0\n# @./a.usda@ is described here\ndef \"A\" (\n    references = @./a.usda@\n) {}\n";
        assert_eq!(
            super::at_line(text, "@./a.usda@", "missing".into()),
            "line 4: missing"
        );
        assert_eq!(
            super::at_line(text, "@./b.usda@", "missing".into()),
            "missing"
        );
    }
}
