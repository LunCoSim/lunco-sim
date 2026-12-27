//! Panels that are one searchable tree.
//!
//! The owner of a panel hands [`TreePanels`] all its rows in the order they show,
//! a branch before what it holds, and one function that is told what the user
//! does to a row. Folding, searching, scrolling to the selection and the
//! publication to `ui/tree_panel.html` happen here, so a panel only knows its own
//! data. A tree whose notes keep changing gives its rows without them and, with
//! [`TreePanels::set_notes`], the notes of the rows its table has mounted. [`ActOnTreeRow`] does what the pointer and the keyboard do.

use super::*;
use lunco_core::{Command, on_command};

/// The levels of a tree whose branches start open.
const OPEN_LEVELS: usize = 2;

/// Something the user did to a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeAct {
    /// A click or Space.
    Press,
    /// The same with Shift or Ctrl held: add the row to the selection or take it
    /// out.
    Add,
    /// A double click or Enter.
    Open,
    /// The key of an item of the row's menu.
    Menu(String),
    /// The new name.
    Rename(String),
    /// The pointer began to drag the row.
    Drag,
}

/// Told what the user did to the row of this key.
pub type TreeHandler = fn(&mut World, &str, TreeAct);

/// One row of a tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeRow {
    /// Names the row in this tree for as long as it is the same thing.
    pub key: String,
    pub label: String,
    /// How many branches the row is inside.
    pub depth: usize,
    /// Whether a branch starts open; `None` for a leaf. While a branch is closed,
    /// what it holds may be left out.
    pub branch: Option<bool>,
    /// Shown behind the label.
    pub note: String,
    /// Shown while the pointer rests on the row.
    pub hint: String,
    /// The class `table-row-<class>`.
    pub class: &'static str,
    /// The list of the row's menu items, one of those given to [`add_tree_panel`].
    pub menu: &'static str,
    /// The text that editing the name starts with; empty when it cannot change.
    pub rename: String,
    pub drag: bool,
    /// What a search looks in besides the label.
    pub search: String,
}

impl TreeRow {
    pub fn leaf(key: impl Into<String>, depth: usize, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            depth,
            ..Default::default()
        }
    }

    /// A branch that starts open when it is one of the first levels.
    pub fn branch(key: impl Into<String>, depth: usize, label: impl Into<String>) -> Self {
        Self {
            branch: Some(depth < OPEN_LEVELS),
            ..Self::leaf(key, depth, label)
        }
    }

    fn matches(&self, needle: &str) -> bool {
        self.label.to_lowercase().contains(needle) || self.search.to_lowercase().contains(needle)
    }

    fn publish(&self, open: Option<bool>) -> ExposureValue {
        let mut fields = vec![
            ("key".to_owned(), ExposureValue::from(self.key.clone())),
            ("label".to_owned(), self.label.clone().into()),
        ];
        if self.depth > 0 {
            fields.push(("depth".to_owned(), self.depth.to_string().into()));
        }
        if let Some(open) = open {
            fields.push(("open".to_owned(), open.into()));
        }
        if self.drag {
            fields.push(("drag".to_owned(), true.into()));
        }
        for (name, value) in [
            ("note", self.note.as_str()),
            ("hint", &self.hint),
            ("class", self.class),
            ("menu", self.menu),
            ("rename", &self.rename),
        ] {
            if !value.is_empty() {
                fields.push((name.to_owned(), value.into()));
            }
        }
        ExposureValue::Map(fields)
    }
}

/// An item of the menus of a tree's rows.
#[derive(Clone, Copy, Debug)]
pub struct TreeMenuItem {
    /// Rows with this `menu` have the item.
    pub list: &'static str,
    /// `rename` edits the row's name in place; the owner is told of any other.
    pub key: &'static str,
    pub label: &'static str,
}

/// What a tree's panel says besides its rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeText {
    pub note: String,
    pub problem: String,
    /// Shown in place of the tree while it has no rows.
    pub empty_title: String,
    pub empty_note: String,
    /// The label and the action of a button below them.
    pub empty_action: Option<(&'static str, &'static str)>,
}

struct TreePanel {
    handler: TreeHandler,
    menus: &'static [TreeMenuItem],
    shown: bool,
    /// `None` until the owner gives them after the panel appeared.
    rows: Option<Vec<TreeRow>>,
    selected: Vec<String>,
    text: TreeText,
    search: String,
    /// The branches around the last selected row are yet to be opened.
    reveal: bool,
    stale: bool,
    /// Key and note of the rows in view, of a tree that gives them apart.
    notes: Option<Vec<(String, String)>>,
    notes_stale: bool,
}

/// The tree panels by panel id, which is also the exposure namespace, the form id
/// and the fold list.
#[derive(Resource, Default)]
pub struct TreePanels(BTreeMap<&'static str, TreePanel>);

impl TreePanels {
    /// Whether `panel` is on screen without rows. The rows of a hidden panel are
    /// dropped, so this is when its owner gives them again.
    pub fn wants_rows(&self, panel: &str) -> bool {
        self.0
            .get(panel)
            .is_some_and(|tree| tree.shown && tree.rows.is_none())
    }

    pub fn is_shown(&self, panel: &str) -> bool {
        self.0.get(panel).is_some_and(|tree| tree.shown)
    }

    /// Give the rows other menus than those the panel was added with, for a panel
    /// that shows different trees.
    pub fn set_menus(&mut self, panel: &str, menus: &'static [TreeMenuItem]) {
        if let Some(tree) = self.0.get_mut(panel)
            && !std::ptr::eq(tree.menus, menus)
        {
            tree.menus = menus;
            tree.stale = true;
        }
    }

    /// Show `rows`. A hidden panel takes none.
    pub fn show(&mut self, panel: &str, rows: Vec<TreeRow>, text: TreeText) {
        if let Some(tree) = self.0.get_mut(panel)
            && tree.shown
            && (tree.rows.as_ref() != Some(&rows) || tree.text != text)
        {
            tree.rows = Some(rows);
            tree.text = text;
            tree.stale = true;
        }
    }

    /// Say what the panel says besides its rows.
    pub fn set_text(&mut self, panel: &str, text: TreeText) {
        if let Some(tree) = self.0.get_mut(panel)
            && tree.text != text
        {
            tree.text = text;
            tree.stale = true;
        }
    }

    /// Give the notes of the rows in view, each with its row's key, as the data
    /// source `notes`. The table of the panel names it as `live`, and
    /// [`RuntimeUiTableViews`] lists the rows in view.
    pub fn set_notes(&mut self, panel: &str, notes: Vec<(String, String)>) {
        if let Some(tree) = self.0.get_mut(panel)
            && tree.shown
            && tree.notes.as_ref() != Some(&notes)
        {
            tree.notes = Some(notes);
            tree.notes_stale = true;
        }
    }

    /// Mark the selected rows, the one selected last at the end. A new selection is
    /// scrolled into view.
    pub fn select(&mut self, panel: &str, keys: Vec<String>) {
        if let Some(tree) = self.0.get_mut(panel)
            && tree.selected != keys
        {
            tree.selected = keys;
            tree.reveal = true;
            tree.stale = true;
        }
    }
}

/// The branches around the row `key`, outermost first.
fn around<'a>(rows: &'a [TreeRow], key: &str) -> Vec<&'a TreeRow> {
    let Some(at) = rows.iter().position(|row| row.key == key) else {
        return Vec::new();
    };
    let mut depth = rows[at].depth;
    let mut found = Vec::new();
    for row in rows[..at].iter().rev() {
        if row.depth < depth {
            depth = row.depth;
            found.push(row);
        }
    }
    found.reverse();
    found
}

/// The rows to show and whether each is open. A search shows the rows that match,
/// the branches around them and all that is in a branch that matches.
fn shown_rows<'a>(
    rows: &'a [TreeRow],
    search: &str,
    is_open: impl Fn(&TreeRow, bool) -> bool,
) -> Vec<(&'a TreeRow, Option<bool>)> {
    let needle = search.trim().to_lowercase();
    let mut shown = Vec::new();
    if needle.is_empty() {
        let mut closed: Option<usize> = None;
        for row in rows {
            if closed.is_some_and(|depth| row.depth > depth) {
                continue;
            }
            let open = row.branch.map(|first| is_open(row, first));
            closed = (open == Some(false)).then_some(row.depth);
            shown.push((row, open));
        }
        return shown;
    }
    let mut keep = vec![false; rows.len()];
    let mut inside: Option<usize> = None;
    for (at, row) in rows.iter().enumerate() {
        if inside.is_some_and(|depth| row.depth > depth) {
            keep[at] = true;
            continue;
        }
        keep[at] = row.matches(&needle);
        inside = keep[at].then_some(row.depth);
    }
    // A branch stays when a row after it, up to the next one as deep, stays.
    let mut wanted: Vec<usize> = Vec::new();
    for (at, row) in rows.iter().enumerate().rev() {
        while wanted.last().is_some_and(|depth| *depth > row.depth + 1) {
            wanted.pop();
        }
        if wanted.last() == Some(&(row.depth + 1)) {
            wanted.pop();
            keep[at] = true;
        }
        if keep[at] && wanted.last() != Some(&row.depth) {
            wanted.push(row.depth);
        }
    }
    for (row, keep) in rows.iter().zip(keep) {
        if keep {
            shown.push((row, row.branch.map(|_| true)));
        }
    }
    shown
}

fn publish_tree_panels(
    mut trees: ResMut<TreePanels>,
    mut folds: ResMut<RuntimeUiFolds>,
    mut forms: ResMut<RuntimeUiForms>,
    mut exposures: ResMut<EngineExposures>,
    workbench: Option<Res<lunco_workbench_core::WorkbenchSnapshot>>,
) {
    let folded = folds.is_changed();
    for (panel, tree) in &mut trees.bypass_change_detection().0 {
        let panel: &'static str = panel;
        let shown = workbench
            .as_ref()
            .is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(panel)));
        if tree.shown != shown {
            tree.shown = shown;
            tree.stale = true;
            if shown {
                tree.reveal = true;
                if forms.application_value(panel, "search").is_none() {
                    forms.publish_application(panel, [("search", String::new())]);
                }
            } else {
                tree.rows = None;
                tree.notes = None;
            }
        }
        if std::mem::take(&mut tree.notes_stale)
            && let Some(notes) = &tree.notes
        {
            let notes = notes
                .iter()
                .map(|(key, note)| ExposureValue::row(key, &[("note", note)]))
                .collect();
            exposures
                .writer(panel)
                .property("notes", ExposureValue::Array(notes));
        }
        let search = forms.application_value(panel, "search").unwrap_or_default();
        if tree.search != search {
            tree.search = search.to_owned();
            tree.stale = true;
        }
        if !tree.stale && !(folded && shown) {
            continue;
        }
        tree.stale = false;
        let rows = tree.rows.as_deref().unwrap_or_default();
        if tree.reveal && !rows.is_empty() {
            tree.reveal = false;
            if let Some(key) = tree.selected.last() {
                for row in around(rows, key) {
                    folds.open(panel, &row.key, row.branch.unwrap_or(true));
                }
            }
        }
        let listed: Vec<ExposureValue> = shown_rows(rows, &tree.search, |row, first| {
            folds.is_open(panel, &row.key, first)
        })
        .into_iter()
        .map(|(row, open)| row.publish(open))
        .collect();
        let selected = tree
            .selected
            .iter()
            .map(|key| ExposureValue::row(key, &[]))
            .collect();
        let menus = tree
            .menus
            .iter()
            .map(|item| ExposureValue::row(item.key, &[("list", item.list), ("label", item.label)]))
            .collect();
        let text = &tree.text;
        let empty = tree.rows.is_some() && rows.is_empty() && !text.empty_title.is_empty();
        exposures.retain_across_scenes(panel);
        let mut surface = exposures.writer(panel);
        surface.visible(true);
        surface.property("rows", ExposureValue::Array(listed));
        surface.property("selected", ExposureValue::Array(selected));
        surface.property("menus", ExposureValue::Array(menus));
        surface.property("tree", panel);
        surface.property("has_note", !text.note.is_empty());
        surface.property("note", text.note.clone());
        surface.property("has_problem", !text.problem.is_empty());
        surface.property("problem", text.problem.clone());
        surface.property("empty", empty);
        surface.property("empty_title", text.empty_title.clone());
        surface.property("empty_note", text.empty_note.clone());
        let (label, action) = text.empty_action.unwrap_or_default();
        surface.property("has_empty_action", !action.is_empty());
        surface.property("empty_label", label);
        surface.property("empty_action", action);
    }
}

/// Do something to a row of a tree panel, such as Entities, as a click, a key or
/// its menu does. A row that is not in the tree, or an act it does not take, is
/// refused.
#[Command(default, window)]
pub struct ActOnTreeRow {
    /// Id of the panel, such as `entity_list`.
    pub tree: String,
    /// Key of the row, as published in the panel's `rows`.
    pub row: String,
    /// `press`, `add` (to the selection), `open`, `toggle` (a branch), `menu`,
    /// `rename` or `drag`.
    pub act: String,
    /// The key of the menu item, or the new name.
    pub value: String,
}

#[on_command(ActOnTreeRow)]
fn on_act_on_tree_row(
    trigger: On<ActOnTreeRow>,
    trees: Res<TreePanels>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let ActOnTreeRow {
        tree,
        row: key,
        act,
        value,
    } = trigger.event().clone();
    let shown = trees
        .0
        .get(tree.as_str())
        .ok_or_else(|| format!("`{tree}` is not a tree panel"))?;
    let row = shown
        .rows
        .iter()
        .flatten()
        .find(|row| row.key == key)
        .ok_or_else(|| format!("`{tree}` has no row `{key}`"))?;
    let act = match act.as_str() {
        "press" => TreeAct::Press,
        "add" => TreeAct::Add,
        "open" => TreeAct::Open,
        "toggle" if row.branch.is_some() => {
            commands.trigger(ToggleRuntimeUiRow {
                list: tree,
                row: key,
            });
            return Ok(Ack::new(OpId::new()));
        }
        "toggle" => return Err(format!("`{key}` holds nothing to open")),
        "menu" => {
            let listed = |item: &TreeMenuItem| item.list == row.menu && item.key == value;
            if !shown.menus.iter().any(listed) {
                return Err(format!("the menu of `{key}` has no `{value}`"));
            }
            if value == "rename" {
                commands.trigger(RenameRuntimeUiRow { tree, row: key });
                return Ok(Ack::new(OpId::new()));
            }
            TreeAct::Menu(value)
        }
        "rename" => {
            let name = value.trim();
            if row.rename.is_empty() {
                return Err(format!("`{key}` cannot be renamed"));
            }
            if name.is_empty() {
                return Err("a name cannot be empty".to_owned());
            }
            TreeAct::Rename(name.to_owned())
        }
        "drag" if row.drag => TreeAct::Drag,
        "drag" => return Err(format!("`{key}` cannot be dragged")),
        other => return Err(format!("`{other}` is not something a row takes")),
    };
    let handler = shown.handler;
    commands.queue(move |world: &mut World| handler(world, &key, act));
    Ok(Ack::new(OpId::new()))
}

lunco_core::register_commands!(on_act_on_tree_row);

/// Owners give their rows before this set, which publishes them.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TreePanelSet;

/// Make `panel` a tree whose owner is `handler`.
pub fn add_tree_panel(
    app: &mut App,
    panel: &'static str,
    menus: &'static [TreeMenuItem],
    handler: TreeHandler,
) {
    app.world_mut()
        .get_resource_or_init::<TreePanels>()
        .0
        .insert(
            panel,
            TreePanel {
                handler,
                menus,
                shown: false,
                rows: None,
                selected: Vec::new(),
                text: TreeText::default(),
                search: String::new(),
                reveal: false,
                stale: false,
                notes: None,
                notes_stale: false,
            },
        );
}

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    app.init_resource::<TreePanels>().add_systems(
        Update,
        publish_tree_panels
            .in_set(TreePanelSet)
            .before(lunco_core::RuntimeCycleSet::Ui),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<TreeRow> {
        vec![
            TreeRow::branch("rover", 0, "Rover"),
            TreeRow {
                branch: Some(false),
                ..TreeRow::branch("body", 1, "Body")
            },
            TreeRow::leaf("lamp", 2, "Lamp"),
            TreeRow::leaf("wheel", 1, "Wheel"),
            TreeRow::branch("base", 0, "Base"),
            TreeRow::leaf("mast", 1, "Mast"),
        ]
    }

    fn keys(search: &str) -> Vec<String> {
        let rows = rows();
        shown_rows(&rows, search, |_, first| first)
            .into_iter()
            .map(|(row, _)| row.key.clone())
            .collect()
    }

    #[test]
    fn a_closed_branch_hides_what_it_holds() {
        assert_eq!(keys(""), ["rover", "body", "wheel", "base", "mast"]);
    }

    #[test]
    fn a_search_keeps_the_branches_around_a_match_and_all_inside_one() {
        assert_eq!(keys("lamp"), ["rover", "body", "lamp"]);
        assert_eq!(keys(" BODY "), ["rover", "body", "lamp"]);
        assert_eq!(keys("mast"), ["base", "mast"]);
        assert_eq!(keys("wheel"), ["rover", "wheel"]);
        assert_eq!(keys("rover").len(), 4);
        assert!(keys("moon").is_empty());
    }

    #[test]
    fn the_branches_around_a_row_come_outermost_first() {
        let rows = rows();
        let found: Vec<_> = around(&rows, "lamp").iter().map(|row| &row.key).collect();
        assert_eq!(found, ["rover", "body"]);
        assert!(around(&rows, "gone").is_empty());
    }
}
