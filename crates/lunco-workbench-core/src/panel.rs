//! Panel contracts shared by domain UI and the concrete workbench shell.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use bevy::prelude::{Component, Entity, Resource, World};
use egui::{Color32, CornerRadius, Frame, Margin, Ui};

use crate::{PerspectiveId, trigger_or_defer};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Stable identifier for a panel or instance-panel kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PanelId(pub &'static str);

impl PanelId {
    /// Return the stable string representation.
    pub const fn as_str(self) -> &'static str {
        self.0
    }

    /// Identity for a name read from data. Equal names share one allocation for
    /// the life of the process.
    pub fn intern(name: &str) -> Self {
        Self(intern(name))
    }
}

/// Request removal of a closeable singleton through the shell's deferred
/// layout mutation boundary.
#[derive(bevy::prelude::Event)]
pub struct RequestClosePanel(pub PanelId);

fn intern(s: &str) -> &'static str {
    static POOL: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let pool = POOL.get_or_init(|| Mutex::new(HashSet::new()));
    let mut guard = pool.lock().expect("panel-id intern pool poisoned");
    if let Some(found) = guard.get(s) {
        return found;
    }
    let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
    guard.insert(leaked);
    leaked
}

impl Serialize for PanelId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0)
    }
}

impl<'de> Deserialize<'de> for PanelId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::intern(&String::deserialize(deserializer)?))
    }
}

/// The semantic slot a panel prefers when a shell builds a layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PanelSlot {
    /// Left-side browser region.
    SideBrowser,
    /// Central tabbed region.
    Center,
    /// Right-side inspector region.
    RightInspector,
    /// Lower pane in the right-side inspector region.
    RightInspectorBottom,
    /// Bottom dock region.
    Bottom,
    /// Registered but not automatically docked.
    Hidden,
}

/// The render target a panel owns, without naming a concrete viewport type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PanelRenderTarget {
    /// The host application's primary scene.
    MainViewport,
    /// A panel-owned offscreen scene identified by panel id.
    Offscreen(PanelId),
}

/// Appearance supplied by the concrete shell for standard panel content cards.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelSurfaceStyle {
    /// Fill used by ordinary panel content.
    pub fill: Color32,
    /// Standard content padding.
    pub inner_margin: Margin,
    /// Standard content corner radius.
    pub corner_radius: CornerRadius,
}

impl Default for PanelSurfaceStyle {
    fn default() -> Self {
        Self {
            fill: Color32::TRANSPARENT,
            inner_margin: Margin::ZERO,
            corner_radius: CornerRadius::ZERO,
        }
    }
}

trait PanelIntent: Send {
    fn apply(self: Box<Self>, world: &mut World);
}

struct SetResourceIntent<T>(T);

impl<T: Resource<Mutability = bevy::ecs::component::Mutable>> PanelIntent for SetResourceIntent<T> {
    fn apply(self: Box<Self>, world: &mut World) {
        if let Some(mut current) = world.get_resource_mut::<T>() {
            *current = self.0;
        }
    }
}

struct TriggerIntent<E>(E);

impl<E: bevy::ecs::event::Event> PanelIntent for TriggerIntent<E>
where
    for<'a> <E as bevy::ecs::event::Event>::Trigger<'a>: Default,
{
    fn apply(self: Box<Self>, world: &mut World) {
        trigger_or_defer(world, self.0);
    }
}

struct CommandIntent<E> {
    event: E,
    origin: lunco_core::CommandOrigin,
}

impl<E: bevy::ecs::event::Event> PanelIntent for CommandIntent<E>
where
    for<'a> <E as bevy::ecs::event::Event>::Trigger<'a>: Default,
{
    fn apply(self: Box<Self>, world: &mut World) {
        crate::menu::trigger_command_with_origin(world, self.event, self.origin);
    }
}

/// Deferred panel intents collected during an egui pass.
pub struct PanelIntents(Vec<Box<dyn PanelIntent>>);

impl PanelIntents {
    /// Apply all intents in their original order.
    pub fn apply(self, world: &mut World) {
        for intent in self.0 {
            intent.apply(world);
        }
    }
}

/// Capability-limited context passed to a panel while it paints.
pub struct PanelCtx<'w> {
    world: &'w mut World,
    surface: PanelSurfaceStyle,
    intents: Vec<Box<dyn PanelIntent>>,
}

impl<'w> PanelCtx<'w> {
    /// Construct a context with the shell's supplied surface style.
    pub fn with_surface(world: &'w mut World, surface: PanelSurfaceStyle) -> Self {
        Self {
            world,
            surface,
            intents: Vec::new(),
        }
    }

    /// Construct a context with a transparent, zero-padding surface.
    pub fn new(world: &'w mut World) -> Self {
        Self::with_surface(world, PanelSurfaceStyle::default())
    }

    /// Finish the render and release the world borrow.
    pub fn take_intents(self) -> PanelIntents {
        PanelIntents(self.intents)
    }

    /// Read a resource without permitting mutation.
    pub fn resource<T: Resource>(&self) -> Option<&T> {
        self.world.get_resource::<T>()
    }

    /// Borrow a main-thread resource for read-only presentation.
    pub fn non_send<T: 'static>(&self) -> Option<&T> {
        self.world.get_non_send::<T>()
    }

    /// Read a required resource, failing visibly when the owner did not install it.
    pub fn resource_expect<T: Resource>(&self) -> &T {
        self.world.resource::<T>()
    }

    /// Read one entity component without exposing a world query.
    pub fn get<T: Component>(&self, entity: Entity) -> Option<&T> {
        self.world.get::<T>(entity)
    }

    /// Check whether any entity has a component of the requested type.
    pub fn has_component<T: Component>(&self) -> bool {
        self.world
            .try_query::<&T>()
            .is_some_and(|mut query| query.iter(self.world).next().is_some())
    }

    /// Fill for the standard panel content surface.
    pub fn panel_content_fill(&self) -> Color32 {
        self.surface.fill
    }

    /// Frame for the standard panel content surface.
    pub fn panel_content_frame(&self) -> Frame {
        Frame::new()
            .fill(self.surface.fill)
            .inner_margin(self.surface.inner_margin)
            .corner_radius(self.surface.corner_radius)
    }

    /// Queue replacement of an existing resource after painting.
    pub fn set_resource<T: Resource<Mutability = bevy::ecs::component::Mutable>>(
        &mut self,
        value: T,
    ) {
        self.intents.push(Box::new(SetResourceIntent(value)));
    }

    /// Queue a typed event after painting.
    pub fn trigger<E: bevy::ecs::event::Event>(&mut self, event: E)
    where
        for<'a> <E as bevy::ecs::event::Event>::Trigger<'a>: Default,
    {
        self.intents.push(Box::new(TriggerIntent(event)));
    }

    /// Queue a typed command with the explicit user or agent origin that
    /// initiated it. The origin remains scoped through deferred UI dispatch.
    pub fn trigger_command<E: bevy::ecs::event::Event>(
        &mut self,
        event: E,
        origin: lunco_core::CommandOrigin,
    ) where
        for<'a> <E as bevy::ecs::event::Event>::Trigger<'a>: Default,
    {
        self.intents.push(Box::new(CommandIntent { event, origin }));
    }

    /// Temporarily borrow one resource while preserving the narrow context.
    pub fn resource_scope<R: Resource, T>(
        &mut self,
        f: impl FnOnce(&mut PanelCtx<'w>, &mut R) -> T,
    ) -> Option<T> {
        let mut resource = self.world.remove_resource::<R>()?;
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self, &mut resource)));
        self.world.insert_resource(resource);
        match result {
            Ok(value) => Some(value),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
}

/// Which application workflow owns a panel entry in the View menu.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelMenuGroup {
    /// Live Twin building workflow.
    Builder,
    /// Runtime telemetry and results inspection workflow.
    Analysis,
    /// Authored document editing workflow.
    Editor,
    /// Modelica engineering workbench workflow.
    Lunica,
    /// Unclassified panels.
    #[default]
    Other,
    /// Internal panel not shown in the menu.
    Hidden,
}

/// Whether the shell owns the panel's vertical scrolling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelScrollPolicy {
    /// Use the shell's standard vertical body scroll area.
    Vertical,
    /// The panel owns its complete interaction surface.
    SelfManaged,
}

/// A singleton dockable panel.
pub trait Panel: Send + Sync + 'static {
    /// Stable panel id.
    fn id(&self) -> PanelId;
    /// Static panel title.
    fn title(&self) -> String;
    /// Dynamic title used by the shell when needed.
    fn dynamic_title(&self, _world: &World) -> String {
        self.title()
    }
    /// Default semantic slot.
    fn default_slot(&self) -> PanelSlot;
    /// Menu group.
    fn menu_group(&self) -> PanelMenuGroup {
        PanelMenuGroup::Other
    }
    /// Perspective that owns this panel's normal workflow, when it has one.
    /// Explicit focus requests activate this perspective before opening the
    /// panel, so a panel cannot report success while remaining in a hidden
    /// perspective dock.
    fn preferred_perspective(&self) -> Option<PerspectiveId> {
        None
    }
    /// Default slot contributed when a perspective is active, without requiring
    /// that perspective's crate to depend on this panel's crate. An explicit
    /// placement in the perspective plan takes precedence.
    fn visible_in_perspective(&self, _perspective: PerspectiveId) -> Option<PanelSlot> {
        None
    }
    /// Whether the panel may be closed.
    fn closable(&self) -> bool {
        true
    }
    /// Whether the panel body is transparent.
    fn transparent_background(&self) -> bool {
        false
    }
    /// Whether the panel may leave the dock for a floating frame or a dock window.
    fn can_float(&self) -> bool {
        self.scene_target().is_none()
    }
    /// Whether a retained surface behind egui draws the body right now. The shell
    /// then leaves the body unpainted, and the body still blocks scene picks.
    fn shows_retained_body(&self, _world: &World) -> bool {
        false
    }
    /// Optional scene target owned by this panel.
    fn scene_target(&self) -> Option<PanelRenderTarget> {
        None
    }
    /// Scrolling policy.
    fn scroll_policy(&self) -> PanelScrollPolicy {
        PanelScrollPolicy::Vertical
    }
    /// Paint the panel and queue typed intents through `ctx`.
    fn render(&mut self, ui: &mut Ui, ctx: &mut PanelCtx);
}

/// A panel kind that can have multiple instance tabs.
pub trait InstancePanel: Send + Sync + 'static {
    /// Stable kind id.
    fn kind(&self) -> PanelId;
    /// Default semantic slot.
    fn default_slot(&self) -> PanelSlot;
    /// Optional View-menu entry.
    fn menu_entry(&self) -> Option<InstancePanelMenuEntry> {
        None
    }
    /// Whether session-allocated ids require a restoration mapping.
    /// Stable instance ids retain their identity when no mapping is supplied.
    fn requires_instance_remap(&self) -> bool {
        false
    }
    /// Dynamic title for one instance.
    fn title(&self, world: &World, instance: u64) -> String;
    /// Exact source shown by this instance, independent of the loaded world.
    fn navigation_source(
        &self,
        _world: &World,
        _instance: u64,
    ) -> Option<crate::navigation::NavigationSource> {
        None
    }
    /// Whether the tab can be closed.
    fn closable(&self) -> bool {
        true
    }
    /// Whether the tab body is transparent.
    fn transparent_background(&self) -> bool {
        false
    }
    /// Whether a retained surface behind egui draws a part of the instance's body
    /// right now. The shell then leaves the body unpainted, and the panel paints
    /// what surrounds the surface.
    fn shows_retained_body(&self, _world: &World, _instance: u64) -> bool {
        false
    }
    /// Scrolling policy.
    fn scroll_policy(&self) -> PanelScrollPolicy {
        PanelScrollPolicy::Vertical
    }
    /// Paint one instance.
    fn render(&mut self, ui: &mut Ui, ctx: &mut PanelCtx, instance: u64);
    /// The entries that a right click on the tab offers before those of the
    /// workbench, such as Close.
    fn tab_menu(&self, _world: &World, _instance: u64) -> Vec<TabMenuItem> {
        Vec::new()
    }
    /// Run the entry of [`Self::tab_menu`] with this key.
    fn choose_tab_menu_item(&mut self, _ctx: &mut PanelCtx, _instance: u64, _key: &str) {}
}

/// An entry of the menu of a dock tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabMenuItem {
    /// Names the entry in `ChooseTabMenuItem`. Keys that start with
    /// `workbench.` belong to the workbench.
    pub key: String,
    /// What the user reads.
    pub label: String,
    /// Whether it can be chosen.
    pub enabled: bool,
}

impl TabMenuItem {
    /// An entry that can be chosen.
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            enabled: true,
        }
    }

    /// A line that only tells something.
    pub fn note(label: impl Into<String>) -> Self {
        Self {
            key: "workbench.note".to_owned(),
            label: label.into(),
            enabled: false,
        }
    }
}

/// A discoverable entry for an instance-panel kind.
#[derive(Clone, Debug)]
pub struct InstancePanelMenuEntry {
    /// Menu group.
    pub group: PanelMenuGroup,
    /// Display title.
    pub title: &'static str,
    /// Canonical instance to open.
    pub instance: u64,
    /// Workflow to activate when opened from the menu, if installed by the host.
    pub perspective: Option<PerspectiveId>,
}

/// Identity of a singleton or instance tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TabId {
    /// Singleton panel tab.
    Singleton(PanelId),
    /// Instance-panel tab.
    Instance {
        /// Instance-panel kind.
        kind: PanelId,
        /// Opaque domain instance id.
        instance: u64,
    },
}

impl TabId {
    /// Construct a singleton tab id.
    pub const fn singleton(id: PanelId) -> Self {
        Self::Singleton(id)
    }

    /// Construct an instance tab id.
    pub const fn instance(kind: PanelId, instance: u64) -> Self {
        Self::Instance { kind, instance }
    }

    /// Stable string used for UI identity/debugging.
    pub fn debug_id(&self) -> String {
        match self {
            Self::Singleton(id) => format!("s:{}", id.as_str()),
            Self::Instance { kind, instance } => format!("i:{}:{}", kind.as_str(), instance),
        }
    }
}

impl From<PanelId> for TabId {
    fn from(id: PanelId) -> Self {
        Self::Singleton(id)
    }
}
