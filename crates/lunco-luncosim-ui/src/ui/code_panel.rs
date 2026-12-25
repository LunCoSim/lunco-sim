//! Data of the Source Viewer: the source of the selected entity's model, to
//! read and copy.
//!
//! The source is the Modelica document or the script document that the entity is
//! linked to. The panel is `assets/ui/source_viewer.html`; its `<code>` element
//! shows the text named like the panel.

use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_doc_bevy::DocumentRegistry;
use lunco_exposure_core::EngineExposures;
use lunco_modelica_document::ModelicaDocument;
use lunco_scene_selection::SelectedEntities;
use lunco_scripting::ScriptRegistry;
use lunco_scripting::doc::{ScriptLanguage, ScriptedModel};
use lunco_ui::{CodeOptions, RuntimeUiCodeText, RuntimeUiCodeTexts};
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

/// Panel id, exposure namespace and name of the text.
const VIEWER: &str = "rover_code";

pub(super) fn install(app: &mut App) {
    app.add_systems(Startup, |mut texts: ResMut<RuntimeUiCodeTexts>| {
        open(&mut texts, "")
    })
    .add_systems(Update, publish_source.run_if(viewer_visible));
}

fn open(texts: &mut RuntimeUiCodeTexts, source: &str) {
    let options = CodeOptions {
        read_only: true,
        ..default()
    };
    texts.open(VIEWER, RuntimeUiCodeText::new(source, options));
}

fn viewer_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(VIEWER)))
}

fn publish_source(
    selected: Option<Res<SelectedEntities>>,
    modelica: Option<Res<DocumentRegistry<ModelicaDocument>>>,
    scripts: Option<Res<ScriptRegistry>>,
    scripted: Query<&ScriptedModel>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    mut exposures: ResMut<EngineExposures>,
    mut shown: Local<Option<(DocumentId, u64)>>,
) {
    let entity = selected.and_then(|selected| selected.primary());
    let modelica = modelica.as_deref().and_then(|registry| {
        let doc = registry.document_of(entity?)?;
        let host = registry.host(doc)?;
        Some((doc, host.generation(), "Modelica", host.document().source()))
    });
    let source = modelica.or_else(|| {
        let doc = DocumentId::new(scripted.get(entity?).ok()?.document_id?);
        let document = scripts.as_deref()?.documents.get(&doc)?.document();
        let language = match document.language {
            ScriptLanguage::Python => "Python",
            ScriptLanguage::Rhai => "Rhai",
        };
        Some((doc, document.generation, language, &document.source[..]))
    });
    exposures.retain_across_scenes(VIEWER);
    let mut surface = exposures.writer(VIEWER);
    let state = match (entity, source) {
        (None, _) => "no_selection",
        (Some(_), None) => "no_source",
        (Some(_), Some(_)) => "source",
    };
    surface.property("state", state);
    surface.property(
        "language",
        source.map_or("", |(_, _, language, _)| language),
    );
    surface.visible(true);
    let version = source.map(|(doc, generation, ..)| (doc, generation));
    if *shown == version {
        return;
    }
    let source = source.map_or("", |(.., source)| source);
    let same_document = shown.map(|(doc, _)| doc) == version.map(|(doc, _)| doc);
    match texts.get_mut(VIEWER).filter(|_| same_document) {
        Some(text) => text.set_text(source),
        None => open(&mut texts, source),
    }
    *shown = version;
}
