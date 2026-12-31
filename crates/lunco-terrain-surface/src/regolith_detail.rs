//! Synthesized regolith detail for regolith surface materials.
//!
//! The pure synthesis is [`lunco_terrain_core::regolith_detail`]; this is its
//! Bevy half. One bake serves every surface: its rasters depend only on the
//! regolith statistics and the Graphics quality resolution, never on a scene.
//! The bake runs on a worker during loading and is persisted in the shared
//! content-addressed cache (`terrain/regolith`), so later launches only read it.
//! A browser has no pool threads, so there a web worker bakes and stores it.
//!
//! The uploaded result is published as [`lunco_materials::RegolithDetail`]. The
//! render binder fills the repeatable detail roles of every shader that
//! declares `regolith_detail_on` and binds no authored detail scan. Until the
//! bake lands those surfaces render without detail; nothing waits for it.

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task};
use lunco_core_runtime::async_work::ExternalWorkPermit;
use lunco_core_runtime::{AsyncWorkAdmission, AsyncWorkKey, AsyncWorkKind, AsyncWorkPriority};
use lunco_materials::RegolithDetail;
use lunco_terrain_core::{
    REGOLITH_DETAIL_REVISION, RegolithDetailMaps, RegolithDetailSpec, bake_regolith_detail,
};
use lunco_texture::{Rgba8MipMode, rgba8_mip_chain};
use wgpu_types::{Extent3d, TextureDimension, TextureFormat};

/// The published bake identity and its in-flight replacement.
/// Application-lifetime: the rasters are a pure function of the spec, not of
/// any scene.
#[derive(Resource, Default)]
struct RegolithDetailLibrary {
    current_key: Option<u64>,
    pending: Option<PendingRegolithBake>,
    /// Work admission refused the bake; ask again on the next update.
    awaiting_admission: bool,
}

struct PendingRegolithBake {
    key: u64,
    tile_size_m: f32,
    task: Task<(Result<MippedRegolith, String>, ExternalWorkPermit)>,
}

struct MippedRegolith {
    res: usize,
    normal: (Vec<u8>, u32),
    surface: (Vec<u8>, u32),
    albedo_mean_linear: f32,
}

/// The persisted bake: the three base rasters plus their measured mean.
struct RegolithBake {
    spec: RegolithDetailSpec,
}

impl RegolithBake {
    fn spec_key(spec: &RegolithDetailSpec) -> u64 {
        let mut h = lunco_precompute::Fnv1a::new();
        h.write_u64(u64::from(REGOLITH_DETAIL_REVISION));
        h.write_u64(spec.res as u64);
        h.write_u64(spec.seed);
        for value in [
            spec.tile_size_m,
            spec.hurst,
            spec.roughness_rms_slope,
            spec.roughness_max_wavelength_m,
            spec.crater_density,
            spec.crater_min_texels,
            spec.crater_max_fraction,
            spec.clod_density,
            spec.clod_min_diameter_m,
            spec.clod_max_diameter_m,
            spec.clod_size_exponent,
            spec.mature_albedo,
            spec.powder_roughness,
            spec.clod_roughness,
        ] {
            h.write_u64(value.to_bits());
        }
        h.finish()
    }
}

impl lunco_precompute::Bake for RegolithBake {
    type Output = RegolithDetailMaps;
    const NAMESPACE: &'static str = lunco_terrain_bake::REGOLITH_CACHE_NAMESPACE;

    fn key(&self) -> u64 {
        Self::spec_key(&self.spec)
    }

    fn bake(&self) -> RegolithDetailMaps {
        bake_regolith_detail(&self.spec)
    }

    fn store(
        dir: &std::path::Path,
        maps: &RegolithDetailMaps,
    ) -> lunco_precompute::StorageResult<()> {
        lunco_precompute::store_blob(dir, "albedo.bin", &maps.albedo_srgb)?;
        lunco_precompute::store_blob(dir, "normal.bin", &maps.normal)?;
        lunco_precompute::store_blob(dir, "surface.bin", &maps.surface)?;
        lunco_precompute::store_blob(dir, "mean.bin", &maps.albedo_mean_linear.to_le_bytes())
    }

    fn load(&self, dir: &std::path::Path) -> Option<RegolithDetailMaps> {
        let len = self.spec.res * self.spec.res * 4;
        let albedo_srgb = lunco_precompute::load_blob(dir, "albedo.bin")?;
        let normal = lunco_precompute::load_blob(dir, "normal.bin")?;
        let surface = lunco_precompute::load_blob(dir, "surface.bin")?;
        let mean = lunco_precompute::load_blob(dir, "mean.bin")?;
        if albedo_srgb.len() != len || normal.len() != len || surface.len() != len {
            return None;
        }
        let albedo_mean_linear = f32::from_le_bytes(mean.try_into().ok()?);
        (albedo_mean_linear.is_finite() && albedo_mean_linear > 0.0).then_some(RegolithDetailMaps {
            res: self.spec.res,
            albedo_srgb,
            normal,
            surface,
            albedo_mean_linear,
        })
    }
}

fn mip(maps: RegolithDetailMaps) -> MippedRegolith {
    let res = maps.res;
    let chain = |data: Vec<u8>, mode| {
        rgba8_mip_chain(data, res, res, mode)
            .expect("regolith detail rasters are square and complete")
    };
    // The grey tone travels in the alpha of the normal raster, so a shader reads
    // both with one sample.
    let (tone, _) = chain(maps.albedo_srgb, Rgba8MipMode::SrgbColor);
    let mut normal = chain(maps.normal, Rgba8MipMode::Normal);
    for (normal, tone) in normal.0.chunks_exact_mut(4).zip(tone.chunks_exact(4)) {
        normal[3] = tone[0];
    }
    MippedRegolith {
        res,
        normal,
        surface: chain(maps.surface, Rgba8MipMode::Linear),
        albedo_mean_linear: maps.albedo_mean_linear,
    }
}

/// Start the bake for the current Graphics resolution when it differs from
/// the published one. A superseded in-flight bake is dropped.
fn start_regolith_bake(
    images: Option<Res<Assets<Image>>>,
    quality: Res<lunco_render::RenderingQualitySettings>,
    admission: Res<AsyncWorkAdmission>,
    mut library: ResMut<RegolithDetailLibrary>,
) {
    if images.is_none() {
        return; // headless: no render assets, nothing to shade.
    }
    if !quality.is_changed() && !library.awaiting_admission {
        return;
    }
    library.awaiting_admission = false;
    let profile = match quality.validated_profile() {
        Ok(profile) => profile,
        Err(reason) => {
            warn!(
                "[terrain] invalid Graphics quality; retaining current regolith detail: {reason}"
            );
            return;
        }
    };
    let spec = RegolithDetailSpec::lunar(profile.terrain_regolith_detail_resolution);
    let key = RegolithBake::spec_key(&spec);
    if library.current_key == Some(key) {
        // The choice returned to the published bake: drop any other one.
        library.pending = None;
        return;
    }
    if library
        .pending
        .as_ref()
        .is_some_and(|pending| pending.key == key)
    {
        return;
    }
    let work_key = AsyncWorkKey::new(AsyncWorkKind::VisualizationPreparation, 0, 0, key, 0);
    let Ok(permit) = admission.admit_external(AsyncWorkPriority::Interactive, work_key) else {
        library.awaiting_admission = true;
        return;
    };
    let tile_size_m = spec.tile_size_m as f32;
    #[cfg(not(target_arch = "wasm32"))]
    let root = lunco_assets_core::cache_dir();
    let task = AsyncComputeTaskPool::get().spawn(async move {
        let bake = RegolithBake { spec };
        #[cfg(not(target_arch = "wasm32"))]
        let maps: Result<_, String> = Ok(lunco_precompute::bake_or_load(&bake, &root));
        #[cfg(target_arch = "wasm32")]
        let maps = lunco_terrain_bake::worker_client::bake_regolith_detail(
            &bake.spec,
            &lunco_precompute::key_hex(key),
        )
        .await;
        (maps.map(mip), permit)
    });
    library.pending = Some(PendingRegolithBake {
        key,
        tile_size_m,
        task,
    });
}

/// Upload a finished bake and publish it as the current [`RegolithDetail`].
fn finish_regolith_bake(
    mut commands: Commands,
    mut images: Option<ResMut<Assets<Image>>>,
    mut library: ResMut<RegolithDetailLibrary>,
) {
    let Some(images) = images.as_mut() else {
        return;
    };
    let Some(pending) = library.pending.as_mut() else {
        return;
    };
    let Some((maps, _permit)) = lunco_core_runtime::poll_work(&mut pending.task) else {
        return;
    };
    let pending = library.pending.take().expect("polled bake is pending");
    let maps = match maps {
        Ok(maps) => maps,
        Err(reason) => {
            warn!("[terrain] surfaces stay without regolith detail: {reason}");
            return;
        }
    };
    let res = maps.res;
    library.current_key = Some(pending.key);
    commands.insert_resource(RegolithDetail {
        normal: images.add(detail_image(res, maps.normal)),
        surface: images.add(detail_image(res, maps.surface)),
        albedo_mean_linear: maps.albedo_mean_linear,
        tile_size_m: pending.tile_size_m,
    });
}

/// A mipped detail raster. The material binder owns the repeating detail
/// sampler, so the image carries no sampler of its own.
fn detail_image(res: usize, (data, mip_levels): (Vec<u8>, u32)) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: res as u32,
            height: res as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        // Only the GPU reads the texels, so no copy stays in main memory.
        RenderAssetUsages::RENDER_WORLD,
    );
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = mip_levels;
    image
}

pub(crate) fn register(app: &mut App) {
    app.init_resource::<RegolithDetailLibrary>()
        .add_systems(Update, (start_regolith_bake, finish_regolith_bake).chain());
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_precompute::Bake;

    #[test]
    fn mipped_bake_carries_full_chains() {
        let maps = RegolithBake {
            spec: RegolithDetailSpec::lunar(64),
        }
        .bake();
        let tone: Vec<u8> = maps.albedo_srgb.iter().step_by(4).copied().collect();
        let mipped = mip(maps);
        for (data, levels) in [&mipped.normal, &mipped.surface] {
            assert_eq!(*levels, 7);
            assert!(data.len() > 64 * 64 * 4);
        }
        // The alpha of the normal raster is the grey tone, down to its mean.
        let alpha: Vec<u8> = mipped.normal.0.iter().skip(3).step_by(4).copied().collect();
        assert_eq!(alpha[..tone.len()], tone);
        let mean = tone.iter().map(|t| f64::from(*t)).sum::<f64>() / tone.len() as f64;
        assert!((f64::from(*alpha.last().unwrap()) - mean).abs() < 4.0);
    }

    #[test]
    fn key_tracks_resolution_and_statistics() {
        let base = RegolithDetailSpec::lunar(1024);
        let mut denser = base.clone();
        denser.crater_density *= 2.0;
        assert_ne!(
            RegolithBake::spec_key(&base),
            RegolithBake::spec_key(&RegolithDetailSpec::lunar(2048))
        );
        assert_ne!(
            RegolithBake::spec_key(&base),
            RegolithBake::spec_key(&denser)
        );
        assert_eq!(
            RegolithBake::spec_key(&base),
            RegolithBake::spec_key(&RegolithDetailSpec::lunar(1024))
        );
    }
}
