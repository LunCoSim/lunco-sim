//! The title bar of the window: menus, perspective tabs and window buttons.
//!
//! `ui/menu_bar.html` draws it over the strip that [`crate::layout_render`]
//! leaves free above the dock. This module publishes what the bar shows, builds
//! the rows of a menu when it opens, and runs [`ChooseMenuEntry`], which needs no
//! open menu. `shell_menus` says what the menus offer.

use super::*;
use bevy::picking::events::{PointerClick, PointerDragStart};
use bevy_hui::prelude::Tags;
use lunco_exposure_core::{EngineExposures, ExposureValue, publication_due};
use lunco_hooks::HookValue;
use lunco_ui::{MenuOpening, OpenMenus, ShowMenu};
use lunco_workbench_core::{MenuEntry, MenuKind, MenuMark, find_menu_entry};

use crate::shell_menus::{self, ALWAYS_SHOWN, MORE, PERSPECTIVES};

/// Id and namespace of the surface.
const BAR: &str = "workbench_menu_bar";
/// A drag that starts this close to the edge of the window resizes it.
const RESIZE_BORDER: f32 = 6.0;

/// Choose a row of a menu of the title bar, such as `file.save_all`. No menu has
/// to be open. `InspectMenus` lists the rows; one that is not offered now is
/// refused with the reason.
#[lunco_core::Command(default, window)]
pub struct ChooseMenuEntry {
    /// The row's `key`.
    pub entry: String,
}

/// List the rows of a menu of the title bar as they are now, with the reason why
/// a row is disabled.
#[lunco_core::Command(default, window)]
pub struct InspectMenus {
    /// A menu, such as `view`, or one of its rows, such as `view.huds`; empty for
    /// the menus themselves.
    pub menu: String,
}

enum Request {
    Choose(String),
    Inspect(String),
}

/// Work that needs the whole World, for the next update.
#[derive(Resource, Default)]
struct Pending {
    requests: Vec<(Request, Option<u64>)>,
    openings: Vec<(Entity, String)>,
}

/// Whether the bar is too narrow for all of its menus and tabs.
#[derive(Resource, Default)]
struct BarFit {
    /// The width that all of them take, once they did not fit.
    needed: Option<f32>,
    /// The labels that were measured.
    labels: Vec<String>,
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Pending>()
        .init_resource::<BarFit>()
        .add_observer(open_menu)
        .add_observer(drag_window)
        .add_observer(maximize_window)
        .add_systems(
            Update,
            (
                serve_requests.run_if(|pending: Res<Pending>| {
                    !pending.requests.is_empty() || !pending.openings.is_empty()
                }),
                refresh_open_menu.run_if(publication_due()),
                measure_bar.run_if(bar_resized),
                publish_bar.run_if(publication_due().or_else(resource_changed::<BarFit>)),
            )
                .chain(),
        );
    __register_on_choose_menu_entry(app);
    __register_on_inspect_menus(app);
}

fn open_menu(event: On<MenuOpening>, mut pending: ResMut<Pending>) {
    if event.namespace == BAR {
        pending.openings.push((event.menu, event.list.clone()));
    }
}

#[on_command(ChooseMenuEntry)]
fn on_choose_menu_entry(
    trigger: On<ChooseMenuEntry>,
    mut pending: ResMut<Pending>,
    active: Res<ActiveCommandId>,
) -> CommandOutcome {
    let entry = Request::Choose(trigger.event().entry.clone());
    pending.requests.push((entry, active.get()));
    CommandOutcome::Pending
}

#[on_command(InspectMenus)]
fn on_inspect_menus(
    trigger: On<InspectMenus>,
    mut pending: ResMut<Pending>,
    active: Res<ActiveCommandId>,
) -> CommandOutcome {
    let menu = Request::Inspect(trigger.event().menu.clone());
    pending.requests.push((menu, active.get()));
    CommandOutcome::Pending
}

fn serve_requests(world: &mut World) {
    let work = std::mem::take(&mut *world.resource_mut::<Pending>());
    for (request, id) in work.requests {
        let result = match request {
            Request::Choose(entry) => choose(world, &entry).map(|()| Ack::new(OpId::new())),
            Request::Inspect(menu) => {
                inspect(world, &menu).map(|rows| Ack::with_data(OpId::new(), rows))
            }
        };
        if let Some(id) = id {
            world
                .resource_mut::<CommandResults>()
                .record_handler_result(id, result);
        }
    }
    for (menu, list) in work.openings {
        publish_entries(world, &list);
        world.trigger(ShowMenu(menu));
    }
}

/// The rows of the menu a key belongs to.
fn menu_of(world: &World, key: &str) -> Result<Vec<MenuEntry>, String> {
    let menu = key.split('.').next().unwrap_or_default();
    shell_menus::rows(world, menu).ok_or_else(|| {
        let known: Vec<_> = shell_menus::list(world)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        format!("there is no menu `{menu}`; there are {}", known.join(", "))
    })
}

fn find<'a>(rows: &'a [MenuEntry], key: &str) -> Result<&'a MenuEntry, String> {
    find_menu_entry(rows, key).ok_or_else(|| {
        // Name what there is beside the row that was meant.
        let mut near = rows;
        let mut end = key.len();
        while let Some(dot) = key[..end].rfind('.') {
            end = dot;
            if let Some(parent) = find_menu_entry(rows, &key[..end]) {
                near = parent.children();
                break;
            }
        }
        let known: Vec<_> = near
            .iter()
            .filter(|row| row.is_choice())
            .map(|row| row.key.as_str())
            .collect();
        format!(
            "there is no menu entry `{key}`; there are {}",
            known.join(", ")
        )
    })
}

fn choose(world: &mut World, key: &str) -> Result<(), String> {
    let rows = menu_of(world, key)?;
    let entry = find(&rows, key)?;
    if let Some(reason) = &entry.disabled {
        return Err(format!("`{key}` cannot be chosen now: {reason}"));
    }
    let MenuKind::Action(run) = &entry.kind else {
        return Err(format!(
            "`{key}` runs nothing; `InspectMenus` lists its entries"
        ));
    };
    let mut ctx = MenuCtx::new(world);
    run(&mut ctx);
    ctx.take_intents().apply(world);
    Ok(())
}

fn inspect(world: &World, key: &str) -> Result<HookValue, String> {
    if key.is_empty() {
        let menus = shell_menus::list(world).into_iter().map(|(id, label)| {
            HookValue::map([
                ("key", HookValue::str(id)),
                ("label", HookValue::str(label)),
            ])
        });
        return Ok(HookValue::map([(
            "entries",
            HookValue::Array(menus.collect()),
        )]));
    }
    let rows = menu_of(world, key)?;
    let rows = if key.contains('.') {
        find(&rows, key)?.children()
    } else {
        &rows
    };
    Ok(HookValue::map([("entries", inspect_rows(rows))]))
}

fn inspect_rows(rows: &[MenuEntry]) -> HookValue {
    let rows = rows
        .iter()
        .filter(|row| !matches!(row.kind, MenuKind::Separator))
        .map(|row| {
            let mut fields = vec![
                ("key", HookValue::str(&row.key)),
                ("label", HookValue::str(&row.label)),
                (
                    "enabled",
                    HookValue::Bool(row.is_choice() && row.disabled.is_none()),
                ),
            ];
            if let Some(reason) = &row.disabled {
                fields.push(("reason", HookValue::str(reason)));
            }
            if let MenuMark::Check(on) | MenuMark::Radio(on) = row.mark {
                fields.push(("checked", HookValue::Bool(on)));
            }
            for (name, text) in [("shortcut", &row.shortcut), ("hint", &row.hint)] {
                if !text.is_empty() {
                    fields.push((name, HookValue::str(text)));
                }
            }
            if let MenuKind::Menu(children) = &row.kind {
                fields.push(("entries", inspect_rows(children)));
            }
            HookValue::map(fields)
        });
    HookValue::Array(rows.collect())
}

fn text_row(fields: Vec<(&str, String)>) -> ExposureValue {
    ExposureValue::Map(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.into()))
            .collect(),
    )
}

/// Add rows and those they lead to; `list` is the key of what they are part of.
fn publish_rows(out: &mut Vec<ExposureValue>, list: &str, rows: &[MenuEntry]) {
    for row in rows {
        let mark = match row.mark {
            MenuMark::None => "",
            MenuMark::Check(false) => "check",
            MenuMark::Check(true) => "checked",
            MenuMark::Radio(false) => "radio",
            MenuMark::Radio(true) => "chosen",
        };
        let kind = match row.kind {
            MenuKind::Separator => "separator",
            MenuKind::Note => "note",
            MenuKind::Action(_) | MenuKind::Menu(_) => "",
        };
        let leads = !row.children().is_empty();
        out.push(text_row(vec![
            ("list", list.to_owned()),
            ("key", row.key.clone()),
            ("label", row.label.clone()),
            ("kind", kind.to_owned()),
            ("disabled", row.disabled.is_some().to_string()),
            ("hint", row.disabled.as_ref().unwrap_or(&row.hint).clone()),
            ("shortcut", row.shortcut.clone()),
            ("mark", mark.to_owned()),
            ("stays", row.stays.to_string()),
            (
                "opens",
                if leads {
                    row.key.clone()
                } else {
                    String::new()
                },
            ),
            ("anchor", format!("menu.{}", row.key)),
        ]));
        publish_rows(out, &row.key, row.children());
    }
}

/// Publish the rows of one menu, for the popup that shows it.
fn publish_entries(world: &mut World, menu: &str) {
    let mut rows = Vec::new();
    if menu == MORE {
        for (id, label) in shell_menus::list(world) {
            if ALWAYS_SHOWN.contains(&id.as_str()) {
                continue;
            }
            rows.push(text_row(vec![
                ("list", MORE.to_owned()),
                ("key", id.clone()),
                ("label", label),
                ("opens", id.clone()),
                ("anchor", format!("menu.{id}")),
            ]));
            publish_rows(
                &mut rows,
                &id,
                &shell_menus::rows(world, &id).unwrap_or_default(),
            );
        }
    } else {
        let entries = shell_menus::rows(world, menu).unwrap_or_default();
        publish_rows(&mut rows, menu, &entries);
    }
    world
        .resource_mut::<EngineExposures>()
        .writer(BAR)
        .property("entries", ExposureValue::Array(rows));
}

/// An open menu shows what happens while it is open.
fn refresh_open_menu(world: &mut World) {
    let menu = world.get_resource::<OpenMenus>().and_then(|open| {
        let mut open = open.0.iter().filter(|menu| menu.namespace == BAR);
        open.next_back().map(|menu| menu.list.clone())
    });
    if let Some(menu) = menu {
        publish_entries(world, &menu);
    }
}

fn bar_resized(resized: Query<&Tags, Changed<ComputedNode>>) -> bool {
    resized.iter().any(|tags| tags.get("ui_bar_part").is_some())
}

/// Find out whether everything fits, from the width that both ends of the bar
/// take while they show all they have.
fn measure_bar(parts: Query<(&Tags, &ComputedNode)>, mut fit: ResMut<BarFit>) {
    let width = |part: &str| {
        parts
            .iter()
            .find(|(tags, _)| tags.get("ui_bar_part").is_some_and(|name| name == part))
            .map(|(_, node)| node.size().x * node.inverse_scale_factor())
            .filter(|width| *width > 0.0)
    };
    let Some(bar) = width("bar") else {
        return;
    };
    match fit.needed {
        None => {
            let (Some(left), Some(right)) = (width("left"), width("right")) else {
                return;
            };
            if left + right > bar {
                fit.needed = Some(left + right);
            }
        }
        Some(needed) if needed <= bar => fit.needed = None,
        Some(_) => {}
    }
}

/// The perspectives that have a tab in the bar. The others are reached from
/// View → Perspectives and by command.
pub(crate) fn switcher_tabs(layout: &WorkbenchLayout) -> Vec<(PerspectiveId, String)> {
    layout
        .perspectives
        .iter()
        .filter(|perspective| perspective.show_in_switcher())
        .map(|perspective| (perspective.id(), perspective.title()))
        .collect()
}

fn publish_bar(world: &mut World) {
    let menus = shell_menus::list(world);
    let Some(layout) = world.get_resource::<WorkbenchLayout>() else {
        return;
    };
    let tabs = switcher_tabs(layout);
    let active = layout.active_perspective.clone();
    let labels: Vec<String> = menus
        .iter()
        .map(|(_, label)| label)
        .chain(tabs.iter().map(|(_, title)| title))
        .cloned()
        .collect();
    let picker = layout
        .perspectives
        .iter()
        .find(|perspective| Some(perspective.id()) == active)
        .map_or_else(|| "Perspectives".to_owned(), |known| known.title());
    // Other labels take another width.
    if world.resource::<BarFit>().labels != labels {
        world.insert_resource(BarFit {
            needed: None,
            labels,
        });
    }
    let narrow = world.resource::<BarFit>().needed.is_some();

    let button = |id: &str, label: &str| {
        text_row(vec![
            ("key", id.to_owned()),
            ("label", label.to_owned()),
            ("anchor", format!("menu.{id}")),
        ])
    };
    let mut buttons: Vec<_> = menus
        .iter()
        .filter(|(id, _)| !narrow || ALWAYS_SHOWN.contains(&id.as_str()))
        .map(|(id, label)| button(id, label))
        .collect();
    if narrow {
        buttons.push(button(MORE, "More"));
    }
    let anchor = |id: &PerspectiveId| format!("menu.perspective.{}", id.as_str());
    let shown_tabs = if narrow || tabs.len() < 2 {
        &[][..]
    } else {
        &tabs
    };
    let tab_rows = shown_tabs.iter().map(|(id, title)| {
        let (fill, ink) = if active.as_ref() == Some(id) {
            ("var(--button-background)", "var(--text-color)")
        } else {
            ("transparent", "var(--muted-color)")
        };
        text_row(vec![
            ("key", id.as_str().to_owned()),
            ("label", title.clone()),
            ("fill", fill.to_owned()),
            ("ink", ink.to_owned()),
            ("anchor", anchor(id)),
        ])
    });
    let tab_rows = ExposureValue::Array(tab_rows.collect());
    let picker_row = text_row(vec![
        ("key", PERSPECTIVES.to_owned()),
        ("label", picker),
        (
            "anchor",
            tabs.iter()
                .map(|(id, _)| anchor(id))
                .collect::<Vec<_>>()
                .join(" "),
        ),
    ]);
    let pickers = if narrow { vec![picker_row] } else { Vec::new() };

    let title = world
        .query_filtered::<&Window, With<bevy::window::PrimaryWindow>>()
        .single(world)
        .map(|window| window.title.clone())
        .unwrap_or_default();
    let paused = world
        .get_resource::<lunco_time::TimeTransport>()
        .is_some_and(|time| matches!(time.mode, lunco_time::TransportMode::Paused));
    let maximized = world
        .get_resource::<lunco_workbench_window::WindowMaximized>()
        .is_some_and(|window| window.0);
    let shown = !crate::layout_render::is_clean_capture(world);
    let simple = world
        .resource::<crate::simple_interface::SimpleInterface>()
        .shown();
    // The system draws the buttons on macOS, and the browser owns its window.
    let window_buttons = !cfg!(any(target_os = "macos", target_arch = "wasm32"));

    let mut exposures = world.resource_mut::<EngineExposures>();
    exposures.retain_across_scenes(BAR);
    let mut bar = exposures.writer(BAR);
    bar.property(
        "title",
        if title.is_empty() {
            "—"
        } else {
            title.as_str()
        },
    );
    bar.property("simple", simple);
    bar.property("paused", paused);
    bar.property("maximized", maximized);
    bar.property("window_buttons", window_buttons);
    bar.property("system_buttons", cfg!(target_os = "macos"));
    bar.property("menus", ExposureValue::Array(buttons));
    bar.property("tabs", tab_rows);
    bar.property("pickers", ExposureValue::Array(pickers));
    bar.visible(shown);
}

/// The element of the bar that moves the window, when `target` is one.
fn moves_window(elements: &Query<&Tags>, target: Entity) -> bool {
    elements
        .get(target)
        .is_ok_and(|tags| tags.contains_key("ui_window_drag"))
}

fn drag_window(
    drag: On<PointerDragStart>,
    elements: Query<&Tags>,
    mut windows: Query<&mut Window, With<bevy::window::PrimaryWindow>>,
) {
    if drag.entity != drag.original_event_target() || !moves_window(&elements, drag.entity) {
        return;
    }
    if let Ok(mut window) = windows.single_mut()
        && let Some(at) = window.cursor_position()
        && at.y >= RESIZE_BORDER
        && at.x >= RESIZE_BORDER
        && at.x <= window.width() - RESIZE_BORDER
    {
        window.start_drag_move();
    }
}

fn maximize_window(click: On<PointerClick>, elements: Query<&Tags>, mut commands: Commands) {
    if click.count == 2
        && click.entity == click.original_event_target()
        && moves_window(&elements, click.entity)
    {
        commands.trigger(lunco_workbench_window::MaximizeWindow { maximized: None });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_workbench_core::MenuRows;

    #[test]
    fn a_wrong_key_is_answered_with_the_entries_beside_it() {
        let mut menu = MenuRows::new("view");
        menu.menu("huds", "HUDs", |menu| {
            menu.item("show_all", "Show all", |_| {});
            menu.note("text");
        });
        menu.item("back", "Back", |_| {});
        let rows = menu.finish();
        let problem = |key| find(&rows, key).err().unwrap();
        assert!(problem("view.huds.shwo").ends_with("there are view.huds.show_all"));
        assert!(problem("view.nothing").ends_with("there are view.huds, view.back"));
        assert!(find(&rows, "view.huds.show_all").is_ok());
    }

    #[test]
    fn published_rows_name_the_list_they_are_in() {
        let mut menu = MenuRows::new("view");
        menu.menu("huds", "HUDs", |menu| {
            menu.item("clock", "Clock", |_| {}).check(true).stay_open();
        });
        let mut rows = Vec::new();
        publish_rows(&mut rows, "view", &menu.finish());
        let field = |row: &ExposureValue, name: &str| match row {
            ExposureValue::Map(fields) => fields
                .iter()
                .find(|(field, _)| field == name)
                .and_then(|(_, value)| value.scalar_render()),
            _ => None,
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(field(&rows[0], "opens").as_deref(), Some("view.huds"));
        assert_eq!(field(&rows[1], "list").as_deref(), Some("view.huds"));
        assert_eq!(field(&rows[1], "mark").as_deref(), Some("checked"));
        assert_eq!(
            field(&rows[1], "anchor").as_deref(),
            Some("menu.view.huds.clock")
        );
    }
}
