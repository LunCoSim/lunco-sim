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
    /// A material's `outputs:surface`: the shader has its own `@fragment`.
    Fragment,
    /// A material's `outputs:volume`: the shader has [`VOLUME_FUNCTION`], and
    /// the renderer makes the fragment that calls it.
    Volume,
    Vertex,
}

/// The function of a volume shader that marches its medium along a ray.
/// `lunco://shaders/volume.wesl` declares its argument and its result.
pub const VOLUME_FUNCTION: &str = "light_along";

/// Names by which a shader reaches the depth of the opaque scene.
const SCENE_DEPTH_NAMES: [&str; 2] = ["prepass_depth", "depth_prepass_texture"];

impl ShaderStage {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fragment => "fragment",
            Self::Volume => "volume",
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
    /// A volume shader draws the picture itself.
    VolumeWithFragment,
    /// A shader on `outputs:volume` has nothing that the renderer can call.
    MissingVolumeFunction,
    /// A volume shader is connected to `outputs:surface`.
    VolumeOnSurface,
    /// A surface shader reads the depth of the scene behind it, by this name.
    SurfaceReadsDepth(&'static str),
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
            Self::MissingEntryPoint(stage) => {
                let label = stage.label();
                write!(
                    f,
                    "{label} stage does not declare a callable @{label} entry point"
                )
            }
            Self::VolumeWithFragment => write!(
                f,
                "a shader on outputs:volume has its own @fragment, so its light would miss the exposure and the air before it; replace the @fragment with the function `{VOLUME_FUNCTION}` of lunco://shaders/volume.wesl"
            ),
            Self::MissingVolumeFunction => write!(
                f,
                "a shader on outputs:volume declares the function `{VOLUME_FUNCTION}` of lunco://shaders/volume.wesl, and this one does not; add it, or connect a surface shader to outputs:surface"
            ),
            Self::VolumeOnSurface => write!(
                f,
                "a volume shader is on outputs:surface: it declares `{VOLUME_FUNCTION}`; connect it to outputs:volume"
            ),
            Self::SurfaceReadsDepth(name) => write!(
                f,
                "a shader on outputs:surface reads the scene's depth with `{name}`, which only a volume needs; give it the function `{VOLUME_FUNCTION}` of lunco://shaders/volume.wesl in place of its @fragment, and connect it to outputs:volume"
            ),
        }
    }
}

/// Whether the source is that of a volume shader.
pub fn declares_volume(source: &str) -> bool {
    parse(source).is_ok_and(|module| has_function(&module, is_volume_function))
}

fn is_volume_function(function: &wesl::syntax::Function) -> bool {
    function.ident.to_string() == VOLUME_FUNCTION
}

fn has_function(
    module: &wesl::syntax::TranslationUnit,
    accept: impl Fn(&wesl::syntax::Function) -> bool,
) -> bool {
    module.global_declarations.iter().any(|declaration| {
        matches!(&**declaration, wesl::syntax::GlobalDeclaration::Function(function) if accept(function))
    })
}

/// Validate the contract for one authored stage.
///
/// Only the stage being requested is checked: a module with a vertex and a
/// fragment stage is valid for either use, and a comment that mentions an
/// attribute or a function does not satisfy the contract.
pub fn validate_shader_stage(source: &str, stage: ShaderStage) -> Result<(), ShaderStageError> {
    use wesl::syntax::Attribute;

    let module = parse(source).map_err(ShaderStageError::Syntax)?;
    let entry_point = |stage: ShaderStage| {
        has_function(&module, |function| {
            function.attributes.iter().any(|attribute| {
                matches!(
                    (stage, &**attribute),
                    (ShaderStage::Fragment, Attribute::Fragment)
                        | (ShaderStage::Vertex, Attribute::Vertex)
                )
            })
        })
    };
    let volume = has_function(&module, is_volume_function);
    match stage {
        ShaderStage::Volume if entry_point(ShaderStage::Fragment) => {
            Err(ShaderStageError::VolumeWithFragment)
        }
        ShaderStage::Volume if !volume => Err(ShaderStageError::MissingVolumeFunction),
        ShaderStage::Volume => Ok(()),
        ShaderStage::Fragment if volume => Err(ShaderStageError::VolumeOnSurface),
        ShaderStage::Fragment | ShaderStage::Vertex if !entry_point(stage) => {
            Err(ShaderStageError::MissingEntryPoint(stage))
        }
        ShaderStage::Fragment => {
            // The printed module has no comments.
            let code = module.to_string();
            let mut words = code.split(|c: char| !(c.is_alphanumeric() || c == '_'));
            match words.find_map(|word| SCENE_DEPTH_NAMES.into_iter().find(|name| *name == word)) {
                Some(name) => Err(ShaderStageError::SurfaceReadsDepth(name)),
                None => Ok(()),
            }
        }
        ShaderStage::Vertex => Ok(()),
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
    fn a_volume_shader_has_the_function_and_no_fragment() {
        let volume = "fn light_along(ray: VolumeRay) -> VolumeLight { return no_light(); }";
        let own = format!("{volume}\n@fragment fn fragment() {{}}");
        let surface = "// light_along\n@fragment fn fragment() {}";
        assert!(declares_volume(volume) && !declares_volume(surface));
        for (source, stage, expected) in [
            (volume, ShaderStage::Volume, Ok(())),
            (surface, ShaderStage::Fragment, Ok(())),
            (
                own.as_str(),
                ShaderStage::Volume,
                Err(ShaderStageError::VolumeWithFragment),
            ),
            (
                surface,
                ShaderStage::Volume,
                Err(ShaderStageError::VolumeWithFragment),
            ),
            (
                "// light_along\nfn helper() {}",
                ShaderStage::Volume,
                Err(ShaderStageError::MissingVolumeFunction),
            ),
            (
                volume,
                ShaderStage::Fragment,
                Err(ShaderStageError::VolumeOnSurface),
            ),
        ] {
            assert_eq!(validate_shader_stage(source, stage), expected, "{source}");
        }
    }

    #[test]
    fn a_surface_shader_does_not_read_the_scene_depth() {
        let reads = "import bevy_pbr::prepass::utils::prepass_depth;\n@fragment fn fragment() { let depth = prepass_depth(p, 0u); }";
        assert_eq!(
            validate_shader_stage(reads, ShaderStage::Fragment),
            Err(ShaderStageError::SurfaceReadsDepth("prepass_depth"))
        );
        let speaks = "// prepass_depth\n@fragment fn fragment() {}";
        assert_eq!(validate_shader_stage(speaks, ShaderStage::Fragment), Ok(()));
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
