use openusd::sdf::Path as SdfPath;

use crate::view::StageView;

/// UsdShade network properties that can change a terminal, its inputs or its implementation.
pub fn is_shading_network_property(name: &str) -> bool {
    matches!(
        name.split_once(':'),
        Some(("inputs" | "outputs" | "info", _))
    )
}

/// Which purpose of a USD material binding to resolve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MaterialPurpose {
    /// All-purpose binding (`material:binding`) — the rendered look.
    Render,
    /// Purpose-specific binding (`material:binding:physics`).
    Physics,
}

impl MaterialPurpose {
    /// The USD binding purpose token.
    pub fn token(self) -> &'static str {
        match self {
            Self::Render => openusd_schemas::shade::tokens::ALL_PURPOSE,
            Self::Physics => "physics",
        }
    }
}

/// The universal output of a material that a shader draws through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialTerminal {
    /// `outputs:surface`: the shader draws the boundary of the geometry.
    Surface,
    /// `outputs:volume`: the shader draws what fills the geometry.
    Volume,
}

/// The first producing Shader of a bound material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundShader {
    pub path: SdfPath,
    pub terminal: MaterialTerminal,
}

/// Extract the owning prim from a USD property path.
pub fn parent_prim_path(target: &str) -> Option<SdfPath> {
    Some(SdfPath::new(target).ok()?.prim_path())
}

/// Resolve a standard native material binding, preserving native errors. An
/// inactive prim is on the stage but nothing below it is composed, so it
/// resolves no binding.
pub(crate) fn resolve_bound_material(
    reader: &StageView<'_>,
    prim: &SdfPath,
    purpose: MaterialPurpose,
    cache: &mut openusd_schemas::shade::BindingCache,
) -> Result<Option<SdfPath>, String> {
    let native = reader
        .stage()
        .prim(prim)
        .map_err(|error| error.to_string())?;
    if !native.is_valid().map_err(|error| error.to_string())? {
        return Err(format!("{prim}: prim is absent from the live stage"));
    }
    if !native.is_active().map_err(|error| error.to_string())? {
        return Ok(None);
    }
    let bound = openusd_schemas::shade::MaterialBindingAPI::from_prim_unchecked(native)
        .resolve_binding(purpose.token(), cache)
        .map_err(|error| format!("{prim}: {error}"))?;
    let Some(bound) = bound else {
        return Ok(None);
    };
    let path = bound.material_path();
    bound
        .material()
        .map_err(|error| format!("{path}: {error}"))?
        .ok_or_else(|| format!("{prim}: bound target {path} is not a Material"))?;
    Ok(Some(path.clone()))
}

/// Resolve the shader of a prim's render material through native UsdShade graphs.
pub(crate) fn resolve_bound_shader(
    reader: &StageView<'_>,
    prim: &SdfPath,
) -> Result<Option<BoundShader>, String> {
    let Some(path) = resolve_bound_material(
        reader,
        prim,
        MaterialPurpose::Render,
        &mut openusd_schemas::shade::BindingCache::default(),
    )?
    else {
        return Ok(None);
    };
    resolve_material_shader(reader, &path)
}

/// Resolve a material's universal surface or volume terminal after its binding
/// is known. One geometry shows either its boundary or its filling, so a
/// material that connects both is refused.
pub(crate) fn resolve_material_shader(
    reader: &StageView<'_>,
    path: &SdfPath,
) -> Result<Option<BoundShader>, String> {
    let material = openusd_schemas::shade::Material::get(reader.stage(), path.clone())
        .map_err(|error| format!("{path}: {error}"))?
        .ok_or_else(|| format!("{path}: terminal target is not a Material"))?;
    let surface = terminal_shader(
        path,
        "surface",
        material.surface_source(&[]),
        &material.surface_output(),
    )?;
    let volume = terminal_shader(
        path,
        "volume",
        material.volume_source(&[]),
        &material.volume_output(),
    )?;
    match (surface, volume) {
        (Some(_), Some(_)) => Err(format!(
            "{path}: outputs:surface and outputs:volume are both connected; give the surface and the medium their own geometry"
        )),
        (Some(path), None) => Ok(Some(BoundShader {
            path,
            terminal: MaterialTerminal::Surface,
        })),
        (None, Some(path)) => Ok(Some(BoundShader {
            path,
            terminal: MaterialTerminal::Volume,
        })),
        (None, None) => Ok(None),
    }
}

/// The first Shader of one resolved terminal. A connection that leads to no
/// Shader is an error.
fn terminal_shader(
    path: &SdfPath,
    name: &str,
    resolved: Result<
        Option<openusd_schemas::shade::ResolvedTerminal>,
        openusd_schemas::SchemaError,
    >,
    output: &openusd_schemas::shade::Output,
) -> Result<Option<SdfPath>, String> {
    let Some(terminal) = resolved.map_err(|error| format!("{path}: {error}"))? else {
        if !output
            .attribute()
            .connections()
            .map_err(|error| format!("{path}: {error}"))?
            .is_empty()
        {
            return Err(format!(
                "{path}: {name} connections have no producing shader"
            ));
        }
        return Ok(None);
    };
    let source = terminal
        .sources()
        .first()
        .ok_or_else(|| format!("{path}: native {name} terminal has no source"))?;
    if source.shader().is_none() {
        return Err(format!(
            "{path}: {name} endpoint {} is not a Shader",
            source.attribute().path()
        ));
    }
    Ok(Some(source.attribute().path().prim_path()))
}
