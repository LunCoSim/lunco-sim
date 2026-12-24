//! The Connections panel: a bar, the diagram and a list of rows beside it.
//!
//! In the Interface and Bindings views the rows take the whole panel. The bar
//! is `ui/connections.html`; its actions are in `scripting/tools/runtime_ui.rhai`.

use super::{
    UsdCanvasState, edit_state, inspection, publish, runtime_interactions, toolbar, workspace,
};
use bevy::prelude::*;
use lunco_doc::Document;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_ui::property_panel::{Rows, publish_property_panel};
use lunco_usd_viewport_core::{UsdPreviewId, UsdViewportState};
use lunco_workbench_core::{PanelCtx, WorkbenchSnapshot};
use workspace::{Presentation, SetConnectionWorkspace};

const PANEL: &str = super::USD_CANVAS_PANEL_ID.0;

pub fn connections_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|shown| shown.is_panel_visible(super::USD_CANVAS_PANEL_ID))
}

/// Which graph to show, or why there is none.
fn shown_source(
    views: &UsdCanvasState,
    viewport: Option<&UsdViewportState>,
    mounts: Option<&lunco_core::SceneMountState>,
) -> Result<Option<UsdPreviewId>, &'static str> {
    if views.show_scene {
        if views.scene.built {
            return Ok(None);
        }
        return Err(
            if mounts.and_then(|mounts| mounts.active_root()).is_none() {
                "No scene is open. Open a USD document or load a scene to inspect connections."
            } else {
                "The loaded USD scene is being projected."
            },
        );
    }
    let preview = viewport.and_then(UsdViewportState::focused_preview_id);
    let preview = preview.ok_or("Choose a USD document in the Twin Browser.")?;
    // After an edit the preview settles again; the graph stays shown meanwhile.
    match views.sessions.get(&preview) {
        Some(state) if state.built => Ok(Some(preview)),
        _ => Err("The document is being projected."),
    }
}

/// Publish the panel. It runs while the panel is visible.
pub fn publish_connections(world: &mut World) {
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    let source = shown_source(
        world.resource::<UsdCanvasState>(),
        world.get_resource::<UsdViewportState>(),
        world.get_resource::<lunco_core::SceneMountState>(),
    );
    let view_id = world.resource_scope(|world, mut views: Mut<UsdCanvasState>| {
        let views = &mut *views;
        let state = match source {
            Ok(None) => Some(&mut views.scene),
            Ok(Some(preview)) => views.sessions.get_mut(&preview),
            Err(_) => None,
        };
        let Some(state) = state else {
            publish::publish(world, None, now);
            return None;
        };
        workspace::settle_model(state);
        publish::publish(world, Some(state), now);
        Some(state.view_document.as_ref()?.document().id().raw())
    });
    publish_bar(world, source.err());
    let subject = view_id.map_or_else(|| "none".to_owned(), |id: u64| id.to_string());
    let mut wanted = Vec::new();
    publish_property_panel(world, PANEL, subject, |rows, ctx| {
        if let Some(view_id) = view_id {
            describe(rows, ctx, view_id, now, &mut wanted);
        }
    });
    if let Some(view_id) = view_id {
        let mut views = world.resource_mut::<UsdCanvasState>();
        if let Ok(state) = super::view_files::state_for(&mut views, view_id) {
            state.activity.requested.extend(wanted);
        }
    }
}

fn describe(rows: &mut Rows, ctx: &PanelCtx, view_id: u64, now: f64, wanted: &mut Vec<String>) {
    let Some(state) = ctx
        .resource::<UsdCanvasState>()
        .and_then(|views| views.by_view(view_id))
    else {
        return;
    };
    match state.workspace.mode {
        Presentation::Interface => workspace::interface_rows(rows, state, view_id, wanted),
        Presentation::Bindings => workspace::binding_rows(rows, state, view_id, now, wanted),
        Presentation::Topology if !state.details_open => {}
        Presentation::Topology => {
            inspection::selection_rows(rows, state, view_id);
            inspection::find_rows(rows, ctx, state, view_id);
            live_rows(rows, state, view_id);
            toolbar::view_rows(rows, state, view_id);
            toolbar::group_rows(rows, state, view_id);
            toolbar::detail_rows(rows, ctx, state);
            toolbar::help_rows(rows);
        }
    }
}

/// What the wires show besides the authored connections.
fn live_rows(rows: &mut Rows, state: &super::UsdCanvasSessionState, view_id: u64) {
    if !rows.section("live", "Shown on the wires", true) {
        return;
    }
    let set = move |ctx: &mut PanelCtx, change: fn(&mut SetConnectionWorkspace, bool), value| {
        let mut request = SetConnectionWorkspace {
            view_id,
            ..default()
        };
        change(&mut request, value);
        ctx.trigger(request);
    };
    let workspace = &state.workspace;
    if state.doc.is_none() {
        rows.flag(
            "live",
            "Live values",
            workspace.live_values,
            move |ctx, value| {
                set(
                    ctx,
                    |request, value| request.live_values = Some(value),
                    value,
                );
            },
        );
        if workspace.live_values {
            let hint = "Marks observed changes of a source value for a moment. It does not show \
                        physical flow or packet traffic.";
            rows.hint(hint).flag(
                "changes",
                "Highlight changes",
                workspace.animate_changes,
                move |ctx, value| {
                    set(
                        ctx,
                        |request, value| request.animate_changes = Some(value),
                        value,
                    );
                },
            );
            let running = if state.activity.running {
                "Running"
            } else {
                "Paused or held"
            };
            rows.value("clock", "Simulation", running);
        }
        let links = state.runtime_interactions.links.len();
        let hint = "Dashed links show which prims a scenario declares it reads and writes. They \
                    are authorizations, not observed transfers.";
        rows.hint(hint).flag(
            "access",
            &format!("Scenario access ({links})"),
            state.runtime_interactions.enabled,
            move |ctx, enabled| {
                ctx.trigger(runtime_interactions::SetConnectionRuntimeInteractions {
                    view_id,
                    enabled,
                });
            },
        );
    } else {
        rows.note("A document has no live values. Switch to Scene for runtime samples.");
    }
    rows.flag(
        "local",
        "Local wires",
        workspace.show_local_wires,
        move |ctx, value| {
            set(
                ctx,
                |request, value| request.show_local_wires = Some(value),
                value,
            );
        },
    );
    let hint = "Same-prim property mappings, as a list instead of loops around the cards";
    let label = format!("{} local bindings", workspace.local_count);
    rows.hint(hint).action("bindings", &label, move |ctx| {
        edit_state(ctx, view_id, |state| {
            state.workspace.mode = Presentation::Bindings;
            state.workspace.show_only_local();
        });
    });
}

/// The path to the shown system, one row per level.
fn path_rows(root: &str) -> Vec<ExposureValue> {
    let mut path = String::new();
    let level = |path: &str, label: &str| {
        ExposureValue::Map(vec![
            ("key".to_owned(), path.into()),
            ("label".to_owned(), label.into()),
        ])
    };
    let mut rows = vec![level("/", "Scene")];
    for part in root.split('/').filter(|part| !part.is_empty()) {
        path.push('/');
        path.push_str(part);
        rows.push(level(&path, part));
    }
    rows
}

/// The properties `ui/connections.html` is bound to.
fn publish_bar(world: &mut World, message: Option<&str>) {
    let controls = world
        .get_resource::<lunco_theme::DiagramPresentationSettings>()
        .is_none_or(|settings| settings.show_controls);
    world.resource_scope(|world, mut exposures: Mut<EngineExposures>| {
        let views = world.resource::<UsdCanvasState>();
        let viewport = world.get_resource::<UsdViewportState>();
        let preview = viewport.and_then(UsdViewportState::focused_preview_id);
        let state = if views.show_scene {
            Some(&views.scene)
        } else {
            preview.and_then(|preview| views.sessions.get(&preview))
        };
        let state = state.filter(|_| message.is_none());
        let mut surface = exposures.writer(PANEL);
        let mode = state.map_or(Presentation::Topology, |state| state.workspace.mode);
        let topology = mode == Presentation::Topology;
        let empty = match (message, state) {
            (Some(message), _) => message,
            (None, Some(state)) if topology => match state.active_schema_root {
                None if !state.diagram_mode => {
                    "Select an authored schema under View to inspect its connections."
                }
                _ if state.canvas.scene.node_count() == 0 => {
                    "This system has no visible models. Use the path to return to its parent."
                }
                _ => "",
            },
            _ => "",
        };
        let view = state.and_then(|state| state.view_document.as_ref());
        let view_id = view.map_or_else(String::new, |host| host.document().id().raw().to_string());
        let doc = state.and_then(|state| state.doc);
        let modified = doc.and_then(|doc| {
            let documents = world.get_resource::<lunco_doc_bevy::DocumentRegistry<
                lunco_usd_document::document::UsdDocument,
            >>()?;
            Some(documents.host(doc)?.document().is_dirty())
        });
        surface.property("view_id", view_id);
        let source = state.and_then(|state| state.source_uri.clone());
        surface.property("source_uri", source.unwrap_or_default());
        surface.property(
            "open_inspector",
            state.is_some_and(|state| !state.details_open),
        );
        surface.property(
            "source",
            if views.show_scene {
                "scene"
            } else {
                "document"
            },
        );
        surface.property("mode", mode.name());
        surface.property("message", empty);
        surface.property("has_message", !empty.is_empty());
        surface.property("shows_diagram", topology && empty.is_empty());
        surface.property("has_view", state.is_some() && controls);
        surface.property(
            "side",
            match state {
                Some(_) if !topology => "wide",
                Some(state) if state.details_open && controls => "beside",
                _ => "none",
            },
        );
        surface.property(
            "has_history",
            state.is_some_and(|s| !s.navigation_history.is_empty()),
        );
        surface.property("editing", if doc.is_some() { "all" } else { "layout" });
        surface.property(
            "document",
            doc.map_or_else(String::new, |doc| doc.raw().to_string()),
        );
        surface.property("is_document", doc.is_some());
        surface.property("is_scene", state.is_some() && doc.is_none());
        surface.property(
            "document_state",
            if modified == Some(true) {
                "USD modified"
            } else {
                "Editing USD"
            },
        );
        let path = state
            .filter(|state| state.diagram_mode)
            .map(|state| path_rows(&state.diagram_root));
        surface.property("path", ExposureValue::Array(path.unwrap_or_default()));
        let menu = |items: &[(&str, &str)]| {
            let items = items.iter().map(|(key, label)| {
                ExposureValue::Map(vec![
                    ("key".to_owned(), (*key).into()),
                    ("label".to_owned(), (*label).into()),
                ])
            });
            ExposureValue::Array(items.collect())
        };
        surface.property(
            "node_menu",
            menu(&[
                ("focus", "Focus"),
                ("open", "Open"),
                ("fit", "Fit system"),
                ("back", "Back"),
            ]),
        );
        surface.property(
            "canvas_menu",
            menu(&[("fit", "Fit system"), ("back", "Back")]),
        );
    });
}
