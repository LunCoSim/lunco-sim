//! Bevy / API glue for the tool registry.
//!
//! The tool abstraction itself is runtime-agnostic ([`lunco_tools`]); its rhai
//! binding lives in [`lunco_tools_rhai`]. This module is the thin layer that
//! (a) seeds the built-in tools, (b) bridges registration and engine binding into the
//! scripting plugin, and (c) exposes tools on the API (discovery queries; the
//! `RegisterToolLibrary` command lives in `commands.rs`). Keeping the API/Bevy
//! deps here keeps the two tool crates lean and reusable.

#![cfg(feature = "rhai")]

use bevy::prelude::*;
use lunco_api::queries::{ApiQueryProvider, ApiQueryRegistry};
use lunco_api::{ApiQueryError, ApiQueryResult};
use lunco_api_core::ApiErrorCode;
use lunco_api_core::{ApiValue, api_value};
use lunco_hooks::HookValue;
use rhai::Engine;
use std::collections::HashSet;
/// Policy seam that classifies one loaded engine-library Rhai source.
///
/// The Rust side supplies only the canonical asset id. The policy returns a
/// role map such as `#{ role: "prelude" }`, `#{ role: "tool", name: "..." }`,
/// or `#{ role: "ignore" }`. Source categorisation and naming stay authored,
/// while loading and registration remain generic native operations.
pub const SOURCE_CLASSIFY_HOOK: &str = "scripting.source.classify";

lunco_hooks::declare_hook! {
    id: SOURCE_CLASSIFY_HOOK,
    owner: "lunco-scripting",
    description: "Classify loaded Rhai sources as prelude, tool, or ignored content.",
    signature: [asset_id: String],
    output: Map,
    deterministic: false,
    required: false,
    installable: true,
}

/// The active Twin's tool scope is an ECS lifecycle owner. The low-level tool
/// registry keeps standard/core/application/Twin layers separately; this
/// resource only selects the active Twin and retires its registrations in its
/// App's [`lunco_tools::ToolRegistry`].
#[derive(Resource)]
pub struct TwinToolLibraries {
    tools: lunco_tools::ToolRegistry,
    owner: Option<lunco_workspace::TwinId>,
    loaded: HashSet<String>,
}

impl FromWorld for TwinToolLibraries {
    fn from_world(world: &mut World) -> Self {
        Self::new(
            world
                .get_resource_or_init::<lunco_tools::ToolRegistry>()
                .clone(),
        )
    }
}

impl TwinToolLibraries {
    /// An empty scope owner over `tools`.
    pub fn new(tools: lunco_tools::ToolRegistry) -> Self {
        Self {
            tools,
            owner: None,
            loaded: HashSet::new(),
        }
    }

    /// The Twin whose libraries are currently installed.
    pub fn owner(&self) -> Option<lunco_workspace::TwinId> {
        self.owner
    }

    /// Replace the active Twin scope before admitting the new one.
    pub fn activate(&mut self, twin: lunco_workspace::TwinId) {
        self.wind_down();
        self.tools.set_active_twin(Some(twin.raw().to_string()));
        self.owner = Some(twin);
    }

    /// Keep the current scope when it already belongs to `twin`; otherwise
    /// perform the full replacement boundary.
    pub fn ensure_active(&mut self, twin: lunco_workspace::TwinId) {
        if self.owner != Some(twin) {
            self.activate(twin);
        }
    }

    /// Install one library into the active Twin scope. A Twin may shadow a
    /// standard, core, or application tool without overwriting that layer.
    pub fn register(
        &mut self,
        twin: lunco_workspace::TwinId,
        name: &str,
        source: &str,
    ) -> Result<(), String> {
        if self.owner != Some(twin) {
            return Err(format!(
                "tool library scope belongs to {:?}, not Twin {:?}",
                self.owner, twin
            ));
        }
        lunco_tools_rhai::register_rhai_tool_in_scope(
            &self.tools,
            lunco_tools::ToolScope::Twin(twin.raw().to_string()),
            name,
            source,
        );
        self.loaded.insert(name.to_string());
        Ok(())
    }

    /// Install a Twin library from the immutable AST prepared with its source
    /// asset. The ordinary source registration path remains for explicit
    /// editor and journal commands whose source arrives as a command payload.
    pub fn register_prepared(
        &mut self,
        twin: lunco_workspace::TwinId,
        name: &str,
        source: &str,
        ast: rhai::AST,
    ) -> Result<(), String> {
        if self.owner != Some(twin) {
            return Err(format!(
                "tool library scope belongs to {:?}, not Twin {:?}",
                self.owner, twin
            ));
        }
        lunco_tools_rhai::register_prepared_rhai_tool_in_scope(
            &self.tools,
            lunco_tools::ToolScope::Twin(twin.raw().to_string()),
            name,
            source,
            ast,
        );
        self.loaded.insert(name.to_string());
        Ok(())
    }

    /// Restore the names owned by `twin`. A stale close event cannot remove a
    /// replacement Twin's tools.
    pub fn wind_down_for(&mut self, twin: lunco_workspace::TwinId) -> bool {
        if self.owner != Some(twin) {
            return false;
        }
        self.wind_down();
        true
    }

    fn wind_down(&mut self) {
        if let Some(twin) = self.owner {
            self.tools
                .unregister_scope(&lunco_tools::ToolScope::Twin(twin.raw().to_string()));
            self.tools.set_active_twin(None);
        }
        self.loaded.clear();
        self.owner = None;
    }
}

/// Replace the active Twin's tool-library scope before its policy requests
/// selected source assets.
#[lunco_core::Command(default, simulation)]
pub struct ActivateTwinToolScope {
    /// Workspace identity of the active Twin.
    pub twin_id: u64,
}

/// Load and install one indexed tool library selected by Twin Rhai policy.
#[lunco_core::Command(default, simulation)]
pub struct LoadTwinToolLibrary {
    /// Workspace identity of the active Twin.
    pub twin_id: u64,
    /// Library name assigned by policy.
    pub library_name: String,
    /// Indexed Rhai source path relative to the Twin root.
    pub relative_path: String,
}

#[derive(Clone)]
struct PendingTwinTool {
    handle: Handle<crate::source_asset::RhaiSource>,
    twin: lunco_workspace::TwinId,
    library_name: String,
    relative_path: String,
}

/// Async source assets requested by the authored Twin loading policy, and the
/// sources of installed Twin tools. Holding an installed tool's source keeps
/// it watched: an edit reloads it and sends it back through validation.
#[derive(Resource, Default)]
pub struct PendingTwinTools {
    items: Vec<PendingTwinTool>,
    installed: Vec<PendingTwinTool>,
}

impl PendingTwinTools {
    fn release_twin(&mut self, twin: lunco_workspace::TwinId) {
        self.items.retain(|item| item.twin != twin);
        self.installed.retain(|item| item.twin != twin);
    }

    fn install(&mut self, item: PendingTwinTool) {
        self.installed.retain(|installed| {
            installed.twin != item.twin || installed.library_name != item.library_name
        });
        self.installed.push(item);
    }
}

/// Send an installed Twin tool whose source file changed back through
/// validation and installation. A reload that fails to parse keeps the
/// installed version; the source owner reports the failure.
fn revalidate_modified_twin_tools(
    mut events: MessageReader<AssetEvent<crate::source_asset::RhaiSource>>,
    mut pending: ResMut<PendingTwinTools>,
) {
    for event in events.read() {
        let AssetEvent::Modified { id } = event else {
            continue;
        };
        let pending = &mut *pending;
        let (modified, kept) = std::mem::take(&mut pending.installed)
            .into_iter()
            .partition::<Vec<_>, _>(|item| item.handle.id() == *id);
        pending.installed = kept;
        pending.items.extend(modified);
    }
}

#[lunco_core::on_command(ActivateTwinToolScope)]
fn on_activate_twin_tool_scope(
    trigger: bevy::ecs::observer::On<ActivateTwinToolScope>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut scoped: ResMut<TwinToolLibraries>,
    mut pending: ResMut<PendingTwinTools>,
) -> Result<lunco_command_contracts::Ack, String> {
    let twin_id = lunco_workspace::TwinId::new(trigger.event().twin_id);
    if workspace
        .as_deref()
        .is_none_or(|workspace| workspace.active_twin != Some(twin_id))
    {
        return Err(format!("Twin {} is not active", trigger.event().twin_id));
    }
    pending.release_twin(twin_id);
    scoped.activate(twin_id);
    Ok(lunco_command_contracts::Ack::new(
        lunco_command_contracts::OpId::new(),
    ))
}

#[lunco_core::on_command(LoadTwinToolLibrary)]
fn on_load_twin_tool_library(
    trigger: bevy::ecs::observer::On<LoadTwinToolLibrary>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    roots: Option<Res<lunco_assets_core::twin_source::TwinRoots>>,
    asset_server: Option<Res<AssetServer>>,
    mut pending: ResMut<PendingTwinTools>,
) -> Result<lunco_command_contracts::Ack, String> {
    let request = trigger.event();
    let twin_id = lunco_workspace::TwinId::new(request.twin_id);
    let workspace = workspace
        .as_deref()
        .ok_or_else(|| "Workspace is not installed".to_owned())?;
    let twin = workspace
        .twin(twin_id)
        .ok_or_else(|| format!("workspace Twin {} is unavailable", request.twin_id))?;
    if workspace.active_twin != Some(twin_id) {
        return Err(format!("Twin {} is not active", request.twin_id));
    }
    lunco_scripting_rhai_core::names::validate_file_stem(&request.library_name)
        .map_err(|error| format!("invalid Twin tool library name: {error}"))?;
    let relative = std::path::Path::new(&request.relative_path);
    if !lunco_assets_path::is_safe_relative_path(&request.relative_path)
        || !relative
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
        || relative.parent() != Some(std::path::Path::new(TOOLS_DIR))
        || relative
            .extension()
            .and_then(|extension| extension.to_str())
            != Some("rhai")
    {
        return Err(format!(
            "Twin tool path `{}` must be a safe `tools/*.rhai` file",
            request.relative_path
        ));
    }
    if !twin
        .files()
        .iter()
        .any(|entry| entry.relative_path.as_path() == relative)
    {
        return Err(format!(
            "Twin tool path `{}` is not indexed",
            request.relative_path
        ));
    }
    let authority = roots
        .as_deref()
        .ok_or_else(|| "TwinRoots is not installed".to_owned())?
        .authority_for_root(&twin.root)
        .map_err(|_| "Twin asset source is unavailable".to_owned())?
        .ok_or_else(|| "Twin asset source is unavailable".to_owned())?;
    if pending.items.iter().any(|item| {
        item.twin == twin_id
            && item.relative_path == request.relative_path
            && item.library_name == request.library_name
    }) {
        return Ok(lunco_command_contracts::Ack::new(
            lunco_command_contracts::OpId::new(),
        ));
    }
    let asset_server = asset_server.ok_or_else(|| "AssetServer is not installed".to_owned())?;
    let uri = lunco_assets_core::twin_uri(&authority, &request.relative_path);
    let path = lunco_assets_core::asset_path::load_asset_path(&uri, None, None, None)
        .map_err(|error| format!("invalid Twin source `{uri}`: {error}"))?;
    let handle = asset_server.load::<crate::source_asset::RhaiSource>(path);
    pending.items.push(PendingTwinTool {
        handle,
        twin: twin_id,
        library_name: request.library_name.clone(),
        relative_path: request.relative_path.clone(),
    });
    Ok(lunco_command_contracts::Ack::new(
        lunco_command_contracts::OpId::new(),
    ))
}

fn drain_pending_twin_tools(
    mut pending: ResMut<PendingTwinTools>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    assets: Res<Assets<crate::source_asset::RhaiSource>>,
    asset_server: Res<AssetServer>,
    mut driver: Option<
        ResMut<lunco_scripting::scenario::ScenarioDriver<crate::world_bridge::RhaiScenarioRuntime>>,
    >,
    mut scoped: ResMut<TwinToolLibraries>,
    datasets: Option<Res<lunco_assets_datasets::DatasetRegistry>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mount: Option<Res<lunco_core::SceneMountState>>,
    mut commands: Commands,
) {
    let items = std::mem::take(&mut pending.items);
    let mut still_pending = Vec::new();
    for item in items {
        if !workspace
            .as_deref()
            .is_some_and(|workspace| workspace.active_twin == Some(item.twin))
            || scoped.owner() != Some(item.twin)
        {
            continue;
        }
        if crate::source_asset::required_source_data_wait(
            &item.handle,
            &assets,
            &asset_server,
            datasets.as_deref(),
            roots.as_deref(),
            mount.as_ref().and_then(|mount| mount.active_root()),
            &mut commands,
        )
        .is_some()
        {
            still_pending.push(item);
            continue;
        }
        let Some(driver) = driver.as_deref_mut() else {
            warn!(
                "[tool_libs] Rhai runtime is unavailable; cannot validate `{}`",
                item.relative_path
            );
            continue;
        };
        match driver.runtime.try_commit_asset_dependency_closure(
            &item.handle,
            &assets,
            &asset_server,
        ) {
            Ok(true) => {}
            Ok(false) => {
                still_pending.push(item);
                continue;
            }
            Err(error) => {
                warn!(
                    "[tool_libs] cannot prepare imports for `{}`: {error}",
                    item.relative_path
                );
                continue;
            }
        }
        let Some(source) = assets.get(&item.handle) else {
            still_pending.push(item);
            continue;
        };
        let validation = match driver.runtime.validate_prepared_tool_library(
            &item.library_name,
            &source.text,
            source.ast.clone(),
        ) {
            Ok(validation) => validation,
            Err(error) => {
                warn!("[tool_libs] invalid `{}`: {error}", item.relative_path);
                continue;
            }
        };
        if let Err(error) = scoped.register_prepared(
            item.twin,
            &item.library_name,
            &source.text,
            source.ast.clone(),
        ) {
            warn!(
                "[tool_libs] cannot install `{}`: {error}",
                item.relative_path
            );
            continue;
        }
        info!(
            "[tool_libs] loaded Twin library `{}` with {} function{}",
            item.library_name,
            validation.len(),
            if validation.len() == 1 { "" } else { "s" },
        );
        pending.install(item);
    }
    if let Some(driver) = driver.as_deref_mut() {
        lunco_scripting::scenario::ScenarioRuntime::maintain(&mut driver.runtime);
    }
    pending.items = still_pending;
}

fn wind_down_twin_tool_scope(
    trigger: On<lunco_workspace::TwinClosed>,
    mut pending: ResMut<PendingTwinTools>,
    mut scoped: ResMut<TwinToolLibraries>,
) {
    let closed = trigger.event().twin;
    pending.release_twin(closed);
    scoped.wind_down_for(closed);
}

lunco_core::register_commands!(on_activate_twin_tool_scope, on_load_twin_tool_library);

/// Register typed Twin tool-loading commands and their async source lifecycle.
pub fn register_twin_tool_loading(app: &mut App) {
    app.init_resource::<PendingTwinTools>()
        .add_observer(wind_down_twin_tool_scope)
        .add_systems(
            Update,
            (revalidate_modified_twin_tools, drain_pending_twin_tools)
                .chain()
                .after(crate::source_asset::RhaiSourceAssetSet)
                .after(crate::world_bridge::RhaiBuiltinPreparationSet)
                .before(lunco_core::RuntimeCycleSet::Repl),
        );
    register_all_commands(app);
}

/// Register the small native tool that is part of the generic scripting
/// substrate. Source-defined tools are installed by the Bevy asset pipeline.
pub fn register_native_builtins(tools: &lunco_tools::ToolRegistry) {
    lunco_tools_rhai::register_native_tool_in_scope(
        tools,
        lunco_tools::ToolScope::Core,
        "mathx",
        vec!["lerp/3".into()],
        |_engine| {
            let mut m = rhai::Module::new();
            m.set_native_fn("lerp", |a: f64, b: f64, t: f64| Ok(a + (b - a) * t));
            Ok(m)
        },
    );
}

/// Register / hot-replace a rhai-source tool library (the `RegisterToolLibrary`
/// command path). Native/other-backend tools are registered programmatically via
/// [`lunco_tools_rhai`] from host code, not over this string command.
pub fn register_tool_library(tools: &lunco_tools::ToolRegistry, name: &str, source: &str) {
    lunco_tools_rhai::register_rhai_tool(tools, name, source);
}

/// Register a source-defined standard library tool from the `lunco://` asset
/// tree. Standard assets are lower precedence than application and Twin state.
pub fn register_standard_tool_library(
    tools: &lunco_tools::ToolRegistry,
    name: &str,
    source: &str,
    ast: rhai::AST,
) {
    lunco_tools_rhai::register_prepared_rhai_tool_in_scope(
        tools,
        lunco_tools::ToolScope::Standard,
        name,
        source,
        ast,
    );
}

/// Retire a standard library tool selected by the application source policy.
pub fn unregister_standard_tool_library(tools: &lunco_tools::ToolRegistry, name: &str) {
    tools.unregister_scoped(&lunco_tools::ToolScope::Standard, name);
}

/// Apply the authored source-classification policy to one loaded source.
///
/// `Ok(None)` means the source is ignored or no optional policy is active. A
/// malformed policy result is an explicit source diagnostic; it never turns an
/// arbitrary Rhai file into a prelude or callable library by default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptSourceRole {
    /// Install this source into the global prelude module.
    Prelude,
    /// Register this source as a named callable tool library.
    Tool(String),
}

pub fn classify_source(
    hooks: &lunco_hooks::HookRegistry,
    asset_id: &str,
) -> Result<Option<ScriptSourceRole>, String> {
    let Some(result) =
        hooks.invoke_unclassified(SOURCE_CLASSIFY_HOOK, &[HookValue::str(asset_id.to_owned())])
    else {
        return Ok(None);
    };
    let value = result.map_err(|error| error.to_string())?;
    let Some(role) = value.get("role").and_then(HookValue::as_str) else {
        return Err("source classification policy returned no string `role`".into());
    };
    match role {
        "prelude" => Ok(Some(ScriptSourceRole::Prelude)),
        "ignore" => Ok(None),
        "tool" => {
            let Some(name) = value.get("name").and_then(HookValue::as_str) else {
                return Err(
                    "source classification policy selected a tool without a string `name`".into(),
                );
            };
            lunco_scripting_rhai_core::names::validate_file_stem(name).map_err(|error| {
                format!("source classification returned invalid tool name: {error}")
            })?;
            Ok(Some(ScriptSourceRole::Tool(name.to_owned())))
        }
        other => Err(format!(
            "source classification policy returned unknown role '{other}'"
        )),
    }
}

// ── Twin persistence (shared tool libraries → files) ─────────────────────────
//
// Per-entity scenarios live embedded in USD prims (a separate path); shared,
// reusable tool sources persist as ordinary files beneath the Twin's authored
// tool source root. Twin Rhai loading policy selects indexed source assets and
// issues typed load commands. The `RegisterToolLibrary` command path can
// mirror an in-memory registration back to disk via [`save_tool_library_file`].

/// Sub-directory under a Twin root that holds shared rhai tool libraries.
pub const TOOLS_DIR: &str = "tools";

/// Persist a tool library's source to `<root>/tools/<name>.rhai` (creating the
/// dir if needed). The on-disk counterpart of [`register_tool_library`], so an
/// interactively-registered library survives a restart. Native-only.
#[cfg(not(target_arch = "wasm32"))]
pub fn save_tool_library_file(
    root: &std::path::Path,
    name: &str,
    source: &str,
) -> lunco_storage::StorageResult<std::path::PathBuf> {
    lunco_scripting_rhai_core::names::validate_file_stem(name)
        .map_err(lunco_storage::StorageError::Unsupported)?;
    let dir = root.join(TOOLS_DIR);
    let path = dir.join(format!("{name}.rhai"));
    lunco_storage::write_file_sync(&path, source.as_bytes())?;
    Ok(path)
}

/// Registry generation (changes when a tool is registered, replaced, or
/// unregistered) — drives hot-reload.
pub fn generation(tools: &lunco_tools::ToolRegistry) -> u64 {
    tools.generation()
}

/// Bind every registered tool into `engine` as a static module (`name::fn`),
/// logging any that fail (one bad tool never blocks the rest).
pub fn bind_registered_tools(tools: &lunco_tools::ToolRegistry, engine: &mut Engine) {
    for (name, err) in lunco_tools_rhai::bind_registered_tools(tools, engine) {
        error!("[rhai] tool '{name}' failed to bind: {err}");
    }
}

/// Sorted names of every registered tool.
pub fn library_names(tools: &lunco_tools::ToolRegistry) -> Vec<String> {
    tools.names()
}

// ── API discovery surface (tools as a first-class, inspectable concept) ──────
//
// Registration rides the `RegisterToolLibrary` command; these read-side
// providers let any caller (HTTP API, MCP, a UI, an agent) discover what tools
// exist (with their backend), and read source for source-defined ones — the
// tool analogue of `DiscoverSchema` for commands.

/// `ListToolLibraries` → `{ count, libraries: [{ name, backend, functions, scope }] }`.
struct ListToolLibrariesProvider;
impl ApiQueryProvider for ListToolLibrariesProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ListToolLibraries"
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        let tools = world
            .get_resource::<lunco_tools::ToolRegistry>()
            .ok_or_else(|| {
                ApiQueryError::new(ApiErrorCode::InternalError, "tool registry is unavailable")
            })?;
        let libs: Vec<ApiValue> = tools
            .index()
            .into_iter()
            .map(|i| {
                api_value!({
                    "name": i.name,
                    "backend": i.backend,
                    "functions": i.functions,
                    "scope": i.scope,
                })
            })
            .collect();
        let count = libs.len();
        Ok(Some(api_value!({ "count": count, "libraries": libs })))
    }
}

/// `GetToolLibrary` `{ name }` → source, discovery, and live binding readiness
/// for one tool. (`source` is null for native tools, which have no textual
/// source.)
struct GetToolLibraryProvider;
impl ApiQueryProvider for GetToolLibraryProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "GetToolLibrary"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(name) = params.get("name").and_then(ApiValue::as_str) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "GetToolLibrary: `name` required",
            ));
        };
        let tools = world
            .get_resource::<lunco_tools::ToolRegistry>()
            .ok_or_else(|| {
                ApiQueryError::new(ApiErrorCode::InternalError, "tool registry is unavailable")
            })?;
        match tools.get(name) {
            Some(tool) => {
                let sources = world
                    .get_resource::<lunco_assets_runtime::script_source::ScriptSources>()
                    .cloned()
                    .unwrap_or_default();
                let engine = match crate::world_bridge::build_world_engine(
                    world.resource::<lunco_hooks::HookRegistry>(),
                    tools,
                    sources,
                ) {
                    Ok(engine) => engine,
                    Err(error) => {
                        return Err(ApiQueryError::new(ApiErrorCode::InternalError, error));
                    }
                };
                let binding = lunco_tools_rhai::inspect_tool_with_engine(&tool, &engine);
                let scope = tools
                    .active_scope(name)
                    .map(|scope| {
                        api_value!({
                            "kind": scope.as_str(),
                            "id": scope.identity(),
                        })
                    })
                    .unwrap_or_else(|| api_value!({ "kind": "unresolved" }));
                let functions = lunco_api_core::api_value_from_serializable(&binding.functions)?;
                let diagnostics =
                    lunco_api_core::api_value_from_serializable(&binding.diagnostics)?;
                Ok(Some(api_value!({
                    "name": name,
                    "backend": tool.backend().to_string(),
                    "source": tool.source().map(str::to_string),
                    "scope": tools.active_scope(name)
                        .map(|scope| scope.identity()),
                    "active_twin": world
                        .get_resource::<TwinToolLibraries>()
                        .and_then(TwinToolLibraries::owner)
                        .map(|twin| twin.raw()),
                    "scope": scope,
                    "registry_generation": tools.generation(),
                    "functions": functions,
                    "callable": binding.callable,
                    "diagnostics": diagnostics,
                })))
            }
            None => Err(ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("tool library '{name}' not found"),
            )),
        }
    }
}

/// Register the tool discovery providers into the API query registry.
/// Idempotent re: the registry resource (init-if-absent).
pub fn register_queries(app: &mut App) {
    app.init_resource::<ApiQueryRegistry>();
    let mut reg = app.world_mut().resource_mut::<ApiQueryRegistry>();
    reg.register(ListToolLibrariesProvider);
    reg.register(GetToolLibraryProvider);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// Tool source persistence retains the exact authored source bytes.
    #[test]
    fn tool_library_file_save_load_roundtrip() {
        let tools = lunco_tools::ToolRegistry::default();
        let temp = tempfile::tempdir().expect("tool library test directory");
        let root = temp.path();

        let src = "fn double(x) { x * 2 }";
        let path = save_tool_library_file(&root, "persist_probe", src).unwrap();
        assert!(lunco_storage::read_file_sync(&path).is_ok());
        assert_eq!(path, root.join("tools").join("persist_probe.rhai"));

        let stored = lunco_storage::read_file_sync(&path).expect("saved Rhai source");
        let stored = String::from_utf8(stored).expect("UTF-8 Rhai source");
        assert_eq!(stored, src);

        // The scoped owner installs the source into its App's binding registry.
        let twin = lunco_workspace::TwinId::new(1);
        let mut scoped = TwinToolLibraries::new(tools.clone());
        scoped.activate(twin);
        scoped.register(twin, "persist_probe", &stored).unwrap();
        let tool = tools.get("persist_probe").expect("registered");
        assert_eq!(tool.backend(), "rhai");
        assert_eq!(tool.source(), Some(src));
        assert!(scoped.wind_down_for(twin));
        assert!(tools.get("persist_probe").is_none());
    }
}
