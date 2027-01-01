//! One-shot script-execution commands.
//!
//! `RunRhai`, `RunRhaiTool`, and `RunRhaiToolHook` are typed `#[Command]`s —
//! discoverable on every transport (HTTP API, MCP, scripts) like any other
//! command. They are registered only with this Rhai runtime, so an accepted
//! command always has a corresponding handler.
//!
//! Queue admission returns `CommandOutcome::Pending`. API callers receive the completed
//! stdout or error on the same deferred request; in-process `cmd()` callers
//! continue to use the internal command-result substrate.
//!
//! Interpreter-specific commands belong to that interpreter's runtime package;
//! the generic scripting host owns backend-neutral lifecycle/document commands.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::ActiveCommandId;
#[cfg(feature = "rhai")]
use lunco_core::PendingApiRequest;
use lunco_core::register_commands;
use lunco_core::{Command, on_command};
#[cfg(feature = "rhai")]
use lunco_doc::DocumentId;
#[cfg(feature = "rhai")]
use lunco_scripting::ScriptRegistry;
#[cfg(feature = "rhai")]
use lunco_scripting::doc::{
    ScenarioParameters, ScenarioReloadPolicy, ScriptDocument, ScriptLanguage, ScriptOp,
    ScriptedModel,
};
#[cfg(feature = "rhai")]
use lunco_scripting::scenario::ScenarioPreparationAdmissions;
#[cfg(feature = "rhai")]
use lunco_scripting_bridge_core as bridge_core;
#[cfg(feature = "rhai")]
use lunco_scripting_rhai_world::world_bridge::{
    PendingWorldScript, PendingWorldScripts, WorldScriptExecution, WorldScriptExecutionLimits,
    WorldScriptWorkspace, WorldToolOwner,
};
#[cfg(feature = "rhai")]
use lunco_telemetry_core::TelemetryValue;

/// Run a rhai snippet against the live world — the scripting escape hatch when
/// no typed command covers what you need.
///
/// The result arrives through the bounded FIFO `Repl` cycle: Rhai needs full
/// `World` access, which an observer cannot hold, so the handler enqueues the
/// snippet and the exclusive `drain_world_scripts` system evaluates at most
/// one request per `Update`. `Update` is intentional because kinematic
/// celestial warp freezes `FixedUpdate`.
#[cfg(feature = "rhai")]
#[Command(default, simulation)]
pub struct RunRhai {
    /// rhai source to evaluate. The scripting prelude is in scope.
    pub code: String,
}

/// Invoke a registered Rhai tool with a typed value.
///
/// This is the structured counterpart to [`RunRhai`]. It is intended for
/// engine adapters such as scene click tools: the typed payload is queued for
/// the UI interaction pass before fixed simulation, independently of general
/// REPL work. It has its own bounded queue capacity and shares the
/// per-invocation operation ceiling with [`RunRhai`]. No source snippet or JSON
/// literal is used to carry the payload.
#[cfg(feature = "rhai")]
#[Command(default, simulation)]
pub struct RunRhaiTool {
    /// Registered tool namespace, for example `recover` or `waypoint_editor`.
    pub tool: String,
    /// Structured argument passed as the single `on_click(context)` argument.
    pub args: TelemetryValue,
}

/// Invoke any one-argument hook exposed by a registered Rhai tool.
///
/// This is the generic interaction seam used by authored pointer policies and
/// menus. The hook name is validated against the tool registry before it is
/// queued for the UI interaction pass before fixed simulation; the payload
/// remains a typed [`TelemetryValue`] until the Rhai adapter creates its native
/// value.
#[cfg(feature = "rhai")]
#[Command(default, simulation)]
pub struct RunRhaiToolHook {
    /// Explicit UI callback lease, checked live by its publishing surface
    /// before dispatch. Its endpoint, registration scope and lifetime are
    /// validated at admission and again before queued execution. Omitted for
    /// ordinary tool calls.
    #[serde(default)]
    #[reflect(default)]
    pub binding: Option<bridge_core::ToolHookBinding>,
    /// Registered tool namespace, for example `waypoint_editor`.
    pub tool: String,
    /// One-argument function in that namespace, without `/1`.
    pub hook: String,
    /// Structured argument passed to the hook.
    pub args: TelemetryValue,
    /// Twin owning an interaction flow, when explicitly supplied by its caller.
    /// Twin-scoped tools also pin their registered owner when this is omitted.
    /// A supplied owner must match a Twin-scoped tool's actual registration.
    #[serde(default)]
    #[reflect(default)]
    pub owner_twin_id: Option<u64>,
}

/// One source-level edit for a script document. The document host performs
/// UTF-8/range validation and records the inverse operation for undo.
#[cfg(feature = "rhai")]
#[derive(Reflect, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum ScriptApiOp {
    /// Replace the complete source buffer.
    ReplaceSource {
        /// New UTF-8 source text.
        source: String,
    },
    /// Replace one UTF-8 byte range.
    EditText {
        /// Inclusive-start byte offset.
        range_start: u64,
        /// Exclusive-end byte offset.
        range_end: u64,
        /// Replacement UTF-8 source.
        replacement: String,
    },
}

/// Apply one grouped source edit to an explicit script document.
#[cfg(feature = "rhai")]
#[Command(default, simulation)]
pub struct ApplyScriptOps {
    /// Explicit script document id.
    pub doc_id: DocumentId,
    /// Ordered source operations committed as one undo/journal group.
    pub ops: Vec<ScriptApiOp>,
    /// Optional optimistic cursor from `InspectScriptDocument`.
    #[serde(default)]
    pub parent_generation: Option<u64>,
}

#[cfg(feature = "rhai")]
#[on_command(ApplyScriptOps)]
fn on_apply_script_ops(
    trigger: On<ApplyScriptOps>,
    mut registry: ResMut<ScriptRegistry>,
) -> Result<Ack, String> {
    let request = trigger.event();
    if request.doc_id.is_unassigned() {
        return Err("ApplyScriptOps requires an explicit doc_id".to_owned());
    }
    let Some(host) = registry.documents.get_mut(&request.doc_id) else {
        return Err(format!(
            "ApplyScriptOps: unknown script document {}",
            request.doc_id
        ));
    };
    if host.document().language != ScriptLanguage::Rhai {
        return Err(format!(
            "ApplyScriptOps: document {} is not a Rhai source",
            request.doc_id
        ));
    }
    if let Some(parent) = request.parent_generation {
        let current = host.generation();
        if current != parent {
            return Err(format!(
                "ApplyScriptOps: stale parent generation for doc {}: expected {}, current {}",
                request.doc_id, parent, current
            ));
        }
    }
    let mut ops = Vec::with_capacity(request.ops.len());
    for (index, op) in request.ops.iter().enumerate() {
        let op = match op {
            ScriptApiOp::ReplaceSource { source } => ScriptOp::SetSource(source.clone()),
            ScriptApiOp::EditText {
                range_start,
                range_end,
                replacement,
            } => {
                let start = usize::try_from(*range_start).map_err(|_| {
                    format!("ApplyScriptOps: start offset at index {index} exceeds usize")
                })?;
                let end = usize::try_from(*range_end).map_err(|_| {
                    format!("ApplyScriptOps: end offset at index {index} exceeds usize")
                })?;
                if start > end {
                    return Err(format!(
                        "ApplyScriptOps: text range at index {index} is not ordered"
                    ));
                }
                ScriptOp::EditText {
                    range: start..end,
                    replacement: replacement.clone(),
                }
            }
        };
        ops.push(op);
    }
    if ops.is_empty() {
        return Err("ApplyScriptOps requires at least one operation".to_owned());
    }
    let count = ops.len();
    let ack = host
        .apply_group_against(request.parent_generation, ops)
        .map_err(|reject| format!("ApplyScriptOps: {reject}"))?;
    Ok(Ack {
        data: Some(lunco_api_core::api_value!({
            "doc_id": request.doc_id.raw(),
            "operations": count,
        })),
        ..ack
    })
}

// rhai runs with full World access (`cmd`/`world_pos`/`get`/...), which an
// observer can't hold. So the handler ENQUEUES the snippet under the active
// request id; the exclusive `drain_world_scripts` system runs it next Update
// and records the real stdout.
#[cfg(feature = "rhai")]
#[on_command(RunRhai)]
fn on_run_rhai(
    _t: On<RunRhai>,
    active: Res<ActiveCommandId>,
    pending_request: Res<PendingApiRequest>,
    mut pending: ResMut<PendingWorldScripts>,
    limits: Res<WorldScriptExecutionLimits>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    guard: Option<Res<lunco_core_session::SyncApplyGuard>>,
    scene: Option<Res<lunco_core::SceneTransitionCoordinator>>,
) -> Result<lunco_core::CommandOutcome, String> {
    let id = active.get().unwrap_or(0);
    // §3.4: gate the snippet's cmd()s against the submitting session. `Some`
    // only when this RunRhai arrived from the wire (a remote peer); `None` for a
    // local / host-issued snippet → host-trusted (ungated).
    let execution = WorldScriptExecution::for_command(active.origin(), guard.and_then(|g| g.0));
    let correlation_id =
        (pending_request.correlation_id != 0).then_some(pending_request.correlation_id);
    execution.validate_target(scene.as_deref())?;
    let admitted_workspace = WorldScriptWorkspace::capture(workspace.as_deref(), execution)?;
    pending.enqueue(
        PendingWorldScript::Code {
            id,
            code: cmd.code.clone(),
            execution,
            correlation_id,
            workspace: admitted_workspace,
        },
        *limits,
    )?;
    Ok(lunco_core::CommandOutcome::Pending)
}

#[cfg(feature = "rhai")]
#[on_command(RunRhaiTool)]
fn on_run_rhai_tool(
    trigger: On<RunRhaiTool>,
    active: Res<ActiveCommandId>,
    pending_request: Res<PendingApiRequest>,
    mut pending: ResMut<PendingWorldScripts>,
    limits: Res<WorldScriptExecutionLimits>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    guard: Option<Res<lunco_core_session::SyncApplyGuard>>,
    scene: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    tools: Res<lunco_tools::ToolRegistry>,
) -> Result<lunco_core::CommandOutcome, String> {
    let cmd = trigger.event();
    let execution = WorldScriptExecution::for_command(active.origin(), guard.and_then(|g| g.0));
    execution.validate_target(scene.as_deref())?;
    let owner = WorldToolOwner::capture(
        &tools,
        &cmd.tool,
        "on_click",
        execution.twin_owner(None)?,
        workspace.as_deref(),
        scene.as_deref(),
        None,
    )
    .inspect_err(|error| warn!("[rhai] {error}"))?;
    let id = active.get().unwrap_or(0);
    let correlation_id =
        (pending_request.correlation_id != 0).then_some(pending_request.correlation_id);
    pending.enqueue_ui(
        PendingWorldScript::Tool {
            id,
            tool: cmd.tool.clone(),
            hook: "on_click".to_string(),
            args: cmd.args.clone(),
            execution,
            correlation_id,
            owner,
        },
        *limits,
    )?;
    Ok(lunco_core::CommandOutcome::Pending)
}

#[cfg(feature = "rhai")]
#[on_command(RunRhaiToolHook)]
fn on_run_rhai_tool_hook(
    trigger: On<RunRhaiToolHook>,
    active: Res<ActiveCommandId>,
    pending_request: Res<PendingApiRequest>,
    mut pending: ResMut<PendingWorldScripts>,
    limits: Res<WorldScriptExecutionLimits>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    guard: Option<Res<lunco_core_session::SyncApplyGuard>>,
    scene: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    tools: Res<lunco_tools::ToolRegistry>,
) -> Result<lunco_core::CommandOutcome, String> {
    let cmd = trigger.event();
    // Omitted request ownership is supplied by the binding.
    let binding = cmd.binding.as_ref();
    let execution = WorldScriptExecution::for_command(active.origin(), guard.and_then(|g| g.0));
    (|| {
        execution.validate_target(scene.as_deref())?;
        let owner = WorldToolOwner::capture(
            &tools,
            &cmd.tool,
            &cmd.hook,
            execution.twin_owner(
                cmd.owner_twin_id
                    .or_else(|| binding.and_then(|b| b.owner_twin_id)),
            )?,
            workspace.as_deref(),
            scene.as_deref(),
            binding,
        )
        .inspect_err(|error| warn!("[rhai] {error}"))?;
        let id = active.get().unwrap_or(0);
        let correlation_id =
            (pending_request.correlation_id != 0).then_some(pending_request.correlation_id);
        pending.enqueue_ui(
            PendingWorldScript::Tool {
                id,
                tool: cmd.tool.clone(),
                hook: cmd.hook.clone(),
                args: cmd.args.clone(),
                execution,
                correlation_id,
                owner,
            },
            *limits,
        )?;
        Ok(lunco_core::CommandOutcome::Pending)
    })()
}

/// Attach a persistent rhai scenario to an entity — the scenario-loading entry
/// point for the API / MCP / UI / ROS2. Registers the source as a
/// `ScriptDocument` and attaches a `ScriptedModel { Rhai }` to `target`, so the
/// per-entity runtime can build a native `task(me, ctx)` tree and run optional
/// lifecycle/event hooks.
///
/// Idempotent + HOT-RELOAD: re-running on an entity that already has a scenario
/// reuses its document id and bumps the generation, so `tick_rhai_models`
/// recompiles in place (state reset) instead of leaking documents.
#[cfg(feature = "rhai")]
// `reflect_default` registers `ReflectDefault` (+ the manual `Default` below) so
// the reflect deserializer can construct commands with omitted optional fields.
// `#[Command(default)]` is not used because these commands have an explicit
// semantic default for their host and scenario lifecycle.
#[Command(reflect_default, simulation)]
pub struct RunScenario {
    #[authz_target]
    pub target: Entity,
    pub source: String,
    /// Optional typed scenario parameters (e.g.
    /// `{"speed":1.5,"target":"rover_b"}`). Rhai receives them as the
    /// explicit `ctx` argument of lifecycle/program hooks. Omitted → `{}`.
    #[serde(default)]
    #[reflect(default)]
    pub params: ScenarioParameters,
    /// Behavior of this scenario when the active scene is replaced. `retain`
    /// keeps a stable orchestration host alive; `restart` runs `on_start` again
    /// after the replacement is ready.
    #[serde(default)]
    #[reflect(default)]
    pub reload_policy: ScenarioReloadPolicy,
}

/// Attach a file-backed Rhai scenario to a scenario host. The asset is loaded
/// through the normal Bevy asset graph, so imports, Twin ownership, wasm, and
/// hot reload use the same path as USD-authored scenarios. This is the generic
/// launch seam for authored flows; no domain-specific catalog or host is
/// required.
#[cfg(feature = "rhai")]
#[Command(reflect_default, simulation)]
pub struct RunScenarioAsset {
    #[authz_target]
    /// Scenario host. Omitted requests use the active `WorldRoot`.
    #[serde(default)]
    #[reflect(default)]
    pub target: Option<Entity>,
    /// Root-qualified script asset (`lunco://...` or `twin://...`).
    pub source_asset: String,
    /// Optional typed scenario parameters. Rhai receives them as the explicit
    /// `ctx` argument of lifecycle/program hooks. Omitted → `{}`.
    #[serde(default)]
    #[reflect(default)]
    pub params: ScenarioParameters,
    /// Optional scene asset to request before the scenario starts. The scene
    /// transition remains owned by the USD scene command layer; this field
    /// only composes the generic scenario-launch request with that lifecycle.
    #[serde(default)]
    #[reflect(default)]
    pub scene_asset: String,
    /// Lifecycle behavior when the active scene is replaced.
    #[serde(default)]
    #[reflect(default)]
    pub reload_policy: ScenarioReloadPolicy,
    /// Twin identity that owns the running scenario. Application assets can be
    /// launched for a Twin by passing the identity from their Twin-scoped menu
    /// entry; omitted values inherit a Twin route or a `twin://` source.
    #[serde(default)]
    #[reflect(default)]
    pub owner_twin_id: Option<u64>,
}

#[cfg(feature = "rhai")]
impl Default for RunScenarioAsset {
    fn default() -> Self {
        Self {
            target: None,
            source_asset: String::new(),
            params: ScenarioParameters::default(),
            scene_asset: String::new(),
            reload_policy: ScenarioReloadPolicy::Retain,
            owner_twin_id: None,
        }
    }
}

#[cfg(feature = "rhai")]
impl Default for RunScenario {
    fn default() -> Self {
        Self {
            target: Entity::PLACEHOLDER,
            source: String::new(),
            params: ScenarioParameters::default(),
            reload_policy: ScenarioReloadPolicy::Retain,
        }
    }
}

#[cfg(feature = "rhai")]
fn reserve_attached_scenario_preparation(
    target: Entity,
    document_id: u64,
    generation: u64,
    parameters_revision: u64,
    twin_owner: Option<lunco_scripting::TwinOwnedScript>,
    coordinator: &lunco_core::SceneTransitionCoordinator,
    admissions: &mut ScenarioPreparationAdmissions,
    progress: &mut lunco_core_runtime::SimulationProgress,
) {
    let twin = twin_owner.map(|owner| owner.twin);
    let lease = lunco_scripting::scenario::ScenarioLease {
        twin,
        scene: twin.and_then(|_| coordinator.completed_generation()),
    };
    admissions.reserve(
        target,
        document_id,
        generation,
        parameters_revision,
        lease,
        progress,
    );
}

#[cfg(feature = "rhai")]
#[on_command(RunScenario)]
fn on_run_scenario(
    _t: On<RunScenario>,
    entities: Query<Entity>,
    world_root: Query<Entity, With<lunco_spatial::WorldRoot>>,
    mut registry: ResMut<ScriptRegistry>,
    q_existing: Query<&ScriptedModel>,
    guard: Option<Res<lunco_core_session::SyncApplyGuard>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    coordinator: Res<lunco_core::SceneTransitionCoordinator>,
    mut admissions: ResMut<ScenarioPreparationAdmissions>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let target = resolve_scenario_target(Some(cmd.target), &entities, &world_root, &mut commands)?;
    let twin_owner = resolve_scenario_twin_owner(workspace.as_deref(), None, None, false)?;
    let parameters_revision = q_existing
        .get(target)
        .map(|model| model.parameters_revision.wrapping_add(1))
        .unwrap_or(0);
    let (doc_id_raw, generation) = attach_rhai_scenario(
        target,
        cmd.source.clone(),
        cmd.params.clone(),
        // A `RunScenario` carries SOURCE TEXT, not a location — there is no asset
        // id to anchor a relative import against.
        None,
        ScenarioSourceMode::UserEdit,
        false,
        twin_owner,
        cmd.reload_policy,
        guard.and_then(|g| g.0),
        &mut registry,
        &q_existing,
        &mut commands,
    )?;
    reserve_attached_scenario_preparation(
        target,
        doc_id_raw,
        generation,
        parameters_revision,
        twin_owner,
        &coordinator,
        &mut admissions,
        &mut progress,
    );
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({ "document_id": doc_id_raw, "generation": generation }),
    ))
}

#[cfg(feature = "rhai")]
#[on_command(RunScenarioAsset)]
fn on_run_scenario_asset(
    trigger: On<RunScenarioAsset>,
    entities: Query<Entity>,
    world_root: Query<Entity, With<lunco_spatial::WorldRoot>>,
    twin_hosts: Query<(Entity, &TwinScenarioHost)>,
    asset_server: Res<AssetServer>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    guard: Option<Res<lunco_core_session::SyncApplyGuard>>,
    mut admissions: ResMut<ScenarioPreparationAdmissions>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    active_command: Res<lunco_core::ActiveCommandId>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let cmd = trigger.event();
    if cmd.source_asset.trim().is_empty() {
        return Err("RunScenarioAsset: source_asset must not be empty".to_string());
    }
    let path = lunco_assets_core::engine_asset_uri(&cmd.source_asset);
    let path = lunco_assets_core::asset_path::load_source_uri(&path, roots.as_deref())
        .map_err(|error| format!("RunScenarioAsset: {error}"))?;
    let owner_twin = resolve_scenario_twin_owner(
        workspace.as_deref(),
        cmd.owner_twin_id,
        Some(&cmd.source_asset),
        true,
    )?;
    let scene = if cmd.scene_asset.trim().is_empty() {
        None
    } else {
        let scene = lunco_assets_core::engine_asset_uri(&cmd.scene_asset);
        if scene.is_empty() {
            return Err("RunScenarioAsset: scene_asset is not a valid asset path".to_string());
        }
        Some(scene)
    };
    let target = match (cmd.target, owner_twin) {
        (Some(requested), _) => {
            resolve_scenario_target(Some(requested), &entities, &world_root, &mut commands)?
        }
        (None, Some(owner)) => twin_hosts
            .iter()
            .find(|(_, host)| host.0 == owner.twin)
            .map(|(entity, _)| entity)
            .unwrap_or_else(|| {
                // The session identity owner admits this runtime host before
                // scenario execution. Its identity lets declared simulation
                // reads resolve the calling actor through the API registry.
                commands
                    .spawn((
                        TwinScenarioHost(owner.twin),
                        owner,
                        lunco_core::Provenance::Authoritative,
                    ))
                    .id()
            }),
        (None, None) => resolve_scenario_target(None, &entities, &world_root, &mut commands)?,
    };
    let source_preparation = admissions.acquire_source_preparation(&path, &mut progress);
    let handle = asset_server.load::<lunco_scripting_rhai_world::source_asset::RhaiSource>(path);
    let command_id = active_command.get();
    let request = PendingScenarioAsset {
        command_id,
        source_preparation,
        handle,
        params: cmd.params.clone(),
        reload_policy: cmd.reload_policy,
        authority: guard.and_then(|g| g.0),
        owner_twin,
    };
    commands.queue(move |world: &mut World| {
        admit_requested_source(world, target, request);
    });
    if let Some(scene) = scene {
        // This is an intent, not a direct USD load. The USD scene owner still
        // resolves/composes the stage and publishes the completion edge that
        // opens scenario execution.
        commands.trigger(lunco_core::SceneTransitionIntent::load(scene, ""));
    }
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({ "status": "queued" }),
    ))
}

#[cfg(feature = "rhai")]
fn resolve_scenario_twin_owner(
    workspace: Option<&lunco_workspace::WorkspaceResource>,
    explicit_twin_id: Option<u64>,
    source_asset: Option<&str>,
    close_document: bool,
) -> Result<Option<lunco_scripting::TwinOwnedScript>, String> {
    let active_twin = workspace.and_then(|workspace| workspace.active_twin);
    let route = bridge_core::execution_context()
        .route
        .filter(|route| route.scope == lunco_core::RuntimeScope::Twin);
    let routed_twin = route.and_then(|route| route.owner_id.map(lunco_workspace::TwinId::new));
    if route.is_some() && routed_twin.is_none() && explicit_twin_id.is_none() {
        return Err("Twin-scoped scenario request has no Twin owner identity".to_string());
    }
    let asset_twin = if source_asset
        .and_then(lunco_assets_core::parse_twin_uri)
        .is_some()
    {
        Some(active_twin.ok_or_else(|| {
            "Twin-backed scenario asset was requested without an active Twin".to_string()
        })?)
    } else {
        None
    };
    if let (Some(routed), Some(explicit)) = (routed_twin, explicit_twin_id) {
        if routed.raw() != explicit {
            return Err(format!(
                "scenario owner Twin {explicit} does not match execution route Twin {}",
                routed.raw()
            ));
        }
    }
    let owner = explicit_twin_id
        .map(lunco_workspace::TwinId::new)
        .or(routed_twin)
        .or(asset_twin);
    let Some(twin) = owner else {
        return Ok(None);
    };
    let Some(workspace) = workspace else {
        return Err(format!(
            "scenario owner Twin {} cannot be validated without a workspace",
            twin.raw()
        ));
    };
    if workspace.active_twin != Some(twin) || workspace.twin(twin).is_none() {
        return Err(format!(
            "scenario owner Twin {} is no longer the active Twin",
            twin.raw()
        ));
    }
    Ok(Some(lunco_scripting::TwinOwnedScript {
        twin,
        close_document,
    }))
}

#[cfg(feature = "rhai")]
fn resolve_embedded_scenario_twin_owner(
    stage_source: Option<&str>,
    source_asset: Option<&str>,
    workspace: Option<&lunco_workspace::WorkspaceResource>,
    twin_roots: Option<&lunco_assets_core::twin_source::TwinRoots>,
    replicated_scene: Option<&lunco_workspace::ReplicatedSceneOwner>,
) -> Result<Option<lunco_scripting::TwinOwnedScript>, String> {
    let Some((stage_authority, _)) = stage_source.and_then(lunco_assets_core::parse_twin_uri)
    else {
        return resolve_scenario_twin_owner(workspace, None, source_asset, true);
    };

    // The scene's own Twin and the Twins it uses may bring scripts.
    if let Some((source_authority, _)) = source_asset.and_then(lunco_assets_core::parse_twin_uri)
        && source_authority != stage_authority
        && !twin_roots
            .map_or(Ok(false), |roots| {
                roots.uses(stage_authority, source_authority)
            })
            .map_err(|error| format!("cannot read the Twins of the scene: {error}"))?
    {
        return Err(
            "The script belongs to a Twin that the scene's Twin does not use; declare it in \
             [[dependencies]]"
                .to_owned(),
        );
    }

    // A network client mounts the host's scene without a workspace Twin. Its
    // scripts belong to that scene alone and are wound down with it.
    if replicated_scene.is_some_and(|scene| scene.authority == stage_authority) {
        return Ok(None);
    }

    let workspace =
        workspace.ok_or_else(|| "Twin-backed USD scene has no workspace owner".to_owned())?;
    let twin_roots =
        twin_roots.ok_or_else(|| "Twin-backed USD scene has no Twin asset registry".to_owned())?;
    let mut owner = None;
    for (twin_id, twin) in workspace.twins() {
        let authority = twin_roots
            .authority_for_root(&twin.root)
            .map_err(|error| format!("cannot resolve workspace Twin authority: {error}"))?;
        if authority.as_deref() == Some(stage_authority) {
            if owner.replace(twin_id).is_some() {
                return Err("Twin scene mount resolves to more than one workspace Twin".to_owned());
            }
        }
    }
    let owner = owner.ok_or_else(|| "Twin scene mount has no open workspace Twin".to_owned())?;
    resolve_scenario_twin_owner(workspace.into(), Some(owner.raw()), source_asset, true)
}

/// Marker for an isolated host created for one Twin-owned asset scenario.
/// Removing the Twin releases this entity as well as its scenario document.
#[cfg(feature = "rhai")]
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwinScenarioHost(pub lunco_workspace::TwinId);

#[cfg(feature = "rhai")]
fn resolve_scenario_target(
    requested: Option<Entity>,
    entities: &Query<Entity>,
    world_root: &Query<Entity, With<lunco_spatial::WorldRoot>>,
    commands: &mut Commands,
) -> Result<Entity, String> {
    if let Some(requested) = requested {
        if requested != Entity::PLACEHOLDER {
            if entities.get(requested).is_ok() {
                return Ok(requested);
            }
            return Err(format!("scenario target {requested:?} does not exist"));
        }
    }
    let target = world_root
        .iter()
        .next()
        .ok_or_else(|| "RunScenarioAsset: no WorldRoot exists for the default host".to_string())?;
    // The session owner admits runtime-instance identity before lifecycle
    // execution, allowing this persistent Application host's declared queries.
    commands
        .entity(target)
        .try_insert(lunco_core::Provenance::Authoritative);
    Ok(target)
}

/// Register a rhai source as a `ScriptDocument` and attach a `ScriptedModel` to
/// `target`, reusing the doc id (hot-reload, generation bump) if one already
/// exists. Shared by `RunScenario` and `RunTimeline`. Returns `(doc_id, generation)`.
#[cfg(feature = "rhai")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScenarioSourceMode {
    /// An explicit editor/API source edit. It is a ScriptOp and therefore
    /// undoable, journaled, and replayable through the script document host.
    UserEdit,
    /// Source projected from an authored USD prim or an asset file. That owner
    /// already journals/persists the source change, so this refreshes the
    /// script projection without creating a duplicate ScriptOp.
    External,
    /// A generated runtime program such as a timeline executor. It changes the
    /// running program but is not an authored source edit.
    Runtime,
}

#[cfg(feature = "rhai")]
fn attach_rhai_scenario(
    target: Entity,
    source: String,
    params: ScenarioParameters,
    // Canonical asset id this source was loaded from (`twin://ep1/main.rhai`), or
    // `None` for a source that is not file-backed — an inline USD `info:sourceCode`,
    // a `RunScenario` string off the wire, a generated timeline executor. `None`
    // is a real, expected state, not a missing value: such a script has no
    // location, so a RELATIVE `import` in it cannot be anchored and must fail
    // rather than silently resolve against some invented root.
    asset_id: Option<String>,
    source_mode: ScenarioSourceMode,
    // Whether the scenario document is owned by the authored scene and must
    // be wound down with that scene.
    scene_owned: bool,
    twin_owner: Option<lunco_scripting::TwinOwnedScript>,
    reload_policy: ScenarioReloadPolicy,
    authority: Option<lunco_command_contracts::SessionId>,
    registry: &mut ScriptRegistry,
    q_existing: &Query<&ScriptedModel>,
    commands: &mut Commands,
) -> Result<(u64, u64), String> {
    let source_is_file_backed = asset_id.is_some();
    // Reuse the doc id if a scenario is already attached (hot-reload), else mint.
    let existing = q_existing.get(target).ok().and_then(|m| m.document_id);
    let doc_id_raw = existing.unwrap_or_else(|| DocumentId::fresh().raw());

    if let Some(id) = existing {
        let doc_id = DocumentId::new(id);
        let source_changed = registry
            .documents
            .get(&doc_id)
            .is_some_and(|host| host.document().source != source);
        if source_changed {
            match source_mode {
                ScenarioSourceMode::UserEdit => {
                    registry
                        .apply(
                            doc_id,
                            lunco_scripting::doc::ScriptOp::SetSource(source.clone()),
                        )
                        .map_err(|reject| format!("scenario source edit rejected: {reject:?}"))?;
                }
                ScenarioSourceMode::External | ScenarioSourceMode::Runtime => {
                    registry.reload_external_source(doc_id, &source);
                }
            }
        }
        let host = registry
            .documents
            .get_mut(&doc_id)
            .ok_or_else(|| format!("script document {doc_id} disappeared during attach"))?;
        host.document_mut().asset_id = asset_id;
    } else {
        let mut doc = ScriptDocument::new(doc_id_raw, ScriptLanguage::Rhai, source);
        // Script IDENTITY is carried on the document because the runtime
        // recompiles from it and uses the asset id as the relative-import
        // anchor. A missing id is meaningful for inline/generated sources.
        doc.asset_id = asset_id;
        registry.insert_document(DocumentId::new(doc_id_raw), doc);
    }

    let parameters_revision = q_existing
        .get(target)
        .map(|model| model.parameters_revision.wrapping_add(1))
        .unwrap_or(0);
    commands.entity(target).try_insert((
        ScriptedModel {
            document_id: Some(doc_id_raw),
            language: Some(ScriptLanguage::Rhai),
            reload_policy,
            parameters: params,
            parameters_revision,
            ..default()
        },
        // §3.4: the session this scenario's cmd()s are gated against. Always
        // (re)inserted so a hot-reload relaunch refreshes it; `None` = ungated.
        lunco_scripting::scenario::ScriptAuthority(authority),
    ));
    if scene_owned {
        commands
            .entity(target)
            .try_insert(lunco_scripting::SceneOwnedScript);
    } else {
        commands
            .entity(target)
            .remove::<lunco_scripting::SceneOwnedScript>();
    }
    if let Some(twin_owner) = twin_owner {
        commands.entity(target).try_insert(twin_owner);
    } else {
        commands
            .entity(target)
            .remove::<lunco_scripting::TwinOwnedScript>();
    }
    if !source_is_file_backed {
        commands
            .entity(target)
            .remove::<ScenarioAssetId>()
            .remove::<ScenarioAssetHandle>();
    }
    commands.entity(target).remove::<PendingScenarioAsset>();

    let generation = registry
        .documents
        .get(&DocumentId::new(doc_id_raw))
        .map(|host| host.document().generation)
        .ok_or_else(|| format!("script document {doc_id_raw} missing after attach"))?;
    Ok((doc_id_raw, generation))
}

/// A generic file-backed scenario waiting for its root asset and import graph
/// to finish loading. It is deliberately a component on the target entity, so
/// the request follows the same lifecycle and ownership boundary as the
/// scenario it will replace.
#[cfg(feature = "rhai")]
#[derive(Component, Debug, Clone)]
pub struct PendingScenarioAsset {
    source_preparation: lunco_core_runtime::SimulationProgressKey,
    pub handle: Handle<lunco_scripting_rhai_world::source_asset::RhaiSource>,
    pub params: ScenarioParameters,
    pub reload_policy: ScenarioReloadPolicy,
    pub authority: Option<lunco_command_contracts::SessionId>,
    /// Twin owner captured when the request was admitted.
    pub owner_twin: Option<lunco_scripting::TwinOwnedScript>,
    /// The requesting command, which records a source that cannot be run.
    pub command_id: Option<u64>,
}

#[cfg(feature = "rhai")]
fn admit_requested_source(world: &mut World, target: Entity, request: PendingScenarioAsset) {
    let key = request.source_preparation;
    let command_id = request.command_id;
    match world.get_entity_mut(target) {
        Ok(mut entity) => {
            entity.insert(request);
        }
        Err(_) => {
            world
                .resource_mut::<lunco_core_runtime::SimulationProgress>()
                .release(key);
            let error =
                format!("RunScenarioAsset: target {target:?} retired before source admission");
            warn!("{error}");
            if let Some(command_id) = command_id {
                world
                    .resource_mut::<lunco_core::CommandResults>()
                    .record(command_id, Err(error));
            }
        }
    }
}

#[cfg(feature = "rhai")]
pub fn release_requested_source(
    event: On<Discard<PendingScenarioAsset>>,
    requests: Query<&PendingScenarioAsset>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
) {
    let request = requests
        .get(event.entity)
        .expect("discarded source request exists");
    progress.release(request.source_preparation);
}

/// Retire the current program on a persistent host as soon as a replacement
/// asset request is admitted. Waiting for the new import graph to finish would
/// let the previous scenario restart on a newly composed scene.
#[cfg(feature = "rhai")]
pub fn retire_replaced_scenario_assets(
    world: &mut World,
    mut pending: Local<QueryState<Entity, With<PendingScenarioAsset>>>,
) {
    let targets: Vec<_> = pending.iter(world).collect();
    for entity in targets {
        let attached_scenario = world.get::<ScriptedModel>(entity).is_some()
            || world.get::<ScenarioAssetHandle>(entity).is_some()
            || world.get::<ScenarioAssetId>(entity).is_some();
        if !attached_scenario {
            continue;
        }
        let document_id = world
            .get::<ScriptedModel>(entity)
            .and_then(|model| model.document_id);
        let twin_owner = world
            .get::<lunco_scripting::TwinOwnedScript>(entity)
            .copied();
        let close_document = twin_owner.is_some_and(|owner| owner.close_document)
            || world
                .get::<lunco_scripting::SceneOwnedScript>(entity)
                .is_some();
        if let Some(owner) = twin_owner {
            lunco_scripting::scenario::ScenarioDriver::<
                lunco_scripting_rhai_world::world_bridge::RhaiScenarioRuntime,
            >::stop_entity_for_twin(world, entity, owner.twin);
        } else {
            lunco_scripting::scenario::ScenarioDriver::<
                lunco_scripting_rhai_world::world_bridge::RhaiScenarioRuntime,
            >::stop_entity(world, entity);
        }
        if let Ok(mut entity_mut) = world.get_entity_mut(entity) {
            entity_mut
                .remove::<ScriptedModel>()
                .remove::<lunco_scripting::scenario::ScriptAuthority>()
                .remove::<lunco_scripting::TwinOwnedScript>()
                .remove::<lunco_scripting::SceneOwnedScript>()
                .remove::<ScenarioAssetId>()
                .remove::<ScenarioAssetHandle>();
        }
        if close_document
            && let Some(document_id) = document_id
            && let Some(mut registry) = world.get_resource_mut::<ScriptRegistry>()
        {
            registry.documents.remove(&DocumentId::new(document_id));
        }
    }
}

/// Resolve [`RunScenarioAsset`] requests once the root and all imported source
/// assets are ready, then use the same attach funnel as inline/API scenarios.
#[cfg(feature = "rhai")]
pub fn attach_requested_scenarios(
    q: Query<(Entity, &PendingScenarioAsset, Option<&TwinScenarioHost>)>,
    assets: Res<Assets<lunco_scripting_rhai_world::source_asset::RhaiSource>>,
    asset_server: Res<AssetServer>,
    mut driver: ResMut<
        lunco_scripting::scenario::ScenarioDriver<
            lunco_scripting_rhai_world::world_bridge::RhaiScenarioRuntime,
        >,
    >,
    mut registry: ResMut<ScriptRegistry>,
    q_existing: Query<&ScriptedModel>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    datasets: Option<Res<lunco_assets_datasets::DatasetRegistry>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mount: Option<Res<lunco_core::SceneMountState>>,
    mut results: ResMut<lunco_core::CommandResults>,
    mut commands: Commands,
) {
    for (entity, request, twin_host) in q.iter() {
        let dedicated_host = twin_host.is_some();
        if request.owner_twin.is_some_and(|owner| {
            workspace.as_deref().is_none_or(|workspace| {
                workspace.active_twin != Some(owner.twin) || workspace.twin(owner.twin).is_none()
            })
        }) {
            info!(
                "[rhai] dropped scenario asset completion for a Twin that is no longer active ({entity:?})"
            );
            discard_pending_scenario_asset(&mut commands, entity, dedicated_host);
            continue;
        }
        if lunco_scripting_rhai_world::source_asset::required_source_data_wait(
            &request.handle,
            &assets,
            &asset_server,
            datasets.as_deref(),
            roots.as_deref(),
            mount.as_ref().and_then(|mount| mount.active_root()),
            &mut commands,
        )
        .is_some()
        {
            continue;
        }
        match driver.runtime.try_commit_asset_dependency_closure(
            &request.handle,
            &assets,
            &asset_server,
        ) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                reject_requested_scenario(&mut commands, &mut results, request, error);
                discard_pending_scenario_asset(&mut commands, entity, dedicated_host);
                continue;
            }
        }
        let Some(source) = assets.get(&request.handle) else {
            // Native load completion precedes main-world Assets publication.
            // Retain the request and its admission until the value is visible.
            continue;
        };
        let Some(asset_id) = asset_server
            .get_path(&request.handle)
            .map(|path| lunco_scripting_rhai_world::source_asset::canonical_asset_id(&path))
        else {
            let error = "the loaded source has no resolved asset identity".to_string();
            reject_requested_scenario(&mut commands, &mut results, request, error);
            discard_pending_scenario_asset(&mut commands, entity, dedicated_host);
            continue;
        };
        let pending = request;
        let request = request.clone();
        match attach_rhai_scenario(
            entity,
            source.text.clone(),
            request.params,
            Some(asset_id),
            ScenarioSourceMode::External,
            false,
            request.owner_twin,
            request.reload_policy,
            request.authority,
            &mut registry,
            &q_existing,
            &mut commands,
        ) {
            Ok(_) => {
                commands
                    .entity(entity)
                    .try_insert(ScenarioAssetHandle(request.handle))
                    .remove::<PendingScenarioAsset>();
            }
            Err(error) => {
                reject_requested_scenario(&mut commands, &mut results, pending, error);
                discard_pending_scenario_asset(&mut commands, entity, dedicated_host);
            }
        }
    }
}

/// End one `RunScenarioAsset` request whose program cannot run. The request
/// is the caller's, so the simulation keeps running: the command records the
/// failure and the runtime error reaches Recent events.
#[cfg(feature = "rhai")]
fn reject_requested_scenario(
    commands: &mut Commands,
    results: &mut lunco_core::CommandResults,
    request: &PendingScenarioAsset,
    error: String,
) {
    let source = request
        .handle
        .path()
        .map_or_else(|| "<unknown source>".to_string(), ToString::to_string);
    let message = format!("RunScenarioAsset: cannot run `{source}`: {error}");
    warn!("{message}");
    if let Some(command_id) = request.command_id {
        results.record(command_id, Err(message.clone()));
    }
    commands.trigger(lunco_core::RuntimeError {
        name: "scenario-request-rejected".into(),
        message,
    });
}

#[cfg(feature = "rhai")]
fn discard_pending_scenario_asset(commands: &mut Commands, entity: Entity, dedicated_host: bool) {
    if dedicated_host {
        commands.entity(entity).despawn();
    } else {
        commands.entity(entity).remove::<PendingScenarioAsset>();
    }
}

/// LOAD half of USD-embedded scenario persistence: drain entities the USD loader
/// stamped with [`lunco_core::EmbeddedScenarioSource`] (an `info:sourceCode`
/// attribute on their prim), attaching each as a running rhai scenario and
/// removing the marker. Attaches by `Entity` directly — no gid round-trip — so it
/// works the instant the prim spawns. The loader (`lunco-usd-bevy`) and this
/// runtime stay decoupled via the lunco-core marker.
#[cfg(feature = "rhai")]
pub fn attach_embedded_scenarios(
    q: Query<
        (
            Entity,
            &lunco_core::EmbeddedScenarioSource,
            Option<&ScenarioAssetId>,
            Option<&lunco_usd_bevy_scene::UsdPrimPath>,
        ),
        // The marker is removed after this system attaches the source, so an
        // existing model here means the authored program changed in place. The
        // attach funnel reuses its document id and advances its generation;
        // ScenarioDriver then performs the normal stop -> compile -> start
        // transition without recreating the owning USD entity.
        (),
    >,
    mut registry: ResMut<ScriptRegistry>,
    q_existing: Query<&ScriptedModel>,
    asset_server: Option<Res<AssetServer>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    twin_roots: Option<Res<lunco_assets_core::twin_source::TwinRoots>>,
    replicated_scene: Option<Res<lunco_core_session::ReplicatedScene>>,
    (libraries, sources): (
        Res<lunco_scripting_rhai_world::tool_libs::PendingTwinTools>,
        Res<Assets<lunco_scripting_rhai_world::source_asset::RhaiSource>>,
    ),
    mut admissions: ResMut<ScenarioPreparationAdmissions>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut commands: Commands,
) {
    for (entity, embedded, asset_id, prim_path) in q.iter() {
        // A source from a file waited for its libraries before it came here.
        if asset_id.is_none()
            && let Some(library) = libraries.awaited_by_text(&embedded.0, &sources)
        {
            admissions.reserve_source(entity, &mut progress);
            admissions.describe_source(
                entity,
                format!("An authored scenario waits for the script library `{library}`"),
                &mut progress,
            );
            continue;
        }
        let source_asset = asset_id.map(|id| id.0.as_str());
        let subject = || match (source_asset, prim_path) {
            (Some(source), _) => source.to_owned(),
            (None, Some(prim)) => prim.path.clone(),
            (None, None) => format!("{entity:?}"),
        };
        let stage_source = match prim_path {
            Some(prim_path) => match asset_server
                .as_deref()
                .and_then(|server| server.get_path(prim_path.stage_handle.id()))
            {
                Some(path) => Some(path.to_string()),
                None => {
                    if let Some(faults) = faults.as_deref_mut() {
                        faults.raise(
                            "scenario-source-failed",
                            None,
                            subject(),
                            "Cannot resolve the authored scenario's USD stage identity",
                        );
                    }
                    error!(
                        "[rhai] cannot resolve USD stage identity for embedded scenario {entity:?}"
                    );
                    commands
                        .entity(entity)
                        .remove::<lunco_core::EmbeddedScenarioSource>();
                    admissions.cancel_source(entity, &mut progress);
                    continue;
                }
            },
            None => None,
        };
        let twin_owner = match resolve_embedded_scenario_twin_owner(
            stage_source.as_deref(),
            source_asset,
            workspace.as_deref(),
            twin_roots.as_deref(),
            replicated_scene
                .as_deref()
                .and_then(|scene| scene.0.as_ref()),
        ) {
            Ok(owner) => owner,
            Err(error) => {
                if let Some(faults) = faults.as_deref_mut() {
                    faults.raise("scenario-source-failed", None, subject(), &error);
                }
                error!("[rhai] embedded scenario ownership rejected for {entity:?}: {error}");
                commands
                    .entity(entity)
                    .remove::<lunco_core::EmbeddedScenarioSource>();
                admissions.cancel_source(entity, &mut progress);
                continue;
            }
        };
        match attach_rhai_scenario(
            entity,
            embedded.0.clone(),
            ScenarioParameters::default(),
            // Present only for the FILE-backed path below; inline `info:sourceCode`
            // authored straight into USD legitimately has no asset id.
            asset_id.map(|id| id.0.clone()),
            ScenarioSourceMode::External,
            true,
            twin_owner,
            ScenarioReloadPolicy::Retain,
            // Scene-authored (loaded by the host from USD) → host-trusted, ungated.
            None,
            &mut registry,
            &q_existing,
            &mut commands,
        ) {
            Ok(_) => {
                commands
                    .entity(entity)
                    .remove::<lunco_core::EmbeddedScenarioSource>();
            }
            Err(error) => {
                if let Some(faults) = faults.as_deref_mut() {
                    faults.raise("scenario-source-failed", None, subject(), &error);
                }
                error!("[rhai] embedded scenario attach rejected for {entity:?}: {error}");
                admissions.cancel_source(entity, &mut progress);
            }
        }
        commands.entity(entity).remove::<ScenarioAssetId>();
        if asset_id.is_none() {
            // Inline source replaced a previous file-backed scenario. Its old
            // root handle must leave with the old source; otherwise the Bevy
            // dependency graph would keep an unrelated Twin asset resident.
            commands.entity(entity).remove::<ScenarioAssetHandle>();
        }
    }
}

/// The canonical asset id (`twin://ep1/main.rhai`) a pending
/// [`lunco_core::EmbeddedScenarioSource`] was loaded from — the anchor a relative
/// `import` inside that script resolves against.
///
/// A SIBLING component rather than a second field on `EmbeddedScenarioSource`,
/// for two reasons:
///
/// 1. `EmbeddedScenarioSource` is also stamped by `lunco-usd-bevy` for INLINE
///    `info:sourceCode` sources, which have no asset id at all. A second field would
///    force that construction site (and the tests) to supply a value for
///    something that genuinely does not exist, and the natural filler — `""` —
///    is exactly the "empty anchor that silently resolves against another root"
///    that `ScriptSources::canonical_id` is written to avoid. Absence of the
///    component says "not file-backed" unambiguously.
/// 2. Only this crate can compute the id (it owns the load) and only this crate
///    consumes it, so the contract does not need to live in `lunco-core`.
#[cfg(feature = "rhai")]
#[derive(Component, Debug, Clone)]
pub struct ScenarioAssetId(pub String);

/// The Bevy ownership edge for a file-backed scenario.
///
/// The scenario entity owns its root `RhaiSource` handle for exactly as long as
/// the scenario is alive. `RhaiSource` owns the handles for its imported sources
/// through its dependency field, so the asset graph — rather than the global
/// synchronous import registry — controls residency and Twin teardown.
#[cfg(feature = "rhai")]
#[derive(Component, Debug, Clone)]
pub struct ScenarioAssetHandle(pub Handle<lunco_scripting_rhai_world::source_asset::RhaiSource>);

/// Exact source admission retained until attachment or retirement. Failed
/// authored sources retain the hold until their path is replaced or removed.
#[cfg(feature = "rhai")]
#[derive(Component)]
pub struct EmbeddedSourcePreparation {
    failed: bool,
}

/// Reserve authoritative admission as soon as USD publishes a source path.
/// The loaded document and compiler then take over at the serial attachment
/// boundary; asset completion cannot choose the first simulation tick.
#[cfg(feature = "rhai")]
pub fn admit_embedded_source(
    event: On<Insert<lunco_core::EmbeddedScenarioPath>>,
    mut preparations: Query<&mut EmbeddedSourcePreparation>,
    mut admissions: ResMut<ScenarioPreparationAdmissions>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut commands: Commands,
) {
    admissions.reserve_source(event.entity, &mut progress);
    if let Ok(mut preparation) = preparations.get_mut(event.entity) {
        preparation.failed = false;
    } else {
        commands
            .entity(event.entity)
            .insert(EmbeddedSourcePreparation { failed: false });
    }
}

#[cfg(feature = "rhai")]
pub fn retire_embedded_source(
    event: On<Remove<lunco_core::EmbeddedScenarioPath>>,
    sources: Query<(), With<lunco_core::EmbeddedScenarioSource>>,
    mut admissions: ResMut<ScenarioPreparationAdmissions>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut commands: Commands,
) {
    // Successful resolution installs the source before removing its path.
    // Keep that actor's hold for the document/compilation handoff.
    if !sources.contains(event.entity) {
        admissions.cancel_source(event.entity, &mut progress);
    }
    commands
        .entity(event.entity)
        .try_remove::<EmbeddedSourcePreparation>();
}

/// Seconds a scenario source may wait for one thing before it is reported.
#[cfg(feature = "rhai")]
const SOURCE_WAIT_REPORT_S: f64 = 30.0;
/// Producer and code of the finding for a scenario source that keeps waiting.
#[cfg(feature = "rhai")]
const SOURCE_WAIT_PRODUCER: &str = "scenario-source";
#[cfg(feature = "rhai")]
const SOURCE_WAIT_CODE: &str = "scenario-source-waiting";

/// What an authored scenario source waits for, and since when.
#[cfg(feature = "rhai")]
#[derive(Debug, Clone, PartialEq)]
struct SourceWait {
    source: String,
    on: String,
    since: f64,
}

/// Names what each authored scenario source waits for. A source holds the
/// whole simulation, so its hold says what it needs, and a wait for one thing
/// that lasts [`SOURCE_WAIT_REPORT_S`] of real time becomes a finding. Slow
/// storage is not a failure: the hold stays, and the finding leaves with it.
#[cfg(feature = "rhai")]
#[derive(bevy::ecs::system::SystemParam)]
pub struct SourceWaits<'w, 's> {
    waits: Local<'s, std::collections::HashMap<Entity, SourceWait>>,
    time: Res<'w, Time<Real>>,
    findings: Option<ResMut<'w, lunco_core::RuntimeDiagnostics>>,
}

#[cfg(feature = "rhai")]
impl SourceWaits<'_, '_> {
    fn note(
        &mut self,
        entity: Entity,
        source: &bevy::asset::AssetPath<'static>,
        on: String,
        admissions: &mut ScenarioPreparationAdmissions,
        progress: &mut lunco_core_runtime::SimulationProgress,
    ) {
        let source = source.to_string();
        if self
            .waits
            .get(&entity)
            .is_some_and(|wait| wait.on == on && wait.source == source)
        {
            return;
        }
        admissions.describe_source(
            entity,
            format!("Loading authored scenario source `{source}`: waiting for {on}"),
            progress,
        );
        let since = self.time.elapsed_secs_f64();
        self.waits.insert(entity, SourceWait { source, on, since });
    }

    /// Forget the sources that no longer wait and publish the long waits.
    fn report(&mut self, waiting: impl Fn(Entity) -> bool) {
        self.waits.retain(|entity, _| waiting(*entity));
        let Some(findings) = self.findings.as_mut() else {
            return;
        };
        let now = self.time.elapsed_secs_f64();
        let mut current: Vec<_> = self
            .waits
            .values()
            .filter(|wait| now - wait.since >= SOURCE_WAIT_REPORT_S)
            .map(|wait| lunco_core::RuntimeDiagnostic {
                code: SOURCE_WAIT_CODE.into(),
                severity: lunco_core::DiagnosticSeverity::Warning,
                producer: SOURCE_WAIT_PRODUCER.into(),
                subject: wait.source.clone(),
                message: format!(
                    "The simulation cannot start: scenario source `{}` has waited more than \
                     {SOURCE_WAIT_REPORT_S} s for {}",
                    wait.source, wait.on
                ),
            })
            .collect();
        current.sort_by(|a, b| a.subject.cmp(&b.subject));
        current.dedup();
        let known = findings
            .findings
            .iter()
            .filter(|finding| finding.producer == SOURCE_WAIT_PRODUCER);
        if known.clone().eq(&current) {
            return;
        }
        for finding in &current {
            if !known.clone().any(|other| other == finding) {
                warn!("[scripting] {}", finding.message);
            }
        }
        findings.replace_producer(SOURCE_WAIT_PRODUCER, current);
    }
}

/// Resolve USD `info:sourceAsset` and its recursive imports through the native
/// asset owner, then transfer residency and admission to the attached program.
#[cfg(feature = "rhai")]
pub fn resolve_embedded_scenario_paths(
    mut q: Query<
        (
            Entity,
            &lunco_core::EmbeddedScenarioPath,
            &mut EmbeddedSourcePreparation,
        ),
        Without<lunco_core::EmbeddedScenarioSource>,
    >,
    source_owners: Query<(
        Option<&lunco_core::EmbeddedScenarioPath>,
        Option<&lunco_core::EmbeddedScenarioSource>,
        Option<&ScriptedModel>,
    )>,
    mut admissions: ResMut<ScenarioPreparationAdmissions>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    sources: Res<Assets<lunco_scripting_rhai_world::source_asset::RhaiSource>>,
    asset_server: Res<AssetServer>,
    mut driver: ResMut<
        lunco_scripting::scenario::ScenarioDriver<
            lunco_scripting_rhai_world::world_bridge::RhaiScenarioRuntime,
        >,
    >,
    mut pending: Local<
        std::collections::HashMap<
            Entity,
            (
                bevy::asset::AssetPath<'static>,
                Handle<lunco_scripting_rhai_world::source_asset::RhaiSource>,
            ),
        >,
    >,
    mut removed: RemovedComponents<lunco_core::EmbeddedScenarioPath>,
    mut waits: SourceWaits,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    datasets: Option<Res<lunco_assets_datasets::DatasetRegistry>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mount: Option<Res<lunco_core::SceneMountState>>,
    libraries: Res<lunco_scripting_rhai_world::tool_libs::PendingTwinTools>,
    mut commands: Commands,
) {
    admissions.retain_sources(
        |entity| {
            source_owners
                .get(entity)
                .is_ok_and(|(path, source, model)| {
                    path.is_some()
                        || source.is_some()
                        || model.is_some_and(|model| {
                            model.language == Some(ScriptLanguage::Rhai)
                                && model.document_id.is_some()
                        })
                })
        },
        &mut progress,
    );
    for entity in removed.read() {
        pending.remove(&entity);
    }
    for (entity, path, mut preparation) in q.iter_mut() {
        if preparation.failed {
            continue;
        }
        admissions.reserve_source(entity, &mut progress);
        if pending
            .get(&entity)
            .is_some_and(|(source, _)| *source != path.0)
        {
            pending.remove(&entity);
        }
        let (_, handle) = pending.entry(entity).or_insert_with(|| {
            // Projection has already admitted and resolved the typed load path.
            // Keep filesystem characters and asset labels separate through load.
            let uri = path.0.clone();
            let label = lunco_assets_core::asset_path::display_source_path(
                &uri.to_string(),
                roots.as_deref(),
            );
            info!("[scripting] loading scenario script `{label}` for {entity:?}");
            (path.0.clone(), asset_server.load(uri))
        });
        if let Some(wait) = lunco_scripting_rhai_world::source_asset::required_source_data_wait(
            handle,
            &sources,
            &asset_server,
            datasets.as_deref(),
            roots.as_deref(),
            mount.as_ref().and_then(|mount| mount.active_root()),
            &mut commands,
        ) {
            waits.note(entity, &path.0, wait, &mut admissions, &mut progress);
            continue;
        }
        match driver
            .runtime
            .try_commit_asset_dependency_closure(handle, &sources, &asset_server)
        {
            Ok(true) => {}
            Ok(false) => {
                let wait = "an imported script, which is loaded but not published yet".into();
                waits.note(entity, &path.0, wait, &mut admissions, &mut progress);
                continue;
            }
            Err(error) => {
                preparation.failed = true;
                faults.raise(
                    "scenario-source-failed",
                    Some(entity),
                    path.0.to_string(),
                    &error,
                );
                admissions.describe_source(
                    entity,
                    format!(
                        "Authored scenario source `{}` cannot be loaded: {error}",
                        path.0
                    ),
                    &mut progress,
                );
                pending.remove(&entity);
                continue;
            }
        }
        // A program that is compiled before its libraries are installed does
        // not find them.
        if let Some(library) = libraries.awaited_by_script(handle, &sources) {
            let wait = format!("the script library `{library}`");
            waits.note(entity, &path.0, wait, &mut admissions, &mut progress);
            continue;
        }
        // Native load completion precedes main-world Assets publication.
        // Admission stays held until the source value is published here.
        if let Some(src) = sources.get(&*handle) {
            // Carry the script's IDENTITY alongside its text. Taken from the
            // handle's resolved `AssetPath` via the source asset owner's
            // canonicalizer — the same function `publish_rhai_sources` uses — so the id a
            // scenario is compiled under is byte-identical to the id it (and its
            // siblings) are registered under. Deriving it from `path.0` by hand
            // instead would be a second canonicalization that can disagree.
            // No fallback ON PURPOSE. Deriving the id from `path.0` by hand here is
            // exactly the second canonicalization the paragraph above rules out: it
            // can disagree with the registry, and a script compiled under a
            // different id than its siblings are registered under resolves relative
            // imports to the WRONG FILE — silently, since a plausible id looks like
            // a working one. We loaded this handle by uri, so a missing path is an
            // engine invariant break, not a case to paper over: say so and skip.
            let Some(id) = asset_server
                .get_path(&*handle)
                .map(|path| lunco_scripting_rhai_world::source_asset::canonical_asset_id(&path))
            else {
                error!(
                    "[rhai] loaded script asset {:?} has no resolved AssetPath — cannot \
                     establish its identity, so it is NOT compiled (a guessed id would \
                     resolve its relative imports to the wrong file). This is a bug in \
                     asset loading, not in the script.",
                    path.0
                );
                preparation.failed = true;
                faults.raise(
                    "scenario-source-failed",
                    Some(entity),
                    path.0.to_string(),
                    format!("loaded source {} has no native asset identity", path.0),
                );
                pending.remove(&entity);
                continue;
            };
            // Transfer the root handle to the scenario entity. Keeping the
            // exact resolved id is important: a guessed root spelling can
            // disagree with the AssetServer path and make relative imports bind
            // to the wrong source.
            commands
                .entity(entity)
                .try_insert((
                    lunco_core::EmbeddedScenarioSource(src.text.clone()),
                    ScenarioAssetId(id),
                    ScenarioAssetHandle(handle.clone()),
                ))
                .remove::<lunco_core::EmbeddedScenarioPath>();
            pending.remove(&entity);
        }
    }
    waits.report(|entity| pending.contains_key(&entity));
}

/// Load the script libraries of the host's Twin with the scene that this client
/// received, before the scene's first program.
#[cfg(feature = "rhai")]
pub(crate) fn load_replicated_scene_libraries(
    mounted: On<lunco_core_session::ReplicatedSceneMounted>,
    asset_server: Res<AssetServer>,
    mut scoped: ResMut<lunco_scripting_rhai_world::tool_libs::TwinToolLibraries>,
    mut pending: ResMut<lunco_scripting_rhai_world::tool_libs::PendingTwinTools>,
    mut commands: Commands,
) {
    lunco_scripting_rhai_world::tool_libs::request_scene_libraries(
        &mounted.scene,
        &mounted.twin_prefix,
        &mounted.files,
        &asset_server,
        &mut scoped,
        &mut pending,
        &mut commands,
    );
}

/// The libraries of the host's scene leave with it.
#[cfg(feature = "rhai")]
pub(crate) fn retire_replicated_scene_libraries(
    retired: On<lunco_core_session::ReplicationOwnerRetired>,
    mut scoped: ResMut<lunco_scripting_rhai_world::tool_libs::TwinToolLibraries>,
    mut pending: ResMut<lunco_scripting_rhai_world::tool_libs::PendingTwinTools>,
) {
    if let lunco_core_session::ReplicationOwner::Twin { scene } = &retired.owner {
        lunco_scripting_rhai_world::tool_libs::retire_scene_libraries(
            scene,
            &mut scoped,
            &mut pending,
        );
    }
}

/// Producer and code of the finding for an import that names nothing.
#[cfg(feature = "rhai")]
const MISSING_LIBRARY_PRODUCER: &str = "script-libraries";
#[cfg(feature = "rhai")]
const MISSING_LIBRARY_CODE: &str = "script-library-missing";

/// Name each library that a scenario imports and that is not there, once for
/// the scene. The program's own failure names neither its file nor the places
/// that were searched. A library that is registered later takes the finding away.
#[cfg(feature = "rhai")]
pub(crate) fn report_missing_script_libraries(
    scripts: Query<&ScenarioAssetHandle>,
    changed: Query<(), Changed<ScenarioAssetHandle>>,
    mut removed: RemovedComponents<ScenarioAssetHandle>,
    mut edited: MessageReader<AssetEvent<lunco_scripting_rhai_world::source_asset::RhaiSource>>,
    runtime: Option<Res<lunco_scripting_rhai_world::world_bridge::RhaiRuntimeStatus>>,
    libraries: Res<lunco_scripting_rhai_world::tool_libs::PendingTwinTools>,
    tools: Res<lunco_tools::ToolRegistry>,
    sources: Res<Assets<lunco_scripting_rhai_world::source_asset::RhaiSource>>,
    asset_server: Res<AssetServer>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    findings: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut stale: Local<bool>,
    mut generation: Local<u64>,
) {
    let (removed, edited) = (removed.read().count(), edited.read().count());
    *stale |= !changed.is_empty() || removed > 0 || edited > 0 || *generation != tools.generation();
    *generation = tools.generation();
    let Some(mut findings) = findings else {
        return;
    };
    if !*stale
        || libraries.any_loading()
        || !lunco_scripting_rhai_world::world_bridge::rhai_runtime_ready(runtime)
    {
        return;
    }
    *stale = false;
    let missing: std::collections::BTreeSet<(String, String)> = scripts
        .iter()
        .flat_map(|script| {
            lunco_scripting_rhai_world::source_asset::missing_library_imports(
                &script.0,
                &sources,
                &asset_server,
                &tools,
            )
        })
        .collect();
    let current: Vec<_> = missing
        .into_iter()
        .map(|(script, import)| {
            let script =
                lunco_assets_core::asset_path::display_source_path(&script, roots.as_deref());
            lunco_core::RuntimeDiagnostic {
                code: MISSING_LIBRARY_CODE.into(),
                severity: lunco_core::DiagnosticSeverity::Warning,
                producer: MISSING_LIBRARY_PRODUCER.into(),
                message: format!(
                    "Script {script} imports `{import}`, but there is no file of that name \
                     beside it and no library of that name in the Twin's tools/ folder or in \
                     the engine"
                ),
                subject: script,
            }
        })
        .collect();
    let known: Vec<_> = findings
        .findings
        .iter()
        .filter(|finding| finding.producer == MISSING_LIBRARY_PRODUCER)
        .cloned()
        .collect();
    if known == current {
        return;
    }
    for finding in current.iter().filter(|finding| !known.contains(finding)) {
        warn!("[scripting] {}", finding.message);
    }
    findings.replace_producer(MISSING_LIBRARY_PRODUCER, current);
}

/// Register (or hot-replace) a named rhai **tool library** — a reusable bundle
/// of selection / behaviour policy callable from any scenario as
/// `name::fn(...)` (see [`lunco_scripting_rhai_world::tool_libs`]). The scenario-authoring counterpart
/// to RunScenario: RunScenario attaches a program to ONE entity; this publishes
/// shared library code every scenario can call, with no Rust rebuild. Idempotent
/// + hot-reload — re-registering a name replaces it and the runtime picks it up
/// on the next tick.
#[cfg(feature = "rhai")]
#[Command(default, simulation)]
pub struct RegisterToolLibrary {
    pub name: String,
    pub source: String,
}

#[cfg(feature = "rhai")]
#[on_command(RegisterToolLibrary)]
fn on_register_tool_library(
    _t: On<RegisterToolLibrary>,
    mut scoped: ResMut<lunco_scripting_rhai_world::tool_libs::TwinToolLibraries>,
    // Optional: present only when the workspace plugin is installed. Used to
    // persist the library to the active Twin's `tools/` dir. `None` (headless /
    // no-twin) just keeps the in-memory registration.
    ws: Option<Res<lunco_workspace::WorkspaceResource>>,
    // The same asset-backed import registry used by the persistent world
    // engine. Validation below builds that production engine before publish.
    sources: Option<Res<lunco_assets_runtime::script_source::ScriptSources>>,
    // Journal handle (present once wired). Records the registration as a
    // `DomainKind::ToolLibrary` op so it syncs to peers + persists cross-platform.
    // The command isn't on the command bus, so this only fires for LOCAL
    // registrations; remote peers' registrations arrive via the replay leg
    // (which calls `register_tool_library` directly, not this command).
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    hooks: Res<lunco_hooks::HookRegistry>,
    tools: Res<lunco_tools::ToolRegistry>,
) -> Result<Ack, String> {
    lunco_scripting_rhai_core::names::validate_file_stem(&cmd.name)
        .map_err(|error| format!("RegisterToolLibrary: {error}"))?;
    let functions = lunco_scripting_rhai_world::world_bridge::validate_tool_library(
        &hooks,
        &tools,
        &cmd.name,
        &cmd.source,
        sources.as_deref().cloned().unwrap_or_default(),
    )
    .map_err(|error| format!("RegisterToolLibrary: invalid Rhai library: {error}"))?;
    let active_twin = match ws.as_deref() {
        Some(workspace) => {
            let id = workspace
                .active_twin
                .ok_or_else(|| "RegisterToolLibrary: no active Twin".to_string())?;
            if workspace.twin(id).is_none() {
                return Err("RegisterToolLibrary: active Twin is not registered".to_string());
            }
            Some(id)
        }
        None => None,
    };
    // Persist first. A failed write must not publish a library that the Twin
    // cannot recover on its next open.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(twin_id) = active_twin {
        let root = ws
            .as_ref()
            .and_then(|workspace| workspace.twin(twin_id))
            .map(|twin| twin.root.clone())
            .expect("active Twin was validated above");
        lunco_scripting_rhai_world::tool_libs::save_tool_library_file(
            &root,
            &cmd.name,
            &cmd.source,
        )
        .map_err(|error| format!("RegisterToolLibrary: could not persist Twin file: {error}"))?;
    }
    if let Some(twin_id) = active_twin {
        scoped.ensure_active(twin_id);
        scoped
            .register(
                &lunco_scripting_rhai_world::tool_libs::ToolLibraryOwner::Twin(twin_id),
                &cmd.name,
                &cmd.source,
            )
            .map_err(|error| format!("RegisterToolLibrary: {error}"))?;
    } else {
        // Explicit headless/session scope. A present Workspace always
        // produces an active Twin above; it never falls back to this path.
        lunco_scripting_rhai_world::tool_libs::register_tool_library(
            &tools,
            &cmd.name,
            &cmd.source,
        );
    }
    if let Some(journal) = journal.as_ref() {
        crate::registration_journal::record_tool_library(journal, &cmd.name, &cmd.source);
    }
    let function_details = functions
        .iter()
        .map(|signature| {
            let (name, arity) = signature
                .rsplit_once('/')
                .map(|(name, arity)| (name, arity.parse::<usize>().unwrap_or_default()))
                .unwrap_or((signature.as_str(), 0));
            lunco_api_core::api_value!({ "name": name, "arity": arity })
        })
        .collect::<Vec<lunco_api_core::ApiValue>>();
    let scope = active_twin
        .map(|twin| lunco_api_core::api_value!({ "kind": "twin", "id": twin.raw() }))
        .unwrap_or_else(|| lunco_api_core::api_value!({ "kind": "session" }));
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({
            "name": cmd.name.clone(),
            "active_twin": active_twin.map(|twin| twin.raw()),
            "scope": scope,
            "registry_generation": tools.generation(),
            "functions": function_details,
            "callable": true,
            "diagnostics": [],
            "libraries": tools.names(),
        }),
    ))
}

/// Run a declarative **mission timeline** on an entity — Layer 2 of the
/// sequencer. The timeline is a typed parameter map containing a `steps` array
/// and optional `name`. The handler attaches a fixed Rhai executor and passes
/// the structured timeline through `ctx`; no data is generated into source.
/// It attaches via the same path as `RunScenario` — so hot-reload, per-entity
/// state, and `TASK_COMPLETE`/`TASK_FAILED` telemetry all come from the native
/// task driver.
///
/// Step vocabulary (see prelude `timeline_step`): `{move_to,speed,radius}`,
/// `{move_to_entity,speed,radius}`, `{possess}`, `{brake,secs}`,
/// `{cmd,params}`, `{emit,value}`, `{wait}`, `{wait_event}`, `{set_ports,ports}`,
/// `{wait_ports,or_ports,hold}`, `{release}`. Each step must contain exactly one operation
/// field; the operation word is the timeline discriminator. Every step may also
/// carry `name`, which is sent as `TIMELINE_STEP` when the step starts, and
/// `timeout` in simulated seconds, after which `TIMELINE_TIMEOUT` names the step
/// and the timeline ends as failed.
#[cfg(feature = "rhai")]
#[Command(simulation)]
pub struct RunTimeline {
    #[authz_target]
    pub target: Entity,
    /// Structured timeline object with required `steps`, optional `name`, and
    /// optional `step_port` (`/Prim/Path.port`), an input that receives the number
    /// of the running named step, counted from 1.
    pub timeline: ScenarioParameters,
}

/// Validate the typed timeline structure and return its step count.
#[cfg(feature = "rhai")]
pub(crate) fn timeline_step_count(timeline: &ScenarioParameters) -> Result<usize, String> {
    let values = timeline.as_map();
    for key in values.keys() {
        if !["steps", "name", "step_port"].contains(&key.as_str()) {
            return Err(format!("timeline has unknown field `{key}`"));
        }
    }
    if let Some(name) = values.get("name")
        && !matches!(name, TelemetryValue::String(_))
    {
        return Err("timeline `name` must be a string".to_string());
    }
    if let Some(port) = values.get("step_port")
        && !matches!(port, TelemetryValue::String(port) if port.starts_with('/') && port.contains('.'))
    {
        return Err("timeline `step_port` must be a string `/Prim/Path.port`".to_string());
    }
    let steps = match values.get("steps") {
        Some(TelemetryValue::Array(steps)) => steps,
        Some(_) => return Err("timeline `steps` must be an array".to_string()),
        None => return Err("timeline object needs a `steps` array".to_string()),
    };
    for (index, step) in steps.iter().enumerate() {
        let TelemetryValue::Map(object) = step else {
            return Err(format!("step {index} must be an object"));
        };
        let active: Vec<&str> = TimelineOperation::ALL
            .iter()
            .map(|operation| operation.name())
            .filter(|name| object.contains_key(*name))
            .collect();
        if active.is_empty() {
            return Err(format!("step {index} has no recognized operation"));
        }
        if active.len() > 1 {
            return Err(format!(
                "step {index} has multiple operations: {}",
                active.join(", ")
            ));
        }
        let operation = TimelineOperation::parse(active[0])
            .expect("active timeline operation must be in TimelineOperation::ALL");
        let allowed = operation.allowed_fields();
        for key in object.keys() {
            if key != operation.name()
                && !allowed.contains(&key.as_str())
                && !["name", "timeout"].contains(&key.as_str())
            {
                return Err(format!("step {index} has unknown field `{key}`"));
            }
        }
        if let Some(name) = object.get("name")
            && !matches!(name, TelemetryValue::String(name) if !name.trim().is_empty())
        {
            return Err(format!("step {index}: `name` must be a nonempty string"));
        }
        let positive = |value: &TelemetryValue| match value {
            TelemetryValue::F64(value) => value.is_finite() && *value > 0.0,
            TelemetryValue::I64(value) => *value > 0,
            _ => false,
        };
        if object.get("timeout").is_some_and(|limit| !positive(limit)) {
            return Err(format!(
                "step {index}: `timeout` must be a positive number of seconds"
            ));
        }
    }
    Ok(steps.len())
}

#[cfg(feature = "rhai")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimelineOperation {
    MoveTo,
    MoveToEntity,
    Possess,
    Brake,
    Command,
    Emit,
    Wait,
    WaitEvent,
    SetPorts,
    WaitPorts,
    Release,
}

#[cfg(feature = "rhai")]
impl TimelineOperation {
    const ALL: &[Self] = &[
        Self::MoveTo,
        Self::MoveToEntity,
        Self::Possess,
        Self::Brake,
        Self::Command,
        Self::Emit,
        Self::Wait,
        Self::WaitEvent,
        Self::SetPorts,
        Self::WaitPorts,
        Self::Release,
    ];

    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "move_to" => Self::MoveTo,
            "move_to_entity" => Self::MoveToEntity,
            "possess" => Self::Possess,
            "brake" => Self::Brake,
            "cmd" => Self::Command,
            "emit" => Self::Emit,
            "wait" => Self::Wait,
            "wait_event" => Self::WaitEvent,
            "set_ports" => Self::SetPorts,
            "wait_ports" => Self::WaitPorts,
            "release" => Self::Release,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::MoveTo => "move_to",
            Self::MoveToEntity => "move_to_entity",
            Self::Possess => "possess",
            Self::Brake => "brake",
            Self::Command => "cmd",
            Self::Emit => "emit",
            Self::Wait => "wait",
            Self::WaitEvent => "wait_event",
            Self::SetPorts => "set_ports",
            Self::WaitPorts => "wait_ports",
            Self::Release => "release",
        }
    }

    fn allowed_fields(self) -> &'static [&'static str] {
        match self {
            Self::MoveTo | Self::MoveToEntity => &["speed", "radius", "subject"],
            Self::Possess | Self::Wait | Self::WaitEvent | Self::Release => &[],
            Self::SetPorts => &["ports"],
            Self::WaitPorts => &["hold", "or_ports"],
            Self::Brake => &["secs", "subject"],
            Self::Command => &["params"],
            Self::Emit => &["value"],
        }
    }
}

/// Fixed executor source; mission data arrives as the typed `ctx` map.
#[cfg(feature = "rhai")]
const TIMELINE_EXECUTOR_SOURCE: &str =
    "fn task(me, ctx) { seq(compile_timeline(ctx.steps, ctx.step_port)) }\n";

#[cfg(feature = "rhai")]
#[on_command(RunTimeline)]
fn on_run_timeline(
    _t: On<RunTimeline>,
    mut registry: ResMut<ScriptRegistry>,
    q_existing: Query<&ScriptedModel>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    guard: Option<Res<lunco_core_session::SyncApplyGuard>>,
    coordinator: Res<lunco_core::SceneTransitionCoordinator>,
    mut admissions: ResMut<ScenarioPreparationAdmissions>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let step_count = timeline_step_count(&cmd.timeline).map_err(|e| format!("RunTimeline: {e}"))?;
    let twin_owner = resolve_scenario_twin_owner(workspace.as_deref(), None, None, true)?;
    let parameters_revision = q_existing
        .get(cmd.target)
        .map(|model| model.parameters_revision.wrapping_add(1))
        .unwrap_or(0);
    let (doc_id_raw, generation) = attach_rhai_scenario(
        cmd.target,
        TIMELINE_EXECUTOR_SOURCE.to_string(),
        cmd.timeline.clone(),
        // Generated source — no file, no id, no relative imports.
        None,
        ScenarioSourceMode::Runtime,
        false,
        twin_owner,
        ScenarioReloadPolicy::Retain,
        guard.and_then(|g| g.0),
        &mut registry,
        &q_existing,
        &mut commands,
    )?;
    reserve_attached_scenario_preparation(
        cmd.target,
        doc_id_raw,
        generation,
        parameters_revision,
        twin_owner,
        &coordinator,
        &mut admissions,
        &mut progress,
    );
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({
            "document_id": doc_id_raw,
            "generation": generation,
            "steps": step_count,
        }),
    ))
}

/// Save a named mission **timeline** to the Twin — the storage counterpart of
/// `RunTimeline` (which runs an inline one). Validates the typed timeline,
/// stores it in the [`crate::timelines::TimelineStore`], and mirrors its
/// persistent representation to `<twin>/timelines/<name>.json` (selected on
/// mount by the active Twin's Rhai loading policy). Discover with
/// `ListTimelines`/`GetTimeline`, run with `RunStoredTimeline`. Idempotent
/// (re-registering a name replaces it).
#[cfg(feature = "rhai")]
#[Command(default, simulation)]
pub struct RegisterTimeline {
    pub name: String,
    /// Structured timeline object with required `steps` and optional `name`.
    pub timeline: ScenarioParameters,
}

#[cfg(feature = "rhai")]
#[on_command(RegisterTimeline)]
fn on_register_timeline(
    _t: On<RegisterTimeline>,
    mut store: ResMut<crate::timelines::TimelineStore>,
    // Optional: present only with the workspace plugin; used to persist to the
    // active Twin's `timelines/` dir. `None` (headless / no-twin) keeps it in-memory.
    ws: Option<Res<lunco_workspace::WorkspaceResource>>,
    // Journal handle (present once wired). Records the registration as a
    // `DomainKind::Timeline` op so it syncs + persists via the journal plane;
    // fires for LOCAL registrations only (remote ones arrive via the replay leg).
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
) -> Result<Ack, String> {
    lunco_scripting_rhai_core::names::validate_file_stem(&cmd.name)
        .map_err(|error| format!("RegisterTimeline: {error}"))?;
    // Reject malformed timelines at store time, not at run time.
    timeline_step_count(&cmd.timeline).map_err(|e| format!("RegisterTimeline: {e}"))?;
    let owner = crate::timelines::active_owner(ws.as_deref())
        .map_err(|e| format!("RegisterTimeline: cannot register without an active scope: {e}"))?;
    #[cfg(not(target_arch = "wasm32"))]
    if let crate::timelines::TimelineOwner::Twin(twin_id) = owner {
        let root = ws
            .as_ref()
            .and_then(|workspace| workspace.twin(twin_id))
            .map(|twin| twin.root.clone())
            .ok_or_else(|| "RegisterTimeline: active Twin is not registered".to_string())?;
        crate::timelines::save_timeline_file(&root, &cmd.name, &cmd.timeline)
            .map_err(|error| format!("RegisterTimeline: could not persist Twin file: {error}"))?;
    }
    store.ensure_scope(owner);
    store
        .insert_for(owner, cmd.name.clone(), cmd.timeline.clone())
        .map_err(|_| "RegisterTimeline: timeline store ownership changed".to_string())?;
    if let Some(journal) = journal.as_ref() {
        crate::registration_journal::record_timeline(journal, &cmd.name, &cmd.timeline);
    }
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({ "name": cmd.name.clone(), "timelines": store.names() }),
    ))
}

/// Run a stored mission timeline on an entity by name (resolved from the
/// [`crate::timelines::TimelineStore`]) — the one-step "fetch + run" for a
/// `RegisterTimeline`d / file-authored mission, sparing callers a
/// `GetTimeline`→`RunTimeline` round-trip. Same execution path as `RunTimeline`.
#[cfg(feature = "rhai")]
#[Command(simulation)]
pub struct RunStoredTimeline {
    #[authz_target]
    pub target: Entity,
    pub name: String,
}

#[cfg(feature = "rhai")]
#[on_command(RunStoredTimeline)]
fn on_run_stored_timeline(
    _t: On<RunStoredTimeline>,
    store: Res<crate::timelines::TimelineStore>,
    ws: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut registry: ResMut<ScriptRegistry>,
    q_existing: Query<&ScriptedModel>,
    guard: Option<Res<lunco_core_session::SyncApplyGuard>>,
    coordinator: Res<lunco_core::SceneTransitionCoordinator>,
    mut admissions: ResMut<ScenarioPreparationAdmissions>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let owner = crate::timelines::active_owner(ws.as_deref())
        .map_err(|e| format!("RunStoredTimeline: cannot run without an active scope: {e}"))?;
    if store.owner() != Some(owner) {
        return Err(format!(
            "RunStoredTimeline: timeline store belongs to {:?}, current scope is {:?}",
            store.owner(),
            owner
        ));
    }
    // Own the typed timeline so the store borrow is released before attaching it.
    let timeline = store
        .get(&cmd.name)
        .ok_or_else(|| format!("RunStoredTimeline: no timeline named '{}'", cmd.name))?
        .clone();
    let twin_owner = match owner {
        crate::timelines::TimelineOwner::Twin(twin) => Some(lunco_scripting::TwinOwnedScript {
            twin,
            close_document: true,
        }),
        crate::timelines::TimelineOwner::Session => None,
    };
    let step_count =
        timeline_step_count(&timeline).map_err(|e| format!("RunStoredTimeline: {e}"))?;
    let parameters_revision = q_existing
        .get(cmd.target)
        .map(|model| model.parameters_revision.wrapping_add(1))
        .unwrap_or(0);
    let (doc_id_raw, generation) = attach_rhai_scenario(
        cmd.target,
        TIMELINE_EXECUTOR_SOURCE.to_string(),
        timeline,
        // Generated source — no file, no id, no relative imports.
        None,
        ScenarioSourceMode::Runtime,
        false,
        twin_owner,
        ScenarioReloadPolicy::Retain,
        guard.and_then(|g| g.0),
        &mut registry,
        &q_existing,
        &mut commands,
    )?;
    reserve_attached_scenario_preparation(
        cmd.target,
        doc_id_raw,
        generation,
        parameters_revision,
        twin_owner,
        &coordinator,
        &mut admissions,
        &mut progress,
    );
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({
            "name": cmd.name.clone(),
            "document_id": doc_id_raw,
            "generation": generation,
            "steps": step_count,
        }),
    ))
}

/// Declare data-driven RBAC policies for the script-execution commands in the
/// shared [`lunco_core_session::CommandPolicyRegistry`], so script submission is
/// gated through the **same authorization seam** as every other command —
/// instead of sitting at the registry's OPEN default.
///
/// Rationale (design §3.4 "Security"): a script body reaches the *entire*
/// `cmd()` surface and executes under host authority, so a script-executing
/// command is a privilege amplifier — a networked `Observer` that may not
/// `SetPorts` directly could otherwise submit a scenario that does. We
/// therefore declare an **`Operator`** floor for the script-executing /
/// disk-persisting commands. The generic scripting host owns the policy for
/// scenario lifecycle commands.
/// Deployments relax or tighten any of these at runtime via
/// [`lunco_core_session::CommandPolicyRegistry::set_override`] with no recompile.
///
/// Scope: only *networked client* submissions reach [`lunco_core_session::authorize`]
/// (the host gate in `lunco-networking`); local host / standalone API + MCP
/// commands never do, so single-player and host-local tooling are unaffected.
#[cfg(feature = "rhai")]
pub(crate) fn register_command_policies(app: &mut App) {
    use lunco_core_session::{AuthorityRole, CommandPolicy, CommandPolicyRegistry};

    // The registry is a `LunCoCoreSessionPlugin` resource; init defensively in case the
    // scripting plugin is added first (`init_resource` is idempotent and keeps
    // the existing instance + its baseline `SetPorts` entry).
    app.init_resource::<CommandPolicyRegistry>();
    let mut reg = app.world_mut().resource_mut::<CommandPolicyRegistry>();

    // Executes a script body (full `cmd()` reach under host authority) or
    // persists an authoring artifact to the twin dir → `Operator` floor.
    const EXEC: CommandPolicy = CommandPolicy {
        min_role: AuthorityRole::Operator,
        ownership_gated: false,
    };

    reg.register("RunRhai", EXEC);
    reg.register("RunRhaiTool", EXEC);
    reg.register("RunRhaiToolHook", EXEC);
    reg.register("ApplyScriptOps", EXEC);
    reg.register("RunScenario", EXEC);
    reg.register("RunScenarioAsset", EXEC);
    reg.register("RunTimeline", EXEC);
    reg.register("RegisterTimeline", EXEC);
    reg.register("RunStoredTimeline", EXEC);
    reg.register("RegisterToolLibrary", EXEC);

    // The structural mutation verbs (`add`/`remove`/`despawn`) restructure a
    // target entity directly via reflection rather than through a command, but
    // are gated through this SAME registry under a well-known capability key
    // (`bridge_core::capability::STRUCTURAL_MUTATE`): ownership-gated control, so
    // a remote script may only restructure entities its launching session owns.
    reg.register(
        bridge_core::capability::STRUCTURAL_MUTATE,
        CommandPolicy::OWNED_CONTROL,
    );
    reg.register(
        bridge_core::capability::FIELD_MUTATE,
        CommandPolicy::OWNED_CONTROL,
    );
    reg.register(
        bridge_core::capability::SETTING_MUTATE,
        CommandPolicy {
            min_role: AuthorityRole::Operator,
            ownership_gated: false,
        },
    );
    reg.register(
        bridge_core::capability::POLICY_MUTATE,
        CommandPolicy {
            min_role: AuthorityRole::Operator,
            ownership_gated: false,
        },
    );
}

// Generates `register_all_commands` for the compiled-in Rhai commands.
register_commands!(
    on_apply_script_ops,
    on_run_rhai,
    on_run_rhai_tool,
    on_run_rhai_tool_hook,
    on_run_scenario,
    on_run_scenario_asset,
    on_run_timeline,
    on_register_timeline,
    on_run_stored_timeline,
    on_register_tool_library,
);

#[cfg(all(test, feature = "rhai"))]
mod tests {
    //! Runtime behavior for typed timeline values is covered by the authored
    //! Rhai scene-test gate; this module checks generic reflection and admission seams.

    #[test]
    fn embedded_scenario_of_the_admitted_host_scene_is_owned_by_the_scene() {
        let scene = lunco_workspace::ReplicatedSceneOwner {
            connection: bevy::prelude::Entity::PLACEHOLDER,
            host_twin: lunco_workspace::TwinId::new(7),
            authority: "host-mount".into(),
            root: "/cache/scenario".into(),
            owns_mount: true,
        };
        let owner = super::resolve_embedded_scenario_twin_owner(
            Some("twin://host-mount/scene.usda"),
            Some("lunco://scenarios/mission.rhai"),
            None,
            None,
            Some(&scene),
        )
        .expect("the admitted host scene admits its scripts");
        assert!(owner.is_none(), "a replicated scene has no workspace Twin");

        // Another mount is not the admitted scene and still needs its Twin.
        let error = super::resolve_embedded_scenario_twin_owner(
            Some("twin://other-mount/scene.usda"),
            None,
            None,
            None,
            Some(&scene),
        )
        .expect_err("an unknown mount has no owner");
        assert!(error.contains("workspace"), "{error}");
        // A script of a Twin that the scene's Twin does not use is rejected first.
        assert!(
            super::resolve_embedded_scenario_twin_owner(
                Some("twin://host-mount/scene.usda"),
                Some("twin://other-mount/mission.rhai"),
                None,
                None,
                Some(&scene),
            )
            .is_err()
        );
    }

    #[test]
    fn bound_invocation_supplies_twin_owner_and_rejects_mismatched_endpoint() {
        use super::*;
        let root = tempfile::tempdir().unwrap();
        let mut workspace = lunco_workspace::WorkspaceResource::new();
        let twin = match lunco_workspace::TwinMode::open(root.path()).unwrap() {
            lunco_workspace::TwinMode::Twin(twin) | lunco_workspace::TwinMode::Folder(twin) => twin,
            _ => panic!("fixture must be a workspace folder"),
        };
        let twin = workspace.add_twin(twin);
        let mut app = App::new();
        app.insert_resource(workspace)
            .init_resource::<ActiveCommandId>()
            .init_resource::<PendingApiRequest>()
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<PendingWorldScripts>()
            .init_resource::<lunco_tools::ToolRegistry>()
            .insert_resource(WorldScriptExecutionLimits::new(1, 1, 100).unwrap());
        super::__register_on_run_rhai_tool_hook(&mut app);
        let tool = "invocation_admission_lease_probe";
        let tools = app.world().resource::<lunco_tools::ToolRegistry>().clone();
        lunco_scripting_rhai_world::tool_libs::register_tool_library(
            &tools,
            tool,
            "fn apply(ctx) { true }",
        );
        let binding = bridge_core::ToolHookBinding::for_scene(
            &tools,
            tool.into(),
            "apply".into(),
            Some(twin.raw()),
            bridge_core::ToolHookBindingRetention::Invocation,
            None,
        )
        .unwrap();
        // The invocation carries no owner field: the binding supplies the Twin
        // that owns the Twin-scoped tool.
        app.world_mut().trigger(RunRhaiToolHook {
            binding: Some(binding.clone()),
            tool: tool.into(),
            hook: "apply".into(),
            args: TelemetryValue::Bool(true),
            owner_twin_id: None,
        });
        app.world_mut().flush();
        assert!(
            app.world()
                .resource::<PendingWorldScripts>()
                .has_ui_pending()
        );
        lunco_scripting_rhai_world::world_bridge::retire_scene_world_scripts(app.world_mut());
        let mismatched = bridge_core::ToolHookBinding {
            hook: "other".into(),
            ..binding
        };
        app.world_mut().trigger(RunRhaiToolHook {
            binding: Some(mismatched),
            tool: tool.into(),
            hook: "apply".into(),
            args: TelemetryValue::Bool(true),
            owner_twin_id: None,
        });
        app.world_mut().flush();
        assert!(
            !app.world()
                .resource::<PendingWorldScripts>()
                .has_ui_pending(),
            "an endpoint that differs from its binding is rejected"
        );
    }

    #[test]
    fn source_admission_tracks_replacement_failure_removal_and_despawn() {
        use bevy::prelude::*;
        use lunco_core::EmbeddedScenarioPath;
        use lunco_core_runtime::{SimulationProgress, SimulationProgressOwner};
        use lunco_scripting::scenario::ScenarioPreparationAdmissions;

        let mut app = App::new();
        app.init_resource::<SimulationProgress>()
            .init_resource::<ScenarioPreparationAdmissions>()
            .init_resource::<lunco_core::CommandResults>()
            .add_observer(super::admit_embedded_source)
            .add_observer(super::retire_embedded_source)
            .add_observer(super::release_requested_source);
        let source =
            || EmbeddedScenarioPath(bevy::asset::AssetPath::from("twin://fixture/start.rhai"));
        let first = app.world_mut().spawn(source()).id();
        app.world_mut().flush();
        let first_key = app
            .world()
            .resource::<SimulationProgress>()
            .blockers()
            .next()
            .unwrap()
            .key;
        assert_eq!(first_key.owner, SimulationProgressOwner::ScriptPreparation);
        assert!(
            app.world()
                .resource::<SimulationProgress>()
                .contains(first_key)
        );

        let second = app.world_mut().spawn(source()).id();
        app.world_mut().flush();
        let second_key = app
            .world()
            .resource::<SimulationProgress>()
            .blockers()
            .find(|blocker| blocker.key != first_key)
            .unwrap()
            .key;
        assert_ne!(first_key, second_key);
        app.world_mut()
            .get_mut::<super::EmbeddedSourcePreparation>(first)
            .unwrap()
            .failed = true;
        assert!(
            app.world()
                .resource::<SimulationProgress>()
                .contains(first_key)
        );
        app.world_mut().entity_mut(first).insert(source());
        app.world_mut().flush();
        let replacement = app
            .world()
            .get::<super::EmbeddedSourcePreparation>(first)
            .unwrap();
        let replacement_key = first_key;
        assert!(!replacement.failed);
        assert_eq!(replacement_key, first_key);
        let progress = app.world().resource::<SimulationProgress>();
        assert!(progress.contains(replacement_key));
        assert!(progress.contains(second_key));
        assert_eq!(progress.blockers().count(), 2);

        app.world_mut()
            .entity_mut(first)
            .remove::<EmbeddedScenarioPath>();
        app.world_mut().flush();
        assert!(
            !app.world()
                .resource::<SimulationProgress>()
                .contains(replacement_key)
        );
        app.world_mut().entity_mut(second).despawn();
        app.world_mut().flush();
        assert!(!app.world().resource::<SimulationProgress>().is_held());

        let path = bevy::asset::AssetPath::from("twin://fixture/request.rhai");
        let request_key = app.world_mut().resource_scope(
            |world, mut admissions: Mut<ScenarioPreparationAdmissions>| {
                admissions.acquire_source_preparation(
                    &path,
                    &mut world.resource_mut::<SimulationProgress>(),
                )
            },
        );
        let request = app
            .world_mut()
            .spawn(super::PendingScenarioAsset {
                source_preparation: request_key,
                handle: Handle::default(),
                params: Default::default(),
                reload_policy: Default::default(),
                authority: None,
                owner_twin: None,
                command_id: None,
            })
            .id();
        app.world_mut().entity_mut(request).despawn();
        app.world_mut().flush();
        assert!(!app.world().resource::<SimulationProgress>().is_held());

        let retired_key = app.world_mut().resource_scope(
            |world, mut admissions: Mut<ScenarioPreparationAdmissions>| {
                admissions.acquire_source_preparation(
                    &path,
                    &mut world.resource_mut::<SimulationProgress>(),
                )
            },
        );
        super::admit_requested_source(
            app.world_mut(),
            request,
            super::PendingScenarioAsset {
                source_preparation: retired_key,
                handle: Handle::default(),
                params: Default::default(),
                reload_policy: Default::default(),
                authority: None,
                owner_twin: None,
                command_id: Some(17),
            },
        );
        assert!(!app.world().resource::<SimulationProgress>().is_held());
        assert!(
            matches!(app.world().resource::<lunco_core::CommandResults>().get(17),
            Some(lunco_core::CommandOutcome::Failed(error)) if error.contains("retired before source admission"))
        );
    }

    #[test]
    fn run_timeline_reflection_accepts_typed_steps_map() {
        use bevy::prelude::{App, AppTypeRegistry, FromWorld};
        use lunco_api_core::ApiValue;

        let mut app = App::new();
        super::__register_on_run_timeline(&mut app);
        let identity = lunco_core::GlobalEntityId::from_raw(42);
        app.world_mut().spawn(identity);
        let entities = lunco_core::GlobalEntityIndex::from_world(app.world_mut());
        let registry = app.world().resource::<AppTypeRegistry>().read();
        let registration = registry
            .get_with_short_type_path("RunTimeline")
            .expect("RunTimeline is reflected");
        let params = ApiValue::map([
            ("target", ApiValue::Int(identity.get() as i64)),
            (
                "timeline",
                ApiValue::map([(
                    "steps",
                    ApiValue::Array(vec![ApiValue::map([("wait", ApiValue::Float(0.0))])]),
                )]),
            ),
        ]);

        lunco_api::executor::validate_command_params_value(
            "RunTimeline",
            &params,
            registration,
            &registry,
            &entities,
        )
        .expect("typed structured timeline parameters deserialize");
    }

    #[test]
    fn run_scenario_asset_reflection_accepts_omitted_host() {
        use bevy::prelude::{App, AppTypeRegistry, FromWorld};
        use lunco_api_core::api_value;

        let mut app = App::new();
        super::__register_on_run_scenario_asset(&mut app);
        let registry = app.world().resource::<AppTypeRegistry>().read();
        let registration = registry
            .get_with_short_type_path("RunScenarioAsset")
            .expect("RunScenarioAsset is reflected");
        let params = api_value!({
            "source_asset": "lunco://scenarios/probe.rhai",
            "scene_asset": "lunco://scenes/probe.usda",
            "reload_policy": "restart"
        });

        lunco_api::executor::validate_command_params_value(
            "RunScenarioAsset",
            &params,
            registration,
            &registry,
            &lunco_core::GlobalEntityIndex::from_world(&mut bevy::prelude::World::new()),
        )
        .expect("scenario launch may omit its default WorldRoot host");
    }

    #[test]
    fn script_commands_carry_rbac_policies() {
        use bevy::prelude::*;
        use lunco_core_session::{AuthorityRole, CommandPolicy, CommandPolicyRegistry};

        let mut app = App::new();
        super::register_command_policies(&mut app);
        let reg = app.world().resource::<CommandPolicyRegistry>();

        // Script-executing / disk-persisting commands carry an Operator floor:
        // a body reaches the whole cmd() surface under host authority.
        let exec = CommandPolicy {
            min_role: AuthorityRole::Operator,
            ownership_gated: false,
        };
        for c in [
            "RunRhai",
            "RunRhaiTool",
            "RunScenario",
            "RunTimeline",
            "RegisterTimeline",
            "RunStoredTimeline",
            "RegisterToolLibrary",
        ] {
            assert_eq!(reg.policy_for(c), exec, "{c} should require Operator");
        }

        // The structural mutation verbs share the registry under a capability key,
        // ownership-gated so a remote script only restructures what it owns.
        assert_eq!(
            reg.policy_for(super::bridge_core::capability::STRUCTURAL_MUTATE),
            CommandPolicy::OWNED_CONTROL,
        );

        // The baseline core entries survive our defensive init_resource.
        assert_eq!(reg.policy_for("SetPorts"), CommandPolicy::OWNED_CONTROL);
        // An undeclared command stays OPEN (the RBAC-readiness invariant).
        assert_eq!(reg.policy_for("SomeUngatedQuery"), CommandPolicy::OPEN);
    }
}
