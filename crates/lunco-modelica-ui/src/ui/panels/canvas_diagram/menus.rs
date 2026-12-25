//! What the context menus of the diagram offer, as rows whose keys the Rhai
//! policy turns into commands. A key may carry its argument after a colon.

use lunco_exposure_core::ExposureValue;
use lunco_modelica_index::index::ClassEntry;

use super::palette::library_rows;

/// The lists the rows of the canvas and the plot menu lead to.
const SIGNALS: &str = "signals";
const COLORS: [(&str, &str); 8] = [
    ("Black", "#000000"),
    ("Grey", "#808080"),
    ("Red", "#ff0000"),
    ("Orange", "#ff8000"),
    ("Green", "#008000"),
    ("Blue", "#0000ff"),
    ("Dark blue", "#00007f"),
    ("Purple", "#7f007f"),
];
/// In millimetres, as in the source; the first is the usual one.
const THICKNESSES: [&str; 5] = ["0.25", "0.5", "0.75", "1", "2"];

/// A row of a menu that shows the rows with the same `list`.
struct Item {
    list: Option<&'static str>,
    key: String,
    label: String,
    opens: Option<&'static str>,
    enabled: bool,
}

fn item(key: &str, label: &str) -> Item {
    Item {
        list: None,
        key: key.to_owned(),
        label: label.to_owned(),
        opens: None,
        enabled: true,
    }
}

impl Item {
    fn within(self, list: &'static str) -> Self {
        Self {
            list: Some(list),
            ..self
        }
    }

    fn opens(self, list: &'static str) -> Self {
        Self {
            opens: Some(list),
            ..self
        }
    }

    /// Changes the source, so it needs one that may be changed.
    fn edits(self, writable: bool) -> Self {
        Self {
            enabled: writable,
            ..self
        }
    }

    fn row(self) -> ExposureValue {
        let mut fields = vec![
            ("key".to_owned(), self.key.into()),
            ("label".to_owned(), self.label.into()),
            ("disabled".to_owned(), (!self.enabled).to_string().into()),
        ];
        if let Some(list) = self.list {
            fields.push(("list".to_owned(), list.into()));
        }
        if let Some(opens) = self.opens {
            fields.push(("opens".to_owned(), opens.into()));
        }
        ExposureValue::Map(fields)
    }
}

/// The signals a plot can show, or that there are none yet.
fn signal_items(signals: &[String], verb: &str) -> Vec<Item> {
    if signals.is_empty() {
        let none = item("", "No signals yet: run a simulation");
        return vec![none.edits(false).within(SIGNALS)];
    }
    let items = signals.iter();
    let items = items.map(|path| item(&format!("{verb}:{path}"), path).within(SIGNALS));
    items.collect()
}

fn rows(items: Vec<Item>) -> ExposureValue {
    ExposureValue::Array(items.into_iter().map(Item::row).collect())
}

/// The menus of components, texts and plots, by the `menu` of their row.
pub(super) fn node_rows(signals: &[String], writable: bool) -> ExposureValue {
    let mut items = vec![
        item("open", "Open class").within("component"),
        item("delete", "Delete").within("component").edits(writable),
        item("delete", "Delete").within("text").edits(writable),
        item("signal", "Show signal").within("plot").opens(SIGNALS),
        item("bind:", "Show no signal").within("plot"),
        item("delete", "Delete").within("plot"),
    ];
    items.extend(signal_items(signals, "bind"));
    rows(items)
}

pub(super) fn wire_rows(writable: bool) -> ExposureValue {
    let mut items = vec![
        item("bend.add", "Add a bend here"),
        item("bend.remove", "Remove the nearest bend"),
        item("reverse", "Reverse direction"),
        item("color", "Colour").opens("colors"),
        item("thickness", "Thickness").opens("thicknesses"),
        item("shape", "Shape").opens("shapes"),
        item("delete", "Delete"),
        item("smooth:false", "Straight pieces").within("shapes"),
        item("smooth:true", "Smooth curve").within("shapes"),
    ];
    let colors = COLORS.iter();
    items
        .extend(colors.map(|(name, color)| item(&format!("color:{color}"), name).within("colors")));
    let widths = THICKNESSES.iter();
    items.extend(widths.map(|width| {
        item(&format!("thickness:{width}"), &format!("{width} mm")).within("thicknesses")
    }));
    rows(items.into_iter().map(|item| item.edits(writable)).collect())
}

pub(super) fn canvas_rows(
    classes: &'static [ClassEntry],
    show_partial: bool,
    signals: &[String],
    writable: bool,
) -> ExposureValue {
    let library = library_rows(classes, show_partial);
    let mut items = vec![
        item("library", "Add component")
            .opens(super::palette::LIBRARY)
            .edits(writable && !library.is_empty()),
        item("plot", "Add plot").opens(SIGNALS),
        item("fit", "Fit all"),
        item("zoom", "Reset zoom"),
        item("plot:", "Empty plot (choose its signal later)").within(SIGNALS),
    ];
    items.extend(signal_items(signals, "plot"));
    let mut all: Vec<_> = items.into_iter().map(Item::row).collect();
    all.extend(library.into_iter().map(|fields| {
        let fields = fields.into_iter().filter(|(_, value)| !value.is_empty());
        let fields = fields.map(|(name, value)| (name.to_owned(), value.into()));
        ExposureValue::Map(fields.collect())
    }));
    ExposureValue::Array(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field<'a>(row: &'a ExposureValue, name: &str) -> Option<&'a str> {
        let ExposureValue::Map(fields) = row else {
            panic!("a row is a map");
        };
        let field = fields.iter().find(|(field, _)| field == name);
        field.map(|(_, value)| match value {
            ExposureValue::Text(text) => text.as_str(),
            _ => panic!("a field is a text"),
        })
    }

    fn disabled(rows: &ExposureValue, key: &str) -> bool {
        let ExposureValue::Array(rows) = rows else {
            panic!("rows are an array");
        };
        let mut rows = rows.iter();
        let row = rows.find(|row| field(row, "key") == Some(key)).unwrap();
        field(row, "disabled") == Some("true")
    }

    #[test]
    fn a_read_only_source_offers_no_edits() {
        let signals = ["tank.level".to_owned()];
        let nodes = node_rows(&signals, false);
        assert!(disabled(&nodes, "delete"));
        assert!(!disabled(&nodes, "open"));
        assert!(!disabled(&nodes, "bind:tank.level"));
        assert!(disabled(&wire_rows(false), "bend.add"));
        assert!(!disabled(&wire_rows(true), "bend.add"));
        assert!(disabled(&node_rows(&[], true), ""));
    }
}
