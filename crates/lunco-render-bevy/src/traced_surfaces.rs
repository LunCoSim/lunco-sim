//! Surfaces for the path tracer that a WESL shader draws.
//!
//! The rasterizer runs the shader's fragment stage. A ray has no pixel, so the
//! path tracer calls the shader's function `surface_at` with the same
//! parameters, as a [`RaytracingSurface`]. A shader without that function is
//! refused by name and never left out of a picture.

use bevy::prelude::*;
use bevy::solari::scene::RaytracingSurface;
use lunco_materials::{SURFACE_FUNCTION_CAPABILITY, ShaderLook, ShaderLookSourceInterface};

use crate::ShaderMaterial;
use crate::traced_functions::TracedFunction;

/// What the author of a scene can do about a surface that is refused.
pub(crate) const WAY_OUT: &str =
    "hide the prim for the take, or give it a standard (UsdPreviewSurface) material";

/// The surface of an opaque or alpha-tested look, or `None` while its shader is
/// not ready. `function` is what the path tracer knows of the shader's
/// function. An error completes the sentence that starts with the geometry's
/// name.
pub(crate) fn admit_surface(
    look: &ShaderLook,
    source: Option<&ShaderLookSourceInterface>,
    material: &ShaderMaterial,
    function: TracedFunction,
) -> Result<Option<RaytracingSurface>, String> {
    if let Some(vertex) = &look.vertex_shader {
        return Err(format!(
            "has the vertex shader `{vertex}`, and the path tracer does not move vertices: {WAY_OUT}"
        ));
    }
    let Some(source) = source else {
        return Ok(None);
    };
    let declared = source.capabilities.contains(SURFACE_FUNCTION_CAPABILITY);
    // Its error names the line, so it comes before the general one.
    if declared && let TracedFunction::Broken(problem) = function {
        return Err(problem);
    }
    if !source.source_valid {
        return Err(format!(
            "has the surface shader `{}`, which did not load or is not valid",
            look.shader
        ));
    }
    if !declared {
        return Err(format!(
            "has the surface shader `{}`, which the path tracer cannot trace: it does not declare the capability {SURFACE_FUNCTION_CAPABILITY}. Give the shader the function `surface_at` of lunco://shaders/surface.wesl, {WAY_OUT}",
            look.shader
        ));
    }
    let TracedFunction::Ready(kind) = function else {
        return Ok(None);
    };
    Ok(Some(RaytracingSurface {
        kind,
        double_sided: material.double_sided,
        // The block may hold integers, so it stays bits.
        parameters: material
            .raw
            .map(|vector| UVec4::from_array(vector.to_array().map(f32::to_bits))),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAINT: &str = "shaders/paint.wesl";

    fn source(capability: &str) -> ShaderLookSourceInterface {
        ShaderLookSourceInterface {
            shader: PAINT.into(),
            source_valid: true,
            capabilities: [capability.to_owned()].into(),
            ..default()
        }
    }

    fn admit(
        source: Option<&ShaderLookSourceInterface>,
        function: TracedFunction,
    ) -> Result<Option<RaytracingSurface>, String> {
        let mut material = ShaderMaterial {
            double_sided: true,
            ..default()
        };
        material.raw[2] = Vec4::new(1.0, 2.0, 3.0, f32::from_bits(7));
        admit_surface(&ShaderLook::new(PAINT), source, &material, function)
    }

    #[test]
    fn a_function_becomes_a_surface_when_the_path_tracer_has_it() {
        let ready = source(SURFACE_FUNCTION_CAPABILITY);
        let surface = admit(Some(&ready), TracedFunction::Ready(4))
            .unwrap()
            .expect("the surface is traced");
        assert_eq!((surface.kind, surface.double_sided), (4, true));
        assert_eq!(surface.parameters[2].x, 1.0_f32.to_bits());
        assert_eq!(surface.parameters[2].w, 7, "an integer keeps its bits");

        assert_eq!(admit(Some(&ready), TracedFunction::Pending), Ok(None));
        assert_eq!(admit(None, TracedFunction::Pending), Ok(None));
        assert_eq!(
            admit(Some(&ready), TracedFunction::Broken("is broken".into())),
            Err("is broken".into())
        );
    }

    #[test]
    fn a_refusal_names_the_shader_and_the_way_to_draw_it() {
        let error = admit(Some(&source("lunco.other.v1")), TracedFunction::Pending).unwrap_err();
        for text in [PAINT, SURFACE_FUNCTION_CAPABILITY, "surface.wesl", WAY_OUT] {
            assert!(error.contains(text), "{error}");
        }
        let mut look = ShaderLook::new(PAINT);
        look.vertex_shader = Some("shaders/bend.wesl".into());
        let error = admit_surface(
            &look,
            Some(&source(SURFACE_FUNCTION_CAPABILITY)),
            &default(),
            TracedFunction::Ready(1),
        )
        .unwrap_err();
        assert!(error.contains("`shaders/bend.wesl`"), "{error}");
    }
}
