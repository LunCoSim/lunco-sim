//! Duplicate to an editable Untitled model.
//!
//! The window rewrites the selected class's source on `AsyncComputeTaskPool`
//! and, when the rewrite lands while its admitted owners are still current,
//! sends the result to the engine as `CreateNewScratchModel`. The engine
//! allocates the document; the window's `ScratchModelCreated` answer opens its
//! tab in Canvas view on the duplicated class recorded here.

use bevy::prelude::*;

/// A rewritten duplicate: the new model's source, the class its tab shows,
/// and the source lifetime it was read under.
pub struct PreparedDuplicate {
    source: String,
    drill: Option<String>,
    source_runtime: lunco_workspace::DocumentRuntimeOwner,
    resident: Option<lunco_workspace::PinnedDocumentRuntimeOwner>,
}

impl PreparedDuplicate {
    pub(crate) fn build(
        name: &str,
        qualified: &str,
        source: crate::ui::class_source::ResolvedClassSource,
    ) -> Result<Self, String> {
        let spans = crate::ui::duplicate::extract_class_spans_inline(&source.source, qualified);
        let rewritten = crate::ui::duplicate::build_duplicate_source(
            &source.source,
            spans.as_ref(),
            name,
            Some(qualified),
        )?;
        let syntax = lunco_modelica_document::SyntaxCache::from_source(&rewritten, 0);
        if syntax.has_errors() {
            return Err("rewritten duplicate has syntax errors".into());
        }
        // The copy is the extracted class, or a whole copied package; its
        // first non-package class (within-qualified) is what the tab shows.
        let mut index = lunco_modelica_index::index::ModelicaIndex::new();
        index.rebuild_from_ast(syntax.ast());
        let drill = index
            .classes
            .values()
            .filter(|class| !matches!(class.kind, lunco_modelica_index::index::ClassKind::Package))
            .map(|class| class.name.clone())
            .min();
        Ok(Self {
            source: rewritten,
            drill,
            source_runtime: source.runtime,
            resident: source.resident,
        })
    }
}

/// An in-flight rewrite and the exact owners it was admitted under.
pub struct DuplicateBinding {
    pub display_name: String,
    pub origin_short: String,
    pub task: bevy::tasks::Task<Result<PreparedDuplicate, String>>,
    pub target: lunco_workspace::DocumentRuntimeOwner,
    pub source_pin: Option<lunco_workspace::PinnedDocumentRuntimeOwner>,
    pub busy: lunco_status_core::status_bus::BusyHandle,
}

/// Duplicates being rewritten, and the class each sent model's tab shows,
/// by display name.
#[derive(Resource, Default)]
pub struct PendingDuplicates {
    building: Vec<DuplicateBinding>,
    views: std::collections::HashMap<String, Option<String>>,
}

impl PendingDuplicates {
    pub fn insert(&mut self, binding: DuplicateBinding) {
        self.building.push(binding);
    }

    /// Display names of the duplicates still being rewritten.
    pub fn building_names(&self) -> impl Iterator<Item = &str> {
        self.building
            .iter()
            .map(|binding| binding.display_name.as_str())
    }

    /// The tab view a created model named `name` opens in, when it is a
    /// duplicate: `Some(drilled class)`.
    pub fn take_view(&mut self, name: &str) -> Option<Option<String>> {
        self.views.remove(name)
    }

    fn retire(&mut self, retired: impl Fn(&DuplicateBinding) -> bool) {
        let (cancelled, kept): (Vec<_>, Vec<_>) = self
            .building
            .drain(..)
            .partition(|binding| retired(binding));
        self.building = kept;
        for mut binding in cancelled {
            binding
                .busy
                .set_outcome(lunco_status_core::status_bus::BusyOutcome::Cancelled);
        }
    }
}

fn retire_duplicate_owner(
    owner: &lunco_workspace::DocumentRuntimeOwner,
    pending: &mut PendingDuplicates,
) {
    pending.retire(|binding| {
        &binding.target == owner
            || binding
                .source_pin
                .as_ref()
                .is_some_and(|pin| &pin.runtime == owner)
    });
}

pub(crate) fn retire_twin_duplicates(
    trigger: On<lunco_workspace::TwinClosed>,
    mut pending: ResMut<PendingDuplicates>,
) {
    retire_duplicate_owner(
        &lunco_workspace::DocumentRuntimeOwner::LocalTwin(trigger.twin),
        &mut pending,
    );
}

pub(crate) fn retire_remote_duplicates(
    trigger: On<lunco_core_session::ReplicationOwnerRetired>,
    mut pending: ResMut<PendingDuplicates>,
) {
    retire_duplicate_owner(
        &lunco_workspace::DocumentRuntimeOwner::Replicated(trigger.owner.clone()),
        &mut pending,
    );
}

/// Poll the rewrites; send each finished one whose owners are still current
/// to the engine as an Untitled model.
pub fn drive_duplicate_loads(
    mut pending: ResMut<PendingDuplicates>,
    registry: Res<crate::ui::document_context::ModelicaDocuments>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
    mut commands: Commands,
) {
    if pending.building.is_empty() {
        return;
    }
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let workspace = workspace.as_deref().map(|workspace| &workspace.0);
    let source_current = |pin: &lunco_workspace::PinnedDocumentRuntimeOwner| {
        pin.is_current(workspace, replication.as_ref()) && registry.host(pin.document).is_some()
    };
    let mut index = 0;
    while index < pending.building.len() {
        let binding = &mut pending.building[index];
        let current = binding.target.is_current(workspace, replication.as_ref())
            && binding.source_pin.as_ref().is_none_or(source_current);
        let polled = if current {
            bevy::tasks::futures_lite::future::block_on(
                bevy::tasks::futures_lite::future::poll_once(&mut binding.task),
            )
        } else {
            None
        };
        if current && polled.is_none() {
            index += 1;
            continue;
        }
        let mut binding = pending.building.remove(index);
        let name = binding.display_name.clone();
        let prepared = match polled {
            None => Err(format!(
                "Modelica duplicate `{name}` cancelled: its admitted source or target owner retired"
            )),
            Some(Err(message)) => Err(format!("Modelica duplicate `{name}` failed: {message}")),
            Some(Ok(prepared))
                if !prepared
                    .source_runtime
                    .is_current(workspace, replication.as_ref())
                    || prepared
                        .resident
                        .as_ref()
                        .is_some_and(|pin| !source_current(pin)) =>
            {
                Err(format!(
                    "Modelica duplicate `{name}` cancelled: its selected source owner retired"
                ))
            }
            Some(Ok(prepared)) => Ok(prepared),
        };
        match prepared {
            Ok(prepared) => {
                info!(
                    "[CanvasDiagram] duplicate: `{}` → `{name}` rewritten",
                    binding.origin_short
                );
                pending.views.insert(name.clone(), prepared.drill);
                commands.trigger(lunco_modelica_api::untitled::CreateNewScratchModel {
                    source: Some(prepared.source),
                    name: Some(name),
                });
            }
            Err(message) => {
                warn!("{message}");
                commands.trigger(lunco_core::RuntimeError {
                    name: "modelica-duplicate-failed".into(),
                    message: message.clone(),
                });
                binding
                    .busy
                    .set_outcome(lunco_status_core::status_bus::BusyOutcome::Failed(message));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_retirement_cancels_only_exact_pending_duplicates() {
        use lunco_workspace::{DocumentRuntimeOwner, TwinId};
        let pool = bevy::tasks::TaskPoolBuilder::new().num_threads(1).build();
        let mut app = App::new();
        app.init_resource::<PendingDuplicates>()
            .init_resource::<lunco_status_core::status_bus::StatusBus>()
            .add_observer(retire_twin_duplicates)
            .add_systems(Update, lunco_status_core::status_bus::drain_busy_drops);
        for (name, target) in [
            ("TwinCopy", DocumentRuntimeOwner::LocalTwin(TwinId::new(1))),
            ("OtherCopy", DocumentRuntimeOwner::LocalTwin(TwinId::new(2))),
            ("AppCopy", DocumentRuntimeOwner::Application),
        ] {
            let busy = app
                .world_mut()
                .resource_mut::<lunco_status_core::status_bus::StatusBus>()
                .begin(
                    lunco_status_core::status_bus::BusyScope::Global,
                    "duplicate",
                    name,
                );
            app.world_mut()
                .resource_mut::<PendingDuplicates>()
                .insert(DuplicateBinding {
                    display_name: name.into(),
                    origin_short: "Source".into(),
                    task: pool.spawn(std::future::pending::<Result<PreparedDuplicate, String>>()),
                    target,
                    source_pin: None,
                    busy,
                });
        }
        app.world_mut().trigger(lunco_workspace::TwinClosed {
            twin: TwinId::new(1),
            root: std::path::PathBuf::new(),
            was_active: true,
        });
        app.update();
        let mut names: Vec<_> = app
            .world()
            .resource::<PendingDuplicates>()
            .building_names()
            .map(str::to_owned)
            .collect();
        names.sort();
        assert_eq!(names, ["AppCopy", "OtherCopy"]);
    }
}
