//! `line_plot`: what a line plot shows.
//!
//! Role `"y"` accepts any number of `SignalType::Scalar` bindings; each is one
//! line. The horizontal axis is time, or one signal for a phase-space
//! trajectory. [`LinePlotStyle`] is the plot's appearance, kept as JSON in
//! `VisualizationConfig.style` so that it is saved with the plot.
//! `crate::plot_charts` turns the plot into the chart that is drawn.

use bevy::prelude::*;
use egui;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::registry::VisualizationRegistry;
use crate::signal::{PersistedSignalRef, SignalRef, SignalType};
use crate::view::ViewKind;
use crate::viz::{RoleSpec, Visualization, VisualizationConfig, VizKindId};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, GlobalEntityId, on_command, register_commands};

/// One unit a plot can present its values in. A stored value `v` is drawn as
/// `v * scale + offset`, so `symbol` names the unit of the drawn axis. The
/// plot's configurer resolves these from the shared unit vocabulary; the plot
/// only applies the linear transform.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Reflect)]
pub struct PlotUnit {
    pub symbol: String,
    pub scale: f64,
    pub offset: f64,
}

/// Reject an offered unit list the plot could not apply exactly.
pub(crate) fn validate_plot_units(units: &[PlotUnit]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for unit in units {
        if unit.symbol.trim().is_empty() {
            return Err("plot unit symbol must not be empty".into());
        }
        if !seen.insert(unit.symbol.as_str()) {
            return Err(format!("plot unit `{}` is offered twice", unit.symbol));
        }
        if !unit.scale.is_finite() || unit.scale == 0.0 || !unit.offset.is_finite() {
            return Err(format!(
                "plot unit `{}` needs a finite nonzero scale and a finite offset",
                unit.symbol
            ));
        }
    }
    Ok(())
}

/// LinePlot-specific options stashed in
/// [`VisualizationConfig::style`]. Serialised as JSON for on-disk
/// round-trip. All fields optional — missing fields keep default
/// behaviour (X = time, auto-labeled axes).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinePlotStyle {
    /// Signal to drive the X axis. `None` = simulation time (the
    /// classic time-series plot). When `Some`, each Y sample is
    /// paired with the X sample at the same (or nearest-earlier)
    /// time, producing a phase-space trajectory.
    #[serde(default)]
    pub x_signal: Option<SignalRef>,
    /// Stable counterpart of `x_signal`, maintained by the viz lifecycle so a
    /// phase-space plot survives the same scene reload as its Y bindings.
    #[serde(default)]
    pub x_persisted_signal: Option<PersistedSignalRef>,
    /// What the horizontal axis is called when it is a signal. `None` uses
    /// the signal's own name.
    #[serde(default)]
    pub x_label: Option<String>,
    /// Units the plotted values can be presented in, the default first. Empty
    /// draws values in the unit they are stored in.
    #[serde(default)]
    pub y_units: Vec<PlotUnit>,
    /// Selected entry of `y_units` by symbol; `None` selects the first.
    #[serde(default)]
    pub y_unit: Option<String>,
    /// Values kept visible during automatic scaling; data may expand beyond
    /// this interval. Prevents a steady signal magnifying floating-point noise.
    #[serde(default)]
    pub y_reference_range: Option<[f64; 2]>,
    /// Plot the Y axis on a log10 scale. Values ≤ 0 are dropped (gaps,
    /// not clamped). Persists with the plot like the other style.
    #[serde(default)]
    pub log_y: bool,
    /// Curve thickness in logical display pixels; independent of UI zoom.
    #[serde(default = "default_line_width")]
    pub line_width: f32,
    /// Optional authored colour for this plot, including experiment curves.
    /// Individual live binding colours take precedence.
    #[serde(default)]
    pub series_color: Option<[u8; 3]>,
    /// Plot ticks, titles, legend and hover text in logical pixels. None
    /// inherits the theme without changing surrounding UI controls.
    #[serde(default)]
    pub text_size: Option<f32>,
    /// Show the buttons above the plot. The plot's options stay available
    /// through `ShowPlotOptions` when they are hidden for a presentation.
    #[serde(default = "default_show_controls")]
    pub show_controls: bool,
    /// Zoom, pan and read values at the pointer. Independent of the buttons,
    /// so presentation plots can stay unobstructed.
    #[serde(default = "default_show_controls")]
    pub show_hover_values: bool,
    /// Curve identity can be omitted when the axes already explain one series.
    #[serde(default = "default_show_controls")]
    pub show_legend: bool,
    /// Show the latest measured value when exactly one trace is displayed.
    #[serde(default)]
    pub show_latest_value: bool,
    /// Human-readable explanation above the plot, independent of signal names.
    #[serde(default)]
    pub caption: Option<String>,
    /// Seconds shown, ending at the newest sample. `None` shows everything
    /// that was recorded.
    #[serde(default)]
    pub time_window_s: Option<f64>,
}

fn default_show_controls() -> bool {
    true
}

fn default_line_width() -> f32 {
    1.5
}

impl Default for LinePlotStyle {
    fn default() -> Self {
        Self {
            x_signal: None,
            x_persisted_signal: None,
            x_label: None,
            y_units: Vec::new(),
            y_unit: None,
            y_reference_range: None,
            log_y: false,
            line_width: default_line_width(),
            series_color: None,
            text_size: None,
            show_controls: true,
            show_hover_values: true,
            show_legend: true,
            show_latest_value: false,
            caption: None,
            time_window_s: None,
        }
    }
}

impl LinePlotStyle {
    pub(crate) fn load(config: &VisualizationConfig) -> Self {
        serde_json::from_value(config.style.clone()).unwrap_or_default()
    }
    pub(crate) fn save(&self, config: &mut VisualizationConfig) {
        config.style = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
    }
    /// The unit values are drawn in, when the plot offers alternatives.
    pub fn presentation_unit(&self) -> Option<&PlotUnit> {
        match &self.y_unit {
            Some(symbol) => self.y_units.iter().find(|unit| &unit.symbol == symbol),
            None => self.y_units.first(),
        }
    }
    /// Replace the offered units, keeping the selection while it is offered.
    pub(crate) fn set_units(&mut self, units: Vec<PlotUnit>) {
        if self
            .y_unit
            .as_ref()
            .is_some_and(|symbol| !units.iter().any(|unit| &unit.symbol == symbol))
        {
            self.y_unit = None;
        }
        self.y_units = units;
    }
}

/// Keep the optional phase-space X axis on the same stable-identity lifecycle
/// as normal `SignalBinding`s. A missing source remains absent until a matching
/// content entity returns; it is never rebound by mnemonic alone.
pub(crate) fn reconcile_persisted_x_source(
    config: &mut VisualizationConfig,
    gid_of: &HashMap<Entity, GlobalEntityId>,
    entity_of: &HashMap<GlobalEntityId, Entity>,
) {
    let mut style = LinePlotStyle::load(config);
    let Some(x) = style.x_signal.clone() else {
        return;
    };
    let mut changed = false;
    if style.x_persisted_signal.is_none() {
        let persisted = x.to_persisted(|entity| gid_of.get(&entity).copied());
        if persisted.is_some() {
            style.x_persisted_signal = persisted;
            changed = true;
        }
    }
    if let Some(persisted) = &style.x_persisted_signal {
        if let Some(source) = persisted.resolve(|gid| entity_of.get(&gid).copied()) {
            if style.x_signal.as_ref() != Some(&source) {
                style.x_signal = Some(source);
                changed = true;
            }
        }
    }
    if changed {
        style.save(config);
    }
}

pub const LINE_PLOT_KIND: VizKindId = VizKindId::new_static("line_plot");

const ROLE_Y: RoleSpec = RoleSpec {
    role: "y",
    accepted_types: &[SignalType::Scalar],
    single: false,
};

#[derive(Default)]
pub struct LinePlot;

impl Visualization for LinePlot {
    fn kind_id(&self) -> VizKindId {
        LINE_PLOT_KIND
    }
    fn display_name(&self) -> &'static str {
        "Line plot (time-series)"
    }
    fn role_schema(&self) -> &'static [RoleSpec] {
        &[ROLE_Y]
    }
    fn compatible_views(&self) -> &'static [ViewKind] {
        &[ViewKind::Panel2D]
    }
}

/// Configure a line plot's saved appearance. Omitted fields keep their values;
/// an empty label restores the automatic one.
#[Command(default, window)]
pub struct ConfigureLinePlot {
    pub plot: u64,
    pub x_label: Option<String>,
    /// Units the plot may present its values in, the default first; an empty
    /// list draws stored units. Replacing the list keeps the selected unit when
    /// it is still offered.
    pub y_units: Option<Vec<PlotUnit>>,
    /// Select one offered unit by symbol; empty selects the default.
    pub y_unit: Option<String>,
    /// Empty clears the reference range; otherwise exactly two increasing,
    /// finite values in the plotted signal's units. Autoscaling can expand it.
    pub y_reference_range: Option<Vec<f64>>,
    pub line_width: Option<f32>,
    /// A logarithmic value axis.
    pub log_y: Option<bool>,
    /// Empty restores automatic colours; otherwise exactly three RGB bytes.
    pub series_color: Option<Vec<u8>>,
    /// 8–64 logical pixels for plot text only; zero restores the theme.
    pub text_size: Option<f32>,
    pub show_controls: Option<bool>,
    pub show_hover_values: Option<bool>,
    pub show_legend: Option<bool>,
    pub show_latest_value: Option<bool>,
    /// Empty clears the explanatory caption.
    pub caption: Option<String>,
    /// Positive seconds shows that much time up to the newest sample; zero
    /// shows everything recorded. Omission leaves the setting unchanged.
    pub time_window_s: Option<f64>,
}

fn configure_line_plot(
    registry: &mut VisualizationRegistry,
    request: &ConfigureLinePlot,
) -> Result<(), String> {
    if request
        .series_color
        .as_ref()
        .is_some_and(|color| !color.is_empty() && color.len() != 3)
    {
        return Err("plot colour must be empty or three RGB bytes".into());
    }
    if request
        .text_size
        .is_some_and(|size| !size.is_finite() || (size != 0.0 && !(8.0..=64.0).contains(&size)))
    {
        return Err("plot text size must be zero (theme) or between 8 and 64 pixels".into());
    }
    if let Some(range) = &request.y_reference_range {
        if !range.is_empty()
            && (range.len() != 2 || !range.iter().all(|v| v.is_finite()) || range[0] >= range[1])
        {
            return Err("reference Y range must be empty or two increasing finite values".into());
        }
    }
    if request
        .line_width
        .is_some_and(|w| !w.is_finite() || !(0.5..=8.0).contains(&w))
    {
        return Err("line width must be finite and between 0.5 and 8 pixels".into());
    }
    if request
        .time_window_s
        .is_some_and(|window| !window.is_finite() || window < 0.0)
    {
        return Err(
            "time window must be finite and nonnegative; zero shows everything recorded".into(),
        );
    }
    if let Some(units) = &request.y_units {
        validate_plot_units(units)?;
    }
    let config = registry
        .get_mut(lunco_viz_core::VizId(request.plot))
        .ok_or_else(|| format!("plot {} does not exist", request.plot))?;
    if config.kind != LINE_PLOT_KIND {
        return Err("visualization is not a line plot".into());
    }
    let mut style = LinePlotStyle::load(config);
    if let Some(units) = &request.y_units {
        style.set_units(units.clone());
    }
    if let Some(symbol) = &request.y_unit {
        if symbol.trim().is_empty() {
            style.y_unit = None;
        } else if style.y_units.iter().any(|unit| &unit.symbol == symbol) {
            style.y_unit = Some(symbol.clone());
        } else {
            return Err(format!(
                "plot {} does not offer unit `{symbol}`",
                request.plot
            ));
        }
    }
    if let Some(label) = &request.x_label {
        style.x_label = (!label.trim().is_empty()).then(|| label.clone());
    }
    if let Some(range) = &request.y_reference_range {
        style.y_reference_range = if range.is_empty() {
            None
        } else {
            Some([range[0], range[1]])
        };
    }
    if let Some(width) = request.line_width {
        style.line_width = width;
    }
    if let Some(log) = request.log_y {
        style.log_y = log;
    }
    if let Some(color) = request.series_color.as_deref() {
        style.series_color = match color {
            [r, g, b] => Some([*r, *g, *b]),
            _ => None,
        };
    }
    if let Some(size) = request.text_size {
        style.text_size = (size > 0.0).then_some(size);
    }
    if let Some(controls) = request.show_controls {
        style.show_controls = controls;
    }
    if let Some(hover) = request.show_hover_values {
        style.show_hover_values = hover;
    }
    if let Some(legend) = request.show_legend {
        style.show_legend = legend;
    }
    if let Some(latest) = request.show_latest_value {
        style.show_latest_value = latest;
    }
    if let Some(caption) = &request.caption {
        style.caption = (!caption.trim().is_empty()).then(|| caption.clone());
    }
    if let Some(window) = request.time_window_s {
        style.time_window_s = (window > 0.0).then_some(window);
    }
    style.save(config);
    Ok(())
}

#[on_command(ConfigureLinePlot)]
fn on_configure_line_plot(
    trigger: On<ConfigureLinePlot>,
    mut registry: ResMut<VisualizationRegistry>,
) -> Result<Ack, String> {
    configure_line_plot(&mut registry, trigger.event())?;
    Ok(Ack::new(OpId::new()))
}

/// Edit an existing live signal binding's presentation. Source identity and
/// samples stay unchanged; the ordinary binding persists the label and colour.
#[Command(default, window)]
pub struct ConfigurePlotBinding {
    pub plot: u64,
    pub signal: String,
    /// Empty restores the shared telemetry label.
    pub label: Option<String>,
    /// Empty restores the theme; otherwise exactly three RGB bytes.
    pub color: Option<Vec<u8>>,
}

fn configure_plot_binding(
    registry: &mut VisualizationRegistry,
    request: &ConfigurePlotBinding,
) -> Result<(), String> {
    let color = match request.color.as_deref() {
        None => None,
        Some([]) => Some(None),
        Some([r, g, b]) => Some(Some(egui::Color32::from_rgb(*r, *g, *b))),
        Some(_) => return Err("binding colour must be empty or three RGB bytes".into()),
    };
    let config = registry
        .get_mut(lunco_viz_core::VizId(request.plot))
        .ok_or_else(|| format!("plot {} does not exist", request.plot))?;
    if config.kind != LINE_PLOT_KIND {
        return Err("visualization is not a line plot".into());
    }
    if !config
        .inputs
        .iter()
        .any(|b| b.source.path == request.signal)
    {
        return Err(format!("plot has no live binding for {}", request.signal));
    }
    for binding in config
        .inputs
        .iter_mut()
        .filter(|b| b.source.path == request.signal)
    {
        if let Some(label) = &request.label {
            binding.label = (!label.trim().is_empty()).then(|| label.clone());
        }
        if let Some(color) = color {
            binding.color = color;
        }
    }
    Ok(())
}

#[on_command(ConfigurePlotBinding)]
fn on_configure_plot_binding(
    trigger: On<ConfigurePlotBinding>,
    mut registry: ResMut<VisualizationRegistry>,
) -> Result<Ack, String> {
    configure_plot_binding(&mut registry, trigger.event())?;
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_configure_line_plot, on_configure_plot_binding);

#[cfg(test)]
mod tests {
    #[test]
    fn binding_presentation_is_persistent_and_rejects_invalid_edits_atomically() {
        let mut registry = VisualizationRegistry::default();
        let id = lunco_viz_core::VizId(42);
        let signal = SignalRef::new(Entity::PLACEHOLDER, "velocity");
        registry.insert(VisualizationConfig {
            id,
            title: "Measured motion".into(),
            kind: LINE_PLOT_KIND,
            view: crate::view::ViewTarget::Panel2D,
            inputs: vec![SignalBinding::live(signal.clone(), "y")],
            style: serde_json::Value::Null,
        });
        let request = ConfigurePlotBinding {
            plot: id.0,
            signal: "velocity".into(),
            label: Some("Speed [m/s]".into()),
            color: Some(vec![120, 180, 255]),
        };
        configure_plot_binding(&mut registry, &request).unwrap();
        let serialized = serde_json::to_value(registry.get(id).unwrap()).unwrap();
        let restored: VisualizationConfig = serde_json::from_value(serialized.clone()).unwrap();
        assert_eq!(restored.inputs[0].source, signal);
        assert_eq!(restored.inputs[0].label.as_deref(), Some("Speed [m/s]"));
        assert_eq!(
            restored.inputs[0].color,
            Some(egui::Color32::from_rgb(120, 180, 255))
        );
        for invalid in [
            ConfigurePlotBinding {
                signal: "missing".into(),
                ..request.clone()
            },
            ConfigurePlotBinding {
                color: Some(vec![255]),
                ..request.clone()
            },
        ] {
            assert!(configure_plot_binding(&mut registry, &invalid).is_err());
            assert_eq!(
                serde_json::to_value(registry.get(id).unwrap()).unwrap(),
                serialized
            );
        }
        configure_plot_binding(
            &mut registry,
            &ConfigurePlotBinding {
                label: Some(String::new()),
                color: Some(vec![]),
                ..request
            },
        )
        .unwrap();
        let restored = registry.get(id).unwrap();
        assert!(restored.inputs[0].color.is_none() && restored.inputs[0].label.is_none());
    }

    use super::*;
    use crate::viz::SignalBinding;

    #[test]
    fn line_plot_style_round_trips_through_config_json() {
        use crate::viz::VisualizationConfig;
        use lunco_viz_core::VizId;
        let mut cfg = VisualizationConfig {
            id: VizId(42),
            title: "t".into(),
            kind: LINE_PLOT_KIND,
            view: crate::view::ViewTarget::Panel2D,
            inputs: vec![],
            style: serde_json::Value::Null,
        };
        let style = LinePlotStyle {
            x_signal: Some(SignalRef::new(bevy::prelude::Entity::PLACEHOLDER, "phi")),
            x_persisted_signal: None,
            x_label: Some("phi [rad]".into()),
            y_units: Vec::new(),
            y_unit: None,
            y_reference_range: Some([-10.0, 10.0]),
            log_y: true,
            line_width: 4.0,
            series_color: Some([120, 180, 255]),
            text_size: Some(24.0),
            show_controls: false,
            show_hover_values: false,
            show_legend: false,
            show_latest_value: true,
            caption: Some("Two identical valve pulses".into()),
            time_window_s: Some(5.0),
        };
        style.save(&mut cfg);
        let roundtrip = LinePlotStyle::load(&cfg);
        assert_eq!(roundtrip.x_signal.map(|s| s.path), Some("phi".into()));
        assert_eq!(roundtrip.x_label.as_deref(), Some("phi [rad]"));
        assert_eq!(roundtrip.y_reference_range, Some([-10.0, 10.0]));
        assert!(roundtrip.log_y);
        assert_eq!(roundtrip.line_width, 4.0);
        assert_eq!(roundtrip.text_size, Some(24.0));
        assert!(!roundtrip.show_controls);
        assert!(!roundtrip.show_hover_values);
        assert!(!roundtrip.show_legend);
        assert!(roundtrip.show_latest_value);
        assert_eq!(
            roundtrip.caption.as_deref(),
            Some("Two identical valve pulses")
        );
        assert_eq!(roundtrip.time_window_s, Some(5.0));
    }

    #[test]
    fn presentation_style_edits_preserve_signal_bindings_and_validate_atomically() {
        use lunco_viz_core::VizId;
        let mut registry = VisualizationRegistry::default();
        registry.insert(VisualizationConfig {
            id: VizId(42),
            title: "Tank temperature".into(),
            kind: LINE_PLOT_KIND,
            view: crate::view::ViewTarget::Panel2D,
            inputs: vec![SignalBinding::live(
                SignalRef::new(Entity::PLACEHOLDER, "temperature"),
                "y",
            )],
            style: serde_json::json!({"log_y": true}),
        });
        assert!(LinePlotStyle::load(registry.get(VizId(42)).unwrap()).show_controls);
        configure_line_plot(
            &mut registry,
            &ConfigureLinePlot {
                plot: 42,
                x_label: Some("Time [s]".into()),
                y_units: Some(vec![
                    PlotUnit {
                        symbol: "K".into(),
                        scale: 1.0,
                        offset: 0.0,
                    },
                    PlotUnit {
                        symbol: "Cel".into(),
                        scale: 1.0,
                        offset: -273.15,
                    },
                ]),
                y_unit: Some("Cel".into()),
                y_reference_range: Some(vec![190.0, 310.0]),
                line_width: Some(4.0),
                log_y: None,
                series_color: Some(vec![255, 195, 105]),
                text_size: Some(24.0),
                show_controls: Some(false),
                show_hover_values: Some(false),
                show_legend: Some(false),
                show_latest_value: Some(true),
                caption: Some("Two identical valve pulses".into()),
                time_window_s: Some(5.0),
            },
        )
        .unwrap();
        let config = registry.get(VizId(42)).unwrap();
        let before = config.style.clone();
        assert_eq!(config.inputs[0].source.path.as_str(), "temperature");
        let style = LinePlotStyle::load(config);
        assert_eq!(
            style.presentation_unit().map(|unit| unit.symbol.as_str()),
            Some("Cel")
        );
        assert!(
            configure_line_plot(
                &mut registry,
                &ConfigureLinePlot {
                    plot: 42,
                    y_unit: Some("degF".into()),
                    ..Default::default()
                },
            )
            .unwrap_err()
            .contains("does not offer unit `degF`")
        );
        assert!(
            configure_line_plot(
                &mut registry,
                &ConfigureLinePlot {
                    plot: 42,
                    y_units: Some(vec![PlotUnit {
                        symbol: "K".into(),
                        scale: 0.0,
                        offset: 0.0,
                    }]),
                    ..Default::default()
                },
            )
            .is_err()
        );
        let config = registry.get(VizId(42)).unwrap();
        let style = LinePlotStyle::load(config);
        assert!(style.log_y);
        assert!(!style.show_controls);
        assert!(!style.show_hover_values);
        assert!(!style.show_legend);
        assert!(style.show_latest_value);
        assert_eq!(style.caption.as_deref(), Some("Two identical valve pulses"));
        assert_eq!(style.text_size, Some(24.0));
        assert_eq!(style.time_window_s, Some(5.0));
        assert_eq!(style.y_reference_range, Some([190.0, 310.0]));
        for range in [
            vec![0.0],
            vec![2.0, 1.0],
            vec![1.0, f64::NAN],
            vec![1.0, 2.0, 3.0],
        ] {
            assert!(
                configure_line_plot(
                    &mut registry,
                    &ConfigureLinePlot {
                        plot: 42,
                        caption: Some("must not apply".into()),
                        y_reference_range: Some(range),
                        ..Default::default()
                    }
                )
                .is_err()
            );
            assert_eq!(registry.get(VizId(42)).unwrap().style, before);
        }
        for width in [f32::NAN, f32::INFINITY, 0.0, 9.0] {
            assert!(
                configure_line_plot(
                    &mut registry,
                    &ConfigureLinePlot {
                        plot: 42,
                        caption: Some("must not apply".into()),
                        line_width: Some(width),
                        ..Default::default()
                    }
                )
                .is_err()
            );
            assert_eq!(registry.get(VizId(42)).unwrap().style, before);
        }
        for window in [f64::NAN, f64::INFINITY, -1.0] {
            assert!(
                configure_line_plot(
                    &mut registry,
                    &ConfigureLinePlot {
                        plot: 42,
                        caption: Some("must not apply".into()),
                        time_window_s: Some(window),
                        ..Default::default()
                    }
                )
                .is_err()
            );
            assert_eq!(registry.get(VizId(42)).unwrap().style, before);
        }
        configure_line_plot(
            &mut registry,
            &ConfigureLinePlot {
                plot: 42,
                x_label: Some(" ".into()),
                y_reference_range: Some(vec![]),
                time_window_s: Some(0.0),
                ..Default::default()
            },
        )
        .unwrap();
        let style = LinePlotStyle::load(registry.get(VizId(42)).unwrap());
        assert!(style.x_label.is_none());
        assert!(style.y_reference_range.is_none());
        assert!(style.time_window_s.is_none());
        assert_eq!(style.line_width, 4.0);
    }
}
