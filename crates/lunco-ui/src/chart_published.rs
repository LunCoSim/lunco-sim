//! Charts that the application defines while it runs, next to the ones a
//! manifest declares.
//!
//! A plot the user makes is not known to any manifest. Its owner publishes it
//! with [`RuntimeUiCharts::publish`] for a surface, whose template draws it with
//! `<chart tag:ui_chart="id">` like an authored one. The owner also reads the
//! data: the spans the charts show are requested in [`RuntimeUiChartFeeds`],
//! and the owner answers with [`ChartFeeds::publish`]. A request's `prim` is
//! whatever source name the owner gave the series.
//!
//! The user's edits come back as [`RuntimeUiChartSignalEdit`] and
//! [`RuntimeUiChartPicked`]; the owner changes its plot and publishes again.

use super::*;
use bevy::ecs::system::SystemParam;
use lunco_exposure_core::ChartFeeds;

/// The charts that were published, by surface and chart id.
#[derive(Resource, Default)]
pub struct RuntimeUiCharts(BTreeMap<String, Vec<RuntimeUiChartDefinition>>);

impl RuntimeUiCharts {
    /// Replace the charts of `surface`; none retires them.
    pub fn publish(mut charts: Mut<Self>, surface: &str, next: Vec<RuntimeUiChartDefinition>) {
        let known = charts.0.get(surface).map_or(&[][..], Vec::as_slice);
        if known == next {
            return;
        }
        if next.is_empty() {
            charts.0.remove(surface);
        } else {
            charts.0.insert(surface.to_owned(), next);
        }
    }

    /// The charts of `surface`.
    pub fn of(&self, surface: &str) -> &[RuntimeUiChartDefinition] {
        self.0.get(surface).map_or(&[], Vec::as_slice)
    }
}

/// The signal of a drag that began on something other than an element with
/// `tag:ui_signal`, such as a row of a tree. The owner of the drag names the
/// signal when the drag begins. It is forgotten when the pointer's button is
/// released, after a chart under the pointer took it.
#[derive(Resource, Default)]
pub struct RuntimeUiHeldSignal(pub Option<RuntimeUiChartSeriesDefinition>);

/// The data of the published charts. Their owners answer its requests.
#[derive(Resource, Default)]
pub struct RuntimeUiChartFeeds(pub ChartFeeds);

/// The user added a signal to a published chart that accepts signals, or
/// removed one of its series.
#[derive(Event, Clone, Debug)]
pub struct RuntimeUiChartSignalEdit {
    pub surface: String,
    pub chart: String,
    pub signal: RuntimeUiChartSeriesDefinition,
    pub add: bool,
}

/// The user pressed a published chart at `time`, in seconds.
#[derive(Event, Clone, Debug)]
pub struct RuntimeUiChartPicked {
    pub surface: String,
    pub chart: String,
    pub time: f64,
}

/// A chart, the surface that shows it and who declared it.
#[derive(Clone, Copy)]
pub(super) struct ChartOf<'a> {
    pub(super) surface: &'a str,
    /// The surface that declares it; `None` for a published chart.
    pub(super) declared: Option<&'a RuntimeUiSurfaceDefinition>,
    pub(super) chart: &'a RuntimeUiChartDefinition,
}

/// Every chart there is.
#[derive(SystemParam)]
pub(super) struct AllCharts<'w> {
    manifest: Res<'w, RuntimeUiManifestState>,
    published: Res<'w, RuntimeUiCharts>,
}

impl AllCharts<'_> {
    pub(super) fn is_changed(&self) -> bool {
        self.manifest.is_changed() || self.published.is_changed()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = ChartOf<'_>> {
        let declared = self
            .manifest
            .manifest()
            .into_iter()
            .flat_map(|manifest| &manifest.surfaces)
            .flat_map(|surface| {
                surface.charts.iter().map(move |chart| ChartOf {
                    surface: &surface.id,
                    declared: Some(surface),
                    chart,
                })
            });
        let published = self.published.0.iter().flat_map(|(surface, charts)| {
            charts.iter().map(move |chart| ChartOf {
                surface,
                declared: None,
                chart,
            })
        });
        declared.chain(published)
    }

    pub(super) fn find(&self, surface: &str, chart: &str) -> Option<ChartOf<'_>> {
        self.iter()
            .find(|found| found.surface == surface && found.chart.id == chart)
    }
}
