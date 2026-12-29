//! Source gestures plan typed authoring; the USD journal owns admission and results.
use super::{UsdCanvasSessionState, UsdCanvasState, view_files::state_for};
use bevy::prelude::*;
use bevy_egui::egui;
use lunco_canvas::{Pos, Rect};
use lunco_core::{
    ActiveCommandId, Command, CommandOutcome, CommandResults, on_command, register_commands,
};
use lunco_doc::diagram_view::{DiagramPosition, DiagramViewOp};
use lunco_doc::{DocumentId, Mutation, OpId};
use lunco_hooks::{
    HookValue, RuntimeClock, RuntimeCycle, RuntimeExecutionContext, RuntimePhase, RuntimeRoute,
};
use lunco_usd_core::program::ProgramAttachSpec;
use lunco_usd_document::document::UsdOp;
use lunco_usd_viewport_core::UsdViewportState;
use lunco_workbench_core::source::SourceDragPayload;

const DROP_HOOK: &str = "diagram.drop.plan";
lunco_hooks::declare_hook! {
    id: DROP_HOOK,
    owner: "lunco-luncosim-edit-ui",
    description: "Choose source attachment kind, USD parent and unique prim name from immutable diagram facts.",
    signature: [facts: Map],
    output: Map,
    deterministic: true,
    required: false,
    installable: true,
}

/// Add a referenced USD asset or source-backed program through the bound USD document.
#[Command(default, window)]
pub struct DropConnectionAsset {
    pub view_id: u64,
    pub source: String,
    /// Optional Models-palette contract; browser source drops have no inferred ports.
    pub program: Option<ProgramAttachSpec>,
    pub target_path: Option<String>,
    pub x: f64,
    pub y: f64,
}

#[on_command(DropConnectionAsset)]
fn drop_asset(
    trigger: On<DropConnectionAsset>,
    mut views: ResMut<UsdCanvasState>,
    active: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
    hooks: Res<lunco_hooks::HookRegistry>,
    mut commands: Commands,
) {
    let cmd = trigger.event();
    let id = active.get().unwrap_or_else(|| OpId::new().0);
    let planned = (|| -> Result<_, String> {
        let state = state_for(&mut views, cmd.view_id)?;
        let doc = state
            .doc
            .ok_or("Choose Edit connections before adding source assets.")?;
        let edit_target = state
            .edit_target
            .clone()
            .ok_or("No writable USD edit target")?;
        if !cmd.x.is_finite()
            || !cmd.y.is_finite()
            || cmd.x.abs() > f64::from(f32::MAX)
            || cmd.y.abs() > f64::from(f32::MAX)
        {
            return Err("Drop position exceeds the canvas rendering range".into());
        }
        if cmd.source.trim().is_empty() {
            return Err("Drop source is empty".into());
        }
        let target = cmd.target_path.as_deref().unwrap_or("");
        if !target.is_empty() && !state.source_nodes.iter().any(|node| node.path == target) {
            return Err("Drop target is absent from the composed USD source".into());
        }
        let facts = HookValue::map([
            ("source", HookValue::str(&cmd.source)),
            ("scope", HookValue::str(&state.diagram_root)),
            ("target", HookValue::str(target)),
            (
                "paths",
                HookValue::Array(
                    state
                        .source_nodes
                        .iter()
                        .map(|node| HookValue::str(&node.path))
                        .collect(),
                ),
            ),
        ]);
        let context = RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(RuntimeRoute::application(RuntimeCycle::Visualization)),
            phase: RuntimePhase::Preparation,
            clock: RuntimeClock::None,
            time_seconds: None,
            delta_seconds: None,
            sequence: None,
            producer: None,
        };
        let plan = hooks
            .invoke_with_context(DROP_HOOK, &[facts], context)
            .ok_or("Diagram drop policy is unavailable")?
            .map_err(|error| error.to_string())?;
        if let Some(error) = plan.get("error").and_then(HookValue::as_str) {
            return Err(error.into());
        }
        let parent = plan
            .get("parent")
            .and_then(HookValue::as_str)
            .ok_or("Drop plan lacks parent")?;
        let name = plan
            .get("name")
            .and_then(HookValue::as_str)
            .ok_or("Drop plan lacks name")?;
        if parent != state.diagram_root && parent != target {
            return Err("Drop policy selected an unrelated parent".into());
        }
        let path = format!("{}/{}", parent.trim_end_matches('/'), name);
        if state.source_nodes.iter().any(|node| node.path == path) {
            return Err("Drop policy selected an existing prim".into());
        }
        let ops = match plan.get("kind").and_then(HookValue::as_str) {
            Some("reference") => vec![UsdOp::AddPrim {
                edit_target,
                parent_path: parent.into(),
                name: name.into(),
                type_name: None,
                reference: Some(cmd.source.clone()),
                reference_prim_path: None,
            }],
            Some("program") if !target.is_empty() && parent == target => {
                let mut spec = cmd.program.clone().unwrap_or(ProgramAttachSpec {
                    edit_target,
                    host_path: parent.into(),
                    name: name.into(),
                    source_asset: cmd.source.clone(),
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                    realtime_safe: false,
                });
                if spec.source_asset != cmd.source {
                    return Err("Program contract does not match the dropped source".into());
                }
                spec.edit_target = state
                    .edit_target
                    .clone()
                    .ok_or("No writable USD edit target")?;
                spec.host_path = parent.into();
                spec.name = name.into();
                for input in &mut spec.inputs {
                    if let Some(connection) = &mut input.connection {
                        *connection = connection.replace("{host}", parent);
                    }
                }
                for output in &mut spec.outputs {
                    for connection in &mut output.connections {
                        *connection = connection.replace("{host}", parent);
                    }
                }
                lunco_usd_core::program::program_attach_ops(&spec)?
            }
            _ => return Err("Drop policy returned an invalid attachment kind or target".into()),
        };
        state.last_error = None;
        Ok((
            lunco_usd_core::commands::ApplyUsdOps {
                doc_id: doc,
                parent_gen: Some(state.generation),
                label: "Drop source into USD diagram".into(),
                ops,
            },
            path,
            state.selected_view.clone(),
        ))
    })();
    let (apply, path, view) = match planned {
        Ok(plan) => plan,
        Err(error) => {
            warn!("[connection-drop] {error}");
            if let Ok(state) = state_for(&mut views, cmd.view_id) {
                state.last_error = Some(error.clone());
            }
            results.record(id, Err(error));
            return;
        }
    };
    results.insert(id, CommandOutcome::Pending);
    let mut forwarded = active.clone();
    if forwarded.get().is_none() {
        forwarded.set(Some(id));
    }
    let view_id = cmd.view_id;
    let position = DiagramPosition { x: cmd.x, y: cmd.y };
    let doc = apply.doc_id;
    commands.queue(move |world: &mut World| {
        // The deferred USD owner captures this command identity before applying its journal batch.
        let previous = world.remove_resource::<ActiveCommandId>();
        world.insert_resource(forwarded);
        world.trigger(apply);
        world.remove_resource::<ActiveCommandId>();
        if let Some(previous) = previous {
            world.insert_resource(previous);
        }
        world
            .resource_mut::<UsdCanvasState>()
            .placements
            .push(PendingPlacement {
                command: id,
                view_id,
                doc,
                view,
                path,
                position,
            });
    });
}

/// A dropped prim's place in its named view, held until the USD edit settles.
/// The document's owner may answer on a later update.
pub(super) struct PendingPlacement {
    command: u64,
    view_id: u64,
    doc: DocumentId,
    view: String,
    path: String,
    position: DiagramPosition,
}

fn place_settled_drops(results: Res<CommandResults>, mut views: ResMut<UsdCanvasState>) {
    let mut waiting = Vec::new();
    for placement in std::mem::take(&mut views.placements) {
        match results.get(placement.command) {
            Some(CommandOutcome::Pending) => waiting.push(placement),
            Some(CommandOutcome::Succeeded(_)) => place(&mut views, placement),
            // A refused edit added no prim; its owner reported why.
            _ => {}
        }
    }
    views.placements = waiting;
}

fn place(views: &mut UsdCanvasState, placement: PendingPlacement) {
    let Ok(state) = state_for(views, placement.view_id) else {
        return;
    };
    if state.doc != Some(placement.doc) {
        return;
    }
    let Some(host) = state.view_document.as_mut() else {
        return;
    };
    if let Err(error) = host.apply(Mutation::local(DiagramViewOp::SetPosition {
        view: placement.view,
        path: placement.path,
        position: Some(placement.position),
    })) {
        warn!("[connection-drop] layout placement rejected: {error}");
        state.last_error = Some(error.to_string());
    }
}

fn drops_pending(views: Res<UsdCanvasState>) -> bool {
    !views.placements.is_empty()
}

register_commands!(drop_asset);
pub(super) fn init(app: &mut App) {
    register_all_commands(app);
    app.add_systems(Update, place_settled_drops.run_if(drops_pending));
}

/// Rows of the browsers and files from outside, let go over the diagram. The
/// browsers drag in egui, so this runs in its pass and draws the target there.
pub fn receive_drops(
    mut contexts: bevy_egui::EguiContexts,
    diagrams: Res<lunco_ui::RuntimeUiDiagrams>,
    mut views: ResMut<UsdCanvasState>,
    viewport: Option<Res<UsdViewportState>>,
    mut commands: Commands,
) -> Result {
    if diagrams
        .view(super::USD_CANVAS_PANEL_ID.0, super::publish::DIAGRAM)
        .is_none()
    {
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?;
    let dragged = egui::DragAndDrop::has_any_payload(ctx);
    let files = ctx.input(|input| input.raw.dropped_files.clone());
    if !dragged && files.is_empty() {
        return Ok(());
    }
    let views = &mut *views;
    let state = if views.show_scene {
        Some(&mut views.scene)
    } else {
        let preview = viewport.and_then(|viewport| viewport.focused_preview_id());
        preview.and_then(|preview| views.sessions.get_mut(&preview))
    };
    let pointer = ctx.input(|input| input.pointer.latest_pos());
    let (Some(state), Some(pointer)) = (state, pointer) else {
        return Ok(());
    };
    let Some((view_id, rect)) = state.view_id().zip(state.canvas_rect) else {
        return Ok(());
    };
    if !rect.contains(Pos::new(pointer.x, pointer.y)) {
        return Ok(());
    }
    let position = state
        .canvas
        .viewport
        .screen_to_world(Pos::new(pointer.x, pointer.y), rect);
    let scene = &state.canvas.scene;
    let target = scene
        .hit_node(position, 0.0)
        .and_then(|(id, _)| scene.node(id));
    if dragged && !ctx.input(|input| input.pointer.any_released()) {
        show_target(ctx, state, target, rect);
        return Ok(());
    }
    let program = egui::DragAndDrop::payload::<ProgramAttachSpec>(ctx);
    let source = if let Some(program) = &program {
        Ok(program.source_asset.clone())
    } else if let Some(source) = egui::DragAndDrop::payload::<SourceDragPayload>(ctx) {
        match source.as_ref() {
            SourceDragPayload::Registered(source) => Ok(source.clone()),
            SourceDragPayload::Native(path) => {
                lunco_storage::file_path_to_uri(path).map_err(|error| error.to_string())
            }
        }
    } else {
        match files.as_slice() {
            [] => return Ok(()),
            [file] => {
                lunco_storage::file_path_to_uri(&file.path()).map_err(|error| error.to_string())
            }
            _ => Err("Drop one file at a time into Connections".to_owned()),
        }
    };
    let grouped = target
        .and_then(|node| node.data.downcast_ref::<super::UsdPrimNodeData>())
        .is_some_and(|data| data.group_id.is_some());
    let source = source.and_then(|source| {
        if grouped {
            return Err("Expand the group and drop onto an exact USD prim".to_owned());
        }
        Ok(source)
    });
    match source {
        Ok(source) => commands.trigger(DropConnectionAsset {
            view_id,
            source,
            program: program.map(|program| (*program).clone()),
            target_path: target.and_then(|node| node.origin.clone()),
            x: f64::from(position.x),
            y: f64::from(position.y),
        }),
        Err(error) => {
            warn!("[connection-drop] {error}");
            state.last_error = Some(error);
        }
    }
    Ok(())
}

/// Outline the card under the pointer and say what a drop there does.
fn show_target(
    ctx: &egui::Context,
    state: &UsdCanvasSessionState,
    target: Option<&lunco_canvas::Node>,
    rect: Rect,
) {
    let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("connection_drop"));
    if let Some(node) = target {
        let bounds = state.canvas.viewport.world_rect_to_screen(node.rect, rect);
        let corner = |at: Pos| egui::pos2(at.x, at.y);
        ctx.layer_painter(layer).rect_stroke(
            egui::Rect::from_min_max(corner(bounds.min), corner(bounds.max)),
            ctx.global_style().visuals.widgets.active.corner_radius,
            egui::Stroke::new(2.0, lunco_theme::active(ctx).tokens.node_border_selected),
            egui::StrokeKind::Outside,
        );
    }
    let text = if state.doc.is_some() {
        let target = target.and_then(|node| node.origin.as_deref());
        format!(
            "Target: {}\nDrop USD to add a reference; drop Modelica or Rhai onto its owning prim.",
            target.unwrap_or(&state.diagram_root)
        )
    } else {
        "Scene browsing: choose Edit connections before adding assets.".to_owned()
    };
    egui::Tooltip::always_open(
        ctx.clone(),
        layer,
        egui::Id::unique("connection_drop_text"),
        egui::PopupAnchor::Pointer,
    )
    .show(|ui| ui.label(text));
}
