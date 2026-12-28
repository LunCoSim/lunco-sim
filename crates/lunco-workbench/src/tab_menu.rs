//! The menu that a right click on a dock tab opens.
//!
//! The kind of the tab gives its own entries ([`InstancePanel::tab_menu`]) and
//! the workbench those that every tab has. The surface `workbench_tab_menu`
//! lists them at the pointer; choosing one runs [`ChooseTabMenuItem`], which
//! needs no open menu.

use super::*;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_ui::OpenContextMenu;
use lunco_workbench_core::TabMenuItem;
use lunco_workbench_core::commands::RevealNavigationSource;

const TAB_MENU: &str = "workbench_tab_menu";
const REVEAL: &str = "workbench.reveal";
const DETACH: &str = "workbench.detach";
const CLOSE: &str = "workbench.close";
/// Size of the window a detached tab gets.
const WINDOW: egui::Vec2 = egui::vec2(640.0, 480.0);

/// Run an entry of the context menu of a dock tab. An entry the tab does not
/// offer now is refused.
#[lunco_core::Command(default, window)]
pub struct ChooseTabMenuItem {
    /// The kind of the tab, or the id of a panel that has one tab.
    pub kind: String,
    /// The instance of a tab that has siblings of its kind.
    pub instance: Option<u64>,
    /// The entry's `key`.
    pub item: String,
}

/// The tab that was clicked with the right button, and where.
#[derive(Resource, Default)]
pub(crate) struct ClickedTab(pub(crate) Option<(TabId, egui::Pos2)>);

#[derive(Resource, Default)]
struct PendingChoices(Vec<(ChooseTabMenuItem, Option<u64>)>);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<ClickedTab>()
        .init_resource::<PendingChoices>()
        .add_systems(Update, (open_menu, run_choices).chain());
    __register_on_choose_tab_menu_item(app);
}

/// The entries of a tab's menu, those of its kind first.
fn entries(layout: &WorkbenchLayout, world: &World, tab: TabId) -> Vec<TabMenuItem> {
    let mut items = Vec::new();
    let (closable, detachable) = match tab {
        TabId::Singleton(id) => {
            let Some(panel) = layout.panels.get(&id) else {
                return items;
            };
            (panel.closable(), panel.can_float())
        }
        TabId::Instance { kind, instance } => {
            let Some(panel) = layout.instance_panels.get(&kind) else {
                return items;
            };
            if let Some(source) = panel.navigation_source(world, instance) {
                let path = lunco_assets_core::asset_path::display_source_path(
                    &source.uri,
                    world.get_resource::<lunco_assets_core::TwinRoots>(),
                );
                items.push(TabMenuItem::note(format!("{} · {path}", source.mode)));
                items.push(TabMenuItem::new(REVEAL, "Reveal in Twin"));
            }
            items.extend(panel.tab_menu(world, instance));
            (
                panel.closable(),
                !panel.shows_retained_body(world, instance),
            )
        }
    };
    let docked = layout
        .dock
        .find_tab(&tab)
        .is_some_and(|path| path.surface.is_main());
    if detachable && docked {
        items.push(TabMenuItem::new(DETACH, "Move to its own window"));
    }
    if closable {
        items.push(TabMenuItem::new(CLOSE, "Close"));
    }
    items
}

fn open_menu(world: &mut World) {
    let Some((tab, at)) = world.resource_mut::<ClickedTab>().0.take() else {
        return;
    };
    let Some(layout) = world.get_resource::<WorkbenchLayout>() else {
        return;
    };
    let rows = entries(layout, world, tab).into_iter().map(|item| {
        ExposureValue::Map(vec![
            ("key".to_owned(), item.key.into()),
            ("label".to_owned(), item.label.into()),
            ("disabled".to_owned(), (!item.enabled).into()),
        ])
    });
    let rows = ExposureValue::Array(rows.collect());
    let mut exposures = world.resource_mut::<EngineExposures>();
    exposures.retain_across_scenes(TAB_MENU);
    exposures.writer(TAB_MENU).property("items", rows);
    let (kind, instance) = match tab {
        TabId::Singleton(id) => (id, String::new()),
        TabId::Instance { kind, instance } => (kind, instance.to_string()),
    };
    world.trigger(OpenContextMenu {
        surface: TAB_MENU.to_owned(),
        at: [at.x, at.y],
        tags: [
            ("ui_source", "items".to_owned()),
            ("ui_command", "ChooseTabMenuItem".to_owned()),
            ("arg_kind", kind.as_str().to_owned()),
            ("arg_instance", instance),
            ("arg_item", "$key".to_owned()),
        ]
        .map(|(name, value)| (name.to_owned(), value))
        .into(),
    });
}

#[on_command(ChooseTabMenuItem)]
fn on_choose_tab_menu_item(
    trigger: On<ChooseTabMenuItem>,
    mut pending: ResMut<PendingChoices>,
    active: Res<ActiveCommandId>,
) -> CommandOutcome {
    pending.0.push((trigger.event().clone(), active.get()));
    CommandOutcome::Pending
}

fn run_choices(world: &mut World) {
    if world.resource::<PendingChoices>().0.is_empty() {
        return;
    }
    // The layout is away while the workbench is drawn.
    if !world.contains_resource::<WorkbenchLayout>() {
        return;
    }
    for (choice, id) in std::mem::take(&mut world.resource_mut::<PendingChoices>().0) {
        let result = world.resource_scope(|world, mut layout: Mut<WorkbenchLayout>| {
            choose(&mut layout, world, &choice).map(|()| Ack::new(OpId::new()))
        });
        if let Some(id) = id {
            world
                .resource_mut::<CommandResults>()
                .record_handler_result(id, result);
        }
    }
}

fn choose(
    layout: &mut WorkbenchLayout,
    world: &mut World,
    choice: &ChooseTabMenuItem,
) -> Result<(), String> {
    let panel = PanelId::intern(&choice.kind);
    let tab = match choice.instance {
        Some(instance) => TabId::instance(panel, instance),
        None => TabId::Singleton(panel),
    };
    if layout.dock.find_tab(&tab).is_none() {
        return Err(format!("no tab of `{}` is open there", choice.kind));
    }
    let offered = entries(layout, world, tab);
    if !offered
        .iter()
        .any(|item| item.enabled && item.key == choice.item)
    {
        return Err(format!("this tab has no entry `{}` now", choice.item));
    }
    match (choice.item.as_str(), tab) {
        (CLOSE, TabId::Singleton(id)) => world
            .resource_mut::<PendingLayoutRequests>()
            .0
            .push(LayoutRequest::RemoveSingleton(id)),
        // Its owner asks first when the tab holds unsaved changes.
        (CLOSE, _) => world.resource_mut::<PendingTabCloses>().push(tab),
        (DETACH, _) => {
            if let Some(path) = layout.dock.find_tab(&tab) {
                let at = egui::pos2(120.0, 120.0);
                layout
                    .dock
                    .detach_tab(path, egui::Rect::from_min_size(at, WINDOW));
            }
        }
        (REVEAL, TabId::Instance { kind, instance }) => {
            let panel = layout.instance_panels.get(&kind);
            if let Some(source) = panel.and_then(|panel| panel.navigation_source(world, instance)) {
                world.trigger(RevealNavigationSource { uri: source.uri });
            }
        }
        (key, TabId::Instance { kind, instance }) => {
            if let Some(panel) = layout.instance_panels.get_mut(&kind) {
                let mut ctx = PanelCtx::new(world);
                panel.choose_tab_menu_item(&mut ctx, instance, key);
                ctx.take_intents().apply(world);
            }
        }
        (_, TabId::Singleton(_)) => {}
    }
    Ok(())
}
