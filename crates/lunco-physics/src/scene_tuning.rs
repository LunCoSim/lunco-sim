//! Scene-wide solver and continuous-collision settings, and per-body CCD intent.
//!
//! The USD bridge authors these from the composed `PhysicsScene` prim and from
//! each rigid body; this owner turns them into Avian's own components and
//! resources. A Twin sets them once on its shared `PhysicsScene`, and a scene or
//! test may override them there. A body may opt in or out on its own prim.
//!
//! Speculative contacts are the default for every moving body: Avian adds
//! contacts that will close within the step, bounded by
//! [`ContinuousCollisionSettings::speculative_max_distance_m`], so a fast body
//! stops at the surface instead of being found inside it. Swept CCD stays
//! automatic for bodies moving faster than the sweep threshold; a body that
//! authors `physxRigidBody:enableCCD = true` is also swept against dynamic bodies.

use avian3d::dynamics::solver::SolverConfig;
use avian3d::prelude::{CcdFilter, SpeculativeCcd, SweptCcd};
use bevy::prelude::*;
use lunco_core::{AppSceneExt, SceneResource};

/// Default cap on a body's speculative contact distance per step, in metres:
/// the travel of one 60 Hz tick at 60 m/s.
pub const DEFAULT_SPECULATIVE_MAX_DISTANCE_M: f32 = 1.0;
/// Avian's default: a body is swept once it moves half its CCD thickness in a step.
pub const DEFAULT_SWEEP_THRESHOLD: f32 = 0.5;

/// Scene-wide continuous-collision settings.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Resource)]
pub struct ContinuousCollisionSettings {
    /// Whether bodies that author nothing get speculative contacts.
    pub speculative_by_default: bool,
    /// Upper bound of a body's speculative contact distance per step, metres.
    pub speculative_max_distance_m: f32,
    /// Fraction of a body's CCD thickness it may travel in a step before it is swept.
    pub sweep_threshold: f32,
}

impl Default for ContinuousCollisionSettings {
    fn default() -> Self {
        Self {
            speculative_by_default: true,
            speculative_max_distance_m: DEFAULT_SPECULATIVE_MAX_DISTANCE_M,
            sweep_threshold: DEFAULT_SWEEP_THRESHOLD,
        }
    }
}

impl SceneResource for ContinuousCollisionSettings {
    fn clear_scene(&mut self) {
        *self = Self::default();
    }
}

/// Scene-wide overrides of Avian's contact solver. `None` keeps the engine value.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Reflect)]
#[reflect(Resource)]
pub struct SolverTuning {
    /// Normal speed below which contacts do not bounce, m/s (`physxScene:bounceThreshold`).
    pub restitution_threshold: Option<f32>,
    /// Contact stiffness as a multiple of the substep frequency.
    pub contact_frequency_factor: Option<f32>,
    /// Damping ratio of the contact spring.
    pub contact_damping_ratio: Option<f32>,
    /// Fastest speed at which overlap is pushed apart, m/s.
    pub max_overlap_solve_speed: Option<f32>,
}

impl SceneResource for SolverTuning {
    fn clear_scene(&mut self) {
        *self = Self::default();
    }
}

/// A body's own continuous-collision choices, as authored on its prim.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
#[reflect(Component)]
pub struct ContinuousCollisionPolicy {
    /// Sweep against every body type, dynamic ones included (`physxRigidBody:enableCCD`).
    pub swept: bool,
    /// Speculative contacts on or off (`physxRigidBody:enableSpeculativeCCD`);
    /// `None` follows the scene.
    pub speculative: Option<bool>,
    /// The body does not move under the solver: no sweep, no speculative margin.
    pub immobile: bool,
}

impl ContinuousCollisionPolicy {
    /// The native components for this policy under `settings`.
    pub fn components(self, settings: &ContinuousCollisionSettings) -> (SweptCcd, SpeculativeCcd) {
        if self.immobile {
            return (
                SweptCcd::default().with_filter(CcdFilter::NONE),
                SpeculativeCcd::ZERO,
            );
        }
        let swept = SweptCcd::default()
            .with_filter(if self.swept {
                CcdFilter::ALL
            } else {
                CcdFilter::DEFAULT
            })
            .with_threshold(settings.sweep_threshold);
        let speculative = if self.speculative.unwrap_or(settings.speculative_by_default) {
            SpeculativeCcd::new(settings.speculative_max_distance_m)
        } else {
            SpeculativeCcd::ZERO
        };
        (swept, speculative)
    }
}

fn apply_continuous_collision(
    settings: Res<ContinuousCollisionSettings>,
    all: Query<(Entity, &ContinuousCollisionPolicy)>,
    changed: Query<(Entity, &ContinuousCollisionPolicy), Changed<ContinuousCollisionPolicy>>,
    mut commands: Commands,
) {
    let mut apply = |entity: Entity, policy: &ContinuousCollisionPolicy| {
        commands
            .entity(entity)
            .try_insert(policy.components(&settings));
    };
    if settings.is_changed() {
        all.iter()
            .for_each(|(entity, policy)| apply(entity, policy));
    } else {
        changed
            .iter()
            .for_each(|(entity, policy)| apply(entity, policy));
    }
}

/// Apply [`SolverTuning`] over the solver configuration the engine started with.
fn apply_solver_tuning(
    tuning: Res<SolverTuning>,
    config: Option<ResMut<SolverConfig>>,
    mut baseline: Local<Option<SolverConfig>>,
) {
    let Some(mut config) = config else {
        return;
    };
    let base = baseline.get_or_insert_with(|| config.clone()).clone();
    let next = SolverConfig {
        restitution_threshold: tuning
            .restitution_threshold
            .unwrap_or(base.restitution_threshold),
        contact_frequency_factor: tuning
            .contact_frequency_factor
            .unwrap_or(base.contact_frequency_factor),
        contact_damping_ratio: tuning
            .contact_damping_ratio
            .unwrap_or(base.contact_damping_ratio),
        max_overlap_solve_speed: tuning
            .max_overlap_solve_speed
            .unwrap_or(base.max_overlap_solve_speed),
        ..base
    };
    if *config != next {
        *config = next;
    }
}

/// Owns [`ContinuousCollisionSettings`], [`SolverTuning`] and the per-body policy.
pub struct SceneTuningPlugin;

impl Plugin for SceneTuningPlugin {
    fn build(&self, app: &mut App) {
        app.init_scene_resource::<ContinuousCollisionSettings>()
            .init_scene_resource::<SolverTuning>()
            .register_type::<ContinuousCollisionSettings>()
            .register_type::<SolverTuning>()
            .register_type::<ContinuousCollisionPolicy>()
            .add_systems(
                FixedPreUpdate,
                (
                    apply_continuous_collision,
                    apply_solver_tuning.run_if(resource_changed::<SolverTuning>),
                ),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_body_gets_bounded_speculative_contacts_and_automatic_sweeps() {
        let settings = ContinuousCollisionSettings::default();
        let (swept, speculative) = ContinuousCollisionPolicy::default().components(&settings);
        assert_eq!(swept.filter, CcdFilter::DEFAULT);
        assert_eq!(swept.threshold, DEFAULT_SWEEP_THRESHOLD);
        assert_eq!(
            speculative,
            SpeculativeCcd::new(DEFAULT_SPECULATIVE_MAX_DISTANCE_M)
        );
    }

    #[test]
    fn authored_choices_win_over_the_scene() {
        let settings = ContinuousCollisionSettings {
            speculative_by_default: false,
            speculative_max_distance_m: 0.25,
            sweep_threshold: 0.2,
        };
        let policy = ContinuousCollisionPolicy {
            swept: true,
            speculative: Some(true),
            immobile: false,
        };
        let (swept, speculative) = policy.components(&settings);
        assert_eq!(swept.filter, CcdFilter::ALL);
        assert_eq!(swept.threshold, 0.2);
        assert_eq!(speculative, SpeculativeCcd::new(0.25));
        let off = ContinuousCollisionPolicy {
            speculative: Some(false),
            ..policy
        };
        assert_eq!(
            off.components(&ContinuousCollisionSettings::default()).1,
            SpeculativeCcd::ZERO
        );
    }

    #[test]
    fn an_immobile_body_is_neither_swept_nor_speculative() {
        let policy = ContinuousCollisionPolicy {
            swept: true,
            speculative: Some(true),
            immobile: true,
        };
        let (swept, speculative) = policy.components(&ContinuousCollisionSettings::default());
        assert!(swept.filter.is_empty());
        assert_eq!(speculative, SpeculativeCcd::ZERO);
    }
}
