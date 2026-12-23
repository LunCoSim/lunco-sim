//! Per-panel "pin to model" overrides for singleton inspector panels.
//!
//! Telemetry and Inspector follow the active document tab by
//! default. With several model tabs open the user may want one panel
//! to stay on a specific model while they edit another — same
//! mechanic Dymola exposes as "pin to current model window". The
//! pin is a `None | Some(DocumentId)` per panel kind: `None` =
//! follow active, `Some(d)` = stay on `d` until cleared.
//!
//! Resolution is always `pin.or(active_document)`, so a pinned doc
//! that gets closed silently falls back to the active doc on the
//! next frame (and the close cleanup observer wipes the stale id).

use bevy::prelude::*;
use lunco_doc::DocumentId;

#[derive(Resource, Default, Debug, Clone)]
pub struct DocPinState {
    /// Telemetry panel pin — locks the runtime telemetry view
    /// (simulator entity, inputs, signals) to a specific doc.
    pub telemetry: Option<DocumentId>,
    /// Inspector panel pin — locks the per-selection editor to a
    /// specific doc's canvas selection.
    pub inspector: Option<DocumentId>,
    /// Experiments panel pin — locks the experiment list + plot
    /// readouts to a specific doc's run history.
    pub experiments: Option<DocumentId>,
}

impl DocPinState {
    fn pin(&self, kind: PinKind) -> Option<DocumentId> {
        match kind {
            PinKind::Telemetry => self.telemetry,
            PinKind::Inspector => self.inspector,
            PinKind::Experiments => self.experiments,
        }
    }

    fn pin_mut(&mut self, kind: PinKind) -> &mut Option<DocumentId> {
        match kind {
            PinKind::Telemetry => &mut self.telemetry,
            PinKind::Inspector => &mut self.inspector,
            PinKind::Experiments => &mut self.experiments,
        }
    }

    pub fn forget(&mut self, doc: DocumentId) {
        if self.telemetry == Some(doc) {
            self.telemetry = None;
        }
        if self.inspector == Some(doc) {
            self.inspector = None;
        }
        if self.experiments == Some(doc) {
            self.experiments = None;
        }
    }
}

/// Active document from the workspace (most-recently-focused tab).
pub fn active_doc(world: &World) -> Option<DocumentId> {
    world
        .get_resource::<lunco_workspace::WorkspaceResource>()?
        .active_document
}

/// `pin.telemetry.or(active_doc)`. Telemetry panel uses this to
/// decide which doc's simulator entity to bind to.
pub fn resolved_telemetry_doc(world: &World) -> Option<DocumentId> {
    let pin = world
        .get_resource::<DocPinState>()
        .and_then(|s| s.telemetry);
    pin.or_else(|| active_doc(world))
}

/// `pin.inspector.or(active_doc)`. Inspector panel uses this to
/// decide which doc's canvas selection to inspect.
pub fn resolved_inspector_doc(world: &World) -> Option<DocumentId> {
    let pin = world
        .get_resource::<DocPinState>()
        .and_then(|s| s.inspector);
    pin.or_else(|| active_doc(world))
}

/// `pin.experiments.or(active_doc)`. Experiments panel + plot
/// readouts use this to choose which doc's run history to show.
pub fn resolved_experiments_doc(world: &World) -> Option<DocumentId> {
    let pin = world
        .get_resource::<DocPinState>()
        .and_then(|s| s.experiments);
    pin.or_else(|| active_doc(world))
}

/// `PanelCtx` sibling of [`active_doc`].
pub fn active_doc_ctx(ctx: &lunco_workbench_core::PanelCtx) -> Option<DocumentId> {
    ctx.resource::<lunco_workspace::WorkspaceResource>()?
        .active_document
}

/// `PanelCtx` sibling of [`resolved_telemetry_doc`].
pub fn resolved_telemetry_doc_ctx(ctx: &lunco_workbench_core::PanelCtx) -> Option<DocumentId> {
    let pin = ctx.resource::<DocPinState>().and_then(|s| s.telemetry);
    pin.or_else(|| active_doc_ctx(ctx))
}

/// `PanelCtx` sibling of [`resolved_inspector_doc`].
pub fn resolved_inspector_doc_ctx(ctx: &lunco_workbench_core::PanelCtx) -> Option<DocumentId> {
    let pin = ctx.resource::<DocPinState>().and_then(|s| s.inspector);
    pin.or_else(|| active_doc_ctx(ctx))
}

/// `PanelCtx` sibling of [`resolved_experiments_doc`].
pub fn resolved_experiments_doc_ctx(ctx: &lunco_workbench_core::PanelCtx) -> Option<DocumentId> {
    let pin = ctx.resource::<DocPinState>().and_then(|s| s.experiments);
    pin.or_else(|| active_doc_ctx(ctx))
}

/// Retained history may publish only into its pinned runtime owner's scope.
pub fn run_is_in_active_scope<R: lunco_modelica_core::sim_default::ResourceRead>(
    ctx: &R,
    id: lunco_experiments::ExperimentId,
) -> bool {
    let workspace = ctx
        .read_resource::<lunco_workspace::WorkspaceResource>()
        .map(|workspace| &workspace.0);
    let replication = lunco_core_session::current_replication_owner(
        ctx.read_resource::<lunco_core_session::ClientConnection>(),
        ctx.read_resource::<lunco_core_session::ReplicatedScene>(),
    );
    ctx.read_resource::<lunco_experiments::ExperimentOrigins>()
        .and_then(|sources| sources.get(&id))
        .is_some_and(|origin| origin.is_in_active_scope(workspace, replication.as_ref()))
}

/// Display name of `doc` when it is an open Modelica document. Other
/// workspace documents (USD, SysML, …) are not Modelica models and have none.
pub fn modelica_doc_name_ctx(
    ctx: &lunco_workbench_core::PanelCtx,
    doc: DocumentId,
) -> Option<String> {
    ctx.resource::<crate::ui::document_context::ModelicaDocuments>()
        .and_then(|reg| reg.host(doc))
        .map(|host| host.document().origin().display_name())
}

/// Which slot of [`DocPinState`] a header widget toggles.
#[derive(Copy, Clone, Debug)]
pub enum PinKind {
    Telemetry,
    Inspector,
    Experiments,
}

/// Name the model a property panel shows, and offer to keep the panel on it while
/// other tabs are used.
pub(crate) fn pin_rows(
    rows: &mut lunco_ui::property_panel::Rows,
    ctx: &lunco_workbench_core::PanelCtx,
    kind: PinKind,
) {
    let pinned = ctx
        .resource::<DocPinState>()
        .and_then(|state| state.pin(kind));
    let active = active_doc_ctx(ctx);
    let Some(name) = pinned
        .or(active)
        .and_then(|doc| modelica_doc_name_ctx(ctx, doc))
    else {
        return;
    };
    let (label, action) = if pinned.is_some() {
        ("Pinned model", "Follow the active tab")
    } else {
        ("Model", "Pin to this model")
    };
    rows.value("model", label, name);
    rows.action("pin", action, move |ctx| {
        ctx.resource_scope::<DocPinState, _>(|_, state| {
            *state.pin_mut(kind) = if pinned.is_some() { None } else { active };
        });
    });
}
