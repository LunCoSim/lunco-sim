//! The top-level [`Canvas`] struct — stateful container that owns
//! the scene, viewport, selection, and the plugin slots (tools,
//! layers, overlays).
//!
//! # Frame flow
//!
//! 1. Allocate the widget rect + capture the egui `Response`.
//! 2. Translate egui input (pointer, keys, wheel) into
//!    [`InputEvent`]s, dispatch each to the
//!    active tool. Tool returns `Consumed` or `Passthrough`.
//! 3. Built-in navigation handles passthrough events — middle/right-
//!    drag for pan, scroll for zoom-at-pointer, `F` for fit-all.
//! 4. `viewport.tick(dt)` advances any smooth motion; if anything
//!    moves, request a repaint.
//! 5. Walk layers in order, each getting a fresh `DrawCtx`.
//! 6. Run overlays (screen-space UI).
//! 7. Return accumulated [`SceneEvent`]s
//!    to the caller.
//!
//! # Why navigation is built-in, not a tool
//!
//! Pan/zoom work identically in every domain. Putting them behind
//! the `Tool` trait would mean every custom tool reimplements them
//! (or explicitly delegates). Built-in navigation runs whenever the
//! active tool returns `Passthrough`, so any tool gets pan/zoom for
//! free without writing any code.

use std::sync::Arc;

use egui::{self, PointerButton};
use smallvec::SmallVec;

use crate::event::{InputEvent, Modifiers, MouseButton, SceneEvent};
use crate::layer::{EdgesLayer, GridLayer, Layer, NodesLayer, SelectionLayer, ToolPreviewLayer};
use crate::overlay::Overlay;
use crate::scene::{Pos, Rect, Scene};
use crate::selection::{SelectItem, Selection};
pub use crate::tool::SnapSettings;
use crate::tool::{CanvasOps, DefaultTool, Tool, ToolOutcome};
use crate::viewport::Viewport;
use crate::visual::{DrawCtx, VisualRegistry};

/// The canvas. One per open view; panels that show the same scene
/// are free to have their own `Canvas` (independent viewport /
/// selection) or share one.
pub struct Canvas {
    pub scene: Scene,
    pub viewport: Viewport,
    pub selection: Selection,

    /// Active tool. Only one at a time. Swap to change modes (select
    /// tool → annotate tool).
    pub tool: Box<dyn Tool>,

    /// Ordered render pipeline. See [`crate::layer`] module docs.
    pub layers: Vec<Box<dyn Layer>>,

    /// Floating UI on top of the scene.
    pub overlays: Vec<Box<dyn Overlay>>,

    /// Visual registry — shared between the node/edge layers so
    /// reconfiguring visuals only requires touching one place.
    pub registry: Arc<VisualRegistry>,

    /// Last observed pointer position in screen space — needed by
    /// keyboard-triggered zooms (e.g. `Ctrl+=`) that want a sensible
    /// pivot when there's no live scroll event. `None` before the
    /// first mouse-move over the widget.
    last_pointer_screen: Option<Pos>,

    /// When `true`, the active tool must not mutate the scene —
    /// no drag-to-connect or Delete. Node movement requires `movable_layout`;
    /// pan / zoom / selection still work. Set per-frame by the embedding app
    /// (e.g. `canvas_diagram.rs` flips it based on
    /// the active document's read-only state).
    pub read_only: bool,
    /// Allow presentation-only node movement while topology stays read-only.
    pub movable_layout: bool,

    /// Optional drag-to-grid snap. When `Some`, the default tool
    /// quantises every in-flight drag translation to multiples of
    /// `step` world units. Applied *live* so the user visually sees
    /// the icon click into alignment as they drag — not just at
    /// commit. Set per-frame by the embedding app (typically wired
    /// to a Settings toggle).
    pub snap: Option<SnapSettings>,

    /// Show authored scene edges in the render and interaction passes.
    /// This is transient presentation state: hiding edges never removes
    /// or changes the scene topology.
    pub show_edges: bool,
    /// Show interactive navigation overlays. Informative overlays still render.
    pub show_controls: bool,

    /// Input events are transient and bounded by the number of pointer/key
    /// signals egui can report in one frame. Retain the buffer and keep the
    /// common no-heap path on the stack instead of allocating a fresh vector
    /// for every canvas paint.
    input_events: SmallVec<[InputEvent; 8]>,
}

impl Canvas {
    /// Build a canvas with the default layer pipeline and the
    /// given visual registry.
    pub fn new(registry: VisualRegistry) -> Self {
        let registry = Arc::new(registry);
        let layers: Vec<Box<dyn Layer>> = vec![
            Box::new(GridLayer::default()),
            Box::new(EdgesLayer::new(registry.clone())),
            Box::new(NodesLayer::new(registry.clone())),
            Box::new(SelectionLayer),
            Box::new(ToolPreviewLayer),
        ];
        Self {
            scene: Scene::new(),
            viewport: Viewport::default(),
            selection: Selection::default(),
            tool: Box::new(DefaultTool::new()),
            layers,
            overlays: Vec::new(),
            registry,
            last_pointer_screen: None,
            read_only: false,
            movable_layout: false,
            snap: None,
            show_edges: true,
            show_controls: true,
            input_events: SmallVec::new(),
        }
    }

    /// Render + handle input. Returns the canvas's egui `Response`
    /// together with scene events produced this frame. The caller
    /// can call `.context_menu(|ui| ...)` on the response to attach
    /// a right-click menu using egui's native popup machinery.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> (egui::Response, Vec<SceneEvent>) {
        let mut events: Vec<SceneEvent> = Vec::new();
        self.input_events.clear();

        // A view toggle can be changed while an edge is selected. Remove
        // that stale selection before tools or layers observe the frame so
        // invisible edges cannot be deleted, dragged, or left highlighted.
        if !self.show_edges {
            let hidden_edges: Vec<_> = self.selection.edges().into_iter().collect();
            if !hidden_edges.is_empty() {
                for id in hidden_edges {
                    self.selection.remove(SelectItem::Edge(id));
                }
                events.push(SceneEvent::SelectionChanged(self.selection.clone()));
            }
        }

        // `Sense::click_and_drag()` covers primary interactions;
        // `| Sense::click()` adds secondary-click detection so egui
        // routes right-click into the Response (and
        // `Response::context_menu` works on it).
        let (rect, response) = ui.allocate_exact_size(
            ui.available_size(),
            egui::Sense::click_and_drag() | egui::Sense::click(),
        );
        // Hard-clip every paint inside the canvas to its allocated
        // rect, intersected with the parent ui's existing clip.
        // `set_clip_rect` *replaces* the clip; passing `rect` alone
        // would widen the clip past whatever the host (egui_dock leaf
        // body, scroll viewport, …) already set, and node icons /
        // ports / overlays painted near the canvas edge would bleed
        // into neighbour panes. Intersecting keeps the canvas's own
        // clip but never grows beyond the host-visible area.
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        let screen_rect = Rect::from_min_max(
            Pos::new(rect.min.x, rect.min.y),
            Pos::new(rect.max.x, rect.max.y),
        );

        // ── Input translation ────────────────────────────────────
        let modifiers = ui.ctx().input(|i| Modifiers {
            shift: i.modifiers.shift,
            ctrl: i.modifiers.command || i.modifiers.ctrl,
            alt: i.modifiers.alt,
        });

        // Remember the pointer screen position for keyboard zoom
        // pivots. Uses hover_pos so it works even when no button
        // is held.
        if let Some(p) = response.hover_pos() {
            self.last_pointer_screen = Some(Pos::new(p.x, p.y));
        }

        // Gather input events for this frame. Several egui signals
        // can fire simultaneously on the same frame (click + double-
        // click + drag_started); translate each into its own
        // InputEvent and dispatch in a deterministic order.
        // Primary button press / move / release via **raw input**.
        // `response.drag_started_by(Primary)` only fires when the
        // press turns into a drag — plain clicks (press + release
        // without movement) never enter any drag-* path, so the
        // tool never sees the interaction. Reading raw
        // `button_pressed` / `button_down` / `button_released`
        // covers clicks and drags uniformly.
        // Suppress canvas pointer handling when the pointer is
        // inside a rect reserved by an in-canvas Dashboard widget
        // (e.g. a slider rendered on a node). Widgets publish
        // their rects via `push_canvas_widget_rect()` below and
        // the canvas skips its raw-input dispatch for that frame
        // when the pointer is over any of them. This is simpler
        // and more predictable than `is_pointer_over_area()` /
        // `is_using_pointer()` in egui, which can over-suppress
        // or lag behind the initial press.
        let pointer_now = ui.ctx().input(|i| i.pointer.hover_pos());
        let pointer_in_widget = pointer_now
            .map(|p| pointer_is_over_canvas_widget(ui, p))
            .unwrap_or(false);
        if (response.hovered() || response.contains_pointer()) && !pointer_in_widget {
            let (primary_pressed, primary_down, primary_released, pointer) = ui.ctx().input(|i| {
                (
                    i.pointer.button_pressed(PointerButton::Primary),
                    i.pointer.button_down(PointerButton::Primary),
                    i.pointer.button_released(PointerButton::Primary),
                    i.pointer.hover_pos(),
                )
            });
            if primary_pressed {
                if let Some(p) = pointer {
                    let screen = Pos::new(p.x, p.y);
                    let world = self.viewport.screen_to_world(screen, screen_rect);
                    self.input_events.push(InputEvent::PointerDown {
                        button: MouseButton::Primary,
                        world,
                        screen,
                        modifiers,
                    });
                }
            }
            // Emit a PointerMove every frame the primary button is
            // held, so the tool's drag promotion + in-flight drag
            // update both fire without depending on egui's
            // `dragged_by` gate.
            //
            // Clamp the cursor to the canvas widget rect — egui's
            // `hover_pos` keeps reporting positions even after the
            // cursor leaves the canvas widget. Without the clamp a
            // rubber-band / node-drag started inside the canvas
            // grows unboundedly into neighbouring panels when the
            // user drifts the cursor outside.
            if primary_down && !primary_pressed {
                if let Some(p) = pointer {
                    let cx = p.x.clamp(rect.min.x, rect.max.x);
                    let cy = p.y.clamp(rect.min.y, rect.max.y);
                    let screen = Pos::new(cx, cy);
                    let world = self.viewport.screen_to_world(screen, screen_rect);
                    self.input_events.push(InputEvent::PointerMove {
                        world,
                        screen,
                        modifiers,
                    });
                }
            }
            // TODO(selection-stuck): rubber-band / drag selection
            // can still visually stick when the user releases the
            // mouse outside the OS window — the rescue below
            // catches the common cases (real release, focus loss,
            // stale button-state) but Windows specifically (per
            // winit#2192) sometimes doesn't deliver the up-event
            // *or* the focus-lost event when the cursor crosses
            // the edge mid-drag, so the gesture stays in flight
            // until the user clicks back inside. Real fix likely
            // needs OS-level mouse grab (winit doesn't expose it
            // portably yet — see winit#133, egui#3157,
            // bevy_egui#61) or a Bevy-side `MouseButtonInput`
            // listener that bypasses egui entirely.
            //
            // Stale-drag rescue.
            //
            // The native equivalent of the web's `setPointerCapture`
            // (which routes events to the originating element even
            // when the cursor leaves) is OS-level mouse grab —
            // winit/Bevy/egui don't expose a stable cross-platform
            // hook for it (see winit#133, #2192, egui#3157, bevy_egui#61
            // — Windows in particular drops release events when the
            // cursor crosses the window edge mid-drag).
            //
            // Workable native fix is signal-fusion:
            //   1. Real release (`primary_released`) — happy path.
            //   2. Window lost focus while a gesture is in flight.
            //      egui exposes this via `input.focused`. When the
            //      user alt-tabs or clicks another window mid-drag,
            //      we'll never see the up-event for the original
            //      press, so the gesture must be cancelled.
            //   3. egui's `pointer.button_down` is false but the
            //      tool is still in a non-Idle state — covers
            //      release events that arrived but were dropped by
            //      whatever stack between the OS and us.
            let focus_lost_with_drag = !ui.ctx().input(|i| i.focused) && self.tool.is_active();
            let stale_button_state = !primary_down && !primary_pressed && self.tool.is_active();
            let synthesise_release = focus_lost_with_drag || stale_button_state;
            if primary_released || synthesise_release {
                // ALWAYS commit the release. Earlier we required a
                // valid pointer position (hover or interact) to
                // synthesise the up event — but when the user moves
                // the cursor outside the canvas widget AND THEN
                // releases the button, both `hover_pos` and
                // `interact_pointer_pos` can be `None`, so the
                // in-flight rubber-band / drag never finalised. The
                // selection then "stuck" until the user clicked
                // back inside the canvas. Falling back to the
                // canvas centre means the tool always sees a
                // PointerUp and can transition out of `Dragging*`
                // / `RubberBand` cleanly.
                let p = pointer
                    .or_else(|| response.interact_pointer_pos())
                    .unwrap_or_else(|| {
                        egui::pos2(
                            (rect.min.x + rect.max.x) * 0.5,
                            (rect.min.y + rect.max.y) * 0.5,
                        )
                    });
                let cx = p.x.clamp(rect.min.x, rect.max.x);
                let cy = p.y.clamp(rect.min.y, rect.max.y);
                let screen = Pos::new(cx, cy);
                let world = self.viewport.screen_to_world(screen, screen_rect);
                self.input_events.push(InputEvent::PointerUp {
                    button: MouseButton::Primary,
                    world,
                    screen,
                    modifiers,
                });
            }
        }

        // ── Middle-drag pan (unchanged) ──
        // Dedicated middle-button pan is kept as an alternate for
        // users with three-button mice who prefer it.
        if response.hovered() || response.contains_pointer() {
            let (middle_down, delta) = ui.ctx().input(|i| {
                (
                    i.pointer.button_down(PointerButton::Middle),
                    i.pointer.delta(),
                )
            });
            if middle_down && delta != egui::Vec2::ZERO {
                self.viewport
                    .pan_by_world(-delta.x / self.viewport.zoom, -delta.y / self.viewport.zoom);
            }
        }

        // Right-drag → pan. Right-CLICK (no drag) is caller's job
        // via `Response::context_menu` on the returned Response —
        // egui's native context-menu machinery handles open/close,
        // submenu nesting, and escape-to-dismiss. We only pan here.
        //
        // The `pan_delta.length_sq() > 4.0` gate means: start panning
        // only after the pointer has moved a few pixels. If the user
        // right-clicks without moving, delta stays near zero every
        // frame, no pan happens, and egui's context_menu opens on
        // release. Clean separation without state.
        if response.hovered() || response.contains_pointer() {
            let (secondary_down, delta) = ui.ctx().input(|i| {
                (
                    i.pointer.button_down(PointerButton::Secondary),
                    i.pointer.delta(),
                )
            });
            if secondary_down && delta.length_sq() > 0.25 {
                self.viewport
                    .pan_by_world(-delta.x / self.viewport.zoom, -delta.y / self.viewport.zoom);
            }
        }

        if response.double_clicked() {
            if let Some(p) = response
                .interact_pointer_pos()
                .or_else(|| response.hover_pos())
            {
                let screen = Pos::new(p.x, p.y);
                let world = self.viewport.screen_to_world(screen, screen_rect);
                self.input_events.push(InputEvent::DoubleClick {
                    world,
                    screen,
                    modifiers,
                });
            }
        }

        // Keys. Gate on "no other widget wants keyboard input" (e.g.
        // a focused text field) so F doesn't jump the diagram when
        // the user is typing. `hovered()` is too strict — the panel
        // layout may already steal hover to the tab bar or gutter.
        let keyboard_free = !ui.ctx().egui_wants_keyboard_input();
        if keyboard_free && (response.hovered() || response.contains_pointer()) {
            let key_names: &[(&'static str, egui::Key)] = &[
                ("Delete", egui::Key::Delete),
                ("Backspace", egui::Key::Backspace),
                ("Escape", egui::Key::Escape),
                ("F", egui::Key::F),
            ];
            for (name, key) in key_names {
                if ui.ctx().input(|i| i.key_pressed(*key)) {
                    self.input_events.push(InputEvent::Key { name, modifiers });
                }
            }
        }

        // Scroll → zoom. Gate on hovered OR contains_pointer so the
        // widget rect catches the event even when the pointer is
        // over a tool preview (which is still inside our rect).
        if response.hovered() || response.contains_pointer() {
            let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.0 {
                if let Some(screen) = self.last_pointer_screen {
                    let world = self.viewport.screen_to_world(screen, screen_rect);
                    self.input_events.push(InputEvent::Scroll {
                        delta_y: scroll,
                        screen,
                        modifiers,
                    });
                    let _ = world; // stash left for future tool use
                }
            }
        }

        // ── Event dispatch ────────────────────────────────────────
        for index in 0..self.input_events.len() {
            // Clone the small, value-only input record so navigation can
            // mutably borrow the Canvas after tool dispatch without keeping
            // an immutable borrow into the retained input buffer alive.
            let ev = self.input_events[index].clone();
            let outcome = {
                let mut ops = CanvasOps {
                    scene: &mut self.scene,
                    selection: &mut self.selection,
                    viewport: &mut self.viewport,
                    events: &mut events,
                    read_only: self.read_only,
                    movable_layout: self.movable_layout,
                    snap: self.snap,
                    show_edges: self.show_edges,
                };
                self.tool.handle(&ev, &mut ops)
            };
            if outcome == ToolOutcome::Passthrough {
                self.handle_navigation(&ev, screen_rect);
            }
        }

        // Tool tick — gives state-ful tools a chance to update even
        // on frames with no input events.
        let dt = ui.ctx().input(|i| i.unstable_dt);
        {
            let mut ops = CanvasOps {
                scene: &mut self.scene,
                selection: &mut self.selection,
                viewport: &mut self.viewport,
                events: &mut events,
                read_only: self.read_only,
                movable_layout: self.movable_layout,
                snap: self.snap,
                show_edges: self.show_edges,
            };
            self.tool.tick(&mut ops, dt);
        }

        // ── Viewport tick ────────────────────────────────────────
        if self.viewport.tick(dt) {
            ui.ctx().request_repaint();
        }

        // ── Rendering ─────────────────────────────────────────────
        let time = ui.ctx().input(|i| i.time);
        // Restrict painting to the canvas's allocated rect for the
        // remainder of this `ui` scope. Without this, layers and
        // overlays paint via `ctx.ui.painter()` whose clip is the
        // parent ui's max_rect — so nodes near the top of the
        // canvas's coordinate space spill out and visually overlap
        // sibling widgets above (e.g. the model-view toolbar).
        // Intersected with the existing parent clip so we tighten —
        // never widen — the host-visible region.
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        // Wipe the previous frame's widget-rect reservations right
        // before scene draw. In-canvas widgets (sliders on node
        // icons) re-publish their rects in this frame's draw pass,
        // so the list ends up populated for the NEXT frame's
        // input-dispatch check — a one-frame lag that's invisible
        // to the user (the node's slider has to be visible for at
        // least a frame before it can be interacted with, which
        // it always is).
        clear_canvas_widget_rects(ui);

        {
            // Pass the active tool's preview (ghost edge during a
            // port drag, rubber-band rect during band-select) via
            // `ctx.extras` so `ToolPreviewLayer` can render it.
            // `Option<ToolPreview>` so the layer can distinguish
            // "no preview" from "zero-length preview".
            let preview: Option<crate::tool::ToolPreview> = self.tool.preview();
            for layer in &mut self.layers {
                let mut ctx = DrawCtx {
                    ui,
                    viewport: &self.viewport,
                    screen_rect,
                    time,
                    show_edges: self.show_edges,
                    extras: &preview,
                };
                layer.draw(&mut ctx, &self.scene, &self.selection);
            }
        }

        for overlay in &mut self.overlays {
            if !self.show_controls && overlay.is_control() {
                continue;
            }
            let mut ctx = crate::overlay::OverlayCtx {
                scene: &self.scene,
                selection: &self.selection,
                viewport: &mut self.viewport,
                canvas_screen_rect: screen_rect,
            };
            overlay.render(ui, &mut ctx);
        }

        (response, events)
    }

    /// Built-in navigation handlers — runs on events the tool
    /// passed through.
    fn handle_navigation(&mut self, ev: &InputEvent, screen_rect: Rect) {
        match ev {
            InputEvent::Scroll {
                delta_y,
                screen,
                modifiers,
            } => {
                // Ctrl+scroll explicitly zooms; plain scroll also
                // zooms on most CAD tools — we do the latter. If an
                // app wants scroll-to-pan, swap here.
                let _ = modifiers;
                let factor = 1.0 + *delta_y * self.viewport.config.scroll_zoom_gain;
                if factor > 0.0 && (factor - 1.0).abs() > f32::EPSILON {
                    self.viewport.zoom_at(*screen, factor, screen_rect);
                }
            }
            InputEvent::Key { name, .. } if *name == "F" => {
                if let Some(world_rect) = self.scene.bounds() {
                    let (c, z) = self.viewport.fit_values(world_rect, screen_rect, 30.0);
                    self.viewport.set_target(c, z);
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// In-canvas widget pointer routing
// ---------------------------------------------------------------------------
//
// Dashboard-style widgets rendered ON nodes (sliders, knobs, …)
// need to claim pointer input before the canvas's general node-drag
// handler fires. We use a simple per-frame rect list: widgets
// publish their screen-rect via [`push_canvas_widget_rect`] during
// their draw; the canvas checks the list at input-dispatch time via
// [`pointer_is_over_canvas_widget`] and skips that frame's
// PointerDown / PointerMove when the pointer is inside any reserved
// rect. [`clear_canvas_widget_rects`] is called at the end of the
// canvas render so stale rects from a previous frame don't
// suppress input this frame — widgets re-publish every frame they
// render.

pub fn push_canvas_widget_rect(ui: &egui::Ui, rect: egui::Rect) {
    use std::sync::{Arc, Mutex};
    let id = canvas_widget_rects_id(ui);
    // `Arc<Mutex<_>>` rather than `Rc<RefCell<_>>` because egui's temp-data
    // store requires `Clone + Send + Sync`; egui runs single-threaded here so
    // the lock is uncontended (it exists only to satisfy that bound).
    let list: Arc<Mutex<Vec<egui::Rect>>> = ui.ctx().data_mut(|d| {
        if let Some(existing) = d.get_temp(id) {
            existing
        } else {
            let fresh: Arc<Mutex<Vec<egui::Rect>>> = Arc::new(Mutex::new(Vec::new()));
            d.insert_temp(id, fresh.clone());
            fresh
        }
    });
    if let Ok(mut guard) = list.lock() {
        guard.push(rect);
    };
}

pub(crate) fn pointer_is_over_canvas_widget(ui: &egui::Ui, pos: egui::Pos2) -> bool {
    use std::sync::{Arc, Mutex};
    let list: Option<Arc<Mutex<Vec<egui::Rect>>>> =
        ui.ctx().data(|d| d.get_temp(canvas_widget_rects_id(ui)));
    let Some(list) = list else { return false };
    let Ok(guard) = list.lock() else { return false };
    guard.iter().any(|r| r.contains(pos))
}

pub(crate) fn clear_canvas_widget_rects(ui: &egui::Ui) {
    use std::sync::{Arc, Mutex};
    let list: Option<Arc<Mutex<Vec<egui::Rect>>>> =
        ui.ctx().data(|d| d.get_temp(canvas_widget_rects_id(ui)));
    if let Some(list) = list {
        if let Ok(mut guard) = list.lock() {
            guard.clear();
        };
    }
}

/// Per-canvas key for the widget-rect reservation list. Keyed by the canvas's
/// clip rect — each canvas clips painting to its own allocated rect (set, and
/// re-applied, every frame in [`Canvas::ui`]) — so two canvases visible at once
/// (e.g. docked side-by-side) get independent lists instead of clobbering one
/// global one. The clip rect is identical at every call site within a single
/// canvas's `ui()` scope (publish in node draw, check at input dispatch, clear
/// before scene draw), so the derived keys agree.
fn canvas_widget_rects_id(ui: &egui::Ui) -> egui::Id {
    let c = ui.clip_rect();
    egui::Id::new((
        "lunco_canvas_widget_rects",
        c.min.x as i32,
        c.min.y as i32,
        c.max.x as i32,
        c.max.y as i32,
    ))
}
