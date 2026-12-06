//! Workbench-context adapters for the headless Modelica core.
//!
//! `PanelCtx` and `BrowserCtx` are UI capabilities. Their implementations
//! live here so `lunco-modelica-core` remains usable by servers, workers, and
//! USD simulation without depending on the workbench crates.

use crate::ui::document_context::ModelicaDocuments;
use bevy::prelude::{Entity, Resource};
use lunco_doc::DocumentId;
use lunco_modelica_core::{
    class_metadata::{self, ClassMetadata},
    sim_default::{self, ResourceRead},
};
use lunco_modelica_runner::resolve_setup_bounds_in;
use lunco_workbench_core::PanelCtx;

struct PanelResources<'a, 'ctx>(&'a PanelCtx<'ctx>);

impl<'a, 'ctx> ResourceRead for PanelResources<'a, 'ctx> {
    fn read_resource<T: Resource>(&self) -> Option<&T> {
        self.0.resource::<T>()
    }
}

struct BrowserResources<'a, 'ctx, 'world>(&'a lunco_workbench_browser::BrowserCtx<'ctx, 'world>);

impl<'a, 'ctx, 'world> ResourceRead for BrowserResources<'a, 'ctx, 'world> {
    fn read_resource<T: Resource>(&self) -> Option<&T> {
        self.0.resource::<T>()
    }
}

pub fn drilled_class_for_doc(ctx: &PanelCtx, doc: DocumentId) -> Option<String> {
    let resources = PanelResources(ctx);
    sim_default::drilled_class_for_doc_in(&resources, doc)
}

pub fn default_simulation_class(ctx: &PanelCtx, doc: DocumentId) -> Option<String> {
    let resources = PanelResources(ctx);
    sim_default::default_simulation_class_in(&resources, doc)
}

pub fn resolve_setup_bounds(
    ctx: &PanelCtx,
    doc: DocumentId,
    model_ref: &lunco_experiments::ModelRef,
) -> Result<lunco_experiments::RunBounds, lunco_modelica_core::sim_target::RunBoundsError> {
    let resources = PanelResources(ctx);
    resolve_setup_bounds_in(&resources, doc, model_ref)
}

pub fn bounds_from_annotation(
    ctx: &PanelCtx,
    doc: DocumentId,
    model_ref: &lunco_experiments::ModelRef,
) -> Result<Option<lunco_experiments::RunBounds>, lunco_modelica_core::sim_target::RunBoundsError> {
    lunco_modelica_runner::run_bounds::bounds_from_annotation_in(
        &PanelResources(ctx),
        doc,
        model_ref,
    )
}

pub fn run_is_in_active_scope(ctx: &PanelCtx, id: lunco_experiments::ExperimentId) -> bool {
    crate::ui::doc_pin::run_is_in_active_scope(&PanelResources(ctx), id)
}

pub fn read_only_for(ctx: &PanelCtx, doc: DocumentId) -> bool {
    ctx.resource::<ModelicaDocuments>()
        .and_then(|registry| registry.host(doc))
        .map(|host| host.document().is_read_only())
        .unwrap_or(false)
}

pub fn display_name_for(ctx: &PanelCtx, doc: DocumentId) -> Option<String> {
    ctx.resource::<ModelicaDocuments>()
        .and_then(|registry| registry.host(doc))
        .map(|host| host.document().origin().display_name())
}

pub fn simulator_for(ctx: &PanelCtx, doc: DocumentId) -> Option<Entity> {
    ctx.resource::<ModelicaDocuments>()
        .and_then(|registry| registry.simulator_for(doc))
}

/// Whether `doc` drives a participant projected from the composed USD scene.
/// Such a participant runs on the scene clock and keeps the class its USD
/// owner chose, so document run controls that rewind it are not offered.
pub fn runs_scene_participant(ctx: &PanelCtx, doc: DocumentId) -> bool {
    simulator_for(ctx, doc).is_some_and(|entity| {
        ctx.get::<lunco_cosim_core::UsdSourcedCosim>(entity)
            .is_some()
    })
}

pub fn resolve_metadata_for_doc(
    ctx: &PanelCtx,
    doc: DocumentId,
    drilled: Option<&str>,
) -> Option<ClassMetadata> {
    let resources = PanelResources(ctx);
    class_metadata::resolve_metadata_for_doc_in(&resources, doc, drilled)
}

pub fn drilled_class_for_browser_doc(
    ctx: &lunco_workbench_browser::BrowserCtx<'_, '_>,
    doc: DocumentId,
) -> Option<String> {
    let resources = BrowserResources(ctx);
    sim_default::drilled_class_for_doc_in(&resources, doc)
}
