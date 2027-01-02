//! API query providers for the render inventory of the main world.
//!
//! The renderer's per-frame CPU cost scales with what it is asked to draw:
//! mesh entities, the views that cull them (cameras, cascades, point and spot
//! shadow faces) and the casters each shadow view collects. [`RenderInventory`]
//! reports those quantities so a frame-time investigation can tell a cost that
//! comes from scene size apart from one that comes from per-entity work.
//!
//! This adapter keeps API serialization out of the render crates; windowed
//! hosts install [`RenderApiQueriesPlugin`], headless hosts never do.
//!
//! [`ReadSkyProvider`] reports the computed sky of a scene on a body with air.

use std::collections::BTreeMap;

use bevy::camera::visibility::ViewVisibility;
use bevy::camera::{Camera, RenderTarget};
use bevy::light::{DirectionalLight, NotShadowCaster, PointLight, SpotLight};
use bevy::mesh::Mesh3d;
use bevy::prelude::*;
use lunco_api::{ApiQueryError, ApiQueryProvider, ApiQueryRegistry, ApiQueryResult, api_param_u64};
use lunco_api_core::{ApiErrorCode, ApiQueryParameterSchema, ApiQuerySchema, ApiValue, api_value};

/// Default number of mesh groups reported.
const DEFAULT_GROUP_LIMIT: u64 = 20;
/// Default ancestor depth used to group mesh entities.
const DEFAULT_GROUP_DEPTH: u64 = 2;
/// Largest accepted ancestor depth.
const MAX_GROUP_DEPTH: u64 = 16;

/// Registers the render inventory and sky queries.
pub struct RenderApiQueriesPlugin;

impl Plugin for RenderApiQueriesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ApiQueryRegistry>();
        app.world_mut()
            .resource_mut::<ApiQueryRegistry>()
            .register(RenderInventoryProvider);
        app.world_mut()
            .resource_mut::<ApiQueryRegistry>()
            .register(ReadSkyProvider);
    }
}

/// `RenderInventory`: scene size as the renderer sees it.
pub struct RenderInventoryProvider;

/// Mesh counts for one group of mesh entities.
#[derive(Default)]
struct MeshGroup {
    meshes: usize,
    visible: usize,
    shadow_casters: usize,
}

/// Count of lights of one kind and how many cast shadows.
#[derive(Default)]
struct LightCount {
    count: usize,
    shadows: usize,
}

impl LightCount {
    fn add(&mut self, shadows: bool) {
        self.count += 1;
        self.shadows += usize::from(shadows);
    }

    fn api_value(&self) -> ApiValue {
        api_value!({ "count": self.count, "shadows": self.shadows })
    }
}

fn optional_u64(params: &ApiValue, name: &str, default: u64) -> Result<u64, ApiQueryError> {
    match params.get(name) {
        None => Ok(default),
        Some(_) => api_param_u64(params, name).ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!("RenderInventory: `{name}` must be an unsigned integer"),
            )
        }),
    }
}

fn parameter(name: &str, description: &str) -> ApiQueryParameterSchema {
    ApiQueryParameterSchema {
        name: name.to_owned(),
        type_name: "u64".to_owned(),
        required: false,
        description: description.to_owned(),
        allowed_values: None,
    }
}

/// Name of the ancestor `depth` levels above `entity`, or of the nearest
/// named ancestor below that depth when the chain is shorter.
fn group_name(world: &World, entity: Entity, depth: u64) -> String {
    let mut current = entity;
    let mut label = world
        .get::<Name>(entity)
        .map(|name| name.as_str().to_owned());
    for _ in 0..depth {
        let Some(parent) = world.get::<ChildOf>(current).map(ChildOf::parent) else {
            break;
        };
        current = parent;
        if let Some(name) = world.get::<Name>(current) {
            label = Some(name.as_str().to_owned());
        }
    }
    label.unwrap_or_else(|| "<unnamed>".to_owned())
}

fn target_kind(target: Option<&RenderTarget>) -> &'static str {
    match target {
        None | Some(RenderTarget::Window(_)) => "window",
        Some(RenderTarget::Image(_)) => "image",
        Some(RenderTarget::TextureView(_)) => "texture_view",
        Some(RenderTarget::None { .. }) => "none",
    }
}

impl ApiQueryProvider for RenderInventoryProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "RenderInventory"
    }

    fn schema(&self) -> ApiQuerySchema {
        ApiQuerySchema {
            name: self.name().to_owned(),
            description: Some(
                "Read the render-relevant size of the scene: entity count, mesh entities with their current view visibility and shadow participation, lights by kind with shadow maps, the shadow maps that the last rendered frame drew and those it kept because their light and casters did not change (absent without a renderer), how many parts are drawn together in how many pieces and why other parts are not, every camera, how many world transforms the last frame wrote with the topmost moved entities, and the scene parts that contribute the most mesh entities. ViewVisibility is the union over all views of the last completed frame."
                    .to_owned(),
            ),
            parameters: Some(vec![
                parameter("group_depth", "Ancestor levels above each mesh used to group it (default 2, at most 16)."),
                parameter("group_limit", "Largest number of mesh groups returned (default 20)."),
            ]),
            exactly_one_of: Vec::new(),
            response: Some(
                "{ entities: usize, meshes: { total: usize, visible: usize, shadow_casters: usize, visible_shadow_casters: usize }, lights: { directional: { count, shadows }, point: { count, shadows }, spot: { count, shadows } }, shadow_maps: { drawn: usize, kept: usize, drawn_on_copy: usize, drawn_in_total: usize, drawn_on_copy_in_total: usize, spot_sizes: [usize] } | (), moved: { total: usize, ticks_ago: usize, tops: [{ name: string, entities: usize }] }, merging: { merged_parts: usize, pieces: usize, meshes: usize, separate: { reason: usize } } | (), cameras: [{ name: string | (), entity: u64, order: isize, active: bool, target: \"window\" | \"image\" | \"texture_view\" | \"none\" }], mesh_groups: [{ name: string, meshes: usize, visible: usize, shadow_casters: usize }] } with cameras in order and groups by descending mesh count, then name."
                    .to_owned(),
            ),
        }
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let group_depth = optional_u64(params, "group_depth", DEFAULT_GROUP_DEPTH)?;
        if group_depth > MAX_GROUP_DEPTH {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!("RenderInventory: `group_depth` must be at most {MAX_GROUP_DEPTH}"),
            ));
        }
        let group_limit = optional_u64(params, "group_limit", DEFAULT_GROUP_LIMIT)? as usize;
        let unavailable = || {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                "RenderInventory: render components are not registered in this world",
            )
        };

        let mut meshes = QueryState::<
            (Entity, Option<&ViewVisibility>, Has<NotShadowCaster>),
            With<Mesh3d>,
        >::try_new(world)
        .ok_or_else(unavailable)?;
        let (mut total, mut visible, mut casters, mut visible_casters) = (0, 0, 0, 0);
        let mut groups: BTreeMap<String, MeshGroup> = BTreeMap::new();
        for (entity, view, not_caster) in meshes.iter(world) {
            let is_visible = view.is_some_and(|view| view.get());
            total += 1;
            visible += usize::from(is_visible);
            casters += usize::from(!not_caster);
            visible_casters += usize::from(is_visible && !not_caster);
            let group = groups
                .entry(group_name(world, entity, group_depth))
                .or_default();
            group.meshes += 1;
            group.visible += usize::from(is_visible);
            group.shadow_casters += usize::from(!not_caster);
        }

        let (mut directional, mut point, mut spot) = (
            LightCount::default(),
            LightCount::default(),
            LightCount::default(),
        );
        if let Some(mut lights) = QueryState::<&DirectionalLight>::try_new(world) {
            lights
                .iter(world)
                .for_each(|light| directional.add(light.shadow_maps_enabled));
        }
        if let Some(mut lights) = QueryState::<&PointLight>::try_new(world) {
            lights
                .iter(world)
                .for_each(|light| point.add(light.shadow_maps_enabled));
        }
        if let Some(mut lights) = QueryState::<&SpotLight>::try_new(world) {
            lights
                .iter(world)
                .for_each(|light| spot.add(light.shadow_maps_enabled));
        }

        let mut cameras: Vec<_> =
            QueryState::<(Entity, &Camera, Option<&Name>, Option<&RenderTarget>)>::try_new(world)
                .ok_or_else(unavailable)?
                .iter(world)
                .map(|(entity, camera, name, target)| {
                    (
                        camera.order,
                        entity,
                        camera.is_active,
                        name.map(|n| n.as_str().to_owned()),
                        target_kind(target),
                    )
                })
                .collect();
        cameras.sort_by_key(|(order, entity, ..)| (*order, *entity));

        let mut sorted: Vec<_> = groups.into_iter().collect();
        sorted.sort_by(|a, b| b.1.meshes.cmp(&a.1.meshes).then_with(|| a.0.cmp(&b.0)));
        sorted.truncate(group_limit);

        Ok(Some(api_value!({
            "entities": world.entities().len() as usize,
            "moved": moved_inventory(world, group_limit),
            "meshes": {
                "total": total,
                "visible": visible,
                "shadow_casters": casters,
                "visible_shadow_casters": visible_casters,
            },
            "lights": {
                "directional": directional.api_value(),
                "point": point.api_value(),
                "spot": spot.api_value(),
            },
            "shadow_maps": world.get_resource::<lunco_render::ShadowMapWork>().map(|work| {
                let counts = work.counts();
                api_value!({
                    "drawn": counts.drawn as usize,
                    "kept": counts.kept as usize,
                    "drawn_on_copy": counts.drawn_on_copy as usize,
                    "drawn_in_total": counts.drawn_in_total as usize,
                    "drawn_on_copy_in_total": counts.drawn_on_copy_in_total as usize,
                    "spot_sizes": counts
                        .spot_sizes
                        .iter()
                        .map(|size| *size as usize)
                        .collect::<Vec<_>>(),
                })
            }),
            "merging": world.get_resource::<lunco_render::PartMergeReport>().map(|report| {
                api_value!({
                    "merged_parts": report.merged_parts,
                    "pieces": report.pieces,
                    "meshes": report.meshes,
                    "separate": ApiValue::Map(
                        report
                            .separate
                            .iter()
                            .map(|(reason, parts)| ((*reason).into(), api_value!(*parts)))
                            .collect(),
                    ),
                })
            }),
            "cameras": cameras
                .into_iter()
                .map(|(order, entity, active, name, target)| api_value!({
                    "name": name,
                    "entity": entity.to_bits(),
                    "order": order as i64,
                    "active": active,
                    "target": target,
                }))
                .collect::<Vec<_>>(),
            "mesh_groups": sorted
                .into_iter()
                .map(|(name, group)| api_value!({
                    "name": name,
                    "meshes": group.meshes,
                    "visible": group.visible,
                    "shadow_casters": group.shadow_casters,
                }))
                .collect::<Vec<_>>(),
        })))
    }
}

/// Change ticks between the systems of one propagation pass. Each system that
/// runs takes one, and a frame takes thousands.
const PASS_TICKS: u32 = 400;

/// How many world transforms the last propagation pass wrote, and the topmost
/// of them. What hangs below a moved entity is placed, culled and extracted
/// anew, so one busy node near the root costs as much as if the whole scene
/// moved.
fn moved_inventory(world: &World, limit: usize) -> ApiValue {
    let now = world.read_change_tick().get();
    let age = |entity: Entity| {
        world
            .get_entity(entity)
            .ok()
            .and_then(|entity| entity.get_change_ticks::<GlobalTransform>())
            .map(|ticks| now.wrapping_sub(ticks.changed.get()))
    };
    let latest = QueryState::<Entity, With<GlobalTransform>>::try_new(world)
        .and_then(|mut placed| placed.iter(world).filter_map(age).min())
        .unwrap_or(u32::MAX);
    let moved = |entity: Entity| age(entity).is_some_and(|age| age - latest < PASS_TICKS);
    let mut tops: BTreeMap<Entity, usize> = BTreeMap::new();
    let mut total = 0;
    if let Some(mut placed) = QueryState::<Entity, With<GlobalTransform>>::try_new(world) {
        for entity in placed.iter(world).filter(|entity| moved(*entity)) {
            total += 1;
            let mut top = entity;
            while let Some(parent) = world
                .get::<ChildOf>(top)
                .map(ChildOf::parent)
                .filter(|parent| moved(*parent))
            {
                top = parent;
            }
            *tops.entry(top).or_default() += 1;
        }
    }
    let mut tops: Vec<_> = tops
        .into_iter()
        .map(|(entity, below)| (group_name(world, entity, 0), below))
        .collect();
    tops.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    tops.truncate(limit);
    api_value!({
        "total": total as usize,
        "ticks_ago": latest as usize,
        "tops": tops
            .into_iter()
            .map(|(name, entities)| api_value!({ "name": name, "entities": entities }))
            .collect::<Vec<_>>(),
    })
}

/// `ReadSky`: the light of the scene's computed sky.
pub struct ReadSkyProvider;

fn channels(light: bevy::math::DVec3) -> ApiValue {
    api_value!([light.x, light.y, light.z])
}

impl ApiQueryProvider for ReadSkyProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "ReadSky"
    }

    fn schema(&self) -> ApiQuerySchema {
        ApiQuerySchema {
            name: self.name().to_owned(),
            description: Some(
                "Read the sky of the air at the scene's site: the height and Sun elevation it was computed for, its luminance at the zenith and one degree above the horizon at a right angle to the Sun, its illuminance on a level surface, and the fraction of the Sun's light that the air lets through. Values are per red, green and blue channel. `air` is false when the site's body has no air, the scene has no site, or the site states that it has none. `problem` names why a scene with air has no sky."
                    .to_owned(),
            ),
            parameters: None,
            exactly_one_of: Vec::new(),
            response: Some(
                "{ air: bool, settled: bool, problem: { code: string, message: string } | (), sky: { body: int, height_m: f64, sun_elevation_deg: f64, sun_fraction: [f64; 3], zenith_cd_m2: [f64; 3], horizon_cd_m2: [f64; 3], sky_illuminance_lux: [f64; 3], stars: bool } | () }. `settled` is true when the cameras show the sky of the present moment."
                    .to_owned(),
            ),
        }
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        let state = world
            .get_resource::<lunco_environment::sky::SkyState>()
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    "ReadSky: this host shows no sky",
                )
            })?;
        let problem = state.problem.as_ref().map_or(ApiValue::Unit, |problem| {
            api_value!({ "code": problem.code().to_owned(), "message": problem.to_string() })
        });
        let sky = state.reading.map_or(ApiValue::Unit, |sky| {
            api_value!({
                "body": sky.body,
                "height_m": sky.height_m,
                "sun_elevation_deg": sky.sun_elevation_deg,
                "sun_fraction": channels(sky.sun_fraction),
                "zenith_cd_m2": channels(sky.zenith),
                "horizon_cd_m2": channels(sky.horizon),
                "sky_illuminance_lux": channels(sky.sky_illuminance),
                "stars": sky.stars,
            })
        });
        Ok(Some(api_value!({
            "air": state.air,
            "settled": state.settled,
            "problem": problem,
            "sky": sky,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(value: Option<&ApiValue>) -> u64 {
        match value {
            Some(ApiValue::Int(value)) => u64::try_from(*value).expect("non-negative count"),
            Some(ApiValue::UInt(value)) => *value,
            other => panic!("expected a count, got {other:?}"),
        }
    }

    fn run(world: &World, params: ApiValue) -> ApiValue {
        RenderInventoryProvider
            .execute(world, &params)
            .expect("inventory succeeds")
            .expect("inventory returns a value")
    }

    #[test]
    fn inventory_counts_meshes_casters_lights_and_groups() {
        let mut world = World::new();
        let part = world.spawn(Name::new("Panels")).id();
        for index in 0..3 {
            let mut mesh = world.spawn((
                Name::new(format!("Panel{index}")),
                Mesh3d::default(),
                ChildOf(part),
                ViewVisibility::default(),
            ));
            if index == 0 {
                mesh.insert(NotShadowCaster);
            }
        }
        world.spawn((Mesh3d::default(), ViewVisibility::default()));
        world.spawn(PointLight {
            shadow_maps_enabled: true,
            ..default()
        });
        world.spawn(SpotLight::default());
        world.spawn((
            Camera {
                order: 2,
                ..default()
            },
            Name::new("Chrome"),
        ));
        world.spawn((Camera::default(), Name::new("Scene")));

        let result = run(&world, api_value!({ "group_depth": 1u64 }));
        let meshes = result.get("meshes").unwrap();
        assert_eq!(count(meshes.get("total")), 4);
        assert_eq!(count(meshes.get("shadow_casters")), 3);
        assert_eq!(count(meshes.get("visible")), 0);
        let lights = result.get("lights").unwrap();
        let point = lights.get("point").unwrap();
        assert_eq!(
            (count(point.get("count")), count(point.get("shadows"))),
            (1, 1)
        );
        let spot = lights.get("spot").unwrap();
        assert_eq!(
            (count(spot.get("count")), count(spot.get("shadows"))),
            (1, 0)
        );
        let ApiValue::Array(cameras) = result.get("cameras").unwrap() else {
            panic!("cameras are an array");
        };
        assert_eq!(cameras[0].get("name"), Some(&api_value!("Scene")));
        assert_eq!(cameras[1].get("name"), Some(&api_value!("Chrome")));
        let ApiValue::Array(groups) = result.get("mesh_groups").unwrap() else {
            panic!("groups are an array");
        };
        assert_eq!(groups[0].get("name"), Some(&api_value!("Panels")));
        assert_eq!(count(groups[0].get("meshes")), 3);
    }

    #[test]
    fn inventory_rejects_an_unbounded_group_depth() {
        let world = World::new();
        let error = RenderInventoryProvider
            .execute(&world, &api_value!({ "group_depth": 99u64 }))
            .expect_err("depth is bounded");
        assert_eq!(error.code, ApiErrorCode::DeserializationError);
    }
}
