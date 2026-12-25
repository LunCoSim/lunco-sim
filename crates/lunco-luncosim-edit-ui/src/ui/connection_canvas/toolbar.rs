//! The view, group, source and help rows of the Connections panel.
use super::{UsdCanvasSessionState, edit_state, groups, projection, view_files};
use lunco_doc::Document;
use lunco_ui::property_panel::Rows;
use lunco_workbench_core::PanelCtx;

/// The source as the user knows it.
pub(super) fn source_label(ctx: &PanelCtx, state: &UsdCanvasSessionState) -> String {
    let roots = ctx.resource::<lunco_assets_core::TwinRoots>();
    let source = state.source_uri.as_deref();
    source.map_or_else(
        || "USD topology".to_owned(),
        |uri| lunco_assets_core::asset_path::display_source_path(uri, roots),
    )
}

pub(super) fn view_rows(rows: &mut Rows, state: &UsdCanvasSessionState, view_id: u64) {
    if !rows.section("view", "View", false) {
        return;
    }
    let Some(host) = &state.view_document else {
        return;
    };
    let dirty = host.document().generation() != state.saved_view_generation;
    let label = if dirty {
        "Named layout (not saved)"
    } else {
        "Named layout"
    };
    let names = host.document().data().views.keys();
    rows.choice(
        "named",
        label,
        &state.selected_view,
        names.map(|name| (name.clone(), name.clone())),
        move |ctx, name| edit_state(ctx, view_id, |state| state.show_view(name)),
    );
    rows.flag(
        "nested",
        "Include nested prims",
        state.include_descendants,
        move |ctx, value| {
            edit_state(ctx, view_id, |state| {
                state.include_descendants = value;
                state.rebuild_view();
            });
        },
    );
    if state.doc.is_some() && !state.schema_roots.is_empty() {
        rows.choice(
            "mode",
            "Show",
            if state.diagram_mode {
                "system"
            } else {
                "schema"
            },
            [("system", "System diagram"), ("schema", "Authored schema")]
                .map(|(key, label)| (key.to_owned(), label.to_owned())),
            move |ctx, mode| {
                edit_state(ctx, view_id, |state| {
                    state.diagram_mode = mode == "system";
                    state.rebuild_view();
                });
            },
        );
        if !state.diagram_mode {
            rows.choice(
                "schema",
                "Schema",
                state.active_schema_root.as_deref().unwrap_or_default(),
                state
                    .schema_roots
                    .iter()
                    .map(|path| (path.clone(), path.clone())),
                move |ctx, path| {
                    edit_state(ctx, view_id, |state| {
                        state.active_schema_root = Some(path.to_owned());
                        state.rebuild_view();
                    });
                },
            );
        }
    }
    rows.text(
        "name",
        "New view name",
        &state.new_view_name,
        move |ctx, name| {
            edit_state(ctx, view_id, |state| state.new_view_name = name.to_owned());
        },
    );
    let (name, scope) = (state.new_view_name.clone(), state.diagram_root.clone());
    rows.action("create", "Create view of this system", move |ctx| {
        ctx.trigger(view_files::CreateConnectionView {
            view_id,
            name: name.clone(),
            scope: scope.clone(),
        });
    });
    for (name, label, redo) in [
        ("undo", "Undo layout", false),
        ("redo", "Redo layout", true),
    ] {
        rows.action(name, label, move |ctx| {
            ctx.trigger(view_files::UndoConnectionView { view_id, redo });
        });
    }
    rows.hint("Path to a .lunco-view.toml file in the repository")
        .text(
            "file",
            "View file",
            &state.view_file_path,
            move |ctx, path| {
                edit_state(ctx, view_id, |state| state.view_file_path = path.to_owned());
            },
        );
    for (name, label, save) in [("save", "Save views", true), ("load", "Load views", false)] {
        let (path, scope) = (state.view_file_path.clone(), state.diagram_root.clone());
        let include_descendants = state.include_descendants;
        rows.action(name, label, move |ctx| {
            ctx.trigger(view_files::ConnectionViewFile {
                view_id,
                path: path.clone(),
                save,
                scope: scope.clone(),
                include_descendants,
            });
        });
    }
}

pub(super) fn group_rows(rows: &mut Rows, state: &UsdCanvasSessionState, view_id: u64) {
    if !rows.section("groups", "Groups", false) {
        return;
    }
    let view = state
        .view_document
        .as_ref()
        .and_then(|host| host.document().data().views.get(&state.selected_view));
    rows.flag(
        "similar",
        "Group similar components",
        view.is_none_or(|view| view.grouping),
        move |ctx, enabled| ctx.trigger(groups::SetConnectionGrouping { view_id, enabled }),
    );
    let selected = state.canvas.selection.nodes();
    let members: Vec<String> = selected
        .iter()
        .filter_map(|id| state.canvas.scene.node(*id))
        .filter(|node| {
            let data = node.data.downcast_ref::<super::UsdPrimNodeData>();
            data.is_some_and(|data| data.group_id.is_none() && data.boundary.is_none())
        })
        .filter_map(projection::diagram_key)
        .map(str::to_owned)
        .collect();
    if members.len() >= 2 {
        rows.action("selected", "Group selected prims", move |ctx| {
            ctx.trigger(groups::SetConnectionGroup {
                view_id,
                group_id: String::new(),
                label: "Selection".into(),
                members: members.clone(),
            });
        });
    } else {
        rows.note("Select at least two ungrouped prims to group them.");
    }
    for group in &state.group_plan {
        rows.heading(format!("{} · {}", group.label, group.members.len()));
        let (group_id, collapsed) = (group.id.clone(), !group.collapsed);
        let label = if group.collapsed {
            "Expand"
        } else {
            "Collapse"
        };
        rows.action(&format!("fold {}", group.id), label, move |ctx| {
            ctx.trigger(groups::SetConnectionGroupCollapsed {
                view_id,
                group_id: group_id.clone(),
                collapsed,
            });
        });
        let group_id = group.id.clone();
        rows.action(&format!("ungroup {}", group.id), "Ungroup", move |ctx| {
            ctx.trigger(groups::RemoveConnectionGroup {
                view_id,
                group_id: group_id.clone(),
            });
        });
    }
    if state.group_plan.is_empty() {
        rows.note("No repeated components in this scope");
    }
}

pub(super) fn detail_rows(rows: &mut Rows, ctx: &PanelCtx, state: &UsdCanvasSessionState) {
    let scope = state
        .source_nodes
        .iter()
        .find(|node| node.path == state.diagram_root);
    let variants = scope.map(|node| &node.variants);
    let error = variants.and_then(|variants| variants.as_ref().err());
    let title = if error.is_some() {
        "Details — problem"
    } else {
        "Details"
    };
    if !rows.section("details", title, error.is_some()) {
        return;
    }
    rows.value("source", "Source", source_label(ctx, state));
    let scene = &state.canvas.scene;
    rows.value(
        "size",
        "Shown",
        format!(
            "{} prims · {} connections",
            scene.node_count(),
            scene.edge_count()
        ),
    );
    if state.doc.is_some() {
        rows.value("target", "Edit target", format!("{:?}", state.edit_target));
    }
    match variants {
        Some(Ok(variants)) if !variants.is_empty() => {
            rows.heading("Composed USD variants");
            for (name, selection) in variants {
                rows.value(&format!("variant {name}"), name, selection);
            }
        }
        Some(Err(error)) => rows.problem(error),
        _ => {}
    }
}

pub(super) fn help_rows(rows: &mut Rows) {
    if !rows.section("help", "Help", false) {
        return;
    }
    rows.heading("Explore");
    for text in [
        "Double-click a system to see its child prims.",
        "Double-click a leaf model to open its editor.",
        "Select a prim, then open an attached source from its rows here.",
        "Use Back, the path or Find to navigate.",
        "Select a prim and Focus to read its ports; Fit returns to the overview.",
    ] {
        rows.note(text);
    }
    rows.heading("Arrange and author");
    for text in [
        "Drag nodes to arrange; scroll to zoom; drag with the right button to pan.",
        "Edit connections enables port dragging and source drops.",
        "Drop USD in empty space; Modelica or Rhai onto a host prim.",
        "Views keep separate layouts without changing USD topology.",
    ] {
        rows.note(text);
    }
    rows.heading("Wires");
    for text in [
        "Causal: directional signals with arrows",
        "Acausal: hollow diamonds, shared physical connectors",
        "Joint: physical attachment",
        "Dashed: declared scenario access, not observed traffic",
        "Inputs are left; outputs are right. Acausal connectors have no signal direction.",
        "Hierarchy is not a signal connection: cameras and geometry may have no ports.",
        "Backend badges identify attached models even when their prims are nested.",
    ] {
        rows.note(text);
    }
}
