//! What a surface shader declares so that both renderers can draw it.

/// A shader whose surface is a function of the point. It declares the function
/// `surface_at` of `lunco://shaders/surface.wesl`, which the path tracer calls
/// with the shader's own parameters.
pub const SURFACE_FUNCTION_CAPABILITY: &str = "lunco.surface.v1";
