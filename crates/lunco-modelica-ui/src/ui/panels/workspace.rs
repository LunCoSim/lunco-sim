//! Compact Modelica workspace start panel.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_workbench_core::{
    Panel, PanelCtx, PanelId, PanelMenuGroup, PanelScrollPolicy, PanelSlot,
};

/// Stable id for the Modelica workspace start panel.
pub const MODELICA_WORKSPACE_PANEL_ID: PanelId = PanelId("modelica_workspace");

/// Start actions shown in the center before a Modelica view is open.
pub struct ModelicaWorkspacePanel;

impl Panel for ModelicaWorkspacePanel {
    fn id(&self) -> PanelId {
        MODELICA_WORKSPACE_PANEL_ID
    }

    fn title(&self) -> String {
        "Modelica Workspace".into()
    }

    fn menu_group(&self) -> PanelMenuGroup {
        PanelMenuGroup::Lunica
    }

    fn default_slot(&self) -> PanelSlot {
        PanelSlot::Center
    }

    fn scroll_policy(&self) -> PanelScrollPolicy {
        PanelScrollPolicy::SelfManaged
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx) {
        let theme = ctx
            .resource::<lunco_theme::Theme>()
            .cloned()
            .unwrap_or_else(lunco_theme::Theme::default);
        // Model views live in each perspective's own dock. A model opened in
        // another perspective is still the active document; offer to show it
        // here rather than implying nothing is open.
        let active_model = ctx
            .resource::<lunco_workspace::WorkspaceResource>()
            .and_then(|workspace| workspace.active_document)
            .and_then(|document| {
                ctx.resource::<crate::ui::document_context::ModelicaDocuments>()
                    .and_then(|documents| documents.host(document))
                    .map(|host| (document, host.document().origin().display_name()))
            });
        let has_model_view = active_model.is_some();

        let mut show_active = false;
        let mut create_model = false;
        let mut open_file = false;
        let mut open_welcome = false;

        ui.centered_and_justified(|ui| {
            ui.vertical_centered(|ui| {
                ui.set_max_width(560.0);
                ui.heading(
                    egui::RichText::new(if has_model_view {
                        "Modelica workspace"
                    } else {
                        "No Modelica model open"
                    })
                    .text_style(lunco_theme::TypographyRole::Title.text_style()),
                );
                ui.add_space(theme.spacing.item_spacing);
                ui.label(
                    egui::RichText::new(if has_model_view {
                        "Open another source from Twin, or create a model. Model views open in center tabs."
                    } else {
                        "Choose a model in the Twin browser, open a Modelica file, or start a new model."
                    })
                    .color(theme.tokens.text_subdued),
                );
                ui.add_space(theme.spacing.item_spacing * 2.0);
                if let Some((_, name)) = &active_model {
                    let label = format!("Show {name}");
                    if lunco_workbench_widgets::action_row(
                        ui,
                        &[lunco_workbench_widgets::EmptyAction::new(
                            &label,
                            "Show the active model's view in this perspective",
                        )],
                    )
                    .is_some()
                    {
                        show_active = true;
                    }
                    ui.add_space(theme.spacing.item_spacing);
                }
                match lunco_workbench_widgets::action_row(
                    ui,
                    &[
                        lunco_workbench_widgets::EmptyAction::new("New Model", "Create a new untitled Modelica model"),
                        lunco_workbench_widgets::EmptyAction::new(
                            "Open Modelica File…",
                            "Choose a Modelica source file to open",
                        ),
                    ],
                ) {
                    Some(0) => create_model = true,
                    Some(_) => open_file = true,
                    None => {}
                }
                ui.add_space(theme.spacing.item_spacing);
                if ui.link("Learning paths and examples").clicked() {
                    open_welcome = true;
                }
            });
        });

        if let Some((document, _)) = active_model.filter(|_| show_active) {
            let tab = ctx.resource_scope::<crate::model_tabs::ModelTabs, _>(|_, tabs| {
                tabs.any_for_doc(document)
                    .unwrap_or_else(|| tabs.ensure_for(document, None))
            });
            if let Some(instance) = tab {
                ctx.trigger(lunco_workbench_core::commands::OpenTab {
                    kind: crate::ui::MODEL_VIEW_KIND.as_str().to_owned(),
                    instance,
                });
            }
        }
        if create_model {
            ctx.trigger(crate::ui::commands::CreateNewScratchModel::default());
        }
        if open_file {
            ctx.trigger(lunco_workbench_file_ops::ShowOpenFilePicker {});
        }
        if open_welcome {
            ctx.trigger(lunco_workbench_core::commands::FocusPanel {
                id: crate::ui::panels::welcome::WELCOME_PANEL_ID
                    .as_str()
                    .to_owned(),
            });
        }
    }
}
