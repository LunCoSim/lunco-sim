//! The Settings panel: one page of [`Rows`] for each area that has preferences.
//!
//! A crate adds its rows with [`register_settings_page`], and pages with the same
//! id are one page. A crate with a settings panel of its own is listed by
//! [`register_settings_link`]. The Settings menu and the page chooser show the same
//! list, and [`OpenSettings`] opens a page.

use std::sync::Arc;

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue, publication_due};
use lunco_workbench_core::{PanelCtx, PanelId, WorkbenchSnapshot, commands::FocusPanel};

use crate::RuntimeUiForms;
use crate::property_panel::{Rows, publish_property_panel};

/// Panel id, exposure namespace and form id.
const SETTINGS: &str = "settings";
/// The form of the page chooser.
const CHOOSER: &str = "settings_page";

type Describe = Arc<dyn Fn(&mut Rows, &mut PanelCtx) + Send + Sync>;

enum Content {
    Rows(Vec<Describe>),
    /// The id of the panel that holds these settings.
    Panel(&'static str),
}

struct SettingsPage {
    id: &'static str,
    title: &'static str,
    content: Content,
}

/// The settings pages, by title, and the one the panel shows.
#[derive(Resource, Default)]
pub struct SettingsPages {
    pages: Vec<SettingsPage>,
    shown: Option<&'static str>,
}

impl SettingsPages {
    /// The id and title of each page.
    pub fn list(&self) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
        self.pages.iter().map(|page| (page.id, page.title))
    }

    fn add(&mut self, page: SettingsPage) {
        let known = self.pages.iter().position(|known| known.id == page.id);
        let Some(known) = known else {
            let at = self.pages.partition_point(|known| known.title < page.title);
            self.pages.insert(at, page);
            return;
        };
        match (&mut self.pages[known].content, page.content) {
            (Content::Rows(rows), Content::Rows(more)) => rows.extend(more),
            _ => error!("settings page `{}` is registered twice", page.id),
        }
    }

    /// The page the panel shows, with the rows of its owners.
    fn shown(&self) -> Option<(&'static str, Vec<Describe>)> {
        let rows = |page: &SettingsPage| match &page.content {
            Content::Rows(rows) => Some((page.id, rows.clone())),
            Content::Panel(_) => None,
        };
        self.pages
            .iter()
            .filter(|page| self.shown.is_none_or(|shown| shown == page.id))
            .find_map(rows)
    }
}

/// Add rows to the settings page `id`. `describe` runs while the page is shown.
pub fn register_settings_page(
    app: &mut App,
    id: &'static str,
    title: &'static str,
    describe: impl Fn(&mut Rows, &mut PanelCtx) + Send + Sync + 'static,
) {
    add(app, id, title, Content::Rows(vec![Arc::new(describe)]));
}

/// List a panel that holds the settings of its own area.
pub fn register_settings_link(
    app: &mut App,
    id: &'static str,
    title: &'static str,
    panel: &'static str,
) {
    add(app, id, title, Content::Panel(panel));
}

fn add(app: &mut App, id: &'static str, title: &'static str, content: Content) {
    app.world_mut()
        .get_resource_or_init::<SettingsPages>()
        .add(SettingsPage { id, title, content });
}

/// Open the settings of one area, such as `graphics`. An unknown page is refused
/// with the ids there are.
#[Command(default, window)]
pub struct OpenSettings {
    /// Id of the page; empty for the page shown last.
    pub page: String,
}

#[on_command(OpenSettings)]
fn on_open_settings(
    trigger: On<OpenSettings>,
    mut pages: ResMut<SettingsPages>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let mut panel = SETTINGS;
    if !trigger.page.is_empty() {
        let page = pages.pages.iter().find(|page| page.id == trigger.page);
        let page = page.ok_or_else(|| {
            let known: Vec<_> = pages.list().map(|(id, _)| id).collect();
            format!(
                "there is no settings page `{}`; there are {}",
                trigger.page,
                known.join(", ")
            )
        })?;
        match page.content {
            Content::Panel(own) => panel = own,
            Content::Rows(_) => {
                let id = page.id;
                pages.shown = Some(id);
            }
        }
    }
    commands.trigger(FocusPanel { id: panel.into() });
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_open_settings);

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
    app.init_resource::<SettingsPages>().add_systems(
        Update,
        publish
            .run_if(publication_due().or_else(resource_changed::<SettingsPages>))
            .run_if(visible),
    );
}

fn visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(SETTINGS)))
}

fn publish(world: &mut World) {
    let pages = world.resource::<SettingsPages>();
    let Some((id, owners)) = pages.shown() else {
        return;
    };
    let list = pages
        .list()
        .map(|(id, title)| {
            ExposureValue::Map(vec![
                ("key".to_owned(), id.into()),
                ("label".to_owned(), title.into()),
            ])
        })
        .collect();
    publish_property_panel(world, SETTINGS, id.to_owned(), |rows, ctx| {
        for describe in owners {
            describe(rows, ctx);
        }
    });
    world
        .resource_mut::<EngineExposures>()
        .writer(SETTINGS)
        .property("pages", ExposureValue::Array(list));
    world
        .resource_mut::<RuntimeUiForms>()
        .follow_application(CHOOSER, [("page", id.to_owned())]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owners_share_a_page_and_a_link_has_no_rows() {
        let mut app = App::new();
        register_settings_link(&mut app, "keys", "Keybindings", "input_keybindings");
        register_settings_page(&mut app, "ui", "Interface", |_, _| {});
        register_settings_page(&mut app, "ui", "Interface", |_, _| {});
        register_settings_page(&mut app, "data", "Data", |_, _| {});
        let mut pages = app.world_mut().resource_mut::<SettingsPages>();
        let ids: Vec<_> = pages.list().map(|(id, _)| id).collect();
        assert_eq!(ids, ["data", "ui", "keys"]);
        assert_eq!(pages.shown().map(|(id, _)| id), Some("data"));
        pages.shown = Some("ui");
        assert_eq!(
            pages.shown().map(|(id, rows)| (id, rows.len())),
            Some(("ui", 2))
        );
    }
}
