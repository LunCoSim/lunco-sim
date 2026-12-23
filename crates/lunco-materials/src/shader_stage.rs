//! Positive stage contracts using the native WESL frontend.
//!
//! A shader asset can be a fragment-only material, a vertex-only companion, or
//! a combined module.  The owner of a stage declares which entry point it needs;
//! it must not reject a valid module because it also contains another stage.
//! The shared WESL parser owns source syntax. Pipeline specialization owns
//! conditional compilation, linking and GPU validation. This render-free contract
//! prevents a stage-less library from being submitted as a material.

use std::fmt;

/// The stage an authored shader asset is being used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderStage {
    Fragment,
    Vertex,
}

impl ShaderStage {
    const fn attribute(self) -> &'static str {
        match self {
            Self::Fragment => "@fragment",
            Self::Vertex => "@vertex",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Fragment => "fragment",
            Self::Vertex => "vertex",
        }
    }
}

/// A source-level stage contract failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShaderStageError {
    /// The source does not parse; the text names the line.
    Syntax(String),
    /// The module has no entry point for the stage.
    MissingEntryPoint(ShaderStage),
}

/// Parse authored WESL without a renderer, GPU, or pipeline specialization.
pub fn validate_shader_syntax(source: &str) -> Result<(), String> {
    parse(source).map(|_| ())
}

fn parse(source: &str) -> Result<wesl::syntax::TranslationUnit, String> {
    source
        .parse::<wesl::syntax::TranslationUnit>()
        .map_err(|error| {
            let line = source_line(source, error.span.start);
            format!("line {line}: {}", error.error)
        })
}

/// Line of a byte of a source text, counted from 1.
pub fn source_line(source: &str, offset: usize) -> usize {
    let before = &source.as_bytes()[..offset.min(source.len())];
    before.iter().filter(|byte| **byte == b'\n').count() + 1
}

impl fmt::Display for ShaderStageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(reason) => f.write_str(reason),
            Self::MissingEntryPoint(stage) => write!(
                f,
                "{} stage does not declare a callable {} entry point",
                stage.label(),
                stage.attribute(),
            ),
        }
    }
}

/// Validate the positive entry-point contract for one authored stage.
///
/// This deliberately checks only the stage being requested. A combined module
/// is valid for either use, and a module may contain helper text mentioning an
/// entry-point attribute in comments without satisfying the contract.
pub fn validate_shader_stage(source: &str, stage: ShaderStage) -> Result<(), ShaderStageError> {
    use wesl::syntax::{Attribute, GlobalDeclaration};

    let module = parse(source).map_err(ShaderStageError::Syntax)?;
    let found = module.global_declarations.iter().any(|declaration| {
        let GlobalDeclaration::Function(function) = &**declaration else {
            return false;
        };
        function.attributes.iter().any(|attribute| {
            matches!(
                (stage, &**attribute),
                (ShaderStage::Fragment, Attribute::Fragment)
                    | (ShaderStage::Vertex, Attribute::Vertex)
            )
        })
    });
    if found {
        Ok(())
    } else {
        Err(ShaderStageError::MissingEntryPoint(stage))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_the_requested_stage_in_a_combined_module() {
        let source = "@vertex fn vertex() {}\n@fragment fn fragment() {}";
        assert!(validate_shader_stage(source, ShaderStage::Vertex).is_ok());
        assert!(validate_shader_stage(source, ShaderStage::Fragment).is_ok());
    }

    #[test]
    fn a_syntax_error_names_its_line() {
        let source = "@fragment\nfn fragment() {\n    let patch = 1.0;\n}\n";
        let error = validate_shader_stage(source, ShaderStage::Fragment).unwrap_err();
        assert_eq!(error.to_string(), "line 3: use of a reserved word `patch`");
    }

    #[test]
    fn ignores_stage_text_in_comments() {
        let source = "// @fragment fn example() {}\nfn helper() {}";
        assert!(validate_shader_stage(source, ShaderStage::Fragment).is_err());
    }

    #[test]
    fn rejects_an_attribute_without_a_function() {
        assert!(
            validate_shader_stage("@fragment struct Material {}", ShaderStage::Fragment).is_err()
        );
    }

    #[test]
    fn requires_a_complete_attribute_token() {
        assert!(
            validate_shader_stage("@fragmented fn fragment() {}", ShaderStage::Fragment).is_err()
        );
    }
}
