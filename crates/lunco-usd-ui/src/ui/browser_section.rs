//! What USD adds to the Twin panel: the open USD documents with their prims and
//! the proposed edits, and the way to the Connections graph.
//!
//! The prims are those authored in the layer being edited, without composition;
//! the Prims panel shows the composed ones of a preview.

use bevy::prelude::*;
use lunco_ui::{TreeAct, TreeMenuItem, TreeRow};
use lunco_usd_core::{
    commands::{CommitUsdProposal, ReviewUsdProposal, UsdProposalReviewAction},
    edit_session::{UsdProposalId, UsdProposalState, UsdProposalSummary},
};
use lunco_usd_data::usd_data::{UsdData, UsdDataExt};
use lunco_usd_document::document::LayerId;
use lunco_usd_viewport_core::{OpenUsdPreview, UsdPreviewId, UsdViewportState};
use lunco_workbench_browser::{BrowserRows, BrowserSection, toggle_row};
use lunco_workbench_core::commands::FocusPanel;
use lunco_workspace::WorkspaceResource;
use openusd::sdf;

use crate::USD_CONNECTION_CANVAS_PANEL_ID;
use crate::loaded_stages::{UsdBrowserView, UsdStageRow};

/// The way to the graph of the loaded scene's connections.
pub(crate) const CONNECTIONS: BrowserSection = BrowserSection {
    id: "lunco.usd.connections",
    title: "Connections",
    order: 125,
    menus: &[],
    changed: |_| false,
    rows: |_, _| BrowserRows {
        rows: vec![TreeRow::leaf("connections", 0, "Connections graph")],
        ..default()
    },
    act: |world, _, act| {
        if act == TreeAct::Press {
            world.trigger(FocusPanel {
                id: USD_CONNECTION_CANVAS_PANEL_ID.0.to_owned(),
            });
        }
    },
};

const STAGE: &str = "usd:";
const PRIM: &str = "prim:";
const PROPOSAL: &str = "proposal:";

/// The open USD documents.
pub(crate) const STAGES: BrowserSection = BrowserSection {
    id: "usd-scenes",
    title: "Open USD documents",
    order: 1,
    menus: &[
        TreeMenuItem {
            list: "pending",
            key: "commit",
            label: "Commit",
        },
        TreeMenuItem {
            list: "pending",
            key: "mute",
            label: "Mute",
        },
        TreeMenuItem {
            list: "pending",
            key: "reject",
            label: "Reject",
        },
        TreeMenuItem {
            list: "muted",
            key: "unmute",
            label: "Unmute",
        },
        TreeMenuItem {
            list: "muted",
            key: "reject",
            label: "Reject",
        },
        TreeMenuItem {
            list: "conflict",
            key: "reject",
            label: "Reject",
        },
    ],
    changed: |world| {
        world.is_resource_changed::<UsdBrowserView>()
            || world.is_resource_changed::<WorkspaceResource>()
    },
    rows: stages,
    act: act_on_stage,
};

fn stages(world: &mut World, _search: &str) -> BrowserRows {
    let mut found = BrowserRows::default();
    let workspace = world.get_resource::<WorkspaceResource>();
    let Some(view) = world.get_resource::<UsdBrowserView>() else {
        return found;
    };
    for stage in &view.stages {
        let entry = stage.doc_id.and_then(|doc| workspace?.document(doc));
        if let (Some(entry), Some(workspace)) = (entry, workspace) {
            if !workspace.document_is_in_active_scope(entry) {
                continue;
            }
            if workspace.active_document == Some(entry.id) {
                found.selected = vec![format!("{STAGE}{}", stage.salt)];
            }
        }
        push_stage(&mut found.rows, stage);
    }
    if found.rows.is_empty() {
        found.text.empty_title = "No USD document open".to_owned();
        found.text.empty_note = "Open a .usda file from Files, or create one.".to_owned();
    }
    found
}

fn push_stage(rows: &mut Vec<TreeRow>, stage: &UsdStageRow) {
    let count = |state| {
        stage
            .edit_proposals
            .iter()
            .filter(|proposal| proposal.state == state)
            .count()
    };
    let note = if count(UsdProposalState::Conflict) > 0 {
        "conflict"
    } else if count(UsdProposalState::Pending) > 0 {
        "to review"
    } else if stage.dirty {
        "unsaved"
    } else if !stage.writable {
        "read-only"
    } else {
        ""
    };
    rows.push(TreeRow {
        branch: Some(stage.default_open),
        note: note.to_owned(),
        ..TreeRow::branch(format!("{STAGE}{}", stage.salt), 0, &stage.name)
    });
    for proposal in &stage.edit_proposals {
        push_proposal(rows, proposal);
    }
    let about = |name: &str, label: &str, class| TreeRow {
        class,
        ..TreeRow::leaf(format!("{STAGE}{}#{name}", stage.salt), 1, label)
    };
    if let Some(error) = &stage.parse_error {
        rows.push(about("problem", error, "problem"));
        return;
    }
    let (Some(data), Ok(root)) = (&stage.data, sdf::path("/")) else {
        rows.push(about("empty", "Not read yet", "muted"));
        return;
    };
    // A single root prim only repeats the name of its file.
    let mut top = data.prim_children(&root);
    if let [only] = top.as_slice() {
        let inside = data.prim_children(only);
        if !inside.is_empty() {
            top = inside;
        }
    }
    if top.is_empty() {
        rows.push(about("empty", "No prims", "muted"));
    }
    for path in top {
        push_prim(rows, data, &path, &stage.salt, 1);
    }
}

fn push_prim(rows: &mut Vec<TreeRow>, data: &UsdData, path: &sdf::Path, salt: &str, depth: usize) {
    let children = data.prim_children(path);
    let text = path.to_string();
    rows.push(TreeRow {
        branch: (!children.is_empty()).then_some(false),
        note: data.prim_type_name(path).unwrap_or_default().to_string(),
        search: text.clone(),
        ..TreeRow::leaf(
            format!("{PRIM}{salt}{text}"),
            depth,
            path.name().unwrap_or(&text),
        )
    });
    for child in children {
        push_prim(rows, data, &child, salt, depth + 1);
    }
}

fn push_proposal(rows: &mut Vec<TreeRow>, proposal: &UsdProposalSummary) {
    let key = format!("{PROPOSAL}{}", proposal.id.0);
    let (state, class) = match proposal.state {
        UsdProposalState::Pending => ("pending", ""),
        UsdProposalState::Muted => ("muted", "muted"),
        UsdProposalState::Conflict => ("conflict", "problem"),
    };
    rows.push(TreeRow {
        note: state.to_owned(),
        menu: state,
        class,
        ..TreeRow::branch(
            key.clone(),
            1,
            format!(
                "#{} · {} · {}",
                proposal.id.0,
                proposal.scope.as_str(),
                proposal.label
            ),
        )
    });
    let mut about = |label: &str, class| {
        rows.push(TreeRow {
            class,
            ..TreeRow::leaf(format!("{key}#{}", rows.len()), 2, label)
        });
    };
    if proposal.state == UsdProposalState::Conflict {
        about("The file changed since: propose the edit again", "problem");
    }
    for diagnostic in &proposal.diagnostics {
        about(diagnostic, "problem");
    }
    about(&format!("{} operations", proposal.operation_count), "muted");
    for path in &proposal.affected_paths {
        about(path, "muted");
    }
}

fn act_on_stage(world: &mut World, key: &str, act: TreeAct) {
    if let Some(proposal) = key.strip_prefix(PROPOSAL) {
        match (proposal.parse(), act) {
            (Ok(id), TreeAct::Menu(item)) => review(world, UsdProposalId(id), &item),
            (Ok(_), TreeAct::Press) => toggle_row(world, key),
            _ => {}
        }
        return;
    }
    if act != TreeAct::Press {
        return;
    }
    let doc = world
        .resource::<UsdBrowserView>()
        .stages
        .iter()
        .find(|stage| {
            key.strip_prefix(STAGE) == Some(&stage.salt)
                || key
                    .strip_prefix(PRIM)
                    .and_then(|key| key.strip_prefix(stage.salt.as_str()))
                    .is_some_and(|path| path.starts_with('/'))
        })
        .and_then(|stage| stage.doc_id);
    if let Some(doc_id) = doc {
        let preview = world
            .get_resource::<UsdViewportState>()
            .and_then(|state| state.preview_for_document(doc_id))
            .unwrap_or_else(|| UsdPreviewId::for_document(doc_id));
        world.trigger(OpenUsdPreview {
            preview,
            doc_id,
            edit_target: LayerId::root(),
        });
    }
}

fn review(world: &mut World, proposal: UsdProposalId, item: &str) {
    let action = match item {
        "commit" => {
            world.trigger(CommitUsdProposal { proposal });
            return;
        }
        "mute" => UsdProposalReviewAction::Mute,
        "unmute" => UsdProposalReviewAction::Unmute,
        "reject" => UsdProposalReviewAction::Reject,
        _ => return,
    };
    world.trigger(ReviewUsdProposal { proposal, action });
}
