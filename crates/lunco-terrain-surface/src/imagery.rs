//! Georeferenced imagery draped over a DEM terrain, or over a chosen prim, at
//! runtime.
//!
//! A dated multispectral scene (Sentinel-2 L2A bands, for example) is selected
//! from data while the scene runs: application or Twin policy reads the
//! dataset catalog (`ListDatasets` exposes each source's domain metadata),
//! chooses an acquisition, product and band sources, and sends
//! [`SetTerrainImagery`]. This owner reads the selected local rasters through
//! the registered asset sources, reprojects them onto the terrain's own DEM
//! crop through the shared [`lunco_geotiff::CropLattice`], computes the
//! product, and publishes a drape texture. With a `target` the same product
//! covers that prim's mesh instead, placed by the site anchor
//! ([`crate::imagery_prim`]), so flat or authored ground needs no DEM. Nothing
//! is baked ahead and nothing is authored into USD.
//!
//! The result is a pure function of the source bytes and the request, so a
//! replay over the same cached datasets is deterministic without a network.
//! Work runs on the async compute pool; a newer request retires an in-flight
//! one by generation, so completion order never selects the published layer.

use bevy::asset::{AssetPath, RenderAssetUsages};
use bevy::ecs::query::QueryState;
use bevy::image::Image;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, futures_lite::future};
use lunco_api::queries::{
    ApiQueryError, ApiQueryProvider, ApiQueryRegistry, ApiQueryResult, api_param_array,
};
use lunco_api_core::{ApiErrorCode, ApiValue, api_value};
use lunco_core::{Command, on_command, register_commands};
use lunco_geotiff::{CropLattice, GeoFrame, GeoTransform, SampleFilter, SourceRaster};
use wgpu_types::{Extent3d, TextureDimension, TextureFormat};

use crate::terrain::{DemBaseGrid, TerrainCropGeoreference};

/// Largest source raster read for one band, bytes. Field-scale crops of
/// Sentinel-2 COGs are a few megabytes; a full 110 km tile is not a runtime
/// drape input.
const MAX_SOURCE_BYTES: usize = 256 * 1024 * 1024;
/// Drape texels per side accepted by [`SetTerrainImagery`].
const RESOLUTION_RANGE: std::ops::RangeInclusive<u32> = 2..=4096;

/// Imagery product computed from the selected bands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageryProduct {
    /// Normalized difference vegetation index `(nir - red) / (nir + red)`.
    Ndvi,
    /// Surface reflectance of the `red` source band, as greyscale.
    Reflectance,
}

impl ImageryProduct {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "ndvi" => Some(Self::Ndvi),
            "reflectance" => Some(Self::Reflectance),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Ndvi => "ndvi",
            Self::Reflectance => "reflectance",
        }
    }
}

/// Drape georeferenced imagery over every DEM terrain whose crop is
/// georeferenced, or over the prim `target`. The selection — which acquisition, which bands, which
/// classes to mask, the display range — is the caller's policy; this command
/// only executes it.
///
/// Sources are asset URIs of GeoTIFF/COG rasters in a CRS `lunco-geotiff`
/// reads: `lunco://…` for library assets, or a Twin file's stable address
/// (`twin_address("twin:/…")` in Rhai), which must belong to an open Twin. Each must lie on the terrain's body: a WGS84
/// source needs a terrain whose DEM declares `WGS84`, and a spherical source
/// must share the terrain's sphere. A prim target is on the site anchor's body.
#[Command(default, simulation)]
pub struct SetTerrainImagery {
    /// Prim to drape instead of the DEM terrains: a mesh (or a prim with one
    /// generated mesh child) carrying a shader material that declares the
    /// overlay layer, whose texture coordinates are a planar map of its
    /// footprint, in a scene with one site anchor. `None` drapes every DEM
    /// terrain.
    pub target: Option<Entity>,
    /// `"ndvi"` or `"reflectance"`.
    pub product: String,
    /// Red band source (Sentinel-2 B04).
    pub red: String,
    /// Near-infrared band source (Sentinel-2 B08); required for `"ndvi"`.
    pub nir: String,
    /// Optional scene-classification source (Sentinel-2 SCL), sampled by
    /// nearest neighbour.
    pub classes: String,
    /// Class values in `classes` that mask a texel (cloud, shadow, no data).
    pub mask_classes: Vec<u32>,
    /// Reflectance = digital number × `reflectance_scale` + `reflectance_offset`,
    /// as the product metadata declares.
    pub reflectance_scale: f64,
    /// See `reflectance_scale`.
    pub reflectance_offset: f64,
    /// Product value shown at the low end of the colour ramp.
    pub range_min: f64,
    /// Product value shown at the high end of the colour ramp.
    pub range_max: f64,
    /// Drape texels per side.
    pub resolution: u32,
    /// Drape opacity over the lit terrain, `0..=1`.
    pub opacity: f32,
    /// Caller identity of this selection (an acquisition id), reported back by
    /// the `TerrainImagery` query.
    pub label: String,
}

/// Remove every runtime imagery drape, on terrains and prims, restoring the
/// authored material.
#[Command(default, simulation)]
pub struct ClearTerrainImagery {}

/// A validated imagery request.
#[derive(Debug, Clone, PartialEq)]
struct ImageryRequest {
    product: ImageryProduct,
    red: String,
    nir: Option<String>,
    classes: Option<String>,
    mask_classes: Vec<u32>,
    reflectance_scale: f64,
    reflectance_offset: f64,
    range: [f64; 2],
    resolution: u32,
    opacity: f32,
    label: String,
}

impl ImageryRequest {
    fn from_command(command: &SetTerrainImagery) -> Result<Self, String> {
        let product = ImageryProduct::parse(&command.product)
            .ok_or_else(|| format!("unknown imagery product `{}`", command.product))?;
        let optional = |uri: &str| (!uri.trim().is_empty()).then(|| uri.trim().to_owned());
        let red = optional(&command.red).ok_or("imagery requires a `red` source")?;
        let nir = optional(&command.nir);
        if product == ImageryProduct::Ndvi && nir.is_none() {
            return Err("NDVI requires a `nir` source".into());
        }
        if !command.reflectance_scale.is_finite()
            || command.reflectance_scale == 0.0
            || !command.reflectance_offset.is_finite()
        {
            return Err("reflectance scale must be finite and non-zero, offset finite".into());
        }
        if !command.range_min.is_finite()
            || !command.range_max.is_finite()
            || command.range_max <= command.range_min
        {
            return Err("display range must be finite with range_max > range_min".into());
        }
        if !RESOLUTION_RANGE.contains(&command.resolution) {
            return Err(format!(
                "resolution must be within {}..={}",
                RESOLUTION_RANGE.start(),
                RESOLUTION_RANGE.end()
            ));
        }
        if !(0.0..=1.0).contains(&command.opacity) {
            return Err("opacity must be within 0..=1".into());
        }
        Ok(Self {
            product,
            red,
            nir,
            classes: optional(&command.classes),
            mask_classes: command.mask_classes.clone(),
            reflectance_scale: command.reflectance_scale,
            reflectance_offset: command.reflectance_offset,
            range: [command.range_min, command.range_max],
            resolution: command.resolution,
            opacity: command.opacity,
            label: command.label.clone(),
        })
    }
}

/// The published drape texture and its opacity, consumed by the terrain
/// material binding as the overlay layer.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageryDrape {
    /// RGBA texture over the terrain's DEM UV; alpha 0 marks masked texels.
    pub texture: lunco_materials::ShaderTexture,
    /// Overlay opacity.
    pub opacity: f32,
    /// The texture's texels, from which another World builds its own.
    texels: std::sync::Arc<DrapeTexels>,
}

/// RGBA texels of a published drape, `resolution` per side.
#[derive(Debug, PartialEq)]
struct DrapeTexels {
    rgba: Vec<u8>,
    resolution: u32,
}

impl ImageryDrape {
    fn publish(
        images: &mut Assets<Image>,
        texels: std::sync::Arc<DrapeTexels>,
        opacity: f32,
    ) -> Self {
        Self {
            texture: images.add(texels.image()).into(),
            opacity,
            texels,
        }
    }
}

/// Lifecycle of a terrain's runtime imagery.
#[derive(Debug, Clone, PartialEq)]
pub enum ImageryState {
    /// The latest request is being prepared.
    Loading,
    /// The latest request is published.
    Ready,
    /// The latest request failed; no drape is shown.
    Failed(String),
}

/// Product statistics over unmasked texels of the published drape.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageryStats {
    /// Fraction of texels with a valid product value.
    pub valid_fraction: f64,
    /// Mean product value over valid texels.
    pub mean: f64,
    /// Minimum product value over valid texels.
    pub min: f64,
    /// Maximum product value over valid texels.
    pub max: f64,
}

/// Product values of a published drape, for analysis readback. Masked or
/// uncovered cells are NaN.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageryGrid {
    values: Vec<f64>,
    columns: usize,
    rows: usize,
    /// Affine map from `(x, z)` metres to fractional `(column, row)`, cell
    /// `(c, r)` spanning `c..c+1` and `r..r+1`.
    to_texel: [[f64; 3]; 2],
}

impl ImageryGrid {
    /// The product value of the cell containing `(x, z)` metres (east = `x`,
    /// north = `-z`): terrain-local on a terrain, site-frame on a prim. `None`
    /// outside the drape or where masked.
    pub fn value_at(&self, x: f64, z: f64) -> Option<f64> {
        let [c, r] = self.to_texel;
        let col = (c[0] * x + c[1] * z + c[2]).floor();
        let row = (r[0] * x + r[1] * z + r[2]).floor();
        if !(col >= 0.0
            && row >= 0.0
            && (col as usize) < self.columns
            && (row as usize) < self.rows)
        {
            return None;
        }
        let value = self.values[row as usize * self.columns + col as usize];
        value.is_finite().then_some(value)
    }
}

/// Runtime imagery published on a terrain entity. Only request admission and
/// completion write it, so `Changed` marks a real presentation change.
#[derive(Component, Debug, Clone, PartialEq)]
pub struct TerrainImagery {
    /// Monotonic request generation; only the latest may publish.
    pub generation: u64,
    /// Caller identity of the latest request.
    pub label: String,
    /// Product of the latest request.
    pub product: &'static str,
    /// Lifecycle of the latest request.
    pub state: ImageryState,
    /// Statistics of the published drape.
    pub stats: Option<ImageryStats>,
    /// Published drape; `None` while loading, after failure, or when cleared.
    pub drape: Option<ImageryDrape>,
    /// Product values of the published drape.
    pub grid: Option<std::sync::Arc<ImageryGrid>>,
}

/// The runtime imagery of one simulation entity, for the window that draws it.
/// The window owns its own texture, built from the drape's shared texels.
#[derive(Clone, PartialEq)]
pub struct MirroredTerrainImagery {
    imagery: TerrainImagery,
    prim: bool,
}

impl MirroredTerrainImagery {
    /// The imagery `entity` shows.
    pub fn of(imagery: &TerrainImagery, entity: EntityRef) -> Self {
        Self {
            imagery: imagery.clone(),
            prim: entity.contains::<crate::imagery_prim::ImageryPrim>(),
        }
    }

    /// Show `source` on a presentation entity, or clear its drape when the
    /// simulation's imagery is gone.
    pub fn apply(entity: &mut EntityWorldMut, source: Option<Self>) {
        let Some(Self { mut imagery, prim }) = source else {
            if let Some(mut shown) = entity.get_mut::<TerrainImagery>() {
                shown.drape = None;
            }
            return;
        };
        if let Some(drape) = imagery.drape.take() {
            imagery.drape = entity.world_scope(|world| {
                world.get_resource_mut::<Assets<Image>>().map(|mut images| {
                    ImageryDrape::publish(&mut images, drape.texels, drape.opacity)
                })
            });
        }
        if prim {
            entity.insert_if_new(crate::imagery_prim::ImageryPrim::default());
        }
        entity.insert(imagery);
    }
}

/// In-flight preparation for one generation.
#[derive(Component)]
struct ImageryTask {
    generation: u64,
    task: Task<Result<PreparedImagery, String>>,
}

struct PreparedImagery {
    grid: ImageryGrid,
    rgba: Vec<u8>,
    resolution: u32,
    opacity: f32,
    stats: ImageryStats,
}

#[on_command(SetTerrainImagery)]
fn on_set_terrain_imagery(
    trigger: On<SetTerrainImagery>,
    mut commands: Commands,
    terrains: Query<(
        Entity,
        Option<&TerrainCropGeoreference>,
        &DemBaseGrid,
        Option<&TerrainImagery>,
    )>,
    prims: crate::imagery_prim::PrimTargets,
    current_imagery: Query<&TerrainImagery>,
    asset_server: Option<Res<AssetServer>>,
    twin_roots: Option<Res<lunco_assets_core::TwinRoots>>,
) {
    let request = match ImageryRequest::from_command(trigger.event()) {
        Ok(request) => request,
        Err(error) => {
            warn!("[terrain-imagery] request rejected: {error}");
            return;
        }
    };
    let Some(asset_server) = asset_server else {
        warn!("[terrain-imagery] request rejected: the asset server is unavailable");
        return;
    };
    let sources = ImagerySources::admit(&request, twin_roots.as_deref());
    if let Some(target) = trigger.event().target {
        let placed = prims.resolve(target);
        let entity = placed.as_ref().map_or(target, |(entity, _)| *entity);
        let generation = current_imagery
            .get(entity)
            .map_or(1, |imagery| imagery.generation + 1);
        let mut imagery = TerrainImagery {
            generation,
            label: request.label.clone(),
            product: request.product.as_str(),
            state: ImageryState::Loading,
            stats: None,
            drape: None,
            grid: None,
        };
        let admitted = placed.and_then(|(entity, placement)| {
            sources.clone().map(|paths| (entity, placement, paths))
        });
        let (entity, placement, paths) = match admitted {
            Ok(admitted) => admitted,
            Err(error) => {
                warn!("[terrain-imagery] target {target}: {error}");
                imagery.state = ImageryState::Failed(error);
                // A target that is not a drapeable prim records the failure on
                // the target itself, so `TerrainImagery` reports it.
                commands
                    .entity(entity)
                    .try_remove::<ImageryTask>()
                    .try_insert(imagery)
                    .try_insert_if_new(crate::imagery_prim::ImageryPrim::default());
                return;
            }
        };
        let server = asset_server.clone();
        let job = request.clone();
        let task = AsyncComputeTaskPool::get().spawn(async move {
            let bands = read_bands(&server, &paths).await?;
            let n = job.resolution as usize;
            let band = |bytes: &[u8], filter| {
                crate::imagery_prim::sample_band(bytes, &placement, n, filter)
            };
            let red = band(&bands.0, SampleFilter::Bilinear)?;
            let nir = bands
                .1
                .as_deref()
                .map(|b| band(b, SampleFilter::Bilinear))
                .transpose()?;
            let classes = bands
                .2
                .as_deref()
                .map(|b| band(b, SampleFilter::Nearest))
                .transpose()?;
            let values = product_values(&job, &red, nir.as_deref(), classes.as_deref());
            publishable(&job, values, placement.site_to_texel(n)?)
        });
        // The marker keeps the overlay saved by an earlier drape.
        commands
            .entity(entity)
            .try_insert((imagery, ImageryTask { generation, task }))
            .try_insert_if_new(crate::imagery_prim::ImageryPrim::default());
        return;
    }
    let mut admitted = false;
    for (terrain, crop, base, current) in &terrains {
        admitted = true;
        let generation = current.map_or(1, |imagery| imagery.generation + 1);
        let mut imagery = TerrainImagery {
            generation,
            label: request.label.clone(),
            product: request.product.as_str(),
            state: ImageryState::Loading,
            stats: None,
            drape: None,
            grid: None,
        };
        let Some(crop) = crop else {
            imagery.state = ImageryState::Failed(
                "the terrain's DEM declares no georeferencing to drape imagery on".into(),
            );
            warn!("[terrain-imagery] {terrain}: DEM crop is not georeferenced");
            commands
                .entity(terrain)
                .try_remove::<ImageryTask>()
                .try_insert(imagery);
            continue;
        };
        let paths = match &sources {
            Ok(paths) => paths.clone(),
            Err(error) => {
                warn!("[terrain-imagery] {terrain}: {error}");
                imagery.state = ImageryState::Failed(error.clone());
                commands
                    .entity(terrain)
                    .try_remove::<ImageryTask>()
                    .try_insert(imagery);
                continue;
            }
        };
        let crop = crop.0;
        let nodes = base.0.res;
        let server = asset_server.clone();
        let job = request.clone();
        let task = AsyncComputeTaskPool::get().spawn(async move {
            let (red, nir, classes) = read_bands(&server, &paths).await?;
            prepare(&job, &crop, nodes, &red, nir.as_deref(), classes.as_deref())
        });
        commands
            .entity(terrain)
            .try_insert((imagery, ImageryTask { generation, task }));
    }
    if !admitted {
        warn!("[terrain-imagery] request rejected: no DEM terrain is loaded");
    }
}

#[on_command(ClearTerrainImagery)]
fn on_clear_terrain_imagery(
    _trigger: On<ClearTerrainImagery>,
    mut commands: Commands,
    terrains: Query<(Entity, &TerrainImagery)>,
) {
    for (terrain, current) in &terrains {
        commands
            .entity(terrain)
            .try_remove::<ImageryTask>()
            .try_insert(TerrainImagery {
                generation: current.generation + 1,
                label: String::new(),
                product: current.product,
                state: ImageryState::Ready,
                stats: None,
                drape: None,
                grid: None,
            });
    }
}

register_commands!(on_set_terrain_imagery, on_clear_terrain_imagery);

/// Load addresses of one request's bands, admitted by the asset owner.
#[derive(Clone)]
struct ImagerySources {
    red: AssetPath<'static>,
    nir: Option<AssetPath<'static>>,
    classes: Option<AssetPath<'static>>,
}

impl ImagerySources {
    /// Resolve each source URI into the current asset lease. A Twin's stable
    /// logical address (`twin_address(...)` in Rhai) maps to its mount here;
    /// an address whose Twin is not open is refused.
    fn admit(
        request: &ImageryRequest,
        roots: Option<&lunco_assets_core::TwinRoots>,
    ) -> Result<Self, String> {
        let admit = |uri: &str| {
            lunco_assets_core::asset_path::load_source_uri(uri, roots)
                .map_err(|error| format!("imagery source `{uri}` is not readable: {error}"))
        };
        Ok(Self {
            red: admit(&request.red)?,
            nir: request.nir.as_deref().map(admit).transpose()?,
            classes: request.classes.as_deref().map(admit).transpose()?,
        })
    }
}

/// The red, near-infrared and class band bytes of one request.
async fn read_bands(
    server: &AssetServer,
    paths: &ImagerySources,
) -> Result<(Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>), String> {
    let red = read_source(server, &paths.red).await?;
    let nir = match &paths.nir {
        Some(path) => Some(read_source(server, path).await?),
        None => None,
    };
    let classes = match &paths.classes {
        Some(path) => Some(read_source(server, path).await?),
        None => None,
    };
    Ok((red, nir, classes))
}

async fn read_source(server: &AssetServer, path: &AssetPath<'static>) -> Result<Vec<u8>, String> {
    lunco_assets_core::registered_read::read_registered_asset_bytes(server, path, MAX_SOURCE_BYTES)
        .await
        .map_err(|error| format!("reading imagery source `{path}`: {error}"))
}

/// Publish completed preparations whose generation is still current.
fn finish_terrain_imagery(
    mut commands: Commands,
    mut tasks: Query<(Entity, &mut ImageryTask, &TerrainImagery)>,
    images: Option<ResMut<Assets<Image>>>,
) {
    let mut images = images;
    for (terrain, mut task, imagery) in &mut tasks {
        let Some(result) = future::block_on(future::poll_once(&mut task.task)) else {
            continue;
        };
        commands.entity(terrain).try_remove::<ImageryTask>();
        if task.generation != imagery.generation {
            continue;
        }
        let mut published = imagery.clone();
        match result {
            Ok(prepared) => {
                published.state = ImageryState::Ready;
                published.stats = Some(prepared.stats);
                published.grid = Some(std::sync::Arc::new(prepared.grid));
                let texels = std::sync::Arc::new(DrapeTexels {
                    rgba: prepared.rgba,
                    resolution: prepared.resolution,
                });
                published.drape = images
                    .as_deref_mut()
                    .map(|images| ImageryDrape::publish(images, texels, prepared.opacity));
                info!(
                    "[terrain-imagery] {} {} ready: valid {:.1}% mean {:.3}",
                    published.label,
                    published.product,
                    prepared.stats.valid_fraction * 100.0,
                    prepared.stats.mean,
                );
            }
            Err(error) => {
                warn!("[terrain-imagery] {} failed: {error}", published.label);
                published.state = ImageryState::Failed(error);
            }
        }
        commands.entity(terrain).try_insert(published);
    }
}

impl DrapeTexels {
    fn image(&self) -> Image {
        Image::new(
            Extent3d {
                width: self.resolution,
                height: self.resolution,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            self.rgba.clone(),
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD | RenderAssetUsages::MAIN_WORLD,
        )
    }
}

/// One decoded band sampled onto the drape lattice.
fn sample_band(
    bytes: &[u8],
    crop: &GeoTransform,
    lattice: &CropLattice,
    filter: SampleFilter,
) -> Result<Vec<f64>, String> {
    let mut decoder = tiff::decoder::Decoder::new(std::io::Cursor::new(bytes))
        .map_err(|error| format!("decoding imagery TIFF: {error}"))?;
    let mut source = lunco_geotiff::read_source_raster(&mut decoder)
        .map_err(|error| error.to_string())?
        .ok_or("imagery source is not georeferenced")?;
    check_source_body(&source, crop)?;
    let (width, height) = decoder
        .dimensions()
        .map_err(|error| format!("reading imagery dimensions: {error}"))?;
    let (x, y, w, h) = lattice
        .source_window(&source, width, height, || {
            Ok::<(), lunco_geotiff::CropError>(())
        })
        .map_err(|error| error.to_string())?;
    let samples = lunco_geotiff::decode_gray_window_f64(std::io::Cursor::new(bytes), x, y, w, h)
        .map_err(|error| format!("decoding imagery window: {error}"))?;
    source.origin[0] += f64::from(x) * source.pixel_size[0];
    source.origin[1] -= f64::from(y) * source.pixel_size[1];
    lattice
        .sample(&source, &samples, w as usize, h as usize, filter, || {
            Ok::<(), lunco_geotiff::CropError>(())
        })
        .map_err(|error| error.to_string())
}

/// A source must lie on the terrain's body: WGS84 sources need a WGS84 DEM,
/// and a spherical source must share the DEM's sphere.
fn check_source_body(source: &SourceRaster, crop: &GeoTransform) -> Result<(), String> {
    if source.datum.is_sphere() {
        let radius = source.datum.semi_major_m;
        if (radius - crop.body_radius_m).abs() > crop.body_radius_m * 1e-6 {
            return Err(format!(
                "imagery sphere radius {radius} m differs from the terrain's {} m",
                crop.body_radius_m
            ));
        }
        return Ok(());
    }
    if crop.frame != Some(GeoFrame::Wgs84) {
        return Err(
            "an ellipsoidal (WGS84) source needs a terrain whose DEM declares WGS84".into(),
        );
    }
    Ok(())
}

/// Compute the product on the drape lattice and colour it.
fn prepare(
    request: &ImageryRequest,
    crop: &GeoTransform,
    nodes: usize,
    red: &[u8],
    nir: Option<&[u8]>,
    classes: Option<&[u8]>,
) -> Result<PreparedImagery, String> {
    let n = request.resolution as usize;
    let lattice = CropLattice::cells_over(crop, nodes, n, n).map_err(|error| error.to_string())?;
    let red = sample_band(red, crop, &lattice, SampleFilter::Bilinear)?;
    let nir = nir
        .map(|bytes| sample_band(bytes, crop, &lattice, SampleFilter::Bilinear))
        .transpose()?;
    let classes = classes
        .map(|bytes| sample_band(bytes, crop, &lattice, SampleFilter::Nearest))
        .transpose()?;
    let values = product_values(request, &red, nir.as_deref(), classes.as_deref());
    let spacing = lattice.spacing_m;
    let to_texel = [
        [1.0 / spacing, 0.0, 0.5 - lattice.origin_m[0] / spacing],
        [0.0, 1.0 / spacing, 0.5 + lattice.origin_m[1] / spacing],
    ];
    publishable(request, values, to_texel)
}

/// The product value of each texel from its sampled bands; masked texels and
/// texels without data are NaN.
fn product_values(
    request: &ImageryRequest,
    red: &[f64],
    nir: Option<&[f64]>,
    classes: Option<&[f64]>,
) -> Vec<f64> {
    let reflectance = |dn: f64| dn * request.reflectance_scale + request.reflectance_offset;
    (0..red.len())
        .map(|index| {
            let masked = classes.is_some_and(|classes| {
                let class = classes[index];
                !class.is_finite()
                    || request
                        .mask_classes
                        .iter()
                        .any(|masked| f64::from(*masked) == class)
            });
            if masked {
                return f64::NAN;
            }
            let r = reflectance(red[index]);
            match request.product {
                ImageryProduct::Reflectance => r,
                ImageryProduct::Ndvi => {
                    let n = nir.map_or(f64::NAN, |nir| reflectance(nir[index]));
                    let sum = n + r;
                    if sum.abs() > 1e-9 {
                        (n - r) / sum
                    } else {
                        f64::NAN
                    }
                }
            }
        })
        .collect()
}

/// Colour a square drape's product values, with statistics and the readback
/// grid placed by `to_texel`.
fn publishable(
    request: &ImageryRequest,
    values: Vec<f64>,
    to_texel: [[f64; 3]; 2],
) -> Result<PreparedImagery, String> {
    let n = request.resolution as usize;
    let stats = statistics(&values)
        .ok_or("no imagery texel is valid over the drape (outside coverage or fully masked)")?;
    let mut rgba = Vec::with_capacity(n * n * 4);
    for value in &values {
        rgba.extend_from_slice(&colour(request.product, *value, request.range));
    }
    Ok(PreparedImagery {
        grid: ImageryGrid {
            values,
            columns: n,
            rows: n,
            to_texel,
        },
        rgba,
        resolution: request.resolution,
        opacity: request.opacity,
        stats,
    })
}

fn statistics(values: &[f64]) -> Option<ImageryStats> {
    let valid: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if valid.is_empty() {
        return None;
    }
    Some(ImageryStats {
        valid_fraction: valid.len() as f64 / values.len() as f64,
        mean: valid.iter().sum::<f64>() / valid.len() as f64,
        min: valid.iter().copied().fold(f64::INFINITY, f64::min),
        max: valid.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    })
}

/// sRGB colour of one product value; masked or missing values are transparent.
fn colour(product: ImageryProduct, value: f64, range: [f64; 2]) -> [u8; 4] {
    if !value.is_finite() {
        return [0, 0, 0, 0];
    }
    let t = ((value - range[0]) / (range[1] - range[0])).clamp(0.0, 1.0);
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    match product {
        ImageryProduct::Reflectance => {
            let v = byte(t);
            [v, v, v, 255]
        }
        ImageryProduct::Ndvi => {
            // Bare soil (brown) through sparse (yellow) to dense vegetation
            // (green), in sRGB.
            const STOPS: [[f64; 3]; 3] =
                [[0.55, 0.40, 0.25], [0.93, 0.85, 0.35], [0.10, 0.55, 0.15]];
            let (a, b, f) = if t < 0.5 {
                (STOPS[0], STOPS[1], t * 2.0)
            } else {
                (STOPS[1], STOPS[2], t * 2.0 - 1.0)
            };
            [
                byte(a[0] + (b[0] - a[0]) * f),
                byte(a[1] + (b[1] - a[1]) * f),
                byte(a[2] + (b[2] - a[2]) * f),
                255,
            ]
        }
    }
}

/// `TerrainImagery` — the runtime imagery state of each DEM terrain and prim
/// target.
///
/// params: `{ points?: [[x, z], ...] }` (at most 4096; terrain-local metres on
/// a terrain, site-frame metres on a prim) · returns `{ terrains: [{ entity,
/// prim, overlay, generation, label, product, state, error, draped,
/// valid_fraction, mean, min, max, samples }] }`, where `prim` marks a prim
/// target, `overlay` says whether that prim's look shows the drape, and
/// `samples` holds the product value under each point (`()` where masked or
/// outside the drape). `state` is `loading`,
/// `ready` or `failed`; statistics are over unmasked texels of the published
/// product and are absent until it is ready.
pub struct TerrainImageryProvider;

impl ApiQueryProvider for TerrainImageryProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "TerrainImagery"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let mut points = Vec::new();
        if let Some(values) = api_param_array(params, "points") {
            if values.len() > 4096 {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "TerrainImagery: at most 4096 points",
                ));
            }
            for (index, point) in values.iter().enumerate() {
                let coordinates = match point {
                    ApiValue::Array(pair) if pair.len() == 2 => {
                        pair[0].as_f64().zip(pair[1].as_f64())
                    }
                    _ => None,
                };
                match coordinates {
                    Some((x, z)) if x.is_finite() && z.is_finite() => points.push((x, z)),
                    _ => {
                        return Err(ApiQueryError::new(
                            ApiErrorCode::DeserializationError,
                            format!("TerrainImagery: points[{index}] must be a finite [x, z]"),
                        ));
                    }
                }
            }
        }
        let Some(mut query) = QueryState::<(
            Entity,
            &TerrainImagery,
            Has<crate::imagery_prim::ImageryPrim>,
            Option<&lunco_materials::ShaderLook>,
        )>::try_new(world) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "TerrainImagery: terrain imagery is not registered",
            ));
        };
        let terrains: Vec<ApiValue> = query
            .iter(world)
            .map(|(entity, imagery, prim, look)| {
                // On a prim, whether its look shows the published drape.
                let overlay = prim.then(|| {
                    imagery.drape.as_ref().is_some_and(|drape| {
                        look.and_then(|look| {
                            look.textures.get(&lunco_materials::TextureLayer::Mineral)
                        }) == Some(&drape.texture)
                    })
                });
                let entity = world
                    .get_resource::<lunco_api::registry::ApiEntityRegistry>()
                    .and_then(|registry| registry.api_id_for(entity))
                    .map(|id| id.get());
                let (state, error) = match &imagery.state {
                    ImageryState::Loading => ("loading", None),
                    ImageryState::Ready => ("ready", None),
                    ImageryState::Failed(error) => ("failed", Some(error.clone())),
                };
                let stat = |pick: fn(&ImageryStats) -> f64| imagery.stats.as_ref().map(pick);
                let samples: Vec<Option<f64>> = points
                    .iter()
                    .map(|&(x, z)| imagery.grid.as_ref().and_then(|grid| grid.value_at(x, z)))
                    .collect();
                api_value!({
                    "entity": entity,
                    "prim": prim,
                    "overlay": overlay,
                    "generation": imagery.generation,
                    "label": imagery.label.clone(),
                    "product": imagery.product,
                    "state": state,
                    "error": error,
                    "draped": imagery.drape.is_some(),
                    "valid_fraction": stat(|s| s.valid_fraction),
                    "mean": stat(|s| s.mean),
                    "min": stat(|s| s.min),
                    "max": stat(|s| s.max),
                    "samples": samples,
                })
            })
            .collect();
        Ok(Some(api_value!({ "terrains": terrains })))
    }
}

/// Register the imagery commands, completion system and query.
pub fn register(app: &mut App) {
    app.world_mut().register_component::<TerrainImagery>();
    app.add_systems(
        Update,
        finish_terrain_imagery.before(crate::imagery_prim::bind_prim_imagery),
    );
    if !app.is_plugin_added::<crate::imagery_prim::PrimImageryPlugin>() {
        app.add_plugins(crate::imagery_prim::PrimImageryPlugin);
    }
    register_all_commands(app);
    app.init_resource::<ApiQueryRegistry>();
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(TerrainImageryProvider);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_validate_their_policy_inputs() {
        let base = SetTerrainImagery {
            product: "ndvi".into(),
            red: "twin://field/b04.tif".into(),
            nir: "twin://field/b08.tif".into(),
            reflectance_scale: 1e-4,
            reflectance_offset: -0.1,
            range_min: -0.2,
            range_max: 0.9,
            resolution: 256,
            opacity: 0.8,
            ..Default::default()
        };
        assert!(ImageryRequest::from_command(&base).is_ok());
        for broken in [
            SetTerrainImagery {
                nir: String::new(),
                ..base.clone()
            },
            SetTerrainImagery {
                product: "rgb".into(),
                ..base.clone()
            },
            SetTerrainImagery {
                reflectance_scale: 0.0,
                ..base.clone()
            },
            SetTerrainImagery {
                range_max: -1.0,
                ..base.clone()
            },
            SetTerrainImagery {
                resolution: 1,
                ..base.clone()
            },
            SetTerrainImagery {
                opacity: 1.5,
                ..base.clone()
            },
        ] {
            assert!(ImageryRequest::from_command(&broken).is_err());
        }
    }

    #[test]
    fn masked_and_missing_texels_are_transparent() {
        assert_eq!(colour(ImageryProduct::Ndvi, f64::NAN, [-0.2, 0.9])[3], 0);
        assert_eq!(colour(ImageryProduct::Ndvi, 0.9, [-0.2, 0.9])[1], 140);
        assert_eq!(
            colour(ImageryProduct::Reflectance, 0.3, [0.0, 0.3]),
            [255; 4]
        );
        let stats = statistics(&[f64::NAN, 0.2, 0.4, f64::NAN]).unwrap();
        assert_eq!(stats.valid_fraction, 0.5);
        assert!((stats.mean - 0.3).abs() < 1e-12);
        assert!(statistics(&[f64::NAN]).is_none());
    }
}
