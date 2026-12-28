//! UI rendering for the Modelica multi-instance view panel.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_doc::DocumentId;
use lunco_workbench_core::commands::OpenTab;
use lunco_workbench_core::{
    InstancePanel, PanelCtx, PanelId, PanelScrollPolicy, PanelSlot, TabMenuItem,
};

use super::context::{resolve_tab_target, resolve_tab_title, sync_active_tab_to_doc};
use crate::model_tabs::ModelTabs;
use crate::model_tabs_types::{ModelViewMode, TabId, TabRenderContext};
use crate::ui::MODEL_VIEW_KIND;
use crate::ui::commands::{PendingTabCloseScopes, TabCloseScope};
use crate::ui::document_context::ModelicaDocuments;
use crate::ui::panels::code_editor;
use crate::ui::panels::{canvas_diagram, documentation, icon_view, tab_page};

#[derive(Default)]
pub struct ModelViewPanel;

/// Synchronize the active tab projection after panel paint.
#[derive(Event)]
pub(crate) struct SyncModelTabRequested {
    pub(crate) doc: DocumentId,
}

pub(crate) fn on_sync_model_tab_requested(
    trigger: On<SyncModelTabRequested>,
    mut commands: Commands,
) {
    let doc = trigger.doc;
    commands.queue(move |world: &mut World| {
        sync_active_tab_to_doc(world, doc);
    });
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

    fn shows_retained_body(&self, _world: &World, _instance: u64) -> bool {
        true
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

        ctx.trigger(SyncModelTabRequested { doc });

        let view_mode = ctx
            .resource::<ModelTabs>()
            .and_then(|t| t.get(tab_id))
            .map(|s| s.view_mode)
            .unwrap_or_default();

        let mut backdrop = tab_page::reserve_backdrop(ui);
        tab_page::leave_strip(ui, ctx, super::toolbar::surface(tab_id), &mut backdrop);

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
        match view_mode {
            ModelViewMode::Text => {
                tab_page::leave_room(ui, ctx, code_editor::CODE, backdrop);
            }
            ModelViewMode::Canvas => {
                let page = tab_page::leave_room(ui, ctx, canvas_diagram::DIAGRAM, backdrop);
                if let Some(page) = page {
                    canvas_diagram::take_drops(ui, ctx, tab_id, page);
                }
            }
            ModelViewMode::Icon => {
                tab_page::leave_room(ui, ctx, icon_view::ICON, backdrop);
            }
            ModelViewMode::Docs => {
                tab_page::leave_room(ui, ctx, documentation::DOCUMENTATION, backdrop);
            }
        }
        ctx.resource_scope::<TabRenderContext, _>(|_ctx, trc| {
            *trc = restore_ctx.clone();
        });
    }

    fn tab_menu(&self, world: &World, instance: u64) -> Vec<TabMenuItem> {
        let tabs = world.get_resource::<ModelTabs>();
        let Some(state) = tabs.and_then(|tabs| tabs.get(instance)) else {
            return Vec::new();
        };
        let pin = if state.pinned { "Unpin" } else { "Pin tab" };
        vec![
            TabMenuItem::new("pin", pin),
            TabMenuItem::new("new_view", "Open in new view"),
            TabMenuItem::new("close_others", "Close others"),
            TabMenuItem::new("close_right", "Close to the right"),
            TabMenuItem::new("close_saved", "Close saved"),
            TabMenuItem::new("close_all", "Close all"),
        ]
    }

    /// Closing several tabs asks for each that has unsaved changes.
    fn choose_tab_menu_item(&mut self, ctx: &mut PanelCtx, instance: u64, key: &str) {
        let scope = match key {
            "pin" => {
                ctx.resource_scope::<ModelTabs, _>(|_, tabs| {
                    if let Some(state) = tabs.get_mut(instance) {
                        state.pinned = !state.pinned;
                    }
                });
                return;
            }
            "new_view" => {
                let opened = ctx.resource_scope::<ModelTabs, _>(|_, tabs| {
                    let state = tabs.get(instance)?;
                    let (doc, class) = (state.doc, state.drilled_class.clone());
                    Some(tabs.open_new(doc, class))
                });
                if let Some(instance) = opened.flatten() {
                    ctx.trigger(OpenTab {
                        kind: MODEL_VIEW_KIND.as_str().to_owned(),
                        instance,
                    });
                }
                return;
            }
            "close_others" => TabCloseScope::Others,
            "close_right" => TabCloseScope::Right,
            "close_saved" => TabCloseScope::Saved,
            "close_all" => TabCloseScope::All,
            _ => return,
        };
        ctx.resource_scope::<PendingTabCloseScopes, _>(|_, scopes| scopes.push(instance, scope));
    }
}
