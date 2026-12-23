//! Prepared time series as a Bevy asset, checked and hashed off the main thread.

use bevy::asset::{AssetLoader, LoadContext, io::Reader};
use bevy::prelude::*;
use lunco_assets_datasets::timeseries::TimeSeries;

/// A prepared time series and the identity of the file it was read from.
#[derive(Asset, TypePath, Debug)]
pub struct TimeSeriesAsset {
    /// The validated samples.
    pub series: TimeSeries,
    /// SHA-256 of the artifact's bytes, in lowercase hexadecimal.
    pub sha256: String,
}

/// Loader of `timeseries` artifacts. It claims no extension: the artifact is a
/// `.json` file, and only a request for this type means a time series.
#[derive(Default, TypePath)]
pub struct TimeSeriesLoader;

impl AssetLoader for TimeSeriesLoader {
    type Asset = TimeSeriesAsset;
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
        Ok(TimeSeriesAsset {
            series: TimeSeries::from_json(&bytes)?,
            sha256: lunco_assets_datasets::timeseries::artifact_sha256(&bytes),
        })
    }
}

/// Registers the time-series asset type.
pub struct TimeSeriesAssetPlugin;

impl Plugin for TimeSeriesAssetPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<TimeSeriesAsset>()
            .init_asset_loader::<TimeSeriesLoader>();
    }
}
