//! What the menus of the title bar offer.
//!
//! The rows of the shell stand here beside those that other crates and scripts
//! register in [`WorkbenchMenuRegistry`]. [`rows`] describes one menu as it is
//! now; `menu_bar` shows it and runs the choices.

use bevy::prelude::*;
use lunco_doc_bevy::EditorIntent;
use lunco_workbench_core::commands::{
    ActivatePerspective, CloseTab, FocusPanel, NavigateHistory, OpenTab, OpenWebUrl,
    ResetWorkspaceLayout, SearchNavigation,
};
use lunco_workbench_core::{
    HudMenuGroup, HudVisibility, MenuCtx, MenuEntry, MenuRows, PanelMenuGroup,
    PerspectiveFloatingPanel, PerspectiveId, RequestClosePanel, SetAllHudVisibility, TabId,
    UndoProbeCtx, WorkbenchMenuRegistry, menu_id,
};
use lunco_workbench_layout::WorkbenchLayout;
use lunco_workspace::WorkspaceResource;

use crate::{LayoutRequest, PendingLayoutRequests, network, running_app_name};

const DOCUMENTATION: &str = "https://luncosim.github.io/luncosim-docs/#current-status";
const NO_DOCUMENT: &str = "No document open";
const NO_TWIN: &str = "No Twin open";

/// The menus of a narrow bar that keep a button of their own.
pub(crate) const ALWAYS_SHOWN: [&str; 2] = ["file", "view"];
/// The menu that holds the others of a narrow bar.
pub(crate) const MORE: &str = "more";
/// The perspectives, where the bar has no room for their tabs.
pub(crate) const PERSPECTIVES: &str = "perspectives";

/// Change whether a Twin's floating panel shows. The layout applies it.
#[derive(Event, Clone)]
struct SetFloatingHud {
    perspective: PerspectiveId,
    panel: PerspectiveFloatingPanel,
    visible: Option<bool>,
}

pub(crate) fn install(app: &mut App) {
    app.add_observer(
        |event: On<SetFloatingHud>, mut pending: ResMut<PendingLayoutRequests>| {
            let event = event.event().clone();
            pending.0.push(LayoutRequest::SetFloatingHud(
                event.perspective,
                event.panel,
                event.visible,
            ));
        },
    );
}

/// The id and label of each menu, in order.
pub(crate) fn list(world: &World) -> Vec<(String, String)> {
    let menu = |id: &str, label: &str| (id.to_owned(), label.to_owned());
    let mut menus = vec![
        menu("file", "File"),
        menu("edit", "Edit"),
        menu("view", "View"),
    ];
    let twin = active_twin(world);
    let registry = world.resource::<WorkbenchMenuRegistry>();
    let labels = registry
        .custom_menus
        .iter()
        .map(|(label, _)| label.as_str())
        .chain(registry.scripted_menu_labels_for_active_twin(twin));
    for label in labels {
        if !menus.iter().any(|(_, known)| known == label) {
            menus.push((menu_id(label), label.to_owned()));
        }
    }
    menus.extend([
        menu("settings", "Settings"),
        menu("help", "Help"),
        menu("time", "Time"),
    ]);
    menus
}

/// The rows of the menu `id` now, or `None` when there is no such menu.
pub(crate) fn rows(world: &World, id: &str) -> Option<Vec<MenuEntry>> {
    let mut menu = MenuRows::new(id);
    match id {
        "file" => file(&mut menu, world),
        "edit" => edit(&mut menu, world),
        "view" => view(&mut menu, world),
        "settings" => settings(&mut menu, world),
        "help" => help(&mut menu, world),
        "time" => time(&mut menu, world),
        PERSPECTIVES => perspectives(&mut menu, world),
        _ => {
            let (_, label) = list(world).into_iter().find(|(known, _)| known == id)?;
            contributed(&mut menu, world, &label);
        }
    }
    Some(menu.finish())
}

fn active_twin(world: &World) -> Option<u64> {
    let workspace = world.get_resource::<WorkspaceResource>()?;
    workspace.active_twin.map(lunco_workspace::TwinId::raw)
}

/// The keys the user gave a command, as text.
fn shortcut(world: &World, command: &str) -> String {
    world
        .get_resource::<lunco_input_core::ActiveInputBindings>()
        .and_then(|bindings| bindings.label(command))
        .unwrap_or_default()
}

fn registry(world: &World) -> &WorkbenchMenuRegistry {
    world.resource::<WorkbenchMenuRegistry>()
}

fn file(menu: &mut MenuRows, world: &World) {
    let workspace = world.resource::<WorkspaceResource>();
    let has_document = workspace.active_document.is_some();
    menu.menu("new", "New", |menu| new_document(menu, world));
    menu.separator();
    // The browser has no folder picker that gives a path to come back to.
    #[cfg(not(target_arch = "wasm32"))]
    {
        menu.item("open", "Open Folder/Twin…", |ctx| {
            ctx.trigger(lunco_workbench_file_ops::ShowOpenFolderPicker {});
        });
        let recents = &workspace.recents;
        menu.menu("recent_twins", "Open Recent Twin", |menu| {
            recent(menu, &recents.twin_paths, |ctx, path| {
                ctx.trigger(lunco_workspace::open::OpenTwin { path });
            });
        })
        .enabled(!recents.twin_paths.is_empty(), "No Twin folders opened yet");
        menu.menu("recent_files", "Open Recent File", |menu| {
            recent(menu, &recents.loose_paths, |ctx, path| {
                ctx.trigger(lunco_doc_bevy::OpenFile { path });
            });
        })
        .enabled(!recents.loose_paths.is_empty(), "No files opened yet");
    }
    menu.separator();
    for (id, label, intent) in [
        ("save", "Save", EditorIntent::Save),
        ("save-as", "Save As…", EditorIntent::SaveAs),
    ] {
        document_command(menu, world, id, label, intent).enabled(has_document, NO_DOCUMENT);
    }
    menu.item("save_all", "Save All", |ctx| {
        ctx.trigger(lunco_workbench_file_ops::SaveAll {});
    });
    menu.item("save_as_twin", "Save as Twin…", |ctx| {
        ctx.trigger(lunco_workbench_file_ops::ShowSaveAsTwinPicker {});
    });
    menu.item("export_twin", "Export Twin…", |ctx| {
        ctx.trigger(lunco_workspace::export::ExportTwin {
            path: String::new(),
            replace: false,
        });
    })
    .enabled(workspace.active_twin.is_some(), NO_TWIN);
    menu.separator();
    menu.menu("network", "Network", |menu| {
        network::menu(menu, &MenuCtx::new(world));
    });
    menu.separator();
    #[cfg(target_arch = "wasm32")]
    {
        menu.item("copy_share_link", "Copy Share Link", |ctx| {
            ctx.trigger(lunco_workbench_file_ops::CopyShareLink {});
        })
        .hint("Copy a URL that encodes this model's source: anyone who opens it gets the model (nothing is uploaded)")
        .enabled(has_document, NO_DOCUMENT);
        menu.separator();
    }
    for describe in &registry(world).file_menu {
        describe(menu, &MenuCtx::new(world));
    }
    menu.separator();
    document_command(menu, world, "close", "Close", EditorIntent::Close)
        .enabled(has_document, NO_DOCUMENT);
}

/// A row for a command of the open document; `id` also names its shortcut.
fn document_command<'a>(
    menu: &'a mut MenuRows,
    world: &World,
    id: &str,
    label: &str,
    intent: EditorIntent,
) -> &'a mut MenuEntry {
    menu.item(&menu_id(id), label, move |ctx| ctx.trigger(intent))
        .shortcut(shortcut(world, &format!("editor.{id}")))
}

fn new_document(menu: &mut MenuRows, world: &World) {
    let create = |starter: String| {
        move |ctx: &mut MenuCtx| {
            ctx.trigger(lunco_workspace::open::CreateTwin {
                path: String::new(),
                name: String::new(),
                default_scene: String::new(),
                starter: starter.clone(),
            });
        }
    };
    menu.item("twin", "Twin…", create(String::new()));
    let starters = world.get_resource::<lunco_workspace::open::TwinStarters>();
    for starter in starters.into_iter().flat_map(|starters| &starters.0) {
        menu.item(
            &menu_id(&format!("starter {starter}")),
            format!("Twin from starter `{starter}`…"),
            create(starter.clone()),
        );
    }
    menu.separator();
    let kinds = world.resource::<lunco_twin::DocumentKindRegistry>();
    for (index, (kind, about)) in kinds.creatable().into_iter().enumerate() {
        let kind = kind.as_str().to_owned();
        let row = menu.item(&menu_id(&kind), &about.display_name, move |ctx| {
            ctx.trigger(lunco_doc_bevy::NewDocument { kind: kind.clone() });
        });
        if let Some(name) = about.default_filename {
            row.hint(format!("The file is called {name} at first"));
        }
        // The shortcut creates the first kind.
        if index == 0 {
            row.shortcut(shortcut(world, "editor.new"));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn recent(
    menu: &mut MenuRows,
    paths: &[std::path::PathBuf],
    open: impl Fn(&mut MenuCtx, String) + Clone + Send + Sync + 'static,
) {
    for path in paths {
        let full = path.display().to_string();
        let name = path.file_name().map(|name| name.to_string_lossy());
        let name = name.map_or_else(|| full.clone(), |name| name.into_owned());
        let open = open.clone();
        let target = full.clone();
        menu.item(&menu_id(&name), name, move |ctx| open(ctx, target.clone()))
            .hint(full);
    }
}

fn edit(menu: &mut MenuRows, world: &World) {
    let registry = registry(world);
    let has_document = world
        .resource::<WorkspaceResource>()
        .active_document
        .is_some();
    // The first domain that knows the document says whether there is something to
    // undo; for one that offers no probe an open document is enough.
    let (can_undo, can_redo) = registry
        .undo_probes
        .iter()
        .find_map(|probe| probe(&UndoProbeCtx::new(world)))
        .unwrap_or((has_document, has_document));
    let why = |nothing| if has_document { nothing } else { NO_DOCUMENT };
    document_command(menu, world, "undo", "Undo", EditorIntent::Undo)
        .enabled(can_undo, why("Nothing to undo"));
    document_command(menu, world, "redo", "Redo", EditorIntent::Redo)
        .enabled(can_redo, why("Nothing to redo"));
    menu.separator();
    for describe in &registry.edit_menu {
        describe(menu, &MenuCtx::new(world));
    }
}

fn view(menu: &mut MenuRows, world: &World) {
    menu.menu(PERSPECTIVES, "Perspectives", |menu| {
        perspectives(menu, world);
    });
    menu.item("simple", "Simple interface", |ctx| {
        ctx.trigger(crate::simple_interface::ShowSimpleInterface { simple: true });
    })
    .hint("Show only the scene and a few controls, without menus and tabs");
    menu.item("reset_layout", "Reset Layout", |ctx| {
        ctx.trigger(ResetWorkspaceLayout {});
    })
    .hint("Put the panels of this perspective back where they were at first");
    menu.separator();
    let registry = registry(world);
    if !registry.hud_menu.is_empty() {
        menu.menu("huds", "HUDs", |menu| huds(menu, world));
    }
    if !registry.hud_controls_menu.is_empty() {
        menu.menu("hud_controls", "HUD controls", |menu| {
            for describe in &registry.hud_controls_menu {
                describe(menu, &MenuCtx::new(world));
            }
        });
    }
    menu.item("find_files", "Find files…", |ctx| {
        ctx.trigger(SearchNavigation::default());
    })
    .shortcut(shortcut(world, "navigation.find"));
    let (back, forward) = crate::navigation::directions(world);
    for (id, label, possible, forward) in [
        ("back", "Back", back, false),
        ("forward", "Forward", forward, true),
    ] {
        menu.item(id, label, move |ctx| {
            ctx.trigger(NavigateHistory { forward });
        })
        .shortcut(shortcut(world, &format!("navigation.{id}")))
        .enabled(possible, "No destination in that direction");
    }
    menu.separator();
    let has_camera = world
        .get_resource::<lunco_viewport_core::SceneViewport>()
        .is_some_and(|viewport| viewport.active_camera.is_some());
    menu.item("move_avatar", "Move avatar to this camera", |ctx| {
        ctx.trigger(lunco_camera_core::MoveAvatarToCamera::default());
    })
    .shortcut(shortcut(world, "camera.move_avatar"))
    .enabled(has_camera, "No camera is active");
    menu.separator();
    for (group, id, label) in [
        (PanelMenuGroup::Builder, "build", "Build"),
        (PanelMenuGroup::Analysis, "analyze", "Analyze"),
        (PanelMenuGroup::Editor, "editor", "Editor"),
        (PanelMenuGroup::Lunica, "lunica", "Lunica"),
        (PanelMenuGroup::Other, "general", "General"),
    ] {
        let panels = panels(world, group);
        if !panels.is_empty() {
            menu.menu(id, label, |menu| panel_rows(menu, panels));
        }
    }
}

/// The perspectives, those of the everyday tabs first.
fn perspectives(menu: &mut MenuRows, world: &World) {
    let Some(layout) = world.get_resource::<WorkbenchLayout>() else {
        return;
    };
    for (pinned, heading) in [(true, "Tasks"), (false, "Specialist")] {
        let mut shown = layout
            .perspectives
            .iter()
            .filter(|perspective| perspective.show_in_switcher() == pinned)
            .peekable();
        if shown.peek().is_none() {
            continue;
        }
        menu.separator();
        menu.note(heading);
        for perspective in shown {
            let id = perspective.id();
            let target = id.as_str().to_owned();
            menu.item(&menu_id(id.as_str()), perspective.title(), move |ctx| {
                ctx.trigger(ActivatePerspective { id: target.clone() });
            })
            .radio(layout.active_perspective.as_ref() == Some(&id))
            .hint(perspective.description());
        }
    }
    menu.separator();
    menu.item("help", "Help for this view", |ctx| {
        ctx.trigger(lunco_workbench_help_ui::OpenPerspectiveHelp::default());
    })
    .shortcut(shortcut(world, "workbench.help"))
    .enabled(
        layout.active_perspective.is_some(),
        "No perspective is active yet",
    );
}

fn huds(menu: &mut MenuRows, world: &World) {
    for (id, label, visible) in [
        ("show_all", "Show all HUDs", true),
        ("hide_all", "Hide all HUDs", false),
    ] {
        let floating = floating_huds(world);
        menu.item(id, label, move |ctx| {
            for (perspective, panel) in &floating {
                ctx.trigger(SetFloatingHud {
                    perspective: perspective.clone(),
                    panel: *panel,
                    visible: Some(visible),
                });
            }
            ctx.trigger(SetAllHudVisibility(visible));
        });
    }
    menu.separator();
    for (group, id, label) in [
        (HudMenuGroup::BuiltIn, "builtin", "Built-in HUDs"),
        (HudMenuGroup::Twin, "twin", "Twin HUDs"),
    ] {
        menu.menu(id, label, |menu| {
            for (_, describe) in registry(world)
                .hud_menu
                .iter()
                .filter(|(known, _)| *known == group)
            {
                describe(menu, &MenuCtx::new(world));
            }
            if group == HudMenuGroup::Twin {
                floating_hud_rows(menu, world);
            }
        });
    }
}

/// The floating panels of the Twin's own perspectives.
fn floating_huds(world: &World) -> Vec<(PerspectiveId, PerspectiveFloatingPanel)> {
    let Some(layout) = world.get_resource::<WorkbenchLayout>() else {
        return Vec::new();
    };
    layout
        .perspectives
        .iter()
        .filter(|perspective| perspective.id().as_str().starts_with("twin/"))
        .flat_map(|perspective| {
            let panels = perspective.layout().floating_panels;
            panels
                .into_iter()
                .map(|panel| (perspective.id(), panel))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn floating_hud_rows(menu: &mut MenuRows, world: &World) {
    let floating = floating_huds(world);
    let Some(layout) = world.get_resource::<WorkbenchLayout>() else {
        return;
    };
    if !floating.is_empty() {
        menu.separator();
        menu.note("Floating panels");
    }
    for (perspective, panel) in floating {
        let preference = layout.floating_hud_preference(&perspective, panel.tab);
        let visibility = HudVisibility {
            enabled: preference.unwrap_or(true),
            available: layout.active_perspective.as_ref() == Some(&perspective),
        };
        let title = match panel.tab {
            TabId::Singleton(id) => layout.panels.get(&id).map(|panel| panel.title()),
            TabId::Instance { kind, instance } => layout
                .instance_panels
                .get(&kind)
                .map(|panel| panel.title(world, instance)),
        };
        let id = format!("{} {}", perspective.as_str(), panel.tab.debug_id());
        menu.hud(
            &menu_id(&id),
            title.unwrap_or_else(|| panel.tab.debug_id()),
            visibility,
            preference,
            move |ctx, visible| {
                ctx.trigger(SetFloatingHud {
                    perspective: perspective.clone(),
                    panel,
                    visible,
                });
            },
        );
    }
}

/// A panel that the View menu opens and closes.
struct PanelRow {
    title: String,
    tab: TabId,
    open: bool,
    closable: bool,
    /// The perspective a document tab opens in.
    perspective: Option<PerspectiveId>,
}

/// The panels of a group, by title. The kind of a document tab lists the one
/// instance it offers, if any.
fn panels(world: &World, group: PanelMenuGroup) -> Vec<PanelRow> {
    let Some(layout) = world.get_resource::<WorkbenchLayout>() else {
        return Vec::new();
    };
    let is_open = |tab: TabId| layout.dock.find_tab(&tab).is_some();
    let single = layout.panels.values().filter_map(|panel| {
        let tab = TabId::Singleton(panel.id());
        (panel.menu_group() == group).then(|| PanelRow {
            title: panel.title(),
            tab,
            open: is_open(tab),
            closable: panel.closable(),
            perspective: None,
        })
    });
    let instances = layout.instance_panels.iter().filter_map(|(kind, panel)| {
        let entry = panel.menu_entry().filter(|entry| entry.group == group)?;
        let tab = TabId::instance(*kind, entry.instance);
        Some(PanelRow {
            title: entry.title.to_owned(),
            tab,
            open: is_open(tab),
            closable: panel.closable(),
            perspective: entry
                .perspective
                .filter(|id| layout.perspectives.iter().any(|known| known.id() == *id)),
        })
    });
    let mut rows: Vec<_> = single.chain(instances).collect();
    // A symbol in front of a title does not count.
    rows.sort_by_cached_key(|row| {
        let title = row.title.trim_start_matches(|c: char| !c.is_alphanumeric());
        title.to_lowercase()
    });
    rows
}

fn panel_rows(menu: &mut MenuRows, panels: Vec<PanelRow>) {
    for panel in panels {
        let PanelRow {
            title,
            tab,
            open,
            closable,
            perspective,
        } = panel;
        let id = match tab {
            TabId::Singleton(id) => id,
            TabId::Instance { kind, .. } => kind,
        };
        menu.item(&menu_id(id.as_str()), title, move |ctx| match tab {
            TabId::Singleton(id) if open => ctx.trigger(RequestClosePanel(id)),
            TabId::Singleton(id) => ctx.trigger(FocusPanel {
                id: id.as_str().to_owned(),
            }),
            TabId::Instance { kind, instance } if open => ctx.trigger(CloseTab {
                kind: kind.as_str().to_owned(),
                instance,
            }),
            TabId::Instance { kind, instance } => {
                if let Some(perspective) = &perspective {
                    ctx.trigger(ActivatePerspective {
                        id: perspective.as_str().to_owned(),
                    });
                }
                ctx.trigger(OpenTab {
                    kind: kind.as_str().to_owned(),
                    instance,
                });
            }
        })
        .check(open)
        .enabled(
            closable || !open,
            "This panel is part of the layout and cannot be closed",
        );
    }
}

/// The rows that crates and scripts give the menu `label`.
fn contributed(menu: &mut MenuRows, world: &World, label: &str) {
    let registry = registry(world);
    for (_, describe) in registry
        .custom_menus
        .iter()
        .filter(|(name, _)| name == label)
    {
        describe(menu, &MenuCtx::new(world));
    }
    let twin = active_twin(world);
    let mut scripted: Vec<_> = registry
        .scripted_menus
        .iter()
        .filter(|menu| menu.label == label && menu.is_visible_for_active_twin(twin))
        .collect();
    scripted.sort_by_key(|menu| (menu.order, &menu.provider));
    for contribution in scripted {
        if contribution.separator_before {
            menu.separator();
        }
        (contribution.describe)(menu, &MenuCtx::new(world));
    }
}

fn settings(menu: &mut MenuRows, world: &World) {
    if let Some(themes) = world.get_resource::<crate::theme_command::ThemeSelection>() {
        menu.note("Theme");
        for choice in themes.choices() {
            let name = choice.id.clone();
            menu.item(
                &format!("theme_{}", menu_id(&name)),
                &choice.label,
                move |ctx| {
                    ctx.trigger(crate::theme_command::SetTheme {
                        name: name.clone(),
                        persist: None,
                    });
                },
            )
            .radio(themes.selected() == Some(choice.id.as_str()))
            .stay_open();
        }
    }
    menu.separator();
    let pages = world.get_resource::<lunco_ui::settings_panel::SettingsPages>();
    for (page, title) in pages.into_iter().flat_map(|pages| pages.list()) {
        menu.item(&menu_id(page), format!("{title}…"), move |ctx| {
            ctx.trigger(lunco_ui::settings_panel::OpenSettings { page: page.into() });
        });
    }
    menu.separator();
    let twin = active_twin(world);
    let mut scripted: Vec<_> = registry(world)
        .scripted_settings_submenus
        .iter()
        .filter(|submenu| submenu.is_visible_for_active_twin(twin))
        .collect();
    scripted.sort_by_key(|submenu| (&submenu.label, submenu.order, &submenu.provider));
    for submenus in scripted.chunk_by(|left, right| left.label == right.label) {
        let label = &submenus[0].label;
        menu.menu(&menu_id(label), label, |menu| {
            for submenu in submenus {
                if submenu.separator_before {
                    menu.separator();
                }
                (submenu.describe)(menu, &MenuCtx::new(world));
            }
        });
    }
}

fn help(menu: &mut MenuRows, world: &World) {
    menu.menu(PERSPECTIVES, "Perspective help", |menu| {
        let layout = world.get_resource::<WorkbenchLayout>();
        for perspective in layout.into_iter().flat_map(|layout| &layout.perspectives) {
            let id = perspective.id().as_str().to_owned();
            menu.item(&menu_id(&id), perspective.title(), move |ctx| {
                ctx.trigger(lunco_workbench_help_ui::OpenPerspectiveHelp {
                    perspective: id.clone(),
                });
            });
        }
    });
    let open = |url: String| move |ctx: &mut MenuCtx| ctx.trigger(OpenWebUrl { url: url.clone() });
    menu.item(
        "documentation",
        "LunCoSim documentation",
        open(DOCUMENTATION.to_owned()),
    )
    .hint(DOCUMENTATION);
    menu.separator();
    if let Some(build) = world.get_resource::<lunco_core::BuildIdentity>() {
        menu.note(format!(
            "{} · {}",
            running_app_name(),
            build.version_label()
        ));
        let source = build.source_url().map(|url| url.to_string());
        menu.item(
            "source",
            "View source commit on GitHub",
            open(source.clone().unwrap_or_default()),
        )
        .enabled(
            source.is_some(),
            "The source commit of this build is unknown",
        );
    }
    menu.separator();
    for describe in &registry(world).help_menu {
        describe(menu, &MenuCtx::new(world));
    }
}

fn time(menu: &mut MenuRows, world: &World) {
    if let Some(transport) = world.get_resource::<lunco_time::TimeTransport>() {
        let paused = matches!(transport.mode, lunco_time::TransportMode::Paused);
        let rate = transport.rate;
        let achieved = world
            .get_resource::<lunco_time::TransportThroughput>()
            .and_then(|throughput| throughput.achieved_rate(transport));
        let actual = match achieved {
            _ if paused => "Paused".to_owned(),
            Some(achieved) => format!("Actual {achieved:.2}x"),
            None => "Actual —".to_owned(),
        };
        let target = lunco_time::realtime_rate_label(rate);
        menu.note(format!("Target {target} · {actual}")).hint(
            "Completed simulation time per real second. The target does not change the physics timestep; limited compute can reduce the rate that is reached.",
        );
        menu.menu("rate", "Simulation rate", |menu| {
            for &option in lunco_time::REALTIME_RATE_OPTIONS {
                menu.item(
                    &format!("x{option}"),
                    lunco_time::realtime_rate_label(option),
                    move |ctx| {
                        ctx.trigger(lunco_time::SetTimeTransport {
                            playing: Some(true),
                            rate: Some(option),
                        });
                    },
                )
                .radio(!paused && (rate - option).abs() < f64::EPSILON);
            }
        })
        .hint("Physics included. A choice also resumes a paused simulation.");
    }
    menu.separator();
    for describe in &registry(world).time_menu {
        describe(menu, &MenuCtx::new(world));
    }
}
