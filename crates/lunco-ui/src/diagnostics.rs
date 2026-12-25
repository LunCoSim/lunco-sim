//! One diagnostics path for runtime UI surfaces.
//!
//! A broken optional surface must not stay silently blank. Each failure the
//! runtime UI can observe becomes a typed [`RuntimeUiDiagnostic`] naming the
//! surface, the authored file and the reason. A new diagnostic is raised once
//! in Recent Events (the `runtime-ui` status source); a diagnostic whose reason
//! changes keeps its entry quietly up to date. The current set is projected into
//! [`lunco_core::RuntimeDiagnostics`] under the `runtime-ui` producer, which
//! `GetDiagnostics { scope: "runtime" }` reads. A diagnostic is withdrawn when
//! its cause is gone, and none of them holds or faults the simulation.

use super::*;
use bevy::asset::AssetLoadFailedEvent;
use bevy_hui::prelude::HtmlTemplate;

/// What went wrong with a surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuntimeUiDiagnosticKind {
    /// The surface's Rhai projection policy rejected its result or failed.
    PolicyFailed,
    /// The HTML template did not load or parse.
    TemplateInvalid,
    /// The stylesheet did not load or parse.
    StylesheetInvalid,
    /// Nothing publishes the surface's namespace in the settled scene.
    SurfaceUnbound,
    /// A bound value or collection field is not a scalar and was not shown.
    ValueDropped,
    /// A binding names a port that the active scene does not have.
    BindingSourceMissing,
    /// A data source publication broke the data source limits and was
    /// rejected; the rows already shown stay.
    DataRejected,
    /// A control stored a value into a form the Twin has not published, so the
    /// value was dropped.
    FormMissing,
    /// A control's authored settings or form value are unusable, so it takes no
    /// input.
    ControlInvalid,
    /// The stylesheet reads a variable that nothing defines, so the rule that
    /// reads it does not apply.
    StyleVariableUnknown,
}

impl RuntimeUiDiagnosticKind {
    /// Stable kind name used by the API and the runtime error name.
    pub fn name(self) -> &'static str {
        match self {
            Self::PolicyFailed => "policy-failed",
            Self::TemplateInvalid => "template-invalid",
            Self::StylesheetInvalid => "stylesheet-invalid",
            Self::SurfaceUnbound => "surface-unbound",
            Self::ValueDropped => "value-dropped",
            Self::BindingSourceMissing => "binding-source-missing",
            Self::DataRejected => "data-rejected",
            Self::FormMissing => "form-missing",
            Self::ControlInvalid => "control-invalid",
            Self::StyleVariableUnknown => "style-variable-unknown",
        }
    }
}

/// One current surface failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeUiDiagnostic {
    /// Manifest surface id; empty when a failed file belongs to no surface.
    pub surface: String,
    pub kind: RuntimeUiDiagnosticKind,
    /// Authored file that holds the fault: manifest, template or stylesheet.
    pub file: String,
    /// What inside the surface failed: a namespace, property or file.
    pub subject: String,
    pub reason: String,
}

impl RuntimeUiDiagnostic {
    fn message(&self) -> String {
        if self.surface.is_empty() {
            format!("Runtime UI {}: {}", self.file, self.reason)
        } else {
            format!(
                "Runtime UI surface `{}` ({}): {}",
                self.surface, self.file, self.reason
            )
        }
    }

    fn key(&self) -> DiagnosticKey {
        (self.surface.clone(), self.kind, self.subject.clone())
    }
}

type DiagnosticKey = (String, RuntimeUiDiagnosticKind, String);

/// Current diagnostics of the active runtime UI manifest.
#[derive(Resource, Default, Debug)]
pub struct RuntimeUiDiagnostics {
    entries: BTreeMap<DiagnosticKey, RuntimeUiDiagnostic>,
    /// New or changed diagnostics not yet raised in Recent Events.
    raised: Vec<RuntimeUiDiagnostic>,
}

/// The manifest outlives a scene, but Recent Events does not: scene teardown
/// clears its history. Every diagnostic still current is raised again so the
/// replacement scene's Recent Events shows it.
impl lunco_core::SceneResource for RuntimeUiDiagnostics {
    fn clear_scene(&mut self) {
        self.raised = self.entries.values().cloned().collect();
    }
}

/// Producer and code prefix of runtime UI findings in `RuntimeDiagnostics`.
use lunco_exposure_core::RUNTIME_UI_DIAGNOSTIC_PRODUCER as PRODUCER;

impl RuntimeUiDiagnostics {
    /// The diagnostics of `surface`, or of the surface it is a copy of. An
    /// empty name means every surface.
    pub(crate) fn of_surface<'a>(
        &'a self,
        surface: &'a str,
    ) -> impl Iterator<Item = &'a RuntimeUiDiagnostic> {
        self.iter().filter(move |entry| {
            surface.is_empty()
                || entry.surface == surface
                || surface
                    .strip_prefix(entry.surface.as_str())
                    .is_some_and(|copy| copy.starts_with('-') && !entry.surface.is_empty())
        })
    }

    /// Current diagnostics, ordered by surface, kind and subject.
    pub fn iter(&self) -> impl Iterator<Item = &RuntimeUiDiagnostic> {
        self.entries.values()
    }

    /// Why `surface` cannot be drawn at all, when that is known.
    pub(crate) fn unavailable(&self, surface: &str) -> Option<&str> {
        use RuntimeUiDiagnosticKind::*;
        self.iter()
            .find(|entry| {
                entry.surface == surface
                    && matches!(
                        entry.kind,
                        PolicyFailed | TemplateInvalid | StylesheetInvalid | SurfaceUnbound
                    )
            })
            .map(|entry| entry.reason.as_str())
    }

    /// Record a diagnostic; a new one is raised once, and a known one only
    /// takes its current reason. A file failure attributed to a surface
    /// replaces its surface-less report.
    pub(crate) fn report(&mut self, diagnostic: RuntimeUiDiagnostic) {
        let key = diagnostic.key();
        if let Some(known) = self.entries.get_mut(&key) {
            if *known != diagnostic {
                *known = diagnostic;
            }
            return;
        }
        let same_file = |entry: &RuntimeUiDiagnostic| {
            entry.kind == diagnostic.kind && entry.file == diagnostic.file
        };
        if diagnostic.surface.is_empty() {
            if self
                .entries
                .values()
                .any(|entry| !entry.surface.is_empty() && same_file(entry))
            {
                return;
            }
        } else {
            self.entries
                .retain(|_, entry| !entry.surface.is_empty() || !same_file(entry));
        }
        self.raised.push(diagnostic.clone());
        self.entries.insert(key, diagnostic);
    }

    /// Withdraw one diagnostic whose cause is gone.
    pub(crate) fn resolve(&mut self, surface: &str, kind: RuntimeUiDiagnosticKind, subject: &str) {
        self.entries
            .remove(&(surface.to_owned(), kind, subject.to_owned()));
    }

    /// Withdraw every diagnostic of `kind` about `subject`, on any surface.
    pub(crate) fn resolve_subject(&mut self, kind: RuntimeUiDiagnosticKind, subject: &str) {
        self.entries.retain(|(_, entry_kind, entry_subject), _| {
            *entry_kind != kind || entry_subject != subject
        });
    }

    /// Withdraw every diagnostic of `kind` reported against `file`.
    fn resolve_file(&mut self, kind: RuntimeUiDiagnosticKind, file: &str) {
        self.entries
            .retain(|(_, entry_kind, _), entry| *entry_kind != kind || entry.file != file);
    }

    /// Replace every diagnostic of `kind` with the currently observed set.
    pub(crate) fn replace_kind(
        &mut self,
        kind: RuntimeUiDiagnosticKind,
        current: Vec<RuntimeUiDiagnostic>,
    ) {
        let keep: HashSet<_> = current.iter().map(RuntimeUiDiagnostic::key).collect();
        self.entries
            .retain(|key, _| key.1 != kind || keep.contains(key));
        for diagnostic in current {
            self.report(diagnostic);
        }
    }

    /// Drop diagnostics of surfaces that left the manifest. File failures
    /// that belong to no surface stay until their file loads.
    fn retain_surfaces(&mut self, surfaces: &HashSet<&str>) {
        self.entries
            .retain(|(surface, _, _), _| surface.is_empty() || surfaces.contains(surface.as_str()));
    }
}

/// The namespace a surface currently mounts from: its selected workspace page
/// or its own namespace.
fn binds_ports(
    definition: &RuntimeUiSurfaceDefinition,
    workspace: Option<&WorkspaceResource>,
) -> bool {
    let bindings = definition
        .workspace
        .as_ref()
        .and_then(|pages| selected_workspace_page_definition(pages, workspace))
        .map_or(&definition.bindings, |page| &page.bindings);
    bindings.values().any(|binding| binding.port.is_some())
}

pub(crate) fn mounted_namespace<'a>(
    definition: &'a RuntimeUiSurfaceDefinition,
    workspace: Option<&WorkspaceResource>,
) -> &'a str {
    definition
        .workspace
        .as_ref()
        .and_then(|pages| selected_workspace_page_definition(pages, workspace))
        .map(|page| page.namespace.as_str())
        .unwrap_or(definition.namespace.as_str())
}

/// The scene facts that decide whether a missing producer is a fault.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SceneSettlement<'w, 's> {
    scene: Option<Res<'w, lunco_core::SceneMountState>>,
    transition: Option<Res<'w, lunco_core::SceneTransitionCoordinator>>,
    refresh: Option<Res<'w, lunco_exposure_core::ExposureRefresh>>,
    readiness: Option<Res<'w, lunco_readiness::ReadinessRegistry>>,
    tick: Option<Res<'w, lunco_core_runtime::SimTick>>,
    /// The simulation tick at which the scene was first seen committed.
    committed_at: Local<'s, Option<u64>>,
}

impl SceneSettlement<'_, '_> {
    /// A Twin surface's namespace appears when the exposure owner projects
    /// the scene's surface prims or a scene program publishes it, and a port
    /// it binds when the scene projects its prim. Absence is a fault only once
    /// the scene transition has committed, the scene is mounted, its exposures
    /// are published once, no readiness work is pending and the scene's
    /// programs have had one simulation tick to publish.
    pub(crate) fn settled(&mut self) -> bool {
        if !self.committed() {
            *self.committed_at = None;
            return false;
        }
        let Some(tick) = self.tick.as_ref().map(|tick| tick.0) else {
            return true;
        };
        tick > *self.committed_at.get_or_insert(tick)
    }

    fn committed(&self) -> bool {
        self.scene
            .as_ref()
            .is_some_and(|scene| scene.active_root().is_some())
            && self.transition.as_ref().is_some_and(|transition| {
                transition.active().is_none() && !transition.has_admitted()
            })
            && self
                .refresh
                .as_ref()
                .is_some_and(|refresh| !refresh.first_update)
            && self
                .readiness
                .as_ref()
                .is_some_and(|readiness| readiness.is_empty())
    }
}

/// Report failed projection policies and Twin surfaces that the open scene
/// must publish and whose namespace has no producer once the scene has settled. Runs only when its inputs change.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_runtime_ui_surface_diagnostics(
    manifest_state: Res<RuntimeUiManifestState>,
    exposures: Res<EngineExposures>,
    workspace: Option<Res<WorkspaceResource>>,
    scene: Option<Res<lunco_workbench_core::scene::CurrentScenePath>>,
    mut settlement: SceneSettlement,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
    mut seen: Local<Option<(u64, Option<u64>, bool)>>,
) {
    let settled = settlement.settled();
    let workspace_changed = workspace.as_ref().is_some_and(|w| w.is_changed());
    let stamp = (exposures.revision, manifest_state.applied, settled);
    let scene_changed = scene.as_ref().is_some_and(|scene| scene.is_changed());
    if *seen == Some(stamp) && !workspace_changed && !scene_changed {
        return;
    }
    *seen = Some(stamp);
    let Some(manifest) = manifest_state.manifest() else {
        diagnostics.retain_surfaces(&HashSet::new());
        return;
    };
    let surfaces: HashSet<&str> = manifest.surfaces.iter().map(|s| s.id.as_str()).collect();
    diagnostics.retain_surfaces(&surfaces);

    let mut failed = Vec::new();
    let mut unbound = Vec::new();
    for definition in &manifest.surfaces {
        let namespace = mounted_namespace(definition, workspace.as_deref());
        match exposures.surfaces.get(namespace) {
            Some(exposure) => {
                if let lunco_exposure_core::ExposureState::Failed(reason) = &exposure.state {
                    failed.push(RuntimeUiDiagnostic {
                        surface: definition.id.clone(),
                        kind: RuntimeUiDiagnosticKind::PolicyFailed,
                        file: definition.source.clone(),
                        subject: namespace.to_owned(),
                        reason: format!("projection policy for `{namespace}` failed: {reason}"),
                    });
                }
            }
            // Port bindings publish their own namespace, or report the
            // binding whose port is missing.
            None if settled
                && definition.twin_authored
                && definition.expected_in(scene.as_ref().map(|scene| scene.0.as_str()))
                && !binds_ports(definition, workspace.as_deref())
                && manifest_state.hud_enabled(
                    &definition.id,
                    definition.setting.as_deref(),
                    definition.setting_default,
                    workspace.as_deref(),
                ) =>
            {
                unbound.push(RuntimeUiDiagnostic {
                    surface: definition.id.clone(),
                    kind: RuntimeUiDiagnosticKind::SurfaceUnbound,
                    file: definition.source.clone(),
                    subject: namespace.to_owned(),
                    reason: format!(
                        "nothing publishes namespace `{namespace}`; author a prim with \
                         lunco:ui:surfaceId = \"{namespace}\" or publish it from a producer"
                    ),
                });
            }
            None => {}
        }
    }
    diagnostics.replace_kind(RuntimeUiDiagnosticKind::PolicyFailed, failed);
    // While a scene settles, absence is not news either way: keep what was
    // known until the settled scene answers.
    if settled {
        diagnostics.replace_kind(RuntimeUiDiagnosticKind::SurfaceUnbound, unbound);
    }
}

/// Every manifest surface that loads `path` as its template or stylesheet.
fn surfaces_loading(
    manifest: Option<&RuntimeUiManifest>,
    path: &bevy::asset::AssetPath<'_>,
    stylesheet: bool,
) -> Vec<String> {
    let loads = |authored: &str| {
        lunco_assets_core::asset_path::load_asset_path(authored, None, None, None)
            .is_ok_and(|loaded| &loaded == path)
    };
    manifest
        .into_iter()
        .flat_map(|manifest| manifest.surfaces.iter())
        .filter(|definition| {
            let own = if stylesheet {
                &definition.stylesheet
            } else {
                &definition.template
            };
            loads(own)
                || definition.workspace.as_ref().is_some_and(|workspace| {
                    workspace.pages.iter().any(|page| {
                        loads(if stylesheet {
                            &page.stylesheet
                        } else {
                            &page.template
                        })
                    })
                })
        })
        .map(|definition| definition.id.clone())
        .collect()
}

/// Report template and stylesheet load failures against the surfaces that use
/// them, and withdraw them when the file loads again.
#[allow(clippy::too_many_arguments)]
pub(crate) fn report_runtime_ui_asset_failures(
    server: Res<AssetServer>,
    manifest_state: Res<RuntimeUiManifestState>,
    mut template_failures: MessageReader<AssetLoadFailedEvent<HtmlTemplate>>,
    mut stylesheet_failures: MessageReader<AssetLoadFailedEvent<StyleSheet>>,
    mut templates: MessageReader<AssetEvent<HtmlTemplate>>,
    mut stylesheets: MessageReader<AssetEvent<StyleSheet>>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
) {
    // Only a completed load proves the file parses. `Modified` also follows
    // an in-memory change to the last good asset, which a failed reload keeps.
    fn loaded<A: Asset>(event: &AssetEvent<A>) -> Option<AssetId<A>> {
        match event {
            AssetEvent::LoadedWithDependencies { id } => Some(*id),
            _ => None,
        }
    }
    for id in templates.read().filter_map(loaded) {
        if let Some(path) = server.get_path(id) {
            diagnostics.resolve_file(RuntimeUiDiagnosticKind::TemplateInvalid, &file_name(&path));
        }
    }
    for id in stylesheets.read().filter_map(loaded) {
        if let Some(path) = server.get_path(id) {
            diagnostics.resolve_file(
                RuntimeUiDiagnosticKind::StylesheetInvalid,
                &file_name(&path),
            );
        }
    }
    let failures = template_failures
        .read()
        .map(|failure| (false, &failure.path, plain_text(&failure.error.to_string())))
        .collect::<Vec<_>>();
    let failures = failures.into_iter().chain(
        stylesheet_failures
            .read()
            .map(|failure| (true, &failure.path, plain_text(&failure.error.to_string()))),
    );
    for (stylesheet, path, reason) in failures {
        let kind = if stylesheet {
            RuntimeUiDiagnosticKind::StylesheetInvalid
        } else {
            RuntimeUiDiagnosticKind::TemplateInvalid
        };
        let file = file_name(path);
        let mut surfaces = surfaces_loading(manifest_state.manifest(), path, stylesheet);
        if surfaces.is_empty() {
            surfaces.push(String::new());
        }
        for surface in surfaces {
            diagnostics.report(RuntimeUiDiagnostic {
                surface,
                kind,
                file: file.clone(),
                subject: file.clone(),
                reason: reason.clone(),
            });
        }
    }
}

/// The one name of an asset's file. A reload that the Windows file watcher
/// starts carries a path with backslashes, which names the same file.
fn file_name(path: &bevy::asset::AssetPath) -> String {
    path.to_string().replace('\\', "/")
}

/// Loader reports are written for a terminal: drop ANSI colour sequences and
/// fold the report onto one line for notices and the API.
fn plain_text(report: &str) -> String {
    let mut text = String::with_capacity(report.len());
    let mut chars = report.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        text.push(c);
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Name a non-scalar exposure value for a dropped-value diagnostic.
pub(crate) fn value_shape(value: &ExposureValue) -> &'static str {
    match value {
        ExposureValue::Array(_) => "list",
        ExposureValue::Map(_) => "map",
        _ => "value",
    }
}

/// Raise new diagnostics in Recent Events, and keep the
/// `runtime-ui` findings of [`lunco_core::RuntimeDiagnostics`] equal to the
/// current set, including after scene teardown clears them.
pub(crate) fn publish_runtime_ui_diagnostics(
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
    findings: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    status: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
) {
    let mut raised = std::mem::take(&mut diagnostics.bypass_change_detection().raised);
    // A diagnostic withdrawn before this pass is no longer news.
    raised.retain(|diagnostic| diagnostics.entries.get(&diagnostic.key()) == Some(diagnostic));
    if let Some(mut status) = status {
        for diagnostic in &raised {
            status.push(
                lunco_status_core::status_bus::RUNTIME_UI_SOURCE,
                lunco_status_core::status_bus::StatusLevel::Warn,
                diagnostic.message(),
            );
        }
    }
    for diagnostic in &raised {
        warn!("[runtime-ui] {}", diagnostic.message());
    }
    let Some(mut findings) = findings else {
        return;
    };
    let current = diagnostics
        .iter()
        .map(|diagnostic| lunco_core::RuntimeDiagnostic {
            code: format!("{PRODUCER}-{}", diagnostic.kind.name()),
            severity: lunco_core::DiagnosticSeverity::Warning,
            producer: PRODUCER.to_owned(),
            subject: diagnostic.surface.clone(),
            message: diagnostic.message(),
        })
        .collect::<Vec<_>>();
    let published = findings
        .findings
        .iter()
        .filter(|finding| finding.producer == PRODUCER);
    if !published.eq(current.iter()) {
        findings.replace_producer(PRODUCER, current);
    }
}

/// Owner of one port readout request: the binding that asked for it.
#[derive(Clone, Debug)]
pub(crate) struct PortReadoutOwner {
    surface: String,
    target: String,
    file: String,
}

/// Bindings behind each requested port readout, for reporting a missing one.
#[derive(Resource, Default)]
pub(crate) struct RuntimeUiPortReadoutOwners(
    std::collections::BTreeMap<lunco_exposure_core::PortReadoutRequest, Vec<PortReadoutOwner>>,
);

/// Request a port readout for every port binding of the applied manifest, and
/// report a readout the reader could not satisfy against the binding that
/// asked for it.
pub(crate) fn sync_runtime_ui_port_readouts(
    manifest_state: Res<RuntimeUiManifestState>,
    readouts: Option<ResMut<lunco_exposure_core::PortReadouts>>,
    mut owners: ResMut<RuntimeUiPortReadoutOwners>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
    mut settlement: SceneSettlement,
    mut was_settled: Local<bool>,
) {
    let Some(mut readouts) = readouts else {
        return;
    };
    let settled = settlement.settled();
    let settled_changed = std::mem::replace(&mut *was_settled, settled) != settled;
    let manifest_changed = manifest_state.is_changed();
    if manifest_changed {
        let mut next = std::collections::BTreeMap::<_, Vec<PortReadoutOwner>>::new();
        for surface in manifest_state
            .manifest()
            .into_iter()
            .flat_map(|manifest| &manifest.surfaces)
        {
            let pages = surface
                .workspace
                .iter()
                .flat_map(|workspace| &workspace.pages)
                .map(|page| (&page.namespace, &page.bindings));
            for (namespace, bindings) in
                std::iter::once((&surface.namespace, &surface.bindings)).chain(pages)
            {
                for (target, binding) in bindings {
                    if let Some(request) = binding.port_readout(namespace) {
                        next.entry(request).or_default().push(PortReadoutOwner {
                            surface: surface.id.clone(),
                            target: target.clone(),
                            file: surface.source.clone(),
                        });
                    }
                }
            }
        }
        // Withdraw diagnostics of bindings that no longer exist.
        let kept: HashSet<(&str, &str)> = next
            .values()
            .flatten()
            .map(|owner| (owner.surface.as_str(), owner.target.as_str()))
            .collect();
        for owner in owners.0.values().flatten() {
            if kept.contains(&(owner.surface.as_str(), owner.target.as_str())) {
                continue;
            }
            diagnostics.resolve(
                &owner.surface,
                RuntimeUiDiagnosticKind::BindingSourceMissing,
                &owner.target,
            );
        }
        if readouts.requests().len() != next.len() || !readouts.requests().iter().eq(next.keys()) {
            readouts.set_requests(next.keys().cloned().collect());
        }
        owners.0 = next;
    }
    // Ports are read against the settled scene; until then, keep what was known.
    if !settled || (!manifest_changed && !settled_changed && !readouts.is_changed()) {
        return;
    }
    for (request, owners) in &owners.0 {
        for owner in owners {
            match readouts.missing.get(request) {
                Some(reason) => diagnostics.report(RuntimeUiDiagnostic {
                    surface: owner.surface.clone(),
                    kind: RuntimeUiDiagnosticKind::BindingSourceMissing,
                    file: owner.file.clone(),
                    subject: owner.target.clone(),
                    reason: format!(
                        "binding `{}` reads port `{}` of `{}`: {reason}",
                        owner.target, request.port, request.prim
                    ),
                }),
                None => diagnostics.resolve(
                    &owner.surface,
                    RuntimeUiDiagnosticKind::BindingSourceMissing,
                    &owner.target,
                ),
            }
        }
    }
}
