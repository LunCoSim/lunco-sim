//! The icon of the shown class, inside its model tab.
//!
//! The surface `modelica_icon` is a [`tab_page`](super::tab_page) with a diagram
//! of one node, whose picture is the icon.

use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_modelica_ast::ModelicaDefinitionExt;
use lunco_modelica_ast::annotations::{Icon, extract_icon};
use lunco_modelica_icon_ui::{IconInstance, TextSubstitution, icon_picture};
use lunco_theme::{DiagramPresentationSettings, Theme};
use lunco_ui::{RuntimeUiDiagramRequest, RuntimeUiDiagrams, RuntimeUiPictures};

use super::{icon_images, tab_page};
use crate::ui::document_context::ModelicaDocuments;

/// Surface id, exposure namespace, diagram id, picture name and the name of the
/// rectangle it follows.
pub(crate) const ICON: &str = "modelica_icon";

/// What the diagram was last fitted for.
#[derive(Resource, Default, PartialEq, Clone)]
struct Fitted {
    class: String,
    size: Option<[f64; 2]>,
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Fitted>()
        .add_systems(Update, publish_icon.run_if(super::log_publication_due()));
}

struct ShownClass {
    name: String,
    icon: Option<Icon>,
    parameters: Vec<(String, String)>,
}

/// The class of a tab and its icon: with what it inherits once that has been
/// merged in the background, until then as it is in the source.
fn shown_class(world: &World, doc: DocumentId, drilled: Option<String>) -> Option<ShownClass> {
    let document = world.resource::<ModelicaDocuments>().host(doc)?.document();
    let ast = document.strict_ast()?;
    let requested =
        drilled.or_else(|| crate::sim_default::default_simulation_class_in(world, doc))?;
    let candidates: Vec<_> = document.index().classes.keys().cloned().collect();
    let name = lunco_modelica_core::sim_target::resolve_requested_class(
        &requested,
        &candidates,
        document.index().within_path.as_deref(),
    )
    .ok()?;
    let class = ast.class_by_path(&name)?;
    let merged = world
        .get_resource::<crate::engine_resource::ModelicaEngineHandle>()
        .and_then(|engine| engine.try_cached_icon_for(&name));
    let parameters = class.components.iter().filter(|(_, component)| {
        matches!(
            component.variability,
            lunco_modelica_ast::Variability::Parameter(_)
        )
    });
    let parameters = parameters.map(|(name, component)| {
        let value = component.binding.as_ref().map(ToString::to_string);
        (name.clone(), value.unwrap_or_default())
    });
    Some(ShownClass {
        icon: merged.or_else(|| extract_icon(&class.annotation)),
        parameters: parameters.collect(),
        name,
    })
}

fn publish_icon(world: &mut World) {
    let Some(tab_page::TabPage {
        doc: Some(doc),
        class,
        ..
    }) = tab_page::shown(world, ICON)
    else {
        return;
    };
    // The source is being read again; what is shown stays until then.
    let Some(shown) = shown_class(world, doc, class) else {
        return;
    };
    let mut nodes = Vec::new();
    if let Some(icon) = &shown.icon {
        let short_name = lunco_modelica_ast::modelica_last_segment(&shown.name);
        let instance = IconInstance {
            words: Some(TextSubstitution {
                name: Some(short_name),
                class_name: Some(short_name),
                parameters: Some(&shown.parameters),
            }),
            ..default()
        };
        let palette = world
            .get_resource::<DiagramPresentationSettings>()
            .cloned()
            .unwrap_or_default()
            .icon_palette(world.resource::<Theme>());
        let mut picture = icon_picture(icon, &palette, &instance);
        icon_images::load(world, ICON, &mut picture);
        world.resource_mut::<RuntimeUiPictures>().set(ICON, picture);
        let text = |value: &str| ExposureValue::Text(value.to_owned());
        nodes.push(ExposureValue::Map(vec![
            ("key".to_owned(), text("icon")),
            ("kind".to_owned(), text("icon")),
            ("picture".to_owned(), text(ICON)),
            ("x".to_owned(), text("0")),
            ("y".to_owned(), text("0")),
        ]));
    }
    let has_icon = !nodes.is_empty();
    let mut diagrams = world.resource_mut::<RuntimeUiDiagrams>();
    let fitted = Fitted {
        class: shown.name,
        size: diagrams.view(ICON, ICON).map(|view| view.size),
    };
    if has_icon && fitted.size.is_some() && *world.resource::<Fitted>() != fitted {
        diagrams = world.resource_mut::<RuntimeUiDiagrams>();
        diagrams.ask(ICON, ICON, RuntimeUiDiagramRequest::Fit { margin: 0.0 });
        *world.resource_mut::<Fitted>() = fitted;
    }
    let mut exposures = world.resource_mut::<EngineExposures>();
    exposures.retain_across_scenes(ICON);
    let mut surface = exposures.writer(ICON);
    surface.property("nodes", ExposureValue::Array(nodes));
    surface.property("wires", ExposureValue::Array(Vec::new()));
    surface.property("icon_display", if has_icon { "flex" } else { "none" });
    surface.property("note_display", if has_icon { "none" } else { "flex" });
    surface.visible(true);
}
