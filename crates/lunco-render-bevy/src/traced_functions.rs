//! The shader functions that the path tracer calls: what a medium holds at a
//! point, and what a surface is made of there.
//!
//! A shader with the capability of a [`FunctionKind`] declares its functions
//! beside its `struct Material`. The path tracer is one compute shader for the
//! whole scene, so this module writes the sources that select among the
//! functions of the scene, and gives them to Bevy Solari in place of the
//! modules at [`FunctionKind::TARGET`].
//!
//! Each function is compiled on the CPU first. One that fails is left out and
//! its prims are refused by name, so it cannot break the path tracer.

use crate::shader_compile::{ShaderCompileError, ShaderLibrary};
use bevy::asset::uuid::Uuid;
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::shader::{Shader, ShaderDefVal, ShaderImport};
use bevy::solari::scene::{MEDIUM_FIELDS_SHADER_PATH, SURFACE_FUNCTIONS_SHADER_PATH};
use lunco_materials::dyn_params::{BLOCK_VEC4S, shader_capabilities};
use lunco_materials::{
    FIELD_MEDIUM_CAPABILITY, ParamField, ParamSchema, ParamType, SURFACE_FUNCTION_CAPABILITY,
    ShaderLook, ShaderLookSourceInterface,
};
use lunco_render::{RendererStatus, RenderingBackend};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::marker::PhantomData;
use std::sync::Arc;

/// One set of functions that shaders declare and the path tracer calls.
pub(crate) trait FunctionKind: Send + Sync + 'static {
    /// What a shader declares to have the functions.
    const CAPABILITY: &'static str;
    /// What an error calls such a shader.
    const SHADER: &'static str;
    /// Solari's module that selects among the functions.
    const TARGET: &'static str;
    /// The shader that calls the functions of one shader for the check. It
    /// exists only in the [`ShaderLibrary`].
    const CHECK_PATH: &'static str;
    const CHECK_ID: AssetId<Shader>;

    /// Whether a look with the capability is drawn by the functions.
    fn draws(look: &ShaderLook) -> bool;
    fn check_source(module: &str) -> String;
    /// The source that takes the place of [`TARGET`](Self::TARGET).
    fn source(parts: &[FunctionPart]) -> String;
}

/// `medium_at` and `medium_majorant` of `lunco://shaders/medium.wesl`.
pub(crate) enum Media {}

/// `surface_at` of `lunco://shaders/surface.wesl`.
pub(crate) enum Surfaces {}

/// Whether the path tracer can call the functions of a shader.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TracedFunction {
    Pending,
    /// Completes the sentence that starts with the geometry's name.
    Broken(String),
    /// The number by which the path tracer selects the functions.
    Ready(u32),
}

/// The functions that the path tracer's source holds.
#[derive(Resource)]
pub(crate) struct TracedFunctions<K: FunctionKind> {
    /// By the asset path of the shader, which also numbers them: equal scenes
    /// give equal source.
    functions: BTreeMap<String, (Handle<Shader>, TracedFunction)>,
    /// The shaders that the functions are made of.
    modules: HashSet<AssetId<Shader>>,
    /// Solari's module, and the source it was given last.
    target: Option<Handle<Shader>>,
    source: Option<String>,
    /// Sources that the render world has not received yet. Until then its
    /// numbers are those of the source before.
    in_flight: u32,
    /// A module changed, or one still loads.
    stale: bool,
    kind: PhantomData<K>,
}

impl<K: FunctionKind> Default for TracedFunctions<K> {
    fn default() -> Self {
        Self {
            functions: BTreeMap::new(),
            modules: HashSet::default(),
            target: None,
            source: None,
            in_flight: 0,
            stale: false,
            kind: PhantomData,
        }
    }
}

impl<K: FunctionKind> TracedFunctions<K> {
    pub(crate) fn get(&self, shader: &str) -> TracedFunction {
        match self.functions.get(shader) {
            Some((_, TracedFunction::Ready(_))) if self.in_flight > 0 => TracedFunction::Pending,
            Some((_, function)) => function.clone(),
            None => TracedFunction::Pending,
        }
    }
}

/// Keep the path tracer's source in step with the shaders of the scene, hidden
/// ones included: showing a prim then compiles nothing.
pub(crate) fn update_traced_functions<K: FunctionKind>(
    looks: Query<(&ShaderLook, &ShaderLookSourceInterface)>,
    status: Res<RendererStatus>,
    asset_server: Res<AssetServer>,
    schemas: Res<crate::ShaderSchemas>,
    shaders: Option<ResMut<Assets<Shader>>>,
    mut events: MessageReader<AssetEvent<Shader>>,
    mut traced: ResMut<TracedFunctions<K>>,
) {
    let Some(mut shaders) = shaders else {
        return;
    };
    for event in events.read() {
        let (AssetEvent::Added { id }
        | AssetEvent::Modified { id }
        | AssetEvent::Removed { id }
        | AssetEvent::Unused { id }
        | AssetEvent::LoadedWithDependencies { id }) = event;
        if traced.target.as_ref().is_some_and(|own| own.id() == *id) {
            // The render world extracts a shader in the frame of its event.
            if matches!(event, AssetEvent::Modified { .. }) {
                traced.in_flight = traced.in_flight.saturating_sub(1);
            }
        } else if traced.modules.contains(id) {
            traced.stale = true;
        }
    }
    if status.requested != RenderingBackend::PathTracer {
        return;
    }
    let wanted: BTreeSet<&str> = looks
        .iter()
        .filter(|(look, source)| K::draws(look) && source.capabilities.contains(K::CAPABILITY))
        .map(|(look, _)| look.shader.as_str())
        .collect();
    if !traced.stale && traced.functions.keys().eq(wanted.iter()) {
        return;
    }

    let target = traced
        .target
        .get_or_insert_with(|| asset_server.load(K::TARGET))
        .clone();
    let mut loading = !shaders.contains(&target);
    traced.modules.clear();
    traced.functions = wanted
        .into_iter()
        .map(|path| {
            let function = match crate::shader_look::load_shader(path, &asset_server) {
                Ok(handle) => {
                    loading |= asset_server
                        .get_recursive_dependency_load_state(&handle)
                        .is_some_and(|state| state.is_loading());
                    traced.modules.insert(handle.id());
                    (handle, TracedFunction::Pending)
                }
                Err(error) => (
                    Handle::default(),
                    TracedFunction::Broken(format!(
                        "has a {} without a usable path: {error}",
                        K::SHADER
                    )),
                ),
            };
            (path.to_owned(), function)
        })
        .collect();
    traced.stale = loading;
    if loading {
        return;
    }

    let TracedFunctions {
        functions, modules, ..
    } = &mut *traced;
    let mut library = ShaderLibrary::new(shaders.iter().map(|(id, shader)| (id, shader.clone())));
    let mut parts = Vec::new();
    for (path, (handle, function)) in functions {
        if *function != TracedFunction::Pending {
            continue;
        }
        let part = shaders
            .get(&*handle)
            .ok_or_else(|| format!("has the {} `{path}`, which did not load", K::SHADER))
            .and_then(|shader| {
                check_functions::<K>(&mut library, shader, schemas.get(handle.id())).map_err(
                    |error| {
                        format!(
                            "has the {} `{path}`, which the path tracer cannot trace: {error}",
                            K::SHADER
                        )
                    },
                )
            });
        modules.extend(library.closure(K::CHECK_ID));
        *function = match part {
            Ok(part) => {
                parts.push(part);
                TracedFunction::Ready(parts.len() as u32)
            }
            Err(problem) => TracedFunction::Broken(problem),
        };
    }
    // Solari's own source has no functions either.
    if parts.is_empty() && traced.source.is_none() {
        return;
    }
    let source = K::source(&parts);
    if traced.source.as_ref() == Some(&source) {
        return;
    }
    let shader = Shader::from_wesl(source.clone(), K::TARGET);
    match shaders.insert(target.id(), shader) {
        Ok(()) => {
            traced.source = Some(source);
            traced.in_flight += 1;
        }
        Err(error) => {
            let problem = format!(
                "has a {} that the path tracer did not receive: {error}",
                K::SHADER
            );
            for (_, function) in traced.functions.values_mut() {
                if matches!(function, TracedFunction::Ready(_)) {
                    *function = TracedFunction::Broken(problem.clone());
                }
            }
        }
    }
}

/// A shader whose functions compile.
pub(crate) struct FunctionPart {
    /// Its name in an import.
    module: String,
    schema: Arc<ParamSchema>,
}

impl FunctionPart {
    /// WGSL that reads the shader's `struct Material`, imported as
    /// `Material{number}`, from the vectors that `block` names.
    fn read_parameters(&self, number: usize, block: &str) -> String {
        let values: String = self
            .schema
            .fields
            .iter()
            .map(|field| format!("        {},\n", parameter(field, block)))
            .collect();
        format!(
            "\nfn parameters{number}(index: u32) -> Material{number} {{\n    return Material{number}(\n{values}    );\n}}\n"
        )
    }
}

/// The check of [`update_traced_functions`] for a shader that no scene draws
/// yet. A shader without a capability passes.
pub(crate) fn check_traced_functions(
    library: &mut ShaderLibrary,
    shader: &Shader,
) -> Result<(), String> {
    fn check<K: FunctionKind>(library: &mut ShaderLibrary, shader: &Shader) -> Result<(), String> {
        let source = shader.source.as_str();
        if !shader_capabilities(source).contains(K::CAPABILITY) {
            return Ok(());
        }
        let schema = ParamSchema::parse(source).map(Arc::new);
        check_functions::<K>(library, shader, schema.as_ref()).map(|_| ())
    }
    check::<Media>(library, shader)?;
    check::<Surfaces>(library, shader)
}

/// Compile the functions of a shader. An error starts with its file.
fn check_functions<K: FunctionKind>(
    library: &mut ShaderLibrary,
    shader: &Shader,
    schema: Option<&Arc<ParamSchema>>,
) -> Result<FunctionPart, String> {
    let path = &shader.path;
    let Some(module) = import_name(&shader.import_path) else {
        return Err(format!(
            "{path}: the path tracer cannot import it: its path needs a source such as lunco://, and only letters, digits and _ in the names of its folders and its file"
        ));
    };
    library.insert(
        K::CHECK_ID,
        Shader::from_wesl(K::check_source(&module), K::CHECK_PATH),
    );
    // The material's own block is found and then refused as a resource.
    let definitions = [ShaderDefVal::UInt(
        "MATERIAL_BIND_GROUP".into(),
        bevy::pbr::MATERIAL_BIND_GROUP_INDEX as u32,
    )];
    library
        .compile_for_ray(K::CHECK_ID, &definitions)
        .map_err(|error| {
            if error.file == K::CHECK_PATH {
                ShaderCompileError {
                    file: path.clone(),
                    line: None,
                    ..error
                }
                .to_string()
            } else {
                error.to_string()
            }
        })?;
    let schema = schema.ok_or_else(|| format!("{path}: its `struct Material` cannot be read"))?;
    if schema.size > BLOCK_VEC4S * 16 {
        return Err(format!(
            "{path}: its parameters take {} bytes, and {} fit",
            schema.size,
            BLOCK_VEC4S * 16
        ));
    }
    Ok(FunctionPart {
        module,
        schema: schema.clone(),
    })
}

/// How another module names this one, if it can: each part is an identifier.
fn import_name(import: &ShaderImport) -> Option<String> {
    let ShaderImport::Custom(name) = import else {
        return None;
    };
    name.split("::")
        .all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
        .then(|| name.clone())
}

impl FunctionKind for Media {
    const CAPABILITY: &'static str = FIELD_MEDIUM_CAPABILITY;
    const SHADER: &'static str = "volume shader";
    const TARGET: &'static str = MEDIUM_FIELDS_SHADER_PATH;
    const CHECK_PATH: &'static str = "embedded://lunco_render_bevy/medium_check.wesl";
    const CHECK_ID: AssetId<Shader> = AssetId::Uuid {
        uuid: Uuid::from_u128(0x6d65_6469_756d_5f66_6965_6c64_5f63_686b),
    };

    fn draws(look: &ShaderLook) -> bool {
        look.medium
    }

    fn check_source(module: &str) -> String {
        format!(
            "import {module}::{{Material, medium_at, medium_majorant}};

@compute @workgroup_size(1)
fn check(@builtin(global_invocation_id) id: vec3<u32>) {{
    var parameters: Material;
    let at = medium_at(vec3<f32>(id), parameters);
    let extinction: f32 = at.extinction;
    let asymmetry: f32 = at.asymmetry;
    let albedo: vec3<f32> = at.albedo;
    let emission: vec3<f32> = at.emission;
    let majorant: f32 = medium_majorant(parameters);
}}
"
        )
    }

    fn source(parts: &[FunctionPart]) -> String {
        let mut imports =
            String::from("import package::scene::bindings::{medium_parameters, MediumSample};\n");
        let mut parameters = String::new();
        let mut samples = String::new();
        let mut majorants = String::new();
        for (index, part) in parts.iter().enumerate() {
            let kind = index + 1;
            // Writing to a String does not fail.
            let _ = writeln!(
                imports,
                "import {}::{{Material as Material{kind}, medium_at as medium_at{kind}, medium_majorant as medium_majorant{kind}}};",
                part.module
            );
            parameters += &part.read_parameters(kind, "medium_parameters[index]");
            let _ = write!(
                samples,
                "        case {kind}u: {{\n            let at = medium_at{kind}(position, parameters{kind}(index));\n            return MediumSample(at.extinction, at.asymmetry, at.albedo, at.emission);\n        }}\n"
            );
            let _ = writeln!(
                majorants,
                "        case {kind}u: {{ return medium_majorant{kind}(parameters{kind}(index)); }}"
            );
        }
        // The path tracer counts a negative extinction as an invalid sample.
        format!(
            "{imports}{parameters}
fn medium_field(kind: u32, index: u32, position: vec3<f32>) -> MediumSample {{
    switch kind {{
{samples}        default: {{ return MediumSample(-1.0, 0.0, vec3<f32>(0.0), vec3<f32>(0.0)); }}
    }}
}}

fn medium_majorant(kind: u32, index: u32) -> f32 {{
    switch kind {{
{majorants}        default: {{ return -1.0; }}
    }}
}}
"
        )
    }
}

impl FunctionKind for Surfaces {
    const CAPABILITY: &'static str = SURFACE_FUNCTION_CAPABILITY;
    const SHADER: &'static str = "surface shader";
    const TARGET: &'static str = SURFACE_FUNCTIONS_SHADER_PATH;
    const CHECK_PATH: &'static str = "embedded://lunco_render_bevy/surface_check.wesl";
    const CHECK_ID: AssetId<Shader> = AssetId::Uuid {
        uuid: Uuid::from_u128(0x7375_7266_6163_655f_6675_6e63_5f63_686b),
    };

    fn draws(look: &ShaderLook) -> bool {
        !look.medium
    }

    fn check_source(module: &str) -> String {
        format!(
            "import lunco::shaders::surface::{{SurfacePoint, SurfaceSample}};
import {module}::{{Material, surface_at}};

@compute @workgroup_size(1)
fn check(@builtin(global_invocation_id) id: vec3<u32>) {{
    var at: SurfacePoint;
    var parameters: Material;
    at.position = vec3<f32>(id);
    let surface: SurfaceSample = surface_at(at, parameters);
}}
"
        )
    }

    fn source(parts: &[FunctionPart]) -> String {
        let mut imports = String::from(
            "import package::scene::bindings::{surfaces, SurfacePoint, SurfaceSample};\n",
        );
        if !parts.is_empty() {
            imports += "import lunco::shaders::surface::SurfacePoint as Point;\n";
        }
        let mut parameters = String::new();
        let mut samples = String::new();
        for (index, part) in parts.iter().enumerate() {
            let kind = index + 1;
            // Writing to a String does not fail.
            let _ = writeln!(
                imports,
                "import {}::{{Material as Material{kind}, surface_at as surface_at{kind}}};",
                part.module
            );
            parameters += &part.read_parameters(kind, "surfaces[index].parameters");
            let _ = write!(
                samples,
                "        case {kind}u: {{
            let at = Point(point.world_position, point.local_position, point.world_from_local, point.local_scale, point.world_normal, point.uv, 0.0, vec2<f32>(0.0));
            let s = surface_at{kind}(at, parameters{kind}(index));
            return SurfaceSample(s.cut, s.base_color, s.roughness, s.metallic, s.reflectance, s.normal, s.emission);
        }}
"
            );
        }
        // The path tracer counts a negative colour as a wrong value.
        format!(
            "{imports}{parameters}
fn surface_function(kind: u32, index: u32, point: SurfacePoint) -> SurfaceSample {{
    switch kind {{
{samples}        default: {{ return SurfaceSample(false, vec3<f32>(-1.0), 1.0, 0.0, 0.0, point.world_normal, vec3<f32>(0.0)); }}
    }}
}}
"
        )
    }
}

/// One field of a `struct Material`, read from the vectors that `block` names.
fn parameter(field: &ParamField, block: &str) -> String {
    let (vector, lane) = (field.offset / 16, field.offset % 16 / 4);
    let lanes = &"xyzw"[lane..lane + field.ty.components()];
    let bits = format!("{block}[{vector}].{lanes}");
    match field.ty {
        ParamType::F32 => format!("bitcast<f32>({bits})"),
        ParamType::I32 => format!("bitcast<i32>({bits})"),
        ParamType::U32 => bits,
        ParamType::Vec2 => format!("bitcast<vec2<f32>>({bits})"),
        ParamType::Vec3 => format!("bitcast<vec3<f32>>({bits})"),
        ParamType::Vec4 => format!("bitcast<vec4<f32>>({bits})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::Assets;

    const FOG: &str =
        "struct At { extinction: f32, asymmetry: f32, albedo: vec3<f32>, emission: vec3<f32> }
struct Material { density: f32, steps: u32, drift: vec2<f32>, tint: vec3<f32> }
@group(0) @binding(0) var<uniform> mat: Material;
fn medium_at(position: vec3<f32>, m: Material) -> At {
    return At(m.density, 0.0, m.tint, vec3<f32>(position.x));
}
fn medium_majorant(m: Material) -> f32 { return m.density; }
";

    /// Stands for `lunco://shaders/surface.wesl`.
    const SURFACE: &str = "struct SurfacePoint { world_position: vec3<f32>, position: vec3<f32>, rotation: mat3x3<f32>, scale: vec3<f32>, normal: vec3<f32>, uv: vec2<f32>, footprint_m: f32, uv_footprint: vec2<f32> }
struct SurfaceSample { cut: bool, base_color: vec3<f32>, roughness: f32, metallic: f32, reflectance: f32, normal: vec3<f32>, emission: vec3<f32> }
";
    const PAINT: &str = "import lunco::shaders::surface::{SurfacePoint, SurfaceSample};
struct Material { tint: vec3<f32>, level: f32 }
@group(0) @binding(0) var<uniform> mat: Material;
fn surface_at(at: SurfacePoint, m: Material) -> SurfaceSample {
    let above = step(m.level, at.position.y);
    return SurfaceSample(false, m.tint * above, 0.5, 0.0, 0.5, at.normal, vec3<f32>(0.0));
}
";

    /// The parts of Solari that the generated source uses, and its caller.
    const BINDINGS: &str = "struct MediumSample { extinction: f32, asymmetry: f32, albedo: vec3<f32>, emission: vec3<f32> }
struct SurfacePoint { world_position: vec3<f32>, local_position: vec3<f32>, world_from_local: mat3x3<f32>, local_scale: vec3<f32>, world_normal: vec3<f32>, uv: vec2<f32> }
struct SurfaceSample { cut: bool, base_color: vec3<f32>, perceptual_roughness: f32, metallic: f32, reflectance: f32, world_normal: vec3<f32>, emission: vec3<f32> }
struct Material { base_color: vec3<f32> }
struct Surface { kind: u32, flags: u32, _padding0: u32, _padding1: u32, parameters: array<vec4<u32>, 32> }
@group(0) @binding(0) var<storage> materials: array<Material>;
@group(0) @binding(1) var<storage> medium_parameters: array<array<vec4<u32>, 32>, 32>;
@group(0) @binding(3) var<storage> surfaces: array<Surface>;
";
    const MEDIA_CALLER: &str = "import package::scene::bindings::materials;
import package::scene::media_fields::{medium_field, medium_majorant};
@group(0) @binding(2) var<storage, read_write> out: vec3<f32>;
@compute @workgroup_size(1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    out = materials[id.x].base_color + medium_field(id.x, id.y, vec3<f32>(id)).albedo * medium_majorant(id.x, id.y);
}
";
    const SURFACE_CALLER: &str = "import package::scene::bindings::{materials, SurfacePoint};
import package::scene::surface_functions::surface_function;
@group(0) @binding(2) var<storage, read_write> out: vec3<f32>;
@compute @workgroup_size(1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    var point: SurfacePoint;
    out = materials[id.x].base_color + surface_function(id.x, id.y, point).base_color;
}
";

    /// Checks sources at these paths and composes them with the generated
    /// source, as the path tracer's shader does.
    fn compose<K: FunctionKind>(
        caller: &str,
        sources: &[(&str, String)],
    ) -> Result<String, String> {
        let mut assets = Assets::<Shader>::default();
        let mut library = ShaderLibrary::new([]);
        let mut add = |library: &mut ShaderLibrary, source: String, path: &str| {
            let shader = Shader::from_wesl(source, path.to_owned());
            let handle = assets.add(shader.clone());
            library.insert(handle.id(), shader);
            handle
        };
        add(&mut library, SURFACE.into(), "lunco://shaders/surface.wesl");
        let mut parts = Vec::new();
        for (path, source) in sources {
            let shader = Shader::from_wesl(source.clone(), (*path).to_owned());
            add(&mut library, source.clone(), path);
            let schema = ParamSchema::parse(source).map(Arc::new);
            parts.push(check_functions::<K>(
                &mut library,
                &shader,
                schema.as_ref(),
            )?);
        }
        let generated = K::source(&parts);
        add(
            &mut library,
            BINDINGS.into(),
            "embedded://bevy_solari/scene/bindings.wesl",
        );
        add(&mut library, generated.clone(), K::TARGET);
        let main = add(
            &mut library,
            caller.into(),
            "embedded://bevy_solari/scene/main.wesl",
        );
        library
            .compile(main.id(), &[])
            .map_err(|error| error.to_string())?;
        Ok(generated)
    }

    fn check(sources: &[(&str, String)]) -> Result<String, String> {
        compose::<Media>(MEDIA_CALLER, sources)
    }

    fn check_surfaces(sources: &[(&str, String)]) -> Result<String, String> {
        compose::<Surfaces>(SURFACE_CALLER, sources)
    }

    #[test]
    fn a_surface_reads_the_point_and_its_own_parameters() {
        let source = check_surfaces(&[
            ("test://a/paint.wesl", PAINT.into()),
            ("test://b/paint.wesl", PAINT.replace("level", "height")),
        ])
        .unwrap();
        for text in [
            "import test::a::paint::{Material as Material1, surface_at as surface_at1}",
            "case 2u:",
            "bitcast<vec3<f32>>(surfaces[index].parameters[0].xyz)",
            "bitcast<f32>(surfaces[index].parameters[0].w)",
        ] {
            assert!(source.contains(text), "{text} is missing from {source}");
        }
        assert!(check_surfaces(&[]).unwrap().contains("vec3<f32>(-1.0)"));
    }

    #[test]
    fn a_surface_that_a_ray_cannot_evaluate_names_its_line_and_the_way_out() {
        let refused = |from: &str, to: &str| {
            let source = PAINT.replace(from, to);
            assert_ne!(source, PAINT);
            check_surfaces(&[("test://paint.wesl", source)]).unwrap_err()
        };
        for derivative in ["fwidth", "dpdx", "dpdyFine"] {
            let error = refused(
                "step(m.level, at.position.y)",
                &format!("{derivative}(at.position.y)"),
            );
            assert!(
                error.contains("test://paint.wesl:5: ") && error.contains("uv_footprint"),
                "{error}"
            );
        }
        let error = refused("step(m.level,", "step(mat.level,");
        assert!(error.contains("only its arguments"), "{error}");
        let error = refused("fn surface_at", "fn paint_at");
        assert!(error.contains("surface_at"), "{error}");
    }

    #[test]
    fn two_fields_and_the_path_tracer_each_keep_their_own_material() {
        let other = FOG.replace("density", "thickness");
        let source = check(&[
            ("test://a/fog.wesl", FOG.into()),
            ("test://b/fog.wesl", other),
        ])
        .unwrap();
        assert!(source.contains("import test::a::fog::{Material as Material1"));
        assert!(source.contains("case 2u:"));
        for read in [
            "bitcast<f32>(medium_parameters[index][0].x)",
            "        medium_parameters[index][0].y,",
            "bitcast<vec2<f32>>(medium_parameters[index][0].zw)",
            "bitcast<vec3<f32>>(medium_parameters[index][1].xyz)",
        ] {
            assert!(source.contains(read), "{read} is missing from {source}");
        }
    }

    #[test]
    fn a_scene_without_fields_compiles() {
        assert!(check(&[]).unwrap().contains("return -1.0;"));
    }

    #[test]
    fn a_broken_field_names_its_file_and_line() {
        let refused = |from: &str, to: &str| {
            let source = FOG.replace(from, to);
            assert_ne!(source, FOG);
            check(&[("test://fog.wesl", source)]).unwrap_err()
        };
        let error = refused("return At(m.density, 0.0,", "return At(m.tint, 0.0,");
        assert!(error.contains("test://fog.wesl:5: "), "{error}");
        // The functions may read their arguments only.
        let error = refused("{ return m.density; }", "{ return mat.density; }");
        assert!(
            error.contains("test://fog.wesl:3: ") && error.contains("only its arguments"),
            "{error}"
        );
        let error = refused("fn medium_majorant", "fn majorant");
        assert!(error.contains("medium_majorant"), "{error}");
        let error = refused("m.density; }", "i32(m.density); }");
        assert!(error.contains("test://fog.wesl:"), "{error}");
    }

    #[test]
    fn a_path_that_cannot_be_imported_is_refused() {
        for path in ["shaders/fog.wesl", "test://my-twin/fog.wesl"] {
            let error = check(&[(path, FOG.into())]).unwrap_err();
            assert!(error.contains("cannot import"), "{path}: {error}");
        }
    }
}
