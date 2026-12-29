//! The rows of the workbench's menus, as data.
//!
//! A contributor describes its rows with [`MenuRows`]; the shell shows them, lists
//! them for `InspectMenus` and runs one by its key. A key is the path of the row,
//! such as `file.network.leave`, so it is unique and says where the row is.

use std::sync::Arc;

use crate::{HudVisibility, MenuCtx};

type Run = Arc<dyn Fn(&mut MenuCtx) + Send + Sync>;

/// What a row shows before its label.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuMark {
    /// Nothing.
    #[default]
    None,
    /// A box, ticked while the thing is on.
    Check(bool),
    /// A dot, filled for the one of its neighbours that is in use.
    Radio(bool),
}

/// What a row does.
#[derive(Clone)]
pub enum MenuKind {
    /// A line between groups of rows.
    Separator,
    /// Text that cannot be chosen.
    Note,
    /// Runs something.
    Action(Run),
    /// Leads to more rows.
    Menu(Vec<MenuEntry>),
}

/// One row of a menu.
#[derive(Clone)]
pub struct MenuEntry {
    /// The path of the row.
    pub key: String,
    pub label: String,
    /// Shown when the pointer rests on the row.
    pub hint: String,
    /// The keys that do the same, as text.
    pub shortcut: String,
    pub mark: MenuMark,
    /// Why the row cannot be chosen now.
    pub disabled: Option<String>,
    /// The menu stays open after a choice.
    pub stays: bool,
    pub kind: MenuKind,
}

impl MenuEntry {
    fn new(key: String, label: String, kind: MenuKind) -> Self {
        Self {
            key,
            label,
            hint: String::new(),
            shortcut: String::new(),
            mark: MenuMark::None,
            disabled: None,
            stays: false,
            kind,
        }
    }

    /// Say more when the pointer rests on the row.
    pub fn hint(&mut self, text: impl Into<String>) -> &mut Self {
        self.hint = text.into();
        self
    }

    /// Show the keys that do the same.
    pub fn shortcut(&mut self, keys: impl Into<String>) -> &mut Self {
        self.shortcut = keys.into();
        self
    }

    /// Show whether the thing is on.
    pub fn check(&mut self, on: bool) -> &mut Self {
        self.mark = MenuMark::Check(on);
        self
    }

    /// Show whether this is the one of its neighbours in use.
    pub fn radio(&mut self, on: bool) -> &mut Self {
        self.mark = MenuMark::Radio(on);
        self
    }

    /// Offer the row only while `on`, and else say why not.
    pub fn enabled(&mut self, on: bool, why_not: impl Into<String>) -> &mut Self {
        self.disabled = (!on).then(|| why_not.into());
        self
    }

    /// Keep the menu open after a choice, for a row the user tries out.
    pub fn stay_open(&mut self) -> &mut Self {
        self.stays = true;
        self
    }

    /// The rows it leads to.
    pub fn children(&self) -> &[MenuEntry] {
        match &self.kind {
            MenuKind::Menu(rows) => rows,
            _ => &[],
        }
    }

    /// Whether the row can be chosen or opened, unless it is disabled.
    pub fn is_choice(&self) -> bool {
        matches!(self.kind, MenuKind::Action(_) | MenuKind::Menu(_))
    }
}

/// The part of a key that stands for `label`.
pub fn menu_id(label: &str) -> String {
    let mut id = String::new();
    for c in label.chars() {
        if c.is_alphanumeric() {
            id.extend(c.to_lowercase());
        } else if !id.is_empty() && !id.ends_with('_') {
            id.push('_');
        }
    }
    let id = id.trim_end_matches('_');
    if id.is_empty() { "item" } else { id }.to_owned()
}

/// Collects the rows of one menu.
pub struct MenuRows {
    key: String,
    rows: Vec<MenuEntry>,
}

impl MenuRows {
    /// The rows of the menu `key`.
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            rows: Vec::new(),
        }
    }

    /// The rows, without separators that part nothing.
    pub fn finish(self) -> Vec<MenuEntry> {
        let mut rows: Vec<MenuEntry> = Vec::with_capacity(self.rows.len());
        for row in self.rows {
            let separates = matches!(row.kind, MenuKind::Separator);
            let after_nothing = rows
                .last()
                .is_none_or(|last| matches!(last.kind, MenuKind::Separator));
            if !(separates && after_nothing) {
                rows.push(row);
            }
        }
        if matches!(rows.last().map(|row| &row.kind), Some(MenuKind::Separator)) {
            rows.pop();
        }
        rows
    }

    fn push(&mut self, id: &str, label: String, kind: MenuKind) -> &mut MenuEntry {
        let mut key = format!("{}.{id}", self.key);
        let mut again = 1;
        while self.rows.iter().any(|row| row.key == key) {
            again += 1;
            key = format!("{}.{id}_{again}", self.key);
        }
        self.rows.push(MenuEntry::new(key, label, kind));
        let last = self.rows.len() - 1;
        &mut self.rows[last]
    }

    /// A row that runs something.
    pub fn item(
        &mut self,
        id: &str,
        label: impl Into<String>,
        run: impl Fn(&mut MenuCtx) + Send + Sync + 'static,
    ) -> &mut MenuEntry {
        self.push(id, label.into(), MenuKind::Action(Arc::new(run)))
    }

    /// A row that leads to more rows. It is disabled while there are none.
    pub fn menu(
        &mut self,
        id: &str,
        label: impl Into<String>,
        describe: impl FnOnce(&mut MenuRows),
    ) -> &mut MenuEntry {
        let mut rows = MenuRows::new(format!("{}.{id}", self.key));
        describe(&mut rows);
        let rows = rows.finish();
        let empty = rows.is_empty();
        self.push(id, label.into(), MenuKind::Menu(rows))
            .enabled(!empty, "Nothing to choose yet")
    }

    /// Text that cannot be chosen.
    pub fn note(&mut self, text: impl Into<String>) -> &mut MenuEntry {
        self.push("note", text.into(), MenuKind::Note)
    }

    /// Part the rows before from those after.
    pub fn separator(&mut self) {
        self.push("separator", String::new(), MenuKind::Separator);
    }

    /// The row of a HUD: what it does now, and its automatic, show and hide
    /// choices. Whether it is available does not limit the choice.
    pub fn hud(
        &mut self,
        id: &str,
        title: impl Into<String>,
        visibility: HudVisibility,
        preference: Option<bool>,
        choose: impl Fn(&mut MenuCtx, Option<bool>) + Clone + Send + Sync + 'static,
    ) -> &mut MenuEntry {
        let state = if !visibility.available {
            "unavailable"
        } else if visibility.enabled {
            "visible"
        } else {
            "hidden"
        };
        self.menu(id, format!("{} · {state}", title.into()), |menu| {
            for (id, label, value) in [
                ("auto", "Automatic", None),
                ("show", "Show", Some(true)),
                ("hide", "Hide", Some(false)),
            ] {
                let choose = choose.clone();
                menu.item(id, label, move |ctx| choose(ctx, value))
                    .radio(preference == value)
                    .stay_open();
            }
        })
    }

    /// Add the rows of another builder of the same menu.
    pub fn extend(&mut self, rows: Vec<MenuEntry>) {
        for mut row in rows {
            let id = row.key.rsplit('.').next().unwrap_or_default().to_owned();
            let kept = self.push(&id, String::new(), MenuKind::Note);
            row.key = std::mem::take(&mut kept.key);
            *kept = row;
        }
    }
}

/// Find a row by its key.
pub fn find_menu_entry<'a>(rows: &'a [MenuEntry], key: &str) -> Option<&'a MenuEntry> {
    rows.iter().find_map(|row| {
        if row.key == key {
            return Some(row);
        }
        let inside = key
            .strip_prefix(row.key.as_str())
            .is_some_and(|rest| rest.starts_with('.'));
        inside.then(|| find_menu_entry(row.children(), key))?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_the_path_of_its_row() {
        let mut menu = MenuRows::new("file");
        menu.separator();
        menu.item("save", "Save", |_| {})
            .shortcut("Ctrl+S")
            .enabled(false, "No document open");
        menu.separator();
        menu.separator();
        menu.menu("recent", "Open Recent", |menu| {
            menu.item("a_b", "A b", |_| {});
            menu.item("a_b", "a-b", |_| {});
        });
        menu.menu("empty", "Empty", |_| {});
        menu.separator();
        let rows = menu.finish();
        let shown: Vec<_> = rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(
            shown,
            ["file.save", "file.separator_2", "file.recent", "file.empty"]
        );
        assert_eq!(rows[0].disabled.as_deref(), Some("No document open"));
        assert!(rows[2].disabled.is_none());
        assert!(rows[3].disabled.is_some(), "an empty menu cannot be opened");
        let second = find_menu_entry(&rows, "file.recent.a_b_2").unwrap();
        assert_eq!(second.label, "a-b");
        assert!(find_menu_entry(&rows, "file.recen").is_none());
        assert!(find_menu_entry(&rows, "file.recent.none").is_none());
        assert_eq!(menu_id("+ New graph HUD…"), "new_graph_hud");
    }

    #[test]
    fn a_hud_offers_its_choices_while_it_is_unavailable() {
        let mut menu = MenuRows::new("view.huds");
        let visibility = HudVisibility {
            enabled: true,
            available: false,
        };
        menu.hud("clock", "Time", visibility, Some(true), |_, _| {});
        let rows = menu.finish();
        assert_eq!(rows[0].label, "Time · unavailable");
        assert!(rows[0].disabled.is_none());
        let marks: Vec<_> = rows[0].children().iter().map(|row| row.mark).collect();
        assert_eq!(
            marks,
            [
                MenuMark::Radio(false),
                MenuMark::Radio(true),
                MenuMark::Radio(false)
            ]
        );
    }
}
