//! Workbench layout composition and dock rendering.

use super::*;
use crate::render::configured_command_shortcut;
use lunco_workbench_core::trigger_or_defer;
use std::borrow::Cow;

pub(super) fn render_layout(
    ctx: &egui::Context,
    layout: &mut WorkbenchLayout,
    world: &mut World,
    backdrop_camera: Option<Entity>,
    theme: &lunco_theme::Theme,
    menus: &WorkbenchMenuRegistry,
    direct_menu_labels: &[String],
    anchor_rects: &mut Vec<(Cow<'static, str>, egui::Rect)>,
) {
    // ── Clean capture ───────────────────────────────────────────────
    // A frame the offline recorder is capturing is a FILM frame: the whole
    // workbench chrome — menu/title bar, status strip (and its FPS readout),
    // dock — must not be burnt into the footage. Skipping this
    // pass while a recording is active leaves the 3D view full-bleed; the
    // deliberate overlays (input HUD, vessel telemetry, notifications) are
    // drawn by their own systems and survive. Scoped to `active`, so the
    // editor comes back the instant the recorder stops — and between shots,
    // where no frame is captured, any flicker is invisible in the footage.
    // The offline recorder is driven over the command surface, so it — and with it
    // the question "is a frame being captured?" — exists only under `api`.
    #[cfg(feature = "api")]
    if world
        .get_resource::<lunco_capture::screenshot::OfflineRecordingState>()
        .is_some_and(|r| r.active)
        && !world
            .get_resource::<OfflineRecordingPresentation>()
            .is_some_and(|p| p.retain_workbench_chrome)
    {
        if let Some(mut presentation) =
            world.get_resource_mut::<lunco_capture::presentation::CaptureUiPresentation>()
        {
            presentation.set_loading_visible(false);
        }
        viewport::set_workbench_backdrop(world, backdrop_camera, None);
        // Floating panels stand over the scene like a HUD, so they are in the
        // pictures of a take that shows the interface, without any shell chrome.
        let scene_alone = world
            .get_resource::<lunco_ui::RuntimeUiGates>()
            .is_some_and(|gates| gates.audience == lunco_ui::RuntimeUiAudience::Scene);
        if !scene_alone {
            render_floating_panels(ctx, layout, world, theme, ctx.content_rect());
        }
        return;
    }

    // ── Edge resize (custom-decorations only) ───────────────────────
    // Bevy's `decorations: false` strips the WM resize handles too, so
    // we re-implement them: when the pointer hovers an N-pixel border,
    // swap the cursor to the right resize icon and forward press to
    // winit's `start_drag_resize`. Skipped on macOS, where the OS
    // titlebar still owns the window frame.
    #[cfg(not(target_os = "macos"))]
    {
        const RESIZE_BORDER: f32 = 6.0;
        let screen = ctx.content_rect();
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        if let Some(p) = pointer {
            let dx = if p.x < screen.left() + RESIZE_BORDER {
                -1
            } else if p.x > screen.right() - RESIZE_BORDER {
                1
            } else {
                0
            };
            let dy = if p.y < screen.top() + RESIZE_BORDER {
                -1
            } else if p.y > screen.bottom() - RESIZE_BORDER {
                1
            } else {
                0
            };
            use bevy::math::CompassOctant;
            let dir = match (dx, dy) {
                (-1, -1) => Some(CompassOctant::NorthWest),
                (0, -1) => Some(CompassOctant::North),
                (1, -1) => Some(CompassOctant::NorthEast),
                (1, 0) => Some(CompassOctant::East),
                (1, 1) => Some(CompassOctant::SouthEast),
                (0, 1) => Some(CompassOctant::South),
                (-1, 1) => Some(CompassOctant::SouthWest),
                (-1, 0) => Some(CompassOctant::West),
                _ => None,
            };
            if let Some(dir) = dir {
                ctx.set_cursor_icon(match dir {
                    CompassOctant::North => egui::CursorIcon::ResizeNorth,
                    CompassOctant::South => egui::CursorIcon::ResizeSouth,
                    CompassOctant::East => egui::CursorIcon::ResizeEast,
                    CompassOctant::West => egui::CursorIcon::ResizeWest,
                    CompassOctant::NorthEast => egui::CursorIcon::ResizeNorthEast,
                    CompassOctant::NorthWest => egui::CursorIcon::ResizeNorthWest,
                    CompassOctant::SouthEast => egui::CursorIcon::ResizeSouthEast,
                    CompassOctant::SouthWest => egui::CursorIcon::ResizeSouthWest,
                });
                if ctx.input(|i| i.pointer.primary_pressed()) {
                    if let Ok(mut w) = world
                        .query_filtered::<&mut bevy::window::Window, bevy::prelude::With<bevy::window::PrimaryWindow>>()
                        .single_mut(world)
                    {
                        w.start_drag_resize(dir);
                    }
                }
            }
        }
    }

    // Clear the shared target before either UI pass when the scene has no
    // drawable backdrop. Retained surfaces and workbench chrome can then
    // paint over the same themed background.
    let viewport_empty = world
        .get_resource::<ViewportPlaceholder>()
        .is_some_and(|p| p.message.is_some());
    let no_active_scene_camera = !scene_camera_is_exposed(world);
    let needs_full_backdrop = needs_full_backdrop(layout, viewport_empty, no_active_scene_camera);
    viewport::set_workbench_backdrop(
        world,
        backdrop_camera,
        needs_full_backdrop.then_some(theme.colors.mantle),
    );

    // ── Menu bar ────────────────────────────────────────────────────
    // Doubles as the OS title bar (window chrome is disabled in the
    // binary's `Window` setup — see `lunica.rs`). Bare
    // areas of the row drag the window; double-click toggles maximize;
    // window control buttons (─ ▢ ✕) sit on the far right on
    // Linux/Windows. macOS keeps native traffic lights — we just inset
    // the menu past them.
    // Panels render inside a `Ui`. Menus own the foreground tier so loading
    // notices, HUDs and dock windows cannot cover their labels or capture their
    // input. The body consumes the remaining rectangle after the menu panel
    // reserves its measured height.
    let mut menu_ui = egui::Ui::new(
        ctx.clone(),
        "lunco_workbench_menus".into(),
        egui::UiBuilder::new()
            .layer_id(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("lunco_workbench_menus"),
            ))
            .max_rect(ctx.viewport_rect()),
    );

    let titlebar_height = theme.spacing.titlebar_height;
    let titlebar_control_size = egui::vec2(
        theme.spacing.titlebar_control_size.x,
        theme.spacing.titlebar_control_size.y,
    );

    egui::Panel::top("lunco_workbench_menu_bar")
        // Match the dock tab-bar height so the merged title-bar
        // doesn't read as a thin sliver above thicker rows below.
        .exact_size(titlebar_height)
        .show(&mut menu_ui, |ui| {
        // egui::MenuBar normally creates an 18px compact row of its own.
        // Make that row use the whole title-bar height before constructing
        // any menu or control, so every response is centred against the same
        // rectangle instead of each widget being centred against a different
        // implicit row height.
        ui.spacing_mut().interact_size.y = titlebar_height;
        ui.spacing_mut().item_spacing = egui::vec2(
            theme.spacing.item_spacing,
            theme.spacing.item_spacing,
        );

        // Drag region must be registered BEFORE the menu buttons so
        // egui's last-wins hit-testing lets buttons capture clicks
        // over their own area while bare gaps drag the OS window.
        let drag_resp = ui.interact(
            ui.max_rect(),
            ui.id().with("titlebar_drag"),
            egui::Sense::click_and_drag(),
        );
        if drag_resp.drag_started() {
            // start_drag_move() must be called on the live Window
            // component synchronously with the press event — routing
            // through a command would defer it past the press and
            // winit would refuse the drag. Direct mutation is the
            // right call here.
            if let Ok(mut w) = world
                .query_filtered::<&mut bevy::window::Window, bevy::prelude::With<bevy::window::PrimaryWindow>>()
                .single_mut(world)
            {
                w.start_drag_move();
            }
        }
        if drag_resp.double_clicked() {
            trigger_or_defer(world, lunco_workbench_window::MaximizeWindow { maximized: None });
        }

        // Window title — read straight off the primary Bevy window so the
        // binary stays the source of truth for what the bar advertises (e.g.
        // listening port). It is painted after the left and right groups have
        // been laid out, inside the actual gap between them, so it cannot
        // overlap controls on a compact window.
        let title = world
            .query_filtered::<&bevy::window::Window, bevy::prelude::With<bevy::window::PrimaryWindow>>()
            .single(world)
            .ok()
            .map(|w| w.title.clone())
            .unwrap_or_default();

        // `ui.horizontal` defaults to top-aligned cross-axis; with the
        // menu bar bumped to 30px the buttons would stick to the top
        // edge. Explicit `Align::Center` keeps them vertically centred
        // in the bar.
        // MenuBar creates its own compact horizontal child. Put that child
        // inside the full-height title-bar layout so the row is centred in
        // the 30px bar rather than starting at its top edge.
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            egui::MenuBar::new()
                .config(
                    egui::menu::MenuConfig::new()
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
                )
                .ui(ui, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            // Collected screen-rects of the menu buttons + transport
            // controls. Published to `HelpAnchors` after this layout
            // closure finishes so we don't double-borrow `world`
            // while the menu_button closures already hold it.
            anchor_rects.push((Cow::Borrowed("menu.bar"), ui.max_rect()));

            // macOS: leave room for the native traffic lights that
            // float over our content because of `fullsize_content_view`.
            #[cfg(target_os = "macos")]
            ui.add_space(78.0);
            let perspective_tabs = perspective_switcher_tabs(layout);
            let direct_menu_width =
                measured_menu_row_width(ui, direct_menu_labels.iter().map(String::as_str));
            let menu_mode = top_menu_mode(
                ui.available_width(),
                direct_menu_width,
                measured_titlebar_right_width(ui, &perspective_tabs, titlebar_control_size),
            );
            let r_file = ui.menu_button("File", |ui| {
                // Active doc gates Save / Save As / Close — there's
                // nothing to save when no document is focused.
                let active_doc =
                    world.resource::<WorkspaceResource>().active_document;
                let has_active = active_doc.is_some();

                // -- New ----------------------------------------------
                // Submenu populated from `DocumentKindRegistry`. Each
                // entry fires `NewDocument { kind }`; the matching
                // domain observer creates the doc. Ctrl+N fires the
                // default-resolution path through `EditorIntent`.
                ui.menu_button("New", |ui| {
                    if ui.button("Twin…").clicked() {
                        trigger_or_defer(world, lunco_workspace::open::CreateTwin {
                            path: String::new(),
                            name: String::new(),
                            default_scene: String::new(),
                            starter: String::new(),
                        });
                        ui.close();
                    }
                    let starters = world
                        .get_resource::<lunco_workspace::open::TwinStarters>()
                        .map(|starters| starters.0.clone())
                        .unwrap_or_default();
                    for starter in starters {
                        if ui.button(format!("Twin from starter `{starter}`…")).clicked() {
                            trigger_or_defer(world, lunco_workspace::open::CreateTwin {
                                path: String::new(),
                                name: String::new(),
                                default_scene: String::new(),
                                starter,
                            });
                            ui.close();
                        }
                    }
                    let registry = world
                        .resource::<lunco_twin::DocumentKindRegistry>();
                    let entries: Vec<(String, String, Option<&'static str>)> = registry
                        .creatable()
                        .into_iter()
                        .map(|(id, m)| {
                            (
                                id.as_str().to_string(),
                                m.display_name.clone(),
                                m.default_filename,
                            )
                        })
                        .collect();
                    if entries.is_empty() {
                        ui.label(
                            egui::RichText::new("(no document kinds registered)")
                                .weak()
                                .italics(),
                        );
                    } else {
                        ui.separator();
                        for (index, (kind, display, default_filename)) in
                            entries.into_iter().enumerate()
                        {
                            // Ctrl+N resolves to the first registered
                            // creatable kind, which is the first entry after
                            // deterministic display-name sorting.
                            let label = new_document_menu_label(index, &display, &configured_command_shortcut(world, "editor.new"));
                            let response = ui.button(label);
                            let response = match default_filename {
                                Some(filename) => response.on_hover_text(format!(
                                    "Create {display} with default filename {filename}"
                                )),
                                None => response,
                            };
                            if response.clicked() {
                                trigger_or_defer(world, lunco_doc_bevy::NewDocument { kind });
                                ui.close();
                            }
                        }
                    }
                });
                ui.separator();

                // Open Folder + Recents are native-only for now.
                //
                // TODO(wasm): the browser has no folder picker that
                // hands back a usable path (`webkitdirectory` only
                // exposes loose files, not a writable Twin root), and
                // recents are persisted to the shared LunCoSim config directory —
                // there is no home dir on wasm and recorded paths
                // can't be re-read (no filesystem, picked content is
                // consumed once). Wasm equivalents need a directory
                // picker via the File-System-Access API and recents
                // backed by localStorage / IndexedDB.
                #[cfg(not(target_arch = "wasm32"))]
                {
                    // Open Folder auto-classifies on the resolved path
                    // — `twin.toml` present routes to Twin mode,
                    // absence gives a plain folder workspace. The
                    // strict-mode `OpenTwin` typed command remains
                    // available to recents/HTTP/scripts that want
                    // explicit Twin semantics, but isn't worth a
                    // separate menu entry.
                    if ui.button("Open Folder/Twin…").clicked() {
                        trigger_or_defer(world, lunco_workbench_file_ops::ShowOpenFolderPicker {});
                        ui.close();
                    }

                    // -- Recents ------------------------------------
                    // Twin folders and loose files have separate
                    // lists per VS Code precedent — recently-edited
                    // files within a Twin shouldn't crowd out the
                    // much-shorter list of recently-opened projects.
                    // Persisted to the shared LunCoSim config directory
                    // (cross-platform) by `WorkspacePlugin`.
                    let (recent_twins, recent_files) = {
                        let ws = world.resource::<WorkspaceResource>();
                        (
                            ws.recents.twin_paths.clone(),
                            ws.recents.loose_paths.clone(),
                        )
                    };
                    ui.add_enabled_ui(!recent_twins.is_empty(), |ui| {
                        ui.menu_button("Open Recent Twin", |ui| {
                            for path in &recent_twins {
                                let label = path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or_else(|| path.to_str().unwrap_or("(invalid)"));
                                if ui
                                    .button(label)
                                    .on_hover_text(path.display().to_string())
                                    .clicked()
                                {
                                    trigger_or_defer(world, lunco_workspace::open::OpenTwin {
                                        path: path.display().to_string(),
                                    });
                                    ui.close();
                                }
                            }
                        });
                    })
                    .response
                    .on_disabled_hover_text("No Twin folders opened yet");
                    ui.add_enabled_ui(!recent_files.is_empty(), |ui| {
                        ui.menu_button("Open Recent File", |ui| {
                            for path in &recent_files {
                                let label = path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or_else(|| path.to_str().unwrap_or("(invalid)"));
                                if ui
                                    .button(label)
                                    .on_hover_text(path.display().to_string())
                                    .clicked()
                                {
                                    trigger_or_defer(world, lunco_doc_bevy::OpenFile {
                                        path: path.display().to_string(),
                                    });
                                    ui.close();
                                }
                            }
                        });
                    })
                    .response
                    .on_disabled_hover_text("No files opened yet");
                }
                ui.separator();

                // -- Save ---------------------------------------------
                // Save / Save As route through `EditorIntent` so the
                // menu, Ctrl+S, and HTTP API funnel through the same
                // domain resolver.
                if menu_item(ui, has_active, "Save", &configured_command_shortcut(world, "editor.save"), "No document open")
                    .clicked()
                {
                    trigger_or_defer(world, lunco_doc_bevy::EditorIntent::Save);
                    ui.close();
                }
                if menu_item(
                    ui,
                    has_active,
                    "Save As…",
                    &configured_command_shortcut(world, "editor.save-as"),
                    "No document open",
                )
                .clicked()
                {
                    trigger_or_defer(world, lunco_doc_bevy::EditorIntent::SaveAs);
                    ui.close();
                }
                if ui.button("Save All").clicked() {
                    trigger_or_defer(world, lunco_workbench_file_ops::SaveAll {});
                    ui.close();
                }
                if ui.button("Save as Twin…").clicked() {
                    trigger_or_defer(world, lunco_workbench_file_ops::ShowSaveAsTwinPicker {});
                    ui.close();
                }
                let twin_open = world.resource::<WorkspaceResource>().active_twin.is_some();
                if ui
                    .add_enabled(twin_open, egui::Button::new("Export Twin…"))
                    .on_disabled_hover_text("No Twin open")
                    .clicked()
                {
                    trigger_or_defer(world, lunco_workspace::export::ExportTwin {
                        path: String::new(),
                        replace: false,
                    });
                    ui.close();
                }
                if ui
                    .add_enabled(twin_open, egui::Button::new("Export Scene for USD Tools…"))
                    .on_hover_text("The Twin's default scene with everything it refers to, for usdview and other USD programs")
                    .on_disabled_hover_text("No Twin open")
                    .clicked()
                {
                    trigger_or_defer(world, lunco_workspace::export::ExportScene {
                        scene: String::new(),
                        path: String::new(),
                        replace: false,
                    });
                    ui.close();
                }
                ui.separator();

                // Network actions belong to File because they operate on the
                // current session/document connection, while the status bar
                // remains the always-visible connection indicator.
                let r_network = ui.menu_button("Network", |ui| {
                    render_network_menu(ui, world);
                });
                anchor_rects.push((Cow::Borrowed("menu.network"), r_network.response.rect));

                ui.separator();

                #[cfg(target_arch = "wasm32")]
                {
                    // Browser sharing remains available through the web UI;
                    // the desktop shell does not expose this action.
                    if menu_item(ui, has_active, "Copy Share Link", "", "No document open")
                        .on_hover_text(
                            "Copy a URL that encodes this model's source — \
                             anyone who opens it gets the model (nothing is uploaded)",
                        )
                        .clicked()
                    {
                        trigger_or_defer(world, lunco_workbench_file_ops::CopyShareLink {});
                        ui.close();
                    }
                    ui.separator();
                }

                if !menus.file_menu.is_empty() {
                    for cb in &menus.file_menu {
                        run_menu_callback(ui, world, cb.as_ref());
                    }
                    ui.separator();
                }

                // -- Close --------------------------------------------
                if menu_item(ui, has_active, "Close", &configured_command_shortcut(world, "editor.close"), "No document open")
                    .clicked()
                {
                    trigger_or_defer(world, lunco_doc_bevy::EditorIntent::Close);
                    ui.close();
                }
            });
            anchor_rects.push((Cow::Borrowed("menu.file"), r_file.response.rect));
            if matches!(menu_mode, TopMenuMode::Direct) {
                let r_edit = ui.menu_button("Edit", |ui| {
                    render_edit_menu(ui, world, menus);
                });
                anchor_rects.push((Cow::Borrowed("menu.edit"), r_edit.response.rect));
            } else {
                let r_more = ui.menu_button("More", |ui| {
                    ui.menu_button("Edit", |ui| {
                        render_edit_menu(ui, world, menus);
                    });
                    render_custom_menus(ui, world, menus, None);
                    ui.menu_button("Settings", |ui| {
                        render_settings_menu(ui, world, menus);
                    });
                    ui.menu_button("Help", |ui| {
                        render_help_menu(ui, world, menus, layout);
                    });
                    ui.menu_button("Time", |ui| {
                        render_time_menu(ui, world, menus);
                    });
                });
                anchor_rects.push((Cow::Borrowed("menu.more"), r_more.response.rect));
            }
            let r_view = ui.menu_button("View", |ui| {
                ui.menu_button("Perspectives", |ui| {
                    render_perspective_menu(ui, world, layout);
                });
                if ui.button("Reset Layout").clicked() {
                    // Recovery hatch: re-apply the active perspective's preset,
                    // restoring panels (notably the 3D Viewport) a stale
                    // persisted layout dropped.
                    world
                        .resource_mut::<PendingLayoutRequests>()
                        .0
                        .push(LayoutRequest::Reset);
                    ui.close();
                }
                ui.separator();
                if !menus.hud_menu.is_empty() {
                    let huds = ui.menu_button("HUDs", |ui| {
                        for (label, visible) in [("Show all HUDs", true), ("Hide all HUDs", false)] {
                            let button = ui.button(label);
                            anchor_rects.push((Cow::Borrowed(if visible { "menu.huds.show_all" } else { "menu.huds.hide_all" }), button.rect));
                            if button.clicked() {
                                let panels = twin_floating_huds(layout);
                                for (perspective, panel) in panels {
                                    layout.set_floating_hud_preference(perspective, panel, Some(visible));
                                }
                                lunco_workbench_core::trigger_or_defer(
                                    world, lunco_workbench_core::SetAllHudVisibility(visible),
                                );
                            }
                        }
                        ui.separator();
                        for (group, label, key) in [
                            (lunco_workbench_core::HudMenuGroup::BuiltIn, "Built-in HUDs", "menu.huds.builtin"),
                            (lunco_workbench_core::HudMenuGroup::Twin, "Twin HUDs", "menu.huds.twin"),
                        ] {
                            let section = ui.menu_button(label, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt(key)
                                    .max_height((ui.ctx().viewport_rect().height() * 0.65).max(100.0))
                                    .show(ui, |ui| {
                                        for (_, callback) in menus.hud_menu.iter().filter(|(g, _)| *g == group) {
                                            run_menu_callback(ui, world, callback.as_ref());
                                        }
                                        if group == lunco_workbench_core::HudMenuGroup::Twin {
                                            render_twin_floating_hud_menu(ui, layout, world, anchor_rects);
                                        }
                                    });
                            });
                            anchor_rects.push((Cow::Borrowed(key), section.response.rect));
                        }
                    });
                    anchor_rects.push((Cow::Borrowed("menu.huds"), huds.response.rect));
                }
                if !menus.hud_controls_menu.is_empty() {
                    let controls = ui.menu_button("HUD controls", |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("menu.hud_controls")
                            .max_height((ui.ctx().viewport_rect().height() * 0.65).max(100.0))
                            .show(ui, |ui| {
                                for callback in &menus.hud_controls_menu {
                                    run_menu_callback(ui, world, callback.as_ref());
                                }
                            });
                    });
                    anchor_rects.push((Cow::Borrowed("menu.hud_controls"), controls.response.rect));
                }
                crate::navigation::render_menu(ui, world);
                ui.separator();
                let shortcut =
                    crate::render::configured_command_shortcut(world, "camera.move_avatar");
                let has_camera = world
                    .get_resource::<lunco_viewport_core::SceneViewport>()
                    .is_some_and(|viewport| viewport.active_camera.is_some());
                if crate::render::menu_item(
                    ui, has_camera, "Move avatar to this camera", &shortcut, "No camera is active",
                ).clicked() {
                    lunco_workbench_core::trigger_or_defer(
                        world, lunco_camera_core::MoveAvatarToCamera::default(),
                    );
                    ui.close();
                }
                ui.separator();
                // Panels are grouped into workflow submenus using the category
                // each one declares (`Panel::menu_group`). Each row is a
                // checkbox showing whether the panel is currently in the dock;
                // opening a panel routes through the same perspective-aware
                // focus path as the typed `FocusPanel` command.
                // `Hidden` panels never appear (fixtures like the viewport,
                // layout-only entries, instance-tab facets).
                struct ViewPanelEntry {
                    group: PanelMenuGroup,
                    title: String,
                    open: bool,
                    closable: bool,
                    singleton: Option<PanelId>,
                    instance: Option<(PanelId, u64)>,
                    perspective: Option<PerspectiveId>,
                }
                let panels_meta: Vec<ViewPanelEntry> = {
                    let docked: std::collections::HashSet<PanelId> = layout
                        .dock
                        .iter_all_tabs()
                        .filter_map(|(_, id)| match id {
                            TabId::Singleton(pid) => Some(*pid),
                            TabId::Instance { .. } => None,
                        })
                        .collect();
                    let mut sorted: Vec<ViewPanelEntry> =
                        layout
                            .panels
                            .values()
                            .filter(|p| p.menu_group() != PanelMenuGroup::Hidden)
                            .map(|p| {
                                let id = p.id();
                                ViewPanelEntry {
                                    group: p.menu_group(),
                                    title: p.title(),
                                    open: docked.contains(&id),
                                    closable: p.closable(),
                                    singleton: Some(id),
                                    instance: None,
                                    perspective: None,
                                }
                            })
                            .collect();
                    // Instance panels normally have no global menu entry.
                    // Include only the canonical instance explicitly exposed
                    // by the panel, so document tabs remain discoverable by
                    // their owning workflow rather than becoming noise here.
                    for (kind, panel) in &layout.instance_panels {
                        let Some(entry) = panel.menu_entry() else {
                            continue;
                        };
                        let tab = TabId::Instance {
                            kind: *kind,
                            instance: entry.instance,
                        };
                        sorted.push(ViewPanelEntry {
                            group: entry.group,
                            title: entry.title.to_owned(),
                            open: layout.dock.find_tab(&tab).is_some(),
                            closable: panel.closable(),
                            singleton: None,
                            instance: Some((*kind, entry.instance)),
                            perspective: entry.perspective.filter(|id| {
                                layout.perspectives.iter().any(|p| p.id() == *id)
                            }),
                        });
                    }
                    // Group first, then title — but sort titles on their FIRST
                    // ALPHANUMERIC char: sorting on the raw string put every
                    // emoji-prefixed title ("🛠 Tools") in a block after every
                    // plain one, which is why related panels never sat together.
                    let sort_key = |t: &str| -> String {
                        t.chars()
                            .skip_while(|c| !c.is_alphanumeric())
                            .collect::<String>()
                            .to_lowercase()
                    };
                    sorted.sort_by(|a, b| {
                        a.group
                            .cmp(&b.group)
                            .then_with(|| sort_key(&a.title).cmp(&sort_key(&b.title)))
                    });
                    sorted
                };
                let mut panels_by_group: Vec<(PanelMenuGroup, Vec<ViewPanelEntry>)> = Vec::new();
                for entry in panels_meta {
                    if let Some((group, entries)) = panels_by_group.last_mut() {
                        if *group == entry.group {
                            entries.push(entry);
                            continue;
                        }
                    }
                    panels_by_group.push((entry.group, vec![entry]));
                }

                for (group, entries) in panels_by_group {
                    let heading = match group {
                        PanelMenuGroup::Builder => "Build",
                        PanelMenuGroup::Analysis => "Analyze",
                        PanelMenuGroup::Editor => "Editor",
                        PanelMenuGroup::Lunica => "Lunica",
                        PanelMenuGroup::Other => "General",
                        PanelMenuGroup::Hidden => unreachable!("filtered above"),
                    };
                    ui.menu_button(heading, |ui| {
                        for entry in entries {
                            let ViewPanelEntry {
                                title,
                                open: is_open,
                                closable,
                                singleton,
                                instance,
                                perspective,
                                ..
                            } = entry;
                            let mut checked = is_open;
                            let response = ui.add_enabled(
                                closable || !is_open,
                                egui::Checkbox::new(&mut checked, title),
                            )
                            .on_disabled_hover_text("This panel is part of the layout and cannot be closed");
                            if response.clicked() {
                                if checked && !is_open {
                                    if let Some((kind, instance)) = instance {
                                        if let Some(perspective) = perspective {
                                            world
                                                .resource_mut::<PendingLayoutRequests>()
                                                .0
                                                .push(LayoutRequest::ActivatePerspective(
                                                    perspective.as_str().to_owned(),
                                                ));
                                        }
                                        world
                                            .resource_mut::<PendingTabRequests>()
                                            .0
                                            .push(TabRequest::Open(OpenTab { kind: kind.as_str().to_owned(), instance }, None));
                                        ui.close();
                                        continue;
                                    }
                                    let Some(id) = singleton else {
                                        ui.close();
                                        continue;
                                    };
                                    world
                                        .resource_mut::<PendingLayoutRequests>()
                                        .0
                                        .push(LayoutRequest::FocusPanel(id));
                                } else if !checked && is_open {
                                    if let Some((kind, instance)) = instance {
                                        world
                                            .resource_mut::<PendingTabRequests>()
                                            .0
                                            .push(TabRequest::Close(CloseTab { kind: kind.as_str().to_owned(), instance }, None));
                                        ui.close();
                                        continue;
                                    }
                                    let Some(id) = singleton else {
                                        ui.close();
                                        continue;
                                    };
                                    // Untrack from slot lists.
                                    world
                                        .resource_mut::<PendingLayoutRequests>()
                                        .0
                                        .push(LayoutRequest::RemoveSingleton(id));
                                }
                                ui.close();
                            }
                        }
                    });
                }
            });
            anchor_rects.push((Cow::Borrowed("menu.view"), r_view.response.rect));

            if matches!(menu_mode, TopMenuMode::Direct) {
            // Custom top-level menus are rendered through the same helper in
            // direct and compact layouts, so registered commands keep one
            // owner and one callback path.
            render_custom_menus(ui, world, menus, Some(anchor_rects));

            let r_settings = ui.menu_button("Settings", |ui| {
                render_settings_menu(ui, world, menus);
            });
            anchor_rects.push((Cow::Borrowed("menu.settings"), r_settings.response.rect));
            let r_help = ui.menu_button("Help", |ui| {
                render_help_menu(ui, world, menus, layout);
            });
            anchor_rects.push((Cow::Borrowed("menu.help"), r_help.response.rect));

            // Time — causal simulation-rate controls and any registered
            // application-level time actions. Pause/resume stays on the toolbar.
            let r_time = ui.menu_button("Time", |ui| {
                render_time_menu(ui, world, menus);
            });
            anchor_rects.push((Cow::Borrowed("menu.time"), r_time.response.rect));
            }

            // Pause/Resume simulation via the single transport authority
            // (`TimeTransport.mode`, doc 19). The spine maps `Paused` onto
            // `relative_speed = 0`, freezing tick + avian (`Time<Physics>` derives
            // from Virtual) + epoch together — and now stays in sync with the
            // avatar pause hotkey and the celestial panels, which
            // write the same resource.
            {
                let paused = world
                    .get_resource::<lunco_time::TimeTransport>()
                    .is_some_and(|t| matches!(t.mode, lunco_time::TransportMode::Paused));
                let (icon, hover) = if paused {
                    (UiIcon::Play, "Resume simulation")
                } else {
                    (UiIcon::Pause, "Pause simulation")
                };
                let btn_resp = icon_button_sized(ui, icon, hover, titlebar_control_size);
                anchor_rects.push((Cow::Borrowed("toolbar.run"), btn_resp.rect));
                if btn_resp.clicked() {
                    trigger_or_defer(world, lunco_time::SetTimeTransport {
                        playing: Some(paused),
                        ..default()
                    });
                }

                // PAUSE/RESUME AND NOTHING ELSE. The rate selector used to sit here
                // too; it moved to the Time menu above. The toolbar is the place for
                // the one verb you reach for mid-drive, not for the whole clock.
            }

            // Perspective tabs live in the menu bar (right-aligned).
            // No separate transport bar — saves a row of vertical space.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Window controls — far right on Linux/Windows where
                // the OS chrome is gone. macOS keeps the native traffic
                // lights, so we don't draw our own. On wasm the browser
                // tab owns the chrome, so min/max/close don't apply.
                #[cfg(all(not(target_os = "macos"), not(target_arch = "wasm32")))]
                {
                    let is_max = world
                        .get_resource::<lunco_workbench_window::WindowMaximized>()
                        .map(|s| s.0)
                        .unwrap_or(false);
                    let close_response =
                        icon_button_sized(ui, UiIcon::Close, "Close", titlebar_control_size);
                    anchor_rects.push((Cow::Borrowed("window.close"), close_response.rect));
                    if close_response.clicked() {
                        trigger_or_defer(world, lunco_workbench_window::CloseWindow {});
                    }
                    let max_icon = if is_max {
                        UiIcon::Restore
                    } else {
                        UiIcon::Maximize
                    };
                    let max_hover = if is_max { "Restore" } else { "Maximize" };
                    let maximize_response =
                        icon_button_sized(ui, max_icon, max_hover, titlebar_control_size);
                    anchor_rects.push((Cow::Borrowed("window.maximize"), maximize_response.rect));
                    if maximize_response.clicked() {
                        trigger_or_defer(world, lunco_workbench_window::MaximizeWindow { maximized: None });
                    }
                    let minimize_response = icon_button_sized(
                        ui,
                        UiIcon::Minimize,
                        "Minimize",
                        titlebar_control_size,
                    );
                    anchor_rects.push((Cow::Borrowed("window.minimize"), minimize_response.rect));
                    if minimize_response.clicked() {
                        trigger_or_defer(world, lunco_workbench_window::MinimizeWindow {});
                    }
                    ui.separator();
                }
                if matches!(menu_mode, TopMenuMode::Overflow) && !layout.perspectives.is_empty() {
                    let title = layout.perspectives.iter()
                        .find(|p| Some(p.id()) == layout.active_perspective)
                        .map(|p| p.title()).unwrap_or_else(|| "Perspectives".to_owned());
                    let picker = ui.menu_button(title, |ui| {
                        render_perspective_menu(ui, world, layout);
                    });
                    for (id, _, _) in &perspective_tabs {
                        anchor_rects.push((Cow::Owned(perspective_help_anchor(id.clone())), picker.response.rect));
                    }
                } else if perspective_tabs.len() > 1 {
                    for (id, title, is_active) in &perspective_tabs {
                        let mut label = egui::RichText::new(title.as_str()).color(if *is_active {
                            theme.colors.text
                        } else {
                            theme.colors.subtext1
                        });
                        if *is_active {
                            label = label.strong();
                        }
                        let mut button = egui::Button::new(label)
                            .corner_radius(theme.rounding.button)
                            .selected(*is_active)
                            .stroke(egui::Stroke::NONE);
                        if *is_active {
                            button = button.fill(theme.tokens.surface_raised);
                        }
                        let response = ui.add(button);
                        anchor_rects.push((
                            Cow::Owned(perspective_help_anchor(id.clone())),
                            response.rect,
                        ));
                        if response.clicked() && !*is_active {
                            world
                                .resource_mut::<PendingLayoutRequests>()
                                .0
                                .push(LayoutRequest::ActivatePerspective(id.as_str().to_owned()));
                        }
                    }
                }
            });

            if !title.is_empty() {
                let right_group_start = anchor_rects
                    .iter()
                    .filter(|(key, _)| {
                        key.starts_with("menu.perspective.") || key.starts_with("window.")
                    })
                    .map(|(_, rect)| rect.left())
                    .min_by(f32::total_cmp)
                    .unwrap_or_else(|| ui.min_rect().right());
                let left_group_end = anchor_rects
                    .iter()
                    .filter(|(key, _)| {
                        key != "menu.bar"
                            && key != "menu.network"
                            && !key.starts_with("window.")
                            && !key.starts_with("menu.perspective.")
                    })
                    .map(|(_, rect)| rect.right())
                    .max_by(f32::total_cmp)
                    .unwrap_or_else(|| ui.min_rect().left());
                let title_gap = egui::Rect::from_min_max(
                    egui::pos2(left_group_end, ui.min_rect().top()),
                    egui::pos2(right_group_start, ui.min_rect().bottom()),
                );
                let shown = truncate_title_to_width(
                    ui,
                    &title,
                    (title_gap.width() - ui.spacing().item_spacing.x * 2.0).max(0.0),
                );
                if !shown.is_empty() {
                    ui.painter().text(
                        title_gap.center(),
                        egui::Align2::CENTER_CENTER,
                        shown,
                        lunco_theme::TypographyRole::Label.font_id(ui.style().as_ref()),
                        theme.tokens.text_subdued,
                    );
                }
            }

            // Flush collected button rects into `HelpAnchors` now
            // that the menu_button closures have returned and no
            // longer borrow `world`.
            if let Some(mut a) = world.get_resource_mut::<HelpAnchors>() {
                for (key, rect) in anchor_rects.drain(..) {
                    match key {
                        Cow::Borrowed(key) => a.set_static(key, rect),
                        Cow::Owned(key) => a.set(key, rect),
                    }
                }
            }
                });
        });
    });
    });

    let mut viewport_ui = egui::Ui::new(
        ctx.clone(),
        "lunco_workbench_viewport".into(),
        egui::UiBuilder::new()
            .layer_id(egui::LayerId::background())
            .max_rect(menu_ui.available_rect_before_wrap()),
    );

    // ── Status bar ──────────────────────────────────────────────────
    // Drives off the cross-cutting `StatusBus` resource. Latest event
    // shows in the strip; active progress opens the compact status popup,
    // which expands in place to the recent history view.
    let status_surface_fill = panel_surface_fill(
        theme,
        world
            .resource::<WorkbenchAppearanceSettings>()
            .translucent_tab_content,
    );
    // A product Twin may reclaim the strip with `"ui.status_bar" = false`.
    let show_status_bar = crate::authored_perspectives::twin_flag(
        world.get_resource::<lunco_workspace::WorkspaceResource>(),
        "ui.status_bar",
    ) != Some(false)
        || world
            .resource::<lunco_workbench_core::DefaultInterface>()
            .covers(
                world
                    .get_resource::<lunco_workspace::WorkspaceResource>()
                    .and_then(|workspace| workspace.active_twin)
                    .map(|twin| twin.raw()),
            );
    if show_status_bar {
        egui::Panel::bottom("lunco_workbench_status_bar")
            .frame(egui::Frame::NONE.fill(status_surface_fill))
            .show_separator_line(false)
            .show(&mut viewport_ui, |ui| {
                render_status_bar_inner(ui, world, theme);
            });
    }

    // Every populated slot uses the same dock and active-tab contract.
    // Parked document tabs do not make a scene-only perspective populated.
    let has_dock_tabs =
        !viewport::layout_is_empty(layout) && layout.dock.iter_all_tabs().next().is_some();
    let presentation_bounds = viewport_ui.available_rect_before_wrap();
    // The scene-only perspective also hosts viewport overlays between the menu and status bars.
    if presentation_bounds.is_finite()
        && presentation_bounds.is_positive()
        && let Some(mut anchors) = world.get_resource_mut::<HelpAnchors>()
    {
        anchors.set_static("panel.center", presentation_bounds);
    }
    let translucent_tab_content = world
        .resource::<WorkbenchAppearanceSettings>()
        .translucent_tab_content;
    let panel_surface = panel_content_surface_style(theme, translucent_tab_content);

    let task_guidance = layout
        .active_perspective
        .as_ref()
        .and_then(|active| layout.perspectives.iter().find(|task| task.id() == *active))
        .map(|task| (task.title(), task.description().to_owned()));
    if has_dock_tabs {
        let WorkbenchLayout {
            panels,
            instance_panels,
            dock,
            side_browser,
            right_inspector,
            bottom,
            ..
        } = &mut *layout;
        let mut viewer = PanelTabViewer {
            panels,
            instance_panels,
            world,
            surface: panel_surface,
        };
        let mut style = Style::from_egui(viewport_ui.style().as_ref());
        // Drop the outer dock border — it shows up as a thin line along
        // the inside edge of the side panels and looks like dead pixels
        // when the dock is otherwise transparent.
        style.main_surface_border_stroke = egui::Stroke::NONE;
        // Drop the resize separator's idle colour — that's the 1px line
        // between docked panels. Hover/drag colours stay so the user
        // can still find and grab the divider.
        style.separator.color_idle = egui::Color32::TRANSPARENT;
        // Drop the per-tab body border (the rectangle around every
        // panel content area). This is the "border when unfolded".
        style.tab.tab_body.stroke = egui::Stroke::NONE;
        // The tab strip is distinct chrome, so it uses the theme's crust while
        // ordinary tab bodies use mantle. The dedicated ViewportPanel remains
        // transparent because it hosts the full-window scene camera.
        style.tab_bar.bg_fill = theme.colors.crust;
        // Drop the hairline under the active tab name too — same
        // visual-noise reason as the tab body stroke.
        style.tab_bar.hline_color = egui::Color32::TRANSPARENT;
        // egui_dock's `Style::from_egui` defaults pull tab colours
        // from `visuals.widgets`, but the result still doesn't track
        // our Light/Dark palette cleanly: inactive tabs come out
        // washed out and active tabs lose contrast against the bar.
        // Bind every interaction state to the theme so tabs read
        // consistently in both modes.
        // The selected tab is a raised, high-contrast surface; inactive tabs stay
        // quiet until hovered. egui_dock uses `focused` for the active tab in
        // the focused leaf, so the active treatment must be applied to both
        // states or the selection disappears as soon as the pane is focused.
        let palette = &theme.colors;
        style.tab.tab_body.bg_fill = panel_surface_fill(theme, translucent_tab_content);
        let active_fill = theme.tokens.surface_raised;
        // The selected tab is already distinguished by its raised fill and
        // text. Keep the tab name area quiet: outlines make the tab strip look
        // like a row of nested controls, especially when the accent colour is
        // active elsewhere in the workbench.
        let active_corner_radius = theme.rounding.button;
        for tab in [
            &mut style.tab.active,
            &mut style.tab.focused,
            &mut style.tab.active_with_kb_focus,
            &mut style.tab.focused_with_kb_focus,
        ] {
            tab.bg_fill = active_fill;
            tab.text_color = palette.text;
            tab.outline_color = egui::Color32::TRANSPARENT;
            tab.corner_radius = active_corner_radius.into();
        }
        style.tab.inactive.bg_fill = egui::Color32::TRANSPARENT;
        style.tab.inactive.text_color = palette.subtext1;
        style.tab.inactive.outline_color = egui::Color32::TRANSPARENT;
        style.tab.inactive.corner_radius = active_corner_radius.into();
        style.tab.hovered.bg_fill = palette.surface1;
        style.tab.hovered.text_color = palette.text;
        style.tab.hovered.outline_color = egui::Color32::TRANSPARENT;
        style.tab.hovered.corner_radius = active_corner_radius.into();
        style.tab.inactive_with_kb_focus.bg_fill = palette.surface1;
        style.tab.inactive_with_kb_focus.text_color = palette.text;
        style.tab.inactive_with_kb_focus.outline_color = egui::Color32::TRANSPARENT;
        style.tab.inactive_with_kb_focus.corner_radius = active_corner_radius.into();
        // TODO(egui_dock 0.18 bug — remove when fixed/updated upstream):
        // egui_dock writes a NaN split fraction into the tree from inside its
        // own `show()` every frame a pane is squeezed to zero width — see
        // `sanitize_dock_fractions` for the exact `0.0/0.0` site. So we must
        // re-assert the invariant every frame, right before layout, or egui
        // asserts ("rect is nan"). Drop this call once egui_dock guards its
        // `delta / range`; the load-time sanitize stays regardless.
        sanitize_dock_fractions(dock);

        // Guard against degenerate viewport rects. On Windows + Intel
        // Vulkan the swapchain can present a zero/non-finite size for
        // the first frames after the window is mapped; egui_dock 0.18
        // then computes `min + dim_size * fraction` with
        // `Rect::NOTHING`, yielding NaN, and egui asserts in
        // `advance_cursor_after_rect`. Skip the dock for that frame.
        let screen = ctx.content_rect();
        if screen.width().is_finite()
            && screen.height().is_finite()
            && screen.width() > 1.0
            && screen.height() > 1.0
        {
            // The dock's true extent for the scene-pick gate: the rect we are
            // ABOUT to hand it — i.e. what's left of the root Ui after the menu /
            // status bar consumed its edge. Anything outside it is
            // bare full-window 3D that must read as scene, not chrome.
            //
            // Must be measured BEFORE `show_inside`. The old code took
            // `viewport_ui.min_rect()` AFTER it, but `viewport_ui` is the ROOT
            // background Ui spanning the whole window — the menu bar and status bar
            // are drawn into it too — so `min_rect()` came back as ≈ the entire
            // window. `in_dock` was then true everywhere and the chrome blanket
            // swallowed every click on bare 3D outside a dock leaf.
            let dock_rect = viewport_ui.available_rect_before_wrap();
            DockArea::new(dock)
                .style(style)
                .tab_context_menus(false)
                .show_inside(&mut viewport_ui, &mut viewer);
            // Guidance occupies only a tab-less leaf, so it never paints over a
            // panel wherever that panel is docked, and is clipped to the leaf.
            if let Some((title, description)) = &task_guidance
                && let Some(rect) =
                    vacant_leaf_rect(dock).map(|leaf| leaf.shrink(theme.spacing.window_padding))
                && rect.is_positive()
            {
                egui::Area::new(egui::Id::new("empty_work_area"))
                    .fixed_pos(rect.left_top())
                    .constrain_to(rect)
                    .interactable(false)
                    .show(ctx, |ui| {
                        ui.set_clip_rect(rect);
                        ui.set_width(rect.width().min(560.0));
                        ui.heading(title);
                        ui.label(description);
                    });
            }
            // The scene viewport LEAF's rect, straight from egui_dock's post-layout
            // tree. `LeafNode::rect` persists even when the leaf is COLLAPSED or the
            // viewport sits behind another tab — cases where `ViewportPanel::render`
            // doesn't run and so can't record the scene pick leaf itself. Feeding
            // this to the gate keeps the full-window 3D clickable through
            // collapse / fold / background (else a collapsed centre goes dead to
            // clicks). `panels`/`dock` are usable again here — `viewer`'s reborrows
            // ended at `show_inside`.
            let scene_vp_tab = panels
                .iter()
                .find(|(_, p)| p.scene_target() == Some(PanelRenderTarget::MainViewport))
                .map(|(id, _)| TabId::Singleton(*id));
            let scene_vp_rect = scene_vp_tab.and_then(|vp_tab| {
                dock.main_surface().iter().find_map(|node| match node {
                    egui_dock::Node::Leaf(leaf) if leaf.tabs.contains(&vp_tab) => Some(leaf.rect),
                    _ => None,
                })
            });

            // Publish generic slot anchors from the laid-out dock tree so
            // guided flows share the exact regions painted by every perspective.
            if let Some(mut a) = world.get_resource_mut::<HelpAnchors>() {
                let (side_rect, right_rect, bottom_rect) =
                    dock_group_rects(dock, side_browser, right_inspector, bottom);
                if let Some(rect) = side_rect {
                    a.set_static("panel.side_browser", rect);
                }
                if let Some(rect) = right_rect {
                    a.set_static("panel.right_inspector", rect);
                }
                if let Some(rect) = bottom_rect {
                    a.set_static("panel.bottom", rect);
                }
            }
            if let Some(mut g) = world.get_resource_mut::<ScenePickGate>() {
                g.set_dock_rect(dock_rect);
                g.set_scene_viewport_rect(scene_vp_rect);
            }
        }
    }

    render_floating_panels(ctx, layout, world, theme, presentation_bounds);

    // ── Empty-viewport placeholder ──────────────────────────────────
    // Drawn last so it sits on top of the (empty) 3D framebuffer. Only
    // when a domain crate set a message (e.g. USD command domain: "no scene
    // loaded") AND the viewport is actually on screen — View (empty
    // layout, full-window 3D) or Build (ViewportPanel in the centre).
    // Never in Design mode, where Camera3d is inactive and the centre
    // is chrome. Centered on the window, which is the viewport region
    // in View mode and close enough in Build.
    let scene_loading = world
        .get_resource::<lunco_viewport_core::SceneViewport>()
        .is_some_and(|viewport| viewport.is_loading());
    let placeholder = world
        .get_resource::<ViewportPlaceholder>()
        .filter(|_| !scene_loading)
        .and_then(|p| {
            p.message
                .as_ref()
                .map(|message| (message.clone(), p.guidance.clone(), p.actions.clone()))
        });
    if let Some((message, guidance, actions)) = placeholder {
        let viewport_visible = viewport::layout_is_empty(layout)
            || world
                .get_resource::<PanelRects>()
                .is_some_and(|rects| rects.get(VIEWPORT_PANEL_ID).is_some());
        if viewport_visible {
            let mut activate = None;
            let card_width = (ctx.viewport_rect().width() - theme.spacing.window_padding * 4.0)
                .clamp(0.0, 560.0);
            egui::Area::new(egui::Id::new("lunco_viewport_empty_placeholder"))
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .interactable(!actions.is_empty())
                .show(ctx, |ui| {
                    if actions.is_empty() && guidance.is_none() {
                        ui.label(
                            egui::RichText::new(message)
                                .color(theme.tokens.text_subdued)
                                .italics(),
                        );
                    } else {
                        egui::Frame::new()
                            .fill(theme.tokens.overlay_backdrop)
                            .stroke(egui::Stroke::new(1.0, theme.tokens.overlay_border))
                            .corner_radius(theme.rounding.window)
                            .inner_margin(egui::Margin::same(
                                theme.spacing.window_padding.round() as i8
                            ))
                            .show(ui, |ui| {
                                ui.set_width(card_width);
                                ui.heading(
                                    egui::RichText::new(message).text_style(
                                        lunco_theme::TypographyRole::Title.text_style(),
                                    ),
                                );
                                if let Some(guidance) = guidance {
                                    ui.label(egui::RichText::new(guidance).text_style(
                                        lunco_theme::TypographyRole::Body.text_style(),
                                    ));
                                }
                                ui.add_space(theme.spacing.item_spacing * 2.0);
                                let mut draw_actions = |ui: &mut egui::Ui| {
                                    let action_height = ui
                                        .spacing()
                                        .interact_size
                                        .y
                                        .max(theme.spacing.titlebar_control_size.y);
                                    for (index, action) in actions.iter().enumerate() {
                                        let available = (action.is_available)();
                                        let button = egui::Button::new(action.label.as_str())
                                            .corner_radius(theme.rounding.button);
                                        let button = if action.primary {
                                            button
                                                .fill(theme.tokens.surface_raised)
                                                .stroke(egui::Stroke::new(1.5, theme.tokens.accent))
                                        } else {
                                            button
                                        };
                                        let response = ui
                                            .add_enabled_ui(action.enabled && available, |ui| {
                                                ui.add_sized(
                                                    [ui.available_width(), action_height],
                                                    button,
                                                )
                                            })
                                            .inner;
                                        let response = if available {
                                            response
                                        } else {
                                            response.on_hover_text(
                                                "The Rhai action is currently unavailable.",
                                            )
                                        };
                                        if response.clicked() {
                                            activate = Some(action.activate.clone());
                                        }
                                        if !action.description.is_empty() {
                                            ui.label(
                                                egui::RichText::new(&action.description)
                                                    .color(theme.tokens.text_subdued),
                                            );
                                        }
                                        if index + 1 < actions.len() {
                                            ui.add_space(theme.spacing.item_spacing);
                                        }
                                    }
                                };
                                if actions.len() <= 3 && ctx.viewport_rect().height() >= 360.0 {
                                    draw_actions(ui);
                                } else {
                                    let action_list_height = ctx.viewport_rect().height() * 0.60;
                                    egui::ScrollArea::vertical()
                                        .max_height(action_list_height)
                                        .min_scrolled_height(action_list_height)
                                        .auto_shrink([true, true])
                                        .show(ui, |ui| draw_actions(ui));
                                }
                            });
                    }
                });
            if let Some(activate) = activate {
                let mut panel_ctx = PanelCtx::new(world);
                activate(&mut panel_ctx);
                panel_ctx.take_intents().apply(world);
            }
        }
    }
}

/// The current Twin's floating HUD panels come from its registered perspective plans.
fn twin_floating_huds(
    layout: &WorkbenchLayout,
) -> Vec<(
    lunco_workbench_core::PerspectiveId,
    lunco_workbench_core::PerspectiveFloatingPanel,
)> {
    layout
        .perspectives
        .iter()
        .filter(|p| p.id().as_str().starts_with("twin/"))
        .flat_map(|p| {
            p.layout()
                .floating_panels
                .into_iter()
                .map(|panel| (p.id(), panel))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn render_twin_floating_hud_menu(
    ui: &mut egui::Ui,
    layout: &mut WorkbenchLayout,
    world: &World,
    anchors: &mut Vec<(Cow<'static, str>, egui::Rect)>,
) {
    let rows = twin_floating_huds(layout);
    if !rows.is_empty() {
        ui.separator();
        ui.label("Floating panels");
    }
    for (perspective, panel) in rows {
        let available = layout.active_perspective.as_ref() == Some(&perspective);
        let preference = layout.floating_hud_preference(&perspective, panel.tab);
        let enabled = preference.unwrap_or(true);
        let title = match panel.tab {
            TabId::Singleton(id) => layout.panels.get(&id).map(|panel| panel.title()),
            TabId::Instance { kind, instance } => layout
                .instance_panels
                .get(&kind)
                .map(|panel| panel.title(world, instance)),
        }
        .unwrap_or_else(|| panel.tab.debug_id());
        let row = ui.push_id((perspective.as_str(), panel.tab), |ui| {
            lunco_workbench_core::HudVisibility { enabled, available }
                .menu_row(ui, title, preference)
        });
        for (mode, rect) in [
            ("auto", row.inner.automatic),
            ("show", row.inner.show),
            ("hide", row.inner.hide),
        ] {
            let rect = rect.intersect(ui.clip_rect());
            if rect.is_positive() {
                anchors.push((
                    Cow::Owned(format!(
                        "hud.floating.{}.{}.{mode}",
                        perspective.as_str(),
                        panel.tab.debug_id()
                    )),
                    rect,
                ));
            }
        }
        if let Some(choice) = row.inner.choice {
            layout.set_floating_hud_preference(perspective, panel, choice);
        }
    }
}

fn floating_rect(
    bounds: egui::Rect,
    panel: &lunco_workbench_core::PerspectiveFloatingPanel,
) -> egui::Rect {
    use lunco_workbench_core::PanelCorner;
    let inset = (panel.inset as f32).min(bounds.width().min(bounds.height()).max(0.0) * 0.1);
    let bounds = bounds.shrink(inset);
    let size = egui::vec2(panel.width as f32, panel.height as f32).min(bounds.size());
    let x = match panel.corner {
        PanelCorner::TopLeft | PanelCorner::BottomLeft => bounds.left(),
        PanelCorner::TopRight | PanelCorner::BottomRight => bounds.right() - size.x,
    };
    let y = match panel.corner {
        PanelCorner::TopLeft | PanelCorner::TopRight => bounds.top(),
        PanelCorner::BottomLeft | PanelCorner::BottomRight => bounds.bottom() - size.y,
    };
    egui::Rect::from_min_size(egui::pos2(x, y), size)
}

fn render_floating_panels(
    ctx: &egui::Context,
    layout: &mut WorkbenchLayout,
    world: &mut World,
    theme: &lunco_theme::Theme,
    bounds: egui::Rect,
) {
    if !bounds.is_finite() || bounds.width() < 32.0 || bounds.height() < 32.0 {
        return;
    }
    // A panel whose body is a retained surface is drawn behind egui: its host
    // paints nothing over it.
    let floating: Vec<_> = layout
        .floating_panels
        .iter()
        .map(|panel| {
            let retained = match panel.tab {
                TabId::Singleton(id) => layout
                    .panels
                    .get(&id)
                    .is_some_and(|panel| panel.shows_retained_body(world)),
                TabId::Instance { kind, instance } => layout
                    .instance_panels
                    .get(&kind)
                    .is_some_and(|panel| panel.shows_retained_body(world, instance)),
            };
            (panel.clone(), retained)
        })
        .collect();
    let surface = panel_content_surface_style(theme, false);
    let mut viewer = PanelTabViewer {
        panels: &mut layout.panels,
        instance_panels: &mut layout.instance_panels,
        world,
        surface,
    };
    for (panel, retained) in floating {
        let mut tab = panel.tab;
        let fill = if retained {
            egui::Color32::TRANSPARENT
        } else {
            theme.tokens.overlay_backdrop
        };
        let rect = floating_rect(bounds, &panel);
        egui::Window::new(tab.debug_id())
            .id(egui::Id::new(("workbench_floating_panel", tab.debug_id())))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .fixed_rect(rect)
            .frame(egui::Frame::NONE.fill(fill).inner_margin(8))
            .show(ctx, |ui| {
                lunco_workbench_core::viewport::SceneHost::mark(ui);
                ui.set_min_size((rect.size() - egui::vec2(16.0, 16.0)).max(egui::Vec2::ZERO));
                viewer.ui(ui, &mut tab);
            });
    }
}

#[cfg(test)]
mod floating_tests {
    use super::*;
    use lunco_workbench_core::{PanelCorner, PerspectiveFloatingPanel};

    #[test]
    fn floating_plot_is_inset_at_bottom_left_and_clamped_on_resize() {
        let panel = PerspectiveFloatingPanel {
            tab: TabId::instance(PanelId("plot"), 7),
            corner: PanelCorner::BottomLeft,
            width: 880,
            height: 400,
            inset: 24,
        };
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 30.0), egui::vec2(1920.0, 1020.0));
        let rect = floating_rect(screen, &panel);
        assert_eq!(rect.left(), 24.0);
        assert_eq!(rect.bottom(), 1026.0);
        assert_eq!(rect.size(), egui::vec2(880.0, 400.0));
        let small = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 200.0));
        assert!(small.contains_rect(floating_rect(small, &panel)));
    }
}
