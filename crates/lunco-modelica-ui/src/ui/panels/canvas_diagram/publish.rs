//! Shows a tab's diagram in the HTML surface `modelica_diagram`, a
//! [`tab_page`](super::super::tab_page).
//!
//! The scene, the view and the selection belong to the tab's
//! [`CanvasDocState`]. Rows are published when the scene changes, and what
//! follows the values of a run only when those change. The view the user moved
//! is read back, so commands and a restored session know it.

use std::collections::{HashMap, HashSet};

use bevy::ecs::change_detection::Tick;
use bevy::prelude::*;
use lunco_canvas::{Pos, Rect as CanvasRect, SelectItem};
use lunco_doc::DocumentId;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_modelica_runtime::{ModelicaModel, ModelicaVariables};
use lunco_theme::{DiagramPresentationSettings, Theme};
use lunco_ui::{RuntimeUiDiagramRequest, RuntimeUiDiagrams, RuntimeUiForms, RuntimeUiPictures};
use lunco_viz::kinds::canvas_plot_node::{PLOT_NODE_KIND, PlotNodeData};

use super::node::IconNodeData;
use super::pictures::{self, Look};
use super::rows::{self, BACKDROP, GLOW, find_node, node_key, picture_name};
use super::{
    CanvasDiagramState, CanvasDocState, CanvasSnapSettings, PaletteSettings, drops, live, menus,
    notes, plots, projecting, pulse,
};
use crate::model_tabs_types::TabId;
use crate::ui::document_context::ModelicaDocuments;
use crate::ui::panels::{icon_images, tab_page};
use crate::ui::text_node::TextNodeData;

/// Surface id, exposure namespace, diagram id, start of the pictures' names and
/// the name of the rectangle it follows.
pub(crate) const DIAGRAM: &str = "modelica_diagram";
/// The form of the controls, whose fields are the inputs' names.
const INPUTS: &str = "modelica_diagram_inputs";
/// Kept free around a fitted diagram, in logical pixels.
const FIT_MARGIN: f32 = 40.0;
/// The largest zoom, and that with components that show their own diagram.
const ZOOM_MAX: [&str; 2] = ["8", "65536"];
/// How often such a component is drawn anew while the zoom doubles.
const ZOOM_STEPS: f32 = 2.0;

/// What the rows were made from.
#[derive(Clone, PartialEq)]
struct Shown {
    tab: TabId,
    scene: u64,
    edition: u64,
    wires: bool,
    look: [Option<Tick>; 2],
    /// The step of the zoom, where components show their own diagram.
    zoom: Option<i32>,
}

/// What the values were read from.
#[derive(Clone, PartialEq, Default)]
struct Source {
    model: Option<(Entity, Tick, Option<Tick>)>,
    /// Runs and what the graphs show of them, while no model is loaded.
    runs: [Option<Tick>; 3],
}

/// What the menus were made from.
#[derive(PartialEq)]
struct Offered {
    signals: Option<(Entity, u64)>,
    writable: bool,
    show_partial: bool,
    classes: usize,
}

#[derive(Default, PartialEq, Clone)]
struct Selected {
    nodes: Vec<String>,
    wires: Vec<String>,
}

#[derive(Resource, Default)]
pub(super) struct DiagramFeed {
    shown: Option<Shown>,
    source: Source,
    pub live: live::Live,
    selected: Selected,
    /// Raised to show the rows again after a refused edit.
    pub edition: u64,
    /// The view the diagram and the tab's state agree on.
    view: Option<(Pos, f32)>,
    /// What each plot was drawn from.
    curves: HashMap<String, plots::Drawn>,
    /// What the live parts of each component show.
    live_parts: HashMap<String, pictures::LiveParts>,
    /// The range of each control without a declared one.
    ranges: HashMap<String, (f64, f64)>,
    wires: rows::WireKeys,
    offered: Option<Offered>,
    /// The component held over the diagram.
    pub held: Option<drops::Held>,
    hovered: Option<String>,
}

impl DiagramFeed {
    /// The tab the surface shows, if it is this one.
    pub(super) fn shown_tab(&self, view_id: u64) -> Result<TabId, String> {
        let tab = self.shown.as_ref().map(|shown| shown.tab);
        let tab = tab.filter(|tab| *tab == view_id);
        tab.ok_or_else(|| format!("no diagram `{view_id}` is shown"))
    }
}

/// That tab and its document.
pub(super) fn shown_tab(world: &World, view_id: u64) -> Result<(TabId, DocumentId), String> {
    let tab = world.resource::<DiagramFeed>().shown_tab(view_id)?;
    let state = world.resource::<CanvasDiagramState>();
    let doc = state.doc_of(tab).ok_or("the diagram has no document")?;
    Ok((tab, doc))
}

fn tick<T: Resource>(world: &World) -> Option<Tick> {
    world.get_resource_ref::<T>().map(|res| res.last_changed())
}

pub(super) fn publish(world: &mut World) {
    let Some(page) = tab_page::shown(world, DIAGRAM) else {
        world.resource_mut::<DiagramFeed>().shown = None;
        set_busy(world, false);
        return;
    };
    let (Some(tab), Some(doc)) = (page.tab, page.doc) else {
        return;
    };
    world.resource_scope(|world, mut state: Mut<CanvasDiagramState>| {
        let target = projecting::Target::new(world, tab, doc, page.class);
        projecting::start_if_needed(world, &mut state, &target);
        projecting::poll(world, &mut state, &target);
        world.resource_scope(|world, mut feed: Mut<DiagramFeed>| {
            let state = state.get_mut_for_tab(tab, doc);
            show(world, state, &mut feed, tab, doc);
            follow_view(world, state, &mut feed);
            follow_selection(world, state, &mut feed);
            hint(world, state, &mut feed);
        });
    });
    let diagrams = world.resource::<RuntimeUiDiagrams>();
    let over = diagrams.hovered(DIAGRAM, DIAGRAM).is_some();
    let buttons = world.get_resource::<ButtonInput<MouseButton>>();
    let pressed = buttons.is_some_and(|buttons| buttons.pressed(MouseButton::Left));
    set_busy(world, over && pressed);
}

/// Autosave waits while the user moves something.
fn set_busy(world: &mut World, busy: bool) {
    let gesture = world.get_resource_mut::<crate::ui::wasm_autosave::IsGestureActive>();
    if let Some(mut gesture) = gesture
        && gesture.canvas != busy
    {
        gesture.canvas = busy;
    }
}

fn show(
    world: &mut World,
    state: &mut CanvasDocState,
    feed: &mut DiagramFeed,
    tab: TabId,
    doc: DocumentId,
) {
    let zoom = state.canvas.viewport.target_zoom.max(f32::MIN_POSITIVE);
    let zoom = (zoom.log2() * ZOOM_STEPS).floor() as i32;
    let shown = Shown {
        tab,
        scene: state.canvas.scene.generation(),
        edition: feed.edition,
        wires: state.canvas.show_edges,
        look: [
            tick::<Theme>(world),
            tick::<DiagramPresentationSettings>(world),
        ],
        zoom: state.semantic_mode.then_some(zoom),
    };
    let other_tab = feed.shown.as_ref().map(|last| last.tab) != Some(tab);
    let changed = feed.shown.as_ref() != Some(&shown);
    let source = source(world, doc);
    let new_values = changed || feed.source != source;
    if new_values {
        let instance = state.target_unit_instance.as_deref();
        feed.live = live::read(world, doc, instance);
        feed.source = source;
    }
    if other_tab {
        feed.view = None;
        feed.selected = Selected::default();
        feed.ranges.clear();
        feed.offered = None;
        feed.hovered = None;
    }
    if changed {
        feed.wires = rows::wire_keys(&state.canvas.scene);
    }

    let theme = world.resource::<Theme>().clone();
    let settings = world.get_resource::<DiagramPresentationSettings>();
    let settings = settings.cloned().unwrap_or_default();
    let look = Look {
        theme: &theme,
        palette: settings.icon_palette(&theme),
        values: &feed.live.values,
        zoom: shown.zoom.map(|step| (step as f32 / ZOOM_STEPS).exp2()),
    };
    let drawn = (&mut feed.curves, &mut feed.live_parts);
    let corner = draw(world, state, &look, drawn, changed, new_values);
    let glow = pulse::picture(
        &mut state.pulses,
        &state.canvas.scene,
        feed.held.as_ref(),
        pictures::color(theme.tokens.accent),
    );
    let mut pictures = world.resource_mut::<RuntimeUiPictures>();
    pictures.set(&picture_name(GLOW), glow);

    let inputs = &feed.live.inputs;
    let mut forms = world.resource_mut::<RuntimeUiForms>();
    if changed {
        let known = |field: &str| inputs.iter().any(|input| input.name == field);
        forms.retain_application_fields(INPUTS, known);
    }
    let values = inputs.iter();
    let values = values.map(|input| (input.name.as_str(), input.value.to_string()));
    forms.follow_application(INPUTS, values);

    let scene = &state.canvas.scene;
    let read_only = is_read_only(world, doc);
    let notes = notes::read(world, state, doc);
    let menus = menus(world, doc, !read_only, &mut feed.offered);
    let snap = world.get_resource::<CanvasSnapSettings>();
    let snap = snap
        .filter(|snap| snap.enabled)
        .map_or(0.0, |snap| snap.step);
    let mut exposures = world.resource_mut::<EngineExposures>();
    exposures.retain_across_scenes(DIAGRAM);
    let mut surface = exposures.writer(DIAGRAM);
    if changed {
        let none = || ExposureValue::Array(Vec::new());
        let wires = if state.canvas.show_edges {
            rows::wire_rows(scene, &feed.wires, &look, feed.edition)
        } else {
            none()
        };
        surface.property("view_id", tab.to_string());
        surface.property("document", doc.raw().to_string());
        let largest = ZOOM_MAX[usize::from(state.semantic_mode)];
        surface.property("zoom_max", largest);
        surface.property("nodes", rows::node_rows(scene, corner, feed.edition));
        surface.property("ports", rows::port_rows(scene));
        surface.property("wires", wires);
        surface.property("legend", rows::legend_rows(scene, &look));
        surface.property("nets", state.canvas.show_edges.to_string());
    }
    if new_values {
        let flows = if feed.live.running && state.canvas.show_edges && rows::has_flows(scene) {
            rows::flow_rows(scene, &feed.wires, &feed.live.values)
        } else {
            ExposureValue::Array(Vec::new())
        };
        surface.property("flows", flows);
        surface.property("controls", controls(scene, &feed.live, &mut feed.ranges));
    }
    surface.property("editing", if read_only { "none" } else { "all" });
    let display = |shown: bool| if shown { "flex" } else { "none" };
    surface.property("controls_display", display(settings.show_controls));
    surface.property("snap", snap.to_string());
    for (name, rows) in menus.into_iter().flatten() {
        surface.property(name, rows);
    }
    notes.publish(&mut surface);
    surface.visible(true);
    feed.shown = Some(shown);
}

/// The context menus, if what they offer changed.
fn menus(
    world: &World,
    doc: DocumentId,
    writable: bool,
    offered: &mut Option<Offered>,
) -> Option<[(&'static str, ExposureValue); 3]> {
    let entity = live::signals_of(world, doc);
    let signals = world.get_resource::<lunco_viz::SignalRegistry>();
    let classes = lunco_modelica_index::visual_diagram::library_class_library();
    let palette = world.get_resource::<PaletteSettings>();
    let now = Offered {
        signals: entity.zip(signals.map(|signals| signals.catalog_revision())),
        writable,
        show_partial: palette.is_some_and(|palette| palette.show_partial_classes),
        classes: classes.len(),
    };
    if offered.as_ref() == Some(&now) {
        return None;
    }
    let signals = live::varying_signals(world, doc).into_iter();
    let signals: Vec<_> = signals.map(|(_, path)| path).collect();
    let canvas = menus::canvas_rows(classes, now.show_partial, &signals, writable);
    *offered = Some(now);
    Some([
        ("node_menu", menus::node_rows(&signals, writable)),
        ("wire_menu", menus::wire_rows(writable)),
        ("canvas_menu", canvas),
    ])
}

fn source(world: &World, doc: DocumentId) -> Source {
    let simulator = world.resource::<ModelicaDocuments>().simulator_for(doc);
    let model = simulator.and_then(|entity| {
        let entity = world.get_entity(entity).ok()?;
        let variables = entity.get_ref::<ModelicaVariables>();
        let model = entity.get_ref::<ModelicaModel>()?;
        let read = variables.map(|variables| variables.last_changed());
        Some((entity.id(), model.last_changed(), read))
    });
    let runs = if model.is_some() {
        [None; 3]
    } else {
        [
            tick::<lunco_experiments::ExperimentRegistry>(world),
            tick::<lunco_experiments_ui::PlotPanelStates>(world),
            tick::<lunco_experiments_ui::ActivePlot>(world),
        ]
    };
    Source { model, runs }
}

pub(super) fn is_read_only(world: &World, doc: DocumentId) -> bool {
    let host = world.resource::<ModelicaDocuments>().host(doc);
    host.is_none_or(|host| host.document().is_read_only())
}

/// Give the pictures the nodes name: all of a changed scene, and else those
/// that follow a value or a signal that changed. Returns where the class's own
/// drawing goes.
fn draw(
    world: &mut World,
    state: &CanvasDocState,
    look: &Look,
    (curves, live_parts): (
        &mut HashMap<String, plots::Drawn>,
        &mut HashMap<String, pictures::LiveParts>,
    ),
    changed: bool,
    new_values: bool,
) -> Option<[f32; 2]> {
    let mut made = Vec::new();
    let mut used = HashSet::new();
    for (id, node) in state.canvas.scene.nodes() {
        // Between publications of values only the samples of plots grow.
        if !changed && !new_values && node.kind != PLOT_NODE_KIND {
            continue;
        }
        let key = node_key(*id, node);
        let picture = if let Some(data) = node.data.downcast_ref::<PlotNodeData>() {
            let drawn = plots::drawn(world, data);
            let same = curves.get(&key) == Some(&drawn);
            curves.insert(key.clone(), drawn);
            (changed || !same).then(|| plots::picture(world, node, data, look))
        } else if let Some(data) = node.data.downcast_ref::<IconNodeData>() {
            let follows = new_values && pictures::is_live(data) && {
                let parts = pictures::live_parts(data, look);
                let same = parts.is_some() && live_parts.get(&key) == parts.as_ref();
                match parts {
                    Some(parts) => live_parts.insert(key.clone(), parts),
                    None => live_parts.remove(&key),
                };
                !same
            };
            (changed || follows).then(|| pictures::component(node, data, look))
        } else {
            let data = node.data.downcast_ref::<TextNodeData>();
            let data = data.filter(|_| changed);
            data.map(|data| pictures::text(node, data, look))
        };
        if let Some(picture) = picture {
            made.push((picture_name(&key), picture));
        }
        if changed {
            used.insert(key);
        }
    }
    let mut corner = None;
    if let Some((system, graphics, _)) = &state.backdrop {
        let at = pictures::backdrop_corner(system);
        corner = Some([at.x, at.y]);
        if changed || (new_values && pictures::follows_values(graphics)) {
            let picture = pictures::backdrop(*system, graphics, look);
            made.push((picture_name(BACKDROP), picture));
        }
    }
    for (_, picture) in &mut made {
        icon_images::load(world, DIAGRAM, picture);
    }
    let mut pictures = world.resource_mut::<RuntimeUiPictures>();
    for (name, picture) in made {
        pictures.set(&name, picture);
    }
    if changed {
        curves.retain(|key, _| used.contains(key));
        live_parts.retain(|key, _| used.contains(key));
        let used: HashSet<_> = used.iter().map(|key| picture_name(key)).collect();
        let own = [picture_name(BACKDROP), picture_name(GLOW)];
        let mine = picture_name("");
        pictures.retain(|name| {
            !name.starts_with(&mine) || used.contains(name) || own.iter().any(|own| own == name)
        });
    }
    corner
}

/// A control for each input of a component of the diagram.
fn controls(
    scene: &lunco_canvas::Scene,
    live: &live::Live,
    ranges: &mut HashMap<String, (f64, f64)>,
) -> ExposureValue {
    let owner = |name: &str| {
        let (instance, _) = name.split_once('.')?;
        find_node(scene, instance)
    };
    let inputs = live.inputs.iter();
    let inputs = inputs.filter(|input| owner(&input.name).is_some());
    let controls = inputs.map(|input| {
        let (low, high) = live::range(input, ranges.get(&input.name).copied());
        ranges.insert(input.name.clone(), (low, high));
        rows::row([
            ("key", input.name.clone()),
            ("label", input.name.clone()),
            ("text", format!("{:.4}", input.value)),
            ("min", low.to_string()),
            ("max", high.to_string()),
            ("step", step(high - low)),
        ])
    });
    ExposureValue::Array(controls.collect())
}

/// A hundredth to a thousandth of the range, as a decimal.
fn step(range: f64) -> String {
    let power = range.log10().floor() as i32 - 2;
    let digits = (-power).max(0) as usize;
    format!("{:.digits$}", 10_f64.powi(power))
}

/// Look where a command or a restored session wants to, or take over the view
/// the user moved.
fn follow_view(world: &mut World, state: &mut CanvasDocState, feed: &mut DiagramFeed) {
    let mut diagrams = world.resource_mut::<RuntimeUiDiagrams>();
    let Some(view) = diagrams.view(DIAGRAM, DIAGRAM) else {
        return;
    };
    // Rendering precision: the diagram draws in `f32`.
    let size = view.size.map(|value| (value as f32).max(1.0));
    let place = CanvasRect::from_min_size(Pos::new(0.0, 0.0), size[0], size[1]);
    if state.projection_task.is_none() {
        aim(state, place);
    }
    let viewport = &mut state.canvas.viewport;
    let wanted = (viewport.target_center, viewport.target_zoom);
    if feed.view != Some(wanted) {
        let (center, zoom) = wanted;
        viewport.snap_to(center, zoom);
        let request = RuntimeUiDiagramRequest::View {
            center: [f64::from(center.x), f64::from(center.y)],
            zoom: f64::from(zoom),
        };
        diagrams.ask(DIAGRAM, DIAGRAM, request);
        feed.view = Some(wanted);
    } else if diagrams.settled(DIAGRAM, DIAGRAM) {
        let center = Pos::new(view.center[0] as f32, view.center[1] as f32);
        viewport.snap_to(center, view.zoom as f32);
        feed.view = Some((viewport.target_center, viewport.target_zoom));
    }
}

/// Serve a wish to see one component or the whole diagram.
fn aim(state: &mut CanvasDocState, place: CanvasRect) {
    let ready = state.projection_wait.is_none() && state.last_seen_gen != 0;
    if state.pending_component.is_some() && !ready {
        return;
    }
    let scene = &state.canvas.scene;
    if let Some((name, share, select)) = state.pending_component.take() {
        let named = find_node(scene, &name).or_else(|| {
            let mut nodes = scene.nodes();
            let labelled = nodes.find(|(_, node)| node.label == name);
            labelled.map(|(id, node)| (*id, node))
        });
        let Some((id, node)) = named else {
            warn!("the diagram has no component `{name}` to show");
            return;
        };
        let largest = node.rect.width().max(node.rect.height()).max(1.0e-3);
        let zoom = place.width().min(place.height()) * share / largest;
        state.canvas.viewport.snap_to(node.rect.center(), zoom);
        if select {
            state.canvas.selection.set(SelectItem::Node(id));
        }
        state.pending_fit = false;
    } else if state.pending_fit
        && let Some(bounds) = scene.bounds()
    {
        let viewport = &mut state.canvas.viewport;
        let (center, zoom) = viewport.fit_values(bounds, place, FIT_MARGIN);
        viewport.snap_to(center, zoom);
        state.pending_fit = false;
    }
}

fn follow_selection(world: &mut World, state: &CanvasDocState, feed: &mut DiagramFeed) {
    let scene = &state.canvas.scene;
    let edges = state.canvas.selection.edges();
    let nodes = state.canvas.selection.nodes().into_iter();
    let nodes = nodes.filter_map(|id| Some(node_key(id, scene.node(id)?)));
    let wires = feed.wires.iter().filter(|(id, _)| edges.contains(id));
    let mut selected = Selected {
        nodes: nodes.collect(),
        wires: wires.map(|(_, key)| key.clone()).collect(),
    };
    selected.nodes.sort();
    if feed.selected != selected {
        let request = RuntimeUiDiagramRequest::Select {
            nodes: selected.nodes.clone(),
            wires: selected.wires.clone(),
            port: None,
        };
        let mut diagrams = world.resource_mut::<RuntimeUiDiagrams>();
        diagrams.ask(DIAGRAM, DIAGRAM, request);
        feed.selected = selected;
    }
}

impl DiagramFeed {
    /// The diagram reported this selection itself.
    pub(super) fn reported(&mut self, mut nodes: Vec<String>, wires: Vec<String>) {
        nodes.sort();
        self.selected = Selected { nodes, wires };
    }
}

/// Tell what the pointer is over.
fn hint(world: &mut World, state: &CanvasDocState, feed: &mut DiagramFeed) {
    let diagrams = world.resource::<RuntimeUiDiagrams>();
    let hovered = diagrams.hovered(DIAGRAM, DIAGRAM).map(str::to_owned);
    if hovered.is_none() && feed.hovered.is_none() {
        return;
    }
    let scene = &state.canvas.scene;
    let values = &feed.live.values;
    let settings = world.get_resource::<DiagramPresentationSettings>();
    let wanted = settings.is_none_or(|settings| settings.show_hover_values);
    let hint = hovered.as_deref().filter(|_| wanted).and_then(|key| {
        if let Some((_, node)) = find_node(scene, key) {
            let data = node.data.downcast_ref::<IconNodeData>()?;
            return Some(rows::component_hint(data, values));
        }
        let (id, _) = feed.wires.iter().find(|(_, wire)| wire == key)?;
        let data = rows::wire_data(scene.edge(*id)?)?;
        Some(rows::wire_hint(data, values))
    });
    let mut diagrams = world.resource_mut::<RuntimeUiDiagrams>();
    diagrams.set_hint(DIAGRAM, DIAGRAM, hint);
    feed.hovered = hovered;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_moves_in_decimal_steps() {
        assert_eq!(step(1.0), "0.01");
        assert_eq!(step(6.0), "0.01");
        assert_eq!(step(0.002), "0.00001");
        assert_eq!(step(250.0), "1");
        assert_eq!(step(40_000.0), "100");
    }
}
