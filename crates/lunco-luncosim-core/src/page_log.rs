//! The log of a browser page: its events on the browser console.
//!
//! Bevy's `LogPlugin` also writes every tracing span of a page to the
//! browser's performance timeline. The timeline keeps its entries until the
//! page closes, and the systems of a fixed step enter thousands of spans per
//! second. This log takes events only.

use bevy::log::tracing::{self, level_filters::LevelFilter};
use bevy::log::tracing_subscriber::{EnvFilter, Registry, filter::filter_fn, layer::SubscriberExt};
use tracing_wasm::{WASMLayer, WASMLayerConfigBuilder};

/// Install the log of this page. Call it once, before the `App` is built, in
/// place of Bevy's `LogPlugin`.
pub fn install() {
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .parse_lossy(crate::default_log_filter());
    let console = WASMLayer::new(
        WASMLayerConfigBuilder::new()
            .set_report_logs_in_timings(false)
            .build(),
    );
    let subscriber = Registry::default()
        .with(crate::log_record::RecordLayer)
        .with(filter)
        .with(filter_fn(|metadata| metadata.is_event()))
        .with(console);
    let taken = tracing_log::LogTracer::init().is_err()
        || tracing::subscriber::set_global_default(subscriber).is_err();
    if taken {
        tracing::error!("another log was installed before the page's own");
    }
}
