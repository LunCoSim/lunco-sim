//! Which rows of lists and trees the user opened or closed.
//!
//! The owner of a list says how a row starts and asks [`RuntimeUiFolds`]
//! whether it is open now; a press on the row sends [`ToggleRuntimeUiRow`].

use super::*;
use lunco_core::{Command, on_command};

/// The rows that are not as they started, by list.
#[derive(Resource, Default)]
pub struct RuntimeUiFolds(HashMap<String, HashSet<String>>);

impl RuntimeUiFolds {
    /// Whether `row` of `list` is open, when it starts as `first`.
    pub fn is_open(&self, list: &str, row: &str, first: bool) -> bool {
        self.0.get(list).is_some_and(|rows| rows.contains(row)) != first
    }

    /// Open `row` of `list`, which starts as `first`.
    pub fn open(&mut self, list: &str, row: &str, first: bool) {
        if !self.is_open(list, row, first) {
            let rows = self.0.entry(list.to_owned()).or_default();
            if !rows.remove(row) {
                rows.insert(row.to_owned());
            }
        }
    }
}

/// Open a closed row of a list or tree, or close an open one.
#[Command(default, window)]
pub struct ToggleRuntimeUiRow {
    /// The list's name, usually its panel id.
    pub list: String,
    /// The row's `key`.
    pub row: String,
}

#[on_command(ToggleRuntimeUiRow)]
fn on_toggle_runtime_ui_row(trigger: On<ToggleRuntimeUiRow>, mut folds: ResMut<RuntimeUiFolds>) {
    let ToggleRuntimeUiRow { list, row } = trigger.event();
    let rows = folds.0.entry(list.clone()).or_default();
    if !rows.remove(row) {
        rows.insert(row.clone());
    }
}

lunco_core::register_commands!(on_toggle_runtime_ui_row);

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    app.init_resource::<RuntimeUiFolds>();
}
