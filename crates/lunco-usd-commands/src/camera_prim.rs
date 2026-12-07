//! `AddCameraPrim`: author a posed `Camera` prim under a document's default prim.

use bevy::prelude::*;
use lunco_api::executor::{DeferredCommandAppExt, PendingApiRequest};
use lunco_core::{ActiveCommandId, Command, CommandOutcome, on_command, register_commands};
use lunco_doc::DocumentId;
use lunco_doc_bevy::DocumentRegistry;
use lunco_usd_core::commands::ApplyUsdOps;
use lunco_usd_document::document::{LayerId, UsdDocument, UsdOp};
use openusd::sdf::Path as SdfPath;

/// Highest `View_N` suffix tried when no name is given.
const MAX_GENERATED_VIEWS: u32 = 999;

/// Author a `def Camera` prim with the given grid-absolute pose under the
/// document's default prim, in [`LayerId::root`], as one undo unit.
///
/// The caller supplies the pose; the window's `AddCameraHere` captures it from
/// the exposed viewport camera. An omitted name takes the first free `View_N`;
/// a name that is already a prim is rejected rather than overwritten.
#[Command(default, simulation)]
pub struct AddCameraPrim {
    /// Target USD document.
    pub doc_id: DocumentId,
    /// Prim name for the new camera. `None` picks the first free `View_N`.
    pub name: Option<String>,
    /// Grid-absolute translation in metres.
    pub translate: [f64; 3],
    /// Rotation as USD `xformOp:rotateXYZ` degrees.
    pub rotate_xyz_degrees: [f64; 3],
}

#[on_command(AddCameraPrim)]
fn on_add_camera_prim(
    trigger: On<AddCameraPrim>,
    registry: Res<DocumentRegistry<UsdDocument>>,
    active: Res<ActiveCommandId>,
    pending: Option<Res<PendingApiRequest>>,
    mut commands: Commands,
) -> Result<CommandOutcome, String> {
    let request = trigger.event();
    let host = registry
        .host(request.doc_id)
        .ok_or_else(|| format!("No USD document {:?} to author into", request.doc_id))?;
    let root = lunco_usd_bevy_stage::layer_default_prim(host.document().data())
        .map(|prim| format!("/{prim}"))
        .ok_or_else(|| {
            format!(
                "USD document {:?} has no authored default prim",
                request.doc_id
            )
        })?;
    let exists = |path: &str| {
        SdfPath::new(path).is_ok_and(|sdf| {
            host.document().data().spec(&sdf).is_some()
                || host.document().runtime_data().spec(&sdf).is_some()
        })
    };
    let name = match &request.name {
        Some(name) => name.clone(),
        None => (1..=MAX_GENERATED_VIEWS)
            .map(|n| format!("View_{n}"))
            .find(|candidate| !exists(&format!("{root}/{candidate}")))
            .ok_or_else(|| {
                format!("No free camera name up to View_{MAX_GENERATED_VIEWS} under {root}")
            })?,
    };
    let path = format!("{root}/{name}");
    if exists(&path) {
        return Err(format!(
            "A prim already exists at {path}; camera was not overwritten"
        ));
    }
    if !request
        .translate
        .iter()
        .chain(&request.rotate_xyz_degrees)
        .all(|value| value.is_finite())
    {
        return Err(format!("Camera pose for {path} is not finite"));
    }
    let apply = ApplyUsdOps {
        doc_id: request.doc_id,
        parent_gen: None,
        label: format!("Add camera {name}"),
        // `SetTranslate`/`SetRotate` synthesize `xformOpOrder` on a prim that
        // has none, which a new Camera never does.
        ops: vec![
            UsdOp::AddPrim {
                edit_target: LayerId::root(),
                parent_path: root,
                name,
                type_name: Some("Camera".to_string()),
                reference: None,
                reference_prim_path: None,
            },
            UsdOp::SetTranslate {
                edit_target: LayerId::root(),
                path: path.clone(),
                value: request.translate,
            },
            UsdOp::SetRotate {
                edit_target: LayerId::root(),
                path,
                value: request.rotate_xyz_degrees,
            },
        ],
    };
    let active = active.as_ref().clone();
    let correlation = pending
        .map(|pending| pending.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        lunco_api::executor::trigger_command_with_context(world, apply, active, correlation);
    });
    Ok(CommandOutcome::Pending)
}

register_commands!(on_add_camera_prim);

pub(crate) fn register(app: &mut App) {
    register_all_commands(app);
    app.register_deferred_command::<AddCameraPrim>();
}
