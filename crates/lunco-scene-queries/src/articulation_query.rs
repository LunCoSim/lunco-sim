//! `QueryArticulation` — a jointed chain in its joint coordinates.

use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_api::queries::{
    ApiQueryProvider, ApiQueryRegistry, SimulationQueryReadScope, api_param_array,
};
use lunco_api::registry::ApiEntityRegistry;
use lunco_api::{ApiQueryError, ApiQueryResult, api_param_u64};
use lunco_api_core::{ApiErrorCode, ApiQueryParameterSchema, ApiQuerySchema, ApiValue, api_value};
use lunco_core::GlobalEntityId;
use lunco_physics::articulation::{Articulation, ArticulationError, JointMotion};
use lunco_usd_bevy_scene::UsdPrimPath;

/// `QueryArticulation { id, base?, point? }` → Jacobian, mass matrix and
/// gravity effort of the joints that carry a body.
pub struct QueryArticulationProvider;

fn invalid(message: &str) -> ApiQueryError {
    ApiQueryError::new(
        ApiErrorCode::DeserializationError,
        format!("QueryArticulation: {message}"),
    )
}

/// A parameter that is absent or null is omitted; any other value must parse.
fn optional<'a>(params: &'a ApiValue, name: &str) -> Option<&'a ApiValue> {
    params
        .get(name)
        .filter(|value| !matches!(value, ApiValue::Unit))
}

fn body(world: &World, params: &ApiValue, name: &str) -> Result<Entity, ApiQueryError> {
    let raw = api_param_u64(params, name)
        .ok_or_else(|| invalid(&format!("`{name}` must be an entity id")))?;
    world
        .get_resource::<ApiEntityRegistry>()
        .and_then(|registry| registry.resolve(&GlobalEntityId::from_raw(raw)))
        .filter(|entity| world.get_entity(*entity).is_ok())
        .ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("QueryArticulation: `{name}` entity {raw} not found"),
            )
        })
}

fn point(params: &ApiValue) -> Result<DVec3, ApiQueryError> {
    if optional(params, "point").is_none() {
        return Ok(DVec3::ZERO);
    }
    let values: Option<Vec<f64>> = api_param_array(params, "point")
        .and_then(|values| values.iter().map(ApiValue::as_f64).collect());
    match values.as_deref() {
        Some(&[x, y, z]) if DVec3::new(x, y, z).is_finite() => Ok(DVec3::new(x, y, z)),
        _ => Err(invalid("`point` must be three finite numbers")),
    }
}

fn refused(world: &World, error: ArticulationError) -> ApiQueryError {
    let subject = error
        .subject()
        .and_then(|entity| world.get::<UsdPrimPath>(entity))
        .map_or_else(String::new, |path| format!(" ({})", path.path));
    ApiQueryError::new(
        ApiErrorCode::CommandRejected,
        format!("QueryArticulation: {error}{subject}"),
    )
}

impl ApiQueryProvider for QueryArticulationProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "QueryArticulation"
    }

    fn schema(&self) -> ApiQuerySchema {
        let parameter =
            |name: &str, type_name: &str, required, description: &str| ApiQueryParameterSchema {
                name: name.to_owned(),
                type_name: type_name.to_owned(),
                required,
                description: description.to_owned(),
                allowed_values: None,
            };
        ApiQuerySchema {
            name: self.name().to_owned(),
            description: Some(
                "Jacobian, mass matrix and gravity effort of the jointed chain that carries one body."
                    .to_owned(),
            ),
            parameters: Some(vec![
                parameter("id", "u64", true, "The dynamic body, such as an arm's tool."),
                parameter(
                    "base",
                    "u64",
                    false,
                    "Body the chain is mounted on, taken as held. Omitted: the one static or kinematic body it reaches.",
                ),
                parameter(
                    "point",
                    "f64[3]",
                    false,
                    "Point of the Jacobian in the body's frame, metres. Omitted: the body's origin.",
                ),
            ]),
            exactly_one_of: Vec::new(),
            response: Some(
                "{ base, point_world, joints: [{ api_id, path, motion }], jacobian: 6 rows (linear xyz, angular xyz) by joint, mass_matrix: joint by joint, gravity_effort: [N m or N] }"
                    .to_owned(),
            ),
        }
    }

    fn simulation_read_scope(&self, _params: &ApiValue) -> SimulationQueryReadScope {
        SimulationQueryReadScope::EntityTargets
    }

    fn simulation_entity_reads(&self, params: &ApiValue) -> Vec<GlobalEntityId> {
        ["id", "base"]
            .into_iter()
            .filter_map(|name| api_param_u64(params, name))
            .map(GlobalEntityId::from_raw)
            .collect()
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let tool = body(world, params, "id")?;
        let base = optional(params, "base")
            .map(|_| body(world, params, "base"))
            .transpose()?;
        let point = point(params)?;
        let arm = Articulation::read(world, tool, base).map_err(|error| refused(world, error))?;
        let gravity_effort = arm
            .gravity_effort(world)
            .map_err(|error| refused(world, error))?;

        let registry = world.get_resource::<ApiEntityRegistry>();
        let id = |entity| {
            registry
                .and_then(|registry| registry.api_id_for(entity))
                .map(|id| id.get())
        };
        let joints = arm
            .joints
            .iter()
            .map(|joint| {
                api_value!({
                    "api_id": id(joint.entity),
                    "path": world.get::<UsdPrimPath>(joint.entity).map(|path| path.path.as_str()),
                    "motion": match joint.motion {
                        JointMotion::Revolute => "revolute",
                        JointMotion::Prismatic => "prismatic",
                    },
                })
            })
            .collect::<Vec<_>>();
        let columns = arm.jacobian(point);
        let jacobian = (0..3)
            .map(|axis| columns.iter().map(|column| column.0[axis]).collect())
            .chain((0..3).map(|axis| columns.iter().map(|column| column.1[axis]).collect()))
            .collect::<Vec<Vec<f64>>>();
        Ok(Some(api_value!({
            "base": id(arm.base),
            "point_world": arm.point_world(point).to_array().to_vec(),
            "joints": joints,
            "jacobian": jacobian,
            "mass_matrix": arm.mass_matrix(),
            "gravity_effort": gravity_effort,
        })))
    }
}

pub fn register(app: &mut App) {
    app.init_resource::<ApiQueryRegistry>();
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(QueryArticulationProvider);
}
