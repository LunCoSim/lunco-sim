//! Capability-limited contexts and registration storage for contributed menus.

use std::sync::Arc;

use bevy::prelude::{Component, Entity, Resource, World};
use egui::Ui;

/// Events emitted while an egui pass owns the concrete workbench layout.
///
/// The shell scopes its private dock state out of the [`World`] so it can pass
/// that state alongside the world to panel and menu callbacks. Triggering an
/// observer in that scope would make an otherwise valid `Res`/`ResMut` fail
/// validation. The menu registry remains installed and is snapshotted for the
/// frame; the renderer installs this queue for the duration of the pass and
/// drains it after the layout is restored.
#[derive(Resource, Default)]
pub struct DeferredWorldTriggers {
    triggers: Vec<Box<dyn FnOnce(&mut World) + Send + Sync>>,
}

impl DeferredWorldTriggers {
    /// Defer one typed observer event until the owning render scope ends.
    pub fn push<E>(&mut self, event: E)
    where
        E: bevy::ecs::event::Event,
        for<'a> E::Trigger<'a>: Default,
    {
        self.triggers
            .push(Box::new(move |world| world.trigger(event)));
    }

    /// Defer one typed command while retaining its UI interaction origin.
    pub fn push_command<E>(&mut self, event: E, origin: lunco_core::CommandOrigin)
    where
        E: bevy::ecs::event::Event,
        for<'a> E::Trigger<'a>: Default,
    {
        self.triggers.push(Box::new(move |world| {
            trigger_command_with_origin(world, event, origin)
        }));
    }

    /// Run queued events in the order in which the callbacks emitted them.
    pub fn apply(self, world: &mut World) {
        for trigger in self.triggers {
            trigger(world);
        }
    }
}

/// Trigger an observer immediately, unless a render pass has installed the
/// deferred queue that protects temporarily scoped owner state.
pub fn trigger_or_defer<E>(world: &mut World, event: E)
where
    E: bevy::ecs::event::Event,
    for<'a> E::Trigger<'a>: Default,
{
    if let Some(mut deferred) = world.get_resource_mut::<DeferredWorldTriggers>() {
        deferred.push(event);
    } else {
        world.trigger(event);
    }
}

/// Trigger a typed command with an explicit producer origin, preserving that
/// origin until the command observers have copied it into their owner records.
pub fn trigger_command_with_origin<E>(
    world: &mut World,
    event: E,
    origin: lunco_core::CommandOrigin,
) where
    E: bevy::ecs::event::Event,
    for<'a> E::Trigger<'a>: Default,
{
    if let Some(mut deferred) = world.get_resource_mut::<DeferredWorldTriggers>() {
        deferred.push_command(event, origin);
        return;
    }

    let previous = world.remove_resource::<lunco_core::ActiveCommandId>();
    let mut active = previous.clone().unwrap_or_default();
    active.set_origin(Some(origin));
    world.insert_resource(active);
    world.trigger(event);
    world.remove_resource::<lunco_core::ActiveCommandId>();
    if let Some(previous) = previous {
        world.insert_resource(previous);
    }
}

trait MenuIntent: Send {
    fn apply(self: Box<Self>, world: &mut World);
}

struct MenuAnchorIntent(String, egui::Rect);

impl MenuIntent for MenuAnchorIntent {
    fn apply(self: Box<Self>, world: &mut World) {
        if let Some(mut anchors) = world.get_resource_mut::<crate::presentation::HelpAnchors>() {
            anchors.set(self.0, self.1);
        }
    }
}

struct SetResourceIntent<T>(T);

impl<T: Resource<Mutability = bevy::ecs::component::Mutable>> MenuIntent for SetResourceIntent<T> {
    fn apply(self: Box<Self>, world: &mut World) {
        if let Some(mut current) = world.get_resource_mut::<T>() {
            *current = self.0;
        }
    }
}

struct TriggerIntent<E>(E);

impl<E: bevy::ecs::event::Event> MenuIntent for TriggerIntent<E>
where
    for<'a> <E as bevy::ecs::event::Event>::Trigger<'a>: Default,
{
    fn apply(self: Box<Self>, world: &mut World) {
        trigger_or_defer(world, self.0);
    }
}

struct CommandIntent<E>(E, lunco_core::CommandOrigin);

impl<E: bevy::ecs::event::Event> MenuIntent for CommandIntent<E>
where
    for<'a> <E as bevy::ecs::event::Event>::Trigger<'a>: Default,
{
    fn apply(self: Box<Self>, world: &mut World) {
        trigger_command_with_origin(world, self.0, self.1);
    }
}

/// Deferred menu intents collected during a menu pass.
pub struct MenuIntents(Vec<Box<dyn MenuIntent>>);

impl MenuIntents {
    /// Apply all menu intents in their original order.
    pub fn apply(self, world: &mut World) {
        for intent in self.0 {
            intent.apply(world);
        }
    }
}

/// Read-only state and typed intent available to a contributed menu row.
pub struct MenuCtx<'w> {
    world: &'w mut World,
    intents: Vec<Box<dyn MenuIntent>>,
}

impl<'w> MenuCtx<'w> {
    /// Construct a menu context for one menu pass.
    pub fn new(world: &'w mut World) -> Self {
        Self {
            world,
            intents: Vec::new(),
        }
    }

    /// Finish the menu pass and release the world borrow.
    pub fn take_intents(self) -> MenuIntents {
        MenuIntents(self.intents)
    }

    /// Read a resource.
    pub fn resource<T: Resource>(&self) -> Option<&T> {
        self.world.get_resource::<T>()
    }

    /// Read one component.
    pub fn get<T: Component>(&self, entity: Entity) -> Option<&T> {
        self.world.get::<T>(entity)
    }

    /// Check whether any entity has a component of the requested type.
    pub fn has_component<T: Component>(&mut self) -> bool {
        let mut query = self.world.query::<&T>();
        query.iter(self.world).next().is_some()
    }

    /// Publish the measured bounds of a menu landmark after painting.
    pub fn landmark(&mut self, key: impl Into<String>, rect: egui::Rect) {
        self.intents
            .push(Box::new(MenuAnchorIntent(key.into(), rect)));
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

    /// Queue a typed command with its UI interaction origin.
    pub fn trigger_command<E: bevy::ecs::event::Event>(
        &mut self,
        event: E,
        origin: lunco_core::CommandOrigin,
    ) where
        for<'a> <E as bevy::ecs::event::Event>::Trigger<'a>: Default,
    {
        self.intents.push(Box::new(CommandIntent(event, origin)));
    }
}

/// Read-only context for an undo/redo availability probe.
pub struct UndoProbeCtx<'w> {
    world: &'w World,
}

impl<'w> UndoProbeCtx<'w> {
    /// Construct a probe context.
    pub fn new(world: &'w World) -> Self {
        Self { world }
    }

    /// Read a resource.
    pub fn resource<T: Resource>(&self) -> Option<&T> {
        self.world.get_resource::<T>()
    }

    /// Read one component.
    pub fn get<T: Component>(&self, entity: Entity) -> Option<&T> {
        self.world.get::<T>(entity)
    }
}

/// Callback accepted by a workbench menu contribution.
pub type MenuCallback = Arc<dyn Fn(&mut Ui, &mut MenuCtx) + Send + Sync>;
/// Grouped settings-menu contributions.
pub type SettingsSubmenu = (String, Vec<MenuCallback>);
/// A contributed top-level menu and its callback.
pub type CustomMenu = (String, MenuCallback);
/// Callback that reports undo/redo availability for a domain.
pub type UndoProbe = Arc<dyn Fn(&UndoProbeCtx) -> Option<(bool, bool)> + Send + Sync>;

/// A HUD's independent user preference and current presentation eligibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HudVisibility {
    /// Whether the user permits this HUD to appear.
    pub enabled: bool,
    /// Whether the current perspective, scene, and authored rules permit presentation.
    pub available: bool,
}

impl HudVisibility {
    /// Effective visibility, shared by presentation and menu consumers.
    pub fn visible(self) -> bool {
        self.enabled && self.available
    }

    /// Render one control for the owner's automatic/show/hide preference.
    /// Availability is independent of the selected preference.
    pub fn menu_row(
        self,
        ui: &mut Ui,
        title: impl Into<egui::WidgetText>,
        preference: Option<bool>,
    ) -> HudMenuRow {
        let mut row = HudMenuRow::default();
        ui.horizontal(|ui| {
            ui.label(title);
            for (label, value) in [("Auto", None), ("Show", Some(true)), ("Hide", Some(false))] {
                let response = ui.selectable_label(preference == value, label);
                match value {
                    None => row.automatic = response.rect,
                    Some(true) => row.show = response.rect,
                    Some(false) => row.hide = response.rect,
                }
                if response.clicked() {
                    row.choice = Some(value);
                }
            }
            ui.label(
                egui::RichText::new(if !self.available {
                    "Unavailable"
                } else if self.visible() {
                    "Visible"
                } else {
                    "Hidden"
                })
                .weak()
                .small(),
            );
        });
        row
    }
}

/// Actual controls and a pending selection, for menu owners and UI diagnostics.
pub struct HudMenuRow {
    pub choice: Option<Option<bool>>,
    pub automatic: egui::Rect,
    pub show: egui::Rect,
    pub hide: egui::Rect,
}

impl Default for HudMenuRow {
    fn default() -> Self {
        Self {
            choice: None,
            automatic: egui::Rect::NOTHING,
            show: egui::Rect::NOTHING,
            hide: egui::Rect::NOTHING,
        }
    }
}

/// User preference for all currently registered user-controlled HUDs.
#[derive(bevy::prelude::Event)]
pub struct SetAllHudVisibility(pub bool);

/// Stable ordering of the HUD menu's independently owned sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HudMenuGroup {
    BuiltIn,
    Twin,
}

/// Registry of menu contributions owned by the workbench contract layer.
#[derive(Resource, Default, Clone)]
pub struct WorkbenchMenuRegistry {
    /// Settings submenus grouped by their label.
    pub settings_submenus: Vec<SettingsSubmenu>,
    /// HUD visibility rows under View → HUDs.
    pub hud_menu: Vec<(HudMenuGroup, MenuCallback)>,
    /// Rows under View → HUD controls that press buttons of visible HUDs.
    pub hud_controls_menu: Vec<MenuCallback>,
    /// Edit-menu callbacks.
    pub edit_menu: Vec<MenuCallback>,
    /// Undo/redo availability probes.
    pub undo_probes: Vec<UndoProbe>,
    /// Help-menu callbacks.
    pub help_menu: Vec<MenuCallback>,
    /// File-menu callbacks.
    pub file_menu: Vec<MenuCallback>,
    /// Time-menu callbacks.
    pub time_menu: Vec<MenuCallback>,
    /// Custom top-level menus.
    pub custom_menus: Vec<CustomMenu>,
    /// Script-authored top-level menus keyed by their source provider and Twin scope.
    pub scripted_menus: Vec<ScriptedMenu>,
    /// Replaceable script-authored Settings submenus keyed by provider and Twin scope.
    pub scripted_settings_submenus: Vec<ScriptedSettingsSubmenu>,
}

/// One callback owned by a replaceable script menu contribution.
#[derive(Clone)]
pub struct ScriptedMenu {
    /// Stable provider key that owns this contribution.
    pub provider: String,
    /// Twin identity for lifecycle cleanup and active-owner visibility, or `None` for application content.
    pub twin_id: Option<u64>,
    /// Policy-defined position among contributions sharing this top-level label.
    pub order: i64,
    /// Draw a divider before this contribution when an earlier one is present.
    pub separator_before: bool,
    /// Top-level menu label.
    pub label: String,
    /// Generic renderer callback for this menu's current tree.
    pub callback: MenuCallback,
}

impl ScriptedMenu {
    /// Application menus are global; Twin menus follow their exact active owner.
    pub fn is_visible_for_active_twin(&self, active_twin_id: Option<u64>) -> bool {
        self.twin_id
            .is_none_or(|owner| Some(owner) == active_twin_id)
    }
}

/// One replaceable Settings submenu contributed by a script provider.
#[derive(Clone)]
pub struct ScriptedSettingsSubmenu {
    /// Stable provider key that owns this contribution.
    pub provider: String,
    /// Twin identity for lifecycle cleanup and active-owner visibility, or `None` for application content.
    pub twin_id: Option<u64>,
    /// Policy-defined position among contributions sharing this submenu label.
    pub order: i64,
    /// Draw a divider before this contribution when an earlier one is present.
    pub separator_before: bool,
    /// Settings submenu label.
    pub label: String,
    /// Generic renderer callback for this submenu's current tree.
    pub callback: MenuCallback,
}

impl ScriptedSettingsSubmenu {
    /// Application settings are global; Twin settings follow their exact active owner.
    pub fn is_visible_for_active_twin(&self, active_twin_id: Option<u64>) -> bool {
        self.twin_id
            .is_none_or(|owner| Some(owner) == active_twin_id)
    }
}

impl WorkbenchMenuRegistry {
    /// Replace all top-level menus contributed by one script provider.
    pub fn replace_scripted_menus(
        &mut self,
        provider: impl Into<String>,
        twin_id: Option<u64>,
        menus: Vec<(i64, bool, String, MenuCallback)>,
    ) {
        let provider = provider.into();
        self.scripted_menus
            .retain(|existing| existing.provider != provider);
        self.scripted_menus.extend(menus.into_iter().map(
            |(order, separator_before, label, callback)| ScriptedMenu {
                provider: provider.clone(),
                twin_id,
                order,
                separator_before,
                label,
                callback,
            },
        ));
    }

    /// Clear all script-authored menus owned by one Twin identity.
    pub fn clear_scripted_twin(&mut self, twin_id: u64) {
        self.scripted_menus
            .retain(|menu| menu.twin_id != Some(twin_id));
        self.scripted_settings_submenus
            .retain(|submenu| submenu.twin_id != Some(twin_id));
    }

    /// Replace all Settings submenus contributed by one script provider.
    pub fn replace_scripted_settings_submenus(
        &mut self,
        provider: impl Into<String>,
        twin_id: Option<u64>,
        submenus: Vec<(i64, bool, String, MenuCallback)>,
    ) {
        let provider = provider.into();
        self.scripted_settings_submenus
            .retain(|existing| existing.provider != provider);
        self.scripted_settings_submenus
            .extend(
                submenus
                    .into_iter()
                    .map(
                        |(order, separator_before, label, callback)| ScriptedSettingsSubmenu {
                            provider: provider.clone(),
                            twin_id,
                            order,
                            separator_before,
                            label,
                            callback,
                        },
                    ),
            );
    }

    /// Top-level labels available to the responsive menu layout for the active Twin.
    pub fn scripted_menu_labels_for_active_twin(
        &self,
        active_twin_id: Option<u64>,
    ) -> impl Iterator<Item = &str> {
        self.scripted_menus
            .iter()
            .filter(move |menu| menu.is_visible_for_active_twin(active_twin_id))
            .map(|menu| menu.label.as_str())
    }

    /// Register a settings submenu.
    pub fn register_settings_submenu<F>(&mut self, label: impl Into<String>, callback: F)
    where
        F: Fn(&mut Ui, &mut MenuCtx) + Send + Sync + 'static,
    {
        let label = label.into();
        if let Some((_, callbacks)) = self
            .settings_submenus
            .iter_mut()
            .find(|(existing, _)| existing == &label)
        {
            callbacks.push(Arc::new(callback));
        } else {
            self.settings_submenus
                .push((label, vec![Arc::new(callback)]));
        }
    }

    /// Register an independently owned HUD visibility menu contribution.
    pub fn register_hud_menu<F>(&mut self, group: HudMenuGroup, callback: F)
    where
        F: Fn(&mut Ui, &mut MenuCtx) + Send + Sync + 'static,
    {
        self.hud_menu.push((group, Arc::new(callback)));
        self.hud_menu.sort_by_key(|(group, _)| *group);
    }

    /// Register a View → HUD controls contribution: an alternate way to press
    /// the buttons of the HUDs currently on screen.
    pub fn register_hud_controls_menu<F>(&mut self, callback: F)
    where
        F: Fn(&mut Ui, &mut MenuCtx) + Send + Sync + 'static,
    {
        self.hud_controls_menu.push(Arc::new(callback));
    }

    /// Register an Edit-menu contribution.
    pub fn register_edit_menu<F>(&mut self, callback: F)
    where
        F: Fn(&mut Ui, &mut MenuCtx) + Send + Sync + 'static,
    {
        self.edit_menu.push(Arc::new(callback));
    }

    /// Register an undo/redo availability probe.
    pub fn register_undo_probe<F>(&mut self, probe: F)
    where
        F: Fn(&UndoProbeCtx) -> Option<(bool, bool)> + Send + Sync + 'static,
    {
        self.undo_probes.push(Arc::new(probe));
    }

    /// Register a Help-menu contribution.
    pub fn register_help_menu<F>(&mut self, callback: F)
    where
        F: Fn(&mut Ui, &mut MenuCtx) + Send + Sync + 'static,
    {
        self.help_menu.push(Arc::new(callback));
    }

    /// Register a File-menu contribution.
    pub fn register_file_menu<F>(&mut self, callback: F)
    where
        F: Fn(&mut Ui, &mut MenuCtx) + Send + Sync + 'static,
    {
        self.file_menu.push(Arc::new(callback));
    }

    /// Register a Time-menu contribution.
    pub fn register_time_menu<F>(&mut self, callback: F)
    where
        F: Fn(&mut Ui, &mut MenuCtx) + Send + Sync + 'static,
    {
        self.time_menu.push(Arc::new(callback));
    }

    /// Register a custom top-level menu.
    pub fn register_custom_menu<F>(&mut self, name: impl Into<String>, callback: F)
    where
        F: Fn(&mut Ui, &mut MenuCtx) + Send + Sync + 'static,
    {
        self.custom_menus.push((name.into(), Arc::new(callback)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::{App, On};

    #[derive(bevy::prelude::Event)]
    struct RenderIntent;

    #[derive(bevy::prelude::Resource)]
    struct LayoutOwner;

    #[derive(bevy::prelude::Resource, Default)]
    struct SeenOrigins(Vec<Option<lunco_core::CommandOrigin>>);

    #[test]
    fn deferred_trigger_runs_after_the_scoped_owner_is_restored() {
        let mut app = App::new();
        app.world_mut().insert_resource(LayoutOwner);
        app.world_mut()
            .insert_resource(WorkbenchMenuRegistry::default());
        app.add_observer(
            |_: On<RenderIntent>,
             _layout: bevy::prelude::Res<LayoutOwner>,
             _menus: bevy::prelude::Res<WorkbenchMenuRegistry>| {},
        );

        // This models World::resource_scope: the owner is absent while the
        // render callback emits its intent, then present before observers run.
        assert!(app.world_mut().remove_resource::<LayoutOwner>().is_some());
        app.world_mut()
            .insert_resource(DeferredWorldTriggers::default());
        trigger_or_defer(app.world_mut(), RenderIntent);
        let deferred = app
            .world_mut()
            .remove_resource::<DeferredWorldTriggers>()
            .expect("render queue remains owned by the pass");
        app.world_mut().insert_resource(LayoutOwner);
        deferred.apply(app.world_mut());
    }

    #[test]
    fn deferred_panel_command_retains_and_restores_its_user_origin() {
        let mut app = App::new();
        app.init_resource::<SeenOrigins>();
        app.world_mut()
            .insert_resource(lunco_core::ActiveCommandId::default());
        app.world_mut()
            .resource_mut::<lunco_core::ActiveCommandId>()
            .set_with_origin(41, Some(lunco_core::CommandOrigin::ApiTransport));
        app.add_observer(
            |_: On<RenderIntent>,
             active: bevy::prelude::Res<lunco_core::ActiveCommandId>,
             mut seen: bevy::prelude::ResMut<SeenOrigins>| {
                seen.0.push(active.origin());
            },
        );
        app.world_mut()
            .insert_resource(DeferredWorldTriggers::default());

        let intents = {
            let mut panel = crate::PanelCtx::new(app.world_mut());
            panel.trigger_command(
                RenderIntent,
                lunco_core::CommandOrigin::LocalUser {
                    session_id: lunco_command_contracts::SessionId(7),
                },
            );
            panel.take_intents()
        };
        intents.apply(app.world_mut());
        assert!(app.world().resource::<SeenOrigins>().0.is_empty());

        let deferred = app
            .world_mut()
            .remove_resource::<DeferredWorldTriggers>()
            .expect("render queue remains owned by the pass");
        deferred.apply(app.world_mut());

        assert_eq!(
            app.world().resource::<SeenOrigins>().0,
            [Some(lunco_core::CommandOrigin::LocalUser {
                session_id: lunco_command_contracts::SessionId(7),
            })]
        );
        let active = app.world().resource::<lunco_core::ActiveCommandId>();
        assert_eq!(active.get(), Some(41));
        assert_eq!(
            active.origin(),
            Some(lunco_core::CommandOrigin::ApiTransport)
        );
    }

    #[test]
    fn deferred_menu_command_retains_and_restores_its_user_origin() {
        let mut app = App::new();
        app.init_resource::<SeenOrigins>();
        app.world_mut()
            .insert_resource(lunco_core::ActiveCommandId::default());
        app.world_mut()
            .resource_mut::<lunco_core::ActiveCommandId>()
            .set_with_origin(41, Some(lunco_core::CommandOrigin::ApiTransport));
        app.add_observer(
            |_: On<RenderIntent>,
             active: bevy::prelude::Res<lunco_core::ActiveCommandId>,
             mut seen: bevy::prelude::ResMut<SeenOrigins>| {
                seen.0.push(active.origin());
            },
        );
        app.world_mut()
            .insert_resource(DeferredWorldTriggers::default());
        let intents = {
            let mut menu = MenuCtx::new(app.world_mut());
            menu.trigger_command(
                RenderIntent,
                lunco_core::CommandOrigin::LocalUser {
                    session_id: lunco_command_contracts::SessionId(8),
                },
            );
            menu.take_intents()
        };
        intents.apply(app.world_mut());
        assert!(app.world().resource::<SeenOrigins>().0.is_empty());
        let deferred = app
            .world_mut()
            .remove_resource::<DeferredWorldTriggers>()
            .unwrap();
        deferred.apply(app.world_mut());
        assert_eq!(
            app.world().resource::<SeenOrigins>().0,
            [Some(lunco_core::CommandOrigin::LocalUser {
                session_id: lunco_command_contracts::SessionId(8),
            })]
        );
        let active = app.world().resource::<lunco_core::ActiveCommandId>();
        assert_eq!(active.get(), Some(41));
        assert_eq!(
            active.origin(),
            Some(lunco_core::CommandOrigin::ApiTransport)
        );
    }
}
