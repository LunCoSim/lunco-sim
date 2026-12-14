//! Datasets a Twin script declares while it runs.
//!
//! `declare_dataset(key, entry)` takes a map with the fields of an
//! `Assets.toml` entry (`name`, `url`, `dest`, `sha256`, `version`, `extract`,
//! `process`, ...) and declares or replaces dataset `key` of the calling Twin.
//! It returns the dataset id that `RequestDataset`, `ProcessDataset`,
//! `CancelDataset` and `ListDatasets` use. The dataset writes only to the
//! Twin's cache and lasts until the Twin closes.

use lunco_scripting_bridge_core as bridge;
use lunco_workspace::TwinId;
use rhai::{Dynamic, Engine, EvalAltResult, ImmutableString};

fn declare(key: ImmutableString, entry: Dynamic) -> Result<ImmutableString, Box<EvalAltResult>> {
    bridge::ensure_script_effect_allowed()?;
    let ctx = bridge::execution_context();
    if ctx.clock == lunco_core::RuntimeClock::Simulation {
        return Err("declare_dataset requires a presentation or operator callback".into());
    }
    let twin = ctx
        .target_twin()
        .map_err(|error| error.to_string())?
        .ok_or("declare_dataset requires a Twin-scoped invocation")?;
    if key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(format!(
            "`{key}` is not a dataset key (use letters, digits, `_`, `-` and `.`)"
        )
        .into());
    }
    let spec: lunco_assets_datasets::AssetEntry = rhai::serde::from_dynamic(&entry)
        .map_err(|error| format!("dataset '{key}' is not an Assets.toml entry: {error}"))?;
    bridge::with_world(|w| {
        lunco_assets_datasets::declare_twin_dataset(w, TwinId::new(twin), &key, spec)
    })
    .ok_or("No active scripting world")?
    .map(Into::into)
    .map_err(Into::into)
}

pub(super) fn register(engine: &mut Engine) {
    engine.register_fn("declare_dataset", declare);
}
