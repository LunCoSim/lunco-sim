//! `ProgramModels` — which models a program offers and which one runs.

use super::*;

/// Reads the models of one program: their names, the running one, the one that
/// is about to take over and whether the choice is pinned.
///
/// `curl … {"type":"ExecuteCommand","command":"ProgramModels","params":{"api_id":N}}`
pub(crate) struct ProgramModelsProvider;

impl lunco_api::ApiQueryProvider for ProgramModelsProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ProgramModels"
    }

    fn simulation_read_scope(&self, _params: &ApiValue) -> lunco_api::SimulationQueryReadScope {
        lunco_api::SimulationQueryReadScope::EntityTargets
    }

    fn simulation_entity_reads(&self, params: &ApiValue) -> Vec<lunco_core::GlobalEntityId> {
        params
            .get("api_id")
            .or_else(|| params.get("entity"))
            .and_then(api_u64)
            .map(lunco_core::GlobalEntityId::from_raw)
            .into_iter()
            .collect()
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(entity) = resolve_param_entity(world, params)? else {
            return api_error(
                ApiErrorCode::DeserializationError,
                "ProgramModels needs the `api_id` of a program",
            );
        };
        let Some(models) = world.get::<lunco_usd_sim_cosim::program_models::ProgramModels>(entity)
        else {
            return api_error(
                ApiErrorCode::EntityNotFound,
                "the entity runs no Modelica program with several models",
            );
        };
        api_ok(api_value!({
            "models": models.names().map(str::to_owned).collect::<Vec<_>>(),
            "running": models.running(),
            "selected": models.selected(),
            "pinned": models.is_pinned(),
        }))
    }
}
