//! Data and command of the Welcome panel, Lunica's optional landing page.
//!
//! The panel is `assets/ui/welcome.html`. [`publish_welcome`] describes it as
//! one list of rows in the `modelica_welcome` namespace while it is visible:
//!
//! 1. **LunCoSim demos**: the bundled models, closed at first.
//! 2. **Learning paths**: authored paths, shown when every class they name is
//!    in the installed library index. One path is open at a time, and
//!    [`ExampleProgress`] tells which steps were opened before.
//! 3. **Installed library examples**: closed at first, with a search field and
//!    a filter by library and package.
//!
//! [`PressWelcomeRow`] opens a section or path, or the model a row names.
//! Library classes open as a copy to edit, bundled demos as a read-only tab.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_ui::RuntimeUiForms;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};
use serde::{Deserialize, Serialize};

use crate::models::bundled_models;
use crate::ui::welcome_progress::ExampleProgress;
use lunco_modelica_index::visual_diagram::{library_class_library, library_index_available};

/// Panel id, exposure namespace and form id.
const WELCOME: &str = "modelica_welcome";

/// Panel id.
pub const WELCOME_PANEL_ID: PanelId = PanelId(WELCOME);

/// One step in a learning path — a concrete source library class and the
/// human-authored goal that tells the learner *what to look for*
/// when they hit Run. Keep the goal short (< 90 chars) so cards stay
/// visually uniform.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExamplePathStep {
    /// Fully-qualified source library class to open (read-only).
    pub qualified: String,
    /// Short display name (falls back to the trailing segment of
    /// `qualified` when empty).
    #[serde(default)]
    pub label: String,
    /// One-line "what to look for" goal shown under the step.
    pub goal: String,
}

/// A hand-curated example arc across ~5 source library classes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExamplePath {
    /// Leading glyph for the header.
    pub icon: String,
    /// Path title.
    pub title: String,
    /// One-line subtitle under the title.
    pub subtitle: String,
    /// Ordered steps (aim for 4..=6, simplest first).
    pub steps: Vec<ExamplePathStep>,
}

/// Open registry of example paths shown by the Welcome panel. Seeded
/// from the engine library's declared `modelica_example_paths` document; any plugin
/// can [`register`](Self::register) more — the example paths are editable **data**,
/// not a `const` array in the panel (spec 011 §6). Class-based (open
/// source library classes to read/run), lunica-local example navigation data.
#[derive(Resource, Default, Clone, Serialize, Deserialize)]
pub struct ExamplePathRegistry {
    /// Registered paths, in display order.
    pub paths: Vec<ExamplePath>,
}

impl ExamplePathRegistry {
    /// Append a path to the registry.
    pub fn register(&mut self, path: ExamplePath) {
        self.paths.push(path);
    }
}

/// Lifecycle of the external example catalog.
#[derive(Resource, Clone, Debug, Default)]
pub enum ExamplePathCatalogState {
    /// The asset request is in flight.
    #[default]
    Loading,
    /// The catalog is available to the panel.
    Ready,
    /// The asset could not be loaded or parsed.
    Failed(String),
}

/// The engine library's declared `modelica_example_paths` document: its
/// declaration (for messages) and its loading text, or `None` when the engine
/// library declares none.
#[derive(Resource, Clone, Debug)]
pub struct ExamplePathCatalogAsset(pub Option<(String, Handle<lunco_assets_runtime::TextAsset>)>);

/// Begin loading the example catalog through Bevy's platform-neutral asset
/// path. The engine library's `documents.toml` names the file, so its location
/// is not a Rust contract.
pub fn load_example_path_catalog(
    mut commands: Commands,
    text_assets: Option<Res<lunco_assets_runtime::TextAssetCatalog>>,
    existing: Option<Res<ExamplePathCatalogAsset>>,
) {
    let Some(text_assets) = text_assets else {
        return;
    };
    if existing.is_some() || !text_assets.ready() {
        return;
    }
    let declared = text_assets
        .engine_document(lunco_twin::DocumentRole::ModelicaExamplePaths)
        .map(|entry| (entry.declared.clone(), entry.handle.clone()));
    commands.insert_resource(ExamplePathCatalogAsset(declared));
    commands.insert_resource(ExamplePathCatalogState::Loading);
}

/// Publish the catalog only after the external text asset is ready.
pub fn update_example_path_catalog(
    server: Option<Res<AssetServer>>,
    assets: Option<Res<Assets<lunco_assets_runtime::TextAsset>>>,
    declared: Option<Res<ExamplePathCatalogAsset>>,
    mut registry: ResMut<ExamplePathRegistry>,
    mut state: ResMut<ExamplePathCatalogState>,
) {
    let (Some(server), Some(assets)) = (server, assets) else {
        return;
    };
    let Some(declared) = declared else {
        *state = ExamplePathCatalogState::Failed(
            "the example catalog declaration was not installed".to_string(),
        );
        return;
    };
    if matches!(
        *state,
        ExamplePathCatalogState::Ready | ExamplePathCatalogState::Failed(_)
    ) {
        return;
    }
    let role = lunco_twin::DocumentRole::ModelicaExamplePaths;
    let Some((declaration, handle)) = &declared.0 else {
        *state = ExamplePathCatalogState::Failed(format!(
            "{} declares no {role} document",
            lunco_twin::ENGINE_DOCUMENTS_FILENAME
        ));
        return;
    };
    let Some(asset) = assets.get(handle) else {
        if server
            .get_load_state(handle.id())
            .is_some_and(|state| state.is_failed())
        {
            *state =
                ExamplePathCatalogState::Failed(format!("{declaration}: the file cannot be read"));
        }
        return;
    };
    let loaded = role.check_kind(declaration, &asset.text).and_then(|()| {
        serde_json::from_str::<ExamplePathRegistry>(&asset.text)
            .map_err(|error| format!("{declaration}: invalid example-path catalog: {error}"))
    });
    match loaded {
        Ok(loaded) => {
            registry.paths = loaded.paths;
            *state = ExamplePathCatalogState::Ready;
        }
        Err(error) => *state = ExamplePathCatalogState::Failed(error),
    }
}

/// The key of the filter's first option.
const ALL_PACKAGES: &str = "all";

/// Which parts of the panel are open.
#[derive(Resource, Default)]
struct WelcomePanel {
    demos: bool,
    examples: bool,
    /// Index into the registry's `paths`.
    path: Option<usize>,
}

fn library_domain(qualified: &str) -> String {
    let parts = lunco_modelica_ast::modelica_path_parts(qualified);
    let library = parts.first().map(String::as_str).unwrap_or(qualified);
    match parts.get(1).map(String::as_str) {
        Some(domain) => format!("{library}/{domain}"),
        None => library.to_owned(),
    }
}

fn is_top_level_example(c: &lunco_modelica_index::index::ClassEntry) -> bool {
    if !c.is_example() {
        return false;
    }
    let mut parts = c.name.rsplit('.');
    let _leaf = parts.next();
    matches!(parts.next(), Some("Examples"))
}

/// Memoized top-level-example subset of the source-library index, plus the
/// per-library/package counts of the filter. The source-library index is
/// immutable once loaded ([`library_class_library`] is a `&'static` cache), so
/// the filter and tally run once.
///
/// Returns empty until the source library bundle has loaded (the cache is only set
/// once the library is non-empty, so an early call on wasm doesn't
/// poison it). `domain_counts` is sorted by count desc, then name.
struct WelcomeCatalog {
    examples: Vec<&'static lunco_modelica_index::index::ClassEntry>,
    domain_counts: Vec<(String, usize)>,
    class_names: Vec<&'static str>,
}

fn welcome_catalog() -> &'static WelcomeCatalog {
    static CACHE: std::sync::OnceLock<WelcomeCatalog> = std::sync::OnceLock::new();
    static EMPTY: WelcomeCatalog = WelcomeCatalog {
        examples: Vec::new(),
        domain_counts: Vec::new(),
        class_names: Vec::new(),
    };
    if let Some(c) = CACHE.get() {
        return c;
    }
    let lib = library_class_library();
    if lib.is_empty() {
        // Not loaded yet — return the shared empty catalog and retry next
        // call, exactly as `library_class_library` retries its own load.
        return &EMPTY;
    }
    let examples: Vec<&'static lunco_modelica_index::index::ClassEntry> =
        lib.iter().filter(|c| is_top_level_example(c)).collect();
    let mut class_names = lib
        .iter()
        .map(|class| class.name.as_str())
        .collect::<Vec<_>>();
    class_names.sort_unstable();
    class_names.dedup();
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for c in &examples {
        *counts.entry(library_domain(&c.name)).or_default() += 1;
    }
    let mut domain_counts: Vec<(String, usize)> = counts.into_iter().collect();
    domain_counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let _ = CACHE.set(WelcomeCatalog {
        examples,
        domain_counts,
        class_names,
    });
    CACHE.get().unwrap_or(&EMPTY)
}

fn card_subtitle(c: &lunco_modelica_index::index::ClassEntry) -> String {
    if !c.description.is_empty() {
        return c.description.clone();
    }
    if let Some(info) = c.documentation_info() {
        if let Some(end) = info.find(". ") {
            return format!("{}.", &info[..end]);
        }
        return info.to_string();
    }
    String::new()
}

/// Press a row of the Welcome panel: open or close a section or a learning path,
/// or open the model it names. An unknown row is refused.
#[Command(default, window)]
pub struct PressWelcomeRow {
    /// The row's `key`.
    pub row: String,
}

#[on_command(PressWelcomeRow)]
fn on_press_welcome_row(
    trigger: On<PressWelcomeRow>,
    registry: Res<ExamplePathRegistry>,
    mut panel: ResMut<WelcomePanel>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let row = trigger.event().row.as_str();
    let unknown = || format!("the Welcome panel has no row `{row}`");
    let (kind, name) = row.split_once('/').ok_or_else(unknown)?;
    match kind {
        "section" if name == "demos" => panel.demos = !panel.demos,
        "section" if name == "examples" => panel.examples = !panel.examples,
        "path" => {
            let path = name
                .parse::<usize>()
                .ok()
                .filter(|path| *path < registry.paths.len())
                .ok_or_else(unknown)?;
            panel.path = (panel.path != Some(path)).then_some(path);
        }
        "demo" => {
            let known = bundled_models()
                .map_err(|error| error.to_string())?
                .iter()
                .any(|model| demo_name(&model.filename) == name);
            if !known {
                return Err(unknown());
            }
            commands.trigger(
                crate::ui::panels::package_browser::OpenPackageClassRequested {
                    tree_id: format!("bundled://{name}.mo#{name}"),
                    pinned: true,
                },
            );
        }
        "class" => {
            // A step's key names its path first, as two paths may share a class.
            let qualified = name.rsplit('/').next().unwrap_or(name);
            if welcome_catalog()
                .class_names
                .binary_search(&qualified)
                .is_err()
            {
                return Err(unknown());
            }
            commands.trigger(lunco_modelica_ui_core::OpenClass {
                qualified: qualified.to_owned(),
                action: lunco_modelica_ui_core::ClassAction::Duplicate {
                    name: String::new(),
                },
            });
        }
        _ => return Err(unknown()),
    }
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_press_welcome_row);

fn demo_name(filename: &str) -> &str {
    filename.strip_suffix(".mo").unwrap_or(filename)
}

fn welcome_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(WELCOME_PANEL_ID))
}

/// What the library example filter shows, and whether the index has loaded.
type ShownExamples = (String, String, bool);

fn publish_welcome(
    mut exposures: ResMut<EngineExposures>,
    mut forms: ResMut<RuntimeUiForms>,
    panel: Res<WelcomePanel>,
    registry: Res<ExamplePathRegistry>,
    catalog_state: Res<ExamplePathCatalogState>,
    progress: Res<ExampleProgress>,
    mut shown: Local<Option<ShownExamples>>,
) {
    let mut field = |name: &str, first: &str| match forms.application_value(WELCOME, name) {
        Some(value) => value.to_owned(),
        None => {
            forms
                .bypass_change_detection()
                .publish_application(WELCOME, [(name, first.to_owned())]);
            first.to_owned()
        }
    };
    let filter = (
        field("search", "").to_lowercase(),
        field("package", ALL_PACKAGES),
        library_index_available(),
    );
    if shown.as_ref() == Some(&filter)
        && !panel.is_changed()
        && !registry.is_changed()
        && !catalog_state.is_changed()
        && !progress.is_changed()
    {
        return;
    }

    let catalog = welcome_catalog();
    let mut rows = Vec::new();
    demo_rows(&mut rows, panel.demos);
    path_rows(
        &mut rows,
        panel.path,
        &registry.paths,
        &catalog_state,
        &progress,
        catalog,
        filter.2,
    );
    example_rows(&mut rows, panel.examples, catalog, &filter, &progress);
    let packages = std::iter::once((
        ALL_PACKAGES.to_owned(),
        format!("All packages ({})", catalog.examples.len()),
    ))
    .chain(catalog.domain_counts.iter().map(|(package, count)| {
        (
            package.clone(),
            format!("{} ({count})", package.replace('/', " · ")),
        )
    }))
    .map(|(key, label)| ExposureValue::row(&key, &[("label", &label)]))
    .collect();

    exposures.retain_across_scenes(WELCOME);
    let mut surface = exposures.writer(WELCOME);
    surface.property("rows", ExposureValue::Array(rows));
    surface.property("packages", ExposureValue::Array(packages));
    surface.property("folders", !cfg!(target_arch = "wasm32"));
    surface.visible(true);
    *shown = Some(filter);
}

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
    app.init_resource::<ExamplePathRegistry>()
        .init_resource::<ExamplePathCatalogState>()
        .init_resource::<WelcomePanel>()
        .add_systems(
            Update,
            (
                load_example_path_catalog,
                update_example_path_catalog,
                publish_welcome
                    .run_if(welcome_visible)
                    .run_if(lunco_exposure_core::publication_due()),
            )
                .chain(),
        );
}

fn sign(open: bool) -> &'static str {
    if open { "−" } else { "+" }
}

/// The mark in front of a model: whether it was opened before.
fn mark(opened: bool) -> [(&'static str, &'static str); 2] {
    if opened {
        [
            ("mark_border", "var(--ok-color)"),
            ("mark_fill", "var(--ok-color)"),
        ]
    } else {
        [
            ("mark_border", "var(--muted-color)"),
            ("mark_fill", "transparent"),
        ]
    }
}

fn note(rows: &mut Vec<ExposureValue>, key: &str, text: &str) {
    rows.push(ExposureValue::row(key, &[("kind", "note"), ("text", text)]));
}

fn demo_rows(rows: &mut Vec<ExposureValue>, open: bool) {
    let models = match bundled_models() {
        Ok(models) => models,
        Err(error) => {
            let text = format!("LunCoSim demos unavailable: {error}");
            rows.push(ExposureValue::row(
                "demos",
                &[("kind", "problem"), ("text", &text)],
            ));
            return;
        }
    };
    let title = format!("LunCoSim demos ({} bundled)", models.len());
    rows.push(ExposureValue::row(
        "section/demos",
        &[("kind", "section"), ("title", &title), ("sign", sign(open))],
    ));
    if !open {
        return;
    }
    note(
        rows,
        "demos/about",
        "Our in-house starters: small, annotated, read-only. Duplicate to edit.",
    );
    for model in models {
        let name = demo_name(&model.filename);
        rows.push(ExposureValue::row(
            &format!("demo/{name}"),
            &[
                ("kind", "model"),
                ("title", name),
                ("text", &model.tagline),
                ("mark_border", "transparent"),
                ("mark_fill", "transparent"),
                ("note", ""),
                ("hint", "Open as a read-only tab"),
            ],
        ));
    }
}

fn path_rows(
    rows: &mut Vec<ExposureValue>,
    open_path: Option<usize>,
    registered: &[ExamplePath],
    state: &ExamplePathCatalogState,
    progress: &ExampleProgress,
    catalog: &WelcomeCatalog,
    indexed: bool,
) {
    let class_names = &catalog.class_names;
    let paths: Vec<(usize, &ExamplePath)> = registered
        .iter()
        .enumerate()
        .filter(|(_, path)| {
            !path.steps.is_empty()
                && path
                    .steps
                    .iter()
                    .all(|step| class_names.binary_search(&step.qualified.as_str()).is_ok())
        })
        .collect();
    let opened = |path: &ExamplePath| {
        progress.opened_count(path.steps.iter().map(|step| step.qualified.as_str()))
    };
    let steps: usize = paths.iter().map(|(_, path)| path.steps.len()).sum();
    let done: usize = paths.iter().map(|(_, path)| opened(path)).sum();
    let summary = if steps > 0 {
        format!("{done} of {steps} steps opened")
    } else {
        String::new()
    };
    rows.push(ExposureValue::row(
        "paths",
        &[
            ("kind", "heading"),
            ("title", "Learning paths"),
            ("text", &summary),
        ],
    ));
    match state {
        ExamplePathCatalogState::Loading => {
            note(rows, "paths/about", "Loading the learning paths…");
        }
        ExamplePathCatalogState::Failed(error) => {
            let text = format!("Learning paths: {error}");
            rows.push(ExposureValue::row(
                "paths/about",
                &[("kind", "problem"), ("text", &text)],
            ));
        }
        ExamplePathCatalogState::Ready => note(
            rows,
            "paths/about",
            if !indexed {
                "Learning paths appear when an installed Modelica library is indexed."
            } else if paths.is_empty() {
                "No learning path matches the installed libraries. Browse the demos or library examples."
            } else {
                "These paths match the installed libraries. Open one, then a step."
            },
        ),
    }
    for (index, path) in paths {
        let open = open_path == Some(index);
        let count = format!("{} of {} opened", opened(path), path.steps.len());
        rows.push(ExposureValue::row(
            &format!("path/{index}"),
            &[
                ("kind", "path"),
                ("title", &format!("{}  {}", path.icon, path.title)),
                ("text", &path.subtitle),
                ("note", &count),
                ("sign", sign(open)),
            ],
        ));
        if !open {
            continue;
        }
        for step in &path.steps {
            let opens = progress.opens_of(&step.qualified);
            let label = if step.label.is_empty() {
                step.qualified.rsplit('.').next().unwrap_or_default()
            } else {
                &step.label
            };
            let note = match opens {
                0 => String::new(),
                1 => "opened once".to_owned(),
                opens => format!("opened {opens} times"),
            };
            let [border, fill] = mark(opens > 0);
            rows.push(ExposureValue::row(
                &format!("class/{index}/{}", step.qualified),
                &[
                    ("kind", "model"),
                    ("title", label),
                    ("text", &format!("Goal: {}", step.goal)),
                    border,
                    fill,
                    ("note", &note),
                    ("hint", &step.qualified),
                ],
            ));
        }
    }
}

fn example_rows(
    rows: &mut Vec<ExposureValue>,
    open: bool,
    catalog: &WelcomeCatalog,
    (search, package, indexed): &ShownExamples,
    progress: &ExampleProgress,
) {
    let title = format!(
        "Installed library examples ({} available)",
        catalog.examples.len()
    );
    rows.push(ExposureValue::row(
        "section/examples",
        &[("kind", "section"), ("title", &title), ("sign", sign(open))],
    ));
    if !open {
        return;
    }
    if catalog.examples.is_empty() {
        note(
            rows,
            "examples/about",
            if *indexed {
                "No top-level example classes were found in the indexed libraries."
            } else {
                "No Modelica library is indexed yet. The LunCoSim demos remain available."
            },
        );
        return;
    }
    rows.push(ExposureValue::row("examples/filter", &[("kind", "filter")]));
    let before = rows.len();
    let matches = |class: &lunco_modelica_index::index::ClassEntry| {
        (package == ALL_PACKAGES || library_domain(&class.name) == *package)
            && (search.is_empty()
                || class.name.to_lowercase().contains(search)
                || class.description.to_lowercase().contains(search)
                || class
                    .documentation_info()
                    .is_some_and(|info| info.to_lowercase().contains(search)))
    };
    for class in catalog.examples.iter().filter(|class| matches(class)) {
        let mut text = card_subtitle(class);
        if let Some((end, _)) = text.char_indices().nth(120) {
            text.truncate(end);
            text.push('…');
        }
        let [border, fill] = mark(progress.is_opened(&class.name));
        rows.push(ExposureValue::row(
            &format!("class/{}", class.name),
            &[
                ("kind", "model"),
                ("title", class.short_name()),
                ("text", &text),
                border,
                fill,
                ("note", &library_domain(&class.name).replace('/', " · ")),
                ("hint", &class.name),
            ],
        ));
    }
    if rows.len() == before {
        note(rows, "examples/none", "No examples match.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(classes: &[(&str, &str)]) -> WelcomeCatalog {
        let classes: Vec<lunco_modelica_index::index::ClassEntry> = classes
            .iter()
            .map(|(name, description)| {
                serde_json::from_value(serde_json::json!({
                    "name": name, "kind": "model", "description": description,
                }))
                .unwrap()
            })
            .collect();
        let classes: &'static [_] = Box::leak(classes.into_boxed_slice());
        WelcomeCatalog {
            examples: classes.iter().collect(),
            domain_counts: Vec::new(),
            class_names: classes.iter().map(|class| class.name.as_str()).collect(),
        }
    }

    fn field<'a>(row: &'a ExposureValue, name: &str) -> &'a str {
        let ExposureValue::Map(fields) = row else {
            panic!("a row is a map");
        };
        match fields.iter().find(|(field, _)| field == name) {
            Some((_, ExposureValue::Text(text))) => text,
            _ => "",
        }
    }

    fn keys(rows: &[ExposureValue]) -> Vec<&str> {
        rows.iter().map(|row| field(row, "key")).collect()
    }

    #[test]
    fn a_path_shows_only_when_the_library_has_every_step() {
        let path = |classes: &[&str]| ExamplePath {
            icon: "*".into(),
            title: "Path".into(),
            subtitle: String::new(),
            steps: classes
                .iter()
                .map(|class| ExamplePathStep {
                    qualified: (*class).into(),
                    label: String::new(),
                    goal: "Look".into(),
                })
                .collect(),
        };
        let paths = [path(&["Lib.A", "Lib.Missing"]), path(&["Lib.A", "Lib.B"])];
        let mut progress = ExampleProgress::default();
        progress.opens.insert("Lib.A".into(), 2);
        let mut rows = Vec::new();
        path_rows(
            &mut rows,
            Some(1),
            &paths,
            &ExamplePathCatalogState::Ready,
            &progress,
            &catalog(&[("Lib.A", ""), ("Lib.B", "")]),
            true,
        );
        assert_eq!(
            keys(&rows),
            [
                "paths",
                "paths/about",
                "path/1",
                "class/1/Lib.A",
                "class/1/Lib.B"
            ]
        );
        assert_eq!(field(&rows[0], "text"), "1 of 2 steps opened");
        assert_eq!(field(&rows[3], "title"), "A");
        assert_eq!(field(&rows[3], "note"), "opened 2 times");
        assert_eq!(field(&rows[4], "note"), "");
    }

    #[test]
    fn examples_follow_the_search_and_the_package() {
        let catalog = catalog(&[
            ("Lib.Heat.Examples.Rod", "A warm rod"),
            ("Lib.Heat.Examples.Wall", ""),
            ("Lib.Flow.Examples.Pipe", "Warm water"),
        ]);
        let shown = |search: &str, package: &str| {
            let mut rows = Vec::new();
            let filter = (search.to_owned(), package.to_owned(), true);
            example_rows(
                &mut rows,
                true,
                &catalog,
                &filter,
                &ExampleProgress::default(),
            );
            keys(&rows)[2..]
                .iter()
                .map(|key| (*key).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown("", ALL_PACKAGES).len(), 3);
        assert_eq!(shown("warm", "Lib/Heat"), ["class/Lib.Heat.Examples.Rod"]);
        assert_eq!(shown("nothing", ALL_PACKAGES), ["examples/none"]);
    }
}
