//! The views of the Twin panel and the one that is shown.

use bevy::prelude::*;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_ui::{
    RuntimeUiCapabilities, RuntimeUiForms, ToggleRuntimeUiRow, TreeAct, TreeHandler, TreeMenuItem,
    TreePanelSet, TreePanels, TreeRow, TreeText,
};
use lunco_workbench_core::PanelId;

use crate::navigation::BrowserView;

/// Id of the Twin panel, which `ui/runtime_surfaces.json` declares.
pub const TWIN_BROWSER_PANEL_ID: PanelId = PanelId("lunco.workbench.twin_browser");

const PANEL: &str = TWIN_BROWSER_PANEL_ID.as_str();

/// What a view shows.
#[derive(Default)]
pub struct BrowserRows {
    /// All rows in the order they show, a branch before what it holds. Their keys
    /// are unique among all views, because the panel remembers open branches by key.
    pub rows: Vec<TreeRow>,
    pub selected: Vec<String>,
    pub text: TreeText,
}

/// One view of the Twin panel. The panel shows one at a time, chosen by title.
#[derive(Clone, Copy)]
pub struct BrowserSection {
    pub id: &'static str,
    pub title: &'static str,
    /// Lower ones come first in the choice; equal ones by title.
    pub order: u32,
    pub menus: &'static [TreeMenuItem],
    /// Whether the resources that `rows` reads changed since it was last asked.
    pub changed: fn(&World) -> bool,
    /// Make the rows. The second argument is the text searched for, which matters
    /// only to a view that leaves out what closed branches hold.
    pub rows: fn(&mut World, &str) -> BrowserRows,
    pub act: TreeHandler,
}

/// The views that the application has.
#[derive(Resource, Default)]
pub struct BrowserSections(Vec<BrowserSection>);

impl BrowserSections {
    pub fn add(&mut self, section: BrowserSection) {
        let place = self
            .0
            .partition_point(|other| (other.order, other.title) <= (section.order, section.title));
        self.0.insert(place, section);
    }

    pub fn get(&self, id: &str) -> Option<&BrowserSection> {
        self.0.iter().find(|section| section.id == id)
    }
}

/// Something a view asks of the domain that owns the file or document. Each
/// domain takes its own with [`BrowserActions::take_where`].
#[derive(Debug, Clone)]
pub enum BrowserAction {
    /// Open a file in its editor.
    OpenFile {
        /// Relative to the root of the active Twin, or absolute: the files of a
        /// scene reach into the shipped asset library.
        relative_path: std::path::PathBuf,
    },
    /// Show a class of a Modelica document that is already loaded.
    OpenLoadedClass {
        /// Raw [`lunco_doc::DocumentId`] of the document.
        doc_id: u64,
        /// Fully qualified Modelica path of the class.
        qualified_path: String,
        /// How to show it; `None` keeps the usual way.
        view: Option<LoadedClassView>,
    },
    /// Close a document and its tabs, discarding unsaved changes.
    CloseDoc { doc: lunco_doc::DocumentId },
}

/// How to show an already loaded Modelica class.
#[derive(Debug, Clone, Copy)]
pub enum LoadedClassView {
    Text,
    Diagram,
}

/// The actions no domain took yet.
#[derive(Resource, Default)]
pub struct BrowserActions {
    queued: Vec<BrowserAction>,
}

impl BrowserActions {
    pub fn push(&mut self, action: BrowserAction) {
        self.queued.push(action);
    }

    pub fn drain(&mut self) -> Vec<BrowserAction> {
        std::mem::take(&mut self.queued)
    }

    /// Take the actions that match, and leave the others to their domains.
    pub fn take_where(&mut self, matches: impl Fn(&BrowserAction) -> bool) -> Vec<BrowserAction> {
        let (taken, kept) = self.drain().into_iter().partition(matches);
        self.queued = kept;
        taken
    }
}

/// Open or close the branch `key`, for a view whose branches do nothing else when
/// they are pressed.
pub fn toggle_row(world: &mut World, key: &str) {
    world.trigger(ToggleRuntimeUiRow {
        list: PANEL.to_owned(),
        row: key.to_owned(),
    });
}

/// Empty the search field.
pub(crate) fn clear_search(forms: &mut RuntimeUiForms) {
    forms.publish_application(PANEL, [("search", String::new())]);
}

fn panel_is_shown(trees: Res<TreePanels>) -> bool {
    trees.is_shown(PANEL)
}

/// Give the panel the rows of the chosen view when they may have changed.
fn publish_view(world: &mut World, mut shown: Local<(String, String)>) {
    let search = world
        .resource::<RuntimeUiForms>()
        .application_value(PANEL, "search")
        .unwrap_or_default()
        .to_owned();
    let view = world.resource::<BrowserView>().clone();
    let Some(section) = world
        .resource::<BrowserSections>()
        .get(&view.section)
        .copied()
    else {
        return;
    };
    let now = (view.section, search);
    let current = *shown == now && !world.resource::<TreePanels>().wants_rows(PANEL);
    if current && !world.is_resource_changed::<BrowserView>() && !(section.changed)(world) {
        return;
    }
    let BrowserRows {
        rows,
        selected,
        text,
    } = (section.rows)(world, &now.1);
    let mut trees = world.resource_mut::<TreePanels>();
    trees.set_menus(PANEL, section.menus);
    trees.show(PANEL, rows, text);
    trees.select(
        PANEL,
        match view.revealed {
            row if row.is_empty() => selected,
            row => vec![row],
        },
    );
    publish_head(world, &section);
    *shown = now;
}

/// The choice of the view and the menu beside it.
fn publish_head(world: &mut World, section: &BrowserSection) {
    let views = world
        .resource::<BrowserSections>()
        .0
        .iter()
        .map(|section| ExposureValue::row(section.id, &[("label", section.title)]))
        .collect();
    let mut twins = vec![
        ExposureValue::row("open", &[("label", "Open Twin…")]),
        ExposureValue::row("find", &[("label", "Find file…")]),
    ];
    let recents = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .map(|workspace| workspace.recents.twin_paths.as_slice())
        .unwrap_or_default();
    twins.extend(recents.iter().map(|path| {
        let key = path.display().to_string();
        let name = path.file_name().map(|name| name.to_string_lossy());
        let label = format!("Open {}", name.as_deref().unwrap_or(&key));
        ExposureValue::row(&key, &[("label", &label)])
    }));
    let mut exposures = world.resource_mut::<EngineExposures>();
    let mut surface = exposures.writer(PANEL);
    surface.property("views", ExposureValue::Array(views));
    surface.property("twins", ExposureValue::Array(twins));
    world
        .resource_mut::<RuntimeUiForms>()
        .publish_application(PANEL, [("view", section.id.to_owned())]);
}

/// Tell the view that is shown what the user did to one of its rows.
fn act_on_row(world: &mut World, key: &str, act: TreeAct) {
    let mut view = world.resource_mut::<BrowserView>();
    if !view.revealed.is_empty() {
        view.revealed.clear();
    }
    let section = view.section.clone();
    let act_on = world
        .resource::<BrowserSections>()
        .get(&section)
        .map(|section| section.act);
    if let Some(act_on) = act_on {
        act_on(world, key, act);
    }
}

/// Go back to Files when the Twin the user works in closes.
fn on_twin_closed(
    trigger: On<lunco_workspace::TwinClosed>,
    mut view: ResMut<BrowserView>,
    mut forms: ResMut<RuntimeUiForms>,
) {
    if trigger.was_active {
        *view = BrowserView::default();
        clear_search(&mut forms);
    }
}

pub(crate) fn install(app: &mut App) {
    RuntimeUiCapabilities::provide(app, "twin-browser");
    app.init_resource::<BrowserSections>()
        .init_resource::<BrowserActions>()
        .init_resource::<RuntimeUiForms>()
        .add_observer(on_twin_closed)
        .add_systems(
            Update,
            publish_view.run_if(panel_is_shown).before(TreePanelSet),
        );
    lunco_ui::add_tree_panel(app, PANEL, &[], act_on_row);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(id: &'static str, order: u32) -> BrowserSection {
        BrowserSection {
            id,
            title: id,
            order,
            menus: &[],
            changed: |_| false,
            rows: |_, _| BrowserRows::default(),
            act: |_, _, _| {},
        }
    }

    #[test]
    fn views_are_listed_by_order_then_title() {
        let mut sections = BrowserSections::default();
        for (id, order) in [("library", 2), ("usd", 1), ("files", 1), ("models", 2)] {
            sections.add(section(id, order));
        }
        let ids: Vec<_> = sections.0.iter().map(|section| section.id).collect();
        assert_eq!(ids, ["files", "usd", "library", "models"]);
        assert!(sections.get("files").is_some() && sections.get("gone").is_none());
    }

    #[test]
    fn a_domain_takes_only_its_own_actions() {
        let mut actions = BrowserActions::default();
        for path in ["a.mo", "b.usda"] {
            actions.push(BrowserAction::OpenFile {
                relative_path: path.into(),
            });
        }
        let taken = actions.take_where(|action| {
            matches!(action, BrowserAction::OpenFile { relative_path }
                if relative_path.extension().is_some_and(|extension| extension == "mo"))
        });
        assert_eq!((taken.len(), actions.drain().len()), (1, 1));
    }

    #[test]
    fn only_the_active_twin_resets_the_view_when_it_closes() {
        let mut app = App::new();
        app.init_resource::<BrowserView>()
            .init_resource::<RuntimeUiForms>()
            .add_observer(on_twin_closed);
        let close = |app: &mut App, was_active| {
            app.world_mut().resource_mut::<BrowserView>().section = "elsewhere".into();
            app.world_mut()
                .resource_mut::<RuntimeUiForms>()
                .publish_application(PANEL, [("search", "rover".to_owned())]);
            app.world_mut().trigger(lunco_workspace::TwinClosed {
                twin: lunco_workspace::TwinId::new(1),
                root: "outgoing".into(),
                was_active,
            });
            let search = app
                .world()
                .resource::<RuntimeUiForms>()
                .application_value(PANEL, "search")
                .map(str::to_owned);
            let section = app.world().resource::<BrowserView>().section.clone();
            (section, search.unwrap_or_default())
        };
        assert_eq!(close(&mut app, false), ("elsewhere".into(), "rover".into()));
        assert_eq!(
            close(&mut app, true),
            (crate::FILES_SECTION_ID.into(), String::new())
        );
    }
}
