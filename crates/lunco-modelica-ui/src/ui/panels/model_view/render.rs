//! UI rendering for the Modelica multi-instance view panel.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_doc::DocumentId;
use lunco_modelica_ast::ModelicaDefinitionExt;
use lunco_workbench_core::commands::{FocusPanel, OpenTab};
use lunco_workbench_core::tabs::PendingTabCloses;
use lunco_workbench_core::{InstancePanel, Panel, PanelCtx, PanelId, PanelScrollPolicy, PanelSlot};

use super::context::{resolve_tab_target, resolve_tab_title, sync_active_tab_to_doc};
use crate::model_tabs::ModelTabs;
use crate::model_tabs_types::{ModelViewMode, TabId, TabRenderContext};
use crate::ui::MODEL_VIEW_KIND;
use crate::ui::document_context::{ModelicaDocuments, is_generated_document};
use crate::ui::panels::canvas_diagram::CanvasDiagramPanel;
use crate::ui::panels::code_editor::{CodeEditorPanel, EditorBufferState};
use lunco_doc::CompileState;
use lunco_doc_bevy::DocumentDiagnostics;
use lunco_modelica_runner::resolve_setup_bounds;
use lunco_workbench_widgets::UiIcon;

pub struct ModelViewPanel {
    code: CodeEditorPanel,
    canvas: CanvasDiagramPanel,
}

/// Synchronize the active tab projection after panel paint.
#[derive(Event)]
pub(crate) struct SyncModelTabRequested {
    pub(crate) doc: DocumentId,
    pub(crate) drilled: Option<String>,
}

pub(crate) fn on_sync_model_tab_requested(
    trigger: On<SyncModelTabRequested>,
    mut commands: Commands,
) {
    let doc = trigger.doc;
    let drilled = trigger.drilled.clone();
    commands.queue(move |world: &mut World| {
        sync_active_tab_to_doc(world, doc, drilled.as_deref());
    });
}

/// Prepare the fast-run setup modal from the authoritative document state.
#[derive(Event, Clone, Copy)]
pub(crate) struct FastRunSetupRequested {
    pub(crate) doc: DocumentId,
}

pub(crate) fn on_fast_run_setup_requested(
    trigger: On<FastRunSetupRequested>,
    mut commands: Commands,
) {
    let doc = trigger.doc;
    commands.queue(move |world: &mut World| {
        let model_ref = crate::sim_default::default_simulation_class(world, doc)
            .map(lunco_experiments::ModelRef);
        if let Some(model_ref) = model_ref {
            let bounds = match resolve_setup_bounds(world, doc, &model_ref) {
                Ok(bounds) => bounds,
                Err(error) => {
                    bevy::log::warn!("[FastRun] {error}");
                    world.commands().trigger(lunco_core::RuntimeError {
                        name: "experiment-admission-failed".to_owned(),
                        message: error.to_string(),
                    });
                    return;
                }
            };
            let overrides_count = world
                .get_resource::<lunco_modelica_runner::ExperimentDrafts>()
                .and_then(|d| d.get(doc, &model_ref).map(|dr| dr.overrides.len()))
                .unwrap_or(0);
            let Some(members) = world
                .get_resource::<lunco_modelica_core::engine_resource::ModelicaEngineHandle>()
                .and_then(|handle| handle.try_lock())
                .and_then(|mut engine| engine.inherited_members_typed(&model_ref.0))
            else {
                world.trigger(lunco_core::RuntimeError {
                    name: "experiment-admission-failed".to_owned(),
                    message: "Class type metadata is not resolved".to_owned(),
                });
                return;
            };
            let detected = lunco_modelica_runner::input_rows(&members);
            let prefilled = world
                .get_resource::<lunco_modelica_runner::ExperimentDrafts>()
                .and_then(|d| d.get(doc, &model_ref).map(|dr| dr.inputs.clone()))
                .unwrap_or_default();
            let inputs = detected
                .into_iter()
                .map(|d| {
                    let value_text = prefilled
                        .get(&lunco_experiments::ParamPath(d.name.clone()))
                        .map(|v| match v {
                            lunco_experiments::ParamValue::Real(x) => format!("{x}"),
                            lunco_experiments::ParamValue::Int(x) => format!("{x}"),
                            lunco_experiments::ParamValue::Bool(b) => b.to_string(),
                            lunco_experiments::ParamValue::String(s)
                            | lunco_experiments::ParamValue::Enum(s) => s.clone(),
                            lunco_experiments::ParamValue::RealArray(_) => "(array)".into(),
                        })
                        .unwrap_or_default();
                    crate::ui::commands::FastRunInput {
                        name: d.name,
                        type_name: d.type_name,
                        scalar_type: d.scalar_type,
                        value_text,
                    }
                })
                .collect();
            let candidates = world
                .get_resource::<ModelicaDocuments>()
                .and_then(|r| r.host(doc))
                .map(|h| h.document().index().simulation_candidates())
                .unwrap_or_default();
            if let Some(mut setup) =
                world.get_resource_mut::<crate::ui::commands::FastRunSetupState>()
            {
                setup.0 = Some(crate::ui::commands::FastRunSetupEntry {
                    doc,
                    model_ref,
                    candidates,
                    bounds,
                    overrides_count,
                    inputs,
                });
            }
        } else {
            world.trigger(crate::ui::commands::FastRunActiveModel {
                doc_id: doc,
                class: None,
                t_end: None,
                dt: None,
                n_intervals: None,
                tolerance: None,
                solver: None,
                h0: None,
            });
        }
    });
}

impl Default for ModelViewPanel {
    fn default() -> Self {
        Self {
            code: CodeEditorPanel,
            canvas: CanvasDiagramPanel,
        }
    }
}

impl InstancePanel for ModelViewPanel {
    fn requires_instance_remap(&self) -> bool {
        true
    }

    fn kind(&self) -> PanelId {
        MODEL_VIEW_KIND
    }
    fn default_slot(&self) -> PanelSlot {
        PanelSlot::Center
    }
    fn closable(&self) -> bool {
        true
    }

    fn scroll_policy(&self) -> PanelScrollPolicy {
        PanelScrollPolicy::SelfManaged
    }

    fn title(&self, world: &World, instance: u64) -> String {
        let (doc, drilled) = resolve_tab_target(world, instance);
        let (base, dirty, read_only) = resolve_tab_title(world, doc, drilled.as_deref());
        let pinned = world
            .get_resource::<ModelTabs>()
            .and_then(|t| t.get(instance))
            .map(|s| s.pinned)
            .unwrap_or(true);
        let mut prefix = String::new();
        if read_only {
            prefix.push_str("[read-only] ");
        }
        if dirty {
            prefix.push_str("● ");
        }
        let body = if prefix.is_empty() {
            base
        } else {
            format!("{prefix}{base}")
        };
        if pinned {
            body
        } else {
            format!("‹ {body} ›")
        }
    }

    fn navigation_source(
        &self,
        world: &World,
        instance: u64,
    ) -> Option<lunco_workbench_core::navigation::NavigationSource> {
        let tab = world.get_resource::<ModelTabs>()?.get(instance)?;
        let document = world
            .get_resource::<ModelicaDocuments>()?
            .host(tab.doc)?
            .document();
        let origin = document.origin();
        Some(lunco_workbench_core::navigation::NavigationSource {
            uri: origin
                .canonical_path()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| origin.display_name()),
            mode: if origin.is_writable() {
                "Editing Modelica"
            } else {
                "Read-only Modelica"
            }
            .into(),
        })
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx, instance: u64) {
        let tab_id: TabId = instance;
        let Some((doc, drilled)) = ctx
            .resource::<ModelTabs>()
            .and_then(|t| t.get(tab_id))
            .map(|s| (s.doc, s.drilled_class.clone()))
        else {
            return;
        };

        let drilled_for_sync = drilled.clone();
        ctx.trigger(SyncModelTabRequested {
            doc,
            drilled: drilled_for_sync,
        });

        let view_mode = ctx
            .resource::<ModelTabs>()
            .and_then(|t| t.get(tab_id))
            .map(|s| s.view_mode)
            .unwrap_or_default();

        let new_view_mode = render_unified_toolbar(doc, drilled.as_deref(), view_mode, ui, ctx);
        if new_view_mode != view_mode {
            if view_mode == ModelViewMode::Text {
                let pending = ctx
                    .resource::<EditorBufferState>()
                    .map(|b| b.pending_commit_at.is_some())
                    .unwrap_or(false);
                if pending {
                    ctx.trigger(
                        crate::ui::panels::code_editor::CommitEditorBufferRequested { doc },
                    );
                }
            }
            let _ = ctx.resource_scope::<ModelTabs, _>(|_, tabs| {
                if let Some(state) = tabs.get_mut(tab_id) {
                    state.view_mode = new_view_mode;
                }
            });
        }

        ui.separator();

        let tab_read_only = crate::ui::context::read_only_for(ctx, doc);
        if tab_read_only {
            let generated_document = ctx
                .resource::<ModelicaDocuments>()
                .and_then(|registry| registry.host(doc))
                .is_some_and(|host| is_generated_document(host.document()));
            let theme = ctx
                .resource::<lunco_theme::Theme>()
                .cloned()
                .unwrap_or_else(lunco_theme::Theme::default);
            let mut banner_duplicate_clicked = false;
            egui::Frame::NONE
                .fill(theme.tokens.alert_backdrop)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Duplicate to edit").clicked() {
                            banner_duplicate_clicked = true;
                        }
                        ui.label(
                            egui::RichText::new(if generated_document {
                                "Generated"
                            } else {
                                "Read-only"
                            })
                            .color(theme.tokens.warning)
                            .text_style(lunco_theme::TypographyRole::Label.text_style()),
                        );
                        ui.label(
                            egui::RichText::new(if generated_document {
                                "Generated from the composed USD network — changes come from the Rhai synthesis policy."
                            } else {
                                "Read-only library model — edits won't stick. Duplicate it to your workspace to make changes."
                            })
                            .color(theme.tokens.warning)
                        );

                    });
                });
            if banner_duplicate_clicked {
                ctx.trigger(crate::ui::commands::DuplicateModelFromReadOnly { source_doc_id: doc });
            }
        }

        // Stamp `TabRenderContext` for the duration of the child body
        // render so the per-tab canvas/code/icon/docs read the right
        // doc/drill target, then restore the previous context after.
        let prev_ctx = ctx
            .resource::<TabRenderContext>()
            .cloned()
            .unwrap_or_default();
        let restore_ctx = prev_ctx;
        ctx.resource_scope::<TabRenderContext, _>(|_ctx, trc| {
            trc.tab_id = Some(tab_id);
            trc.doc = Some(doc);
            trc.drilled_class = drilled.clone();
        });
        match new_view_mode {
            ModelViewMode::Text => self.code.render(ui, ctx),
            ModelViewMode::Canvas => self.canvas.render(ui, ctx),
            ModelViewMode::Icon => render_icon_view(ui, ctx),
            ModelViewMode::Docs => render_docs_view(ui, ctx),
        }
        ctx.resource_scope::<TabRenderContext, _>(|_ctx, trc| {
            *trc = restore_ctx.clone();
        });
    }

    fn tab_context_menu(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx, instance: u64) {
        let tab_id: TabId = instance;
        let (doc, drilled, pinned) = match ctx
            .resource::<ModelTabs>()
            .and_then(|t| t.get(tab_id))
            .map(|s| (s.doc, s.drilled_class.clone(), s.pinned))
        {
            Some(t) => t,
            None => return,
        };

        if ui
            .button(if pinned { "Unpin" } else { "Pin tab" })
            .clicked()
        {
            let _ = ctx.resource_scope::<ModelTabs, _>(|_, tabs| {
                if let Some(state) = tabs.get_mut(tab_id) {
                    state.pinned = !pinned;
                }
            });
            ui.close();
        }

        ui.separator();

        if ui.button("Open in new view").clicked() {
            let new_id = ctx.resource_scope::<ModelTabs, _>(|_, tabs| tabs.open_new(doc, drilled));
            if let Some(new_id) = new_id {
                ctx.trigger(OpenTab {
                    kind: MODEL_VIEW_KIND.as_str().to_owned(),
                    instance: new_id,
                });
            }
            ui.close();
        }

        ui.separator();

        // VS-Code-style closes. Single "Close" reuses the per-tab
        // pipeline directly; the multi-tab scopes queue an intent that
        // `resolve_tab_close_scopes` expands in dock order. Both routes
        // funnel through `PendingTabCloses`, so unsaved tabs still
        // prompt to Save before they vanish.
        use crate::ui::commands::TabCloseScope;
        if ui.button("Close").clicked() {
            let _ = ctx.resource_scope::<PendingTabCloses, _>(|_, pending| {
                pending.push(lunco_workbench_core::TabId::Instance {
                    kind: MODEL_VIEW_KIND,
                    instance,
                });
            });
            ui.close();
        }
        if ui.button("Close Others").clicked() {
            let _ =
                ctx.resource_scope::<crate::ui::commands::PendingTabCloseScopes, _>(|_, scopes| {
                    scopes.push(instance, TabCloseScope::Others)
                });
            ui.close();
        }
        if ui.button("Close to the Right").clicked() {
            let _ =
                ctx.resource_scope::<crate::ui::commands::PendingTabCloseScopes, _>(|_, scopes| {
                    scopes.push(instance, TabCloseScope::Right)
                });
            ui.close();
        }
        if ui.button("Close Saved").clicked() {
            let _ =
                ctx.resource_scope::<crate::ui::commands::PendingTabCloseScopes, _>(|_, scopes| {
                    scopes.push(instance, TabCloseScope::Saved)
                });
            ui.close();
        }
        if ui.button("Close All").clicked() {
            let _ =
                ctx.resource_scope::<crate::ui::commands::PendingTabCloseScopes, _>(|_, scopes| {
                    scopes.push(instance, TabCloseScope::All)
                });
            ui.close();
        }
    }
}

/// `drilled` is this tab's drill pin; Compile and Run target that class so a
/// view of one class never compiles the class another tab of the document
/// shows.
fn render_unified_toolbar(
    doc: DocumentId,
    drilled: Option<&str>,
    view_mode: ModelViewMode,
    ui: &mut egui::Ui,
    ctx: &mut PanelCtx,
) -> ModelViewMode {
    let tokens = ctx
        .resource::<lunco_theme::Theme>()
        .map(|t| t.tokens.clone())
        .unwrap_or_else(|| lunco_theme::Theme::default().tokens);

    let compile_state = ctx
        .resource::<DocumentDiagnostics>()
        .map(|cs| cs.state_of(doc))
        .unwrap_or(CompileState::Idle);
    let is_read_only = crate::ui::context::read_only_for(ctx, doc);
    let compilation_error = ctx
        .resource::<DocumentDiagnostics>()
        .and_then(|cs| cs.error_message(doc).map(str::to_string));
    let undo_redo = ctx
        .resource::<ModelicaDocuments>()
        .and_then(|r| r.host(doc))
        .map(|h| (h.can_undo(), h.can_redo(), h.undo_depth(), h.redo_depth()));

    let sim_state: Option<(bool, f64)> = ctx
        .resource::<ModelicaDocuments>()
        .and_then(|r| r.entities_linked_to(doc).into_iter().next())
        .and_then(|e| {
            ctx.get::<lunco_modelica_runtime::ModelicaModel>(e)
                .map(|m| (m.paused, m.current_time))
        });
    // A scene participant runs on the scene clock; only a scene restart
    // rewinds it, so the document view does not offer Reset/Restart.
    let scene_bound = crate::ui::context::runs_scene_participant(ctx, doc);

    // Snapshot runner busy state up front so the status pill (rendered
    // before the action buttons) can surface "⏩ Running…" — the
    // background Fast Run was previously invisible, making the toolbar
    // look frozen mid-simulation.
    // `is_busy()` is "saturated" (in_flight >= max_parallel), NOT "any
    // run active" — a single Fast Run with a 4-wide pool reads as
    // not-busy, which is why the toolbar showed "Idle" mid-run. For the
    // status pill we want "is anything running or queued?".
    let (runner_running, runner_queued) = ctx
        .resource::<lunco_modelica_runner::ModelicaRunnerResource>()
        .map(|r| (r.0.in_flight_count(), r.0.queued_count()))
        .unwrap_or((0, 0));
    let runner_busy = runner_running > 0 || runner_queued > 0;

    // Progress time of an experiment run in flight for THIS doc, if any.
    // Unifies the top-panel run-status: the live sim already surfaces its
    // `t=…s` in the toolbar, but a background Fast Run / experiment only
    // showed a bare "N running" with no sense of progress. Reading the
    // running experiment's `RunStatus::Running { t_current }` here lets the
    // status pill report how far it has got — one run-status source in the
    // toolbar for both the live stepper and the experiment runner.
    let experiment_run_t: Option<f64> = {
        let reg = ctx.resource::<lunco_experiments::ExperimentRegistry>();
        let src = ctx.resource::<lunco_experiments::ExperimentOrigins>();
        match (reg, src) {
            (Some(reg), Some(src)) => src
                .iter()
                .filter(|(_, origin)| {
                    origin
                        .local_document()
                        .is_some_and(|source| source.document == doc)
                })
                .filter_map(|(id, _)| reg.get(*id))
                .find_map(|e| match e.status {
                    lunco_experiments::RunStatus::Running { t_current } => Some(t_current),
                    _ => None,
                }),
            _ => None,
        }
    };

    let mut compile_clicked = false;
    let mut fast_run_clicked = false;
    let mut undo_clicked = false;
    let mut redo_clicked = false;
    let mut dismiss_error = false;
    let mut focus_diagnostics = false;
    let mut duplicate_clicked = false;
    let mut auto_arrange_clicked = false;
    let mut run_pause_clicked = false;
    let mut graphs_clicked = false;
    let mut reset_clicked = false;
    let mut restart_clicked = false;
    let mut new_view_mode = view_mode;

    // One toolbar row. When the panel is narrower than the labelled row last
    // measured, the labelled buttons drop their text and keep their icon and
    // tooltip; a compact row that still does not fit wraps.
    let full_width_id = ui.id().with("model_toolbar_full_width");
    let full_width = ui.data(|data| data.get_temp::<f32>(full_width_id));
    let compact = full_width.is_some_and(|width| ui.available_width() < width);
    let labelled = |ui: &mut egui::Ui, icon: UiIcon, label: &str, tooltip: &str| {
        if compact {
            lunco_workbench_widgets::icon_button(ui, icon, tooltip)
        } else {
            lunco_workbench_widgets::icon_text_button(ui, icon, label, tooltip)
        }
    };
    let view_toggle =
        |ui: &mut egui::Ui, mode: ModelViewMode, icon: UiIcon, label: &str, tooltip: &str| {
            let selected = view_mode == mode;
            if compact {
                lunco_workbench_widgets::selectable_icon_button(ui, selected, icon, tooltip)
            } else {
                lunco_workbench_widgets::selectable_icon_text_button(
                    ui, selected, icon, label, tooltip,
                )
            }
        };

    let toolbar_row = |ui: &mut egui::Ui| {
        // Capture the rect spanning the four view-mode toggles so
        // the help-tour overlay can spotlight the exact strip instead
        // of the whole panel.
        let r_text = view_toggle(
            ui,
            ModelViewMode::Text,
            UiIcon::Text,
            "Text",
            "Text — edit the Modelica source code",
        );
        if r_text.clicked() {
            new_view_mode = ModelViewMode::Text;
        }
        let r_canvas = view_toggle(
            ui,
            ModelViewMode::Canvas,
            UiIcon::Diagram,
            "Diagram",
            "Diagram — wire components on the connection canvas",
        );
        if r_canvas.clicked() {
            new_view_mode = ModelViewMode::Canvas;
        }
        let r_icon = view_toggle(
            ui,
            ModelViewMode::Icon,
            UiIcon::Symbol,
            "Icon",
            "Icon — draw the model's icon-layer graphics",
        );
        if r_icon.clicked() {
            new_view_mode = ModelViewMode::Icon;
        }
        let r_docs = view_toggle(
            ui,
            ModelViewMode::Docs,
            UiIcon::Document,
            "Docs",
            "Docs — view the model's documentation",
        );
        if r_docs.clicked() {
            new_view_mode = ModelViewMode::Docs;
        }
        let toggles_rect = r_text
            .rect
            .union(r_docs.rect)
            .union(r_canvas.rect)
            .union(r_icon.rect);
        ctx.resource_scope::<lunco_workbench_core::presentation::HelpAnchors, _>(|_ctx, a| {
            a.set_static("model_view.view_toggles", toggles_rect);
        });
        ui.separator();

        // Status pill — single compact icon for every run/compile
        // state. Realtime stepping (sim_state.paused == false) and
        // background Fast Run (`runner_busy`) both surface as the
        // same `⏩` glyph so the toolbar doesn't shout "Running…" in
        // one mode while staying silent in the other.
        let realtime_active = sim_state.map(|(p, _)| !p).unwrap_or(false);
        if let Some(ref err) = compilation_error {
            // `colored_label` returns a non-interactive label — `.clicked()`
            // on it never fired, which is why the old "click to dismiss"
            // did nothing. Use an explicit click-sensing Label so the chip
            // is actually a button: left-click opens the Diagnostics panel
            // (where the full error text lives), right-click dismisses.
            let resp =
                lunco_workbench_widgets::icon_label(ui, UiIcon::Error, "Error", tokens.error);
            let resp = ui
                .interact(
                    resp.rect,
                    resp.id.with("open_diagnostics"),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!(
                    "{err}\n\nClick to open Diagnostics · right-click to dismiss"
                ));
            if resp.clicked() {
                focus_diagnostics = true;
            }
            resp.context_menu(|ui| {
                if ui.button("Dismiss error").clicked() {
                    dismiss_error = true;
                    ui.close();
                }
            });
        } else if runner_busy {
            // Show the live count so several concurrent Fast Runs are
            // visible at a glance (e.g. "3 running · 2 queued").
            let mut pill = format!("{runner_running} running");
            if let Some(t) = experiment_run_t {
                pill.push_str(&format!(" · t={t:.2}s"));
            }
            if runner_queued > 0 {
                pill.push_str(&format!(" · {runner_queued} queued"));
            }
            lunco_workbench_widgets::icon_label(ui, UiIcon::Forward, &pill, tokens.warning).on_hover_text(
                format!("Fast Run in progress — {runner_running} executing, {runner_queued} queued (background simulation)")
            );
        } else if realtime_active {
            lunco_workbench_widgets::icon_label(ui, UiIcon::Play, "Running…", tokens.warning)
                .on_hover_text("Realtime simulation stepping");
        } else {
            let (icon, label, color, hint) = match compile_state {
                CompileState::Compiling => (
                    UiIcon::Refresh,
                    "Compiling",
                    tokens.warning,
                    "Compiling — building the model",
                ),
                CompileState::Ready => (
                    UiIcon::Check,
                    "Ready",
                    tokens.success,
                    "Ready — model compiled successfully",
                ),
                CompileState::Error => (
                    UiIcon::Error,
                    "Error",
                    tokens.error,
                    "Error — compilation failed",
                ),
                CompileState::Idle => (
                    UiIcon::Pending,
                    "Idle",
                    tokens.text_subdued,
                    "Idle — model not compiled yet",
                ),
            };
            lunco_workbench_widgets::icon_label(ui, icon, label, color).on_hover_text(hint);
        }

        if let Some((can_undo, can_redo, undo_n, redo_n)) = undo_redo {
            ui.separator();
            undo_clicked = ui
                .add_enabled_ui(can_undo, |ui| {
                    lunco_workbench_widgets::icon_button(
                        ui,
                        lunco_workbench_widgets::UiIcon::Back,
                        "Undo",
                    )
                })
                .inner
                .on_hover_text(format!("Undo ({undo_n})"))
                .on_disabled_hover_text("Undo — nothing to undo")
                .clicked();
            redo_clicked = ui
                .add_enabled_ui(can_redo, |ui| {
                    lunco_workbench_widgets::icon_button(
                        ui,
                        lunco_workbench_widgets::UiIcon::Forward,
                        "Redo",
                    )
                })
                .inner
                .on_hover_text(format!("Redo ({redo_n})"))
                .on_disabled_hover_text("Redo — nothing to redo")
                .clicked();
        }

        ui.separator();
        let compile_busy_hint = if matches!(compile_state, CompileState::Compiling) {
            "Compiling — wait for the current build to finish"
        } else {
            "A simulation is already running — stop it before compiling again"
        };
        // Compile — build-only.
        // "build", not "launch"; the old rocket implied a run that never
        // happened. Each hint names its siblings so a single hover teaches
        // the three-way split: build vs live-run vs batch-run.
        let r_compile = ui
            .add_enabled_ui(!matches!(compile_state, CompileState::Compiling) && !runner_busy, |ui| {
                labelled(
                    ui,
                    UiIcon::Build,
                    "Compile",
                    "Compile — build & check the model only. It does NOT run.\nRun = watch it live    Fast Run = plots, no watching",
                )
            })
            .inner
            .on_disabled_hover_text(compile_busy_hint);
        compile_clicked = r_compile.clicked();

        // ▶ Run (live) — now ALWAYS shown, even before a sim exists, so the
        // live-run entry point is discoverable (previously it only appeared
        // once a sim already existed, leaving first-timers with just 🚀/⏩).
        // Pre-sim or paused → ▶ Run (RunActiveModel compiles-if-needed then
        // steps); actively stepping → ⏸ Pause. Sits between Compile and Fast
        // Run as the default verb.
        let realtime_running = sim_state.map(|(p, _)| !p).unwrap_or(false);
        let r_run = ui
            .add_enabled_ui(
                !matches!(compile_state, CompileState::Compiling),
                |ui| {
                    lunco_workbench_widgets::icon_button(
                        ui,
                        if realtime_running {
                            lunco_workbench_widgets::UiIcon::Pause
                        } else {
                            lunco_workbench_widgets::UiIcon::Play
                        },
                        if realtime_running {
                            "Pause live run"
                        } else {
                            "Run live"
                        },
                    )
                },
            )
            .inner
            .on_hover_text(if realtime_running {
                "Pause — freeze live stepping. State is kept; use Run live to resume."
            } else {
                "Run live — compile if needed, then step in realtime so you can watch and drive it in the 3D view.\nWant plots without watching? Use Fast Run."
            })
            .on_disabled_hover_text("Compiling — wait for the current build to finish");
        run_pause_clicked = r_run.clicked();

        graphs_clicked = labelled(
            ui,
            UiIcon::Chart,
            "Graphs",
            "Open this model's results and live signals in a resizable bottom dock. Choose Variables and Runs in the plot.",
        )
        .clicked();

        // ⏩ Fast Run — batch to completion in the background → an Experiment
        // with plots. Not blocked by an in-flight run (extra runs queue
        // behind the concurrency cap; see the Experiments panel). Only an
        // in-progress *compile* disables it.
        let r_fast = ui
            .add_enabled_ui(
                !matches!(compile_state, CompileState::Compiling),
                |ui| {
                    labelled(
                        ui,
                        UiIcon::Forward,
                        "Fast Run",
                        "Fast Run — simulate to completion in the background and make an Experiment with plots.\nNo live 3D view — use Run live for the 3D view.",
                    )
                },
            )
            .inner
            .on_disabled_hover_text("Compiling — wait for the current build to finish");
        fast_run_clicked = r_fast.clicked();
        // Publish a combined anchor over the three execution verbs
        // (🔨 Compile, ▶ Run, ⏩ Fast Run) so the help tour can spotlight
        // where simulation is launched.
        let compile_buttons_rect = r_compile.rect.union(r_run.rect).union(r_fast.rect);
        ctx.resource_scope::<lunco_workbench_core::presentation::HelpAnchors, _>(|_ctx, a| {
            a.set_static("model_view.compile_buttons", compile_buttons_rect);
        });

        // Reset / Restart only make sense once a live sim exists. Distinct
        // *monochrome* glyphs — ⏮ rewind-to-start vs ↻ replay — replace the
        // old near-identical ⟲/⟳ pair (indistinguishable) and the colored
        // 🔁 emoji (rendered orange, clashing with the monochrome ▶/⏸/⏩
        // controls). Each hint names the other so the difference
        // (rewind-only vs rewind-and-run) stays explicit.
        if let Some((_paused, t_now)) = sim_state {
            ui.separator();
            if !scene_bound {
                reset_clicked = lunco_workbench_widgets::icon_button(
                    ui,
                    lunco_workbench_widgets::UiIcon::Refresh,
                    "Reset — stop and rewind to t=0 (stays paused).",
                )
                .clicked();
                restart_clicked = lunco_workbench_widgets::icon_button(
                    ui,
                    lunco_workbench_widgets::UiIcon::Play,
                    "Restart — rewind to t=0 and run again immediately.",
                )
                .clicked();
            }
            ui.label(
                egui::RichText::new(format!("t={:.3}s", t_now))
                    .monospace()
                    .weak(),
            );
        }

        if view_mode == ModelViewMode::Canvas && !is_read_only {
            ui.separator();
            auto_arrange_clicked = lunco_workbench_widgets::icon_button(
                ui,
                UiIcon::Arrange,
                "Auto-arrange diagram layout",
            )
            .clicked();
        }

        if is_read_only {
            ui.separator();
            duplicate_clicked =
                labelled(ui, UiIcon::Copy, "Duplicate", "Duplicate as editable draft").clicked();
        }
    };
    if compact {
        ui.horizontal_wrapped(toolbar_row);
    } else {
        // An unwrapped row reports the full width its labelled buttons need.
        let row_width = ui.horizontal(toolbar_row).response.rect.width();
        ui.data_mut(|data| data.insert_temp(full_width_id, row_width));
    }

    if dismiss_error {
        let _ = ctx.resource_scope::<DocumentDiagnostics, _>(|_, diagnostics| {
            diagnostics.clear_error(doc);
        });
    }
    if focus_diagnostics {
        ctx.trigger(FocusPanel {
            id: "modelica_diagnostics".into(),
        });
    }
    if undo_clicked {
        ctx.trigger(lunco_doc_bevy::UndoDocument { doc_id: doc });
    }
    if redo_clicked {
        ctx.trigger(lunco_doc_bevy::RedoDocument { doc_id: doc });
    }
    if duplicate_clicked {
        ctx.trigger(crate::ui::commands::DuplicateModelFromReadOnly { source_doc_id: doc });
    }
    if run_pause_clicked {
        // Run = resolve the class, then compile-if-stale and play
        // (`CompileFromView` → `RunActiveModel`); Pause just
        // freezes stepping. The button is always visible now, so pre-sim
        // (no state) and paused both map to Run — only active realtime
        // stepping maps to Pause. RunActiveModel subsumes resume-without-
        // compile (it unpauses directly when already compiled & clean).
        let realtime_running = sim_state.map(|(p, _)| !p).unwrap_or(false);
        if realtime_running {
            ctx.trigger(crate::ui::commands::PauseActiveModel { doc_id: doc });
        } else {
            ctx.trigger(crate::ui::commands::CompileFromView {
                doc_id: doc,
                class: drilled.map(str::to_owned),
                run: true,
            });
        }
    }
    if reset_clicked {
        ctx.trigger(crate::ui::commands::ResetActiveModel { doc_id: doc });
    }
    if restart_clicked {
        ctx.trigger(crate::ui::commands::RestartActiveModel { doc_id: doc });
    }
    if auto_arrange_clicked {
        ctx.trigger(crate::ui::commands::AutoArrangeDiagram { doc_id: doc });
    }
    if fast_run_clicked {
        // The whole setup-resolution path is owned by the typed observer and
        // only fires on a click.
        ctx.trigger(FastRunSetupRequested { doc });
    }
    if graphs_clicked {
        ctx.trigger(OpenTab {
            kind: crate::ui::panels::graphs::MODELICA_PLOT_KIND
                .as_str()
                .to_owned(),
            instance: lunco_modelica_ui_core::DEFAULT_MODELICA_GRAPH_ID,
        });
    }
    if compile_clicked {
        ctx.trigger(crate::ui::commands::CompileFromView {
            doc_id: doc,
            class: drilled.map(str::to_owned),
            run: false,
        });
    }
    new_view_mode
}

fn render_docs_view(ui: &mut egui::Ui, ctx: &mut PanelCtx) {
    let doc_id = ctx
        .resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|ws| ws.active_document);
    let Some(doc) = doc_id else {
        crate::ui::panels::no_model_open(
            ui,
            ctx,
            "Open or create a model to read its documentation.",
        );
        return;
    };

    // Single lookup point — `resolve_metadata_for_doc` owns the
    // within-prefix fallback chain so the docs view doesn't have to
    // re-derive it (and drift from the badge / inspector lookups).
    let (class_name, class_description, info, revisions) = {
        let drilled = crate::ui::context::drilled_class_for_doc(ctx, doc);
        crate::ui::context::resolve_metadata_for_doc(ctx, doc, drilled.as_deref())
            .map(|m| {
                let (info, revs) = m.documentation;
                (
                    Some(m.qualified),
                    (!m.description.is_empty()).then_some(m.description),
                    info,
                    revs,
                )
            })
            .unwrap_or((None, None, None, None))
    };

    egui::ScrollArea::vertical()
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                if let Some(name) = &class_name {
                    ui.label(
                        egui::RichText::new(name)
                            .text_style(lunco_theme::TypographyRole::Title.text_style())
                            .strong(),
                    );
                    if let Some(desc) = &class_description {
                        ui.label(egui::RichText::new(desc).italics());
                    }
                    ui.add_space(12.0);
                }
                if let Some(html) = info.as_deref().filter(|s| !s.trim().is_empty()) {
                    lunco_modelica_docs_ui::render_html_as_markdown(ui, ctx, 760.0, html);
                } else {
                    ui.label(egui::RichText::new("(no documentation)").italics().weak());
                }
                if let Some(revs) = revisions.as_deref().filter(|s| !s.trim().is_empty()) {
                    ui.add_space(24.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new("Revisions")
                            .strong()
                            .text_style(lunco_theme::TypographyRole::Section.text_style()),
                    );
                    ui.add_space(6.0);
                    lunco_modelica_docs_ui::render_html_as_markdown(ui, ctx, 760.0, revs);
                }
            });
        });
}

fn render_icon_view(ui: &mut egui::Ui, ctx: &mut PanelCtx) {
    let theme = ctx
        .resource::<lunco_theme::Theme>()
        .cloned()
        .unwrap_or_else(lunco_theme::Theme::default);
    let active = ctx
        .resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|ws| ws.active_document);
    let Some(doc) = active else {
        crate::ui::panels::no_model_open(ui, ctx, "Open or create a model to see its icon.");
        return;
    };

    let (qualified, authored_icon, parameters) = {
        let Some(registry) = ctx.resource::<ModelicaDocuments>() else {
            return;
        };
        let Some(host) = registry.host(doc) else {
            return;
        };
        let document = host.document();
        let Some(ast) = document.strict_ast() else {
            return;
        };
        let Some(requested) = crate::ui::context::default_simulation_class(ctx, doc) else {
            return;
        };
        let candidates = document.index().classes.keys().cloned().collect::<Vec<_>>();
        let Ok(qualified) = lunco_modelica_core::sim_target::resolve_requested_class(
            &requested,
            &candidates,
            document.index().within_path.as_deref(),
        ) else {
            return;
        };
        let Some(class) = ast.class_by_path(&qualified) else {
            return;
        };

        // Icon view is a paint path. It may use a completed background merge,
        // but it must not synchronously walk Modelica inheritance or wait for
        // the shared engine mutex. Direct parameters and a local Icon are
        // available from the already-owned AST; the projection task will
        // repaint the view when the merged standard icon is ready.
        let icon = ctx
            .resource::<crate::engine_resource::ModelicaEngineHandle>()
            .and_then(|handle| handle.try_cached_icon_for(&qualified))
            .or_else(|| lunco_modelica_ast::annotations::extract_icon(&class.annotation));
        let parameters: Vec<(String, String)> = class
            .components
            .iter()
            .filter(|(_, component)| {
                matches!(
                    component.variability,
                    lunco_modelica_ast::Variability::Parameter(_)
                )
            })
            .map(|(name, component)| {
                (
                    name.clone(),
                    component
                        .binding
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                )
            })
            .collect();
        (qualified, icon, parameters)
    };

    let painter = ui.painter();
    let rect = ui.available_rect_before_wrap();

    if let Some(icon) = authored_icon {
        let side = (rect.width().min(rect.height()) * 0.6).max(100.0);
        let icon_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(side, side));
        let short_name = qualified
            .rsplit('.')
            .next()
            .unwrap_or(&qualified)
            .to_string();
        let sub = lunco_modelica_icon_ui::TextSubstitution {
            name: Some(short_name.as_str()),
            class_name: Some(short_name.as_str()),
            parameters: (!parameters.is_empty()).then_some(parameters.as_slice()),
        };
        lunco_modelica_icon_ui::paint_graphics_themed(
            painter,
            icon_rect,
            icon.coordinate_system,
            lunco_modelica_icon_ui::IconOrientation::default(),
            Some(&sub),
            None,
            Some(&lunco_theme::diagram_icon_palette(ui.ctx())),
            &icon.graphics,
        );
        return;
    }

    crate::ui::panels::placeholder::render_centered_card(
        ui,
        rect,
        egui::vec2(380.0, 170.0),
        &theme,
        |ui| {
            ui.label(
                egui::RichText::new("Icon")
                    .text_style(lunco_theme::TypographyRole::Title.text_style()),
            );
            ui.label(egui::RichText::new("No icon defined for this class").strong());
            ui.label(egui::RichText::new("Add an Icon annotation in the Text tab.").italics());
        },
    );
}
