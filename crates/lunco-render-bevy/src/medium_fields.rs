//! The functions behind the media whose content depends on the position.
//!
//! A volume shader with the capability [`FIELD_MEDIUM_CAPABILITY`] tells the
//! path tracer what its medium holds at a point. The path tracer is one compute
//! shader for the whole scene, so this module writes the source that selects
//! among the functions of the scene, and gives it to Bevy Solari in place of
//! [`MEDIUM_FIELDS_SHADER_PATH`].
//!
//! Each function is compiled on the CPU first. One that fails is left out and
//! its media are refused by name, so it cannot break the path tracer.

use crate::shader_compile::{ShaderCompileError, ShaderLibrary};
use bevy::asset::uuid::Uuid;
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::shader::{Shader, ShaderDefVal, ShaderImport};
use bevy::solari::scene::MEDIUM_FIELDS_SHADER_PATH;
use lunco_materials::dyn_params::{BLOCK_VEC4S, shader_capabilities};
use lunco_materials::{
    FIELD_MEDIUM_CAPABILITY, ParamField, ParamSchema, ParamType, ShaderLook,
    ShaderLookSourceInterface,
};
use lunco_render::{RendererStatus, RenderingBackend};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::sync::Arc;

/// The shader that calls one field for the check. It exists only in the
/// [`ShaderLibrary`].
const CHECK_PATH: &str = "embedded://lunco_render_bevy/medium_field_check.wesl";
const CHECK_ID: AssetId<Shader> = AssetId::Uuid {
    uuid: Uuid::from_u128(0x6d65_6469_756d_5f66_6965_6c64_5f63_686b),
};

/// Whether the path tracer can call the functions of a shader.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MediumField {
    Pending,
    /// Completes the sentence that starts with the geometry's name.
    Broken(String),
    /// The number by which the path tracer selects the functions.
    Ready(u32),
}

/// The functions that the path tracer's source holds.
#[derive(Resource, Default)]
pub(crate) struct MediumFields {
    /// By the asset path of the shader, which also numbers them: equal scenes
    /// give equal source.
    fields: BTreeMap<String, (Handle<Shader>, MediumField)>,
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
}

impl MediumFields {
    pub(crate) fn get(&self, shader: &str) -> MediumField {
        match self.fields.get(shader) {
            Some((_, MediumField::Ready(_))) if self.in_flight > 0 => MediumField::Pending,
            Some((_, field)) => field.clone(),
            None => MediumField::Pending,
        }
    }
}

/// Keep the path tracer's source in step with the volume shaders of the scene,
/// hidden ones included: showing a medium then compiles nothing.
pub(crate) fn update_medium_fields(
    looks: Query<(&ShaderLook, &ShaderLookSourceInterface)>,
    status: Res<RendererStatus>,
    asset_server: Res<AssetServer>,
    schemas: Res<crate::ShaderSchemas>,
    shaders: Option<ResMut<Assets<Shader>>>,
    mut events: MessageReader<AssetEvent<Shader>>,
    mut fields: ResMut<MediumFields>,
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
        if fields.target.as_ref().is_some_and(|own| own.id() == *id) {
            // The render world extracts a shader in the frame of its event.
            if matches!(event, AssetEvent::Modified { .. }) {
                fields.in_flight = fields.in_flight.saturating_sub(1);
            }
        } else if fields.modules.contains(id) {
            fields.stale = true;
        }
    }
    if status.requested != RenderingBackend::PathTracer {
        return;
    }
    let wanted: BTreeSet<&str> = looks
        .iter()
        .filter(|(look, source)| {
            look.medium && source.capabilities.contains(FIELD_MEDIUM_CAPABILITY)
        })
        .map(|(look, _)| look.shader.as_str())
        .collect();
    if !fields.stale && fields.fields.keys().eq(wanted.iter()) {
        return;
    }

    let target = fields
        .target
        .get_or_insert_with(|| asset_server.load(MEDIUM_FIELDS_SHADER_PATH))
        .clone();
    let mut loading = !shaders.contains(&target);
    fields.modules.clear();
    fields.fields = wanted
        .into_iter()
        .map(|path| {
            let field = match crate::shader_look::load_shader(path, &asset_server) {
                Ok(handle) => {
                    loading |= asset_server
                        .get_recursive_dependency_load_state(&handle)
                        .is_some_and(|state| state.is_loading());
                    fields.modules.insert(handle.id());
                    (handle, MediumField::Pending)
                }
                Err(error) => (
                    Handle::default(),
                    MediumField::Broken(format!(
                        "has a volume shader without a usable path: {error}"
                    )),
                ),
            };
            (path.to_owned(), field)
        })
        .collect();
    fields.stale = loading;
    if loading {
        return;
    }

    let MediumFields {
        fields: entries,
        modules,
        ..
    } = &mut *fields;
    let mut library = ShaderLibrary::new(shaders.iter().map(|(id, shader)| (id, shader.clone())));
    let mut parts = Vec::new();
    for (path, (handle, field)) in entries {
        if *field != MediumField::Pending {
            continue;
        }
        let part = shaders
            .get(&*handle)
            .ok_or_else(|| format!("has the volume shader `{path}`, which did not load"))
            .and_then(|shader| {
                check_field(&mut library, shader, schemas.get(handle.id())).map_err(|error| {
                    format!(
                        "has the volume shader `{path}`, which the path tracer cannot trace: {error}"
                    )
                })
            });
        modules.extend(library.closure(CHECK_ID));
        *field = match part {
            Ok(part) => {
                parts.push(part);
                MediumField::Ready(parts.len() as u32)
            }
            Err(problem) => MediumField::Broken(problem),
        };
    }
    // Solari's own source has no functions either.
    if parts.is_empty() && fields.source.is_none() {
        return;
    }
    let source = fields_source(&parts);
    if fields.source.as_ref() == Some(&source) {
        return;
    }
    let shader = Shader::from_wesl(source.clone(), MEDIUM_FIELDS_SHADER_PATH);
    match shaders.insert(target.id(), shader) {
        Ok(()) => {
            fields.source = Some(source);
            fields.in_flight += 1;
        }
        Err(error) => {
            let problem = format!("has a medium that the path tracer did not receive: {error}");
            for (_, field) in fields.fields.values_mut() {
                if matches!(field, MediumField::Ready(_)) {
                    *field = MediumField::Broken(problem.clone());
                }
            }
        }
    }
}

/// A shader whose functions compile.
struct FieldPart {
    /// Its name in an import.
    module: String,
    schema: Arc<ParamSchema>,
}

/// The check of [`update_medium_fields`] for a shader that no scene draws yet.
/// A shader without the capability passes.
pub(crate) fn check_medium_functions(
    library: &mut ShaderLibrary,
    shader: &Shader,
) -> Result<(), String> {
    let source = shader.source.as_str();
    if !shader_capabilities(source).contains(FIELD_MEDIUM_CAPABILITY) {
        return Ok(());
    }
    let schema = ParamSchema::parse(source).map(Arc::new);
    check_field(library, shader, schema.as_ref()).map(|_| ())
}

/// Compile the two functions of a shader. An error starts with its file.
fn check_field(
    library: &mut ShaderLibrary,
    shader: &Shader,
    schema: Option<&Arc<ParamSchema>>,
) -> Result<FieldPart, String> {
    let path = &shader.path;
    let Some(module) = import_name(&shader.import_path) else {
        return Err(format!(
            "{path}: the path tracer cannot import it: its path needs a source such as lunco://, and only letters, digits and _ in the names of its folders and its file"
        ));
    };
    library.insert(
        CHECK_ID,
        Shader::from_wesl(check_source(&module), CHECK_PATH),
    );
    // The material's own block is found and then refused as a resource.
    let definitions = [ShaderDefVal::UInt(
        "MATERIAL_BIND_GROUP".into(),
        bevy::pbr::MATERIAL_BIND_GROUP_INDEX as u32,
    )];
    library
        .compile_without_resources(CHECK_ID, &definitions)
        .map_err(|error| {
            if error.file == CHECK_PATH {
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
    Ok(FieldPart {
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

/// The source that takes the place of Solari's `media_fields.wesl`.
fn fields_source(parts: &[FieldPart]) -> String {
    let mut imports =
        String::from("import package::scene::bindings::{medium_parameters, MediumSample};\n");
    let mut parameters = String::new();
    let mut samples = String::new();
    let mut majorants = String::new();
    for (index, part) in parts.iter().enumerate() {
        let kind = index + 1;
        let values: String = part
            .schema
            .fields
            .iter()
            .map(|field| format!("        {},\n", parameter(field)))
            .collect();
        // Writing to a String does not fail.
        let _ = writeln!(
            imports,
            "import {}::{{Material as Material{kind}, medium_at as medium_at{kind}, medium_majorant as medium_majorant{kind}}};",
            part.module
        );
        let _ = write!(
            parameters,
            "\nfn parameters{kind}(index: u32) -> Material{kind} {{\n    return Material{kind}(\n{values}    );\n}}\n"
        );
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

/// One field of a `struct Material`, read from the parameter block.
fn parameter(field: &ParamField) -> String {
    let (vector, lane) = (field.offset / 16, field.offset % 16 / 4);
    let lanes = &"xyzw"[lane..lane + field.ty.components()];
    let bits = format!("medium_parameters[index][{vector}].{lanes}");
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

    /// Checks sources at these paths and composes them with the generated
    /// source, as the path tracer's shader does.
    fn check(sources: &[(&str, String)]) -> Result<String, String> {
        let mut assets = Assets::<Shader>::default();
        let mut library = ShaderLibrary::new([]);
        let mut add = |library: &mut ShaderLibrary, source: String, path: &str| {
            let shader = Shader::from_wesl(source, path.to_owned());
            let handle = assets.add(shader.clone());
            library.insert(handle.id(), shader);
            handle
        };
        let mut parts = Vec::new();
        for (path, source) in sources {
            let shader = Shader::from_wesl(source.clone(), (*path).to_owned());
            add(&mut library, source.clone(), path);
            let schema = ParamSchema::parse(source).map(Arc::new);
            parts.push(check_field(&mut library, &shader, schema.as_ref())?);
        }
        let generated = fields_source(&parts);
        add(
            &mut library,
            "struct MediumSample { extinction: f32, asymmetry: f32, albedo: vec3<f32>, emission: vec3<f32> }
struct Material { base_color: vec3<f32> }
@group(0) @binding(0) var<storage> materials: array<Material>;
@group(0) @binding(1) var<storage> medium_parameters: array<array<vec4<u32>, 32>, 32>;
".into(),
            "embedded://bevy_solari/scene/bindings.wesl",
        );
        add(&mut library, generated.clone(), MEDIUM_FIELDS_SHADER_PATH);
        let main = add(
            &mut library,
            "import package::scene::bindings::materials;
import package::scene::media_fields::{medium_field, medium_majorant};
@group(0) @binding(2) var<storage, read_write> out: vec3<f32>;
@compute @workgroup_size(1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    out = materials[id.x].base_color + medium_field(id.x, id.y, vec3<f32>(id)).albedo * medium_majorant(id.x, id.y);
}
".into(),
            "embedded://bevy_solari/scene/main.wesl",
        );
        library
            .compile(main.id(), &[])
            .map_err(|error| error.to_string())?;
        Ok(generated)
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
