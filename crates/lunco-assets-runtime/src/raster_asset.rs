//! Georeferenced rasters as a Bevy asset, decoded and hashed off the main thread.

use bevy::asset::{AssetLoader, LoadContext, io::Reader};
use bevy::prelude::*;
use lunco_geotiff::{GeoRaster, MAX_HELD_SAMPLES};

/// One band of a GeoTIFF and the identity of the file it was read from.
#[derive(Asset, TypePath, Debug)]
pub struct RasterAsset {
    /// The band's samples and georeferencing.
    pub raster: GeoRaster,
    /// SHA-256 of the artifact's bytes, in lowercase hexadecimal.
    pub sha256: String,
}

/// Loader of GeoTIFF bands. It claims no extension: a `.tif` file is also a
/// height source or an image, and only a request for this type means samples.
#[derive(Default, TypePath)]
pub(crate) struct RasterLoader;

impl AssetLoader for RasterLoader {
    type Asset = RasterAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        _load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        Ok(RasterAsset {
            raster: GeoRaster::decode(&bytes, MAX_HELD_SAMPLES).map_err(std::io::Error::other)?,
            sha256: lunco_assets_datasets::timeseries::artifact_sha256(&bytes),
        })
    }
}

/// Registers the raster asset type.
pub struct RasterAssetPlugin;

impl Plugin for RasterAssetPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<RasterAsset>()
            .init_asset_loader::<RasterLoader>();
    }
}
