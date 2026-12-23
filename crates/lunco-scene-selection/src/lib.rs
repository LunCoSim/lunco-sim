//! Render-free scene selection state.
//!
//! Selection is a scene-lifetime fact, not an editor widget.  The runtime,
//! exposure registry, and UI adapters all read the same resource, while this
//! package keeps that contract independent from the much larger scene mutation
//! command layer.

use bevy::prelude::*;

/// Read-only public view of the generic live-scene selection.
pub struct InspectSelectionProvider;

impl lunco_api::queries::ApiQueryProvider for InspectSelectionProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    // A World that only scripts the scene holds the drawing World's selection.
    fn scripts_read_own_world(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "InspectSelection"
    }

    fn execute(
        &self,
        world: &World,
        _params: &lunco_api_core::ApiValue,
    ) -> lunco_api::ApiQueryResult {
        let Some(selected) = world.get_resource::<SelectedEntities>() else {
            return Err(lunco_api::ApiQueryError::new(
                lunco_api_core::ApiErrorCode::InternalError,
                "InspectSelection: SelectedEntities resource is not present",
            ));
        };
        let Some(registry) = world.get_resource::<lunco_api::registry::ApiEntityRegistry>() else {
            return Err(lunco_api::ApiQueryError::new(
                lunco_api_core::ApiErrorCode::InternalError,
                "InspectSelection: ApiEntityRegistry resource is not present",
            ));
        };

        let selected_ids: Vec<u64> = selected
            .entities
            .iter()
            .filter_map(|entity| registry.api_id_for(*entity).map(|id| id.get()))
            .collect();
        let primary = selected_ids.last().copied();
        let stale_count = selected.entities.len() - selected_ids.len();
        Ok(Some(lunco_api_core::api_value!({
            "selected": selected_ids,
            "primary": primary,
            "paths": selected.stable_paths.clone(),
            "gizmo": selected.gizmo,
            "stale_count": stale_count,
        })))
    }
}

/// Entities selected in the active scene.
///
/// The last entity is the primary selection.  Entity ids are scene-scoped and
/// are cleared at the shared scene teardown boundary before a replacement can
/// reuse them.
#[derive(Resource, Default, Clone)]
pub struct SelectedEntities {
    /// Selected entities in insertion order; the last one is primary.
    pub entities: Vec<Entity>,
    /// Stable USD paths requested by generic scene-selection commands.
    ///
    /// Entities are disposable projections. Keeping the selected path beside
    /// the live entity lets a command-owned selection survive a structural
    /// re-projection without putting selection state in USD or in a
    /// feature-specific registry.
    pub stable_paths: Vec<String>,
    /// Whether the selection accepts edit manipulation: the editor shows its
    /// transform gizmo on selected entities only while this is set.
    pub gizmo: bool,
}

impl lunco_core::SceneResource for SelectedEntities {}

impl SelectedEntities {
    /// Returns the primary selected entity, if any.
    pub fn primary(&self) -> Option<Entity> {
        self.entities.last().copied()
    }

    /// Apply one selection operation to `targets`, keeping insertion order.
    /// The one mutation shared by the selection command and editor gestures;
    /// a `Replace` with no targets clears the selection.
    pub fn apply(&mut self, targets: &[Entity], intent: SelectionIntent) {
        match intent {
            SelectionIntent::Replace => {
                self.entities.clear();
                for target in targets {
                    if !self.entities.contains(target) {
                        self.entities.push(*target);
                    }
                }
            }
            SelectionIntent::Extend => {
                for target in targets {
                    if !self.entities.contains(target) {
                        self.entities.push(*target);
                    }
                }
            }
            SelectionIntent::Toggle => {
                for target in targets {
                    if self.entities.contains(target) {
                        self.entities.retain(|entity| entity != target);
                    } else {
                        self.entities.push(*target);
                    }
                }
            }
            SelectionIntent::Remove => {
                self.entities.retain(|entity| !targets.contains(entity));
            }
        }
        if self.entities.is_empty() {
            self.gizmo = false;
        }
    }
}

/// Entity-keyed sub-selection used by editor panels and gizmos.
#[derive(Resource, Default)]
pub struct SelectionTarget {
    /// The targeted sub-part, or `None` for the complete selected object.
    pub part: Option<Entity>,
}

impl lunco_core::SceneResource for SelectionTarget {}

/// Semantic selection operation shared by the selection command, viewport and
/// panel input.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, Reflect,
)]
pub enum SelectionIntent {
    /// Replace the current selection with the target.
    #[default]
    Replace,
    /// Add the target while retaining the current selection.
    Extend,
    /// Toggle the target in the current selection.
    Toggle,
    /// Remove the target from the current selection.
    Remove,
}

/// Entity-keyed selection intent emitted by editor panels.
#[derive(Event, Clone, Copy)]
pub struct SelectEntityTarget {
    /// Entity selected by the editor gesture.
    pub target: Entity,
    /// Semantic selection operation to apply.
    pub intent: SelectionIntent,
}

/// Publish `selection.changed` whenever the selected entities or the gizmo
/// flag change. The payload lists the API ids in selection order, the primary
/// id (the last one; absent when nothing is selected) and the gizmo flag.
fn publish_selection_changes(
    selected: Res<SelectedEntities>,
    registry: Option<Res<lunco_api::registry::ApiEntityRegistry>>,
    mut published: Local<Option<(Vec<Entity>, bool)>>,
    mut commands: Commands,
) {
    if !selected.is_changed() {
        return;
    }
    let current = (selected.entities.clone(), selected.gizmo);
    if published.as_ref() == Some(&current) || (published.is_none() && current.0.is_empty()) {
        *published = Some(current);
        return;
    }
    *published = Some(current);
    let ids: Vec<lunco_telemetry_core::TelemetryValue> = selected
        .entities
        .iter()
        .filter_map(|entity| {
            registry
                .as_deref()
                .and_then(|registry| registry.api_id_for(*entity))
                .map(|id| lunco_telemetry_core::TelemetryValue::U64(id.get()))
        })
        .collect();
    let mut data = std::collections::BTreeMap::new();
    if let Some(primary) = ids.last() {
        data.insert("primary".to_owned(), primary.clone());
    }
    data.insert(
        "selected".to_owned(),
        lunco_telemetry_core::TelemetryValue::Array(ids),
    );
    data.insert(
        "gizmo".to_owned(),
        lunco_telemetry_core::TelemetryValue::Bool(selected.gizmo),
    );
    // A selection change is a causal command/UI fact, not a simulation step.
    commands.trigger(lunco_telemetry_core::OrderedTelemetryEvent(
        lunco_telemetry_core::TelemetryEvent {
            name: SELECTION_CHANGED_EVENT.to_owned(),
            source: 0,
            severity: lunco_telemetry_core::Severity::Info,
            data: lunco_telemetry_core::TelemetryValue::Map(data),
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        },
    ));
}

/// Telemetry event published when the selection changes.
pub const SELECTION_CHANGED_EVENT: &str = "selection.changed";

/// Mirrors selection into the render-free telemetry focus consumed by runtime
/// exposure and telemetry surfaces.
fn mirror_selection_to_telemetry_focus(
    selected: Res<SelectedEntities>,
    mut focus: ResMut<lunco_signal::TelemetryFocus>,
) {
    if selected.is_changed() && focus.roots != selected.entities {
        focus.roots.clone_from(&selected.entities);
    }
}

/// Installs the shared selection resource and its scene-lifetime cleanup.
pub struct SceneSelectionPlugin;

impl Plugin for SceneSelectionPlugin {
    fn build(&self, app: &mut App) {
        use lunco_core::AppSceneExt;
        app.init_scene_resource::<SelectedEntities>()
            .init_scene_resource::<SelectionTarget>()
            .init_resource::<lunco_api::queries::ApiQueryRegistry>()
            .init_scene_resource::<lunco_signal::TelemetryFocus>()
            .add_systems(
                Update,
                (
                    mirror_selection_to_telemetry_focus,
                    publish_selection_changes,
                ),
            );
        app.world_mut()
            .resource_mut::<lunco_api::queries::ApiQueryRegistry>()
            .register(InspectSelectionProvider);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_keeps_order_and_clears_the_gizmo_with_the_last_entity() {
        let (a, b, c) = (
            Entity::from_raw_u32(1).unwrap(),
            Entity::from_raw_u32(2).unwrap(),
            Entity::from_raw_u32(3).unwrap(),
        );
        let mut selected = SelectedEntities::default();
        selected.apply(&[a, b, a], SelectionIntent::Replace);
        assert_eq!(selected.entities, [a, b]);
        selected.gizmo = true;
        selected.apply(&[c, a], SelectionIntent::Extend);
        assert_eq!(selected.entities, [a, b, c]);
        selected.apply(&[b, a], SelectionIntent::Toggle);
        assert_eq!(selected.entities, [c]);
        selected.apply(&[c], SelectionIntent::Remove);
        assert!(selected.entities.is_empty());
        assert!(!selected.gizmo);
    }
}
