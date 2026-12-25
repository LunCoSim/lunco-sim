//! The library classes the "Add component" menu offers, by package, and the
//! limits of a projection.

use std::collections::{BTreeMap, BTreeSet};

use bevy::prelude::*;
use lunco_modelica_index::index::ClassEntry;

/// The list with the top packages; a package's own is this, a colon and its name.
pub(super) const LIBRARY: &str = "library";

/// Add-component menu visibility for classes that cannot be instantiated.
#[derive(Resource, Debug, Clone, PartialEq, Default)]
pub struct PaletteSettings {
    /// Include classes carrying Modelica's `partial` prefix.
    pub show_partial_classes: bool,
}

/// Soft guards for the canvas projection. Prevent accidental
/// attempts to diagram huge packages without getting in the way of
/// deeply composed real models. Exposed via the Settings dropdown.
#[derive(Resource, Debug, Clone, PartialEq)]
pub struct DiagramProjectionLimits {
    /// Maximum component count the projector will accept before
    /// returning `None`. Default
    /// [`crate::ui::panels::canvas_projection::DEFAULT_MAX_DIAGRAM_NODES`]
    /// (1000). Users building power-system or multi-body models
    /// with hundreds of components can raise this in Settings.
    pub max_nodes: usize,
    /// Wall-clock deadline for a single projection task. If the bg
    /// task hasn't resolved within this window, the poll loop
    /// flips the task's `cancel` flag AND drops the handle. Task
    /// finishes (waste, but bounded), result is discarded, canvas
    /// stays empty with a "projection timed out" overlay.
    ///
    /// Deliberately high (60 s default) — only catches truly
    /// catastrophic work, not normal drill-ins. Raise in Settings
    /// if you're profiling something slow on purpose.
    pub max_duration: std::time::Duration,
}

impl Default for DiagramProjectionLimits {
    fn default() -> Self {
        Self {
            max_nodes: crate::ui::panels::canvas_projection::DEFAULT_MAX_DIAGRAM_NODES,
            max_duration: std::time::Duration::from_secs(60),
        }
    }
}

#[derive(Default)]
struct Package<'a> {
    packages: BTreeSet<&'a str>,
    classes: BTreeMap<&'a str, &'a ClassEntry>,
}

/// A menu row for each package and class, packages first. Partial classes are
/// templates and no parts, and packages with nothing to offer are left out. A
/// class leads to no list: its `opens` is empty.
pub(super) fn library_rows(
    classes: &[ClassEntry],
    show_partial: bool,
) -> Vec<[(&'static str, String); 4]> {
    let mut lists: BTreeMap<&str, Package> = BTreeMap::new();
    for class in classes {
        if class.partial && !show_partial {
            continue;
        }
        let split = |path| str::rsplit_once(path, '.').unwrap_or(("", path));
        let (mut package, name) = split(&class.name);
        lists
            .entry(package)
            .or_default()
            .classes
            .insert(name, class);
        while !package.is_empty() {
            let (parent, name) = split(package);
            let known = !lists.entry(parent).or_default().packages.insert(name);
            if known {
                break;
            }
            package = parent;
        }
    }
    let list = |package: &str| match package {
        "" => LIBRARY.to_owned(),
        package => format!("{LIBRARY}:{package}"),
    };
    let mut rows = Vec::new();
    for (path, package) in &lists {
        for name in &package.packages {
            let inside = match *path {
                "" => list(name),
                path => list(&format!("{path}.{name}")),
            };
            rows.push([
                ("list", list(path)),
                ("key", inside.clone()),
                ("label", (*name).to_owned()),
                ("opens", inside),
            ]);
        }
        for (name, class) in &package.classes {
            let mark = class.icon_text.as_deref().unwrap_or_default();
            rows.push([
                ("list", list(path)),
                ("key", format!("add:{}", class.name)),
                ("label", format!("{mark}  {name}").trim_start().to_owned()),
                ("opens", String::new()),
            ]);
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_visibility_uses_partial_metadata_without_namespace_guesses() {
        let source = "package Icons model Device Real state; end Device; partial class Template end Template; end Icons;";
        let ast = rumoca_phase_parse::parse_to_ast(source, "palette.mo").unwrap();
        let mut index = lunco_modelica_index::index::ModelicaIndex::new();
        index.rebuild_from_ast(&ast);
        let device = index.classes.get("Icons.Device").unwrap();
        let template = index.classes.get("Icons.Template").unwrap();
        assert!(!device.partial);
        assert!(template.partial);
        let classes = [device.clone(), template.clone()];
        let keys = |show_partial| {
            let rows = library_rows(&classes, show_partial).into_iter();
            rows.map(|[_, (_, key), ..]| key).collect::<Vec<_>>()
        };
        assert_eq!(keys(false), ["library:Icons", "add:Icons.Device"]);
        assert_eq!(
            keys(true),
            ["library:Icons", "add:Icons.Device", "add:Icons.Template"]
        );
    }

    #[test]
    fn a_package_leads_to_its_own_list() {
        let source = "package A package B model C Real x; end C; end B; end A;";
        let ast = rumoca_phase_parse::parse_to_ast(source, "palette.mo").unwrap();
        let mut index = lunco_modelica_index::index::ModelicaIndex::new();
        index.rebuild_from_ast(&ast);
        let class = index.classes.get("A.B.C").unwrap().clone();
        let rows = library_rows(&[class], false);
        let place = |row: &[(&str, String); 4]| [row[0].1.clone(), row[3].1.clone()];
        let places: Vec<_> = rows.iter().map(place).collect();
        assert_eq!(
            places,
            [
                ["library", "library:A"],
                ["library:A", "library:A.B"],
                ["library:A.B", ""],
            ]
        );
    }
}
