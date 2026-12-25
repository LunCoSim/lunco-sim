//! LunCoSim visualization framework.
//!
//! See `README.md` for architecture — the three layers (signal / viz /
//! view), the dependency direction, and the roadmap for 3D / Panel3D /
//! additional viz kinds.
//!
//! This crate deliberately stays domain-agnostic: it knows how to route
//! typed samples into renderers, and nothing about Modelica, Avian, or
//! any specific producer. Domain crates depend on `lunco-viz`, not the
//! reverse.
//!
//! # Feature `ui`
//!
//! Everything that renders — viz kinds, `VizPanel`, the registry
//! plumbing, [`LuncoVizPlugin`] — sits behind the `ui` feature (off by
//! default), which is what links the Bevy presentation adapter,
//! `egui_plot`, and the workbench contracts. A plain
//! dependency gets only the [`signal`] re-export of `lunco-signal`, so
//! it stays render-free.

#[cfg(feature = "ui")]
pub mod kinds;
#[cfg(feature = "ui")]
#[cfg(feature = "ui")]
pub mod panel;
#[cfg(feature = "ui")]
mod plot_charts;
#[cfg(feature = "ui")]
pub mod plot_fmt;
#[cfg(feature = "ui")]
mod plot_options;
#[cfg(feature = "ui")]
mod plot_sheets;
#[cfg(feature = "ui")]
pub mod registry;
#[cfg(feature = "ui")]
mod scene_state;
#[cfg(feature = "ui")]
mod shared_time_axis;
pub mod signal;
#[cfg(feature = "ui")]
pub mod telemetry_browser;
#[cfg(feature = "ui")]
pub mod telemetry_sparkline;
#[cfg(feature = "ui")]
mod ui;
#[cfg(feature = "ui")]
pub mod view;
#[cfg(feature = "ui")]
pub mod viz;
#[cfg(feature = "ui")]
pub use ui::graph_hud::{
    CreateGraphHud, GraphHudSnapshot, RemoveGraphHud, SetGraphHud, graph_hud_menu_ui,
    workspace_ids as graph_hud_workspace_ids, workspace_revision as graph_hud_workspace_revision,
    workspace_snapshots as graph_hud_workspace_snapshots,
};
#[cfg(feature = "ui")]
pub use ui::signal_grid::{ConfigureSignalGrid, SignalGridEntry};

#[cfg(feature = "ui")]
pub use kinds::line_plot::{LINE_PLOT_KIND, LinePlot, PlotUnit};
#[cfg(feature = "ui")]
pub use lunco_viz_core::VizId;
#[cfg(feature = "ui")]
pub use panel::{VIZ_PANEL_KIND, VizPanel};
#[cfg(feature = "ui")]
pub use plot_charts::{PlotOverlay, PlotOverlays, is_scene_source, plot_of};
#[cfg(feature = "ui")]
pub use plot_options::{PlotOptionRows, ShowPlotOptions};
#[cfg(feature = "ui")]
pub use plot_sheets::{PlotTabKinds, host_plot};
#[cfg(feature = "ui")]
pub use registry::{AppVizExt, VisualizationRegistry, VizKindCatalog};
pub use signal::{
    PersistedSignalRef, ScalarHistory, ScalarHistorySnapshot, ScalarSample,
    SignalDescriptorsChanged, SignalExposure, SignalMeta, SignalPresentation, SignalRef,
    SignalRegistry, SignalType, TelemetryFocus, compact_channel_label, display_channel_label,
    humanize_identifier, operator_channel_label, operator_identifier_label,
};
#[cfg(feature = "ui")]
pub use telemetry_browser::{
    ChannelDragPayload, PlotDropRequest, SetTelemetryBrowserView, TELEMETRY_BROWSER_PANEL_ID,
    TelemetryBrowserPanel, TelemetryBrowserView, TelemetryDisplaySettings, bind_dropped_channel,
    drain_plot_drops, plot_node_at,
};
#[cfg(feature = "ui")]
pub use telemetry_sparkline::{
    TelemetrySparklineOptions, TelemetrySparklineStats, cached_telemetry_sparkline_stats,
    render_telemetry_sparkline, render_timed_sparkline, render_values_sparkline,
    telemetry_history_stats, telemetry_values_stats,
};
#[cfg(feature = "ui")]
pub use view::{ViewKind, ViewTarget};
#[cfg(feature = "ui")]
pub use viz::{RoleSpec, SignalBinding, Visualization, VisualizationConfig, VizKindId};

#[cfg(feature = "ui")]
use bevy::prelude::*;
#[cfg(feature = "ui")]
use lunco_settings::AppSettingsExt;
#[cfg(feature = "ui")]
use lunco_workbench_core::WorkbenchPanelAppExt;
#[cfg(feature = "ui")]
use std::collections::HashMap;

/// Default sample capacity per scalar signal. ~20k samples covers
/// roughly 5–6 minutes of 60 Hz stepping or ~3 hours at 2 Hz — long
/// enough that scrolling back through a long-running simulation is
/// useful, short enough that the ring buffer stays under ~2 MB per
/// signal worst-case (16 B × 20 000).
pub const DEFAULT_SIGNAL_HISTORY: usize = 20_000;

/// Install the visualization framework.
///
/// Registers:
///
/// * `SignalRegistry` resource (default sample horizon
///   `DEFAULT_SIGNAL_HISTORY`).
/// * `VisualizationRegistry` + `VizKindCatalog` resources.
/// * Built-in `LinePlot` viz kind.
/// * `VizPanel` as a multi-instance workbench panel.
/// * [`TelemetryBrowserPanel`] as a singleton side-browser panel.
///
/// Domain plugins (`ModelicaPlugin`, future Avian bridge, …) are
/// expected to be added *after* this plugin so they see the registry
/// resources on app build.
#[cfg(feature = "ui")]
pub struct LuncoVizPlugin;

#[cfg(feature = "ui")]
impl Plugin for LuncoVizPlugin {
    fn build(&self, app: &mut App) {
        use lunco_core::AppSceneExt;
        if !app.is_plugin_added::<lunco_signal::SignalRegistryPlugin>() {
            app.add_plugins(lunco_signal::SignalRegistryPlugin);
        }
        scene_state::install(app);
        app.insert_resource(SignalRegistry::with_default_capacity(
            DEFAULT_SIGNAL_HISTORY,
        ))
        .register_settings_section::<telemetry_browser::TelemetryDisplaySettings>()
        .init_resource::<lunco_workbench_core::WorkbenchSnapshot>()
        .init_resource::<VisualizationRegistry>()
        .init_resource::<ui::signal_grid::SignalGrids>()
        .init_scene_resource::<ui::graph_hud::GraphHuds>()
        .init_scene_resource::<telemetry_browser::TelemetryBrowserView>()
        .init_scene_resource::<telemetry_browser::TelemetryBrowserState>()
        .init_scene_resource::<telemetry_browser::TelemetryCatalogBuildState>()
        .init_resource::<VizKindCatalog>()
        .register_visualization::<LinePlot>()
        .register_instance_panel(VizPanel)
        .register_instance_panel(ui::signal_grid::SignalGridPanel)
        .register_panel(TelemetryBrowserPanel)
        .add_systems(lunco_core::SceneTeardown, ui::graph_hud::retire_graph_hud)
        .add_observer(ui::graph_hud::set_all_graph_hud_visibility)
        .add_observer(ui::graph_hud::set_graph_hud_menu_visibility)
        .add_observer(panel::on_bind_channel_requested)
        .add_observer(plot_charts::edit_plot_signals)
        .init_resource::<plot_options::PlotOptions>()
        .init_resource::<plot_options::PlotOptionRows>()
        .init_resource::<plot_charts::PlotOverlays>()
        .init_resource::<plot_sheets::PlotTabKinds>()
        .add_systems(
            Update,
            (
                plot_sheets::sync_sheets,
                (plot_sheets::publish_sheets, plot_options::publish_options).run_if(
                    bevy::time::common_conditions::on_real_timer(
                        std::time::Duration::from_secs_f32(
                            1.0 / lunco_exposure_core::EXPOSURE_UPDATE_HZ,
                        ),
                    ),
                ),
                plot_charts::feed_plots,
            )
                .chain()
                .in_set(lunco_workbench_core::view_model::ViewModelSet)
                .after(lunco_workbench_core::WorkbenchSnapshotPublishSet),
        )
        .add_observer(telemetry_browser::on_open_visualization_requested)
        .add_systems(
            Update,
            (
                telemetry_browser::prepare_telemetry_catalog,
                telemetry_browser::poll_telemetry_catalog,
            )
                .chain()
                .after(lunco_signal::SignalDescriptorPublish),
        )
        // A plot config survives scene replacement; its Bevy entity does not.
        // Reconcile only when the config or a stable entity identity changes,
        // before the next UI frame reads the config.
        .add_systems(Update, reconcile_persisted_plot_bindings);
        app.init_resource::<lunco_api::queries::ApiQueryRegistry>();
        app.world_mut()
            .resource_mut::<lunco_api::queries::ApiQueryRegistry>()
            .register(telemetry_browser::InspectTelemetryCatalogProvider);
        app.world_mut()
            .resource_mut::<lunco_api::queries::ApiQueryRegistry>()
            .register(ui::signal_grid::InspectSignalGridProvider);
        app.world_mut()
            .resource_mut::<lunco_api::queries::ApiQueryRegistry>()
            .register(ui::graph_hud::InspectGraphHudProvider);
        ui::graph_hud::register_all_commands(app);
        ui::signal_grid::register_all_commands(app);
        telemetry_browser::register_all_commands(app);
        plot_options::register_all_commands(app);
        kinds::line_plot::register_all_commands(app);
    }
}

/// Refresh live plot sources from the stable content-derived identity captured
/// while they were first bound. A source that is not in the current scene is
/// deliberately left unresolved: the line plot renders an explicit waiting
/// state until the scene publishes the matching identity. Bevy change
/// detection wakes this system for registry edits and identity publication;
/// an unchanged scene never rebuilds the lookup maps.
#[cfg(feature = "ui")]
fn reconcile_persisted_plot_bindings(
    mut registry: ParamSet<(Res<VisualizationRegistry>, ResMut<VisualizationRegistry>)>,
    ids: Query<
        (),
        Or<(
            Added<lunco_core::GlobalEntityId>,
            Changed<lunco_core::GlobalEntityId>,
        )>,
    >,
    all_ids: Query<(Entity, &lunco_core::GlobalEntityId)>,
) {
    let registry_changed = registry.p0().is_changed();
    if !registry_changed && ids.is_empty() {
        return;
    }

    let mut gid_of = HashMap::new();
    let mut entity_of = HashMap::new();
    for (entity, gid) in &all_ids {
        gid_of.insert(entity, *gid);
        entity_of.insert(*gid, entity);
    }

    // `ParamSet` permits the gate to inspect the registry without making the
    // system's own mutable access look like a new registry edit next frame.
    let mut plots = registry.p1();
    for config in plots.values_mut() {
        for binding in &mut config.inputs {
            reconcile_persisted_binding(binding, &gid_of, &entity_of);
        }
        if config.kind == LINE_PLOT_KIND {
            kinds::line_plot::reconcile_persisted_x_source(config, &gid_of, &entity_of);
        }
    }
}

#[cfg(feature = "ui")]
fn reconcile_persisted_binding(
    binding: &mut SignalBinding,
    gid_of: &HashMap<Entity, lunco_core::GlobalEntityId>,
    entity_of: &HashMap<lunco_core::GlobalEntityId, Entity>,
) -> bool {
    let mut changed = false;
    if binding.persisted_source.is_none() {
        // A live binding captures its stable owner identity while the entity is
        // present. A stale binding without that identity stays unresolved; its
        // mnemonic is not sufficient to choose another entity.
        let persisted = binding.source.to_persisted(|e| gid_of.get(&e).copied());
        if persisted.is_some() {
            binding.persisted_source = persisted;
            changed = true;
        }
    }
    if let Some(persisted) = &binding.persisted_source {
        if let Some(source) = persisted.resolve(|gid| entity_of.get(&gid).copied()) {
            if binding.source != source {
                binding.source = source;
                changed = true;
            }
        }
    }
    changed
}

#[cfg(all(test, feature = "ui"))]
mod tests {
    use super::*;

    #[test]
    fn stable_binding_retargets_a_reloaded_entity() {
        let old = Entity::from_raw_u32(7).unwrap();
        let replacement = Entity::from_raw_u32(9).unwrap();
        let gid = lunco_core::GlobalEntityId::from_raw(42);
        let mut binding = SignalBinding::live(SignalRef::new(old, "power.soc"), "y");
        let mut old_ids = HashMap::new();
        old_ids.insert(old, gid);
        let mut entities = HashMap::new();
        entities.insert(gid, replacement);
        assert!(reconcile_persisted_binding(
            &mut binding,
            &old_ids,
            &entities,
        ));
        assert_eq!(binding.source, SignalRef::new(replacement, "power.soc"));
    }

    #[test]
    fn unpersisted_binding_stays_unresolved_after_reload() {
        let stale = Entity::from_raw_u32(7).unwrap();
        let replacement = Entity::from_raw_u32(9).unwrap();
        let gid = lunco_core::GlobalEntityId::from_raw(42);
        let mut binding = SignalBinding::live(SignalRef::new(stale, "power.soc"), "y");
        let mut ids = HashMap::new();
        ids.insert(replacement, gid);
        let mut entities = HashMap::new();
        entities.insert(gid, replacement);
        assert!(!reconcile_persisted_binding(&mut binding, &ids, &entities));
        assert_eq!(binding.source, SignalRef::new(stale, "power.soc"));
        assert!(binding.persisted_source.is_none());
    }
}
