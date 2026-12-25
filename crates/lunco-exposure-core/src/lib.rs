//! Renderer-independent typed runtime exposure registry.

pub mod exposure;

pub use exposure::{
    EXPOSURE_UPDATE_HZ, EngineExposures, ExposureRefresh, ExposureState, ExposureSurface,
    ExposureValue, ExposureWriter,
};

/// The `RuntimeDiagnostics` producer of the runtime UI, which finds its faults
/// in the World that draws it.
pub const RUNTIME_UI_DIAGNOSTIC_PRODUCER: &str = "runtime-ui";
/// The `RuntimeDiagnostics` producer of the guided HUD, which also runs only in
/// the World that draws it.
pub const GUIDED_HUD_DIAGNOSTIC_PRODUCER: &str = "guided-hud";

pub mod publish;
pub use publish::{publication_due, unpublished};
pub mod port_readout;
pub use port_readout::{PortReadoutRequest, PortReadouts};
pub mod held;
pub use held::{HeldProperties, HeldValues};
pub mod chart_feed;
pub use chart_feed::{
    CHART_MAX_MARKERS, CHART_MAX_POINTS, ChartFeeds, ChartSeries, ChartSeriesRequest, ChartSpan,
    decimate_chart_samples, pair_chart_samples,
};
