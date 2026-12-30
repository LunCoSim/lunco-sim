//! Workbench layout composition and dock rendering.

use super::*;

/// Whether the network session could not start, or was lost.
fn session_failed(world: &World) -> bool {
    world
        .get_resource::<lunco_core_session::NetStatus>()
        .and_then(crate::network::state)
        .is_some_and(|(tone, _)| tone == crate::network::NetTone::Failed)
}

/// Whether the offline recorder takes pictures now and the interface is to stay
/// out of them.
pub(super) fn is_clean_capture(world: &World) -> bool {
    // The recorder is driven over the command surface, so it exists only there.
    #[cfg(feature = "api")]
    return world
        .get_resource::<lunco_capture::screenshot::OfflineRecordingState>()
        .is_some_and(|recording| recording.active)
        && !world
            .get_resource::<OfflineRecordingPresentation>()
            .is_some_and(|presentation| presentation.retain_workbench_chrome);
    #[cfg(not(feature = "api"))]
    {
        let _ = world;
        false
    }
}

pub(super) fn render_layout(
    ctx: &egui::Context,
    layout: &mut WorkbenchLayout,
    world: &mut World,
    backdrop_camera: Option<Entity>,
    theme: &lunco_theme::Theme,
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
    if is_clean_capture(world) {
        #[cfg(feature = "api")]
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

    // Until the perspectives are loaded the dock holds every registered panel at
    // its home slot, which is no view of the application.
    if crate::views_composing(
        layout,
        world.get_resource::<lunco_workbench_core::PerspectiveAdmission>(),
    ) {
        viewport::set_workbench_backdrop(world, backdrop_camera, Some(theme.colors.mantle));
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

    // The title bar, `ui/menu_bar.html`, stands above the dock. The simple
    // interface leaves the whole window to the scene.
    let simple = world
        .resource::<crate::simple_interface::SimpleInterface>()
        .shown();
    let mut body = ctx.viewport_rect();
    if !simple {
        body.min.y += theme.spacing.titlebar_height;
    }
    let mut viewport_ui = egui::Ui::new(
        ctx.clone(),
        egui::Id::unique("lunco_workbench_viewport"),
        egui::UiBuilder::new()
            .layer_id(egui::LayerId::background())
            .max_rect(body),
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
    // The simple interface has the strip only while it says that the session
    // is broken.
    let show_status_bar = show_status_bar && (!simple || session_failed(world));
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
                egui::Area::new(egui::Id::unique("empty_work_area"))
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
            egui::Area::new(egui::Id::unique("lunco_viewport_empty_placeholder"))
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
            .id(egui::Id::unique((
                "workbench_floating_panel",
                tab.debug_id(),
            )))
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
