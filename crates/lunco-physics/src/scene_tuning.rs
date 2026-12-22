//! Scene-wide solver and continuous-collision settings, and per-body CCD intent.
//!
//! The USD bridge authors these from the composed `PhysicsScene` prim and from
//! each rigid body; this owner turns them into Avian's own components and
//! resources. A Twin sets them once on its shared `PhysicsScene`, and a scene or
//! test may override them there. A body may opt in or out on its own prim.
//!
//! Continuous collision has two mechanisms, each resolved per body in this order:
//!
//! 1. the body's standard `physxRigidBody:enableSpeculativeCCD` and
//!    `physxRigidBody:enableCCD`, where an authored `false` turns it fully off;
//! 2. for speculative contacts, the scene's `lunco:physics:speculativeByDefault`;
//! 3. the simulator's [`ContinuousCollisionDefaults`] setting.
//!
//! As in PhysX, the scene's standard `physxScene:enableCCD = false` turns swept
//! CCD off for every body in it.
//!
//! Speculative contacts add contacts that will close within the step, bounded by
//! [`ContinuousCollisionSettings::speculative_max_distance_m`], so a fast body
//! stops at the surface instead of being found inside it. A swept body is also
//! swept along its trajectory against every body once it moves faster than the
//! sweep threshold.

use avian3d::dynamics::solver::SolverConfig;
use avian3d::prelude::{CcdFilter, SpeculativeCcd, SubstepCount, SweptCcd};
use bevy::prelude::*;
use lunco_core::{AppSceneExt, SceneResource};

/// Default cap on a body's speculative contact distance per step, in metres:
/// the travel of one 60 Hz tick at 60 m/s.
pub const DEFAULT_SPECULATIVE_MAX_DISTANCE_M: f32 = 1.0;
/// Avian's default: a body is swept once it moves half its CCD thickness in a step.
pub const DEFAULT_SWEEP_THRESHOLD: f32 = 0.5;

/// Simulator-wide continuous-collision defaults, for bodies and scenes that
/// author neither choice. The application owns the persisted setting.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq, Reflect)]
#[reflect(Resource)]
pub struct ContinuousCollisionDefaults {
    /// Speculative contacts for every moving body.
    pub speculative: bool,
    /// Swept CCD for every moving body.
    pub swept: bool,
}

impl Default for ContinuousCollisionDefaults {
    fn default() -> Self {
        Self {
            speculative: true,
            swept: false,
        }
    }
}

/// Scene-wide continuous-collision settings.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Resource)]
pub struct ContinuousCollisionSettings {
    /// Speculative contacts for bodies that author nothing; `None` follows the simulator.
    pub speculative_by_default: Option<bool>,
    /// The scene's `physxScene:enableCCD`: when false, no body is swept.
    pub swept_enabled: bool,
    /// Upper bound of a body's speculative contact distance per step, metres.
    pub speculative_max_distance_m: f32,
    /// Fraction of a body's CCD thickness it may travel in a step before it is swept.
    pub sweep_threshold: f32,
}

impl Default for ContinuousCollisionSettings {
    fn default() -> Self {
        Self {
            speculative_by_default: None,
            swept_enabled: true,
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

/// Scene-wide overrides of Avian's solver. `None` keeps the engine value.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Reflect)]
#[reflect(Resource)]
pub struct SolverTuning {
    /// Solver substeps in one fixed simulation step (`lunco:physics:substeps`).
    pub substeps: Option<u32>,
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
    /// Swept CCD (`physxRigidBody:enableCCD`); `None` follows the scene.
    pub swept: Option<bool>,
    /// Speculative contacts on or off (`physxRigidBody:enableSpeculativeCCD`);
    /// `None` follows the scene.
    pub speculative: Option<bool>,
    /// The body does not move under the solver: no sweep, no speculative margin.
    pub immobile: bool,
}

impl ContinuousCollisionPolicy {
    /// The native components for this policy under the scene `settings` and
    /// the simulator `defaults`.
    pub fn components(
        self,
        settings: &ContinuousCollisionSettings,
        defaults: &ContinuousCollisionDefaults,
    ) -> (SweptCcd, SpeculativeCcd) {
        if self.immobile {
            return (
                SweptCcd::default().with_filter(CcdFilter::NONE),
                SpeculativeCcd::ZERO,
            );
        }
        let swept = settings.swept_enabled && self.swept.unwrap_or(defaults.swept);
        let swept = SweptCcd::default()
            .with_filter(if swept {
                CcdFilter::ALL
            } else {
                CcdFilter::NONE
            })
            .with_threshold(settings.sweep_threshold);
        let speculative = self
            .speculative
            .or(settings.speculative_by_default)
            .unwrap_or(defaults.speculative);
        let speculative = if speculative {
            SpeculativeCcd::new(settings.speculative_max_distance_m)
        } else {
            SpeculativeCcd::ZERO
        };
        (swept, speculative)
    }
}

fn apply_continuous_collision(
    settings: Res<ContinuousCollisionSettings>,
    defaults: Res<ContinuousCollisionDefaults>,
    all: Query<(Entity, &ContinuousCollisionPolicy)>,
    changed: Query<(Entity, &ContinuousCollisionPolicy), Changed<ContinuousCollisionPolicy>>,
    mut commands: Commands,
) {
    let mut apply = |entity: Entity, policy: &ContinuousCollisionPolicy| {
        commands
            .entity(entity)
            .try_insert(policy.components(&settings, &defaults));
    };
    if settings.is_changed() || defaults.is_changed() {
        all.iter()
            .for_each(|(entity, policy)| apply(entity, policy));
    } else {
        changed
            .iter()
            .for_each(|(entity, policy)| apply(entity, policy));
    }
}

/// Apply [`SolverTuning`] over the solver configuration the engine started with.
///
/// Runs before the frame's fixed steps, so a scene's values are in place before
/// its scripts start. A script that then changes the substeps keeps its value
/// until the scene's tuning changes or the scene is retired.
fn apply_solver_tuning(
    tuning: Res<SolverTuning>,
    config: Option<ResMut<SolverConfig>>,
    substeps: Option<ResMut<SubstepCount>>,
    mut baseline: Local<Option<(SolverConfig, u32)>>,
) {
    let (Some(mut config), Some(mut substeps)) = (config, substeps) else {
        return;
    };
    let (base, base_substeps) = baseline
        .get_or_insert_with(|| (config.clone(), substeps.0))
        .clone();
    // Written even when equal: diagnostics compare the live count with the
    // scene's own, and refresh when this resource changes.
    substeps.0 = tuning.substeps.unwrap_or(base_substeps);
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
            .init_resource::<ContinuousCollisionDefaults>()
            .register_type::<ContinuousCollisionDefaults>()
            .register_type::<ContinuousCollisionSettings>()
            .register_type::<SolverTuning>()
            .register_type::<ContinuousCollisionPolicy>()
            .add_systems(
                PreUpdate,
                apply_solver_tuning.run_if(resource_changed::<SolverTuning>),
            )
            .add_systems(FixedPreUpdate, apply_continuous_collision);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DEFAULT_SUBSTEP_COUNT, scene_standard_substeps, set_solver_substeps, solver_substeps,
    };

    #[test]
    fn an_unauthored_body_follows_the_simulator_defaults() {
        let settings = ContinuousCollisionSettings::default();
        let defaults = ContinuousCollisionDefaults::default();
        let (swept, speculative) =
            ContinuousCollisionPolicy::default().components(&settings, &defaults);
        assert!(
            swept.filter.is_empty(),
            "the simulator sweeps nothing by default"
        );
        assert_eq!(
            speculative,
            SpeculativeCcd::new(DEFAULT_SPECULATIVE_MAX_DISTANCE_M)
        );
        let (swept, speculative) = ContinuousCollisionPolicy::default().components(
            &settings,
            &ContinuousCollisionDefaults {
                speculative: false,
                swept: true,
            },
        );
        assert_eq!(swept.filter, CcdFilter::ALL);
        assert_eq!(speculative, SpeculativeCcd::ZERO);
    }

    #[test]
    fn the_scene_wins_over_the_simulator_and_the_body_over_the_scene() {
        let settings = ContinuousCollisionSettings {
            speculative_by_default: Some(false),
            swept_enabled: true,
            speculative_max_distance_m: 0.25,
            sweep_threshold: 0.2,
        };
        let defaults = ContinuousCollisionDefaults {
            speculative: true,
            swept: true,
        };
        let (swept, speculative) =
            ContinuousCollisionPolicy::default().components(&settings, &defaults);
        assert_eq!(swept.filter, CcdFilter::ALL);
        assert_eq!(swept.threshold, 0.2);
        assert_eq!(
            speculative,
            SpeculativeCcd::ZERO,
            "the scene wins over the simulator"
        );
        let policy = ContinuousCollisionPolicy {
            swept: Some(false),
            speculative: Some(true),
            immobile: false,
        };
        let (swept, speculative) = policy.components(&settings, &defaults);
        assert!(
            swept.filter.is_empty(),
            "an authored false turns sweeping off"
        );
        assert_eq!(speculative, SpeculativeCcd::new(0.25));
        let gated = ContinuousCollisionSettings {
            swept_enabled: false,
            ..settings
        };
        let policy = ContinuousCollisionPolicy {
            swept: Some(true),
            ..policy
        };
        assert!(
            policy.components(&gated, &defaults).0.filter.is_empty(),
            "physxScene:enableCCD = false disables every sweep"
        );
    }

    #[test]
    fn an_immobile_body_is_neither_swept_nor_speculative() {
        let policy = ContinuousCollisionPolicy {
            swept: Some(true),
            speculative: Some(true),
            immobile: true,
        };
        let (swept, speculative) = policy.components(
            &ContinuousCollisionSettings::default(),
            &ContinuousCollisionDefaults::default(),
        );
        assert!(swept.filter.is_empty());
        assert_eq!(speculative, SpeculativeCcd::ZERO);
    }

    #[test]
    fn a_scene_selects_its_substeps_and_teardown_restores_the_standard() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, SceneTuningPlugin))
            .insert_resource(SolverConfig::default())
            .insert_resource(SubstepCount(DEFAULT_SUBSTEP_COUNT));
        app.update();
        assert_eq!(solver_substeps(app.world()), Some(DEFAULT_SUBSTEP_COUNT));

        app.world_mut().resource_mut::<SolverTuning>().substeps = Some(16);
        app.update();
        assert_eq!(solver_substeps(app.world()), Some(16));
        assert_eq!(scene_standard_substeps(app.world()), 16);

        // A script's change lasts until the scene is retired.
        set_solver_substeps(app.world_mut(), 32).expect("valid diagnostic value");
        app.update();
        assert_eq!(solver_substeps(app.world()), Some(32));

        lunco_core::run_scene_teardown(app.world_mut());
        app.update();
        assert_eq!(solver_substeps(app.world()), Some(DEFAULT_SUBSTEP_COUNT));
        assert_eq!(scene_standard_substeps(app.world()), DEFAULT_SUBSTEP_COUNT);
    }
}
