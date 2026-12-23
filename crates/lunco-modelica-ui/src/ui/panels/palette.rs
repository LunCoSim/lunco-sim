//! Data and commands of the Component Library panel: a search-first list of the
//! library components that can be inserted into a Modelica model.
//!
//! The panel is `assets/ui/component_palette.html`. [`publish_palette`] fills
//! its `modelica_component_palette` namespace while it is visible. Without a
//! search or a package the components are grouped by installed root and package;
//! otherwise they are one ranked list. The filters are the panel's form.
//!
//! [`AddLibraryComponent`] inserts a component into the active model.
//! [`DragLibraryComponent`] hands it to the diagram, which inserts it where the
//! pointer is released.

use std::collections::{BTreeMap, HashMap, HashSet};

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_modelica_index::index::ClassEntry;
use lunco_modelica_index::visual_diagram::{
    library_class_by_path, library_class_library, library_index_available,
};
use lunco_ui::RuntimeUiForms;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

use crate::ui::document_context::ModelicaDocuments;

/// Panel id, exposure namespace and form id.
const PALETTE: &str = "modelica_component_palette";

/// The key of a filter's first option.
const ALL: &str = "all";

/// Most components listed at once by a search or a package.
const MOST_LISTED: usize = 100;

/// The component being dragged to a diagram. A palette or library browser row sets
/// it; the diagram takes it on release and clears it, also after a miss.
#[derive(Resource, Default)]
pub struct ComponentDragPayload {
    pub def: Option<ClassEntry>,
}

/// Clear the palette drag payload after a canvas drop/miss.
#[derive(Event, Clone, Copy, Default)]
pub(crate) struct ClearComponentDragPayload;

pub(crate) fn on_clear_component_drag_payload(
    _trigger: On<ClearComponentDragPayload>,
    mut payload: ResMut<ComponentDragPayload>,
) {
    payload.def = None;
}

/// End a drag that no diagram took. An open diagram takes the component in the
/// frame of the release, so this waits one frame longer.
fn end_component_drag(
    buttons: Res<ButtonInput<MouseButton>>,
    mut payload: ResMut<ComponentDragPayload>,
    mut released: Local<bool>,
) {
    let idle = payload.def.is_some() && !buttons.pressed(MouseButton::Left);
    if idle && *released {
        payload.def = None;
    }
    *released = idle;
}

/// The groups the user opened.
#[derive(Resource, Default)]
struct PaletteGroups(HashSet<String>);

/// Open or close a group of the Component Library panel.
#[Command(default, window)]
pub struct TogglePaletteGroup {
    /// The group's row `key`.
    pub group: String,
}

/// Show all components in the Component Library panel again.
#[Command(default, window)]
pub struct ClearPaletteFilter {}

/// Insert a library component into the active Modelica model. Successive
/// components step across a grid. Refused without a writable model.
#[Command(default, window)]
pub struct AddLibraryComponent {
    /// Fully-qualified name of the component's class.
    pub class: String,
}

/// Start dragging a library component to a diagram, which inserts it where the
/// pointer is released. Refused without a writable model.
#[Command(default, window)]
pub struct DragLibraryComponent {
    /// Fully-qualified name of the component's class.
    pub class: String,
}

#[on_command(TogglePaletteGroup)]
fn on_toggle_palette_group(trigger: On<TogglePaletteGroup>, mut groups: ResMut<PaletteGroups>) {
    let group = &trigger.event().group;
    if !groups.0.remove(group) {
        groups.0.insert(group.clone());
    }
}

#[on_command(ClearPaletteFilter)]
fn on_clear_palette_filter(_trigger: On<ClearPaletteFilter>, mut forms: ResMut<RuntimeUiForms>) {
    forms.publish_application(
        PALETTE,
        [
            ("search", String::new()),
            ("library", ALL.to_owned()),
            ("package", ALL.to_owned()),
        ],
    );
}

#[on_command(AddLibraryComponent)]
fn on_add_library_component(
    trigger: On<AddLibraryComponent>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    documents: Res<ModelicaDocuments>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let document = InsertTarget::of(&workspace, &documents).writable()?;
    let def = component(&trigger.event().class)?;
    commands.queue(move |world: &mut World| place_component(world, &def, document));
    Ok(Ack::new(OpId::new()))
}

#[on_command(DragLibraryComponent)]
fn on_drag_library_component(
    trigger: On<DragLibraryComponent>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    documents: Res<ModelicaDocuments>,
    mut payload: ResMut<ComponentDragPayload>,
) -> Result<Ack, String> {
    InsertTarget::of(&workspace, &documents).writable()?;
    payload.def = Some(component(&trigger.event().class)?);
    Ok(Ack::new(OpId::new()))
}

register_commands!(
    on_toggle_palette_group,
    on_clear_palette_filter,
    on_add_library_component,
    on_drag_library_component
);

fn component(class: &str) -> Result<ClassEntry, String> {
    library_class_by_path(class)
        .filter(is_instantiable)
        .ok_or_else(|| format!("the installed libraries have no component `{class}`"))
}

/// Whether a component can be inserted into the active document.
#[derive(Clone, Copy, PartialEq)]
enum InsertTarget {
    NoModel,
    ReadOnly,
    Writable(lunco_doc::DocumentId),
}

impl InsertTarget {
    fn of(workspace: &lunco_workspace::WorkspaceResource, documents: &ModelicaDocuments) -> Self {
        let Some((document, host)) = workspace
            .active_document
            .and_then(|document| Some((document, documents.host(document)?)))
        else {
            return Self::NoModel;
        };
        let origin = host.document().origin();
        if origin.is_writable() || origin.is_untitled() {
            Self::Writable(document)
        } else {
            Self::ReadOnly
        }
    }

    fn writable(self) -> Result<lunco_doc::DocumentId, String> {
        match self {
            Self::Writable(document) => Ok(document),
            _ => Err(self.guidance().to_owned()),
        }
    }

    fn guidance(self) -> &'static str {
        match self {
            Self::NoModel => "Open or create a writable Modelica model to add components.",
            Self::ReadOnly => {
                "The active Modelica source is read-only. Duplicate it to add components."
            }
            Self::Writable(_) => "",
        }
    }
}

/// Should this entry be shown in the instantiable palette?
///
/// Two formal exclusions, both grounded in the Modelica language
/// (not in source library folder-naming conventions):
///
/// - **Connectors** are ports, not standalone components — dragging
///   one onto a canvas is a category error.
/// - **`partial` classes** can't be instantiated directly per
///   MLS §4.4; they only exist to be inherited via `extends`. This
///   replaces the old `.Interfaces.` path heuristic.
///
/// `.Internal.` (library-private convention) is not filtered — it's
/// source library author lore with no formal language marker, and users with a
/// search box don't typically hit them by accident.
fn is_instantiable(c: &ClassEntry) -> bool {
    if c.partial {
        return false;
    }
    !matches!(
        c.kind,
        lunco_modelica_index::index::ClassKind::Connector
            | lunco_modelica_index::index::ClassKind::ExpandableConnector
    )
}

/// The instantiable classes by library and package. The installed class index is
/// immutable during a session, so they are grouped and counted once.
struct PaletteCatalog {
    /// Installed source roots, sorted for stable filters.
    libraries: Vec<String>,
    /// Per-library counts with no search query active.
    library_counts: HashMap<String, usize>,
    /// Immediate packages under each installed root.
    packages: HashMap<String, Vec<String>>,
    /// Stable alphabetical browse groups, keyed by installed root and package.
    groups: BTreeMap<String, BTreeMap<String, Vec<&'static ClassEntry>>>,
    /// Total instantiable component count.
    total: usize,
}

fn palette_catalog() -> &'static PaletteCatalog {
    static CACHE: std::sync::OnceLock<PaletteCatalog> = std::sync::OnceLock::new();
    static EMPTY: std::sync::OnceLock<PaletteCatalog> = std::sync::OnceLock::new();
    let empty = || {
        EMPTY.get_or_init(|| PaletteCatalog {
            libraries: Vec::new(),
            library_counts: HashMap::new(),
            packages: HashMap::new(),
            groups: BTreeMap::new(),
            total: 0,
        })
    };
    if let Some(c) = CACHE.get() {
        return c;
    }
    let lib_all = library_class_library();
    if lib_all.is_empty() {
        // source library not loaded yet — return the shared empty catalog and retry
        // next call (mirrors `library_class_library`'s own load retry).
        return empty();
    }
    let lib: Vec<&'static ClassEntry> = lib_all.iter().filter(|c| is_instantiable(c)).collect();
    let mut library_counts: HashMap<String, usize> = HashMap::new();
    let mut packages: HashMap<String, Vec<String>> = HashMap::new();
    let mut groups = BTreeMap::new();
    for c in &lib {
        let library = library_of(c.name.as_str());
        let package = category_of(c.name.as_str());
        *library_counts.entry(library.clone()).or_insert(0) += 1;
        packages
            .entry(library.clone())
            .or_default()
            .push(package.clone());
        groups
            .entry(library)
            .or_insert_with(BTreeMap::new)
            .entry(package)
            .or_insert_with(Vec::new)
            .push(*c);
    }
    let mut libraries = library_counts.keys().cloned().collect::<Vec<_>>();
    libraries.sort();
    for package_names in packages.values_mut() {
        package_names.sort_unstable();
        package_names.dedup();
    }
    for package_groups in groups.values_mut() {
        for components in package_groups.values_mut() {
            components.sort_unstable_by(|a, b| a.short_name().cmp(b.short_name()));
        }
    }
    let total = lib.len();
    let _ = CACHE.set(PaletteCatalog {
        libraries,
        library_counts,
        packages,
        groups,
        total,
    });
    CACHE.get().unwrap_or_else(|| empty())
}

/// Top-level installed source root for a fully-qualified class.
fn library_of(qualified_path: &str) -> String {
    let parts = lunco_modelica_ast::modelica_path_parts(qualified_path);
    parts
        .first()
        .cloned()
        .unwrap_or_else(|| qualified_path.to_owned())
}

/// Immediate package below the installed root for a fully-qualified class.
fn category_of(qualified_path: &str) -> String {
    let parts = lunco_modelica_ast::modelica_path_parts(qualified_path);
    if parts.len() > 2 {
        parts[1].clone()
    } else {
        "General".to_owned()
    }
}

fn palette_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(PALETTE)))
}

/// What the panel's filters select.
#[derive(Clone, PartialEq)]
struct PaletteFilter {
    search: String,
    library: Option<String>,
    package: Option<String>,
}

impl PaletteFilter {
    /// Read the form, and give it its fields the first time.
    fn read(forms: &mut RuntimeUiForms) -> Self {
        let mut field = |name: &str, first: &str| match forms.application_value(PALETTE, name) {
            Some(value) => value.to_owned(),
            None => {
                forms.publish_application(PALETTE, [(name, first.to_owned())]);
                first.to_owned()
            }
        };
        let some = |value: String| (value != ALL).then_some(value);
        Self {
            search: field("search", "").to_lowercase(),
            library: some(field("library", ALL)),
            package: some(field("package", ALL)),
        }
    }

    fn is_active(&self) -> bool {
        !self.search.is_empty() || self.library.is_some() || self.package.is_some()
    }

    fn admits(&self, library: &str, package: &str) -> bool {
        self.library.as_deref().is_none_or(|name| name == library)
            && self.package.as_deref().is_none_or(|name| name == package)
    }
}

fn publish_palette(
    mut exposures: ResMut<EngineExposures>,
    mut forms: ResMut<RuntimeUiForms>,
    groups: Res<PaletteGroups>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    documents: Res<ModelicaDocuments>,
    mut shown: Local<Option<(PaletteFilter, InsertTarget, bool)>>,
) {
    let forms = forms.bypass_change_detection();
    let mut filter = PaletteFilter::read(forms);
    let catalog = palette_catalog();
    // A package belongs to its library.
    let in_library = filter.package.as_ref().is_none_or(|package| {
        filter
            .library
            .as_ref()
            .and_then(|library| catalog.packages.get(library))
            .is_some_and(|packages| packages.contains(package))
    });
    if !in_library {
        forms.publish_application(PALETTE, [("package", ALL.to_owned())]);
        filter.package = None;
    }
    let target = InsertTarget::of(&workspace, &documents);
    let state = (filter, target, library_index_available());
    if shown.as_ref() == Some(&state) && !groups.is_changed() {
        return;
    }
    let (filter, target, indexed) = &state;

    let list = palette_list(catalog, filter, &groups.0, *indexed);
    let option = |key: &str, label: String| row(key, &[("label", &label)]);
    let libraries = std::iter::once(option(ALL, format!("All libraries ({})", list.matches)))
        .chain(catalog.libraries.iter().map(|library| {
            let count = list.library_counts.get(library).copied().unwrap_or(0);
            option(library, format!("{library} ({count})"))
        }))
        .collect();
    let packages = filter.library.iter().flat_map(|library| {
        let count = |package: Option<&String>| match package {
            None => list.library_counts.get(library).copied().unwrap_or(0),
            Some(package) => list
                .package_counts
                .get(library)
                .and_then(|counts| counts.get(package))
                .copied()
                .unwrap_or(0),
        };
        std::iter::once(option(ALL, format!("All packages ({})", count(None)))).chain(
            catalog
                .packages
                .get(library)
                .into_iter()
                .flatten()
                .map(move |package| {
                    option(package, format!("{package} ({})", count(Some(package))))
                }),
        )
    });

    exposures.retain_across_scenes(PALETTE);
    let mut surface = exposures.writer(PALETTE);
    surface.property("rows", ExposureValue::Array(list.rows));
    surface.property("libraries", ExposureValue::Array(libraries));
    surface.property("packages", ExposureValue::Array(packages.collect()));
    surface.property("has_library", filter.library.is_some());
    surface.property("filtered", filter.is_active());
    surface.property(
        "count",
        if filter.is_active() {
            format!("{} of {} matching", list.selected, catalog.total)
        } else {
            format!("{} components", catalog.total)
        },
    );
    surface.property(
        "target",
        match target {
            InsertTarget::NoModel => "none",
            InsertTarget::ReadOnly => "read_only",
            InsertTarget::Writable(_) => "writable",
        },
    );
    surface.property("guidance", target.guidance());
    surface.visible(true);
    *shown = Some(state);
}

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
    app.init_resource::<PaletteGroups>()
        .init_resource::<ComponentDragPayload>()
        .add_observer(on_clear_component_drag_payload)
        .add_systems(Last, end_component_drag)
        .add_systems(
            Update,
            publish_palette
                .run_if(palette_visible)
                .run_if(super::log_publication_due()),
        );
}

/// The rows of the list and the counts beside the filters' options.
struct PaletteList {
    rows: Vec<ExposureValue>,
    /// Components the search finds in all libraries.
    matches: usize,
    /// Components the search and the filters select together.
    selected: usize,
    library_counts: HashMap<String, usize>,
    package_counts: HashMap<String, HashMap<String, usize>>,
}

fn palette_list(
    catalog: &PaletteCatalog,
    filter: &PaletteFilter,
    open: &HashSet<String>,
    indexed: bool,
) -> PaletteList {
    let mut list = PaletteList {
        rows: Vec::new(),
        matches: 0,
        selected: 0,
        library_counts: HashMap::new(),
        package_counts: HashMap::new(),
    };
    let mut found: Vec<(&ClassEntry, f32)> = Vec::new();
    for (library, packages) in &catalog.groups {
        for (package, components) in packages {
            let before = found.len();
            found.extend(components.iter().filter_map(|class| {
                let score = if filter.search.is_empty() {
                    1.0
                } else {
                    score_component(class, &filter.search)
                };
                (score > 0.0).then_some((*class, score))
            }));
            let count = found.len() - before;
            list.matches += count;
            *list.library_counts.entry(library.clone()).or_default() += count;
            list.package_counts
                .entry(library.clone())
                .or_default()
                .insert(package.clone(), count);
            if !filter.admits(library, package) {
                found.truncate(before);
            }
        }
    }
    list.selected = found.len();

    let rows = &mut list.rows;
    if catalog.total == 0 {
        note(
            rows,
            if indexed {
                "The indexed libraries contain no instantiable components."
            } else {
                "No Modelica library index is available. Install or configure libraries in Settings → Data & libraries or Settings → Modelica."
            },
        );
    } else if found.is_empty() {
        note(rows, "No components match the current search and filters.");
    } else if !filter.search.is_empty() || filter.package.is_some() {
        found.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| a.0.short_name().cmp(b.0.short_name()))
        });
        for (class, _) in found.iter().take(MOST_LISTED) {
            rows.push(component_row(class, "0px"));
        }
        if found.len() > MOST_LISTED {
            let more = found.len() - MOST_LISTED;
            note(rows, &format!("{more} more; refine the search"));
        }
    } else {
        for (library, packages) in &catalog.groups {
            if !filter.admits(library, "") {
                continue;
            }
            // A selected library shows its packages directly.
            let nested = filter.library.is_none();
            if nested {
                let count = catalog.library_counts.get(library).copied().unwrap_or(0);
                if !group_row(rows, library, library, count, open, "0px") {
                    continue;
                }
            }
            for (package, components) in packages {
                let key = format!("{library}/{package}");
                let (indent, inner) = if nested {
                    ("12px", "24px")
                } else {
                    ("0px", "12px")
                };
                if group_row(rows, &key, package, components.len(), open, indent) {
                    rows.extend(components.iter().map(|class| component_row(class, inner)));
                }
            }
        }
    }
    list
}

fn row(key: &str, fields: &[(&str, &str)]) -> ExposureValue {
    ExposureValue::Map(
        std::iter::once(&("key", key))
            .chain(fields)
            .map(|(name, value)| ((*name).to_owned(), ExposureValue::from((*value).to_owned())))
            .collect(),
    )
}

fn note(rows: &mut Vec<ExposureValue>, text: &str) {
    rows.push(row("note", &[("kind", "note"), ("text", text)]));
}

/// Add a group's heading, and tell whether the group is open.
fn group_row(
    rows: &mut Vec<ExposureValue>,
    key: &str,
    name: &str,
    count: usize,
    open: &HashSet<String>,
    indent: &str,
) -> bool {
    let open = open.contains(key);
    rows.push(row(
        key,
        &[
            ("kind", "group"),
            ("title", &format!("{name} ({count})")),
            ("sign", if open { "−" } else { "+" }),
            ("indent", indent),
        ],
    ));
    open
}

fn component_row(class: &ClassEntry, indent: &str) -> ExposureValue {
    let hint = if class.description.is_empty() {
        class.name.clone()
    } else {
        format!("{}: {}", class.name, class.description)
    };
    row(
        &class.name,
        &[
            ("kind", "component"),
            ("title", class.short_name()),
            ("text", &class.category),
            ("hint", &hint),
            ("indent", indent),
        ],
    )
}

/// Persistent counter for palette-driven placement so successive
/// clicks step across a 3×N grid instead of stacking.
#[derive(Resource, Default)]
struct PalettePlacementCounter(u32);

/// Insert a component at the next place of the grid.
fn place_component(world: &mut World, def: &ClassEntry, doc_id: lunco_doc::DocumentId) {
    // Resolve target class — MUST match the class the canvas is actually
    // projecting, or the component lands in a different class than the one
    // on screen (added comps "don't appear", and the diagram's placement /
    // move ops then target the wrong class → "component `x` not found in
    // class `y`"). The projection resolves its target via
    // `default_simulation_class` (drilled pin → run-target override →
    // tier-ranked sim candidate); route through the SAME helper so add and
    // view never disagree. First-non-package is only a last resort for docs
    // with no simulatable candidate (where the canvas shows nothing anyway).
    let class = crate::sim_default::default_simulation_class(world, doc_id)
        .or_else(|| {
            // Fallback to the document's first non-package class, read
            // via the per-doc Index (sees optimistic structural patches
            // and avoids walking the AST every palette click).
            let registry = world.resource::<crate::ui::document_context::ModelicaDocuments>();
            let host = registry.host(doc_id)?;
            host.document()
                .index()
                .classes
                .values()
                .find(|c| !matches!(c.kind, lunco_modelica_index::index::ClassKind::Package))
                .map(|c| c.name.clone())
        })
        .unwrap_or_default();
    if class.is_empty() {
        warn!(
            "[Palette] `{}` was not added: the document has no class to add it to",
            def.name
        );
        return;
    }

    // The counter steps the grid and numbers the instance names.
    let count = {
        let mut counter =
            world.get_resource_or_insert_with::<PalettePlacementCounter>(Default::default);
        counter.0 = counter.0.saturating_add(1);
        counter.0
    };
    let (x, y) = (
        -50.0 + ((count % 3) as f32) * 30.0,
        50.0 - ((count / 3) as f32) * 30.0,
    );

    // Synthesise a unique-ish instance name. Modelica allows letters,
    // digits, underscore — start lower-case. The user can rename via
    // the inspector after placement.
    let short = def.name.split('.').next_back().unwrap_or(&def.name);
    let mut base = String::with_capacity(short.len());
    for (i, ch) in short.chars().enumerate() {
        if i == 0 {
            base.push(ch.to_ascii_lowercase());
        } else if ch.is_ascii_alphanumeric() || ch == '_' {
            base.push(ch);
        }
    }
    if base.is_empty() {
        base.push_str("inst");
    }
    let name = format!("{base}{count}");

    world
        .commands()
        .trigger(lunco_modelica_api::edit::component::AddModelicaComponent {
            doc_id,
            class,
            type_name: def.name.clone(),
            name,
            x,
            y,
            width: 20.0,
            height: 20.0,
            // Zero selects the default animation.
            animation_ms: 0,
        });
}

/// Score a component against a lowercased query. Higher = better.
/// Returns 0 for no match.
fn score_component(c: &ClassEntry, query_lc: &str) -> f32 {
    let name_lc = c.short_name().to_lowercase();
    let path_lc = c.name.to_lowercase();
    let cat_lc = c.category.to_lowercase();
    let desc_lc = c.description.to_lowercase();

    if name_lc == query_lc {
        return 10.0;
    }
    let mut score = 0.0;
    if name_lc.starts_with(query_lc) {
        score += 5.0;
    }
    if name_lc.contains(query_lc) {
        score += 3.0;
    }
    if path_lc.contains(query_lc) {
        score += 1.5;
    }
    if cat_lc.contains(query_lc) {
        score += 1.0;
    }
    if desc_lc.contains(query_lc) {
        score += 0.5;
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> PaletteCatalog {
        let mut catalog = PaletteCatalog {
            libraries: vec!["Lib".into()],
            library_counts: HashMap::from([("Lib".into(), 3)]),
            packages: HashMap::from([("Lib".into(), vec!["Flow".into(), "Heat".into()])]),
            groups: BTreeMap::new(),
            total: 3,
        };
        for (package, name, description) in [
            ("Flow", "Lib.Flow.Pipe", "Heated pipe"),
            ("Heat", "Lib.Heat.Heater", ""),
            ("Heat", "Lib.Heat.Rod", ""),
        ] {
            let class: ClassEntry = serde_json::from_value(serde_json::json!({
                "name": name, "kind": "model", "description": description,
            }))
            .unwrap();
            catalog
                .groups
                .entry("Lib".into())
                .or_default()
                .entry(package.into())
                .or_default()
                .push(Box::leak(Box::new(class)));
        }
        catalog
    }

    fn keys(list: &PaletteList) -> Vec<String> {
        list.rows
            .iter()
            .map(|row| {
                let ExposureValue::Map(fields) = row else {
                    panic!("a row is a map");
                };
                fields[0].1.render()
            })
            .collect()
    }

    fn filter(search: &str, library: Option<&str>, package: Option<&str>) -> PaletteFilter {
        PaletteFilter {
            search: search.into(),
            library: library.map(Into::into),
            package: package.map(Into::into),
        }
    }

    #[test]
    fn groups_open_down_to_their_components() {
        let catalog = catalog();
        let list = |open: &[&str]| {
            let open = open.iter().map(|key| (*key).to_owned()).collect();
            keys(&palette_list(
                &catalog,
                &filter("", None, None),
                &open,
                true,
            ))
        };
        assert_eq!(list(&[]), ["Lib"]);
        assert_eq!(list(&["Lib"]), ["Lib", "Lib/Flow", "Lib/Heat"]);
        assert_eq!(
            list(&["Lib", "Lib/Flow"]),
            ["Lib", "Lib/Flow", "Lib.Flow.Pipe", "Lib/Heat"]
        );
    }

    #[test]
    fn a_search_ranks_names_first_and_counts_within_the_filters() {
        let catalog = catalog();
        let found = palette_list(&catalog, &filter("heat", None, None), &HashSet::new(), true);
        assert_eq!(keys(&found)[0], "Lib.Heat.Heater");
        assert_eq!((found.matches, found.selected), (3, 3));

        let found = palette_list(
            &catalog,
            &filter("heat", Some("Lib"), Some("Flow")),
            &HashSet::new(),
            true,
        );
        assert_eq!(keys(&found), ["Lib.Flow.Pipe"]);
        assert_eq!((found.matches, found.selected), (3, 1));

        let none = palette_list(&catalog, &filter("zzz", None, None), &HashSet::new(), true);
        assert_eq!(keys(&none), ["note"]);
    }
}
