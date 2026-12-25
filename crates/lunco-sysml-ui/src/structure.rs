//! The SysML view of the Twin panel: the packages, parts, ports, items, interfaces
//! and connections of the model, one inside another.

use bevy::prelude::*;
use lunco_ui::{TreeAct, TreeMenuItem, TreeRow};
use lunco_workbench_browser::{BrowserRows, BrowserSection};
use lunco_workbench_core::commands::FocusPanel;

use crate::details::{DETAILS, kind_label};
use crate::requirements::{Chosen, source_request};
use crate::view_model::{
    AnalysisState, ModelElementView, ModelStructureNodeView, SysmlRequirementsViewModel,
};

const ELEMENT: &str = "sysml:";

pub(crate) const STRUCTURE: BrowserSection = BrowserSection {
    id: "lunco.sysml.model",
    title: "SysML model",
    order: 110,
    menus: &[
        TreeMenuItem {
            list: "element",
            key: "details",
            label: "Show its details",
        },
        TreeMenuItem {
            list: "element",
            key: "source",
            label: "Open the source",
        },
    ],
    changed: |world| {
        world.is_resource_changed::<SysmlRequirementsViewModel>()
            || world.is_resource_changed::<Chosen>()
    },
    rows: structure_rows,
    act,
};

/// The model may declare a name twice; the element's number tells them apart then.
fn key(model: &SysmlRequirementsViewModel, element: &ModelElementView) -> String {
    let first = model.element(&element.qualified_name);
    if first.is_some_and(|first| first.handle == element.handle) {
        format!("{ELEMENT}{}", element.qualified_name)
    } else {
        format!(
            "{ELEMENT}{}#{}",
            element.qualified_name, element.handle.element_id
        )
    }
}

fn structure_rows(world: &mut World, _search: &str) -> BrowserRows {
    let model = world.resource::<SysmlRequirementsViewModel>();
    let mut found = BrowserRows::default();
    match &model.state {
        AnalysisState::NoActiveTwin => {
            found.text.empty_title = "No Twin open".to_owned();
            found.text.empty_note = "Open a Twin with SysML sources to see its model.".to_owned();
            found.text.empty_action = Some(("Open Twin…", "twin.choose"));
        }
        AnalysisState::Waiting => {
            found.text.empty_title = "Reading the SysML sources…".to_owned();
        }
        AnalysisState::NoSources => {
            found.text.empty_title = "No SysML model".to_owned();
            found.text.empty_note = "This Twin has no .sysml or .kerml sources.".to_owned();
        }
        AnalysisState::Failed(errors) => found.text.problem = errors.join("\n"),
        AnalysisState::Ready if model.model_structure.is_empty() => {
            found.text.empty_title = "No structure".to_owned();
            found.text.empty_note = "The sources declare no packages or parts.".to_owned();
        }
        AnalysisState::Ready => push(&mut found.rows, model, &model.model_structure, 0),
    }
    if let Chosen::Element(name) = world.resource::<Chosen>()
        && let Some(element) = model.element(name)
    {
        found.selected = vec![key(model, element)];
    }
    found
}

fn push(
    rows: &mut Vec<TreeRow>,
    model: &SysmlRequirementsViewModel,
    nodes: &[ModelStructureNodeView],
    depth: usize,
) {
    for node in nodes {
        let element = &node.element;
        let key = key(model, element);
        let row = if node.children.is_empty() {
            TreeRow::leaf(key, depth, &element.display_name)
        } else {
            TreeRow::branch(key, depth, &element.display_name)
        };
        rows.push(TreeRow {
            note: kind_label(&element.kind).to_owned(),
            hint: element.qualified_name.clone(),
            menu: "element",
            search: kind_label(&element.kind).to_owned(),
            ..row
        });
        push(rows, model, &node.children, depth + 1);
    }
}

fn act(world: &mut World, row: &str, act: TreeAct) {
    let model = world.resource::<SysmlRequirementsViewModel>();
    let mut elements = model.model_elements.iter();
    let Some(element) = elements.find(|element| key(model, element) == row) else {
        return;
    };
    let source = element
        .relative_path
        .as_deref()
        .and_then(|path| source_request(model, path, Some(element.line)));
    let chosen = Chosen::Element(element.qualified_name.clone());
    match act {
        TreeAct::Press => {
            world.resource_mut::<Chosen>().set_if_neq(chosen);
        }
        TreeAct::Menu(item) if item == "details" => {
            world.resource_mut::<Chosen>().set_if_neq(chosen);
            world.trigger(FocusPanel {
                id: DETAILS.to_owned(),
            });
        }
        TreeAct::Open | TreeAct::Menu(_) => {
            if let Some(source) = source {
                world.trigger(source);
            }
        }
        _ => {}
    }
}
