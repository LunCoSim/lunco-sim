//! Command handlers for scene-edit world manipulation.
//!
//! - `SpawnEntity` — spawn from the catalog at a world position.
//! - `MoveEntity` — teleport an entity to an absolute world position.
//! - `TransformEntity` — teleport an entity's complete pose in one command.
//!   This is the command path used by the gizmo on drag-end: swap to Kinematic,
//!   update the authoritative Transform/cell pose, and let the BigSpace/Avian
//!   adapter propagate it to coupled bodies. Lets API clients (MCP tools,
//!   automated tests) drive entity motion exactly the way a human would with
//!   the gizmo.

use avian3d::prelude::{
    AngularVelocity, CustomPositionIntegration, LinearVelocity, Position, RigidBody,
    RigidBodyDisabled, Rotation,
};
use bevy::ecs::system::SystemParam;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_api::executor::CommandReply;
use lunco_command_contracts::{Ack, OpId, Reject};
use lunco_core::CommandOutcome;
use lunco_core::DeferredCommandAppExt;
use lunco_core::{Command, SpawnEntity, on_command, register_commands};
use lunco_doc_bevy::DocumentRegistry;
use lunco_doc_bevy::{RedoDocument, UndoDocument};
use lunco_hooks::HookValue;
use lunco_scene_catalog::catalog::{SpawnAnchor, SpawnCatalog, SpawnSource, spawn_usd_entry};
use lunco_scene_command_contracts::{
    DeleteEntity, MoveEntity, SetColliderEnabled, TransformEntity,
};
use lunco_scene_selection::{SelectedEntities, SelectionIntent};
use lunco_spatial::coords::{GridPos, GridRot, MAX_SPATIAL_HIERARCHY_DEPTH};
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneRoot};
use lunco_usd_core::commands::ApplyUsdOps;
use lunco_usd_document::document::UsdDocument;
use lunco_usd_document::document::{LayerId, UsdOp};
use std::collections::{HashMap, HashSet};

/// Change the live scene selection. The one selection command for the API,
/// Rhai and tools, in Editor and runtime modes alike; the editor projects its
/// highlight and transform gizmo from the resulting [`SelectedEntities`].
#[Command(default, window)]
pub struct SelectEntities {
    /// API-stable global entity IDs from `ListEntities`. Every id must name a
    /// live entity, or the command is rejected and nothing changes.
    pub entity_ids: Vec<u64>,
    /// `Replace` (default; an empty list clears), `Extend`, `Toggle` or
    /// `Remove`.
    #[serde(default)]
    #[reflect(default)]
    pub intent: SelectionIntent,
    /// Show the editor's transform gizmo on the resulting selection.
    pub gizmo: bool,
}

#[on_command(SelectEntities)]
pub fn on_select_entities(
    trigger: On<SelectEntities>,
    registry: Res<lunco_core::GlobalEntityIndex>,
    selected: Option<ResMut<SelectedEntities>>,
    q_paths: Query<&UsdPrimPath>,
) -> Result<Ack, Reject> {
    let command = trigger.event();
    let Some(mut selected) = selected else {
        return Err(Reject::InvalidOp(
            "SELECT_ENTITIES: this host has no scene selection".to_owned(),
        ));
    };
    if command.entity_ids.is_empty() && command.intent != SelectionIntent::Replace {
        return Err(Reject::InvalidOp(format!(
            "SELECT_ENTITIES: {:?} needs at least one entity id",
            command.intent
        )));
    }
    let mut targets = Vec::with_capacity(command.entity_ids.len());
    for id in &command.entity_ids {
        let Some(target) = registry.resolve(&lunco_core::GlobalEntityId::from_raw(*id)) else {
            return Err(Reject::InvalidOp(format!(
                "SELECT_ENTITIES: no live entity has API id {id}"
            )));
        };
        targets.push(target);
    }
    selected.apply(&targets, command.intent);
    selected.gizmo = command.gizmo && !selected.entities.is_empty();
    // Stable paths let the selection survive a re-projection. They are kept
    // only when every selected entity has one, so reconciliation never drops
    // a selected entity that has no USD path.
    let paths: Option<Vec<String>> = selected
        .entities
        .iter()
        .map(|entity| q_paths.get(*entity).ok().map(|prim| prim.path.clone()))
        .collect();
    selected.stable_paths = paths.unwrap_or_default();
    Ok(Ack::new(OpId::new()))
}

/// Re-resolve stable scene selection paths after USD replaces their ECS
/// projections. The selection command owns the requested paths; this generic
/// bridge owns only the disposable entity realization.
fn reconcile_stable_scene_selection(
    mut selected: ResMut<SelectedEntities>,
    stage_revision: Res<lunco_usd_bevy_scene::UsdStageRevision>,
    prims: Res<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
) {
    if !selected.is_changed() && !stage_revision.is_changed() {
        return;
    }
    let requested = selected.stable_paths.clone();
    if requested.is_empty() {
        return;
    }
    selected.entities = requested
        .iter()
        .filter_map(|path| prims.at_path(path).min())
        .collect();
}

/// Release an admitted physics joint through its solver-safe retirement owner.
#[Command(reflect_default, simulation)]
pub struct DetachJoint {
    /// The joint's stable entity identity.
    pub target: Entity,
    /// Interactive (default) releases the live joint. Persistent edits its owning USD document.
    #[serde(default)]
    pub intent: lunco_core::EditIntent,
}

impl Default for DetachJoint {
    fn default() -> Self {
        Self {
            target: Entity::PLACEHOLDER,
            intent: lunco_core::EditIntent::Interactive,
        }
    }
}

#[on_command(DetachJoint)]
pub fn on_detach_joint(
    trigger: On<DetachJoint>,
    mut commands: Commands,
    joints: Query<(
        &lunco_physics::PhysicsJointLink,
        Has<lunco_physics::PhysicsJointDetachRequested>,
    )>,
    removal: PrimRemoval,
    reply: CommandReply,
) -> Result<CommandOutcome, Reject> {
    let cmd = trigger.event();
    let (link, requested) = joints.get(cmd.target).map_err(|_| {
        Reject::InvalidOp(format!(
            "target {:?} is not an admitted physics joint",
            cmd.target
        ))
    })?;
    if requested {
        return Err(Reject::InvalidOp(format!(
            "joint {:?} already has a pending detach",
            cmd.target
        )));
    }
    removal.guard_mount(cmd.target)?;
    if cmd.intent.is_persistent() {
        let edit = removal.plan(cmd.target, "Detach joint")?;
        return Ok(reply.forward(&mut commands, edit));
    }
    commands
        .entity(cmd.target)
        .try_insert(lunco_physics::PhysicsJointDetachRequested);
    if let Ok(prim) = removal.prims.get(cmd.target) {
        let path = prim.path.clone();
        let endpoints = [link.body0, link.body1];
        commands.queue(move |world: &mut World| {
            for body in endpoints {
                if let Ok(mut entity) = world.get_entity_mut(body) {
                    entity
                        .entry::<lunco_physics::PhysicsJointDetachSet>()
                        .or_default()
                        .into_mut()
                        .record(path.clone());
                }
            }
        });
    }
    Ok(reply.complete(&mut commands, Ack::default()))
}

/// Lower one document-backed spawn into the single USD mutation that owns its
/// live entity, journal entry, reload behaviour, and network propagation.
fn runtime_spawn_ops(
    entry_id: &str,
    asset_path: &str,
    parent_path: &str,
    position: DVec3,
    rotation: DQuat,
) -> (String, Vec<UsdOp>) {
    let stem: String = entry_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    // OpIds are process-unique, JS-safe and already the identity source for
    // document mutations. Unlike a Local<u32>, this cannot collide with a
    // restored runtime-layer spawn after reload.
    let name = format!("{stem}_{}", lunco_command_contracts::OpId::new());
    let parent_path = parent_path.trim_end_matches('/');
    let parent_path = if parent_path.is_empty() {
        "/".to_string()
    } else {
        parent_path.to_string()
    };
    let prim_path = if parent_path == "/" {
        format!("/{name}")
    } else {
        format!("{parent_path}/{name}")
    };
    let ops = vec![
        UsdOp::AddPrim {
            edit_target: LayerId::runtime(),
            parent_path,
            name,
            // A catalog reference is mounted on an Xform instance root. Keep
            // that authored root type in the runtime layer so the referenced
            // root's applied schemas compose onto the same prim; a bare
            // references arc only contributes the child namespace in the
            // live stage and leaves the body root typeless.
            type_name: Some("Xform".to_string()),
            // The runtime layer is authored under the mounted scene. A bare
            // library path would therefore resolve relative to that scene
            // (for example `scenes/tests/structures/...`) instead of the
            // engine asset source. Keep the USD reference source-qualified at
            // the ownership boundary; the catalog remains free to expose its
            // discovery spelling to UI consumers.
            reference: Some(lunco_assets_core::engine_asset_uri(asset_path)),
            reference_prim_path: None,
        },
        UsdOp::SetAttribute {
            edit_target: LayerId::runtime(),
            path: prim_path.clone(),
            name: "lunco:catalogId".to_string(),
            type_name: "string".to_string(),
            value: entry_id.to_string(),
        },
        UsdOp::SetTranslate {
            edit_target: LayerId::runtime(),
            path: prim_path.clone(),
            value: position.to_array(),
        },
        UsdOp::SetRotate {
            edit_target: LayerId::runtime(),
            path: prim_path.clone(),
            value: lunco_usd_document::document::usd_rotate_xyz_degrees(rotation),
        },
    ];
    (prim_path, ops)
}

#[derive(SystemParam)]
struct SpawnCommandAdmission<'w, 's> {
    catalog: Res<'w, SpawnCatalog>,
    active_frame: Res<'w, lunco_spatial::ActivePhysicsFrame>,
    q_scene_root: Query<'w, 's, (Entity, &'static UsdPrimPath), With<UsdSceneRoot>>,
    q_grids: Query<'w, 's, &'static Grid>,
    poses: lunco_physics::SimulationPoseQuery<'w, 's>,
    q_ids: Query<'w, 's, &'static lunco_core::GlobalEntityId>,
    entity_registry: Res<'w, lunco_core::GlobalEntityIndex>,
    role: Res<'w, lunco_core_session::NetworkRole>,
    backed: Res<'w, lunco_usd_bevy_twin::DocBackedTwinScenes>,
    documents: Option<Res<'w, DocumentRegistry<UsdDocument>>>,
    active_command: Res<'w, lunco_core::ActiveCommandId>,
    scene: Option<Res<'w, lunco_core::SceneTransitionCoordinator>>,
    tick: Option<Res<'w, lunco_core_runtime::SimTick>>,
    order: ResMut<'w, lunco_control_core::SimulationInputOrderAllocator>,
    pending: ResMut<'w, lunco_core_session::PendingSessionInputs>,
}

#[on_command(SpawnEntity)]
pub fn on_spawn_entity_command(
    trigger: On<SpawnEntity>,
    mut commands: Commands,
    mut admission: SpawnCommandAdmission,
    reply: CommandReply,
) -> Result<CommandOutcome, Reject> {
    let cmd = trigger.event();
    let _span =
        bevy::log::info_span!("scene_spawn_entity_command", entry_id = %cmd.entry_id).entered();

    // On a pure client, spawning is the host's job: the command is captured and
    // sent to the host, which spawns the authoritative rover and replicates it
    // back (arriving via `apply_replicated_spawns`). Don't spawn locally, or the
    // client would get a duplicate with no server identity.
    if matches!(*admission.role, lunco_core_session::NetworkRole::Client) {
        return Ok(reply.complete(&mut commands, Ack::new(OpId::new())));
    }

    let entry = match admission.catalog.get(&cmd.entry_id) {
        Some(e) => e,
        None => {
            return Err(Reject::InvalidOp(format!(
                "SPAWN_ENTITY: unknown entry '{}'",
                cmd.entry_id
            )));
        }
    };

    if admission.q_grids.get(admission.active_frame.0).is_err() {
        return Err(Reject::InvalidOp(format!(
            "SPAWN_ENTITY: active physics frame {:?} is not a BigSpace Grid",
            admission.active_frame.0
        )));
    }
    let Ok((scene_root, scene_root_prim)) = admission.q_scene_root.single() else {
        return Err(Reject::InvalidOp(format!(
            "SPAWN_ENTITY: expected one mounted scene root for '{}'",
            cmd.entry_id
        )));
    };
    let scene_root_gid = admission.q_ids.get(scene_root).copied().map_err(|_| {
        Reject::InvalidOp(
            "SPAWN_ENTITY: mounted scene root has no stable GlobalEntityId".to_owned(),
        )
    })?;
    let active_frame_gid = admission
        .q_ids
        .get(admission.active_frame.0)
        .copied()
        .map_err(|_| {
            Reject::InvalidOp(
                "SPAWN_ENTITY: active physics frame has no stable GlobalEntityId".to_owned(),
            )
        })?;

    // The public command is expressed in the semantic active physics frame.
    // Convert once to the mounted scene root's local frame, which is the actual
    // parent used by both authored and runtime top-level prims. This handles the
    // ordinary world-grid scene root and the site root that is itself promoted
    // to the rotating ENU Grid with the same formula.
    let requested_position = DVec3::from_array(cmd.position);
    let requested_rotation = cmd
        .rotation
        .map(DQuat::from_array)
        .unwrap_or(DQuat::IDENTITY)
        .normalize();
    let Some((position, rotation)) = admission.poses.to_local(
        scene_root,
        GridPos(requested_position),
        GridRot(requested_rotation),
    ) else {
        return Err(Reject::InvalidOp(format!(
            "SPAWN_ENTITY: scene root {scene_root:?} is not attached to active frame {:?}",
            admission.active_frame.0
        )));
    };
    if !position.is_finite() || !rotation.is_finite() {
        return Err(Reject::InvalidOp(format!(
            "SPAWN_ENTITY: non-finite pose for '{}'",
            cmd.entry_id
        )));
    }
    if admission.q_grids.get(scene_root).is_err() {
        return Err(Reject::InvalidOp(format!(
            "SPAWN_ENTITY: scene root {scene_root:?} is not a BigSpace Grid"
        )));
    }

    // Explicit authoring uses the document transaction. Live spawns use the
    // ordered runtime admission boundary even in a document-backed scene.
    if cmd.intent.is_persistent() {
        let doc = lunco_usd_bevy_twin::scene_document_for(
            &admission.backed,
            scene_root_prim.stage_handle.id(),
        )
        .ok_or_else(|| {
            Reject::InvalidOp("Persistent spawn requires a document-backed scene".into())
        })?;
        let generation = admission
            .documents
            .as_deref()
            .and_then(|docs| docs.host(doc))
            .ok_or_else(|| Reject::InvalidOp("Spawn document is closed".into()))?
            .generation();
        if admission
            .backed
            .applied_stage_generation(doc, scene_root_prim.stage_handle.id())
            != Some(generation)
        {
            return Err(Reject::InvalidOp(
                "Spawn requires the current mounted document revision".into(),
            ));
        }
        let SpawnSource::UsdFile {
            source_uri: asset_path,
            ..
        } = &entry.source;
        let (prim_path, ops) = runtime_spawn_ops(
            &cmd.entry_id,
            asset_path,
            &scene_root_prim.path,
            position,
            rotation,
        );
        info!("SPAWN_ENTITY: authoring {} at {:?}", prim_path, position);
        return Ok(reply.forward(
            &mut commands,
            ApplyUsdOps {
                doc_id: doc,
                parent_gen: Some(generation),
                label: format!("Spawn {}", entry.display_name),
                ops,
            },
        ));
    }

    let producer = lunco_core_session::SessionInputProducer::from_command_origin(
        admission.active_command.origin(),
        cmd.producer_id,
        "SpawnEntity",
    )
    .map_err(Reject::InvalidOp)?;
    let scene_generation = admission
        .scene
        .as_deref()
        .and_then(lunco_core::SceneTransitionCoordinator::completed_generation)
        .ok_or_else(|| {
            Reject::InvalidOp(
                "SPAWN_ENTITY: runtime admission requires a committed scene generation".to_owned(),
            )
        })?;
    let effective_tick = admission
        .tick
        .as_deref()
        .map(|tick| tick.0)
        .ok_or_else(|| {
            Reject::InvalidOp("SPAWN_ENTITY: runtime admission requires SimTick".to_owned())
        })?
        .checked_add(1)
        .ok_or_else(|| {
            Reject::InvalidOp("SPAWN_ENTITY: effective simulation tick exhausted".to_owned())
        })?;
    let correlation_id = admission
        .active_command
        .get()
        .unwrap_or_else(|| OpId::new().0);
    if correlation_id == 0 {
        return Err(Reject::InvalidOp(
            "SPAWN_ENTITY: command correlation id must be nonzero".to_owned(),
        ));
    }
    let spawned_root = admission
        .pending
        .reserve_runtime_spawn_root_id(|candidate| {
            admission.entity_registry.resolve(&candidate).is_some()
        })
        .map_err(Reject::InvalidOp)?;
    let input_admission = admission
        .pending
        .admit(
            &mut admission.order,
            producer,
            scene_root_gid,
            scene_generation,
            effective_tick,
            lunco_core_session::SessionInputPayload::RuntimeSpawn {
                entry_id: cmd.entry_id.clone(),
                active_frame: active_frame_gid,
                requested_position: cmd.position,
                requested_rotation: cmd.rotation,
                correlation_id,
                spawned_root,
            },
            admission.active_command.origin(),
        )
        .map_err(Reject::InvalidOp)?;

    Ok(reply.complete(
        &mut commands,
        Ack::with_data(
            OpId::new(),
            HookValue::map([
                ("entry_id", HookValue::str(cmd.entry_id.clone())),
                ("correlation_id", HookValue::UInt(correlation_id)),
                ("producer_kind", HookValue::str(producer.kind())),
                (
                    "producer_id",
                    producer
                        .stable_id()
                        .map_or(HookValue::Unit, HookValue::UInt),
                ),
                (
                    "admission",
                    HookValue::map([
                        (
                            "scene_generation",
                            HookValue::UInt(input_admission.scene_generation),
                        ),
                        (
                            "effective_tick",
                            HookValue::UInt(input_admission.effective_tick),
                        ),
                        ("sequence", HookValue::UInt(input_admission.sequence)),
                        ("scene_root_gid", HookValue::UInt(scene_root_gid.get())),
                        ("active_frame_gid", HookValue::UInt(active_frame_gid.get())),
                        ("spawned_root_gid", HookValue::UInt(spawned_root.get())),
                    ]),
                ),
            ]),
        ),
    ))
}

/// Apply an admitted runtime spawn at its assigned fixed tick. The
/// session coordinator has already revalidated the scene-root target and the
/// referenced active-frame identity; this owner checks its spatial/catalog
/// contracts, creates the root, and attaches the reserved identity before the
/// next identity-admission pass.
fn commit_runtime_spawn(
    trigger: On<lunco_core_session::SessionInputCommit>,
    mut commands: Commands,
    catalog: Res<SpawnCatalog>,
    asset_server: Res<AssetServer>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    role: Res<lunco_core_session::NetworkRole>,
    entity_registry: Res<lunco_core::GlobalEntityIndex>,
    q_scene_root: Query<(), (With<UsdSceneRoot>, With<UsdPrimPath>)>,
    q_ids: Query<&lunco_core::GlobalEntityId>,
    q_grids: Query<&Grid>,
    poses: lunco_physics::SimulationPoseQuery,
) {
    let record = trigger.event().record();
    let lunco_core_session::SessionInputPayload::RuntimeSpawn {
        entry_id,
        active_frame: frame_gid,
        requested_position,
        requested_rotation,
        correlation_id,
        spawned_root,
    } = &record.payload
    else {
        return;
    };
    let _span = bevy::log::info_span!(
        "scene_runtime_spawn_commit",
        entry_id = %entry_id,
        spawned_root_gid = spawned_root.get(),
    )
    .entered();

    let reject = |commands: &mut Commands, message: String| {
        commands.trigger(lunco_core::RuntimeError {
            name: "runtime-spawn-commit".to_owned(),
            message,
        });
    };

    if !role.is_authoritative() {
        reject(
            &mut commands,
            "runtime spawn reached a non-authoritative session".to_owned(),
        );
        return;
    }
    if entity_registry.resolve(spawned_root).is_some() {
        reject(
            &mut commands,
            format!("reserved runtime spawn identity {spawned_root} is already live"),
        );
        return;
    }
    let scene_root = trigger.event().target();
    if q_scene_root.get(scene_root).is_err() {
        reject(
            &mut commands,
            format!(
                "runtime spawn target {} is no longer the admitted USD scene root",
                record.target
            ),
        );
        return;
    }
    if q_ids.get(scene_root).ok().copied() != Some(record.target) {
        reject(
            &mut commands,
            "runtime spawn scene root identity changed before commit".to_owned(),
        );
        return;
    }
    if q_ids.get(active_frame.0).ok().copied() != Some(*frame_gid) {
        reject(
            &mut commands,
            format!(
                "runtime spawn active physics frame no longer matches admitted identity {frame_gid}"
            ),
        );
        return;
    }
    if q_grids.get(active_frame.0).is_err() {
        reject(
            &mut commands,
            "runtime spawn active physics frame is not a BigSpace Grid".to_owned(),
        );
        return;
    }
    let Some(entry) = catalog.get(entry_id) else {
        reject(
            &mut commands,
            format!("runtime spawn catalog entry '{entry_id}' is no longer available"),
        );
        return;
    };

    let requested_position = DVec3::from_array(*requested_position);
    let requested_rotation = requested_rotation
        .map(DQuat::from_array)
        .unwrap_or(DQuat::IDENTITY)
        .normalize();
    if !requested_position.is_finite() || !requested_rotation.is_finite() {
        reject(
            &mut commands,
            format!("runtime spawn '{entry_id}' has a non-finite admitted pose"),
        );
        return;
    }
    let Some((position, rotation)) = poses.to_local(
        scene_root,
        GridPos(requested_position),
        GridRot(requested_rotation),
    ) else {
        reject(
            &mut commands,
            format!(
                "runtime spawn scene root {scene_root:?} is not attached to active frame {:?}",
                active_frame.0
            ),
        );
        return;
    };
    if !position.is_finite() || !rotation.is_finite() {
        reject(
            &mut commands,
            format!("runtime spawn '{entry_id}' resolved to a non-finite pose"),
        );
        return;
    }
    let Ok(scene_grid) = q_grids.get(scene_root) else {
        reject(
            &mut commands,
            "runtime spawn scene root is not a BigSpace Grid".to_owned(),
        );
        return;
    };
    let (spawn_cell, spawn_local_position) = scene_grid.translation_to_grid(position);
    let result = spawn_usd_entry(
        &mut commands,
        &asset_server,
        entry,
        spawn_cell,
        spawn_local_position,
        rotation.as_quat(),
        SpawnAnchor::scene_root(scene_root),
    );
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            reject(&mut commands, error);
            return;
        }
    };
    commands.entity(result.root_entity).insert((
        *spawned_root,
        lunco_spatial::ExactTranslation(position),
        lunco_core_session::NetReplicate,
        lunco_core_session::NetSpawn {
            entry_id: entry_id.clone(),
            position: requested_position,
            rotation: requested_rotation,
        },
    ));
    info!(
        entry_id,
        correlation_id,
        effective_tick = record.effective_tick,
        sequence = record.sequence,
        spawned_root_gid = spawned_root.get(),
        "SPAWN_ENTITY: committed admitted runtime spawn"
    );
}

/// Client: instantiate rovers the host has replicated to us (M1 content
/// reconstruction — geometry loads locally, pinned to the host-allocated id).
/// No-op on host/standalone (queue stays empty).
pub fn apply_replicated_spawns(
    mut pending: ResMut<lunco_core_session::PendingReplicatedSpawns>,
    connection: Res<lunco_core_session::ClientConnection>,
    role: Res<lunco_core_session::NetworkRole>,
    scene: Res<lunco_core_session::ReplicatedScene>,
    mut commands: Commands,
    catalog: Res<SpawnCatalog>,
    asset_server: Res<AssetServer>,
    active_frame: Res<lunco_spatial::ActivePhysicsFrame>,
    q_scene_root: Query<(Entity, &UsdPrimPath), With<UsdSceneRoot>>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform)>,
    diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
) {
    if *role != lunco_core_session::NetworkRole::Client || connection.0.is_none() {
        pending.clear();
        return;
    }
    let Some(connection) = connection.0 else {
        return;
    };
    pending.retain_connection(connection);
    let Some(owner) = scene
        .0
        .as_ref()
        .filter(|owner| owner.connection == connection)
    else {
        return;
    };
    if pending.is_empty() {
        return;
    }
    // Wait until the scene anchor exists (scene still loading) — keep the queue.
    // It is the only legal anchor, so there is nothing to do without it.
    let root_count = q_scene_root.iter().count();
    let Some((scene_root, prim)) = q_scene_root.single().ok() else {
        if let Some(mut diagnostics) = diagnostics {
            if root_count > 1 {
                diagnostics.replace_producer(
                    "scene-spawn",
                    [lunco_core::RuntimeDiagnostic {
                        code: "scene-spawn".to_string(),
                        severity: lunco_core::DiagnosticSeverity::Error,
                        producer: "scene-spawn".to_string(),
                        subject: "UsdSceneRoot".to_string(),
                        message: format!(
                            "replicated spawn requires exactly one UsdSceneRoot, found {root_count}"
                        ),
                    }],
                );
            } else {
                diagnostics.replace_producer("scene-spawn", std::iter::empty());
            }
        }
        return;
    };
    let matches_mount = asset_server
        .get_path(prim.stage_handle.id())
        .is_some_and(|path| {
            let uri = lunco_assets_core::asset_path::anchor_of(&path);
            lunco_assets_core::parse_twin_uri(&uri)
                .is_some_and(|(authority, _)| authority == owner.authority)
        });
    if !matches_mount {
        return;
    }
    if let Some(mut diagnostics) = diagnostics {
        diagnostics.replace_producer("scene-spawn", std::iter::empty());
    }
    // Drain in place — the loop body touches only `commands`/`catalog`/
    // `asset_server`, never `pending`.
    for job in pending.drain_for(owner) {
        let Some(entry) = catalog.get(&job.entry_id) else {
            warn!("REPL_SPAWN: unknown entry '{}'", job.entry_id);
            continue;
        };
        let Some((cell, local_position, local_rotation)) =
            lunco_spatial::coords::pose_in_grid_to_child_storage(
                job.position,
                job.rotation,
                scene_root,
                active_frame.0,
                &q_parents,
                &q_grids,
                &q_spatial,
            )
        else {
            warn!(
                ?scene_root,
                active_frame = ?active_frame.0,
                "REPL_SPAWN: cannot express replicated pose in the scene-root Grid"
            );
            continue;
        };
        let result = spawn_usd_entry(
            &mut commands,
            &asset_server,
            entry,
            cell,
            local_position,
            local_rotation.as_quat(),
            SpawnAnchor::scene_root(scene_root),
        );
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                lunco_core::trigger_runtime_error(
                    &mut commands,
                    "scene-spawn-asset-invalid",
                    error,
                );
                continue;
            }
        };
        // Pin the host id; the shared constructor already suppresses content
        // identity and marks the instance root. Forced Kinematic by
        // `force_kinematic_proxies` so snapshots drive it.
        commands.entity(result.root_entity).try_insert((
            lunco_core::GlobalEntityId::from_raw(job.gid),
            lunco_core_session::NetReplicate,
        ));
    }
}

/// Maximum one-command displacement for a physics body.
///
/// `MoveEntity` and `TransformEntity` are the scene-edit commit verbs, so an
/// input discontinuity must not turn one frame of pointer movement into a
/// kilometre-scale teleport. Large deliberate teleports remain available for
/// non-physics scene entities; dynamic and kinematic bodies use the authored
/// scene bounds and this local continuity guard.
pub const MAX_MOVE_ENTITY_DISPLACEMENT: f64 = 500.0;

/// Return the shortest angular displacement from `previous` to `target`.
///
/// Kinematic bodies expose angular velocity to Avian in the same active physics
/// frame as their rotation. A complete pose edit therefore needs the rotational
/// counterpart to the linear one-tick pulse used by [`MoveEntity`].
fn shortest_angular_delta(previous: DQuat, target: DQuat) -> DVec3 {
    let mut delta = target.normalize() * previous.normalize().inverse();
    // `q` and `-q` represent the same orientation. Keep the pulse on the
    // shortest arc so a sign-only wire difference cannot request a full turn.
    if delta.w < 0.0 {
        delta = -delta;
    }
    delta.to_scaled_axis()
}

/// Observer for `MoveEntity`.
#[on_command(MoveEntity)]
pub(crate) fn on_move_entity_command(
    trigger: On<MoveEntity>,
    registry: Res<lunco_core::GlobalEntityIndex>,
    preparation: RuntimePosePreparation,
    persistence: TransformPersistence,
    mut commands: Commands,
    reply: CommandReply,
) -> Result<CommandOutcome, Reject> {
    let cmd = trigger.event();
    let target = registry
        .resolve(&lunco_core::GlobalEntityId::from_raw(cmd.entity_id))
        .ok_or_else(|| Reject::InvalidOp("unknown scene entity".into()))?;
    dispatch_pose(
        RuntimePoseInput {
            target,
            translation: Some(cmd.translation),
            rotation: None,
            cut: false,
            local: false,
            leaves_physics: false,
        },
        cmd.intent,
        "Move entity",
        &preparation,
        &persistence,
        &mut commands,
        &reply,
    )
}

/// Set an entity's world ORIENTATION — the rotational twin of [`MoveEntity`].
///
/// Reachable as `cmd("RotateEntity", #{entity_id, rotation: [x, y, z, w]})`, or
/// `set_world_rotation(id, q)` from the rhai prelude. The quaternion is the same
/// `[x, y, z, w]` form `world_rotation(id)` returns and `qrot` consumes, so a
/// script can read an orientation, transform it, and write it back without ever
/// converting representation.
///
/// The public quaternion is expressed in [`lunco_spatial::ActivePhysicsFrame`], the
/// same semantic frame as `MoveEntity`. Rotation is not frame-invariant: a
/// rotating body Grid and a rotated assembly parent both change the local
/// quaternion that must be stored on the entity. The observer performs that
/// hierarchy conversion once, against the pose physics holds
/// (`SimulationPoseQuery`), so the value `world_rotation(id)` returns writes
/// back unchanged from any schedule. To turn a mounted part relative to its
/// parent, use [`RotateEntityLocal`].
///
/// `lunco_usd_avian_core::PhysicsBridgeSystems::Read` derives the physics pose
/// from the external `Transform` write and carries it to jointed descendants.
/// A body therefore receives both pose channels from its physics pose, and the
/// same pose is published to `Position`/`Rotation` with the write so later
/// commands in the frame compose with it. The body is pinned Kinematic for the
/// move, as `MoveEntity` does, so the solver treats the new pose as
/// authoritative rather than fighting it. When `AngularVelocity` is present,
/// the live handler also publishes a bounded one-tick angular pulse so jointed
/// bodies receive the rotation; cleanup clears it after the physics step.
#[Command(default, simulation)]
pub struct RotateEntity {
    /// API-stable global entity ID from `ListEntities`, resolved to the live
    /// Bevy entity by `GlobalEntityIndex`.
    pub entity_id: u64,
    /// Target world orientation as `[x, y, z, w]`. Normalised on arrival — a
    /// quaternion that has been interpolated or sampled is unit only to float
    /// tolerance, and refusing it would make this fail for poses that are
    /// perfectly usable. A degenerate (near-zero) quaternion IS refused: it
    /// names no orientation, and silently substituting identity would spin the
    /// body to an attitude the caller never asked for.
    pub rotation: [f64; 4],
    /// Live by default; Persistent explicitly authors the accepted rotation.
    #[serde(default)]
    #[reflect(default)]
    pub intent: lunco_core::EditIntent,
}

/// Observer for `RotateEntity`.
#[on_command(RotateEntity)]
pub(crate) fn on_rotate_entity_command(
    trigger: On<RotateEntity>,
    registry: Res<lunco_core::GlobalEntityIndex>,
    preparation: RuntimePosePreparation,
    persistence: TransformPersistence,
    mut commands: Commands,
    reply: CommandReply,
) -> Result<CommandOutcome, Reject> {
    let cmd = trigger.event();
    let target = registry
        .resolve(&lunco_core::GlobalEntityId::from_raw(cmd.entity_id))
        .ok_or_else(|| Reject::InvalidOp("unknown scene entity".into()))?;
    dispatch_pose(
        RuntimePoseInput {
            target,
            translation: None,
            rotation: Some(cmd.rotation),
            cut: false,
            local: false,
            leaves_physics: false,
        },
        cmd.intent,
        "Rotate entity",
        &preparation,
        &persistence,
        &mut commands,
        &reply,
    )
}

/// Set an entity's ORIENTATION relative to its parent: a gimbal, a propeller,
/// a dish or any other mounted part.
///
/// Reachable as `cmd("RotateEntityLocal", #{entity_id, rotation: [x, y, z, w]})`,
/// or `set_local_rotation(id, q)` from the rhai prelude. It reads no pose, so it
/// is exact on a moving parent and safe to call every drawn frame. Physics
/// bodies are refused: their orientation belongs to [`RotateEntity`].
/// Runtime presentation only; authored rotations are USD edits.
#[Command(default, simulation)]
pub struct RotateEntityLocal {
    /// API-stable global entity ID from `ListEntities`.
    pub entity_id: u64,
    /// Parent-relative orientation as `[x, y, z, w]`, normalised on arrival.
    pub rotation: [f64; 4],
}

#[on_command(RotateEntityLocal)]
pub(crate) fn on_rotate_entity_local_command(
    trigger: On<RotateEntityLocal>,
    registry: Res<lunco_core::GlobalEntityIndex>,
    mut commands: Commands,
    reply: CommandReply,
) -> Result<CommandOutcome, Reject> {
    let cmd = trigger.event();
    let target = registry
        .resolve(&lunco_core::GlobalEntityId::from_raw(cmd.entity_id))
        .ok_or_else(|| Reject::InvalidOp("unknown scene entity".into()))?;
    let rotation = checked_rotation(cmd.rotation)
        .ok_or_else(|| Reject::InvalidOp("rotation must be finite and nondegenerate".into()))?
        .as_quat();
    // Queued so it stays ordered with the other pose commands.
    Ok(reply.queue(&mut commands, move |world| {
        let mut entity = world
            .get_entity_mut(target)
            .map_err(|_| "rotation target is no longer live".to_string())?;
        if entity.contains::<RigidBody>() {
            return Err(format!(
                "{target:?} is a physics body; its orientation belongs to RotateEntity"
            ));
        }
        if entity.contains::<crate::runtime_markers::RuntimeMarkerPart>() {
            return Err("Runtime marker pose belongs to SetRuntimeMarker".into());
        }
        let mut transform = entity
            .get_mut::<Transform>()
            .ok_or_else(|| format!("{target:?} has no transform"))?;
        if transform.rotation != rotation {
            transform.rotation = rotation;
            world.trigger(RuntimePoseApplied {
                target,
                position: None,
                rotation: Some(rotation),
                cut: false,
            });
        }
        Ok(Ack::default())
    }))
}

/// A caller's quaternion as a unit rotation; `None` when it names none.
fn checked_rotation(rotation: [f64; 4]) -> Option<DQuat> {
    let rotation = DQuat::from_array(rotation);
    let norm = rotation.length_squared();
    (rotation.is_finite() && norm.is_finite() && norm >= 1.0e-12).then(|| rotation.normalize())
}

/// Authored destination for the complete pose command. The live handler owns
/// validation and is the only producer of the corresponding journal operation.
#[derive(SystemParam)]
pub struct TransformPersistence<'w, 's> {
    usd_registry: Option<Res<'w, DocumentRegistry<UsdDocument>>>,
    backed: Option<Res<'w, lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    canonical: Option<NonSend<'w, lunco_usd_bevy_stage::canonical::CanonicalStages>>,
    usd_assets: Option<Res<'w, Assets<lunco_usd_bevy_stage::UsdStageAsset>>>,
    animation: Query<'w, 's, &'static lunco_usd_bevy_scene::UsdAnimated>,
    q_prim: Query<'w, 's, &'static UsdPrimPath>,
}

impl TransformPersistence<'_, '_> {
    fn plan(
        &self,
        entity: Entity,
        intent: lunco_core::EditIntent,
        translation: Option<DVec3>,
        rotation: Option<DQuat>,
        label: &str,
    ) -> Result<Option<ApplyUsdOps>, Reject> {
        if !intent.is_persistent() {
            return Ok(None);
        }
        let (doc, path) = self.target(entity).ok_or_else(|| {
            Reject::InvalidOp("Persistent pose edit requires an authorable USD prim".into())
        })?;
        let host = self
            .usd_registry
            .as_ref()
            .and_then(|r| r.host(doc))
            .ok_or_else(|| Reject::InvalidOp("Pose document is closed".into()))?;
        let stage_id = self
            .q_prim
            .get(entity)
            .map_err(|e| Reject::InvalidOp(e.to_string()))?
            .stage_handle
            .id();
        let stages = self
            .canonical
            .as_deref()
            .ok_or_else(|| Reject::InvalidOp("USD projection registry is unavailable".into()))?;
        let asset = self
            .usd_assets
            .as_deref()
            .and_then(|assets| assets.get(stage_id))
            .ok_or_else(|| Reject::InvalidOp("USD stage asset is unavailable".into()))?;
        let (reader, _) = stages.reader_for_composed_query(
            stage_id,
            asset,
            lunco_usd_bevy_stage::canonical::ComposedReadRequirement::Native,
        );
        let time_code = self
            .animation
            .get(entity)
            .map_or(0.0, |animation| animation.pose_time_code);
        let ops = lunco_scene_authoring::local_pose::local_pose_ops(
            &reader,
            &LayerId::runtime(),
            &path,
            time_code,
            translation,
            rotation,
            None,
        )
        .map_err(Reject::InvalidOp)?;
        Ok(Some(ApplyUsdOps {
            doc_id: doc,
            parent_gen: Some(host.generation()),
            label: label.into(),
            ops,
        }))
    }
    fn target(&self, entity: Entity) -> Option<(lunco_doc::DocumentId, String)> {
        lunco_scene_authoring::doc_resolve::authorable_prim(
            entity,
            &self.q_prim,
            self.usd_registry.as_deref()?,
            self.backed.as_deref(),
            self.canonical.as_deref(),
            self.usd_assets.as_deref(),
        )
    }
}

/// Convert an accepted f64 parent-local position at the native storage boundary.
pub(super) fn checked_pose_storage(
    grid: Option<&Grid>,
    local_position: DVec3,
) -> Result<(Option<CellCoord>, Vec3), Reject> {
    if !local_position.is_finite() {
        return Err(Reject::InvalidOp(
            "parent-local translation must be finite".into(),
        ));
    }
    let (new_cell, new_translation) = if let Some(grid) = grid {
        let (cell, translation) = grid.translation_to_grid(local_position);
        // BigSpace's integer cell conversion saturates out-of-range input.
        // Reject rather than publishing a pose in another cell.
        let restored = grid.cell_to_float(&cell) + translation.as_dvec3();
        let tolerance = f64::from(f32::EPSILON) * translation.abs().max_element().max(1.0) as f64
            + f64::EPSILON * local_position.abs().max_element();
        if (restored - local_position).abs().max_element() > tolerance {
            return Err(Reject::InvalidOp(
                "translation exceeds the grid cell range".into(),
            ));
        }
        (Some(cell), translation)
    } else {
        (None, local_position.as_vec3())
    };
    // This is the native Transform representation boundary. The journal
    // below uses the original f64 pose, not the narrowed local storage.
    if !new_translation.is_finite() {
        return Err(Reject::InvalidOp(
            "translation exceeds native transform range".into(),
        ));
    }
    Ok((new_cell, new_translation))
}

#[derive(Clone, Copy)]
struct RuntimePoseInput {
    target: Entity,
    translation: Option<[f64; 3]>,
    rotation: Option<[f64; 4]>,
    /// No movement from the old pose is drawn.
    cut: bool,
    /// The pose is given in the axes of the target's parent.
    local: bool,
    /// The same command takes the body out of physics before it is placed.
    leaves_physics: bool,
}

/// Active-frame pose of a target before and after the command that moves it.
/// Everything below the target moves with it, so a later target of the same
/// command composes with `to`.
#[derive(Clone, Copy)]
struct PlannedMove {
    from: (DVec3, DQuat),
    to: (DVec3, DQuat),
}

/// A validated live pose in native storage coordinates, shared by single and
/// compound runtime commands. Preparation never changes world state.
pub(crate) struct PreparedRuntimePose {
    target: Entity,
    /// Requested channels in parent-local f64, for persistent authoring.
    local_position: Option<DVec3>,
    local_rotation: Option<DQuat>,
    /// Channels written to `Transform`. A physics body writes both.
    translation: Option<Vec3>,
    rotation: Option<Quat>,
    /// The f64 parent-local position `translation` and `cell` round.
    exact_translation: Option<DVec3>,
    /// The body's active-frame pose after this write.
    native_pose: Option<(GridPos, GridRot)>,
    old_cell: Option<CellCoord>,
    cell: Option<CellCoord>,
    linear_velocity: Option<Vec3>,
    angular_velocity: Option<Vec3>,
    kinematic: Option<JustMovedKinematic>,
    /// The target is a static body in physics. It keeps its kind, and a move
    /// drops the contacts of its old place.
    fixed: bool,
    /// No movement from the old pose is drawn.
    cut: bool,
}

#[derive(SystemParam)]
pub(crate) struct RuntimePosePreparation<'w, 's> {
    time: Res<'w, Time>,
    active_frame: Res<'w, lunco_spatial::ActivePhysicsFrame>,
    poses: lunco_physics::SimulationPoseQuery<'w, 's>,
    spatial: Query<'w, 's, (Option<&'static CellCoord>, &'static Transform)>,
    parents: Query<'w, 's, &'static ChildOf>,
    grids: Query<'w, 's, &'static Grid>,
    bodies: Query<'w, 's, (&'static RigidBody, Has<RigidBodyDisabled>)>,
    /// Entities whose pose does not follow their parent.
    placed_elsewhere: Query<
        'w,
        's,
        (),
        Or<(
            With<lunco_spatial::MountFollower>,
            With<lunco_physics::PrescribedSimulationPose>,
        )>,
    >,
    marker: Query<'w, 's, &'static JustMovedKinematic>,
    linear_receivers: Query<'w, 's, (), With<LinearVelocity>>,
    angular_receivers: Query<'w, 's, (), With<AngularVelocity>>,
    runtime_marker_parts: Query<'w, 's, (), With<crate::runtime_markers::RuntimeMarkerPart>>,
    bounds: Option<Res<'w, lunco_physics::WorldBounds>>,
}

impl RuntimePosePreparation<'_, '_> {
    /// Active-frame pose of `parent` once the `planned` moves are made.
    fn parent_pose(
        &self,
        parent: Entity,
        planned: &HashMap<Entity, PlannedMove>,
    ) -> Option<(DVec3, DQuat)> {
        let frame = self.active_frame.0;
        if parent == frame {
            return Some((DVec3::ZERO, DQuat::IDENTITY));
        }
        let (position, rotation) = self.poses.pose(parent)?;
        let (position, rotation) = (position.0, rotation.0.normalize());
        if planned.is_empty() {
            return Some((position, rotation));
        }
        let mut ancestor = parent;
        for _ in 0..MAX_SPATIAL_HIERARCHY_DEPTH {
            if ancestor == frame {
                break;
            }
            if let Some(moved) = planned.get(&ancestor) {
                if ancestor == parent {
                    return Some((moved.to.0, moved.to.1.normalize()));
                }
                // What lies between keeps its place on the moved ancestor.
                let turn = (moved.to.1 * moved.from.1.normalize().inverse()).normalize();
                return Some((
                    moved.to.0 + turn * (position - moved.from.0),
                    (turn * rotation).normalize(),
                ));
            }
            if self.placed_elsewhere.contains(ancestor) {
                break;
            }
            let Ok(next) = self.parents.get(ancestor) else {
                break;
            };
            ancestor = next.parent();
        }
        Some((position, rotation))
    }

    fn prepare(&self, input: RuntimePoseInput) -> Result<PreparedRuntimePose, Reject> {
        self.prepare_after(input, &HashMap::new())
            .map(|(pose, _)| pose)
    }

    /// Validate `input` as it will be once the `planned` moves of its
    /// ancestors are made.
    fn prepare_after(
        &self,
        input: RuntimePoseInput,
        planned: &HashMap<Entity, PlannedMove>,
    ) -> Result<(PreparedRuntimePose, PlannedMove), Reject> {
        let invalid = |message: &str| Reject::InvalidOp(message.into());
        let target = input.target;
        let requested_position = input.translation.map(DVec3::from_array);
        if requested_position.is_some_and(|position| !position.is_finite()) {
            return Err(invalid("translation must be finite"));
        }
        let requested_rotation = input
            .rotation
            .map(|rotation| {
                checked_rotation(rotation)
                    .ok_or_else(|| invalid("rotation must be finite and nondegenerate"))
            })
            .transpose()?;
        if self.runtime_marker_parts.contains(target) {
            return Err(invalid(
                "Runtime marker pose belongs to SetRuntimeMarker; use its owning tool",
            ));
        }
        let active = self.active_frame.0;
        if self.grids.get(active).is_err() {
            return Err(invalid("active physics frame is unavailable"));
        }
        let (old_cell, _) = self
            .spatial
            .get(target)
            .map_err(|_| invalid("entity has no transform"))?;
        let (previous_position, previous_rotation) = self
            .poses
            .pose(target)
            .map(|(position, rotation)| (position.0, rotation.0))
            .ok_or_else(|| invalid("entity has no live pose in the active physics frame"))?;
        if !previous_position.is_finite() || !previous_rotation.is_finite() {
            return Err(invalid("current native pose is non-finite"));
        }
        let parent = self
            .parents
            .get(target)
            .map_err(|_| invalid("entity has no parent frame"))?
            .parent();
        let (parent_position, parent_rotation) = self
            .parent_pose(parent, planned)
            .ok_or_else(|| invalid("pose cannot be expressed in the parent frame"))?;
        let into_parent = parent_rotation.inverse();
        let (target_position, local_position) = match requested_position {
            Some(local) if input.local => (parent_position + parent_rotation * local, local),
            requested => {
                let position = requested.unwrap_or(previous_position);
                (position, into_parent * (position - parent_position))
            }
        };
        let (rotation, new_rotation) = match requested_rotation {
            Some(local) if input.local => ((parent_rotation * local).normalize(), local),
            requested => {
                let rotation = requested.unwrap_or(previous_rotation);
                (rotation, (into_parent * rotation).normalize())
            }
        };
        if !target_position.is_finite() || !rotation.is_finite() {
            return Err(invalid("active-frame pose must be finite"));
        }
        if !local_position.is_finite() || !new_rotation.is_finite() {
            return Err(invalid("parent-local pose must be finite"));
        }
        // A body's Transform is one pose input to the physics bridge. Writing
        // one channel would hand it the interpolated value of the other.
        let (body, disabled) = self
            .bodies
            .get(target)
            .map_or((None, false), |(body, disabled)| (Some(*body), disabled));
        // A body out of physics is put down. It makes no movement that joints
        // or contacts could follow, so it gets no pulse and no distance limit.
        let out = body.is_some() && (disabled || input.leaves_physics);
        // A static body has no velocity in the solver, so a pulse says nothing.
        // It also stays static: as a kinematic body it would make contacts with
        // the static ground, and Avian panics when neither side of a contact is
        // in an island.
        let fixed = !out && body == Some(RigidBody::Static);
        let moves = !out && !fixed;
        let write_position = requested_position.is_some() || body.is_some();
        let write_rotation = requested_rotation.is_some() || body.is_some();
        let (cell, new_translation) = if write_position {
            let (cell, translation) =
                checked_pose_storage(self.grids.get(parent).ok(), local_position)?;
            (cell, Some(translation))
        } else {
            (None, None)
        };

        let delta = target_position - previous_position;
        let dt = f64::from(self.time.delta_secs().max(1.0 / 240.0));
        let mut linear_velocity = None;
        let mut angular_velocity = None;
        if moves
            && requested_position.is_some()
            && (body.is_some() || self.linear_receivers.contains(target))
        {
            let velocity = delta / dt;
            if !lunco_physics::avian_backend_vector_is_valid(velocity) {
                return Err(invalid("velocity exceeds the native solver range"));
            }
            if self.linear_receivers.contains(target) {
                linear_velocity = Some(velocity.as_vec3());
            }
        }
        if moves && requested_rotation.is_some() && self.angular_receivers.contains(target) {
            let velocity = (shortest_angular_delta(previous_rotation, rotation) / dt)
                .clamp_length_max(lunco_physics::MAX_KINEMATIC_DRIVE_SPEED);
            if !lunco_physics::avian_backend_vector_is_valid(velocity) {
                return Err(invalid("angular velocity exceeds the native solver range"));
            }
            angular_velocity = Some(velocity.as_vec3());
        }
        if out {
            // It comes back at rest in its new place.
            linear_velocity = self.linear_receivers.contains(target).then_some(Vec3::ZERO);
            angular_velocity = self
                .angular_receivers
                .contains(target)
                .then_some(Vec3::ZERO);
        }
        if requested_position.is_some() && body.is_some_and(|rb| rb != RigidBody::Static) {
            if !out && delta.length_squared() > MAX_MOVE_ENTITY_DISPLACEMENT.powi(2) {
                return Err(invalid(
                    "physics-body displacement exceeds the interactive move limit; \
                     SetSceneParticipation places a body that is out of physics at any distance",
                ));
            }
            if self
                .bounds
                .as_deref()
                .is_some_and(|world| world.escaped(target_position))
            {
                return Err(invalid("physics-body target is outside world bounds"));
            }
        }
        let previous_marker = self.marker.get(target).ok();
        let kinematic = (moves
            && (body.is_some() || linear_velocity.is_some() || angular_velocity.is_some()))
        .then(|| JustMovedKinematic {
            restore: previous_marker.map_or_else(
                || body.filter(|body| *body != RigidBody::Kinematic),
                |marker| marker.restore,
            ),
            linear_pulse: linear_velocity.is_some()
                || previous_marker.is_some_and(|marker| marker.linear_pulse),
            angular_pulse: angular_velocity.is_some()
                || previous_marker.is_some_and(|marker| marker.angular_pulse),
            held_integration: previous_marker.is_some_and(|marker| marker.held_integration),
        });
        let pose = PreparedRuntimePose {
            target,
            local_position: requested_position.map(|_| local_position),
            local_rotation: requested_rotation.map(|_| new_rotation),
            translation: new_translation,
            rotation: write_rotation.then(|| new_rotation.as_quat()),
            exact_translation: write_position.then_some(local_position),
            native_pose: body.map(|_| (GridPos(target_position), GridRot(rotation))),
            old_cell: old_cell.copied(),
            cell,
            linear_velocity,
            angular_velocity,
            kinematic,
            fixed,
            cut: input.cut || out,
        };
        let planned = PlannedMove {
            from: (previous_position, previous_rotation),
            to: (target_position, rotation),
        };
        Ok((pose, planned))
    }
}

impl PreparedRuntimePose {
    /// Consume immediately in the exclusive command that validated this pose.
    pub(crate) fn apply(self, world: &mut World) {
        let mut entity = world.entity_mut(self.target);
        let mut moved = false;
        {
            // A pose is state. A command that repeats the pose its target
            // already has is no move: a presentation script sends its poses in
            // every frame, and everything that follows change detection (grid
            // propagation, a path tracer gathering the samples of one step)
            // would otherwise see the target move in each of them.
            let mut transform = entity
                .get_mut::<Transform>()
                .expect("validated pose target");
            if let Some(translation) = self.translation
                && transform.translation != translation
            {
                transform.translation = translation;
                moved = true;
            }
            if let Some(rotation) = self.rotation
                && transform.rotation != rotation
            {
                transform.rotation = rotation;
                moved = true;
            }
        }
        if let Some(position) = self.exact_translation {
            let exact = lunco_spatial::ExactTranslation(position);
            if entity.get::<lunco_spatial::ExactTranslation>() != Some(&exact) {
                entity.insert(exact);
            }
        }
        if let Some(pulse) = self.linear_velocity {
            entity
                .get_mut::<LinearVelocity>()
                .expect("validated linear velocity receiver")
                .0 = pulse;
        }
        if let Some(pulse) = self.angular_velocity {
            entity
                .get_mut::<AngularVelocity>()
                .expect("validated angular velocity receiver")
                .0 = pulse;
        }
        // Publish the physics pose now, so a later read or write in this
        // frame composes with this one instead of the last fixed step.
        if let Some((position, rotation)) = self.native_pose {
            if let Some(mut native) = entity.get_mut::<Position>() {
                native.0 = position.0;
            }
            if let Some(mut native) = entity.get_mut::<Rotation>() {
                let rotation = rotation.0.as_quat();
                native.0 = if native.0.dot(rotation) < 0.0 {
                    -rotation
                } else {
                    rotation
                };
            }
        }
        if self.translation.is_some() {
            match (self.cell, self.old_cell) {
                (Some(cell), _) => {
                    if entity.get::<CellCoord>() != Some(&cell) {
                        entity.insert(cell);
                        moved = true;
                    }
                }
                (None, Some(_)) => {
                    entity.remove::<CellCoord>();
                }
                (None, None) => {}
            }
        }
        // Inserting the kind again drops the body's contacts and wakes what
        // rested on it.
        if self.fixed && moved {
            entity.insert(RigidBody::Static);
        }
        if let Some(mut marker) = self.kinematic {
            if entity.contains::<RigidBody>() {
                entity.insert(RigidBody::Kinematic);
            }
            // Position already holds the target, so the pulse step must not move
            // the body by its velocity again: the pulse is for joints to read.
            if self.native_pose.is_some() && !entity.contains::<CustomPositionIntegration>() {
                entity.insert(CustomPositionIntegration);
                marker.held_integration = true;
            }
            entity.insert(marker);
        }
        if self.translation.is_some() || self.rotation.is_some() {
            let cell = entity.get::<CellCoord>().copied();
            world.trigger(RuntimePoseApplied {
                target: self.target,
                position: self.translation.map(|translation| (translation, cell)),
                rotation: self.rotation,
                cut: self.cut,
            });
        }
    }
}

/// The parts of a live pose a command wrote to an entity's `Transform`. A
/// split host forwards it to the World that presents the scene: the physics
/// snapshot carries rigid bodies only, so a moved prop, person or dragged
/// machine reaches the window through this.
#[derive(Event, Clone, Copy, Debug)]
pub struct RuntimePoseApplied {
    pub target: Entity,
    /// The new translation with the grid cell it is in.
    pub position: Option<(Vec3, Option<CellCoord>)>,
    pub rotation: Option<Quat>,
    /// No movement from the old pose is drawn.
    pub cut: bool,
}

/// Validate and apply a complete live pose, optionally journaling the same pose.
#[on_command(TransformEntity)]
pub(crate) fn on_transform_entity_command(
    trigger: On<TransformEntity>,
    registry: Res<lunco_core::GlobalEntityIndex>,
    preparation: RuntimePosePreparation,
    persistence: TransformPersistence,
    mut commands: Commands,
    reply: CommandReply,
) -> Result<CommandOutcome, Reject> {
    let cmd = trigger.event();
    let target = registry
        .resolve(&lunco_core::GlobalEntityId::from_raw(cmd.entity_id))
        .ok_or_else(|| Reject::InvalidOp("unknown scene entity".into()))?;
    dispatch_pose(
        RuntimePoseInput {
            target,
            translation: Some(cmd.translation),
            rotation: Some(cmd.rotation),
            cut: cmd.cut,
            local: false,
            leaves_physics: false,
        },
        cmd.intent,
        "Transform entity",
        &preparation,
        &persistence,
        &mut commands,
        &reply,
    )
}

fn dispatch_pose(
    input: RuntimePoseInput,
    intent: lunco_core::EditIntent,
    label: &str,
    preparation: &RuntimePosePreparation,
    persistence: &TransformPersistence,
    commands: &mut Commands,
    reply: &CommandReply,
) -> Result<CommandOutcome, Reject> {
    if intent.is_persistent() {
        let pose = preparation.prepare(input)?;
        let edit = persistence
            .plan(
                input.target,
                intent,
                pose.local_position,
                pose.local_rotation,
                label,
            )?
            .ok_or_else(|| {
                Reject::InvalidOp("persistent pose requires an authored operation".into())
            })?;
        return Ok(reply.forward(commands, edit));
    }
    Ok(reply.queue(commands, move |world| {
        let pose = world
            .run_system_cached_with(prepare_runtime_pose, input)
            .map_err(|error| error.to_string())??;
        pose.apply(world);
        Ok(Ack::default())
    }))
}

fn prepare_runtime_pose(
    In(input): In<RuntimePoseInput>,
    preparation: RuntimePosePreparation,
) -> Result<PreparedRuntimePose, String> {
    preparation
        .prepare(input)
        .map_err(|error| format!("{:?}: {error}", input.target))
}

/// Validate the poses of one command. Ancestors come before their descendants,
/// so each pose composes with the new pose of what carries it. `leaving` holds
/// the bodies that the command takes out of physics before it writes a pose.
pub(crate) fn prepare_runtime_poses(
    In((poses, leaving)): In<(
        Vec<lunco_scene_command_contracts::RuntimePose>,
        HashSet<Entity>,
    )>,
    preparation: RuntimePosePreparation,
) -> Result<Vec<PreparedRuntimePose>, String> {
    let mut planned = HashMap::new();
    let mut prepared = Vec::with_capacity(poses.len());
    for pose in poses {
        let (write, moved) = preparation
            .prepare_after(
                RuntimePoseInput {
                    target: pose.target,
                    translation: Some(pose.translation),
                    rotation: Some(pose.rotation),
                    cut: false,
                    local: pose.local,
                    leaves_physics: leaving.contains(&pose.target),
                },
                &planned,
            )
            .map_err(|error| format!("{:?}: {error}", pose.target))?;
        planned.insert(pose.target, moved);
        prepared.push(write);
    }
    Ok(prepared)
}

/// Publish a contact enablement command through the native physics owner.
#[on_command(SetColliderEnabled)]
pub fn on_set_collider_enabled(
    trigger: On<SetColliderEnabled>,
    reply: CommandReply,
    mut commands: Commands,
) -> CommandOutcome {
    reply.forward(
        &mut commands,
        lunco_scene_command_contracts::SetSceneParticipation {
            colliders: vec![lunco_scene_command_contracts::ParticipationSwitch {
                target: trigger.event().target,
                enabled: trigger.event().enabled,
            }],
            ..default()
        },
    )
}

// Document history — THE history
//
// The 3D editor has no private undo stack. Every editor mutation is
// authored as a `UsdOp` (the persisters above), so its history is the
// document's history: Lamport-ordered, op+inverse, journaled, networked.
// `UndoDocument`/`RedoDocument` are the generic verbs; each domain observes them
// and acts only on documents its own registry owns. USD's observers live in
// `lunco-usd-commands` (the crate that owns `DocumentRegistry<UsdDocument>`) — NOT here, so that a
// headless binary with documents but no 3D editor can still undo. The editor's
// only job is to bind the key.
// ─────────────────────────────────────────────────────────────────────

/// Ctrl+Z → undo, Ctrl+Shift+Z / Ctrl+Y → redo, on the **active document**.
///
/// The editor's edits are document ops, so this is the same history the Inspector, the
/// journal and every networked peer see — there is no second, in-memory editor stack to
/// disagree with it.
///
/// Ignored while a text is written in, so Ctrl+Z in a text field (the rhai editor, a
/// name box) edits the text instead of silently reverting the scene.
pub fn handle_undo_input(
    keys: Res<ButtonInput<KeyCode>>,
    egui_focus: Res<lunco_control_core::EguiFocus>,
    retained_ui: Option<Res<lunco_control_core::RetainedUiKeyboard>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut commands: Commands,
) {
    if egui_focus.wants_keyboard || retained_ui.is_some_and(|keyboard| keyboard.captured) {
        return;
    }
    if !keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]) {
        return;
    }
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let redo = keys.just_pressed(KeyCode::KeyY) || (shift && keys.just_pressed(KeyCode::KeyZ));
    let undo = !shift && keys.just_pressed(KeyCode::KeyZ);
    if !undo && !redo {
        return;
    }

    let Some(workspace) = workspace else { return };
    let Some(doc) = workspace.0.active_document else {
        info!("[undo] no active document — nothing to undo");
        return;
    };
    if redo {
        commands.trigger(RedoDocument { doc_id: doc });
    } else {
        commands.trigger(UndoDocument { doc_id: doc });
    }
}

#[derive(SystemParam)]
pub struct PrimRemoval<'w, 's> {
    prims: Query<'w, 's, &'static UsdPrimPath>,
    documents: Option<Res<'w, DocumentRegistry<UsdDocument>>>,
    backed: Option<Res<'w, lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    stages: Option<NonSend<'w, lunco_usd_bevy_stage::canonical::CanonicalStages>>,
    assets: Option<Res<'w, Assets<lunco_usd_bevy_stage::UsdStageAsset>>>,
}

impl PrimRemoval<'_, '_> {
    fn guard_mount(&self, entity: Entity) -> Result<(), Reject> {
        use lunco_usd_bevy_stage::UsdRead;
        let Ok(prim) = self.prims.get(entity) else {
            return Ok(());
        };
        let stage_id = prim.stage_handle.id();
        let stages = self
            .stages
            .as_deref()
            .ok_or_else(|| Reject::InvalidOp("USD stage registry is unavailable".into()))?;
        let asset = self
            .assets
            .as_deref()
            .and_then(|assets| assets.get(stage_id))
            .ok_or_else(|| Reject::InvalidOp("USD stage is unavailable".into()))?;
        let (reader, _) = stages.reader_for_composed_query(
            stage_id,
            asset,
            lunco_usd_bevy_stage::canonical::ComposedReadRequirement::Native,
        );
        let path =
            openusd::sdf::Path::new(&prim.path).map_err(|e| Reject::InvalidOp(e.to_string()))?;
        if !reader.has_prim(&path) {
            return Err(Reject::InvalidOp(format!(
                "{} is no longer on its mounted stage",
                prim.path
            )));
        }
        if reader
            .api_schemas(&path)
            .iter()
            .any(|name| name == "LunCoMountAttachmentAPI")
        {
            return Err(Reject::InvalidOp(format!(
                "{} is an attached component; use DetachComponent",
                prim.path
            )));
        }
        Ok(())
    }

    fn plan(&self, entity: Entity, label: &str) -> Result<ApplyUsdOps, Reject> {
        let prim = self
            .prims
            .get(entity)
            .map_err(|_| Reject::InvalidOp(format!("{label} requires an authorable USD prim")))?;
        let registry = self
            .documents
            .as_deref()
            .ok_or_else(|| Reject::InvalidOp("USD document registry is unavailable".into()))?;
        let (doc, path, target) = lunco_scene_authoring::doc_resolve::delete_target(
            prim,
            registry,
            self.backed.as_deref(),
            self.stages.as_deref(),
            self.assets.as_deref(),
        )
        .ok_or_else(|| {
            Reject::InvalidOp(format!(
                "{label} requires the current authored USD prim: {}",
                prim.path
            ))
        })?;
        let op = match target {
            lunco_scene_authoring::doc_resolve::DeleteTarget::RemoveRuntime => UsdOp::RemovePrim {
                edit_target: LayerId::runtime(),
                path,
            },
            lunco_scene_authoring::doc_resolve::DeleteTarget::DeactivateRuntime => {
                UsdOp::SetActive {
                    edit_target: LayerId::runtime(),
                    path,
                    active: false,
                }
            }
        };
        Ok(ApplyUsdOps {
            doc_id: doc,
            parent_gen: registry.host(doc).map(|host| host.generation()),
            label: label.to_owned(),
            ops: vec![op],
        })
    }
}

/// Delete a live entity or submit the revision-fenced edit to its document owner.
#[on_command(DeleteEntity)]
pub(crate) fn on_delete_entity(
    trigger: On<DeleteEntity>,
    selected: Option<ResMut<SelectedEntities>>,
    removal: PrimRemoval,
    runtime_marker_parts: Query<(), With<crate::runtime_markers::RuntimeMarkerPart>>,
    q_joint_state: Query<
        (),
        Or<(
            With<lunco_physics::PhysicsJointLink>,
            With<lunco_physics::PhysicsJointPending>,
            With<avian3d::dynamics::joints::joint_graph::JointComponentId>,
        )>,
    >,
    reply: CommandReply,
    mut commands: Commands,
) -> Result<CommandOutcome, Reject> {
    let cmd = trigger.event();
    if runtime_marker_parts.contains(cmd.target) {
        return Err(Reject::InvalidOp(
            "Runtime marker lifetime belongs to SetRuntimeMarker; use its owning tool".into(),
        ));
    }
    if q_joint_state.contains(cmd.target) {
        return Err(Reject::InvalidOp(format!(
            "target {:?} is a joint; use DetachJoint",
            cmd.target
        )));
    }
    removal.guard_mount(cmd.target)?;
    if cmd.intent.is_persistent() {
        let edit = removal.plan(cmd.target, "Delete entity")?;
        return Ok(reply.forward(&mut commands, edit));
    }
    let mut entity = commands
        .get_entity(cmd.target)
        .map_err(|_| Reject::InvalidOp(format!("target {:?} does not exist", cmd.target)))?;
    entity.try_despawn();
    if let Some(mut selected) = selected {
        selected.entities.retain(|e| *e != cmd.target);
        if let Ok(prim) = removal.prims.get(cmd.target) {
            selected.stable_paths.retain(|path| path != &prim.path);
        }
    }
    Ok(reply.complete(&mut commands, Ack::default()))
}

/// Marker inserted on a kinematic body that just received a
/// `MoveEntity` (or analogous teleport) with a one-tick velocity pulse.
/// The marker records precisely which velocity channels the edit published.
/// [`clear_kinematic_pulse_velocity`] performs that cleanup the frame after the
/// pulse so the body doesn't drift.
#[derive(Component)]
pub struct JustMovedKinematic {
    /// The body kind to put back after the pulse tick — the Kinematic
    /// forced by `on_move_entity_command` is only "for the duration of
    /// the move". `None` = the body was already Kinematic (or has no
    /// RigidBody): restore nothing.
    pub restore: Option<RigidBody>,
    /// Whether a pending command published a one-tick linear velocity pulse.
    pub linear_pulse: bool,
    /// Whether a pending command published a one-tick angular velocity pulse.
    pub angular_pulse: bool,
    /// Whether the move added `CustomPositionIntegration` for the pulse step:
    /// the command wrote the target pose itself, so Avian must not advance it
    /// by the pulse a second time. Cleanup removes it again.
    pub held_integration: bool,
}

/// Zeros only the published `LinearVelocity` and `AngularVelocity` channels of bodies
/// marked with [`JustMovedKinematic`], **after one physics tick has consumed the
/// velocity** for joint propagation.
///
/// Schedule: `FixedPostUpdate`. Bevy's main schedule order is
/// `RunFixedMainLoop` (FixedUpdate cycle) → `Update`. So when a
/// `MoveEntity` observer fires in Frame N's `Update` and sets
/// LinearVelocity + marker, the velocity must persist through the
/// *next* fixed-tick physics step (Frame N+1 `FixedUpdate`) before
/// being zeroed. Running this in `FixedPostUpdate` (which fires
/// after every `FixedUpdate` step) does exactly that:
///
/// - Frame N `Update`: a scene pose command sets velocity + inserts marker.
/// - Frame N+1 `FixedUpdate`: physics runs WITH the velocity;
///   Avian's joint solver sees the kinematic body moving and
///   propagates the motion through joints to coupled dynamic bodies.
/// - Frame N+1 `FixedPostUpdate`: this system runs, zeros velocity,
///   removes marker.
/// - Frame N+2 `FixedUpdate`: physics with velocity = 0; body
///   settled at its new position, no drift.
pub fn clear_kinematic_pulse_velocity(
    mut commands: Commands,
    mut q: Query<(
        Entity,
        Option<&mut LinearVelocity>,
        Option<&mut AngularVelocity>,
        &JustMovedKinematic,
    )>,
) {
    for (e, linear, angular, marker) in q.iter_mut() {
        if marker.linear_pulse
            && let Some(mut linear) = linear
        {
            linear.0 = Vec3::ZERO;
        }
        if marker.angular_pulse {
            if let Some(mut angular) = angular {
                angular.0 = Vec3::ZERO;
            }
        }
        // Put the pre-move body kind back ("for the duration of the move").
        // Re-inserting RigidBody goes through avian's replace hook, which
        // wakes the island — a body released in mid-air falls.
        if let Some(kind) = marker.restore {
            commands.entity(e).try_insert(kind);
        }
        if marker.held_integration {
            commands.entity(e).remove::<CustomPositionIntegration>();
        }
        commands.entity(e).remove::<JustMovedKinematic>();
    }
}

// Property and shader authoring is owned by lunco-scene-authoring. Keeping
// that contract in one package prevents duplicate command types and readers.
/// Plugin that registers scene mutation and shader authoring command
/// observers. Catalog resources, discovery, and catalog-only rescan commands
/// are installed by [`lunco_scene_catalog::SceneCatalogPlugin`]. Camera
/// commands are installed by the sibling `lunco-scene-camera` package.
pub struct SpawnCommandPlugin;

register_commands!(
    crate::scene_view::on_set_scene_view,
    on_delete_entity,
    on_detach_joint,
    on_move_entity_command,
    on_rotate_entity_command,
    on_rotate_entity_local_command,
    on_spawn_entity_command,
    on_set_collider_enabled,
    on_transform_entity_command,
);

/// The scene selection: `SelectEntities` and the path reconciliation that keeps
/// a selection across re-projection. Every World that holds a selection adds
/// it. In a host with a separate window World the command is window-owned, so
/// the window must add it too.
pub struct SceneSelectionPlugin;

impl Plugin for SceneSelectionPlugin {
    fn build(&self, app: &mut App) {
        __register_on_select_entities(app);
        app.init_resource::<SelectedEntities>()
            .add_systems(Update, reconcile_stable_scene_selection);
    }
}

impl Plugin for SpawnCommandPlugin {
    fn build(&self, app: &mut App) {
        // Runtime spawn IDs must be checked through the same maintained index
        // used by API entity lookup, not by walking every live identity.
        app.init_resource::<lunco_core::GlobalEntityIndex>();
        // Catalog discovery is a separate production package. Its plugin is
        // added here because every scene command host needs SpawnEntity's
        // authoritative catalog, but its systems/resources remain owned there.
        app.add_plugins(lunco_scene_catalog::SceneCatalogPlugin);
        // Property and shader authoring is a sibling production package. It
        // owns its command registration, persistence, and shader journal bridge.
        app.add_plugins(lunco_scene_authoring::SceneAuthoringPlugin);
        // Every `#[Command]` this crate owns — type + observer in one call, so a
        // verb is available consistently through the HTTP API, Rhai, and
        // `discover_schema`.
        register_all_commands(app);
        app.register_deferred_command::<SpawnEntity>()
            .register_deferred_command::<DeleteEntity>()
            .register_deferred_command::<DetachJoint>()
            .register_deferred_command::<MoveEntity>()
            .register_deferred_command::<RotateEntity>()
            .register_deferred_command::<RotateEntityLocal>()
            .register_deferred_command::<TransformEntity>()
            .register_deferred_command::<SetColliderEnabled>()
            .register_deferred_command::<lunco_scene_command_contracts::SetSceneView>();
        crate::scene_view::install(app);
        crate::body_drag::install(app);
        app.add_observer(commit_runtime_spawn);
        lunco_api::add_plugin_once(app, SceneSelectionPlugin);
        // The read-only scene surface is a separate production package, so query
        // changes do not rebuild this much larger mutation layer.
        app.add_plugins(lunco_scene_queries::SceneQueryPlugin);
        crate::environment_light::install(app);
        crate::scene_participation::install(app);
        crate::runtime_objects::install(app);
        crate::runtime_markers::install(app);
        app.add_systems(FixedPostUpdate, clear_kinematic_pulse_velocity);
        // Resources this plugin's OWN systems read, so it stands alone without the
        // UI-layer `SceneEditPlugin` / the render-layer `ShaderMaterialPlugin`
        // (e.g. a headless `--no-ui` server that adds only `SpawnCommandPlugin`).
        // The host must install `lunco_assets_runtime::register_lunco_asset_sources`
        // before Bevy's asset plugin; that shared asset boundary owns the
        // `AssetManifest` and `TwinRoots` resources consumed here.
        // `init_resource` is idempotent, so when those plugins also init these it's
        // a harmless no-op:
        //   - `SpawnCatalog`   — read by the catalog and `apply_replicated_spawns`;
        //   - `ShaderCatalog`  — owned and populated by `SceneCatalogPlugin`;
        //     shader command observers consume it but do not scan it themselves.
        // Client: instantiate host-replicated spawns before prediction consumes
        // the resulting entities. The shared `lunco_core_runtime::NetcodeSet` preserves
        // this ordering across the crate boundary.
        // No-op in single-player (the queue stays empty).
        app.add_systems(
            Update,
            apply_replicated_spawns.in_set(lunco_core_runtime::NetcodeSet::InstantiateSpawns),
        );
    }
}

#[cfg(test)]
mod tests {
    /// A presentation script sends the pose of its camera in every frame. A
    /// pose the camera already has must leave `Transform` and `CellCoord`
    /// unchanged for change detection, or a path tracer never gathers a
    /// second sample of a held step.
    #[test]
    fn a_repeated_pose_is_no_change() {
        use super::*;

        let mut world = World::new();
        let cell = CellCoord::new(1, 2, 3);
        let start = Transform::from_xyz(1.0, 2.0, 3.0);
        let target = world.spawn((start, cell)).id();
        let pose = |transform: Transform, cell: CellCoord| PreparedRuntimePose {
            target,
            local_position: None,
            local_rotation: None,
            translation: Some(transform.translation),
            rotation: Some(transform.rotation),
            exact_translation: None,
            native_pose: None,
            old_cell: Some(cell),
            cell: Some(cell),
            linear_velocity: None,
            angular_velocity: None,
            kinematic: None,
            fixed: false,
            cut: false,
        };
        let written = |world: &World| {
            let entity = world.entity(target);
            (
                entity.get_ref::<Transform>().unwrap().last_changed(),
                entity.get_ref::<CellCoord>().unwrap().last_changed(),
            )
        };
        let spawned = written(&world);

        world.increment_change_tick();
        pose(start, cell).apply(&mut world);
        assert_eq!(written(&world), spawned, "the same pose again is no write");

        world.increment_change_tick();
        let moved = Transform::from_xyz(4.0, 2.0, 3.0).with_rotation(Quat::from_rotation_y(0.5));
        pose(moved, CellCoord::new(1, 2, 4)).apply(&mut world);
        let after = written(&world);
        assert_ne!(after.0, spawned.0, "a new pose is written");
        assert_ne!(after.1, spawned.1, "a new cell is written");
        assert_eq!(*world.entity(target).get::<Transform>().unwrap(), moved);
        assert_eq!(
            *world.entity(target).get::<CellCoord>().unwrap(),
            CellCoord::new(1, 2, 4)
        );
    }

    #[test]
    fn test_spawn_entity_struct_exists() {
        // Verify the struct can be constructed
        let cmd = super::SpawnEntity {
            entry_id: "test".to_string(),
            position: [0.0; 3],
            rotation: None,
            producer_id: None,
            intent: lunco_core::EditIntent::Interactive,
        };
        assert_eq!(cmd.entry_id, "test");
    }

    #[test]
    fn malformed_joint_detach_is_rejected_without_despawn_or_panic() {
        use super::*;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<lunco_core::PendingApiRequest>();
        app.add_observer(on_detach_joint);

        // A pending/native joint without the link is malformed topology. The
        // command must leave it intact for the authored linter to diagnose;
        // direct despawn would bypass the solver's graph lifecycle.
        let malformed = app
            .world_mut()
            .spawn(lunco_physics::PhysicsJointPending)
            .id();
        app.world_mut()
            .resource_mut::<lunco_core::ActiveCommandId>()
            .set(Some(41));
        app.world_mut().trigger(DetachJoint {
            target: malformed,
            intent: lunco_core::EditIntent::Interactive,
        });
        app.update();

        assert!(app.world().get_entity(malformed).is_ok());
        assert!(matches!(
            app.world()
                .resource::<lunco_core::CommandResults>()
                .get(41),
            Some(lunco_core::CommandOutcome::Rejected(Reject::InvalidOp(message)))
                if message.contains("not an admitted physics joint")
        ));
    }

    #[test]
    fn spawn_pose_is_converted_to_scene_root_axes_once() {
        use super::*;
        use bevy::ecs::system::SystemState;
        use big_space::prelude::CellCoord;

        let mut world = World::new();
        let active_grid = lunco_spatial::WorldGridConfig::default().grid();
        let root_cell = CellCoord::new(200, -100, 350);
        let root_rotation = DQuat::from_rotation_x(0.7) * DQuat::from_rotation_y(-1.1);
        let root_transform =
            Transform::from_xyz(0.25, -0.5, 0.75).with_rotation(root_rotation.as_quat());
        let active = world.spawn((active_grid, GlobalTransform::default())).id();
        let expected_local = DVec3::new(12.25, 0.89, -44.5);
        let expected_rotation = DQuat::from_rotation_y(0.3);
        let scene_root = world
            .spawn((root_cell, root_transform, ChildOf(active)))
            .id();

        world.insert_resource(lunco_spatial::ActivePhysicsFrame(active));

        let mut state: SystemState<lunco_physics::SimulationPoseQuery> =
            SystemState::new(&mut world);
        let poses = state.get(&world).expect("query validates");
        let (root_position, stored_root_rotation) = poses
            .pose(scene_root)
            .map(|(position, rotation)| (position.0, rotation.0.normalize()))
            .expect("scene root pose is available in the active physics frame");
        assert!(
            root_position.length() > 1.0e5,
            "cell translation was not composed"
        );
        let requested_position = root_position + stored_root_rotation * expected_local;
        let requested_rotation = stored_root_rotation * expected_rotation;
        let (actual_position, actual_rotation) = poses
            .to_local(
                scene_root,
                GridPos(requested_position),
                GridRot(requested_rotation),
            )
            .expect("scene root is connected to active physics frame");

        assert!(
            (actual_position - expected_local).length() < 1e-7,
            "actual={actual_position:?} expected={expected_local:?} delta={:?}",
            actual_position - expected_local
        );
        assert!(actual_rotation.abs_diff_eq(expected_rotation, 1e-12));
    }

    // ── MoveEntity's frame contract ─────────────────────────────────────

    /// `MoveEntity::translation` is in the active physics frame, so the handler must split it
    /// into the `(CellCoord, Transform)` pair big_space stores — writing only
    /// `Transform` would leave the stale cell in place and land the body
    /// `cell × edge` from the requested spot.
    ///
    /// Pinned at a NON-zero cell: in cell 0 the active-frame position and the
    /// local `Transform` are identical, which is why the sandbox never showed this
    /// and the moonbase (2 km cells) teleported a dragged prim out of sight.
    #[test]
    fn move_entity_splits_a_grid_absolute_target_across_cells() {
        use super::*;
        use big_space::prelude::{CellCoord, Grid};

        const EDGE: f32 = 2000.0;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<lunco_core::PendingApiRequest>();
        app.init_resource::<lunco_core::GlobalEntityIndex>();
        app.add_observer(on_move_entity_command);

        let grid = app
            .world_mut()
            .spawn((
                Grid::new(EDGE, 0.0),
                CellCoord::ZERO,
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(grid));
        // Starts at grid-absolute (0, 3947, 0) = cell y=2 + local y=-53.
        let body = app
            .world_mut()
            .spawn((
                CellCoord::new(0, 2, 0),
                Transform::from_translation(Vec3::new(0.0, -53.0, 0.0)),
                GlobalTransform::default(),
                ChildOf(grid),
            ))
            .id();
        let gid = lunco_core::GlobalEntityId::from_raw(7);
        app.world_mut().entity_mut(body).insert(gid);

        // Move it 100 m up, in grid-absolute terms: 3947 → 4047.
        app.world_mut().trigger(MoveEntity {
            intent: lunco_core::EditIntent::Interactive,
            entity_id: 7,
            translation: [0.0, 4047.0, 0.0],
        });
        app.update();

        let cell = app.world().get::<CellCoord>(body).copied().unwrap();
        let tf = app.world().get::<Transform>(body).copied().unwrap();
        let landed = cell.y as f32 * EDGE + tf.translation.y;
        assert!(
            (landed - 4047.0).abs() < 1e-2,
            "reassembled position {landed} != requested 4047 (cell {cell:?}, local {:?})",
            tf.translation
        );
        // The whole point: the request must NOT have been written raw into the
        // local transform, which is what threw the object a cell away.
        assert!(
            tf.translation.y.abs() < EDGE,
            "local translation {} must be a cell remainder, not the absolute",
            tf.translation.y
        );
    }

    /// A body below a plain parent has no cell. The public active-frame target
    /// must be converted through that parent exactly once, and no cell may be
    /// invented for it.
    #[test]
    fn move_entity_leaves_a_cell_less_entity_alone() {
        use super::*;
        use big_space::prelude::{CellCoord, Grid};

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<lunco_core::PendingApiRequest>();
        app.init_resource::<lunco_core::GlobalEntityIndex>();
        app.add_observer(on_move_entity_command);

        let grid = app
            .world_mut()
            .spawn((Grid::new(2_000.0, 0.0), GlobalTransform::default()))
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(grid));
        let parent = app
            .world_mut()
            .spawn((Transform::from_xyz(10.0, 0.0, 0.0), ChildOf(grid)))
            .id();
        let loose = app
            .world_mut()
            .spawn((
                Transform::default(),
                GlobalTransform::default(),
                ChildOf(parent),
            ))
            .id();
        app.world_mut()
            .entity_mut(loose)
            .insert(lunco_core::GlobalEntityId::from_raw(9));

        app.world_mut().trigger(MoveEntity {
            intent: lunco_core::EditIntent::Interactive,
            entity_id: 9,
            translation: [1.0, 2.0, 3.0],
        });
        app.update();

        assert_eq!(
            app.world().get::<Transform>(loose).unwrap().translation,
            Vec3::new(-9.0, 2.0, 3.0)
        );
        assert!(app.world().get::<CellCoord>(loose).is_none());
    }

    #[test]
    fn move_entity_rejects_a_large_physics_body_jump() {
        use super::*;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<lunco_core::PendingApiRequest>();
        app.init_resource::<lunco_core::GlobalEntityIndex>();
        app.add_observer(on_move_entity_command);

        let grid = app
            .world_mut()
            .spawn((
                big_space::prelude::Grid::new(2_000.0, 0.0),
                GlobalTransform::default(),
            ))
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(grid));

        let body = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Position::default(),
                Rotation::default(),
                lunco_physics::PhysicsPoseSeeded,
                Transform::default(),
                GlobalTransform::default(),
                ChildOf(grid),
            ))
            .id();
        app.world_mut()
            .entity_mut(body)
            .insert(lunco_core::GlobalEntityId::from_raw(10));

        app.world_mut().trigger(MoveEntity {
            intent: lunco_core::EditIntent::Interactive,
            entity_id: 10,
            translation: [MAX_MOVE_ENTITY_DISPLACEMENT + 1.0, 0.0, 0.0],
        });
        app.update();

        assert_eq!(
            app.world().get::<Transform>(body).unwrap().translation,
            Vec3::ZERO,
            "a pointer discontinuity must not teleport a physics body"
        );
    }

    #[test]
    fn move_entity_rejects_a_physics_body_target_outside_world_bounds() {
        use super::*;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<lunco_core::PendingApiRequest>();
        app.init_resource::<lunco_core::GlobalEntityIndex>();
        app.insert_resource(lunco_physics::WorldBounds::Some {
            min: DVec3::splat(-100.0),
            max: DVec3::splat(100.0),
        });
        app.add_observer(on_move_entity_command);

        let grid = app
            .world_mut()
            .spawn((
                big_space::prelude::Grid::new(2_000.0, 0.0),
                GlobalTransform::default(),
            ))
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(grid));

        let body = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Position::default(),
                Rotation::default(),
                lunco_physics::PhysicsPoseSeeded,
                Transform::default(),
                GlobalTransform::default(),
                ChildOf(grid),
            ))
            .id();
        app.world_mut()
            .entity_mut(body)
            .insert(lunco_core::GlobalEntityId::from_raw(11));

        app.world_mut().trigger(MoveEntity {
            intent: lunco_core::EditIntent::Interactive,
            entity_id: 11,
            translation: [10.0, 0.0, 101.0],
        });
        app.update();

        assert_eq!(
            app.world().get::<Transform>(body).unwrap().translation,
            Vec3::ZERO,
            "a physics body must remain inside the authored local world"
        );
    }

    // ── C4b: move-transform → runtime-layer persistence ─────────────────

    #[test]
    fn rotate_entity_stores_parent_local_but_round_trips_in_active_frame() {
        use super::*;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<lunco_core::PendingApiRequest>();
        app.init_resource::<lunco_core::GlobalEntityIndex>();
        app.add_observer(on_rotate_entity_command);

        let active = app
            .world_mut()
            .spawn((
                lunco_spatial::WorldGridConfig::default().grid(),
                GlobalTransform::default(),
            ))
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(active));
        let parent_rotation = Quat::from_rotation_y(0.7);
        let parent = app
            .world_mut()
            .spawn((Transform::from_rotation(parent_rotation), ChildOf(active)))
            .id();
        let body = app
            .world_mut()
            .spawn((Transform::default(), ChildOf(parent)))
            .id();
        app.world_mut()
            .entity_mut(body)
            .insert(lunco_core::GlobalEntityId::from_raw(12));
        let desired = DQuat::from_rotation_x(-0.35);

        app.world_mut().trigger(RotateEntity {
            intent: lunco_core::EditIntent::Interactive,
            entity_id: 12,
            rotation: desired.to_array(),
        });
        app.update();

        let stored = app.world().get::<Transform>(body).unwrap().rotation;
        let expected_local = parent_rotation.inverse().as_dquat() * desired;
        assert!(stored.dot(expected_local.as_quat()).abs() > 1.0 - 1.0e-6);

        let mut state: bevy::ecs::system::SystemState<(
            Query<&ChildOf>,
            Query<&Grid>,
            Query<(Option<&CellCoord>, &Transform)>,
        )> = bevy::ecs::system::SystemState::new(app.world_mut());
        let (parents, grids, spatial) = state.get(app.world()).unwrap();
        let (_, round_trip) =
            lunco_spatial::coords::pose_in_grid(body, active, &parents, &grids, &spatial)
                .expect("body remains connected to active frame");
        assert!(round_trip.as_quat().dot(desired.as_quat()).abs() > 1.0 - 1.0e-6);
    }

    #[test]
    fn rotate_entity_publishes_a_shortest_angular_pulse() {
        use super::*;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<lunco_core::PendingApiRequest>();
        app.init_resource::<lunco_core::GlobalEntityIndex>();
        app.add_observer(on_rotate_entity_command);

        let active = app
            .world_mut()
            .spawn((
                lunco_spatial::WorldGridConfig::default().grid(),
                GlobalTransform::default(),
            ))
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(active));
        let body = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Position::default(),
                Rotation::default(),
                lunco_physics::PhysicsPoseSeeded,
                Transform::default(),
                GlobalTransform::default(),
                AngularVelocity::default(),
                ChildOf(active),
            ))
            .id();
        app.world_mut()
            .entity_mut(body)
            .insert(lunco_core::GlobalEntityId::from_raw(13));

        // The negative quaternion names the same quarter-turn as the positive
        // one. The pulse must follow the short +Y arc, not a nearly full turn.
        let desired = -DQuat::from_rotation_y(0.25);
        app.world_mut().trigger(RotateEntity {
            intent: lunco_core::EditIntent::Interactive,
            entity_id: 13,
            rotation: desired.to_array(),
        });
        app.update();

        let angular = app.world().get::<AngularVelocity>(body).unwrap().0;
        assert!(
            (angular.y - 60.0).abs() < 1.0e-5,
            "angular pulse={angular:?}"
        );
        assert!(angular.x.abs() < 1.0e-9 && angular.z.abs() < 1.0e-9);
        assert!(
            app.world()
                .get::<JustMovedKinematic>(body)
                .is_some_and(|marker| marker.angular_pulse)
        );
    }

    /// Between fixed steps a body's `Transform` is its interpolated render
    /// pose. Commands must compose with the physics pose instead, so neither a
    /// mounted part nor the body inherits the difference.
    #[test]
    fn pose_commands_ignore_the_render_pose_of_a_moving_body() {
        use super::*;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<lunco_core::PendingApiRequest>();
        app.init_resource::<lunco_core::GlobalEntityIndex>();
        app.add_observer(on_rotate_entity_command);
        app.add_observer(on_rotate_entity_local_command);

        let active = app
            .world_mut()
            .spawn((
                lunco_spatial::WorldGridConfig::default().grid(),
                GlobalTransform::default(),
            ))
            .id();
        app.insert_resource(lunco_spatial::ActivePhysicsFrame(active));
        let yaw = DQuat::from_rotation_y(0.5);
        let body = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Position(DVec3::new(2.0, 0.0, 0.0)),
                Rotation(yaw.as_quat()),
                lunco_physics::PhysicsPoseSeeded,
                CellCoord::ZERO,
                Transform::default(),
                ChildOf(active),
            ))
            .id();
        let mount = app
            .world_mut()
            .spawn((Transform::default(), ChildOf(body)))
            .id();
        // Initialising the physics components syncs `Transform`; put the drawn
        // pose one step behind afterwards.
        let drawn = Transform::from_xyz(1.0, 0.0, 0.0);
        app.world_mut().entity_mut(body).insert(drawn);
        app.world_mut()
            .entity_mut(body)
            .insert(lunco_core::GlobalEntityId::from_raw(20));
        app.world_mut()
            .entity_mut(mount)
            .insert(lunco_core::GlobalEntityId::from_raw(21));

        let offset = Quat::from_rotation_y(0.3);
        app.world_mut().trigger(RotateEntity {
            intent: lunco_core::EditIntent::Interactive,
            entity_id: 21,
            rotation: (yaw * offset.as_dquat()).to_array(),
        });
        app.update();
        let stored = app.world().get::<Transform>(mount).unwrap().rotation;
        assert!(
            stored.angle_between(offset) < 1.0e-3,
            "mount local={stored:?}"
        );

        let shown = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = shown.clone();
        app.add_observer(move |pose: On<RuntimePoseApplied>| {
            sink.lock()
                .unwrap()
                .push((pose.target, pose.position, pose.rotation));
        });
        app.world_mut().trigger(RotateEntityLocal {
            entity_id: 21,
            rotation: DQuat::from_rotation_x(0.2).to_array(),
        });
        app.world_mut().trigger(RotateEntityLocal {
            entity_id: 20,
            rotation: DQuat::from_rotation_x(0.2).to_array(),
        });
        app.update();
        let stored = app.world().get::<Transform>(mount).unwrap().rotation;
        assert!(stored.angle_between(Quat::from_rotation_x(0.2)) < 1.0e-3);
        assert_eq!(
            *app.world().get::<Transform>(body).unwrap(),
            drawn,
            "a physics body refuses a parent-relative rotation"
        );
        assert_eq!(
            *shown.lock().unwrap(),
            [(mount, None, Some(stored))],
            "the World that presents the scene is told the new rotation alone, once"
        );

        app.world_mut().trigger(RotateEntity {
            intent: lunco_core::EditIntent::Interactive,
            entity_id: 20,
            rotation: yaw.to_array(),
        });
        app.update();
        let written = app.world().get::<Transform>(body).unwrap();
        assert_eq!(written.translation, Vec3::new(2.0, 0.0, 0.0));
        assert_eq!(
            app.world().get::<Position>(body).unwrap().0,
            DVec3::new(2.0, 0.0, 0.0)
        );
    }

    #[test]
    fn angular_pulse_cleanup_restores_bodies_without_linear_velocity() {
        use super::*;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_systems(Update, clear_kinematic_pulse_velocity);
        let body = app
            .world_mut()
            .spawn((
                RigidBody::Kinematic,
                AngularVelocity(Vec3::new(1.0, 2.0, 3.0)),
                JustMovedKinematic {
                    restore: Some(RigidBody::Dynamic),
                    linear_pulse: false,
                    angular_pulse: true,
                    held_integration: false,
                },
            ))
            .id();

        app.update();

        assert_eq!(
            app.world().get::<RigidBody>(body).copied(),
            Some(RigidBody::Dynamic)
        );
        assert_eq!(
            app.world().get::<AngularVelocity>(body).unwrap().0,
            Vec3::ZERO
        );
        assert!(app.world().get::<JustMovedKinematic>(body).is_none());
    }

    #[test]
    fn document_backed_spawn_normalizes_the_pseudo_root_parent() {
        use super::*;

        let (prim_path, ops) = runtime_spawn_ops(
            "test_rover",
            "vessels/rovers/test_rover.usda",
            "/",
            DVec3::ZERO,
            DQuat::IDENTITY,
        );

        assert!(prim_path.starts_with("/test_rover_"));
        assert!(matches!(
            &ops[0],
            UsdOp::AddPrim { parent_path, .. } if parent_path == "/"
        ));
    }
}
