//! Georeferenced raster layers sampled at geographic points, with or without a
//! DEM terrain.
//!
//! A layer is one band of a GeoTIFF/COG (NDVI, a soil property, a class map)
//! loaded by name from an asset URI with [`LoadRasterLayer`]. The `RasterLayer`
//! query reads its value under many latitude/longitude points at once, so a
//! scene without terrain can still ask what lies under a clicked spot or a grid
//! of cells. Rhai converts a site position to a point with `site_geolocation`.
//! Which layers to load, and what the values mean, is the caller's policy.
//!
//! Reads run on the async compute pool; a newer load of the same name retires
//! an in-flight one by generation, so completion order never selects the
//! published raster. Layers belong to the scene and are released with it.

use std::collections::BTreeMap;
use std::sync::Arc;

use bevy::asset::AssetPath;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, futures_lite::future};
use lunco_api::queries::{
    ApiQueryError, ApiQueryProvider, ApiQueryRegistry, ApiQueryResult, api_param_array,
};
use lunco_api_core::{ApiErrorCode, ApiValue, api_value};
use lunco_core::{AppSceneExt, Command, SceneResource, on_command, register_commands};
use lunco_geotiff::{GeoRaster, SampleFilter};

/// Largest source file read for one layer, bytes.
const MAX_SOURCE_BYTES: usize = 256 * 1024 * 1024;
/// Largest band held for one layer, samples.
const MAX_SAMPLES: u64 = 8192 * 8192;
/// Most points one `RasterLayer` query samples.
const MAX_POINTS: usize = 65_536;

/// Load one band of a georeferenced raster as the layer `layer`, replacing a
/// layer of that name. `source` is an asset URI (`lunco://…`, or a Twin file's
/// stable address from `twin_address(...)`); `unit` is the caller's label for
/// the values, reported back unchanged.
#[Command(default, simulation)]
pub struct LoadRasterLayer {
    /// Layer name, unique within the scene.
    pub layer: String,
    /// Asset URI of the GeoTIFF.
    pub source: String,
    /// Unit of the band's values, as the dataset declares it.
    pub unit: String,
}

/// Release the layer `layer`.
#[Command(default, simulation)]
pub struct UnloadRasterLayer {
    /// Layer name.
    pub layer: String,
}

/// Lifecycle of a layer's latest load.
#[derive(Debug, Clone, PartialEq)]
pub enum RasterLayerState {
    /// The raster is being read.
    Loading,
    /// The raster is held and can be sampled.
    Ready(Arc<GeoRaster>),
    /// The latest load failed; the layer has no values.
    Failed(String),
}

/// One named layer.
#[derive(Debug, Clone, PartialEq)]
pub struct RasterLayer {
    /// Monotonic load generation; only the latest may publish.
    pub generation: u64,
    /// Asset URI of the latest load.
    pub source: String,
    /// Caller's unit label.
    pub unit: String,
    /// Lifecycle of the latest load.
    pub state: RasterLayerState,
}

/// The scene's raster layers, by name.
#[derive(Resource, Default)]
pub struct RasterLayers {
    layers: BTreeMap<String, RasterLayer>,
    tasks: Vec<(String, u64, Task<Result<GeoRaster, String>>)>,
    generation: u64,
}

impl SceneResource for RasterLayers {}

impl RasterLayers {
    /// The layer named `layer`.
    pub fn get(&self, layer: &str) -> Option<&RasterLayer> {
        self.layers.get(layer)
    }
}

#[on_command(LoadRasterLayer)]
fn on_load_raster_layer(
    trigger: On<LoadRasterLayer>,
    mut layers: ResMut<RasterLayers>,
    asset_server: Option<Res<AssetServer>>,
    twin_roots: Option<Res<lunco_assets_core::TwinRoots>>,
) {
    let request = trigger.event();
    let name = request.layer.trim();
    if name.is_empty() {
        warn!("[raster-layer] load rejected: `layer` names no layer");
        return;
    }
    let Some(server) = asset_server else {
        warn!("[raster-layer] load of `{name}` rejected: the asset server is unavailable");
        return;
    };
    layers.generation += 1;
    let generation = layers.generation;
    let mut layer = RasterLayer {
        generation,
        source: request.source.clone(),
        unit: request.unit.clone(),
        state: RasterLayerState::Loading,
    };
    match lunco_assets_core::asset_path::load_source_uri(
        request.source.trim(),
        twin_roots.as_deref(),
    ) {
        Ok(path) => {
            let task = AsyncComputeTaskPool::get().spawn(read_layer(server.clone(), path));
            layers.tasks.push((name.to_owned(), generation, task));
        }
        Err(error) => {
            let error = format!("source `{}` is not readable: {error}", request.source);
            warn!("[raster-layer] `{name}`: {error}");
            layer.state = RasterLayerState::Failed(error);
        }
    }
    layers.layers.insert(name.to_owned(), layer);
}

#[on_command(UnloadRasterLayer)]
fn on_unload_raster_layer(trigger: On<UnloadRasterLayer>, mut layers: ResMut<RasterLayers>) {
    let name = trigger.event().layer.trim();
    if layers.layers.remove(name).is_none() {
        warn!("[raster-layer] unload rejected: no layer `{name}` is loaded");
    }
    layers.tasks.retain(|(layer, _, _)| layer != name);
}

register_commands!(on_load_raster_layer, on_unload_raster_layer);

async fn read_layer(server: AssetServer, path: AssetPath<'static>) -> Result<GeoRaster, String> {
    let bytes = lunco_assets_core::registered_read::read_registered_asset_bytes(
        &server,
        &path,
        MAX_SOURCE_BYTES,
    )
    .await
    .map_err(|error| format!("reading `{path}`: {error}"))?;
    GeoRaster::decode(&bytes, MAX_SAMPLES).map_err(|error| format!("`{path}`: {error}"))
}

/// Publish completed loads whose generation is still current.
fn finish_raster_layers(mut layers: ResMut<RasterLayers>) {
    if layers.tasks.is_empty() {
        return;
    }
    let mut finished = Vec::new();
    layers.tasks.retain_mut(|(name, generation, task)| {
        match future::block_on(future::poll_once(task)) {
            Some(result) => {
                finished.push((name.clone(), *generation, result));
                false
            }
            None => true,
        }
    });
    for (name, generation, result) in finished {
        let Some(layer) = layers.layers.get_mut(&name) else {
            continue;
        };
        if layer.generation != generation {
            continue;
        }
        layer.state = match result {
            Ok(raster) => {
                info!(
                    "[raster-layer] `{name}` ready: {} x {} from {}",
                    raster.width(),
                    raster.height(),
                    layer.source
                );
                RasterLayerState::Ready(Arc::new(raster))
            }
            Err(error) => {
                warn!("[raster-layer] `{name}` failed: {error}");
                RasterLayerState::Failed(error)
            }
        };
    }
}

/// `RasterLayer` — the state of one raster layer and its values under points.
///
/// params: `{ layer: string, points?: [[lat, lon], ...], filter?: "bilinear" |
/// "nearest" }` with at most 65536 points in degrees of the raster's own datum;
/// `filter` defaults to `bilinear`, use `nearest` for class maps · returns
/// `{ layer, state, error, source, unit, width, height, metadata, values }`,
/// where `metadata` maps the raster's `GDAL_METADATA` items (a composite's
/// report) to their text, and `state`
/// is `loading`, `ready` or `failed` and `values` holds the value under each
/// point (`()` outside the raster, over no-data, or until the layer is ready).
pub struct RasterLayerProvider;

fn param_error(message: impl Into<String>) -> ApiQueryError {
    ApiQueryError::new(
        ApiErrorCode::DeserializationError,
        format!("RasterLayer: {}", message.into()),
    )
}

impl ApiQueryProvider for RasterLayerProvider {
    fn name(&self) -> &'static str {
        "RasterLayer"
    }

    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(ApiValue::Str(name)) = params.get("layer") else {
            return Err(param_error("`layer` must name a layer"));
        };
        let filter = match params.get("filter") {
            None | Some(ApiValue::Unit) => SampleFilter::Bilinear,
            Some(ApiValue::Str(filter)) if filter == "bilinear" => SampleFilter::Bilinear,
            Some(ApiValue::Str(filter)) if filter == "nearest" => SampleFilter::Nearest,
            Some(_) => return Err(param_error("`filter` must be `bilinear` or `nearest`")),
        };
        let mut points = Vec::new();
        if let Some(values) = api_param_array(params, "points") {
            if values.len() > MAX_POINTS {
                return Err(param_error(format!("at most {MAX_POINTS} points")));
            }
            for (index, point) in values.iter().enumerate() {
                let coordinates = match point {
                    ApiValue::Array(pair) if pair.len() == 2 => {
                        pair[0].as_f64().zip(pair[1].as_f64())
                    }
                    _ => None,
                };
                match coordinates {
                    Some((lat, lon)) if lat.is_finite() && lon.is_finite() => {
                        points.push((lat, lon))
                    }
                    _ => {
                        return Err(param_error(format!(
                            "points[{index}] must be a finite [lat, lon]"
                        )));
                    }
                }
            }
        }
        let Some(layers) = world.get_resource::<RasterLayers>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "RasterLayer: raster layers are not registered",
            ));
        };
        let Some(layer) = layers.get(name) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::CommandRejected,
                format!("RasterLayer: no layer `{name}` is loaded"),
            ));
        };
        let (state, error, raster) = match &layer.state {
            RasterLayerState::Loading => ("loading", None, None),
            RasterLayerState::Ready(raster) => ("ready", None, Some(raster)),
            RasterLayerState::Failed(error) => ("failed", Some(error.clone()), None),
        };
        let metadata = ApiValue::Map(
            raster
                .map(|raster| raster.metadata())
                .unwrap_or_default()
                .iter()
                .map(|(name, value)| (name.clone(), ApiValue::Str(value.clone())))
                .collect(),
        );
        let values: Vec<Option<f64>> = points
            .iter()
            .map(|&(lat, lon)| raster.and_then(|raster| raster.sample(lat, lon, filter)))
            .collect();
        Ok(Some(api_value!({
            "layer": name.clone(),
            "state": state,
            "error": error,
            "source": layer.source.clone(),
            "unit": layer.unit.clone(),
            "width": raster.map(|raster| raster.width() as i64),
            "height": raster.map(|raster| raster.height() as i64),
            "metadata": metadata,
            "values": values,
        })))
    }
}

/// Register the layer commands, completion system and query.
pub fn register(app: &mut App) {
    app.init_scene_resource::<RasterLayers>();
    app.add_systems(Update, finish_raster_layers);
    register_all_commands(app);
    app.init_resource::<ApiQueryRegistry>();
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(RasterLayerProvider);
}
