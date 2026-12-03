//! Scripting's adapter onto the unified diagnostics substrate.
//!
//! The store + diagnostic type + typed status projection are shared
//! ([`lunco_doc_bevy::DocumentDiagnostics`]); the only scripting-specific part
//! is resolving an *entity* to its scenario document and source. This provider
//! is the rhai analogue of Modelica's `CompileStatus` query — same API shape,
//! so any caller (HTTP API, MCP, UI) polls scenario health the same way.

use bevy::prelude::*;
use lunco_api::queries::{ApiQueryProvider, ApiQueryRegistry};
use lunco_api::registry::ApiEntityRegistry;
use lunco_api::{ApiQueryError, ApiQueryResult, api_param_u64};
use lunco_api_core::{ApiErrorCode, ApiValue, api_value};
use lunco_core::GlobalEntityId;
use lunco_doc::{DocDiagnostics, Document, DocumentId, document_status};
use lunco_doc_bevy::DocumentDiagnostics;

use lunco_scripting::doc::{ScriptLanguage, ScriptedModel};
use lunco_scripting::scenario::ScenarioDriver;
use lunco_scripting_bridge_core::ApiValueBuilder;
use lunco_scripting_rhai_world::world_bridge::RhaiScenarioRuntime;

/// `ScriptStatus { target }` → `{ state, ok, diagnostics: [{severity,message,line,col}] }`
/// for the scenario attached to entity `target` (a `GlobalEntityId`). Returns an
/// idle status if the entity has no scenario; the same shape Modelica's
/// `CompileStatus` returns, so authors poll scenario compile/runtime health
/// uniformly instead of grepping logs.
struct ScriptStatusProvider;

impl ApiQueryProvider for ScriptStatusProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ScriptStatus"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(gid) = api_param_u64(params, "target") else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "ScriptStatus: `target` (entity id) required",
            ));
        };

        let Some(entity) = world
            .get_resource::<ApiEntityRegistry>()
            .and_then(|r| r.resolve(&GlobalEntityId::from_raw(gid)))
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("ScriptStatus: no entity with id {gid}"),
            ));
        };

        // No scenario attached → idle (not an error — the entity simply isn't scripted).
        let Some(doc_raw) = world
            .get::<ScriptedModel>(entity)
            .and_then(|m| m.document_id)
        else {
            return Ok(Some(document_status_api_value(None, world)));
        };
        let doc = DocumentId::new(doc_raw);
        let entry = world
            .get_resource::<DocumentDiagnostics>()
            .and_then(|s| s.get(doc));
        Ok(Some(document_status_api_value(entry, world)))
    }
}

/// `InspectScriptDocument { doc_id }` → source identity, generation, origin
/// and the shared compile/diagnostic snapshot for one explicit script file.
struct InspectScriptDocumentProvider;

impl ApiQueryProvider for InspectScriptDocumentProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "InspectScriptDocument"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(raw) = api_param_u64(params, "doc_id") else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "InspectScriptDocument requires an explicit numeric `doc_id`",
            ));
        };
        let doc_id = DocumentId::new(raw);
        if doc_id.is_unassigned() {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "InspectScriptDocument requires an assigned `doc_id`",
            ));
        }
        let Some(host) = world
            .get_resource::<lunco_scripting::ScriptRegistry>()
            .and_then(|registry| registry.documents.get(&doc_id))
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("script document {doc_id} is not open"),
            ));
        };
        let document = host.document();
        let origin = document.origin();
        let status = world
            .get_resource::<DocumentDiagnostics>()
            .and_then(|diagnostics| diagnostics.get(doc_id));
        let kind = match document.language {
            ScriptLanguage::Rhai => "rhai",
            ScriptLanguage::Python => "python",
        };
        let status = document_status_api_value(status, world);
        let public_reference = |reference: &str| -> Result<String, ApiQueryError> {
            if lunco_assets_core::parse_twin_uri(reference).is_none() {
                return Ok(reference.to_owned());
            }
            lunco_assets_core::asset_path::source_uri_for_address(
                reference,
                world.get_resource::<lunco_assets_core::TwinRoots>(),
            )
            .map_err(|error| {
                ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    format!("Cannot resolve script source identity: {error}"),
                )
            })
        };
        let origin_uri = public_reference(&origin.session_uri())?;
        let asset_id = document
            .asset_id
            .as_deref()
            .map(public_reference)
            .transpose()?;
        Ok(Some(api_value!({
            "doc_id": raw,
            "kind": kind,
            "language": format!("{:?}", document.language),
            "source": document.source.clone(),
            "generation": document.generation(),
            "dirty": document.is_dirty(),
            "read_only": origin.is_read_only(),
            "origin": {
                "uri": origin_uri,
                "title": origin.display_name(),
                "writable": origin.is_writable(),
            },
            "asset_id": asset_id,
            "inputs": document.inputs.clone(),
            "outputs": document.outputs.clone(),
            "status": status,
        })))
    }
}

/// `ScriptInspect { target }` → live introspection of the scenario running on
/// entity `target`. Where `ScriptStatus` answers "is it healthy?", this answers
/// "what is it *doing*?" — the running per-entity state object, which lifecycle
/// hooks it defines, the compiled generation, started/paused flags, plus the
/// same `status` block so one call gives the full runtime picture (no log
/// grepping). `access_plan` exposes admitted authorization grants independently
/// of execution state; it is null for an entity without an admitted plan.
/// An entity with no scenario reports `scripted: false`.
struct ScriptInspectProvider;

impl ApiQueryProvider for ScriptInspectProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ScriptInspect"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(gid) = api_param_u64(params, "target") else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "ScriptInspect: `target` (entity id) required",
            ));
        };

        let Some(entity) = world
            .get_resource::<ApiEntityRegistry>()
            .and_then(|r| r.resolve(&GlobalEntityId::from_raw(gid)))
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("ScriptInspect: no entity with id {gid}"),
            ));
        };

        let access_plan = scenario_access_api_value(world, entity)?;
        // Not scripted → say so plainly (not an error: a bare entity is valid).
        let Some(model) = world.get::<ScriptedModel>(entity) else {
            return Ok(Some(
                api_value!({ "scripted": false, "access_plan": access_plan }),
            ));
        };
        let paused = model.paused;
        let language = model.language;
        let doc_raw = model.document_id;

        // Live FSM + per-entity state from the Rhai scenario driver. The driver
        // builds the typed API value; JSON is introduced only below when this
        // provider constructs its external API response.
        let intro = match world.get_resource::<ScenarioDriver<RhaiScenarioRuntime>>() {
            Some(driver) => driver
                .introspect(entity, &ApiValueBuilder)
                .map_err(|error| ApiQueryError::new(ApiErrorCode::InternalError, error.message))?,
            None => None,
        };

        // Compile/runtime health, the SAME block ScriptStatus returns.
        let status = match doc_raw {
            Some(raw) => {
                let entry = world
                    .get_resource::<DocumentDiagnostics>()
                    .and_then(|s| s.get(DocumentId::new(raw)));
                document_status_api_value(entry, world)
            }
            None => document_status_api_value(None, world),
        };

        match intro {
            Some(i) => Ok(Some(api_value!({
                "scripted": true,
                "language": language.map(|language| format!("{language:?}")),
                "paused": paused,
                "status": status,
                "running": i.compiled && i.started && !paused,
                "compiled": i.compiled,
                "started": i.started,
                "generation": i.generation,
                "hooks": i.hooks,
                "state": i.state,
                "access_plan": access_plan,
            }))),
            // Tracked-but-not-yet-driven (or a non-rhai backend): attached but the
            // driver hasn't compiled/started it this run.
            None => Ok(Some(api_value!({
                "scripted": true,
                "language": language.map(|language| format!("{language:?}")),
                "paused": paused,
                "status": status,
                "running": false,
                "access_plan": access_plan,
            }))),
        }
    }
}

fn scenario_access_api_value(world: &World, entity: Entity) -> Result<ApiValue, ApiQueryError> {
    let Some(owner) = world.get_resource::<lunco_core_runtime::SimulationBarrierParticipants>()
    else {
        return Ok(api_value!(null));
    };
    let Some(plan) = owner.scenario_access_plan(entity) else {
        return Ok(api_value!(null));
    };
    let identities =
        |entities: &bevy::ecs::entity::EntityHashSet| -> Result<Vec<u64>, ApiQueryError> {
            let mut ids = entities
                .iter()
                .map(|entity| {
                    world.get::<GlobalEntityId>(*entity).map(GlobalEntityId::get).ok_or_else(|| {
                ApiQueryError::new(ApiErrorCode::EntityNotFound,
                    format!("Committed scenario access target {entity:?} has no live API identity"))
            })
                })
                .collect::<Result<Vec<_>, _>>()?;
            ids.sort_unstable();
            Ok(ids)
        };
    Ok(api_value!({
        "revision": owner.scenario_plan_revision(),
        "semantics": "declared_access",
        "modelica_entities": identities(plan.modelica)?,
        "entity_reads": identities(plan.reads)?,
        "entity_writes": identities(plan.writes)?,
        "query_reads": plan.query_reads.iter().collect::<Vec<_>>(),
    }))
}

fn document_status_api_value(entry: Option<&DocDiagnostics>, world: &World) -> ApiValue {
    let status = document_status(entry);
    let diagnostics = status
        .diagnostics
        .into_iter()
        .map(|diagnostic| {
            let message = world
                .get_resource::<lunco_assets_core::TwinRoots>()
                .and_then(|roots| roots.stable_source_text(&diagnostic.message).ok())
                .unwrap_or_else(|| {
                    lunco_assets_core::redact_opaque_twin_authorities(&diagnostic.message)
                });
            api_value!({
                "severity": diagnostic.severity,
                "message": message,
                "line": diagnostic.line,
                "col": diagnostic.col,
            })
        })
        .collect::<Vec<_>>();
    api_value!({
        "state": status.state,
        "ok": status.ok,
        "diagnostics": diagnostics,
    })
}

/// Register the scripting diagnostics + introspection query providers.
pub fn register_queries(app: &mut App) {
    lunco_api::add_plugin_once::<lunco_api::ApiQueryRegistryPlugin>(
        app,
        lunco_api::ApiQueryRegistryPlugin,
    );
    let mut reg = app.world_mut().resource_mut::<ApiQueryRegistry>();
    reg.register(ScriptStatusProvider);
    reg.register(ScriptInspectProvider);
    reg.register(InspectScriptDocumentProvider);
}
