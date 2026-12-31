//! The typed manifest schema and its validation.

use super::*;

/// Authored registration for runtime UI surfaces.
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiManifest {
    #[serde(default, rename = "kind")]
    pub(crate) _kind: String,
    /// Further manifest files beside this one, whose surfaces follow its own.
    /// The asset layer reads them; see `lunco_twin::document_part_paths`.
    #[serde(default)]
    pub(crate) parts: Vec<String>,
    /// Whether a Twin's surfaces join the application's interface or take its place.
    #[serde(default)]
    pub(crate) mode: RuntimeUiMode,
    /// Built-in surfaces, by id, that a Twin still shows in `replace` mode.
    #[serde(default)]
    pub(crate) keep: Vec<String>,
    /// Where a Twin puts `essential` surfaces of the application, by id, so that
    /// they do not cover its own.
    #[serde(default)]
    pub(crate) place: BTreeMap<String, RuntimeUiPlacementDefinition>,
    #[serde(default)]
    pub surfaces: Vec<RuntimeUiSurfaceDefinition>,
}

/// The names `surfaces` admit to CSS, each read as `var(--ui-<name>)`: `css`
/// bindings and `css` row fields, and the colour of a diagram's text.
pub(crate) fn style_variables<'a>(
    surfaces: impl Iterator<Item = &'a RuntimeUiSurfaceDefinition>,
) -> HashSet<String> {
    let mut names = HashSet::from(["color".to_owned()]);
    let mut admit = |name: &String| {
        names.insert(name.replace('_', "-"));
    };
    for surface in surfaces {
        let pages = surface
            .workspace
            .iter()
            .flat_map(|workspace| &workspace.pages);
        let bindings = pages.clone().flat_map(|page| &page.bindings);
        for (name, binding) in surface.bindings.iter().chain(bindings) {
            if binding.css {
                admit(name);
            }
        }
        let collections = pages.flat_map(|page| &page.collections);
        for collection in surface.collections.iter().chain(collections) {
            collection.css.iter().for_each(&mut admit);
        }
        for kind in surface
            .diagrams
            .iter()
            .flat_map(|diagram| diagram.kinds.values())
        {
            kind.css.iter().for_each(&mut admit);
        }
    }
    names
}

/// What a Twin's manifest does with the application's interface.
#[derive(Debug, Default, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RuntimeUiMode {
    /// The Twin's surfaces are added to it.
    #[default]
    Extend,
    /// Only the Twin's surfaces show over the scene, with the system layer and
    /// what is `essential`.
    Replace,
}

/// Smallest area, in logical pixels, that a Twin may give an `essential` surface.
const LEAST_ESSENTIAL_SIZE: [f32; 2] = [240.0, 80.0];

/// Ownership of the authored surface and its interaction context.
#[derive(Debug, Default, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeUiSurfaceOwner {
    #[default]
    Workspace,
    Application,
    /// The application's layer above every other, which a Twin cannot change.
    System,
}

impl RuntimeUiSurfaceOwner {
    /// Whether the application owns the surface, whatever Twin is active.
    pub fn is_application(self) -> bool {
        self != Self::Workspace
    }
}

/// One authored perspective or a bounded set, using the same field and gate
/// for interactive rendering and capture readiness. Omission means unrestricted.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum RuntimeUiPerspectiveFilter {
    One(String),
    Many(Vec<String>),
}

impl RuntimeUiPerspectiveFilter {
    pub(crate) fn validates(&self) -> Result<(), String> {
        let values: &[String] = match self {
            Self::One(value) => std::slice::from_ref(value),
            Self::Many(values) => values,
        };
        if values.is_empty() || values.len() > 32 {
            return Err("visible_in_perspective must contain 1–32 perspective ids".into());
        }
        let mut seen = HashSet::new();
        for value in values {
            require_non_empty("visible_in_perspective", value)?;
            if !seen.insert(value) {
                return Err("visible_in_perspective repeats an id".into());
            }
        }
        Ok(())
    }

    pub(crate) fn allows(&self, active: Option<&str>) -> bool {
        active.is_some_and(|active| match self {
            Self::One(value) => active == value,
            Self::Many(values) => values.iter().any(|value| active == value),
        })
    }
}

/// How much of the interface the user sees.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeUiInterface {
    /// Every tool.
    #[default]
    Full,
    /// The scene and the few controls that a new user needs.
    Simple,
}

impl RuntimeUiSurfaceDefinition {
    /// Whether the scene at `scene_uri` must publish this surface.
    pub(crate) fn expected_in(&self, scene_uri: Option<&str>) -> bool {
        let Some(patterns) = &self.expected_in_scenes else {
            return true;
        };
        scene_uri
            .and_then(lunco_assets_core::parse_twin_uri)
            .is_some_and(|(_, path)| {
                patterns
                    .iter()
                    .any(|pattern| lunco_twin::glob_matches(pattern, path))
            })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiSurfaceDefinition {
    /// Stable identity used to validate and reconcile an authored surface.
    pub id: String,
    /// Built-in HUD catalog membership, declared by the application manifest.
    #[serde(default)]
    pub built_in_hud: bool,
    /// Human-readable title for the HUD menu, independent of its stable id.
    #[serde(default)]
    pub title: Option<String>,
    pub template: String,
    pub stylesheet: String,
    pub namespace: String,
    /// The [`RuntimeUiCapabilities`] entry this surface shows. An application
    /// without it does not have the surface. Only the engine library's
    /// manifest, which several applications share, declares it.
    #[serde(default)]
    pub requires: Option<String>,
    /// The surface is shown as the copies in [`RuntimeUiInstances`].
    #[serde(default)]
    pub instances: bool,
    #[serde(default)]
    pub owner: RuntimeUiSurfaceOwner,
    /// Paint in the workbench overlay pass above docked panels.
    #[serde(default)]
    pub overlay: bool,
    #[serde(default)]
    pub bindings: HashMap<String, RuntimeUiBindingDefinition>,
    #[serde(default)]
    pub actions: Vec<RuntimeUiActionDefinition>,
    /// Generic ordered collection hosts. The source value is an exposure
    /// array of typed records; the runtime only reconciles rows by key.
    #[serde(default)]
    pub collections: Vec<RuntimeUiCollectionDefinition>,
    /// Twin-published typed rows that are consumed by native controls without
    /// requiring a retained HUI collection host.
    #[serde(default)]
    pub data_sources: Vec<RuntimeUiDataSourceDefinition>,
    /// Generic option dropdowns. Each dropdown reads an exposure array of
    /// typed records and uses authored field names for identity, display, and
    /// action dispatch. The runtime does not know what the options represent.
    #[serde(default)]
    pub dropdowns: Vec<RuntimeUiDropdownDefinition>,
    /// Signal charts; a `<chart tag:ui_chart="id">` element draws each one.
    #[serde(default)]
    pub charts: Vec<RuntimeUiChartDefinition>,
    /// Tables over the surface's data sources; a `<table tag:ui_table="id">`
    /// element draws each one.
    #[serde(default)]
    pub tables: Vec<RuntimeUiTableDefinition>,
    /// Node-and-wire diagrams over the surface's data sources; a
    /// `<diagram tag:ui_diagram="id">` element draws each one.
    #[serde(default)]
    pub diagrams: Vec<RuntimeUiDiagramDefinition>,
    /// Compose one authored page at a time inside this stable surface root.
    /// The shell template owns the tab controls and must include a node with
    /// `id` equal to `workspace.host`; each page remains a separate Twin HTML
    /// template with its own namespace and stylesheet.
    #[serde(default)]
    pub workspace: Option<RuntimeUiWorkspaceDefinition>,
    #[serde(default)]
    pub visible_in_perspective: Option<RuntimeUiPerspectiveFilter>,
    /// Twin-relative path patterns of the scenes that must publish this
    /// surface's namespace. Omission means every scene of the Twin.
    #[serde(default)]
    pub expected_in_scenes: Option<Vec<String>>,
    #[serde(default)]
    pub gate: Option<String>,
    /// The interface this surface belongs to. Omission means both.
    #[serde(default)]
    pub interface: Option<RuntimeUiInterface>,
    /// Optional boolean Twin setting that controls whether this surface mounts.
    #[serde(default)]
    pub setting: Option<String>,
    /// Default for the optional Twin setting when the key is absent. The
    /// authored surface declares this policy; Rust has no per-setting field.
    #[serde(default)]
    pub setting_default: bool,
    #[serde(default)]
    pub interactive: bool,
    /// Whether a free-standing surface can be suppressed through View → HUDs.
    /// Essential workflow overlays can explicitly opt out.
    #[serde(default = "default_user_dismissible")]
    pub user_dismissible: bool,
    /// Manifest file that declared this surface, named by diagnostics.
    #[serde(skip)]
    pub source: String,
    /// Declared by the selected Twin's manifest layer rather than the
    /// application manifest.
    #[serde(skip)]
    pub twin_authored: bool,
    /// What the user must not miss, such as notifications: it shows also when a
    /// Twin replaces the interface. Only the application manifest declares it.
    #[serde(default)]
    pub essential: bool,
    /// The selected Twin's manifest takes the place of this surface.
    #[serde(skip)]
    pub replaced: bool,
    /// A modal surface owns the full window while visible and may provide an
    /// authored semantic dismissal action for Escape.
    #[serde(default)]
    pub modal: bool,
    #[serde(default)]
    pub dismiss_action: Option<String>,
    /// Whether the surface root can be moved with a primary-button drag.
    /// Only window surfaces may opt in; viewport and dock-panel roots own a
    /// larger layout boundary and cannot be moved as a whole.
    #[serde(default)]
    pub draggable: bool,
    /// Whether the surface root can be resized from an authored resize handle.
    /// Only window surfaces may opt in.
    #[serde(default)]
    pub resizable: bool,
    /// Optional minimum logical size for a resizable window. Defaults to
    /// 320x200 logical pixels when omitted.
    #[serde(default)]
    pub resize_min_size: Option<[f32; 2]>,
    pub placement: RuntimeUiPlacementDefinition,
}

/// Authored mapping from an engine capability value to a template property.
/// The target key is the template property's name; the source is an engine
/// exposure property. `map` is optional for identity bindings and required for
/// authored state translations such as a boolean display or an active color.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiBindingDefinition {
    /// Property of the surface's exposure namespace. Exactly one of `source`
    /// and `port` is authored.
    #[serde(default)]
    pub source: String,
    /// Read the value straight from a port instead of a projected property.
    #[serde(default)]
    pub port: Option<RuntimeUiPortBinding>,
    /// Project this authored presentation value into a CSS custom property.
    /// Text-only template values must not enter the CSS token stream.
    #[serde(default)]
    pub css: bool,
    #[serde(default)]
    pub map: HashMap<String, String>,
}

/// A binding that reads one port of one prim. The application's port reader
/// publishes it once per simulation tick, formatted, with the unit from the
/// port's metadata; no projection policy or display model is needed.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiPortBinding {
    /// USD prim path of the entity that owns the port.
    pub prim: String,
    /// Port name, as `ListPorts` reports it.
    pub name: String,
    /// Fixed number of decimals; omitted prints the shortest exact form.
    #[serde(default)]
    pub decimals: Option<u8>,
    /// Append the port's unit. Defaults to true.
    #[serde(default = "default_true")]
    pub unit: bool,
}

pub(crate) fn default_true() -> bool {
    true
}

impl RuntimeUiBindingDefinition {
    /// The exposure property this binding reads: its `source`, or the
    /// property its port readout is published to.
    pub fn source_key(&self) -> std::borrow::Cow<'_, str> {
        match &self.port {
            Some(port) => format!(
                "port:{}#{}:{}:{}",
                port.prim,
                port.name,
                port.decimals
                    .map_or_else(|| "-".to_owned(), |d| d.to_string()),
                port.unit
            )
            .into(),
            None => self.source.as_str().into(),
        }
    }

    /// The port readout this binding needs, published to `namespace`.
    pub fn port_readout(&self, namespace: &str) -> Option<lunco_exposure_core::PortReadoutRequest> {
        let port = self.port.as_ref()?;
        Some(lunco_exposure_core::PortReadoutRequest {
            namespace: namespace.to_owned(),
            property: self.source_key().into_owned(),
            prim: port.prim.clone(),
            port: port.name.clone(),
            decimals: port.decimals,
            unit: port.unit,
        })
    }
}

/// A binding names exactly one source: a namespace property or a port.
pub(crate) fn validate_binding_source(
    label: &str,
    binding: &RuntimeUiBindingDefinition,
) -> Result<(), String> {
    match &binding.port {
        None => require_non_empty(&format!("{label} source"), &binding.source),
        Some(_) if !binding.source.is_empty() => Err(format!(
            "{label} names both `source` `{}` and a `port`; keep one",
            binding.source
        )),
        Some(port) => {
            if !port.prim.starts_with('/') {
                return Err(format!(
                    "{label} port prim `{}` must be an absolute USD prim path",
                    port.prim
                ));
            }
            require_non_empty(&format!("{label} port name"), &port.name)
        }
    }
}

/// Twin-authored pages composed inside one persistent runtime UI surface.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiWorkspaceDefinition {
    /// HUI `id` of the authored node that receives the selected page template.
    pub host: String,
    /// The page selected when the configured selection is absent or invalid.
    pub default_page: String,
    /// Optional Twin text setting containing the one selected page id. When
    /// present, pages must not also declare per-page boolean settings.
    #[serde(default)]
    pub selection_setting: Option<String>,
    pub pages: Vec<RuntimeUiWorkspacePageDefinition>,
}

/// One Twin-authored page in a composed runtime workspace.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiWorkspacePageDefinition {
    pub id: String,
    pub label: String,
    pub template: String,
    pub stylesheet: String,
    pub namespace: String,
    /// Twin boolean setting that selects this page. Rhai remains the route policy owner.
    #[serde(default)]
    pub setting: Option<String>,
    #[serde(default)]
    pub setting_default: bool,
    #[serde(default)]
    pub bindings: HashMap<String, RuntimeUiBindingDefinition>,
    #[serde(default)]
    pub collections: Vec<RuntimeUiCollectionDefinition>,
    #[serde(default)]
    pub data_sources: Vec<RuntimeUiDataSourceDefinition>,
    #[serde(default)]
    pub dropdowns: Vec<RuntimeUiDropdownDefinition>,
}

/// Authored callback-to-command mapping. HUI knows only the callback name;
/// the runtime bridge emits the semantic action without a widget-specific Rust
/// registration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiActionDefinition {
    pub callback: String,
    pub action: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiCollectionDefinition {
    pub source: String,
    pub container: String,
    /// Draws the rows that have no template of their own in `row_templates`.
    pub template: String,
    /// The row field that chooses one of `row_templates`.
    #[serde(default)]
    pub template_field: Option<String>,
    /// Templates by the value of `template_field`, for a list of unlike rows.
    #[serde(default)]
    pub row_templates: BTreeMap<String, String>,
    pub key: String,
    /// Row fields explicitly admitted to Flair's CSS custom-property stream.
    #[serde(default)]
    pub css: Vec<String>,
    /// Optional authored vertical scrollbar track id, sharing this collection's scroll position.
    #[serde(default)]
    pub scrollbar: Option<String>,
    /// Usual height of a row in logical pixels. Given, only the rows near the
    /// view of the enclosing scroll area are built.
    #[serde(default)]
    pub row_height: Option<f32>,
}

impl RuntimeUiCollectionDefinition {
    /// Every template path of the collection.
    pub(crate) fn templates_mut(&mut self) -> impl Iterator<Item = &mut String> {
        std::iter::once(&mut self.template).chain(self.row_templates.values_mut())
    }

    fn check_templates(&self) -> Result<(), String> {
        require_asset_path("collection template", &self.template)?;
        if self
            .row_height
            .is_some_and(|height| !height.is_finite() || height <= 0.0)
        {
            return Err(format!(
                "collection `{}` needs a `row_height` above zero",
                self.source
            ));
        }
        for (value, template) in &self.row_templates {
            require_non_empty("collection row_templates value", value)?;
            require_asset_path("collection row template", template)?;
        }
        if self.template_field.is_some() == self.row_templates.is_empty() {
            return Err(format!(
                "collection `{}` needs both `template_field` and `row_templates`, or neither",
                self.source
            ));
        }
        match &self.template_field {
            Some(field) => require_non_empty("collection template_field", field),
            None => Ok(()),
        }
    }
}

/// An authored data source consumed by a generic runtime control such as a
/// searchable dropdown. Collection sources are data sources too, with their
/// retained HUI host declared separately by `collections`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiDataSourceDefinition {
    pub source: String,
    pub key: String,
}

/// A chart of recent signal history, drawn by `<chart tag:ui_chart="id">`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiChartDefinition {
    pub id: String,
    /// Seconds of simulation time shown, ending at the newest sample. Omitted,
    /// the chart shows everything that was recorded.
    #[serde(default)]
    pub window_s: Option<f64>,
    /// Up to sixteen series; they share the chart's unit.
    #[serde(default)]
    pub series: Vec<RuntimeUiChartSeriesDefinition>,
    /// A horizontal line at a fixed value, in the series' unit.
    #[serde(default)]
    pub reference: Option<RuntimeUiChartReference>,
    /// Telemetry event names drawn as vertical markers when they occur.
    #[serde(default)]
    pub markers: Vec<String>,
    /// Fixed axis limits; omitted limits follow the visible data.
    #[serde(default)]
    pub y_min: Option<f64>,
    #[serde(default)]
    pub y_max: Option<f64>,
    /// The user can zoom and pan through the history and read values at the
    /// pointer.
    #[serde(default)]
    pub interactive: bool,
    /// Signals can be dropped on the chart and removed again. Such a chart may
    /// start without series.
    #[serde(default)]
    pub accepts_signals: bool,
    /// Charts of a surface that name the same axis show the same time span and
    /// cursor.
    #[serde(default)]
    pub time_axis: Option<String>,
    /// Values the axis always includes, so that a steady signal does not fill
    /// the plot with its noise.
    #[serde(default)]
    pub y_include: Option<[f64; 2]>,
    /// A logarithmic value axis. Values up to zero are gaps.
    #[serde(default)]
    pub log_y: bool,
    /// Draw the values in another unit than the recorded one.
    #[serde(default)]
    pub unit: Option<RuntimeUiChartUnit>,
    /// Line width in logical pixels.
    #[serde(default)]
    pub line_width: Option<f32>,
    /// Write the newest value of a single line in the plot.
    #[serde(default)]
    pub show_latest: bool,
    /// The signal along the horizontal axis instead of time, which only a chart
    /// of [`RuntimeUiCharts`] can have. Such a chart does not zoom.
    #[serde(skip)]
    pub x: Option<RuntimeUiChartSeriesDefinition>,
    /// Series in different units are drawn on one axis without a unit.
    #[serde(skip)]
    pub mixed_units: bool,
    /// A time to mark with a vertical line.
    #[serde(skip)]
    pub picked: Option<f64>,
}

/// A unit to draw a chart in: a recorded `v` is drawn as `v * scale + offset`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiChartUnit {
    pub symbol: String,
    pub scale: f64,
    #[serde(default)]
    pub offset: f64,
}

/// One charted signal: the prim that records it and its signal path.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiChartSeriesDefinition {
    pub prim: String,
    pub signal: String,
    pub label: String,
    /// Theme colour: `accent`, `ok`, `caution`, `danger`, `text` or `muted`.
    /// Omitted, series take `accent`, `ok`, `caution` and `danger` in order,
    /// then the theme's plot colours.
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub dashed: bool,
    /// A colour the user chose, before `color`.
    #[serde(skip)]
    pub rgb: Option<[u8; 3]>,
    /// The line ends at its newest sample instead of holding it.
    #[serde(skip)]
    pub ends: bool,
}

/// A table of one data source's rows, drawn by `<table tag:ui_table="id">`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiTableDefinition {
    pub id: String,
    /// One of the surface's `data_sources`.
    pub source: String,
    pub columns: Vec<RuntimeUiTableColumn>,
    /// Text shown while the source has no rows.
    pub empty: String,
    /// Action emitted when a row is pressed or activated from the keyboard,
    /// with the row's `key` and the table id as parameters.
    #[serde(default)]
    pub row_action: Option<String>,
    /// Row field whose value `v` gives the row the class `table-row-v`.
    #[serde(default)]
    pub row_class: Option<String>,
    /// Keep the last row in view while rows are added, until the user scrolls
    /// away from it.
    #[serde(default)]
    pub follow_end: bool,
    /// Makes the rows a tree; see the module of `<table>` trees.
    #[serde(default)]
    pub tree: Option<RuntimeUiTreeDefinition>,
    /// A data source of fresh values for the rows in view: a row of it has the
    /// `key` of a row of `source` and the column fields it replaces.
    #[serde(default)]
    pub live: Option<String>,
}

/// What a table with tree rows reads besides its rows.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiTreeDefinition {
    /// The data source whose rows' `key` names the selected rows, the one chosen
    /// last at the end.
    pub selected: String,
    /// The data source of the menu items. An item has `key`, `label` and
    /// `list`; a row's `menu` names its list.
    #[serde(default)]
    pub menus: Option<String>,
}

/// One table column: the row field it shows and its header.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiTableColumn {
    pub field: String,
    pub header: String,
    /// `px`, `rem` or `%`; omitted columns share the remaining width. The last
    /// column may be `fit`: its texts are never cut and the table scrolls
    /// sideways to the end of the longest one.
    #[serde(default)]
    pub width: Option<String>,
    /// `start` (default), `center` or `end`.
    #[serde(default)]
    pub align: Option<String>,
}

/// A node-and-wire diagram, drawn by `<diagram tag:ui_diagram="id">`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiDiagramDefinition {
    pub id: String,
    /// The data source of the nodes. A row has `kind`, `x` and `y` (the
    /// node's top left corner) and the fields its kind's template shows. It may
    /// have its own `width` and `height`, the name of a `picture`, and the key
    /// of another node that moves it along as `carried_by`.
    pub nodes: String,
    /// The data source of the wires. A row has `from` and `to`, each
    /// `<node key>.<port id>`, and may have a `color`, `arrow` = `true`,
    /// `route` = `direct`, a `label`, the `points` it bends at as `x,y x,y`, a
    /// `width` relative to the others, and `smooth` = `true`. Between two node
    /// keys it is a dashed link that cannot be selected.
    pub wires: String,
    /// The data source of ports that belong to one node, in addition to its
    /// kind's. A row has `node`, `port` (unique in the node), `x` and `y` from
    /// the node's corner, and may have a `label`, a `color` and a `shape`:
    /// `dot`, `diamond` or `none`. While a wire is drawn, the ports marked are
    /// those that share a word between `gives` of one end and `takes` of the
    /// other.
    #[serde(default)]
    pub ports: Option<String>,
    /// The data source of texts on wires, by the wire's key: `text`, and
    /// `active` = `true` for the class `active`. It replaces the wire's
    /// `label` and may change often without the diagram being laid out again.
    /// `flow` = `forward` or `back` shows something moving along the wire.
    #[serde(default)]
    pub labels: Option<String>,
    /// The kinds of node, by the name a node row's `kind` gives.
    pub kinds: BTreeMap<String, RuntimeUiDiagramKind>,
    /// Action emitted when the user moves nodes, connects ports or deletes the
    /// selection. Without it the diagram is read-only.
    #[serde(default)]
    pub edit_action: Option<String>,
    /// Action emitted when the selection changes.
    #[serde(default)]
    pub select_action: Option<String>,
    /// Action emitted for a double click on a node.
    #[serde(default)]
    pub open_action: Option<String>,
    #[serde(default)]
    pub menu: Option<RuntimeUiDiagramMenu>,
    /// Emphasize the wires at the selected node or port.
    #[serde(default)]
    pub trace: bool,
    /// The wires run left to right, and those that run back pass above the
    /// nodes.
    #[serde(default)]
    pub feedback_over_nodes: bool,
    /// The user bends wires: an edit `bend`. Not with `feedback_over_nodes`.
    #[serde(default)]
    pub bends: bool,
    /// Length of the first and last piece of a wire without `points`, in diagram
    /// units.
    #[serde(default = "default_diagram_wire_stub")]
    pub wire_stub: f64,
    /// The largest zoom, in logical pixels per diagram unit.
    #[serde(default = "default_diagram_zoom_max")]
    pub zoom_max: f64,
}

fn default_diagram_wire_stub() -> f64 {
    18.0
}

fn default_diagram_zoom_max() -> f64 {
    20.0
}

/// How the nodes of one kind look, in diagram units: logical pixels at zoom 1,
/// from the node's top left corner.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiDiagramKind {
    pub width: f64,
    pub height: f64,
    /// HTML shown inside the node, with the row's fields as properties.
    #[serde(default)]
    pub template: Option<String>,
    /// Vector shapes drawn over the HTML, in order.
    #[serde(default)]
    pub icon: Vec<RuntimeUiDiagramShape>,
    #[serde(default)]
    pub ports: Vec<RuntimeUiDiagramPort>,
    /// Where the picture a row names is drawn: `[x, y, width, height]`. Without
    /// it, a picture keeps its size and starts at the node's corner. The
    /// application's owners provide the pictures.
    #[serde(default)]
    pub picture: Option<[f64; 4]>,
    /// Row fields the stylesheet reads as `var(--ui-<field>)`.
    #[serde(default)]
    pub css: Vec<String>,
    /// Row field with the colour, as `#rrggbb`, of the plain box that stands for
    /// the node where its HTML and icon could not be read. These are then built
    /// only near the view, which a kind with hundreds of nodes needs.
    #[serde(default)]
    pub far: Option<String>,
    /// Draw the node under the wires, as a frame around others.
    #[serde(default)]
    pub behind: bool,
    /// The user cannot select or move the node: only its picture is seen.
    #[serde(default)]
    pub inert: bool,
    /// The user sizes the node by its lower right corner: an edit `resize`.
    #[serde(default)]
    pub resizable: bool,
}

/// A point of a node where wires connect.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiDiagramPort {
    pub id: String,
    pub x: f64,
    pub y: f64,
}

/// One vector shape of an icon. Colours are theme colours: `accent`, `ok`,
/// `caution`, `danger`, `text`, `muted`, `input`, `output`, `signal`, `physical`
/// or `mechanical`; an omitted colour is not drawn.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiDiagramShape {
    pub outline: RuntimeUiDiagramOutline,
    #[serde(default)]
    pub fill: Option<String>,
    #[serde(default)]
    pub stroke: Option<String>,
    #[serde(default = "default_diagram_stroke_width")]
    pub stroke_width: f64,
}

fn default_diagram_stroke_width() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeUiDiagramOutline {
    /// An open line through the points.
    Line(Vec<[f64; 2]>),
    /// A closed polygon.
    Polygon(Vec<[f64; 2]>),
    /// `[x, y, width, height]`.
    Box([f64; 4]),
    /// The box around it: `[x, y, width, height]`.
    Ellipse([f64; 4]),
}

/// The context menus of a diagram: a data source of `key` and `label` rows for
/// each thing the user can open one on. Without a source there is no menu.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiDiagramMenu {
    /// Action emitted when an item is chosen.
    pub action: String,
    #[serde(default)]
    pub node: Option<String>,
    #[serde(default)]
    pub wire: Option<String>,
    #[serde(default)]
    pub canvas: Option<String>,
}

/// A labelled horizontal reference line.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiChartReference {
    pub value: f64,
    pub label: String,
}

/// Generic dropdown mechanics for an authored runtime surface.
///
/// `width_source` and `max_height_source` name text or numeric exposure
/// properties; `width_px` and `max_height_px` provide fixed logical pixels.
/// Rhai can size a dropdown without a camera-specific branch. The HTML surface
/// may bind the same properties to CSS custom properties for trigger styling.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeUiDropdownDefinition {
    pub id: String,
    pub trigger_action: String,
    pub source: String,
    pub key: String,
    pub label: String,
    pub action: String,
    #[serde(default)]
    pub width_source: Option<String>,
    #[serde(default)]
    pub width_px: Option<f32>,
    #[serde(default)]
    pub max_height_source: Option<String>,
    #[serde(default)]
    pub max_height_px: Option<f32>,
    #[serde(default)]
    pub selected_source: Option<String>,
    /// Optional record field for group headings in authored row order.
    #[serde(default)]
    pub group: Option<String>,
    /// Enables a local text filter over row labels, keys and groups.
    #[serde(default)]
    pub search_hint: Option<String>,
    /// Option record fields copied into the selected semantic action map.
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeUiPlacementDefinition {
    Viewport,
    /// The surface is a dock panel of its own: its id is the panel id and its
    /// title the tab title.
    Panel {
        /// Home slot, named as in perspective policies.
        slot: PanelSlot,
        /// View-menu group.
        #[serde(default)]
        group: PanelMenuGroup,
        /// Perspective that shows the panel without a policy placing it.
        #[serde(default)]
        perspective: Option<String>,
        #[serde(default = "default_panel_closable")]
        closable: bool,
        #[serde(default)]
        inset: f32,
    },
    /// Cover the body of a panel that another owner registers.
    DockPanel {
        panel: PanelId,
        #[serde(default)]
        inset: f32,
    },
    Window {
        anchor: RuntimeUiWindowAnchor,
        #[serde(default)]
        region: RuntimeUiWindowRegion,
        #[serde(default)]
        offset: [f32; 2],
        width: f32,
        height: f32,
        /// The window is as tall as its content, and at most `height`.
        #[serde(default)]
        fit_content: bool,
    },
}

pub(crate) fn default_panel_closable() -> bool {
    true
}

/// Logical region in which an authored window is anchored and constrained.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeUiWindowRegion {
    /// The full application render target.
    #[default]
    Application,
    /// The measured main scene leaf, or the full target in a scene-only layout.
    SceneViewport,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeUiWindowAnchor {
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl RuntimeUiManifest {
    pub(crate) fn apply_workspace_layer(&mut self, layer: &Self) -> Result<(), String> {
        if layer.mode == RuntimeUiMode::Replace {
            self.set_aside(&layer.keep)?;
        } else if let Some(id) = layer.keep.first() {
            return Err(format!(
                "Twin runtime UI manifest keeps '{id}', which needs \"mode\": \"replace\""
            ));
        }
        self.mode = layer.mode;
        self.place_essential(&layer.place)?;
        for surface in &layer.surfaces {
            if surface.owner.is_application() || surface.built_in_hud || surface.essential {
                return Err(format!(
                    "Twin runtime UI surface '{}' cannot declare application or system ownership, built-in HUD membership or `essential`",
                    surface.id
                ));
            }
            if self.surfaces.iter().any(|existing| {
                existing.owner.is_application()
                    && (existing.id == surface.id || existing.namespace == surface.namespace)
            }) {
                return Err(format!(
                    "Twin runtime UI surface '{}' conflicts with an application surface",
                    surface.id
                ));
            }
            if let Some(action) = surface.actions.iter().find(|action| {
                self.surfaces
                    .iter()
                    .filter(|existing| existing.owner.is_application())
                    .flat_map(|existing| &existing.actions)
                    .any(|existing| existing.callback == action.callback)
            }) {
                return Err(format!(
                    "Twin runtime UI surface '{}' cannot redefine the application callback '{}'",
                    surface.id, action.callback
                ));
            }
            let mut surface = surface.clone();
            surface.twin_authored = true;
            if let Some(existing) = self.surfaces.iter_mut().find(|s| s.id == surface.id) {
                let built_in = existing.built_in_hud;
                *existing = surface;
                existing.built_in_hud = built_in;
            } else {
                self.surfaces.push(surface);
            }
        }
        self.validate()
    }

    /// Move what the user must not miss to where the Twin has room for it. It stays
    /// large enough to read, and the renderer keeps it inside the window.
    fn place_essential(
        &mut self,
        place: &BTreeMap<String, RuntimeUiPlacementDefinition>,
    ) -> Result<(), String> {
        for (id, placement) in place {
            let Some(surface) = self
                .surfaces
                .iter_mut()
                .find(|surface| surface.id == *id && surface.essential)
            else {
                return Err(format!(
                    "Twin runtime UI manifest places '{id}', which is no `essential` built-in surface"
                ));
            };
            let RuntimeUiPlacementDefinition::Window { width, height, .. } = placement else {
                return Err(format!(
                    "Twin runtime UI manifest must place '{id}' with \"mode\": \"window\""
                ));
            };
            let [least_width, least_height] = LEAST_ESSENTIAL_SIZE;
            if *width < least_width || *height < least_height {
                return Err(format!(
                    "Twin runtime UI manifest places '{id}' in less than {least_width} x {least_height} pixels, too small to read"
                ));
            }
            surface.placement = placement.clone();
        }
        Ok(())
    }

    /// Hide the application's interface for a Twin that brings its own. The system
    /// layer, dialogs and essential surfaces stay, and so do dock panels, which
    /// show only where a layout places them.
    fn set_aside(&mut self, keep: &[String]) -> Result<(), String> {
        for id in keep {
            if !self.surfaces.iter().any(|surface| surface.id == *id) {
                return Err(format!(
                    "Twin runtime UI manifest keeps '{id}', which is no built-in surface"
                ));
            }
        }
        for surface in &mut self.surfaces {
            surface.replaced = surface.owner != RuntimeUiSurfaceOwner::System
                && !surface.modal
                && !surface.essential
                && !keep.contains(&surface.id)
                && matches!(
                    surface.placement,
                    RuntimeUiPlacementDefinition::Window { .. }
                        | RuntimeUiPlacementDefinition::Viewport
                );
        }
        Ok(())
    }

    pub(crate) fn dropdown_key_for_action(
        &self,
        action: &str,
        owner: RuntimeUiSurfaceOwner,
    ) -> Option<String> {
        self.surfaces
            .iter()
            .filter(|surface| surface.owner == owner)
            .find_map(|surface| {
                surface
                    .dropdowns
                    .iter()
                    .find(|dropdown| dropdown.trigger_action == action)
                    .map(|dropdown| runtime_ui_dropdown_key(&surface.id, &dropdown.id))
                    .or_else(|| {
                        surface.workspace.as_ref().and_then(|workspace| {
                            workspace.pages.iter().find_map(|page| {
                                page.dropdowns
                                    .iter()
                                    .find(|dropdown| dropdown.trigger_action == action)
                                    .map(|dropdown| {
                                        runtime_ui_workspace_dropdown_key(
                                            &surface.id,
                                            &page.id,
                                            &dropdown.id,
                                        )
                                    })
                            })
                        })
                    })
            })
    }

    pub fn dropdown_for_key(
        &self,
        key: &str,
    ) -> Option<(&RuntimeUiSurfaceDefinition, &RuntimeUiDropdownDefinition)> {
        self.surfaces.iter().find_map(|surface| {
            surface
                .dropdowns
                .iter()
                .find_map(|dropdown| {
                    (runtime_ui_dropdown_key(&surface.id, &dropdown.id) == key)
                        .then_some((surface, dropdown))
                })
                .or_else(|| {
                    surface.workspace.as_ref().and_then(|workspace| {
                        workspace.pages.iter().find_map(|page| {
                            page.dropdowns.iter().find_map(|dropdown| {
                                (runtime_ui_workspace_dropdown_key(
                                    &surface.id,
                                    &page.id,
                                    &dropdown.id,
                                ) == key)
                                    .then_some((surface, dropdown))
                            })
                        })
                    })
                })
        })
    }

    /// Validate the authored runtime UI contract before it reaches HUI or the
    /// semantic action bridge. Invalid manifests are rejected as data errors,
    /// so a typo cannot silently create an inert or globally overwritten UI.
    pub(crate) fn validate(&self) -> Result<(), String> {
        let mut ids = HashSet::new();
        let mut namespaces = HashSet::new();
        let mut callbacks = HashSet::new();
        let mut dropdown_triggers = HashSet::new();

        for surface in &self.surfaces {
            require_non_empty("surface id", &surface.id)?;
            if let Some(title) = &surface.title {
                require_non_empty("surface title", title)?;
            }
            require_non_empty("surface namespace", &surface.namespace)?;
            require_asset_path("surface template", &surface.template)?;
            require_asset_path("surface stylesheet", &surface.stylesheet)?;
            if !ids.insert(surface.id.as_str()) {
                return Err(format!("duplicate runtime UI surface id `{}`", surface.id));
            }
            if !namespaces.insert(surface.namespace.as_str()) {
                return Err(format!(
                    "duplicate runtime UI namespace `{}`",
                    surface.namespace
                ));
            }
            if let Some(workspace) = &surface.workspace {
                if !surface.bindings.is_empty()
                    || !surface.collections.is_empty()
                    || !surface.data_sources.is_empty()
                    || !surface.dropdowns.is_empty()
                    || !surface.charts.is_empty()
                    || !surface.tables.is_empty()
                    || !surface.diagrams.is_empty()
                {
                    return Err(format!(
                        "workspace `{}` must declare bindings, collections, data sources, and dropdowns on its pages; charts, tables and diagrams belong to a surface without a workspace",
                        surface.id
                    ));
                }
                require_non_empty("workspace page host", &workspace.host)?;
                require_non_empty("workspace default page", &workspace.default_page)?;
                if let Some(setting) = &workspace.selection_setting {
                    if surface.owner.is_application() {
                        return Err(format!(
                            "application workspace `{}` cannot bind Twin page settings",
                            surface.id
                        ));
                    }
                    lunco_twin::TwinManifest::validate_setting_key(setting)?;
                    if workspace
                        .pages
                        .iter()
                        .any(|page| page.setting.is_some() || page.setting_default)
                    {
                        return Err(format!(
                            "workspace `{}` cannot combine a selection setting with per-page settings",
                            surface.id
                        ));
                    }
                }
                if workspace.pages.len() < 2 || workspace.pages.len() > 64 {
                    return Err(format!(
                        "runtime UI workspace `{}` must declare 2–64 pages",
                        surface.id
                    ));
                }
                let mut page_ids = HashSet::new();
                let mut page_namespaces = HashSet::new();
                let mut page_settings = HashSet::new();
                let mut default_found = false;
                let mut default_setting_count = 0usize;
                for page in &workspace.pages {
                    require_non_empty("workspace page id", &page.id)?;
                    require_non_empty("workspace page label", &page.label)?;
                    require_asset_path("workspace page template", &page.template)?;
                    require_asset_path("workspace page stylesheet", &page.stylesheet)?;
                    require_non_empty("workspace page namespace", &page.namespace)?;
                    if !page_ids.insert(page.id.as_str()) {
                        return Err(format!(
                            "duplicate workspace page id `{}` on `{}`",
                            page.id, surface.id
                        ));
                    }
                    if !page_namespaces.insert(page.namespace.as_str())
                        || !namespaces.insert(page.namespace.as_str())
                    {
                        return Err(format!(
                            "duplicate runtime UI namespace `{}`",
                            page.namespace
                        ));
                    }
                    if page.id == workspace.default_page {
                        default_found = true;
                    }
                    if let Some(setting) = &page.setting {
                        if surface.owner.is_application() {
                            return Err(format!(
                                "application workspace `{}` cannot bind Twin page settings",
                                surface.id
                            ));
                        }
                        lunco_twin::TwinManifest::validate_setting_key(setting)?;
                        if !page_settings.insert(setting.as_str()) {
                            return Err(format!(
                                "workspace `{}` repeats page setting `{setting}`",
                                surface.id
                            ));
                        }
                    }
                    if page.setting_default {
                        default_setting_count += 1;
                    }
                    for (target, binding) in &page.bindings {
                        require_non_empty("workspace page binding target", target)?;
                        validate_binding_source("workspace page binding", binding)?;
                        for (source_value, rendered_value) in &binding.map {
                            require_non_empty("workspace page binding map key", source_value)?;
                            require_non_empty("workspace page binding map value", rendered_value)?;
                        }
                    }
                    let mut sources = HashSet::new();
                    let mut hosts = HashSet::new();
                    for collection in &page.collections {
                        require_non_empty("workspace collection source", &collection.source)?;
                        require_non_empty("workspace collection container", &collection.container)?;
                        collection.check_templates()?;
                        require_non_empty("workspace collection key", &collection.key)?;
                        if let Some(scrollbar) = &collection.scrollbar {
                            require_non_empty("workspace collection scrollbar", scrollbar)?;
                        }
                        if !sources.insert(collection.source.as_str()) {
                            return Err(format!(
                                "duplicate workspace collection source `{}` on page `{}`",
                                collection.source, page.id
                            ));
                        }
                        if !hosts.insert(collection.container.as_str()) {
                            return Err(format!(
                                "duplicate workspace collection host `{}` on page `{}`",
                                collection.container, page.id
                            ));
                        }
                    }
                    for data_source in &page.data_sources {
                        require_non_empty("workspace data source", &data_source.source)?;
                        require_non_empty("workspace data source key", &data_source.key)?;
                        if !sources.insert(data_source.source.as_str()) {
                            return Err(format!(
                                "duplicate workspace data source `{}` on page `{}`",
                                data_source.source, page.id
                            ));
                        }
                    }
                    let mut dropdown_ids = HashSet::new();
                    let mut dropdown_sources = HashSet::new();
                    for dropdown in &page.dropdowns {
                        for (label, value) in [
                            ("workspace dropdown id", &dropdown.id),
                            (
                                "workspace dropdown trigger action",
                                &dropdown.trigger_action,
                            ),
                            ("workspace dropdown source", &dropdown.source),
                            ("workspace dropdown key", &dropdown.key),
                            ("workspace dropdown label", &dropdown.label),
                            ("workspace dropdown action", &dropdown.action),
                        ] {
                            require_non_empty(label, value)?;
                        }
                        validate_dropdown_dimension(
                            "workspace dropdown width",
                            dropdown.width_source.as_deref(),
                            dropdown.width_px,
                        )?;
                        validate_dropdown_dimension(
                            "workspace dropdown maximum height",
                            dropdown.max_height_source.as_deref(),
                            dropdown.max_height_px,
                        )?;
                        validate_dropdown_parameters(&dropdown.parameters)?;
                        if !dropdown_ids.insert(dropdown.id.as_str()) {
                            return Err(format!(
                                "duplicate workspace dropdown id `{}` on page `{}`",
                                dropdown.id, page.id
                            ));
                        }
                        if !dropdown_triggers.insert(dropdown.trigger_action.as_str()) {
                            return Err(format!(
                                "duplicate runtime UI dropdown trigger `{}`",
                                dropdown.trigger_action
                            ));
                        }
                        if !dropdown_sources.insert(dropdown.source.as_str()) {
                            return Err(format!(
                                "duplicate workspace dropdown source `{}` on page `{}`",
                                dropdown.source, page.id
                            ));
                        }
                        if let Some(selected_source) = &dropdown.selected_source {
                            require_non_empty(
                                "workspace dropdown selected source",
                                selected_source,
                            )?;
                        }
                    }
                }
                if !default_found {
                    return Err(format!(
                        "workspace `{}` default page `{}` is not declared",
                        surface.id, workspace.default_page
                    ));
                }
                if default_setting_count > 1 {
                    return Err(format!(
                        "workspace `{}` may have at most one page setting that defaults on",
                        surface.id
                    ));
                }
            }
            if let Some(perspective) = &surface.visible_in_perspective {
                perspective.validates()?;
            }
            if let Some(scenes) = &surface.expected_in_scenes {
                if scenes.is_empty() || scenes.len() > 32 {
                    return Err(format!(
                        "surface `{}` expected_in_scenes must contain 1–32 scene patterns",
                        surface.id
                    ));
                }
                for scene in scenes {
                    require_non_empty("expected_in_scenes", scene)?;
                }
            }
            if let Some(gate) = &surface.gate {
                require_non_empty("surface gate", gate)?;
            }
            if let Some(setting) = &surface.setting {
                if surface.owner.is_application() {
                    return Err(format!(
                        "application surface '{}' cannot bind a Twin setting",
                        surface.id
                    ));
                }
                lunco_twin::TwinManifest::validate_setting_key(setting)?;
            }
            if surface.draggable
                && !matches!(
                    surface.placement,
                    RuntimeUiPlacementDefinition::Window { .. }
                )
            {
                return Err(format!(
                    "draggable runtime UI surface `{}` must use window placement",
                    surface.id
                ));
            }
            if surface.resizable
                && !matches!(
                    surface.placement,
                    RuntimeUiPlacementDefinition::Window { .. }
                )
            {
                return Err(format!(
                    "resizable runtime UI surface `{}` must use window placement",
                    surface.id
                ));
            }
            if surface.resizable
                && matches!(
                    surface.placement,
                    RuntimeUiPlacementDefinition::Window {
                        fit_content: true,
                        ..
                    }
                )
            {
                return Err(format!(
                    "runtime UI surface `{}` fits its content, so it cannot be resizable",
                    surface.id
                ));
            }
            if surface.resize_min_size.is_some() && !surface.resizable {
                return Err(format!(
                    "runtime UI surface `{}` declares resize_min_size without resizable",
                    surface.id
                ));
            }
            if surface.resizable {
                let minimum = surface.resize_min_size.unwrap_or([320.0, 200.0]);
                if minimum
                    .iter()
                    .any(|value| !value.is_finite() || *value <= 0.0)
                {
                    return Err(format!(
                        "runtime UI surface `{}` resize_min_size must be finite and positive",
                        surface.id
                    ));
                }
                if let RuntimeUiPlacementDefinition::Window { width, height, .. } =
                    &surface.placement
                {
                    if minimum[0] > *width || minimum[1] > *height {
                        return Err(format!(
                            "runtime UI surface `{}` resize_min_size cannot exceed its authored size",
                            surface.id
                        ));
                    }
                }
            }
            // Nothing outside the layer may decide whether or where it shows.
            if surface.owner == RuntimeUiSurfaceOwner::System
                && (surface.workspace.is_some()
                    || surface.gate.is_some()
                    || surface.interface.is_some()
                    || surface.visible_in_perspective.is_some()
                    || matches!(
                        surface.placement,
                        RuntimeUiPlacementDefinition::DockPanel { .. }
                            | RuntimeUiPlacementDefinition::Panel { .. }
                    ))
            {
                return Err(format!(
                    "system runtime UI surface `{}` cannot have pages, a gate, an interface, a perspective or a dock placement",
                    surface.id
                ));
            }
            if surface.modal && !surface.interactive {
                return Err(format!(
                    "modal runtime UI surface `{}` must be interactive",
                    surface.id
                ));
            }
            if surface.modal
                && !matches!(&surface.placement, RuntimeUiPlacementDefinition::Viewport)
            {
                return Err(format!(
                    "modal runtime UI surface `{}` must use viewport placement",
                    surface.id
                ));
            }
            if let Some(action) = &surface.dismiss_action {
                require_non_empty("modal dismiss action", action)?;
            }
            validate_placement(&surface.placement)?;
            dock_panels::validate(surface)?;
            surface_instances::validate(surface)?;

            for (target, binding) in &surface.bindings {
                require_non_empty("binding target", target)?;
                validate_binding_source("binding", binding)?;
                for (source_value, rendered_value) in &binding.map {
                    require_non_empty("binding map key", source_value)?;
                    require_non_empty("binding map value", rendered_value)?;
                }
            }
            let mut sources = HashSet::new();
            let mut collection_hosts = HashSet::new();
            for collection in &surface.collections {
                require_non_empty("collection source", &collection.source)?;
                require_non_empty("collection container", &collection.container)?;
                require_non_empty("collection template", &collection.template)?;
                require_non_empty("collection key", &collection.key)?;
                collection.check_templates()?;
                if let Some(scrollbar) = &collection.scrollbar {
                    require_non_empty("collection scrollbar", scrollbar)?;
                }
                if !sources.insert(collection.source.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI collection source `{}` on `{}`",
                        collection.source, surface.id
                    ));
                }
                if !collection_hosts.insert(collection.container.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI collection container `{}` on `{}`",
                        collection.container, surface.id
                    ));
                }
            }
            for data_source in &surface.data_sources {
                require_non_empty("data source", &data_source.source)?;
                require_non_empty("data source key", &data_source.key)?;
                if !sources.insert(data_source.source.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI data source `{}` on `{}`",
                        data_source.source, surface.id
                    ));
                }
            }
            chart::validate_charts(&surface.id, surface.interactive, &surface.charts)?;
            table::validate_tables(surface)?;
            diagram::validate_diagrams(surface)?;
            let mut dropdown_ids = HashSet::new();
            let mut dropdown_sources = HashSet::new();
            for dropdown in &surface.dropdowns {
                require_non_empty("dropdown id", &dropdown.id)?;
                require_non_empty("dropdown trigger action", &dropdown.trigger_action)?;
                require_non_empty("dropdown source", &dropdown.source)?;
                require_non_empty("dropdown key", &dropdown.key)?;
                require_non_empty("dropdown label", &dropdown.label)?;
                require_non_empty("dropdown action", &dropdown.action)?;
                validate_dropdown_dimension(
                    "dropdown width",
                    dropdown.width_source.as_deref(),
                    dropdown.width_px,
                )?;
                validate_dropdown_dimension(
                    "dropdown maximum height",
                    dropdown.max_height_source.as_deref(),
                    dropdown.max_height_px,
                )?;
                validate_dropdown_parameters(&dropdown.parameters)?;
                if !dropdown_ids.insert(dropdown.id.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI dropdown id `{}` on `{}`",
                        dropdown.id, surface.id
                    ));
                }
                if !dropdown_triggers.insert(dropdown.trigger_action.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI dropdown trigger `{}` on `{}`",
                        dropdown.trigger_action, surface.id
                    ));
                }
                if !dropdown_sources.insert(dropdown.source.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI dropdown source `{}` on `{}`",
                        dropdown.source, surface.id
                    ));
                }
                if let Some(selected_source) = &dropdown.selected_source {
                    require_non_empty("dropdown selected source", selected_source)?;
                }
            }
            for action in &surface.actions {
                require_non_empty("action callback", &action.callback)?;
                require_non_empty("action name", &action.action)?;
                if action.callback == DYNAMIC_ACTION_CALLBACK {
                    return Err(format!(
                        "runtime UI callback '{}' is reserved",
                        action.callback
                    ));
                }
                if !callbacks.insert(action.callback.as_str()) {
                    return Err(format!(
                        "duplicate runtime UI callback `{}`",
                        action.callback
                    ));
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn runtime_ui_dropdown_key(surface_id: &str, dropdown_id: &str) -> String {
    format!("{surface_id}::{dropdown_id}")
}

pub(crate) fn runtime_ui_workspace_dropdown_key(
    surface_id: &str,
    page_id: &str,
    dropdown_id: &str,
) -> String {
    format!("{surface_id}::{page_id}::{dropdown_id}")
}

pub(crate) fn validate_dropdown_dimension(
    label: &str,
    source: Option<&str>,
    pixels: Option<f32>,
) -> Result<(), String> {
    match (source, pixels) {
        (Some(source), None) => require_non_empty(label, source),
        (None, Some(pixels)) if pixels.is_finite() && pixels > 0.0 => Ok(()),
        (Some(_), Some(_)) => Err(format!(
            "{label} must use either an exposure source or a fixed pixel size"
        )),
        _ => Err(format!(
            "{label} must use an exposure source or a fixed positive pixel size"
        )),
    }
}

pub(crate) fn validate_dropdown_parameters(
    parameters: &BTreeMap<String, String>,
) -> Result<(), String> {
    for (name, field) in parameters {
        require_non_empty("dropdown action parameter", name)?;
        require_non_empty("dropdown option parameter field", field)?;
    }
    Ok(())
}

#[cfg(test)]
mod dropdown_dimension_tests {
    use super::validate_dropdown_dimension;

    #[test]
    fn dropdown_dimensions_use_one_finite_positive_source() {
        assert!(validate_dropdown_dimension("width", Some("popup_width"), None).is_ok());
        assert!(validate_dropdown_dimension("width", None, Some(360.0)).is_ok());
        assert!(validate_dropdown_dimension("width", None, None).is_err());
        assert!(validate_dropdown_dimension("width", Some("popup_width"), Some(360.0)).is_err());
        assert!(validate_dropdown_dimension("width", None, Some(0.0)).is_err());
        assert!(validate_dropdown_dimension("width", None, Some(f32::INFINITY)).is_err());
    }
}

pub(crate) fn require_non_empty(label: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        Err(format!("{label} must not be empty"))
    } else {
        Ok(())
    }
}

pub(crate) fn require_asset_path(label: &str, value: &str) -> Result<(), String> {
    require_non_empty(label, value)?;
    if lunco_assets_core::parse_lunco_uri(value).is_some()
        || lunco_assets_core::parse_twin_uri(value).is_some()
    {
        lunco_assets_core::asset_path::load_asset_path(value, None, None, None)
            .map_err(|error| format!("{label}: {error}"))?;
        return Ok(());
    }
    if lunco_assets_path::relative_path(value).is_none() {
        return Err(format!("{label} must be a relative asset path: `{value}`"));
    }
    Ok(())
}

pub(crate) fn validate_placement(placement: &RuntimeUiPlacementDefinition) -> Result<(), String> {
    match placement {
        RuntimeUiPlacementDefinition::Viewport => Ok(()),
        RuntimeUiPlacementDefinition::Panel { inset, .. }
        | RuntimeUiPlacementDefinition::DockPanel { inset, .. } => {
            if let RuntimeUiPlacementDefinition::DockPanel { panel, .. } = placement {
                require_non_empty("dock panel", panel.as_str())?;
            }
            if !inset.is_finite() || *inset < 0.0 {
                Err("dock panel inset must be finite and non-negative".to_string())
            } else {
                Ok(())
            }
        }
        RuntimeUiPlacementDefinition::Window {
            offset,
            width,
            height,
            ..
        } => {
            if offset.iter().any(|value| !value.is_finite()) {
                return Err("window offset must contain finite values".to_string());
            }
            if !width.is_finite() || *width <= 0.0 || !height.is_finite() || *height <= 0.0 {
                return Err("window width and height must be finite and positive".to_string());
            }
            Ok(())
        }
    }
}

/// Free-standing HUDs can be hidden without dismissing a modal or disabling
/// a docked workbench panel or an application-critical overlay.
pub(crate) fn default_user_dismissible() -> bool {
    true
}

/// Read one manifest file. Each surface remembers the file that declares it.
fn read_manifest_file(path: &str, source: &str) -> Result<RuntimeUiManifest, String> {
    let mut manifest = serde_json::from_str::<RuntimeUiManifest>(source)
        .map_err(|error| format!("{path}: invalid runtime UI manifest: {error}"))?;
    for surface in &mut manifest.surfaces {
        surface.source = path.to_owned();
    }
    Ok(manifest)
}

/// Parse a `runtime_ui` document that names no parts.
#[cfg(test)]
pub(crate) fn parse_runtime_ui_manifest(
    path: &str,
    source: &str,
) -> Result<RuntimeUiManifest, String> {
    parse_runtime_ui_manifest_parts(path, source, std::iter::empty())
}

/// Parse a declared `runtime_ui` document and the `parts` it names, each with
/// its path and its text or read error. The surfaces are checked as one list.
pub(crate) fn parse_runtime_ui_manifest_parts<'a>(
    path: &str,
    source: &str,
    parts: impl Iterator<Item = (&'a str, Result<&'a str, &'a str>)>,
) -> Result<RuntimeUiManifest, String> {
    let mut manifest = read_manifest_file(path, source)?;
    for (part_path, text) in parts {
        let text =
            text.map_err(|error| format!("{part_path}: the file cannot be read: {error}"))?;
        lunco_twin::DocumentRole::RuntimeUi.check_kind(part_path, text)?;
        let part = read_manifest_file(part_path, text)?;
        if !part.parts.is_empty() {
            return Err(format!("{part_path}: a part of {path} cannot name parts"));
        }
        manifest.surfaces.extend(part.surfaces);
    }
    manifest
        .validate()
        .map_err(|error| format!("{path}: {error}"))?;
    Ok(manifest)
}
