//! Completed native-step acceleration at a rigid body's centre of mass.
//!
//! One solver interval supplies sensors, co-simulation ports and telemetry.
//! No derivative is taken over render frames or telemetry sampling intervals.

use avian3d::prelude::{
    AngularVelocity, Gravity, GravityScale, LinearVelocity, Physics, PhysicsSchedule,
    PhysicsStepSystems, PhysicsSystems, RigidBody, RigidBodyDisabled, Rotation,
};
use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_core::PhysicsStateReady;
use lunco_core_runtime::SimTick;

use crate::MovableBody;
use lunco_spatial::ActivePhysicsFrame;
use std::time::Duration;

/// Cached gravitational field in the body's Avian physics frame, m/s².
/// The environment owner computes this field and projects it into Avian's
/// `ConstantLinearAcceleration`. Other constant accelerations are not gravity.
#[derive(Component, Debug, Clone, Copy, Reflect, Default)]
#[reflect(Component)]
pub struct LocalGravity {
    acceleration: DVec3,
    change_origin: GravityChangeOrigin,
}

/// Distinguishes a changed field source from resampling at a moving consumer.
/// Projection can refresh the latter without notifying native force wake-up.
#[derive(Debug, Clone, Copy, Reflect, Default, PartialEq, Eq)]
pub enum GravityChangeOrigin {
    /// The field definition, provider pose, or reference frame changed.
    #[default]
    Source,
    /// An unchanged field was sampled at the consumer's current position.
    ConsumerPose,
}

impl LocalGravity {
    /// An externally supplied field; a changed value may wake native physics.
    pub fn new(acceleration: DVec3) -> Self {
        Self::sampled(acceleration, GravityChangeOrigin::Source)
    }

    /// A computed field with explicit source-versus-consumer provenance.
    pub fn sampled(acceleration: DVec3, change_origin: GravityChangeOrigin) -> Self {
        Self {
            acceleration,
            change_origin,
        }
    }

    /// Exact acceleration in the active physics frame, in m/s².
    pub fn acceleration(&self) -> DVec3 {
        self.acceleration
    }

    /// Why the field changed, for the native acceleration projection.
    pub fn change_origin(&self) -> GravityChangeOrigin {
        self.change_origin
    }

    /// Magnitude in m/s².
    pub fn magnitude(&self) -> f64 {
        self.acceleration.length()
    }

    /// Downward unit vector; a zero field has the conventional -Y direction.
    pub fn direction(&self) -> DVec3 {
        if self.acceleration.length_squared() > 0.0 {
            self.acceleration.normalize()
        } else {
            DVec3::NEG_Y
        }
    }
}

/// A finite-step measurement, not an instantaneous impact peak.
///
/// `linear_world` is Δv/Δt. Specific force is `(Δv/Δt) - gravity`, so a parked
/// accelerometer reads the support load and an ideal free-falling one reads
/// zero. Its magnitude is independent of attitude. The body vector uses the
/// completed attitude. A sensor away from the centre of mass additionally
/// needs its lever-arm terms; that is a mounted-sensor model's responsibility.
#[derive(Component, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
pub struct SolvedBodyAcceleration {
    pub linear_world: DVec3,
    pub angular_world: DVec3,
    pub specific_force_world: Option<DVec3>,
    pub specific_force_body: Option<DVec3>,
    pub interval_s: f64,
    pub tick: Option<u64>,
    /// False before the first complete, finite native solver interval.
    pub valid: bool,
    /// The body cannot move, so the sample holds at every tick until the pose or the
    /// field changes.
    at_rest: bool,
    #[reflect(ignore)]
    start: Option<IntervalStart>,
    #[reflect(ignore)]
    boundary: Option<VelocityBoundary>,
}

impl SolvedBodyAcceleration {
    /// Whether the sample is valid for the completed step `tick`.
    pub fn holds_at(&self, tick: u64) -> bool {
        self.valid && (self.at_rest || self.tick == Some(tick))
    }

    fn set_specific_force(&mut self, gravity: Option<DVec3>, rotation: &Rotation) {
        self.specific_force_world = gravity
            .map(|gravity| self.linear_world - gravity)
            .filter(|force| force.is_finite());
        self.specific_force_body = self
            .specific_force_world
            .filter(|_| rotation.0.is_finite() && rotation.0.is_normalized())
            // Native unit tolerance is f32; the widened frame rotation must be unit in f64.
            .map(|force| rotation.0.as_dquat().normalize().inverse() * force);
    }
}

/// Gravitational acceleration of a body. Avian applies GravityScale only to its global
/// gravity. The environment's local field is a separate constant acceleration.
fn gravity_of(
    global: Option<&Gravity>,
    scale: Option<&GravityScale>,
    local: Option<&LocalGravity>,
) -> Option<DVec3> {
    global
        .map(|global| {
            global.0.as_dvec3() * f64::from(scale.map_or(1.0, |s| s.0))
                + local.map_or(DVec3::ZERO, |g| g.acceleration())
        })
        .filter(|g| g.is_finite())
}

#[derive(Debug, Clone, Copy)]
struct IntervalStart {
    linear: DVec3,
    angular: DVec3,
    gravity: Option<DVec3>,
    frame: Option<Entity>,
    end_time: Duration,
    dt_s: f64,
}

/// Completed physics measurements precede telemetry retention and other readers.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BodyAccelerationSampleSet;

#[derive(Debug, Clone, Copy)]
struct VelocityBoundary {
    linear: DVec3,
    angular: DVec3,
    time: Duration,
    frame: Option<Entity>,
}

/// Installed by the native physics owner, independently of UI and co-simulation.
pub(crate) fn install(app: &mut App) {
    app.register_type::<LocalGravity>()
        .register_type::<SolvedBodyAcceleration>()
        .register_required_components::<RigidBody, SolvedBodyAcceleration>()
        .add_observer(retire_body_sample)
        .add_observer(invalidate_unready_sample)
        .add_observer(invalidate_disabled_sample)
        .add_observer(retire_moving_sample)
        .add_observer(renew_resting_sample)
        .add_systems(
            PhysicsSchedule,
            begin_interval
                .after(PhysicsStepSystems::First)
                .before(PhysicsStepSystems::BroadPhase),
        )
        .add_systems(
            FixedPostUpdate,
            (finish_interval, sample_bodies_at_rest)
                .after(PhysicsSystems::Writeback)
                .before(PhysicsSystems::Last)
                .in_set(BodyAccelerationSampleSet),
        );
}

fn retire_body_sample(event: On<Remove<RigidBody>>, mut commands: Commands) {
    commands
        .entity(event.entity)
        .try_remove::<SolvedBodyAcceleration>();
}

fn invalidate_unready_sample(
    event: On<Remove<PhysicsStateReady>>,
    mut samples: Query<&mut SolvedBodyAcceleration>,
) {
    if let Ok(mut sample) = samples.get_mut(event.entity) {
        *sample = SolvedBodyAcceleration::default();
    }
}

fn invalidate_disabled_sample(
    event: On<Add<RigidBodyDisabled>>,
    mut samples: Query<&mut SolvedBodyAcceleration>,
) {
    if let Ok(mut sample) = samples.get_mut(event.entity) {
        *sample = SolvedBodyAcceleration::default();
    }
}

type RestingSample = (
    &'static Rotation,
    Option<&'static LocalGravity>,
    Option<&'static GravityScale>,
    &'static mut SolvedBodyAcceleration,
);
type AtRest = (
    With<RigidBody>,
    Without<MovableBody>,
    Without<RigidBodyDisabled>,
);

/// The body no longer moves: its sample is taken by [`sample_bodies_at_rest`] from now on.
fn retire_moving_sample(
    event: On<Remove<MovableBody>>,
    mut samples: Query<&mut SolvedBodyAcceleration>,
) {
    if let Ok(mut sample) = samples.get_mut(event.entity) {
        *sample = SolvedBodyAcceleration::default();
    }
}

/// A removed component is no change that [`sample_bodies_at_rest`] sees, but the written
/// sample is.
fn renew_resting_sample(
    event: On<Remove<(RigidBodyDisabled, LocalGravity, GravityScale)>>,
    mut samples: Query<&mut SolvedBodyAcceleration, Without<MovableBody>>,
) {
    if let Ok(mut sample) = samples.get_mut(event.entity) {
        *sample = SolvedBodyAcceleration::default();
    }
}

/// A body that cannot move reads the support load. Only the bodies whose pose, field or
/// sample changed are visited, or all of them when the global gravity did.
fn sample_bodies_at_rest(
    tick: Option<Res<SimTick>>,
    gravity: Option<Res<Gravity>>,
    mut bodies: ParamSet<(
        Query<
            RestingSample,
            (
                AtRest,
                Or<(
                    Changed<Rotation>,
                    Changed<LocalGravity>,
                    Changed<GravityScale>,
                    Changed<SolvedBodyAcceleration>,
                )>,
            ),
        >,
        Query<RestingSample, AtRest>,
    )>,
) {
    let sample = |(rotation, local, scale, mut sample): (
        &Rotation,
        Option<&LocalGravity>,
        Option<&GravityScale>,
        Mut<SolvedBodyAcceleration>,
    )| {
        *sample = SolvedBodyAcceleration {
            tick: tick.as_ref().map(|tick| tick.0),
            valid: true,
            at_rest: true,
            ..default()
        };
        sample.set_specific_force(gravity_of(gravity.as_deref(), scale, local), rotation);
    };
    if gravity.as_ref().is_some_and(|gravity| gravity.is_changed()) {
        bodies.p1().iter_mut().for_each(sample);
    } else {
        bodies.p0().iter_mut().for_each(sample);
    }
}

fn begin_interval(
    gravity: Option<Res<Gravity>>,
    time: Res<Time<Physics>>,
    frame: Option<Res<ActivePhysicsFrame>>,
    mut bodies: Query<
        (
            &LinearVelocity,
            &AngularVelocity,
            Option<&LocalGravity>,
            Option<&GravityScale>,
            Has<RigidBodyDisabled>,
            &mut SolvedBodyAcceleration,
        ),
        With<MovableBody>,
    >,
) {
    for (linear, angular, local, scale, disabled, mut sample) in &mut bodies {
        if disabled || !linear.0.is_finite() || !angular.0.is_finite() {
            *sample = SolvedBodyAcceleration::default();
            continue;
        }
        let frame = frame.as_ref().map(|f| f.0);
        if sample
            .boundary
            .is_some_and(|b| b.time == time.elapsed() && b.frame == frame)
        {
            sample.start = None;
            continue;
        }
        sample.at_rest = false;
        sample.start = {
            let field = gravity_of(gravity.as_deref(), scale, local);
            // Include impulses between completed steps. New bodies, clock
            // discontinuities and frame migrations seed a local baseline.
            let previous = sample.boundary.filter(|b| {
                b.frame == frame && time.elapsed().checked_sub(time.delta()) == Some(b.time)
            });
            Some(IntervalStart {
                linear: previous.map_or(linear.0.as_dvec3(), |b| b.linear),
                angular: previous.map_or(angular.0.as_dvec3(), |b| b.angular),
                gravity: field,
                frame,
                end_time: time.elapsed(),
                dt_s: time.delta_secs_f64(),
            })
        };
    }
}

fn finish_interval(
    tick: Option<Res<SimTick>>,
    faults: Option<Res<lunco_core::RuntimeFaults>>,
    frame: Option<Res<ActivePhysicsFrame>>,
    mut bodies: Query<
        (
            &LinearVelocity,
            &AngularVelocity,
            &Rotation,
            &mut SolvedBodyAcceleration,
        ),
        (With<MovableBody>, Without<RigidBodyDisabled>),
    >,
) {
    for (linear, angular, rotation, mut sample) in &mut bodies {
        let Some(start) = sample.start.take() else {
            continue;
        };
        sample.valid = false;
        sample.specific_force_world = None;
        sample.specific_force_body = None;
        sample.boundary = None;
        let dt = start.dt_s;
        if !dt.is_finite()
            || dt <= 0.0
            || faults.as_ref().is_some_and(|f| f.active())
            || start.frame != frame.as_ref().map(|f| f.0)
        {
            continue;
        }
        let a = (linear.0.as_dvec3() - start.linear) / dt;
        let alpha = (angular.0.as_dvec3() - start.angular) / dt;
        if !a.is_finite() || !alpha.is_finite() {
            continue;
        }
        sample.linear_world = a;
        sample.angular_world = alpha;
        sample.interval_s = dt;
        sample.tick = tick.as_ref().map(|t| t.0);
        sample.valid = true;
        sample.boundary = Some(VelocityBoundary {
            linear: linear.0.as_dvec3(),
            angular: angular.0.as_dvec3(),
            time: start.end_time,
            frame: start.frame,
        });
        sample.set_specific_force(start.gravity, rotation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::{Quat, Vec3};

    #[test]
    fn a_body_that_cannot_move_reads_the_support_load_without_being_visited_again() {
        let mut app = App::new();
        crate::MovableBodyPlugin::require(&mut app);
        app.insert_resource(Gravity(Vec3::ZERO.into()))
            .insert_resource(SimTick(3))
            .add_observer(retire_moving_sample)
            .add_observer(renew_resting_sample)
            .add_systems(Update, sample_bodies_at_rest);
        let turned = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let body = app
            .world_mut()
            .spawn((
                RigidBody::Static,
                Rotation(turned.into()),
                SolvedBodyAcceleration::default(),
                LocalGravity::new(DVec3::new(0.0, -1.62, 0.0)),
            ))
            .id();
        let sample = |app: &App| *app.world().get::<SolvedBodyAcceleration>(body).unwrap();
        let changed = |app: &App| {
            app.world()
                .entity(body)
                .get_ref::<SolvedBodyAcceleration>()
                .unwrap()
                .last_changed()
        };

        app.update();
        let first = sample(&app);
        assert!(first.holds_at(3) && first.holds_at(900));
        assert_eq!(first.linear_world, DVec3::ZERO);
        assert_eq!(first.specific_force_world, Some(DVec3::new(0.0, 1.62, 0.0)));
        let along = first.specific_force_body.unwrap();
        assert!(
            (along - DVec3::new(0.0, 0.0, -1.62)).length() < 1e-6,
            "{along}"
        );

        let tick = changed(&app);
        app.update();
        app.update();
        assert_eq!(
            changed(&app),
            tick,
            "nothing changed, so nothing is written"
        );

        app.world_mut()
            .entity_mut(body)
            .insert(LocalGravity::new(DVec3::new(0.0, -9.81, 0.0)));
        app.update();
        assert_eq!(
            sample(&app).specific_force_world,
            Some(DVec3::new(0.0, 9.81, 0.0))
        );

        app.world_mut().entity_mut(body).remove::<LocalGravity>();
        app.update();
        assert_eq!(sample(&app).specific_force_world, Some(DVec3::ZERO));

        app.world_mut().entity_mut(body).insert(RigidBody::Dynamic);
        app.update();
        app.world_mut().entity_mut(body).insert(RigidBody::Static);
        app.update();
        assert!(sample(&app).holds_at(7));
    }
}
