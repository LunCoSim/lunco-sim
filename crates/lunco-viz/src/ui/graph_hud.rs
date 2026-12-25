//! Graph HUDs: windows over the scene that chart a few chosen parameters.
//!
//! A HUD owns a signal grid for the life of the scene. Its window is a copy of
//! the `graph_hud` surface; the user's placement of it is kept with the other
//! runtime surfaces in [`RuntimeSurfaceLayouts`].

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, GlobalEntityId, SceneResource, on_command, register_commands};
use lunco_workbench_core::{
    MenuCtx, PanelCtx, PerspectiveId, WorkbenchSnapshot, presentation::HelpAnchors,
    scene_window_perspective,
};
use lunco_workbench_state::{RuntimeSurfaceLayout, RuntimeSurfaceLayouts};
use std::collections::BTreeMap;

use super::signal_grid::{ConfigureSignalGrid, SignalGrids, configure_signal_grid};
use crate::kinds::line_plot::LinePlotStyle;
use crate::plot_sheets::Sheet;
use crate::{SignalGridEntry, SignalRef, SignalRegistry, VisualizationRegistry};

/// The most parameters one HUD charts.
pub(crate) const MAX_PARAMETERS: usize = 4;
const MAX_HUDS: usize = 8;
const PRIMARY_HUD: u64 = 1;
/// The size of a HUD the user has not sized, as its surface declares it.
const DEFAULT_SIZE: [f32; 2] = [640.0, 360.0];
/// The smallest HUD, as its surface declares it.
const MIN_SIZE: [f32; 2] = [320.0, 240.0];

/// Choose measured parameters and control their native viewport graphs.
/// Omitted fields retain state; an empty signal list clears the selection.
#[Command(default, window)]
pub struct SetGraphHud {
    /// Omission selects the primary HUD, creating it on first use.
    pub hud: Option<u64>,
    pub visible: Option<bool>,
    pub signals: Option<Vec<SignalGridEntry>>,
    /// Limit the Parameters picker to these channels, such as one selected
    /// object's. An empty list restores the full catalog.
    pub choices: Option<Vec<SignalGridEntry>>,
    /// The one perspective that shows this HUD's window. A HUD with no choice
    /// belongs to the View perspective.
    pub perspective: Option<String>,
    /// One or two columns, at most the selected parameter count.
    pub columns: Option<u32>,
    /// Card dimensions in logical pixels, including its frame.
    pub width: Option<f32>,
    pub height: Option<f32>,
    /// Optional paired logical-pixel position inside the application window.
    pub x: Option<f32>,
    pub y: Option<f32>,
}

/// The HUD owns its grid through scene teardown; signal history stays shared.
#[derive(Clone, PartialEq)]
struct GraphHud {
    visibility_override: Option<bool>,
    perspective: Option<PerspectiveId>,
    grid: Option<u64>,
    choices: Vec<SignalGridEntry>,
}

impl Default for GraphHud {
    fn default() -> Self {
        Self {
            visibility_override: Some(false),
            perspective: None,
            grid: None,
            choices: Vec::new(),
        }
    }
}

/// Collection and allocation belong to the current scene, including hidden HUDs.
#[derive(Resource)]
pub(crate) struct GraphHuds {
    instances: BTreeMap<u64, GraphHud>,
    next_id: u64,
    revision: u64,
}

impl Default for GraphHuds {
    fn default() -> Self {
        Self {
            instances: BTreeMap::new(),
            next_id: PRIMARY_HUD,
            revision: 0,
        }
    }
}

impl SceneResource for GraphHuds {}

impl GraphHuds {
    /// Open an empty HUD in one perspective and return its identity.
    fn open(&mut self, perspective: Option<PerspectiveId>) -> Result<u64, String> {
        if self.instances.len() >= MAX_HUDS {
            return Err(format!("at most {MAX_HUDS} graph HUDs may be open"));
        }
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or("HUD identity space exhausted")?;
        self.instances.insert(
            id,
            GraphHud {
                visibility_override: None,
                perspective,
                ..Default::default()
            },
        );
        self.revision = self.revision.wrapping_add(1);
        Ok(id)
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.instances.keys().copied()
    }

    /// The grid of the HUD's charts, once it has parameters.
    pub(crate) fn grid(&self, hud: u64) -> Option<u64> {
        self.instances.get(&hud)?.grid
    }

    /// The channels the HUD's caller limits the choice to.
    pub(crate) fn choices(&self, hud: u64) -> &[SignalGridEntry] {
        self.instances.get(&hud).map_or(&[], |hud| &hud.choices)
    }

    /// Whether the HUD is switched on and belongs to the perspective in view.
    pub(crate) fn is_shown(&self, hud: u64, layout: &WorkbenchSnapshot) -> bool {
        self.instances.get(&hud).is_some_and(|hud| {
            hud.visibility_override.unwrap_or(true)
                && layout.shows_scene_window(hud.perspective.as_ref())
        })
    }
}

/// The size and, once it was placed, the position of a HUD's window.
fn geometry(layouts: &RuntimeSurfaceLayouts, hud: u64) -> ([f32; 2], Option<[f32; 2]>) {
    match layouts.get(&Sheet::Hud(hud).surface()) {
        Some(layout) => (
            layout.size.unwrap_or(DEFAULT_SIZE),
            Some([layout.left, layout.top]),
        ),
        None => (DEFAULT_SIZE, None),
    }
}

/// One graph HUD's selected channels and window layout.
#[derive(Clone, Debug)]
pub struct GraphHudSnapshot {
    pub id: u64,
    pub visible: bool,
    pub columns: u32,
    pub signals: Vec<SignalGridEntry>,
    pub width: f32,
    pub height: f32,
    /// The chosen perspective; omitted means the View perspective.
    pub perspective: Option<String>,
    pub position: Option<[f32; 2]>,
}

/// Capture persisted graph selections through the grid and plot owners.
pub fn workspace_snapshots(world: &World) -> Vec<GraphHudSnapshot> {
    let (Some(huds), Some(layouts), Some(grids), Some(plots), Some(signals)) = (
        world.get_resource::<GraphHuds>(),
        world.get_resource::<RuntimeSurfaceLayouts>(),
        world.get_resource::<SignalGrids>(),
        world.get_resource::<VisualizationRegistry>(),
        world.get_resource::<SignalRegistry>(),
    ) else {
        return Vec::new();
    };
    huds.instances
        .iter()
        .map(|(id, hud)| {
            let grid = hud.grid;
            let columns = grid.and_then(|grid| grids.columns(grid)).unwrap_or(1);
            let selected = grid
                .and_then(|grid| grids.plots(grid))
                .into_iter()
                .flatten()
                .filter_map(|plot| plots.get(*plot))
                .filter_map(|config| {
                    let binding = config.inputs.first()?;
                    let persisted = binding.persisted_source.as_ref();
                    let target_gid = persisted
                        .and_then(|source| source.entity)
                        .or_else(|| signals.global_owner(&binding.source))?;
                    let style = LinePlotStyle::load(config);
                    let caption = style.caption.unwrap_or_else(|| config.title.clone());
                    Some(SignalGridEntry {
                        target_gid,
                        signal: persisted.map_or_else(
                            || binding.source.path.clone(),
                            |source| source.path.clone(),
                        ),
                        caption,
                        units: style.y_units,
                    })
                })
                .collect();
            let ([width, height], position) = geometry(layouts, *id);
            GraphHudSnapshot {
                id: *id,
                visible: hud.visibility_override.unwrap_or(true),
                columns,
                signals: selected,
                width,
                height,
                perspective: hud
                    .perspective
                    .as_ref()
                    .map(|perspective| perspective.as_str().to_owned()),
                position,
            }
        })
        .collect()
}

/// Cheap change signal for per-project workspace persistence.
pub fn workspace_revision(world: &World) -> u64 {
    let placed = world
        .get_resource::<RuntimeSurfaceLayouts>()
        .map_or(0, RuntimeSurfaceLayouts::revision);
    world
        .get_resource::<GraphHuds>()
        .map_or(0, |huds| huds.revision.wrapping_add(placed))
}

/// Current HUD identities, used to map newly restored windows.
pub fn workspace_ids(world: &World) -> Vec<u64> {
    world
        .get_resource::<GraphHuds>()
        .map(|huds| huds.instances.keys().copied().collect())
        .unwrap_or_default()
}

/// Add an independent, initially empty telemetry HUD. Returns its instance id.
#[Command(default, window)]
pub struct CreateGraphHud {
    /// The HUD belongs to the perspective in view instead of the View one.
    pub here: bool,
}

/// Close one HUD and release only its native grid and plots.
#[Command(default, window)]
pub struct RemoveGraphHud {
    pub hud: u64,
}

#[on_command(CreateGraphHud)]
fn on_create_graph_hud(
    trigger: On<CreateGraphHud>,
    layout: Res<WorkbenchSnapshot>,
    mut huds: ResMut<GraphHuds>,
) -> Result<Ack, String> {
    let perspective = trigger.here.then(|| layout.active_perspective()).flatten();
    let id = huds.open(perspective)?;
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({"hud": id}),
    ))
}

#[on_command(RemoveGraphHud)]
fn on_remove_graph_hud(
    trigger: On<RemoveGraphHud>,
    mut huds: ResMut<GraphHuds>,
    mut grids: ResMut<SignalGrids>,
    mut plots: ResMut<VisualizationRegistry>,
    mut layouts: ResMut<RuntimeSurfaceLayouts>,
) -> Result<Ack, String> {
    let hud = huds
        .instances
        .remove(&trigger.hud)
        .ok_or("graph HUD is unavailable")?;
    layouts.reset(&Sheet::Hud(trigger.hud).surface());
    huds.revision = huds.revision.wrapping_add(1);
    if let Some(grid) = hud.grid {
        grids.remove(grid, &mut plots);
    }
    Ok(Ack::new(OpId::new()))
}

#[on_command(SetGraphHud)]
fn on_set_graph_hud(
    trigger: On<SetGraphHud>,
    entities: Res<lunco_api::registry::ApiEntityRegistry>,
    signals: Res<SignalRegistry>,
    mut plots: ResMut<VisualizationRegistry>,
    mut grids: ResMut<SignalGrids>,
    mut huds: ResMut<GraphHuds>,
    theme: Res<lunco_theme::Theme>,
    layout: Res<WorkbenchSnapshot>,
    anchors: Option<Res<HelpAnchors>>,
    mut layouts: ResMut<RuntimeSurfaceLayouts>,
) -> Result<Ack, String> {
    let request = trigger.event();
    let id = request.hud.unwrap_or(PRIMARY_HUD);
    let previous = huds.instances.get(&id).cloned();
    let mut hud = match previous.as_ref() {
        Some(hud) => hud.clone(),
        None if request.hud.is_none() && huds.instances.len() < MAX_HUDS => GraphHud::default(),
        None => return Err("graph HUD is unavailable; create it before selecting its id".into()),
    };
    if let Some(perspective) = &request.perspective {
        hud.perspective = Some(layout.registered_perspective(perspective)?);
    }
    let known_colours: Vec<_> = huds
        .instances
        .values()
        .filter_map(|hud| hud.grid)
        .filter_map(|grid| grids.plots(grid))
        .flatten()
        .filter_map(|id| plots.get(*id))
        .filter_map(|config| {
            Some((
                config.inputs.first()?.source.clone(),
                LinePlotStyle::load(config).series_color?,
            ))
        })
        .collect();
    configure_hud(
        request,
        &mut hud,
        &entities,
        &signals,
        &mut plots,
        &mut grids,
        &theme,
        &known_colours,
    )?;
    if let Some((size, position)) = placement(request, geometry(&layouts, id))? {
        // A HUD that was never placed starts in the corner of the scene, where
        // its surface is anchored.
        let padding = theme.spacing.window_padding;
        let corner = anchors
            .as_deref()
            .and_then(HelpAnchors::scene_area)
            .map(|area| area.shrink(padding).right_bottom() - egui::Vec2::from(size));
        let [left, top] = position
            .or(corner.map(|corner| [corner.x, corner.y]))
            .unwrap_or_default();
        layouts.set(
            Sheet::Hud(id).surface(),
            RuntimeSurfaceLayout {
                left,
                top,
                size: Some(size),
            },
        );
    }
    huds.instances.insert(id, hud);
    if previous.as_ref() != huds.instances.get(&id) {
        huds.revision = huds.revision.wrapping_add(1);
    }
    huds.next_id = huds.next_id.max(id + 1);
    Ok(Ack::new(OpId::new()))
}

fn configure_hud(
    request: &SetGraphHud,
    hud: &mut GraphHud,
    entities: &lunco_api::registry::ApiEntityRegistry,
    signals: &SignalRegistry,
    plots: &mut VisualizationRegistry,
    grids: &mut SignalGrids,
    theme: &lunco_theme::Theme,
    known_colours: &[(SignalRef, [u8; 3])],
) -> Result<(), String> {
    if let Some(entries) = &request.signals {
        if entries.len() > MAX_PARAMETERS {
            return Err(format!(
                "graph HUD supports at most {MAX_PARAMETERS} parameters"
            ));
        }
        if entries.is_empty() {
            if request.columns.is_some() {
                return Err("choose parameters before setting columns".into());
            }
            if let Some(grid) = hud.grid.take() {
                grids.remove(grid, plots);
            }
        } else {
            let palette = theme
                .plot
                .series
                .iter()
                .map(|c| [c.r(), c.g(), c.b()])
                .fold(Vec::new(), |mut colours, colour| {
                    if !colours.contains(&colour) {
                        colours.push(colour);
                    }
                    colours
                });
            if palette.len() < entries.len() {
                return Err(
                    "the active plot palette needs a distinct colour per HUD parameter".into(),
                );
            }
            let columns = request.columns.unwrap_or(entries.len().min(2) as u32);
            if !(1..=2).contains(&columns) || columns as usize > entries.len() {
                return Err(
                    "graph HUD requires one or two columns, at most the parameter count".into(),
                );
            }
            let grid = hud.grid.unwrap_or_else(|| grids.allocate_id());
            let previous = grids.plots(grid).unwrap_or(&[]).to_vec();
            let window = previous
                .first()
                .and_then(|id| plots.get(*id))
                .map(|config| LinePlotStyle::load(config).time_window_s)
                .unwrap_or(Some(15.0));
            configure_signal_grid(
                &ConfigureSignalGrid {
                    grid,
                    title: "Telemetry".into(),
                    columns,
                    signals: entries.clone(),
                    sync_time_axes: Some(true),
                },
                entities,
                signals,
                plots,
                grids,
            )?;
            let mut used: Vec<_> = grids
                .plots(grid)
                .unwrap_or(&[])
                .iter()
                .filter(|id| previous.contains(id))
                .filter_map(|id| plots.get(*id))
                .filter_map(|config| LinePlotStyle::load(config).series_color)
                .collect();
            for id in grids.plots(grid).unwrap_or(&[]) {
                if previous.contains(id) {
                    continue;
                }
                let config = plots.get_mut(*id).expect("configured grid owns its plots");
                let mut style = LinePlotStyle::load(config);
                // Native presentation defaults; each plot retains its ordinary
                // appearance controls and ConfigureLinePlot API afterwards.
                style.show_controls = false;
                style.show_legend = false;
                style.show_hover_values = false;
                style.show_latest_value = true;
                style.compact_layout = true;
                style.simplified_grid = true;
                style.follow_latest = true;
                style.time_window_s = window;
                let colour = known_colours
                    .iter()
                    .find(|(source, colour)| {
                        source == &config.inputs[0].source && !used.contains(colour)
                    })
                    .map(|(_, colour)| *colour)
                    .or_else(|| {
                        palette.iter().copied().find(|colour| {
                            !used.contains(colour)
                                && !known_colours.iter().any(|(_, known)| known == colour)
                        })
                    })
                    .or_else(|| {
                        palette
                            .iter()
                            .copied()
                            .find(|colour| !used.contains(colour))
                    })
                    .expect("validated palette has a free HUD colour");
                used.push(colour);
                style.series_color = Some(colour);
                style.line_width = 3.5;
                style.text_size = Some(16.0);
                style.x_label = Some("Time (s)".into());
                style.save(config);
            }
            hud.grid = Some(grid);
        }
    } else if request.columns.is_some() {
        return Err("include the selected signals when changing the column count".into());
    }
    if let Some(choices) = &request.choices {
        hud.choices = choices.clone();
    }
    if let Some(visible) = request.visible {
        hud.visibility_override = Some(visible);
    }
    Ok(())
}

/// The size and position a request asks for, given the ones the window has;
/// `None` when it asks for neither.
fn placement(
    request: &SetGraphHud,
    (size, position): ([f32; 2], Option<[f32; 2]>),
) -> Result<Option<([f32; 2], Option<[f32; 2]>)>, String> {
    let asked = match (request.x, request.y) {
        (None, None) => None,
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some([x, y]),
        _ => return Err("HUD position requires finite x and y coordinates together".into()),
    };
    let size = [
        request.width.unwrap_or(size[0]),
        request.height.unwrap_or(size[1]),
    ];
    if !size.iter().all(|side| side.is_finite()) || size[0] < MIN_SIZE[0] || size[1] < MIN_SIZE[1] {
        return Err(
            "graph HUD dimensions must be finite and at least 320 × 240 logical pixels".into(),
        );
    }
    if asked.is_none() && request.width.is_none() && request.height.is_none() {
        return Ok(None);
    }
    Ok(Some((size, asked.or(position))))
}

/// Retire hidden HUD plots at the same boundary as their scene-owned selection.
pub(crate) fn retire_graph_hud(
    huds: Res<GraphHuds>,
    mut grids: ResMut<SignalGrids>,
    mut plots: ResMut<VisualizationRegistry>,
) {
    for hud in huds.instances.values() {
        if let Some(grid) = hud.grid {
            grids.remove(grid, &mut plots);
        }
    }
}

/// Construct the ordinary native grid entry from a live channel's identity.
pub(crate) fn signal_entry(
    ctx: &PanelCtx<'_>,
    source: &SignalRef,
) -> Result<SignalGridEntry, String> {
    let signals = ctx.resource_expect::<SignalRegistry>();
    let target_gid = signals
        .global_owner(source)
        .or_else(|| ctx.get::<GlobalEntityId>(source.entity).copied())
        .ok_or_else(|| "This parameter has no stable scene owner.".to_string())?;
    let meta = signals.meta(source);
    Ok(SignalGridEntry {
        target_gid,
        signal: source.path.clone(),
        caption: crate::display_channel_label(
            &source.path,
            meta.and_then(|meta| meta.group_path.as_deref()),
            meta.and_then(|meta| meta.unit.as_deref()),
            false,
        ),
        units: Vec::new(),
    })
}

/// The parameters a HUD charts, in order.
pub(crate) fn selected_entries(
    ctx: &PanelCtx<'_>,
    hud: u64,
) -> Result<Vec<SignalGridEntry>, String> {
    let Some(grid) = ctx.resource_expect::<GraphHuds>().grid(hud) else {
        return Ok(Vec::new());
    };
    let grids = ctx.resource_expect::<SignalGrids>();
    let ids = grids
        .plots(grid)
        .ok_or("The selected graph grid is unavailable.")?;
    let plots = ctx.resource_expect::<VisualizationRegistry>();
    ids.iter()
        .map(|id| {
            let config = plots.get(*id).ok_or("A selected graph is unavailable.")?;
            let binding = config
                .inputs
                .first()
                .ok_or("A selected graph has no parameter.")?;
            let mut entry = signal_entry(ctx, &binding.source)?;
            entry.caption = config.title.clone();
            Ok(entry)
        })
        .collect()
}

/// Apply the global permission without reallocating the graph's data or geometry.
pub(crate) fn set_all_graph_hud_visibility(
    event: On<lunco_workbench_core::SetAllHudVisibility>,
    mut huds: ResMut<GraphHuds>,
) {
    let mut changed = false;
    for hud in huds.instances.values_mut() {
        if hud.visibility_override != Some(event.0) {
            hud.visibility_override = Some(event.0);
            changed = true;
        }
    }
    if changed {
        huds.revision = huds.revision.wrapping_add(1);
    }
}

#[derive(Event)]
pub(crate) struct SetGraphHudMenuVisibility {
    id: u64,
    visible: Option<bool>,
}

pub(crate) fn set_graph_hud_menu_visibility(
    event: On<SetGraphHudMenuVisibility>,
    mut huds: ResMut<GraphHuds>,
) {
    if let Some(hud) = huds.instances.get_mut(&event.id) {
        if hud.visibility_override != event.visible {
            hud.visibility_override = event.visible;
            huds.revision = huds.revision.wrapping_add(1);
        }
    }
}

/// Shared View → HUDs entry. Parameter selection lives on the viewport card.
pub fn graph_hud_menu_ui(ui: &mut egui::Ui, ctx: &mut MenuCtx<'_>, available: bool) {
    let Some(huds) = ctx.resource::<GraphHuds>() else {
        return;
    };
    let layout = ctx.resource::<WorkbenchSnapshot>();
    let rows: Vec<_> = huds
        .instances
        .iter()
        .map(|(id, hud)| {
            let in_perspective =
                layout.is_some_and(|layout| layout.shows_scene_window(hud.perspective.as_ref()));
            (*id, hud.visibility_override, in_perspective)
        })
        .collect();
    ui.label(egui::RichText::new("Telemetry graphs").strong());
    for (id, preference, in_perspective) in rows {
        if let Some(visible) = (lunco_workbench_core::HudVisibility {
            enabled: preference.unwrap_or(true),
            available: available && in_perspective,
        })
        .menu_row(ui, format!("Telemetry {id}"), preference)
        .choice
        {
            ctx.trigger(SetGraphHudMenuVisibility { id, visible });
        }
    }
    if ui.button("+ New graph HUD").clicked() {
        ctx.trigger(CreateGraphHud { here: true });
    }
}

pub(crate) struct InspectGraphHudProvider;

impl lunco_api::queries::ApiQueryProvider for InspectGraphHudProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "InspectGraphHud"
    }
    fn schema(&self) -> lunco_api_core::ApiQuerySchema {
        lunco_api_core::ApiQuerySchema {
            name: self.name().into(),
            description: Some(
                "Inspect native HUD parameters, appearance and measured rendering bounds.".into(),
            ),
            parameters: Some(vec![]),
            exactly_one_of: vec![],
            response: None,
        }
    }
    fn execute(&self, world: &World, _: &lunco_api_core::ApiValue) -> lunco_api::ApiQueryResult {
        use lunco_api_core::api_value;
        let huds = world.resource::<GraphHuds>();
        let layouts = world.resource::<RuntimeSurfaceLayouts>();
        let anchors = world.get_resource::<HelpAnchors>();
        let viewport = anchors.and_then(HelpAnchors::scene_area);
        let grids = world.resource::<SignalGrids>();
        let plots = world.resource::<VisualizationRegistry>();
        let signals = world.resource::<SignalRegistry>();
        let reports: Vec<_> = huds.instances.iter().map(|(id, hud)| {
            let rect = lunco_ui::runtime_ui_surface_rect(world, &Sheet::Hud(*id).surface());
            let ([width, height], position) = geometry(layouts, *id);
            let ids = hud.grid.and_then(|grid| grids.plots(grid)).unwrap_or(&[]);
            let entries: Vec<_> = ids.iter().filter_map(|id| plots.get(*id)).filter_map(|config| {
                let binding = config.inputs.first()?;
                let style = LinePlotStyle::load(config);
                Some(api_value!({"plot": config.id.raw(), "signal": binding.source.path.clone(),
                    "target_gid": signals.global_owner(&binding.source).or_else(|| world.get::<GlobalEntityId>(binding.source.entity).copied()).map(|id| id.get()),
                    "caption": config.title.clone(), "unit": signals.meta(&binding.source).and_then(|meta| meta.unit.clone()),
                    "active": signals.is_active(&binding.source), "samples": signals.scalar_history(&binding.source).map(|history| history.len()),
                    "line_width": style.line_width, "text_size": style.text_size, "time_window_s": style.time_window_s,
                    "series_color": style.series_color, "show_controls": style.show_controls, "compact_layout": style.compact_layout,
                }))
            }).collect();
            api_value!({"hud": *id, "visible": hud.visibility_override.unwrap_or(true),
                "perspective": scene_window_perspective(hud.perspective.as_ref()), "grid": hud.grid,
                "plots": ids.iter().map(|id| id.raw()).collect::<Vec<_>>(), "signals": entries,
                "columns": hud.grid.and_then(|grid| grids.columns(grid)), "width": width, "height": height,
                "position": position, "rendered": hud.visibility_override.unwrap_or(true) && rect.is_some(),
                "rect": rect.map(|r| [r.min.x, r.min.y, r.width(), r.height()]),
                "viewport": viewport.map(|r| [r.min.x, r.min.y, r.width(), r.height()]),
            })
        }).collect();
        Ok(Some(api_value!({"huds": reports})))
    }
}

register_commands!(on_set_graph_hud, on_create_graph_hud, on_remove_graph_hud);
