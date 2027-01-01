//! Backend-agnostic **tool** registry.
//!
//! A *tool* is a named, reusable unit a scenario reaches two ways:
//!
//! - **As a script-call library** — a bundle of callable functions invoked as
//!   `name::fn(...)`. A tool's IMPLEMENTATION is pluggable: rhai source, native
//!   Rust, or (later) any other runtime. The `lunco-tools-rhai` adapter binds
//!   each registered tool into a script engine so a scenario can call it.
//! - **As an engine action** — when a task/program action fires a tool name,
//!   the bevy-aware adapter (`lunco-tools-bevy`) runs it.
//!   That path is bevy-specific (it needs `&mut World`/`Commands`), so it lives
//!   in `lunco-tools-bevy`, NOT here — see [`ExecutableTool`] there.
//!
//! This crate owns only the *abstraction* + the layered registry + discovery,
//! and is deliberately dependency-free so the rhai-binding adapter
//! (`lunco-tools-rhai`) stays slim. The two adapter capabilities —
//! script-binding (rhai) and behaviour-tree execution (bevy) — live in their
//! own crates, each pulling only what it needs.
//!
//! ```ignore
//! // any adapter registers a tool (script-callable; optionally executable)…
//! registry.register(Arc::new(MyTool));
//! // …lunco-tools-rhai binds it into an engine as `name::fn(...)`,
//! // …lunco-tools-bevy runs it when the action is also executable.
//! ```

use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// Lifecycle layer that owns a registered tool.
///
/// Layers are resolved from broad to narrow: the standard library is the base,
/// core mechanisms may replace it, application state may replace core tools,
/// and the active Twin has the narrowest scope. On a network client the scene
/// of its host stands in the place of the active Twin. The registry stores every
/// layer separately, so closing a Twin cannot restore a stale snapshot over a
/// newer application or core registration.
#[derive(
    Clone, Debug, PartialEq, Eq, Hash, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub enum ToolScope {
    /// Shared assets shipped by the engine (`lunco://`).
    Standard,
    /// Always-on engine mechanisms and native substrate tools.
    Core,
    /// Process/application-owned dynamic state.
    Application,
    /// The currently active Twin's authored state.
    Twin(String),
    /// The scene a network client received from its host, which brings the
    /// libraries of the host's Twin.
    Scene(String),
}

impl ToolScope {
    /// Stable API spelling for the owning layer.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Standard => "standard",
            Self::Core => "core",
            Self::Application => "application",
            Self::Twin(_) => "twin",
            Self::Scene(_) => "scene",
        }
    }

    /// Stable identity used in diagnostics and API discovery.
    pub fn identity(&self) -> String {
        match self {
            Self::Standard => "standard".into(),
            Self::Core => "core".into(),
            Self::Application => "application".into(),
            Self::Twin(id) => format!("twin:{id}"),
            Self::Scene(id) => format!("scene:{id}"),
        }
    }
}

/// A named bundle of callable functions, independent of implementation language.
///
/// Implementors live in adapter crates: `RhaiTool` / `NativeRhaiTool` in
/// `lunco-tools-rhai`, a future `PythonTool`, etc. The metadata methods are
/// runtime-neutral (used for discovery here); a runtime adapter downcasts via
/// [`Tool::as_any`], or reads [`Tool::source`], to actually bind the tool.
///
/// This trait is **bevy-free** — it covers discovery + script-binding only. A
/// tool that is ALSO executable as a behaviour-tree action additionally
/// implements `lunco_tools_bevy::ExecutableTool` (which carries `&mut World`).
/// The bevy-free / bevy-aware split keeps `lunco-tools-rhai` slim.
pub trait Tool: Send + Sync + 'static {
    /// Namespace the tool is invoked under (`name::fn(...)`). Unique key.
    fn name(&self) -> &str;
    /// Implementation backend, for discovery: `"rhai"`, `"rust"`, `"python"`, …
    fn backend(&self) -> &str;
    /// Function signatures the tool exposes, as `"fn_name/arity"` strings.
    fn functions(&self) -> Vec<String>;
    /// Textual source, when the tool is source-defined (rhai/python/…); `None`
    /// for native tools. A runtime adapter can bind any source-defined tool
    /// generically by compiling this.
    fn source(&self) -> Option<&str> {
        None
    }
    /// Downcast hook so a runtime adapter can recover a concrete tool type it
    /// knows how to bind (e.g. a native tool carrying a Rust builder closure),
    /// and so `lunco-tools-bevy` can recover an [`ExecutableTool`] supertrait.
    fn as_any(&self) -> &dyn Any;
}

/// Discovery record for one registered tool (the shape exposed over the API).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolInfo {
    pub name: String,
    pub backend: String,
    pub functions: Vec<String>,
    /// Layer that currently owns the visible registration.
    pub scope: String,
}

type ToolLayers = HashMap<ToolScope, Arc<dyn Tool>>;

#[derive(Default)]
struct ToolLayerState {
    tools: HashMap<String, ToolLayers>,
    active_twin: Option<ToolScope>,
    active_scene: Option<ToolScope>,
}

impl ToolLayerState {
    fn resolve<'a>(&'a self, layers: &'a ToolLayers) -> Option<(&'a ToolScope, &'a Arc<dyn Tool>)> {
        self.active_scene
            .as_ref()
            .or(self.active_twin.as_ref())
            .into_iter()
            .chain([
                &ToolScope::Application,
                &ToolScope::Core,
                &ToolScope::Standard,
            ])
            .find_map(|scope| layers.get_key_value(scope))
    }

    fn visible(&self) -> impl Iterator<Item = (&String, &ToolScope, &Arc<dyn Tool>)> {
        self.tools.iter().filter_map(move |(name, layers)| {
            self.resolve(layers)
                .map(|(scope, tool)| (name, scope, tool))
        })
    }
}

/// One App's layered tool registry.
///
/// Each App (simulation World) owns its own registry, so two Worlds in one
/// process keep separate tools and separate active Twin overlays. `Clone` is
/// an `Arc` bump: workers and script engines capture a clone of the owning
/// App's handle. With the `bevy` feature the handle is a Bevy `Resource`.
#[derive(Clone, Default)]
#[cfg_attr(feature = "bevy", derive(bevy_ecs::resource::Resource))]
pub struct ToolRegistry {
    state: Arc<RwLock<ToolLayerState>>,
    generation: Arc<AtomicU64>,
}

impl ToolRegistry {
    fn read(&self) -> std::sync::RwLockReadGuard<'_, ToolLayerState> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, ToolLayerState> {
        self.state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether two handles name the same registry.
    pub fn same_registry(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    /// Register (or hot-replace) an application-owned tool by its
    /// [`Tool::name`]. Bumps the generation so runtime adapters re-bind.
    pub fn register(&self, tool: Arc<dyn Tool>) {
        self.register_scoped(ToolScope::Application, tool);
    }

    /// Register (or hot-replace) a tool in an explicit lifecycle layer.
    pub fn register_scoped(&self, scope: ToolScope, tool: Arc<dyn Tool>) {
        let name = tool.name().to_owned();
        let mut state = self.write();
        let replaced = state.tools.entry(name).or_default().insert(scope, tool);
        self.bump();
        drop(state);
        drop(replaced);
    }

    /// Select the active Twin overlay. `None` removes every Twin layer from the
    /// visible registry without touching the stored standard/core/application
    /// registrations.
    pub fn set_active_twin(&self, twin: Option<String>) {
        let mut state = self.write();
        let scope = twin.map(ToolScope::Twin);
        if state.active_twin == scope {
            return;
        }
        state.active_twin = scope;
        self.bump();
    }

    /// Select the overlay of a scene received from a host. While it is set it
    /// hides the active Twin overlay: the scripts of a host's scene see only
    /// the libraries that host serves.
    pub fn set_active_scene(&self, scene: Option<String>) {
        let mut state = self.write();
        let scope = scene.map(ToolScope::Scene);
        if state.active_scene == scope {
            return;
        }
        state.active_scene = scope;
        self.bump();
    }

    /// Remove every registration owned by one scope.
    pub fn unregister_scope(&self, scope: &ToolScope) -> usize {
        let mut state = self.write();
        let mut removed = Vec::new();
        state.tools.retain(|_, layers| {
            removed.extend(layers.remove(scope));
            !layers.is_empty()
        });
        if !removed.is_empty() {
            self.bump();
        }
        drop(state);
        removed.len()
    }

    /// Remove an application-owned tool by name and bump the binding
    /// generation. Explicit lifecycle owners use [`Self::unregister_scoped`].
    pub fn unregister(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.unregister_scoped(&ToolScope::Application, name)
    }

    /// Remove one tool from an explicit layer.
    pub fn unregister_scoped(&self, scope: &ToolScope, name: &str) -> Option<Arc<dyn Tool>> {
        let mut state = self.write();
        let layers = state.tools.get_mut(name)?;
        let removed = layers.remove(scope)?;
        if layers.is_empty() {
            state.tools.remove(name);
        }
        self.bump();
        Some(removed)
    }

    /// Monotonic registry generation. Runtime adapters compare this against
    /// their last binding to detect changes to registrations or the overlay.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    /// Every visible tool after scope resolution (clones the `Arc`s). Order
    /// unspecified.
    pub fn all(&self) -> Vec<Arc<dyn Tool>> {
        self.read()
            .visible()
            .map(|(_, _, tool)| Arc::clone(tool))
            .collect()
    }

    /// A registered tool by name, if any.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.get_with_scope(name).map(|(_, tool)| tool)
    }

    /// Resolve a tool and its lifecycle owner from the same registry snapshot.
    /// Queued consumers retain the scope and revalidate it before dispatch.
    pub fn get_with_scope(&self, name: &str) -> Option<(ToolScope, Arc<dyn Tool>)> {
        let state = self.read();
        let (scope, tool) = state.resolve(state.tools.get(name)?)?;
        Some((scope.clone(), Arc::clone(tool)))
    }

    /// The layer that currently owns the visible tool, if any.
    pub fn active_scope(&self, name: &str) -> Option<ToolScope> {
        self.get_with_scope(name).map(|(scope, _)| scope)
    }

    /// Sorted names of every visible tool.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .read()
            .visible()
            .map(|(name, _, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    /// Discovery index (name + backend + function sigs) for every tool, sorted
    /// by name — the data behind a `ListToolLibraries` API query.
    pub fn index(&self) -> Vec<ToolInfo> {
        let tools: Vec<_> = self
            .read()
            .visible()
            .map(|(name, scope, tool)| (name.clone(), scope.clone(), Arc::clone(tool)))
            .collect();
        let mut tools: Vec<_> = tools
            .into_iter()
            .map(|(name, scope, tool)| ToolInfo {
                name,
                backend: tool.backend().to_string(),
                functions: tool.functions(),
                scope: scope.identity(),
            })
            .collect();
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        tools
    }

    /// Every visible tool that can be armed as a click tool — i.e. exposes
    /// [`UI_CLICK_FN`] — sorted by name.
    ///
    /// This is the palette's whole source of truth. Dropping a `.rhai` into
    /// `assets/scripting/tools/` with an `on_click(context)` puts a button in
    /// the editor, with no Rust involved on either side.
    pub fn ui_click_tools(&self) -> Vec<ToolInfo> {
        self.index()
            .into_iter()
            .filter(|t| t.functions.iter().any(|f| f == UI_CLICK_FN))
            .collect()
    }

    /// Does tool `name` expose function signature `sig` (e.g. `"ui_hint/0"`)?
    pub fn has_function(&self, name: &str, sig: &str) -> bool {
        self.get(name)
            .is_some_and(|t| t.functions().iter().any(|f| f == sig))
    }

    /// Resolve a callable one-argument hook and its authoritative registration
    /// owner.
    pub fn resolve_hook(&self, tool: &str, hook: &str) -> Result<ToolScope, String> {
        if [tool, hook]
            .iter()
            .any(|id| id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        {
            return Err(format!("invalid script-tool hook '{tool}::{hook}'"));
        }
        let (scope, registered) = self
            .get_with_scope(tool)
            .ok_or_else(|| format!("script tool '{tool}' is not registered"))?;
        if !registered
            .functions()
            .iter()
            .any(|f| f == &format!("{hook}/1"))
        {
            return Err(format!("script tool '{tool}' has no {hook}/1 handler"));
        }
        Ok(scope)
    }

    /// The textual source of a registered tool, when it is source-defined.
    pub fn source(&self, name: &str) -> Option<String> {
        self.get(name)
            .and_then(|tool| tool.source().map(str::to_string))
    }
}

/// The function a tool must expose to become a CLICK TOOL in the editor's Tools
/// palette: `on_click(context)`, called with the structured scene context when
/// the tool is armed and the user clicks the scene. The context includes a
/// `button` field (`"primary"`, `"secondary"`, or `"middle"`) so authored
/// tools can choose their mouse-button policy.
///
/// Declared as a signature rather than a separate registration call so a tool
/// opts into the UI by *being usable from it* — write the handler and the button
/// appears. There is no second list to keep in step, and no way to register a
/// palette entry that then has nothing to run.
pub const UI_CLICK_FN: &str = "on_click/1";

/// Optional companions to [`UI_CLICK_FN`], read the same way. Absent is fine:
/// the palette falls back to the tool's own name and no hint.
pub const UI_LABEL_FN: &str = "ui_label/0";
/// Optional hover text, as `ui_hint/0`.
pub const UI_HINT_FN: &str = "ui_hint/0";

#[cfg(test)]
mod tests {
    use super::*;

    struct Dummy;
    impl Tool for Dummy {
        fn name(&self) -> &str {
            "dummy"
        }
        fn backend(&self) -> &str {
            "test"
        }
        fn functions(&self) -> Vec<String> {
            vec!["f/1".into()]
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    struct ScopedDummy(&'static str);
    impl Tool for ScopedDummy {
        fn name(&self) -> &str {
            self.0
        }
        fn backend(&self) -> &str {
            "test"
        }
        fn functions(&self) -> Vec<String> {
            vec!["scope/0".into()]
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    #[test]
    fn register_then_discover() {
        let tools = ToolRegistry::default();
        let gen0 = tools.generation();
        tools.register(Arc::new(Dummy));
        assert!(
            tools.generation() > gen0,
            "register must bump the generation"
        );
        assert!(tools.names().contains(&"dummy".to_string()));
        let info = tools
            .index()
            .into_iter()
            .find(|i| i.name == "dummy")
            .unwrap();
        assert_eq!(info.backend, "test");
        assert_eq!(info.functions, vec!["f/1".to_string()]);
        // native tool → no source
        assert_eq!(tools.source("dummy"), None);
        // downcast hook recovers the concrete type
        assert!(tools.get("dummy").unwrap().as_any().is::<Dummy>());
    }

    #[test]
    fn visible_tool_is_resolved_by_scope_and_twin_shutdown_is_isolated() {
        let tools = ToolRegistry::default();
        let name = "scoped_registry_probe";
        tools.register_scoped(ToolScope::Standard, Arc::new(ScopedDummy(name)));
        tools.register_scoped(ToolScope::Core, Arc::new(ScopedDummy(name)));
        tools.register_scoped(ToolScope::Application, Arc::new(ScopedDummy(name)));
        assert_eq!(tools.active_scope(name), Some(ToolScope::Application));

        let twin = ToolScope::Twin("probe".into());
        let other = ToolScope::Twin("other_probe".into());
        let twin_tool: Arc<dyn Tool> = Arc::new(ScopedDummy(name));
        tools.register_scoped(twin.clone(), Arc::clone(&twin_tool));
        tools.register_scoped(other.clone(), Arc::new(ScopedDummy(name)));
        tools.set_active_twin(Some("probe".into()));
        assert_eq!(tools.active_scope(name), Some(twin.clone()));
        let (scope, tool) = tools
            .get_with_scope(name)
            .expect("resolved Twin tool snapshot");
        assert_eq!(scope, twin);
        assert!(Arc::ptr_eq(&tool, &twin_tool));
        assert_eq!(
            tools
                .index()
                .into_iter()
                .find(|info| info.name == name)
                .unwrap()
                .scope,
            scope.identity()
        );
        assert_eq!(
            tools
                .names()
                .into_iter()
                .filter(|visible| visible == name)
                .count(),
            1
        );

        assert_eq!(tools.unregister_scope(&twin), 1);
        assert_eq!(tools.active_scope(name), Some(ToolScope::Application));
        tools.set_active_twin(Some("other_probe".into()));
        assert_eq!(tools.active_scope(name), Some(other.clone()));
        assert_eq!(tools.unregister_scope(&other), 1);
        tools.set_active_twin(None);
        tools.unregister_scoped(&ToolScope::Application, name);
        assert_eq!(tools.active_scope(name), Some(ToolScope::Core));
        tools.unregister_scoped(&ToolScope::Core, name);
        tools.unregister_scoped(&ToolScope::Standard, name);
        assert!(tools.get(name).is_none());
    }

    #[test]
    fn a_hosts_scene_hides_the_local_twin_until_it_is_left() {
        let tools = ToolRegistry::default();
        let twin = ToolScope::Twin("7".into());
        let scene = ToolScope::Scene("9".into());
        tools.register_scoped(twin.clone(), Arc::new(ScopedDummy("only_in_the_twin")));
        tools.register_scoped(twin.clone(), Arc::new(ScopedDummy("in_both")));
        tools.register_scoped(scene.clone(), Arc::new(ScopedDummy("in_both")));
        tools.set_active_twin(Some("7".into()));
        assert_eq!(tools.active_scope("in_both"), Some(twin.clone()));

        tools.set_active_scene(Some("9".into()));
        assert_eq!(tools.active_scope("in_both"), Some(scene.clone()));
        assert!(tools.get("only_in_the_twin").is_none());

        assert_eq!(tools.unregister_scope(&scene), 1);
        tools.set_active_scene(None);
        assert_eq!(tools.active_scope("in_both"), Some(twin.clone()));
        assert_eq!(tools.active_scope("only_in_the_twin"), Some(twin));
    }
}
