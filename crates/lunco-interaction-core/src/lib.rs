//! Shared cursor-interaction contracts between editor producers and runtime consumers.
//!
//! The contracts are independent of the editor implementation: an editor
//! publishes the current drag state and affected-entity marker, while camera,
//! possession, and follow runtimes decide how to stand down.

use bevy::ecs::system::SystemParam;
use bevy::picking::pointer::{PointerId, PointerLocation};
use bevy::prelude::*;

/// Shared read access to Bevy's current primary mouse location.
///
/// Both operating-system input and injected `CursorMoved` events update this
/// location. Cursor-driven tools use it instead of writing a synthetic
/// position into the native `Window` state.
#[derive(SystemParam)]
pub struct PrimaryMousePointer<'w, 's> {
    primary_window: Query<'w, 's, Entity, With<bevy::window::PrimaryWindow>>,
    pointers: Query<'w, 's, (&'static PointerId, &'static PointerLocation)>,
}

impl PrimaryMousePointer<'_, '_> {
    /// Return the primary mouse position in logical window coordinates.
    pub fn position(&self) -> Option<Vec2> {
        let primary_window = self.primary_window.single().ok()?;
        let target = bevy::camera::RenderTarget::Window(bevy::window::WindowRef::Primary)
            .normalize(Some(primary_window))?;
        self.pointers
            .iter()
            .find_map(|(pointer, pointer_location)| {
                if *pointer != PointerId::Mouse {
                    return None;
                }
                let location = pointer_location.location.as_ref()?;
                (location.target == target).then_some(location.position)
            })
    }
}

/// Resource indicating that an entity transform is being dragged.
#[derive(Resource, Default)]
pub struct DragModeActive {
    /// Whether a transform-gizmo drag is active.
    pub active: bool,
}

/// Marker for an entity currently being moved by an editor transform gizmo.
#[derive(Component, Default)]
pub struct GizmoDragging;

/// Button-specific interaction intent authored by a USD prim.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PointerInteraction {
    /// The prim is the normal target and blocks lower hits.
    #[default]
    Block,
    /// The prim may receive an event, but does not block geometry behind it.
    PassThrough,
    /// The prim remains a target for a context-menu observer.
    Context,
}

impl PointerInteraction {
    /// The stable name queries report.
    pub fn name(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::PassThrough => "pass_through",
            Self::Context => "context",
        }
    }
}

/// One keyed presentation child of a mounted USD prim.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneViewRecord {
    /// Stable identity of the prim that owns the child.
    pub owner_id: u64,
    /// Key within the owner.
    pub key: String,
    /// Stable identity of the child.
    pub entity_id: Option<u64>,
    /// Stable identity of a preview's source prim.
    pub subject_id: Option<u64>,
    /// USD path of a preview's source prim.
    pub subject_path: Option<String>,
    /// The child's translation in its owner's frame.
    pub translation: Option<[f64; 3]>,
    /// The child's pointer behavior.
    pub pointer: Option<ScenePointerPolicy>,
}

impl SceneViewRecord {
    /// The `InspectSceneViewObject` response for a slot holding `record`.
    pub fn response(record: Option<&Self>) -> lunco_api_core::ApiValue {
        lunco_api_core::api_value!({
            "exists": record.is_some(),
            "entity_id": record.and_then(|r| r.entity_id),
            "subject_id": record.and_then(|r| r.subject_id),
            "subject_path": record.and_then(|r| r.subject_path.clone()),
            "translation": record.and_then(|r| r.translation).map(|t| t.to_vec()),
            "left": record.and_then(|r| r.pointer).map(|p| p.left.name()),
            "right": record.and_then(|r| r.pointer).map(|p| p.right.name()),
        })
    }
}

/// The scene view objects of the World that draws them. A World that runs
/// scripts without drawing holds the drawing World's report.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct SceneViewRecords(pub Vec<SceneViewRecord>);

/// USD-authored pointer behavior for a scene prim or its visual mesh.
#[derive(Component, Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ScenePointerPolicy {
    /// Behavior for the primary pointer button.
    pub left: PointerInteraction,
    /// Behavior for the secondary pointer button.
    pub right: PointerInteraction,
}

impl ScenePointerPolicy {
    /// Parse the stable vocabulary used by USD interaction attributes.
    /// Unknown values fail closed to `Block`, so a typo cannot make an object
    /// accidentally click-through.
    pub fn from_usd(left: Option<&str>, right: Option<&str>) -> Option<Self> {
        fn parse(value: Option<&str>) -> Option<PointerInteraction> {
            match value {
                Some("pass_through") => Some(PointerInteraction::PassThrough),
                Some("context") => Some(PointerInteraction::Context),
                Some("block") | Some(_) => Some(PointerInteraction::Block),
                None => None,
            }
        }

        let left = parse(left);
        let right = parse(right);
        (left.is_some() || right.is_some()).then(|| Self {
            left: left.unwrap_or_default(),
            right: right.unwrap_or_default(),
        })
    }
}

/// Marker resource indicating that a click-to-place spawn tool is armed.
#[derive(Resource, Default)]
pub struct SpawnToolActive(pub bool);

/// Which subsystem owns primary scene clicks for the active workbench mode.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneInteractionMode {
    /// Plain scene clicks may claim a controllable endpoint.
    #[default]
    Simulation,
    /// Plain scene clicks belong to editor selection and manipulation.
    Editor,
}

impl SceneInteractionMode {
    /// Stable semantic name exposed to authored interaction policies.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Simulation => "simulation",
            Self::Editor => "editor",
        }
    }
}

/// Marker resource indicating that a terrain-sculpt tool is armed.
#[derive(Resource, Default)]
pub struct TerrainToolActive(pub bool);

/// The script-authored click tool currently armed, by tool name, or `None`.
#[derive(Resource, Default)]
pub struct ArmedScriptTool(pub Option<String>);

impl lunco_core::SceneResource for ArmedScriptTool {}
impl lunco_core::SceneResource for DragModeActive {}
impl lunco_core::SceneResource for SpawnToolActive {}
impl lunco_core::SceneResource for TerrainToolActive {}

impl ArmedScriptTool {
    /// Whether any script tool is armed.
    pub fn armed(&self) -> bool {
        self.0.is_some()
    }

    /// Whether `name` is the armed tool.
    pub fn is(&self, name: &str) -> bool {
        self.0.as_deref() == Some(name)
    }
}

/// Shared gate for cursor-driven editor modes.
#[derive(bevy::ecs::system::SystemParam)]
pub struct CursorModeActive<'w> {
    spawn_tool: Option<Res<'w, SpawnToolActive>>,
    terrain_tool: Option<Res<'w, TerrainToolActive>>,
    script_tool: Option<Res<'w, ArmedScriptTool>>,
}

impl CursorModeActive<'_> {
    /// True while any editor mode is using the cursor.
    pub fn any(&self) -> bool {
        self.spawn_tool.as_ref().is_some_and(|tool| tool.0)
            || self.terrain_tool.as_ref().is_some_and(|tool| tool.0)
            || self.script_tool.as_ref().is_some_and(|tool| tool.armed())
    }
}

#[cfg(test)]
mod tests {
    use super::{PointerInteraction, PrimaryMousePointer, ScenePointerPolicy};
    use bevy::picking::pointer::Location;

    #[derive(bevy::prelude::Resource, Default)]
    struct MousePositionSample(Option<bevy::prelude::Vec2>);

    fn sample_primary_mouse_pointer(
        pointer: PrimaryMousePointer,
        mut sample: bevy::prelude::ResMut<MousePositionSample>,
    ) {
        sample.0 = pointer.position();
    }

    #[test]
    fn primary_mouse_pointer_reads_bevy_pointer_location_for_primary_window() {
        let mut app = bevy::prelude::App::new();
        app.init_resource::<MousePositionSample>()
            .init_resource::<bevy::picking::pointer::PointerMap>()
            .add_systems(bevy::prelude::Update, sample_primary_mouse_pointer);

        let window = app
            .world_mut()
            .spawn((bevy::window::Window::default(), bevy::window::PrimaryWindow))
            .id();
        let target = bevy::camera::RenderTarget::Window(bevy::window::WindowRef::Primary)
            .normalize(Some(window))
            .expect("primary window target");
        app.world_mut().spawn((
            bevy::picking::pointer::PointerId::Mouse,
            bevy::picking::pointer::PointerLocation::new(Location {
                target,
                position: bevy::prelude::Vec2::new(17.0, 29.0),
            }),
        ));

        app.update();

        assert_eq!(
            app.world().resource::<MousePositionSample>().0,
            Some(bevy::prelude::Vec2::new(17.0, 29.0))
        );
    }

    #[test]
    fn scene_pointer_policy_has_fail_safe_usd_semantics() {
        assert_eq!(
            ScenePointerPolicy::from_usd(Some("pass_through"), Some("context")),
            Some(ScenePointerPolicy {
                left: PointerInteraction::PassThrough,
                right: PointerInteraction::Context,
            })
        );
        assert_eq!(ScenePointerPolicy::from_usd(None, None), None);
        assert_eq!(
            ScenePointerPolicy::from_usd(Some("typo"), None),
            Some(ScenePointerPolicy {
                left: PointerInteraction::Block,
                right: PointerInteraction::Block,
            })
        );
    }
}
