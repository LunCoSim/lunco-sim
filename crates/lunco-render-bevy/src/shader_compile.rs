//! Compiles a WESL shader on the CPU and names the source line of an error.
//!
//! Bevy composes a shader from its modules and hands the result to the GPU
//! driver. Its error then names a line of the composed text, not of a file.
//! [`ShaderLibrary::compile`] composes the same modules with the same
//! definitions, checks the result with Naga, and maps an error back to the
//! statement that caused it. The renderer uses it to explain a failed
//! pipeline, and `luncosim --validate` to check a shader without a GPU.

use crate::traced_functions::check_traced_functions;
use crate::volume_grid::{grid_definitions, grid_shader};
use crate::volume_stage::{VOLUME_STAGE_SHADER, compile_stage, volume_stage};
use bevy::asset::AssetId;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::shader::{Shader, ShaderDefVal, ShaderImport, ShaderResolver, Source};
use lunco_materials::dyn_params::shader_capabilities;
use lunco_materials::{
    FIELD_MEDIUM_CAPABILITY, ShaderStage, UNIFORM_MEDIUM_CAPABILITY, declares_volume,
    validate_shader_stage,
};
use std::collections::BTreeMap;
use std::fmt;
use wesl::sourcemap::SourceMap;
use wesl::syntax::{
    CompoundStatement, GlobalDeclaration, ModulePath, PathOrigin, Statement, StatementNode,
    TranslationUnit,
};

/// Why a shader does not compile, at the place its author can edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderCompileError {
    /// Asset path of the file that holds the error.
    pub file: String,
    /// Line of the statement or declaration, counted from 1.
    pub line: Option<usize>,
    pub reason: String,
}

impl fmt::Display for ShaderCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "{}:{line}: {}", self.file, self.reason),
            None => write!(f, "{}: {}", self.file, self.reason),
        }
    }
}

/// The shader modules that can import one another.
pub struct ShaderLibrary {
    shaders: HashMap<AssetId<Shader>, Shader>,
    modules: HashMap<ModulePath, AssetId<Shader>>,
    imports: HashMap<ShaderImport, AssetId<Shader>>,
}

impl ShaderLibrary {
    pub fn new(shaders: impl IntoIterator<Item = (AssetId<Shader>, Shader)>) -> Self {
        let mut library = Self {
            shaders: HashMap::default(),
            modules: HashMap::default(),
            imports: HashMap::default(),
        };
        for (id, shader) in shaders {
            library.insert(id, shader);
        }
        library
    }

    pub fn insert(&mut self, id: AssetId<Shader>, shader: Shader) {
        if matches!(shader.source, Source::SpirV(_)) {
            return;
        }
        if let Some(path) = module_path(&shader.import_path) {
            self.modules.insert(path, id);
        }
        self.imports.insert(shader.import_path.clone(), id);
        self.shaders.insert(id, shader);
    }

    /// The shader and every module it reaches through its imports.
    pub fn closure(&self, id: AssetId<Shader>) -> HashSet<AssetId<Shader>> {
        let mut seen = HashSet::default();
        let mut open = vec![id];
        while let Some(id) = open.pop() {
            let Some(shader) = self.shaders.get(&id) else {
                continue;
            };
            if seen.insert(id) {
                open.extend(shader.imports.iter().filter_map(|i| self.imports.get(i)));
            }
        }
        seen
    }

    /// Compose and check one shader with the definitions of its pipeline.
    pub fn compile(
        &self,
        id: AssetId<Shader>,
        definitions: &[ShaderDefVal],
    ) -> Result<(), ShaderCompileError> {
        self.compile_checked(id, definitions, |_| Ok(()))
    }

    /// [`compile`](Self::compile), and refuse a shader whose functions a ray
    /// cannot call: they read a buffer, texture or other resource, or compare
    /// neighbouring pixels.
    pub(crate) fn compile_for_ray(
        &self,
        id: AssetId<Shader>,
        definitions: &[ShaderDefVal],
    ) -> Result<(), ShaderCompileError> {
        self.compile_checked(id, definitions, |module| {
            refuse_resources(module)?;
            refuse_derivatives(module)
        })
    }

    fn compile_checked(
        &self,
        id: AssetId<Shader>,
        definitions: &[ShaderDefVal],
        accept: impl Fn(&naga::Module) -> Result<(), WgslError>,
    ) -> Result<(), ShaderCompileError> {
        let Some(shader) = self.shaders.get(&id) else {
            return Ok(());
        };
        // Bevy submits WGSL as it is written; only WESL is composed here.
        let (Source::Wesl(_), Some(main)) = (&shader.source, module_path(&shader.import_path))
        else {
            return Ok(());
        };
        let modules = self.closure(id);
        let mut options = wesl::CompileOptions {
            imports: true,
            condcomp: true,
            visibility: false,
            ..Default::default()
        };
        let mut constants = BTreeMap::new();
        let imported = modules
            .iter()
            .filter(|module| **module != id)
            .flat_map(|module| &self.shaders[module].shader_defs);
        for definition in imported.chain(definitions).chain(&shader.shader_defs) {
            let (name, enabled) = match definition {
                ShaderDefVal::Bool(name, value) => (name, *value),
                ShaderDefVal::Int(name, value) => {
                    constants.insert(name.as_ref(), value.to_string());
                    (name, true)
                }
                ShaderDefVal::UInt(name, value) => {
                    constants.insert(name.as_ref(), value.to_string());
                    (name, true)
                }
            };
            options
                .features
                .flags
                .insert(name.to_string(), enabled.into());
        }
        let constants: String = constants
            .iter()
            .map(|(name, value)| format!("const {name} = {value};\n"))
            .collect();
        let resolver = ShaderResolver::new(&self.modules, &self.shaders, &constants);

        let composed = wesl::compile(&main, &options, &resolver)
            .map_err(|error| self.compose_error(shader, &modules, error))?;
        let text = composed.to_string();
        let Err((offset, reason)) = check_wgsl(&text, accept) else {
            return Ok(());
        };
        let (file, line) = offset
            .and_then(|offset| self.locate(&composed, &text, offset, &main))
            .unwrap_or_else(|| (shader.path.clone(), None));
        Err(ShaderCompileError { file, line, reason })
    }

    fn shader_of(&self, module: &ModulePath) -> Option<&Shader> {
        self.shaders.get(self.modules.get(module)?)
    }

    /// An error found while the modules are read and linked.
    fn compose_error(
        &self,
        shader: &Shader,
        modules: &HashSet<AssetId<Shader>>,
        error: wesl::Error,
    ) -> ShaderCompileError {
        let diagnostic = error.diagnostic();
        let reason = root_reason(&diagnostic.error);
        if let Some(missing) = missing_module(&diagnostic.error) {
            // The error does not say who imports the module.
            let name = missing.components.last().cloned().unwrap_or_default();
            let importer = std::iter::once(shader)
                .chain(modules.iter().map(|id| &self.shaders[id]))
                .find_map(|shader| Some((shader, import_line(shader.source.as_str(), &name)?)));
            return match importer {
                Some((importer, line)) => ShaderCompileError {
                    file: importer.path.clone(),
                    line: Some(line),
                    reason,
                },
                None => ShaderCompileError {
                    file: shader.path.clone(),
                    line: None,
                    reason,
                },
            };
        }
        let detail = &diagnostic.detail;
        let source = detail
            .module_path
            .as_ref()
            .and_then(|path| self.shader_of(path))
            .unwrap_or(shader);
        let text = source.source.as_str();
        let line = detail
            .span
            .map(|span| line_at(text, span.start))
            .or_else(|| {
                let name = detail.declaration.as_deref()?;
                declaration_line(text, name)
            });
        ShaderCompileError {
            file: source.path.clone(),
            line,
            reason,
        }
    }

    /// The file and line of a byte of the composed text. The composed syntax
    /// keeps the source spans of its nodes, and the composed text parses to
    /// the same nodes, so a node's place in one tree finds it in the other.
    fn locate(
        &self,
        composed: &wesl::CompileResult,
        text: &str,
        offset: usize,
        main: &ModulePath,
    ) -> Option<(String, Option<usize>)> {
        let parsed: TranslationUnit = text.parse().ok()?;
        let printed = |unit: &TranslationUnit| {
            unit.global_declarations
                .iter()
                .enumerate()
                .filter(|(_, declaration)| !matches!(***declaration, GlobalDeclaration::Void))
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        };
        let (written, original) = (printed(&parsed), printed(&composed.syntax));
        let place = written.iter().position(|index| {
            let span = parsed.global_declarations[*index].span();
            span.range().contains(&offset)
        })?;
        let written = &parsed.global_declarations[written[place]];
        let original = &composed.syntax.global_declarations[*original.get(place)?];

        let mut spans = (vec![written.span()], vec![original.span()]);
        if let (GlobalDeclaration::Function(written), GlobalDeclaration::Function(original)) =
            (&**written, &**original)
        {
            statement_spans(&written.body, &mut spans.0);
            statement_spans(&original.body, &mut spans.1);
        }
        let inner = spans
            .0
            .iter()
            .rposition(|span| span.range().contains(&offset))?;
        let span = spans.1.get(inner)?;

        let module = declaration_name(original)
            .and_then(|name| composed.sourcemap.as_ref()?.item(&name))
            .map_or(main, |entry| &entry.path);
        let shader = self.shader_of(module)?;
        let line = line_at(shader.source.as_str(), span.start);
        Some((shader.path.clone(), Some(line)))
    }
}

/// Definitions of a lit mesh in the main pass, as the renderer sets them, for
/// a check that has no pipeline to take them from.
pub fn mesh_shader_definitions() -> Vec<ShaderDefVal> {
    let mut definitions: Vec<ShaderDefVal> = [
        "MESH_PIPELINE",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
        "VERTEX_POSITIONS",
        "VERTEX_NORMALS",
        "VERTEX_UVS",
        "VERTEX_UVS_A",
        "DFG_LUT",
        "AREA_LIGHT_LUTS",
        "MULTISAMPLED",
        "VIEW_PROJECTION_PERSPECTIVE",
        "TONEMAP_IN_SHADER",
        "TONEMAP_METHOD_AGX",
        "DEBAND_DITHER",
        "SHADOW_FILTER_METHOD_TENT_3X3",
        "MULTIPLE_LIGHT_PROBES_IN_ARRAY",
        "MULTIPLE_LIGHTMAPS_IN_ARRAY",
        "IRRADIANCE_VOLUMES_ARE_USABLE",
        "PLANET_AIR",
        "DEPTH_PREPASS",
    ]
    .into_iter()
    .map(ShaderDefVal::from)
    .collect();
    definitions.extend([
        ShaderDefVal::UInt("TONEMAPPING_LUT_TEXTURE_BINDING_INDEX".into(), 18),
        ShaderDefVal::UInt("TONEMAPPING_LUT_SAMPLER_BINDING_INDEX".into(), 19),
        ShaderDefVal::Int("SCREEN_SPACE_SPECULAR_TRANSMISSION_BLUR_TAPS".into(), 4),
        ShaderDefVal::UInt(
            "MATERIAL_BIND_GROUP".into(),
            bevy::pbr::MATERIAL_BIND_GROUP_INDEX as u32,
        ),
    ]);
    definitions
}

/// Check shaders by asset path without a window or a GPU: the path and error
/// of each one that does not compile. `read` returns the text of an asset, or
/// nothing when there is no such file.
pub fn check_shaders(
    shaders: &[String],
    read: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let mut assets = engine_shader_modules();
    let mut library = ShaderLibrary::new(
        assets
            .iter()
            .map(|(id, shader)| (id, shader.clone()))
            .collect::<Vec<_>>(),
    );
    let mut ids = HashMap::<String, AssetId<Shader>>::default();
    let mut open = shaders.to_vec();
    open.push(VOLUME_STAGE_SHADER.to_owned());
    while let Some(path) = open.pop() {
        if ids.contains_key(&path) {
            continue;
        }
        let Some(source) = read(&path) else {
            continue;
        };
        let shader = Shader::from_wesl(source, path.clone());
        open.extend(shader.imports.iter().filter_map(imported_file));
        // The store hands out the identity; the library keeps the source.
        let id = assets.add(shader.clone()).id();
        library.insert(id, shader);
        ids.insert(path, id);
    }
    let definitions = mesh_shader_definitions();
    shaders
        .iter()
        .filter_map(|path| {
            let checked = match ids.get(path).and_then(|id| Some((*id, assets.get(*id)?))) {
                Some((id, shader)) => {
                    let shader = shader.clone();
                    compile_picture(&mut library, &mut assets, id, &shader, &definitions)
                        // No pipeline of the scene compiles these functions.
                        .and_then(|()| check_traced_functions(&mut library, &shader))
                }
                None => Err(format!("{path}: the shader file cannot be read")),
            };
            let error = checked.err()?;
            Some((path.clone(), error))
        })
        .collect()
}

/// Compile what the pipelines of a shader's prim run: for a volume shader, the
/// stage and the grid that the renderer makes from it.
fn compile_picture(
    library: &mut ShaderLibrary,
    assets: &mut bevy::asset::Assets<Shader>,
    id: AssetId<Shader>,
    shader: &Shader,
    definitions: &[ShaderDefVal],
) -> Result<(), String> {
    let source = shader.source.as_str();
    // A medium shader without the function is a volume that lacks it.
    let is_volume = declares_volume(source)
        || shader_capabilities(source)
            .iter()
            .any(|name| [UNIFORM_MEDIUM_CAPABILITY, FIELD_MEDIUM_CAPABILITY].contains(&&**name));
    let compiled = if is_volume {
        validate_shader_stage(source, ShaderStage::Volume)
            .map_err(|error| format!("{}: {error}", shader.path))?;
        let stage = volume_stage(shader)
            .ok_or_else(|| format!("{}: a volume shader is a .wesl file", shader.path))?;
        let stage_id = assets.add(stage.clone()).id();
        library.insert(stage_id, stage);
        compile_stage(library, stage_id, definitions, shader).and_then(|()| {
            let Some((grid, _)) = grid_shader(shader) else {
                return Ok(());
            };
            let grid_id = assets.add(grid.clone()).id();
            library.insert(grid_id, grid);
            compile_stage(library, grid_id, &grid_definitions(), shader)
        })
    } else {
        library.compile(id, definitions)
    };
    compiled.map_err(|error| error.to_string())
}

/// The file a module or item import may name.
fn imported_file(import: &ShaderImport) -> Option<String> {
    let ShaderImport::Custom(module) = import else {
        return None;
    };
    let (source, path) = module.split_once("::")?;
    Some(format!("{source}://{}.wesl", path.replace("::", "/")))
}

/// Bevy brings its interface vertex module with the first interface material.
#[derive(
    bevy::asset::Asset,
    bevy::reflect::TypePath,
    bevy::render::render_resource::AsBindGroup,
    Clone,
    Default,
)]
struct InterfaceModules {}

impl bevy::ui_render::prelude::UiMaterial for InterfaceModules {}

/// The shader modules that Bevy's render plugins bring, read from the files
/// that an app without a window and a GPU registers. No system of it runs.
fn engine_shader_modules() -> bevy::asset::Assets<Shader> {
    use bevy::prelude::*;
    use bevy::render::RenderPlugin;
    use bevy::render::settings::{RenderCreation, WgpuSettings};

    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        bevy::transform::TransformPlugin,
        bevy::window::WindowPlugin {
            primary_window: None,
            exit_condition: bevy::window::ExitCondition::DontExit,
            ..default()
        },
        bevy::asset::AssetPlugin::default(),
        RenderPlugin {
            render_creation: RenderCreation::Automatic(Box::new(WgpuSettings {
                backends: None,
                ..default()
            })),
            ..default()
        },
        bevy::image::ImagePlugin::default(),
        bevy::mesh::MeshPlugin,
        bevy::camera::CameraPlugin,
        bevy::light::LightPlugin,
        bevy::core_pipeline::CorePipelinePlugin,
        // The PBR plugin adds its material reader to the glTF loader.
        (
            bevy::gltf::GltfPlugin::default(),
            bevy::pbr::PbrPlugin::default(),
        ),
        bevy::ui_render::UiRenderPlugin,
        bevy::ui_render::prelude::UiMaterialPlugin::<InterfaceModules>::default(),
    ));
    app.finish();
    app.cleanup();
    let server = app.world().resource::<AssetServer>().clone();
    let source = server
        .get_source("embedded")
        .expect("the asset plugin registers the embedded source");
    // A plugin attaches definitions, such as its light limits, to the load of
    // its module. A second request for the same path returns that load.
    let loads: Vec<Handle<Shader>> = bevy::tasks::block_on(shader_files(source.reader()))
        .into_iter()
        .map(|path| server.load(format!("embedded://{path}")))
        .collect();
    while loads.iter().any(|load| {
        let state = server.load_state(load);
        !state.is_loaded() && !state.is_failed()
    }) {
        bevy::asset::handle_internal_asset_events(app.world_mut());
        std::thread::yield_now();
    }
    app.world_mut()
        .remove_resource::<Assets<Shader>>()
        .expect("the render plugin registers shaders")
}

async fn shader_files(reader: &dyn bevy::asset::io::ErasedAssetReader) -> Vec<String> {
    use bevy::tasks::futures_lite::StreamExt;
    let mut files = Vec::new();
    let mut folders = vec![std::path::PathBuf::new()];
    while let Some(folder) = folders.pop() {
        let Ok(mut entries) = reader.read_directory(&folder).await else {
            continue;
        };
        while let Some(path) = entries.next().await {
            if reader.is_directory(&path).await.unwrap_or(false) {
                folders.push(path);
            } else if path
                .extension()
                .is_some_and(|extension| extension == "wesl")
            {
                files.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    files
}

fn module_path(import: &ShaderImport) -> Option<ModulePath> {
    let (origin, components): (_, Vec<String>) = match import {
        ShaderImport::Custom(name) => {
            let mut parts = name.split("::").map(str::to_owned);
            (
                PathOrigin::Package(parts.next().filter(|part| !part.is_empty())?),
                parts.collect(),
            )
        }
        ShaderImport::AssetPath(path) => (
            PathOrigin::Absolute,
            path.split('/')
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect(),
        ),
    };
    let named = !matches!(origin, PathOrigin::Absolute) || !components.is_empty();
    (named && components.iter().all(|part| !part.is_empty()))
        .then_some(ModulePath { origin, components })
}

/// The byte of an error in WGSL and its reason.
type WgslError = (Option<usize>, String);

fn refuse_resources(module: &naga::Module) -> Result<(), WgslError> {
    let mut variables = module.global_variables.iter();
    let Some((resource, _)) = variables.find(|(_, variable)| variable.binding.is_some()) else {
        return Ok(());
    };
    let span = module.global_variables.get_span(resource).to_range();
    Err((
        span.map(|range| range.start),
        "the function reads this resource; it may read only its arguments".to_owned(),
    ))
}

/// Naga refuses a derivative outside a fragment stage without its place.
fn refuse_derivatives(module: &naga::Module) -> Result<(), WgslError> {
    let entry_points = module.entry_points.iter().map(|entry| &entry.function);
    let functions = module.functions.iter().map(|(_, function)| function);
    let Some(span) = functions.chain(entry_points).find_map(|function| {
        let mut expressions = function.expressions.iter();
        let (derivative, _) = expressions
            .find(|(_, expression)| matches!(expression, naga::Expression::Derivative { .. }))?;
        Some(function.expressions.get_span(derivative))
    }) else {
        return Ok(());
    };
    Err((
        span.to_range().map(|range| range.start),
        "a ray has no neighbouring pixels, so the function may not use dpdx, dpdy or fwidth; a surface reads `footprint_m` and `uv_footprint` of its SurfacePoint".to_owned(),
    ))
}

/// Parse and validate WGSL. `accept` sees the module before the validation,
/// whose reasons are more general.
fn check_wgsl(
    text: &str,
    accept: impl Fn(&naga::Module) -> Result<(), WgslError>,
) -> Result<(), WgslError> {
    let module = naga::front::wgsl::parse_str(text).map_err(|error| {
        let offset = error
            .labels()
            .find_map(|(span, _)| span.to_range())
            .map(|range| range.start);
        (offset, error.message().to_owned())
    })?;
    accept(&module)?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|error| {
        // Outer spans cover a whole function; the narrowest one is the cause.
        let offset = error
            .spans()
            .filter_map(|(span, _)| span.to_range())
            .min_by_key(|range| range.len())
            .map(|range| range.start);
        let mut reason = error.as_inner().to_string();
        let mut source = std::error::Error::source(error.as_inner());
        while let Some(cause) = source {
            reason.push_str(": ");
            reason.push_str(&cause.to_string());
            source = cause.source();
        }
        (offset, reason)
    })?;
    Ok(())
}

/// The error without the diagnostics that wrap it.
fn root_reason(error: &wesl::Error) -> String {
    match error {
        wesl::Error::Error(diagnostic) => root_reason(&diagnostic.error),
        wesl::Error::ParseError(error) => error.error.to_string(),
        error => error.to_string(),
    }
}

fn missing_module(error: &wesl::Error) -> Option<&ModulePath> {
    use wesl::error::{ImportError, ResolveError};
    match error {
        wesl::Error::Error(diagnostic) => missing_module(&diagnostic.error),
        wesl::Error::ResolveError(ResolveError::ModuleNotFound(path, _))
        | wesl::Error::ImportError(ImportError::ResolveError(ResolveError::ModuleNotFound(
            path,
            _,
        ))) => Some(path),
        _ => None,
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
}

/// Line of the import statement that names `module`.
fn import_line(source: &str, module: &str) -> Option<usize> {
    let mut importing = false;
    source.lines().enumerate().find_map(|(index, line)| {
        let code = line.split("//").next().unwrap_or_default();
        importing |= words(code).next() == Some("import");
        let found = importing && words(code).any(|word| word == module);
        importing &= !code.contains(';');
        found.then_some(index + 1)
    })
}

fn declaration_line(source: &str, name: &str) -> Option<usize> {
    let unit: TranslationUnit = source.parse().ok()?;
    let declaration = unit
        .global_declarations
        .iter()
        .find(|declaration| declaration_name(declaration).as_deref() == Some(name))?;
    Some(line_at(source, declaration.span().start))
}

fn declaration_name(declaration: &GlobalDeclaration) -> Option<String> {
    Some(match declaration {
        GlobalDeclaration::Declaration(declaration) => declaration.ident.to_string(),
        GlobalDeclaration::TypeAlias(alias) => alias.ident.to_string(),
        GlobalDeclaration::Struct(structure) => structure.ident.to_string(),
        GlobalDeclaration::Function(function) => function.ident.to_string(),
        _ => return None,
    })
}

fn line_at(source: &str, offset: usize) -> usize {
    lunco_materials::source_line(source, offset)
}

/// Spans of every statement of a body, each before the ones inside it.
fn statement_spans(body: &CompoundStatement, spans: &mut Vec<wesl::syntax::Span>) {
    for statement in &body.statements {
        statement_span(statement, spans);
    }
}

fn statement_span(statement: &StatementNode, spans: &mut Vec<wesl::syntax::Span>) {
    if matches!(**statement, Statement::Void) {
        return;
    }
    spans.push(statement.span());
    match &**statement {
        Statement::Compound(body) => statement_spans(body, spans),
        Statement::If(branch) => {
            statement_spans(&branch.if_clause.body, spans);
            for clause in &branch.else_if_clauses {
                statement_spans(&clause.body, spans);
            }
            if let Some(clause) = &branch.else_clause {
                statement_spans(&clause.body, spans);
            }
        }
        Statement::Switch(switch) => {
            for clause in &switch.clauses {
                statement_spans(&clause.body, spans);
            }
        }
        Statement::Loop(repeat) => {
            statement_spans(&repeat.body, spans);
            if let Some(continuing) = &repeat.continuing {
                statement_spans(&continuing.body, spans);
            }
        }
        Statement::For(repeat) => {
            for part in [&repeat.initializer, &repeat.update].into_iter().flatten() {
                statement_span(part, spans);
            }
            statement_spans(&repeat.body, spans);
        }
        Statement::While(repeat) => statement_spans(&repeat.body, spans),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    /// The modules come without a GPU, and a mesh shader compiles with the
    /// definitions that stand in for its pipeline.
    #[test]
    fn a_mesh_shader_compiles_without_a_gpu() {
        let source = |call: &str| {
            format!(
                "import bevy_pbr::render::forward_io::VertexOutput;\nimport bevy_pbr::render::mesh_view_bindings::lights;\n@fragment\nfn fragment(in: VertexOutput) -> @location(0) vec4<f32> {{\n    return {call}(in.world_normal, lights.ambient_color.x);\n}}\n"
            )
        };
        let failures = check_shaders(
            &["test://good.wesl".into(), "test://bad.wesl".into()],
            &|path| match path {
                "test://good.wesl" => Some(source("vec4")),
                "test://bad.wesl" => Some(source("vec3")),
                _ => None,
            },
        );
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(
            failures[0].1.starts_with("test://bad.wesl:5: "),
            "{failures:?}"
        );
    }

    /// The functions for the path tracer are in no pipeline of a mesh, and a
    /// shader whose fragment is right does not hide their error.
    #[test]
    fn the_functions_of_a_medium_are_checked_without_a_gpu() {
        let source = |majorant: &str| {
            format!(
                "//!@capability lunco.medium.v1
struct At {{ extinction: f32, asymmetry: f32, albedo: vec3<f32>, emission: vec3<f32> }}
struct Material {{ density: f32 }}
fn medium_at(p: vec3<f32>, m: Material) -> At {{ return At(m.density, 0.0, p, p); }}
fn medium_majorant(m: Material) -> f32 {{ return {majorant}; }}
fn light_along(ray: f32) -> f32 {{ return ray; }}
"
            )
        };
        // Stands for the engine's own module.
        let engine = "import bevy_pbr::render::forward_io::VertexOutput;
fn volume_ray(input: VertexOutput, coverage: u32) -> f32 { return input.position.x; }
fn volume_picture(ray: f32, light: f32) -> vec4<f32> { return vec4<f32>(light); }
";
        let failures = check_shaders(
            &["test://good.wesl".into(), "test://bad.wesl".into()],
            &|path| match path {
                "test://good.wesl" => Some(source("m.density")),
                "test://bad.wesl" => Some(source("m.thickness")),
                VOLUME_STAGE_SHADER => Some(engine.to_owned()),
                _ => None,
            },
        );
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(
            failures[0].1.starts_with("test://bad.wesl:5: "),
            "{failures:?}"
        );
    }

    use super::*;
    use bevy::asset::Assets;

    const NOISE: &str =
        "// A comment moves the lines.\nfn noise(x: f32) -> f32 {\n    return x;\n}\n";

    fn compile(main: &'static str, noise: &'static str) -> Result<(), String> {
        let mut assets = Assets::<Shader>::default();
        let noise = Shader::from_wesl(noise, "test://noise.wesl");
        let main = Shader::from_wesl(main, "test://main.wesl");
        let noise_id = assets.add(noise.clone()).id();
        let main_id = assets.add(main.clone()).id();
        ShaderLibrary::new([(noise_id, noise), (main_id, main)])
            .compile(main_id, &["LIT".into()])
            .map_err(|error| error.to_string())
    }

    const GOOD: &str = "import super::noise::noise;\n\n@fragment\nfn fragment() -> @location(0) vec4<f32> {\n    @if(!LIT) let value = 0.0;\n    @if(LIT) let value = noise(1.0);\n    if value > 0.0 {\n        let bright = value;\n        return vec4(bright);\n    }\n    return vec4(value);\n}\n";

    #[test]
    fn a_valid_shader_compiles() {
        assert_eq!(compile(GOOD, NOISE), Ok(()));
    }

    #[test]
    fn an_error_names_the_line_of_its_own_file() {
        // The nested statement keeps its line although a comment, a condition
        // and an import are gone from the composed text.
        let broken = GOOD.replace("let bright = value;", "let bright: f32 = vec3(value);");
        let error = compile(broken.leak(), NOISE).unwrap_err();
        assert!(error.starts_with("test://main.wesl:8: "), "{error}");

        let error = compile(
            GOOD,
            "// A comment moves the lines.\nfn noise(x: f32) -> f32 {\n    return vec3(x);\n}\n",
        )
        .unwrap_err();
        assert!(error.starts_with("test://noise.wesl:"), "{error}");

        let error = compile(
            GOOD,
            "fn noise(x: f32) -> f32 {\n    let patch = x;\n    return patch;\n}\n",
        )
        .unwrap_err();
        assert!(
            error.starts_with("test://noise.wesl:2: ") && error.contains("reserved word `patch`"),
            "{error}"
        );
    }

    #[test]
    fn a_missing_import_names_the_import() {
        let broken = GOOD.replacen(
            "import super::noise::noise;",
            "import super::noise::noise;\nimport super::nowhere::{\n    lost,\n};",
            1,
        );
        let broken = broken.replace("let bright = value;", "let bright = lost(value);");
        let error = compile(broken.leak(), NOISE).unwrap_err();
        assert!(
            error.starts_with("test://main.wesl:2: ") && error.contains("nowhere"),
            "{error}"
        );

        let error = compile(GOOD, "fn other() {}\n").unwrap_err();
        assert!(error.contains("noise"), "{error}");
    }
}
