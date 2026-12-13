//! Shared contracts between specialized USD simulation projection and cosim.
//!
//! This package intentionally contains no projection systems. It owns only the
//! small ECS and scheduling vocabulary that must be understood by both the
//! vehicle adapter and the co-simulation adapter. Keeping that vocabulary out
//! of either implementation crate prevents one large projector from becoming
//! the dependency of the other.

use bevy_ecs::prelude::*;
use bevy_math::{DVec3, Quat};
use bevy_reflect::Reflect;
use std::collections::HashSet;

/// Ordered phases shared by the USD simulation projections.
///
/// The vehicle projector publishes generic physical intent in `Projection`;
/// the co-simulation projector consumes it in its `Scene` phase. The
/// application composition configures the complete ordering after installing
/// the independent USD simulation projection plugins.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UsdSimSet {
    /// Prepares render-free shader intent before domain simulation projection.
    ///
    /// The shader projector and vehicle projector are independent production
    /// packages. This phase is their shared ordering boundary rather than a
    /// dependency from one implementation onto the other.
    ProjectionPrepare,
    /// Publishes the composed USD simulation and celestial components.
    Projection,
    /// Converts `ShouldBeDynamic` bodies only after their ground is known ready.
    ActivateDynamicBodies,
}

/// Marks completion of the native vehicle/physics facet projection.
/// Co-simulation source discovery uses its own `UsdSourcedCosim` marker;
/// admitting a program does not complete this native owner's work.
#[derive(Component)]
pub struct UsdSimProcessed;

/// Composed property connection represented by a derived `SimConnection`.
/// The runtime ports may belong to forwarding or generated entities.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct UsdWiredConnection {
    /// Projected prim owning the authored sink property, scoped to its stage instance.
    pub owner: Entity,
    /// Exact authored source property path.
    pub source: String,
    /// Exact authored target property path, including its namespace.
    pub target: String,
}

/// Coalesced entity work shared by independent USD simulation projectors.
///
/// Each owner keeps its own instance so one projector cannot consume another
/// projector's work. Lifecycle observers queue entity IDs; a single bootstrap
/// discovery can cover entities that existed before that owner was installed.
#[derive(Debug, Default)]
pub struct PendingEntityWork {
    entities: HashSet<Entity>,
    initial_discovery: bool,
}

impl PendingEntityWork {
    /// Start with one population discovery for entities already in the world.
    pub fn with_initial_discovery() -> Self {
        Self {
            entities: HashSet::new(),
            initial_discovery: true,
        }
    }

    /// Queue an entity once, coalescing repeated lifecycle signals.
    pub fn queue(&mut self, entity: Entity) {
        self.entities.insert(entity);
    }

    /// Remove an entity whose relevant owner component was removed.
    pub fn forget(&mut self, entity: Entity) {
        self.entities.remove(&entity);
    }

    /// Whether this entity is currently queued.
    pub fn contains(&self, entity: Entity) -> bool {
        self.entities.contains(&entity)
    }

    /// Whether bootstrap discovery or queued entity work remains.
    pub fn has_work(&self) -> bool {
        self.initial_discovery || !self.entities.is_empty()
    }

    /// Consume the one-time bootstrap-discovery request, if present.
    pub fn take_initial_discovery(&mut self) -> bool {
        std::mem::take(&mut self.initial_discovery)
    }

    /// Take queued entities so new lifecycle events can accumulate separately.
    pub fn take_queued(&mut self) -> HashSet<Entity> {
        std::mem::take(&mut self.entities)
    }

    /// Add entities discovered by an owner's one-time bootstrap query.
    pub fn extend(&mut self, entities: impl IntoIterator<Item = Entity>) {
        self.entities.extend(entities);
    }

    /// Retire all work when the scene owning those entities is torn down.
    pub fn clear(&mut self) {
        self.entities.clear();
        self.initial_discovery = false;
    }
}

/// Authored gear-joint data held until all referenced bodies are admitted.
#[derive(Component)]
pub struct PendingDifferential {
    /// Composed paths of the explicitly authored geared hinges.
    pub hinges: [String; 2],
    /// Stable identity of the authored gear joint.
    pub order_key: lunco_physics::PhysicsOrderKey,
    /// Composed prim path of the frame both hinges turn against.
    pub chassis: String,
    /// Composed prim path of the first geared body.
    pub rocker_a: String,
    /// Composed prim path of the second geared body.
    pub rocker_b: String,
    /// Authored gear ratio.
    pub ratio: f64,
    /// Authored rest offset.
    pub rest_offset: f64,
    /// Authored target velocity.
    pub target_velocity: f64,
    /// Authored stiffness.
    pub stiffness: f64,
    /// Authored damping.
    pub damping: f64,
    /// Authored maximum force.
    pub max_force: f64,
    /// Authored drive type.
    pub drive_type: lunco_mobility::DifferentialDriveType,
}

/// Set while a ground provider's static collider is still building.
///
/// The application-level terrain coordinator owns the flag, while the USD
/// simulation projector consumes it at the dynamic-body admission boundary.
/// Keeping this readiness contract here lets scene runners observe the same
/// state without depending on the full vehicle projector.
#[derive(Resource, Default)]
pub struct GroundColliderPending(pub bool);

impl lunco_core::SceneResource for GroundColliderPending {}

/// State needed to display and animate a joint-based wheel.
///
/// The vehicle projector owns the physical wheel, while render and editor
/// systems consume this shared component to identify its visual child and
/// reconstruct proxy motion. Keeping the data contract here prevents those
/// consumers from depending on the complete vehicle projector.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component)]
pub struct PhysicalWheel {
    /// Authored render root or generated primitive mesh child whose local
    /// rotation is authored on a client proxy. `None` without either form.
    pub visual_entity: Option<Entity>,
    /// Rolling radius (m); the proxy roll rate is `ω = v_long / r`.
    pub wheel_radius: f32,
    /// Authored wheel width (m), retained so a live width edit can rebuild the
    /// collider instead of changing density while leaving the old shape in place.
    pub wheel_width: f32,
    /// Mechanical axle basis. The roll axle is `axis_rot · Y`, independently
    /// of whether authored geometry is a mesh or an analytic primitive.
    pub axis_rot: Quat,
    /// Render-root rest rotation composed with its generated geometry basis.
    /// Mesh vertices already express their canonical prim frame.
    pub geometry_basis: Quat,
    /// The wheel prim's own generated primitive mesh is its visual: no authored
    /// render root exists, and `geometry_basis` mounts that mesh on the body.
    pub generated_visual: bool,
    /// Integrated roll angle (rad), wrapped to `[0, 2π)`. Client display state;
    /// unused on the host (the body carries the real rotation there).
    pub spin_angle: f32,
    /// Wheel mount offset in the enclosing vehicle frame. A client proxy can
    /// reconstruct the wheel's position as `chassis_pos + chassis_rot · mount_local`.
    pub mount_local: DVec3,
}

#[cfg(test)]
mod pending_entity_work_tests {
    use super::PendingEntityWork;
    use bevy_ecs::entity::Entity;

    #[test]
    fn coalesces_entity_signals_and_drains_only_queued_work() {
        let first = Entity::from_bits(1);
        let second = Entity::from_bits(2);
        let mut work = PendingEntityWork::default();

        work.queue(first);
        work.queue(first);
        work.queue(second);

        let queued = work.take_queued();
        assert_eq!(queued.len(), 2);
        assert!(queued.contains(&first));
        assert!(queued.contains(&second));
        assert!(!work.has_work());
    }

    #[test]
    fn bootstrap_and_scene_reset_have_explicit_lifetimes() {
        let entity = Entity::from_bits(3);
        let mut work = PendingEntityWork::with_initial_discovery();

        assert!(work.has_work());
        assert!(work.take_initial_discovery());
        assert!(!work.take_initial_discovery());
        work.queue(entity);
        work.clear();

        assert!(!work.has_work());
        assert!(!work.contains(entity));
    }
}
