//! Runtime telemetry for physical rigid-body state.
//!
//! Physics state is discovered from the live Avian body, not from authored
//! telemetry declarations. Only bodies that move publish it: a static body
//! (a standalone collider, terrain, or `physics:rigidBodyEnabled = false`)
//! has the authored pose and no kinematics, and its contacts are reported on
//! the moving body that touches it. An author who needs a value of a static
//! prim declares it with `LunCoTelemetryAPI`. USD supplies the owning prim path for presentation
//! and Avian supplies the measured world-frame kinematics. Acceleration is the
//! physics-owned native-interval measurement, shared with co-simulation and
//! sensors; this recorder does not calculate a second derivative.

use avian3d::prelude::{
    AngularVelocity, ComputedAngularInertia, ComputedCenterOfMass, ComputedMass, ContactGraph,
    LinearVelocity, Position, RigidBody, Rotation,
};
use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_core::{AppSceneExt, GlobalEntityId, SceneResource};
use lunco_core_runtime::SimTick;
use lunco_mobility::{Suspension, WheelRaycast};
use lunco_physics::kinematics::SolvedBodyAcceleration;
use lunco_signal::{
    ScalarRecordingBinding, SignalMeta, SignalPresentation, SignalRef, SignalRegistry, SignalSource,
};
use lunco_telemetry::{TelemetryChannelLimit, TelemetrySettings};
use lunco_time::MissionClock;
use std::collections::{HashMap, HashSet};

use lunco_usd_bevy_scene::UsdPrimPath;

/// Installs the post-step physics telemetry recorder.
///
/// Telemetry is a complete projection consumer, not vehicle realization. The
/// runtime composition installs it beside the vehicle and celestial projectors
/// so telemetry changes do not rebuild the vehicle projector.
pub struct PhysicsTelemetryPlugin;

impl Plugin for PhysicsTelemetryPlugin {
    fn build(&self, app: &mut App) {
        app.init_scene_resource::<PhysicsTelemetryState>()
            .add_systems(
                FixedLast,
                retain_physics_telemetry
                    .after(lunco_time::FixedCycleVerificationSet)
                    .run_if(lunco_time::fixed_cycle_integrated),
            );
    }
}

/// The component family that publishes a source's channels. A jointed wheel can
/// be a rigid body and a wheel at once; each family has its own recorders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SourceKind {
    Body,
    Wheel,
}

type SourceKey = (Entity, SourceKind);

#[derive(Resource, Default)]
pub struct PhysicsTelemetryState {
    /// Next physics-time batch sample. This owner-level gate keeps the body
    /// query out of fixed steps between telemetry batches.
    next_sample_time: Option<f64>,
    last_sample_time: Option<f64>,
    sample_rate_hz: Option<f64>,
    sources: HashMap<SourceKey, SourceRecorders>,
    /// The channel recorded in each registry slot this recorder admitted.
    slots: HashMap<usize, (SourceKey, PhysicsChannel)>,
}

impl SceneResource for PhysicsTelemetryState {}

impl PhysicsTelemetryState {
    /// Record from now on every channel whose history was read since the last
    /// pass, starting with this one. A channel stays recorded for as long as
    /// its source lives, so a history has no gaps after its first read.
    fn take_demand(&mut self, signals: &mut SignalRegistry) {
        signals.track_history_reads();
        for slot in signals.take_history_reads() {
            let Some(&(key, channel)) = self.slots.get(&slot) else {
                continue;
            };
            let Some(source) = self.sources.get_mut(&key) else {
                continue;
            };
            let recorder = &mut source.channels[channel as usize];
            if recorder
                .binding
                .as_ref()
                .is_some_and(|binding| binding.slot() == slot)
            {
                source.starting |= !recorder.demanded;
                recorder.demanded = true;
                source.demanded = true;
            }
        }
    }

    /// Forget a source whose component is gone. Its histories stay in the
    /// registry.
    fn retire(&mut self, key: SourceKey) {
        let Some(source) = self.sources.remove(&key) else {
            return;
        };
        for binding in source
            .channels
            .iter()
            .filter_map(|channel| channel.binding.as_ref())
        {
            if self
                .slots
                .get(&binding.slot())
                .is_some_and(|(owner, _)| *owner == key)
            {
                self.slots.remove(&binding.slot());
            }
        }
    }

    /// What this pass has to do for one source.
    fn work(&self, facts: &SourceFacts, stamp: RecordingStamp, due: bool) -> SourceWork {
        let source = self.sources.get(&facts.key);
        SourceWork {
            catalog: source.is_none_or(|source| source.catalog_is_stale(facts, stamp)),
            record: source.is_some_and(|source| source.starting || due && source.demanded),
        }
    }

    fn is_demanded(&self, key: SourceKey, channel: PhysicsChannel) -> bool {
        self.sources
            .get(&key)
            .is_some_and(|source| source.channels[channel as usize].demanded)
    }
}

/// Publish the kinematics channels of every moving body in the shared signal
/// registry, and record the ones somebody reads.
///
/// Every channel is listed with its metadata and an empty history. Samples are
/// recorded from the first read of a history on: a query, an export, or the
/// window's signal demand, which reads through the same registry call.
///
/// The system runs in `FixedLast` after native clock verification, so
/// one retained sample corresponds to one integrated physics state. The
/// shared registry policy applies the same rate, retention, and channel-limit
/// rules as all other runtime recorders; display deadband never removes a
/// simulation-time point from a history.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn retain_physics_telemetry(
    mut commands: Commands,
    settings: Option<Res<TelemetrySettings>>,
    limit: Option<Res<TelemetryChannelLimit>>,
    mut signals: Option<ResMut<SignalRegistry>>,
    mut state: ResMut<PhysicsTelemetryState>,
    tick: Res<SimTick>,
    mission_clock: Res<MissionClock>,
    timeline: Res<lunco_core_runtime::SimulationTimeline>,
    contact_graph: Option<Res<ContactGraph>>,
    mut removed_bodies: RemovedComponents<RigidBody>,
    mut removed_wheels: RemovedComponents<WheelRaycast>,
    mut sample_buffer: Local<Vec<PhysicsSample>>,
    mut queued_signal_sources: Local<HashSet<Entity>>,
    bodies: Query<
        (
            Entity,
            &RigidBody,
            &UsdPrimPath,
            Option<&LinearVelocity>,
            Option<&AngularVelocity>,
            Option<&GlobalEntityId>,
            Option<&SignalSource>,
            Option<&SolvedBodyAcceleration>,
            Option<&Position>,
            Option<&Rotation>,
            Option<&ComputedMass>,
            Option<&ComputedCenterOfMass>,
            Option<&ComputedAngularInertia>,
            Option<&avian3d::prelude::RigidBodyColliders>,
        ),
        With<RigidBody>,
    >,
    wheels: Query<(
        Entity,
        &UsdPrimPath,
        &WheelRaycast,
        &Suspension,
        &avian3d::prelude::RayHits,
        Option<&GlobalEntityId>,
        Option<&SignalSource>,
    )>,
) {
    queued_signal_sources.clear();
    let state = &mut *state;
    let (Some(settings), Some(limit), Some(signals)) = (settings, limit, signals.as_deref_mut())
    else {
        *state = PhysicsTelemetryState::default();
        return;
    };
    if !settings.enabled || !settings.default_rate_hz.is_finite() || settings.default_rate_hz <= 0.0
    {
        *state = PhysicsTelemetryState::default();
        return;
    }

    // `FixedLast` may run several times in one rendered frame. The
    // Bevy fixed accumulator is a cadence implementation detail, so its
    // elapsed value is not the simulation timestamp. `SimTick` advances once
    // per integrated fixed step and `MissionClock` owns its seconds mapping;
    // together they give every post-step sample the exact mission time of the
    // state that was just integrated.
    let time = mission_clock.sim_secs(tick.0, &timeline);
    if !time.is_finite() {
        return;
    }

    // State is keyed by the source entity, not by a display label. Bevy already
    // records component removals, so use that lifecycle signal instead of
    // rebuilding a live-entity set and retaining every map on every fixed tick.
    for entity in removed_bodies.read() {
        if !bodies.contains(entity) {
            state.retire((entity, SourceKind::Body));
        }
    }
    for entity in removed_wheels.read() {
        if !wheels.contains(entity) {
            state.retire((entity, SourceKind::Wheel));
        }
    }
    state.take_demand(signals);

    let sample_interval = 1.0 / settings.default_rate_hz;
    if state.sample_rate_hz != Some(settings.default_rate_hz) {
        state.sample_rate_hz = Some(settings.default_rate_hz);
        state.next_sample_time = None;
    }
    if state.last_sample_time.is_some_and(|last| time < last) {
        // The clock restarted. The next append of each channel goes through the
        // registry's backward-time rule, which restarts its history.
        state.next_sample_time = None;
        for source in state.sources.values_mut() {
            for channel in source.channels.iter_mut() {
                channel.following = false;
            }
        }
    }
    let due = !state.next_sample_time.is_some_and(|next_sample_time| {
        // The mission clock is derived from integer ticks, so a nominal
        // 0.1 s boundary can land a few ulps below the decimal value.
        // Treat that representation noise as due rather than delaying
        // the batch by another fixed step.
        time + sample_interval * 1.0e-9 < next_sample_time
    });
    if due {
        state.last_sample_time = Some(time);
        state.next_sample_time = Some(time + sample_interval);
    }
    let pass = RecordingPass {
        time,
        rate_hz: settings.default_rate_hz,
        retention: settings.default_retention,
        max_channels: limit.max_channels,
    };

    for (
        entity,
        body,
        prim,
        linear,
        angular,
        global_owner,
        signal_source,
        acceleration,
        position,
        rotation,
        mass,
        center_of_mass,
        inertia,
        colliders,
    ) in &bodies
    {
        if body.is_static() {
            continue;
        }
        let linear_velocity = linear.map(|value| value.0.as_dvec3());
        let angular_velocity = angular.map(|value| value.0.as_dvec3());
        if linear_velocity.is_some_and(|value| !value.is_finite())
            || angular_velocity.is_some_and(|value| !value.is_finite())
        {
            continue;
        }
        // Physics owns the interval, including constraints and contacts.
        // Telemetry retains the completed result at its own configured rate.
        let acceleration = acceleration.filter(|s| s.valid && s.tick == Some(tick.0));
        let position = position
            .map(|value| value.0)
            .filter(|value| value.is_finite());
        let rotation = rotation
            .map(|value| value.0.as_dquat())
            .filter(|value| value.is_finite());
        let mass = mass.filter(|value| value.is_finite());
        let center_of_mass = center_of_mass
            .map(|value| value.0.as_dvec3())
            .filter(|value| value.is_finite());
        let inertia = inertia.map(|value| value.value());
        let contact_graph = contact_graph
            .as_deref()
            .filter(|_| colliders.is_some_and(|colliders| !colliders.is_empty()));

        let facts = SourceFacts {
            key: (entity, SourceKind::Body),
            owner: global_owner.copied(),
            group_path: &prim.path,
            groups: [
                linear_velocity.is_some(),
                angular_velocity.is_some(),
                acceleration.is_some(),
                acceleration.is_some_and(|s| s.specific_force_world.is_some()),
                acceleration.is_some_and(|s| s.specific_force_body.is_some()),
                position.is_some(),
                rotation.is_some(),
                mass.is_some(),
                center_of_mass.is_some(),
                inertia.is_some(),
                contact_graph.is_some(),
            ]
            .into_iter()
            .fold(0, |groups, offered| groups << 1 | u16::from(offered)),
        };
        let work = state.work(&facts, pass.stamp(signals), due);
        if !work.any() {
            continue;
        }

        let samples = &mut *sample_buffer;
        samples.clear();
        if let Some(linear_velocity) = linear_velocity {
            samples.extend(vector_channels(LINEAR_VELOCITY, linear_velocity));
            samples.push(PhysicsSample::new(
                PhysicsChannel::LinearSpeed,
                linear_velocity.length(),
            ));
        }
        if let Some(angular_velocity) = angular_velocity {
            samples.extend(vector_channels(ANGULAR_VELOCITY, angular_velocity));
            samples.push(PhysicsSample::new(
                PhysicsChannel::AngularSpeed,
                angular_velocity.length(),
            ));
        }
        if let Some(acceleration) = acceleration {
            for (channels, magnitude, vector) in [
                (
                    LINEAR_ACCELERATION,
                    PhysicsChannel::LinearAcceleration,
                    acceleration.linear_world,
                ),
                (
                    ANGULAR_ACCELERATION,
                    PhysicsChannel::AngularAcceleration,
                    acceleration.angular_world,
                ),
            ] {
                samples.extend(vector_channels(channels, vector));
                samples.push(PhysicsSample::new(magnitude, vector.length()));
            }
            if let Some(force) = acceleration.specific_force_world {
                samples.extend(vector_channels(SPECIFIC_FORCE, force));
                samples.push(PhysicsSample::new(
                    PhysicsChannel::SpecificForce,
                    force.length(),
                ));
            }
            if let Some(force) = acceleration.specific_force_body {
                samples.extend(vector_channels(SPECIFIC_FORCE_BODY, force));
            }
        }
        if let Some(position) = position {
            samples.extend(vector_channels(POSITION, position));
        }
        if let Some(rotation) = rotation {
            samples.extend([
                PhysicsSample::new(PhysicsChannel::OrientationQuatX, rotation.x),
                PhysicsSample::new(PhysicsChannel::OrientationQuatY, rotation.y),
                PhysicsSample::new(PhysicsChannel::OrientationQuatZ, rotation.z),
                PhysicsSample::new(PhysicsChannel::OrientationQuatW, rotation.w),
            ]);
            let (yaw, pitch, roll) = rotation.to_euler(bevy::math::EulerRot::YXZ);
            samples.extend([
                PhysicsSample::new(PhysicsChannel::Yaw, yaw),
                PhysicsSample::new(PhysicsChannel::Pitch, pitch),
                PhysicsSample::new(PhysicsChannel::Roll, roll),
            ]);
        }
        if let Some(mass) = mass {
            samples.push(PhysicsSample::new(
                PhysicsChannel::Mass,
                f64::from(mass.value()),
            ));
        }
        if let Some(center_of_mass) = center_of_mass {
            samples.extend(vector_channels(CENTER_OF_MASS, center_of_mass));
        }
        if let Some(inertia) = inertia {
            samples.extend([
                PhysicsSample::new(PhysicsChannel::InertiaXx, f64::from(inertia.m00)),
                PhysicsSample::new(PhysicsChannel::InertiaXy, f64::from(inertia.m01)),
                PhysicsSample::new(PhysicsChannel::InertiaXz, f64::from(inertia.m02)),
                PhysicsSample::new(PhysicsChannel::InertiaYy, f64::from(inertia.m11)),
                PhysicsSample::new(PhysicsChannel::InertiaYz, f64::from(inertia.m12)),
                PhysicsSample::new(PhysicsChannel::InertiaZz, f64::from(inertia.m22)),
            ]);
        }
        // The contact walk is the one measurement with a cost of its own.
        if let Some(graph) = contact_graph
            && (work.catalog
                || state.is_demanded(facts.key, PhysicsChannel::Contact)
                || state.is_demanded(facts.key, PhysicsChannel::ContactForce))
        {
            let (contact, contact_force) = lunco_physics::contact_of(
                graph,
                colliders.into_iter().flat_map(|colliders| colliders.iter()),
                timeline.rates().interval_secs_per_tick(tick.0),
            );
            samples.extend([
                PhysicsSample::new(PhysicsChannel::Contact, contact as u8 as f64),
                PhysicsSample::new(PhysicsChannel::ContactForce, contact_force),
            ]);
        }

        if retain_samples(signals, state, &pass, &facts, due, work.catalog, samples)
            && signal_source.is_none()
            && queued_signal_sources.insert(entity)
        {
            commands.entity(entity).try_insert(SignalSource);
        }
    }

    for (entity, prim, wheel, suspension, hits, global_owner, signal_source) in &wheels {
        let facts = SourceFacts {
            key: (entity, SourceKind::Wheel),
            owner: global_owner.copied(),
            group_path: &prim.path,
            groups: 0,
        };
        let work = state.work(&facts, pass.stamp(signals), due);
        if !work.any() {
            continue;
        }
        let contact = hits
            .iter_sorted()
            .find(|hit| hit.normal.is_finite() && hit.normal.length_squared() > 1.0e-12);
        let distance = contact.map_or(suspension.rest_length, |hit| f64::from(hit.distance));
        let samples = [
            PhysicsSample::new(
                PhysicsChannel::SuspensionCompression,
                (suspension.rest_length - distance).max(0.0),
            ),
            PhysicsSample::new(PhysicsChannel::SuspensionGroundDistance, distance),
            PhysicsSample::new(
                PhysicsChannel::SuspensionNormalForce,
                wheel.last_normal_force,
            ),
            PhysicsSample::new(
                PhysicsChannel::SuspensionContact,
                contact.is_some() as u8 as f64,
            ),
            PhysicsSample::new(
                PhysicsChannel::WheelAxleAngularVelocity,
                wheel.axle_angular_velocity(),
            ),
            PhysicsSample::new(PhysicsChannel::WheelSurfaceSpeed, wheel.surface_speed()),
        ];
        if retain_samples(signals, state, &pass, &facts, due, work.catalog, &samples)
            && signal_source.is_none()
            && queued_signal_sources.insert(entity)
        {
            commands.entity(entity).try_insert(SignalSource);
        }
    }
}

/// Authored signal names and presentation are fixed by the physics recorder.
/// Numeric samples carry only a dense channel identity and an f64 value.
macro_rules! physics_channels {
    (vectors { $( $group:ident: [$x:ident, $y:ident, $z:ident] => ($path:literal, $unit:literal, $description:literal) ),* $(,)? }
     scalars { $( $channel:ident => ($name:literal, $scalar_unit:literal, $scalar_description:literal, $presentation:expr) ),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(usize)]
        enum PhysicsChannel { $($x, $y, $z,)* $($channel,)* }
        $(const $group: [PhysicsChannel; 3] = [PhysicsChannel::$x, PhysicsChannel::$y, PhysicsChannel::$z];)*
        impl PhysicsChannel {
            const COUNT: usize = [$(Self::$x, Self::$y, Self::$z,)* $(Self::$channel,)*].len();
            fn descriptor(self) -> PhysicsChannelDescriptor {
                match self {
                    $(Self::$x => PhysicsChannelDescriptor::component(concat!($path, ".x"), $path, "x", $unit, $description),
                      Self::$y => PhysicsChannelDescriptor::component(concat!($path, ".y"), $path, "y", $unit, $description),
                      Self::$z => PhysicsChannelDescriptor::component(concat!($path, ".z"), $path, "z", $unit, $description),)*
                    $(Self::$channel => PhysicsChannelDescriptor { path: $name, unit: $scalar_unit, description: $scalar_description, presentation: $presentation },)*
                }
            }
        }
    };
}

physics_channels! {
    vectors {
        LINEAR_VELOCITY: [LinearVelocityX, LinearVelocityY, LinearVelocityZ] => ("linear_velocity", "m/s", "World-frame linear-velocity component."),
        ANGULAR_VELOCITY: [AngularVelocityX, AngularVelocityY, AngularVelocityZ] => ("angular_velocity", "rad/s", "World-frame angular-rate component."),
        LINEAR_ACCELERATION: [LinearAccelerationX, LinearAccelerationY, LinearAccelerationZ] => ("linear_acceleration", "m/s^2", "Net acceleration of the body's centre of mass in the physics frame."),
        ANGULAR_ACCELERATION: [AngularAccelerationX, AngularAccelerationY, AngularAccelerationZ] => ("angular_acceleration", "rad/s^2", "Net angular acceleration of the body in the physics frame."),
        SPECIFIC_FORCE: [SpecificForceX, SpecificForceY, SpecificForceZ] => ("specific_force", "m/s^2", "Centre-of-mass acceleration minus gravitational acceleration, physics frame."),
        SPECIFIC_FORCE_BODY: [SpecificForceBodyX, SpecificForceBodyY, SpecificForceBodyZ] => ("specific_force_body", "m/s^2", "Centre-of-mass acceleration minus gravity, expressed in the completed body frame."),
        POSITION: [PositionX, PositionY, PositionZ] => ("position", "m", "Physics-frame position component."),
        CENTER_OF_MASS: [CenterOfMassX, CenterOfMassY, CenterOfMassZ] => ("center_of_mass", "m", "Computed body-local center-of-mass component."),
    }
    scalars {
        LinearSpeed => ("linear_speed", "m/s", "Magnitude of world-frame linear velocity.", PhysicsSamplePresentation::Summary { group: "linear_velocity", label: "speed", formula: "magnitude" }),
        AngularSpeed => ("angular_speed", "rad/s", "Magnitude of world-frame angular velocity.", PhysicsSamplePresentation::Summary { group: "angular_velocity", label: "speed", formula: "magnitude" }),
        SpecificForce => ("specific_force", "m/s^2", "Accelerometer magnitude |a - g| at the centre of mass. Zero in ideal free fall; support load while parked.", PhysicsSamplePresentation::Summary { group: "specific_force", label: "magnitude", formula: "magnitude" }),
        OrientationQuatX => ("orientation.quat.x", "1", "Physics-body orientation quaternion x component.", PhysicsSamplePresentation::Component { group: "orientation", component: "quaternion x" }),
        OrientationQuatY => ("orientation.quat.y", "1", "Physics-body orientation quaternion y component.", PhysicsSamplePresentation::Component { group: "orientation", component: "quaternion y" }),
        OrientationQuatZ => ("orientation.quat.z", "1", "Physics-body orientation quaternion z component.", PhysicsSamplePresentation::Component { group: "orientation", component: "quaternion z" }),
        OrientationQuatW => ("orientation.quat.w", "1", "Physics-body orientation quaternion w component.", PhysicsSamplePresentation::Component { group: "orientation", component: "quaternion w" }),
        Yaw => ("yaw", "rad", "Physics-body yaw about the world-up axis.", PhysicsSamplePresentation::Component { group: "orientation", component: "yaw" }),
        Pitch => ("pitch", "rad", "Physics-body pitch in the YXZ attitude convention.", PhysicsSamplePresentation::Component { group: "orientation", component: "pitch" }),
        Roll => ("roll", "rad", "Physics-body roll in the YXZ attitude convention.", PhysicsSamplePresentation::Component { group: "orientation", component: "roll" }),
        Mass => ("mass", "kg", "Computed rigid-body mass including admitted colliders.", PhysicsSamplePresentation::Scalar),
        InertiaXx => ("inertia.xx", "kg.m^2", "Computed body-local angular-inertia tensor diagonal.", PhysicsSamplePresentation::Component { group: "inertia", component: "xx" }),
        InertiaXy => ("inertia.xy", "kg.m^2", "Computed body-local angular-inertia tensor component.", PhysicsSamplePresentation::Component { group: "inertia", component: "xy" }),
        InertiaXz => ("inertia.xz", "kg.m^2", "Computed body-local angular-inertia tensor component.", PhysicsSamplePresentation::Component { group: "inertia", component: "xz" }),
        InertiaYy => ("inertia.yy", "kg.m^2", "Computed body-local angular-inertia tensor diagonal.", PhysicsSamplePresentation::Component { group: "inertia", component: "yy" }),
        InertiaYz => ("inertia.yz", "kg.m^2", "Computed body-local angular-inertia tensor component.", PhysicsSamplePresentation::Component { group: "inertia", component: "yz" }),
        InertiaZz => ("inertia.zz", "kg.m^2", "Computed body-local angular-inertia tensor diagonal.", PhysicsSamplePresentation::Component { group: "inertia", component: "zz" }),
        Contact => ("contact", "1", "Whether this collider is touching a physical contact pair.", PhysicsSamplePresentation::Scalar),
        ContactForce => ("contact_force", "N", "Normal contact force derived from the live Avian contact impulse.", PhysicsSamplePresentation::Scalar),
        SuspensionCompression => ("suspension.compression", "m", "Raycast suspension compression from the live support hit.", PhysicsSamplePresentation::Scalar),
        SuspensionGroundDistance => ("suspension.ground_distance", "m", "Distance from the authored suspension ray origin to the live support hit.", PhysicsSamplePresentation::Scalar),
        SuspensionNormalForce => ("suspension.normal_force", "N", "Suspension normal force applied during the last physics tick.", PhysicsSamplePresentation::Scalar),
        SuspensionContact => ("suspension.contact", "1", "Whether the suspension ray has a valid non-degenerate support hit.", PhysicsSamplePresentation::Scalar),
        WheelAxleAngularVelocity => ("wheel.axle_angular_velocity", "rad/s", "Signed wheel axle angular velocity from the mobility model.", PhysicsSamplePresentation::Scalar),
        WheelSurfaceSpeed => ("wheel.surface_speed", "m/s", "Wheel contact-patch speed implied by axle angular velocity.", PhysicsSamplePresentation::Scalar),
        LinearAcceleration => ("linear_acceleration", "m/s^2", "Net acceleration of the body's centre of mass in the physics frame.", PhysicsSamplePresentation::Summary { group: "linear_acceleration", label: "magnitude", formula: "magnitude" }),
        AngularAcceleration => ("angular_acceleration", "rad/s^2", "Net angular acceleration of the body in the physics frame.", PhysicsSamplePresentation::Summary { group: "angular_acceleration", label: "magnitude", formula: "magnitude" }),
    }
}

#[derive(Clone, Copy)]
struct PhysicsChannelDescriptor {
    path: &'static str,
    unit: &'static str,
    description: &'static str,
    presentation: PhysicsSamplePresentation,
}

impl PhysicsChannelDescriptor {
    fn component(
        path: &'static str,
        group: &'static str,
        component: &'static str,
        unit: &'static str,
        description: &'static str,
    ) -> Self {
        Self {
            path,
            unit,
            description,
            presentation: PhysicsSamplePresentation::Component { group, component },
        }
    }
}

fn vector_channels(channels: [PhysicsChannel; 3], value: DVec3) -> [PhysicsSample; 3] {
    [
        PhysicsSample::new(channels[0], value.x),
        PhysicsSample::new(channels[1], value.y),
        PhysicsSample::new(channels[2], value.z),
    ]
}

#[derive(Clone, Copy)]
struct PhysicsSample {
    channel: PhysicsChannel,
    value: f64,
}

impl PhysicsSample {
    fn new(channel: PhysicsChannel, value: f64) -> Self {
        Self { channel, value }
    }
}

#[derive(Default)]
struct ChannelRecorder {
    binding: Option<ScalarRecordingBinding>,
    published_group: Option<u64>,
    global_owner: Option<GlobalEntityId>,
    /// Somebody read the history, so its samples are recorded.
    demanded: bool,
    /// The newest sample was taken on the owner's cadence, which alone admits
    /// the next one.
    following: bool,
}

/// The registry membership and channel limit a source was cataloged under.
type RecordingStamp = (u64, usize);

struct SourceRecorders {
    group_path: String,
    group_revision: u64,
    global_owner: Option<GlobalEntityId>,
    /// Channel groups the source has offered.
    groups: u16,
    stamp: Option<RecordingStamp>,
    /// Whether any channel is demanded.
    demanded: bool,
    /// Whether a channel was demanded since the last recorded pass.
    starting: bool,
    channels: Box<[ChannelRecorder; PhysicsChannel::COUNT]>,
}

impl SourceRecorders {
    fn new(group_path: &str) -> Self {
        Self {
            group_path: group_path.to_owned(),
            group_revision: 0,
            global_owner: None,
            groups: 0,
            stamp: None,
            demanded: false,
            starting: false,
            channels: Box::new(std::array::from_fn(|_| ChannelRecorder::default())),
        }
    }

    /// Whether the listed channels may differ from what the source offers: it
    /// has another path or identity, a value it did not have, or the registry
    /// admitted or dropped recorders.
    fn catalog_is_stale(&self, facts: &SourceFacts, stamp: RecordingStamp) -> bool {
        self.stamp != Some(stamp)
            || self.group_path != facts.group_path
            || facts.groups & !self.groups != 0
            || (facts.owner.is_some() && facts.owner != self.global_owner)
    }

    fn observe(&mut self, facts: &SourceFacts) {
        if self.group_path != facts.group_path {
            self.group_path = facts.group_path.to_owned();
            self.group_revision = self.group_revision.wrapping_add(1);
        }
        self.groups |= facts.groups;
        self.global_owner = facts.owner.or(self.global_owner);
    }
}

/// What one source offers in this pass.
struct SourceFacts<'a> {
    key: SourceKey,
    owner: Option<GlobalEntityId>,
    group_path: &'a str,
    /// One bit for each group of channels the source has a value for.
    groups: u16,
}

#[derive(Clone, Copy)]
struct SourceWork {
    /// Admit the source's channels and publish their metadata.
    catalog: bool,
    /// Append samples to the demanded channels.
    record: bool,
}

impl SourceWork {
    fn any(self) -> bool {
        self.catalog || self.record
    }
}

/// Static presentation metadata; owned labels are built only when the shared
/// signal catalog needs them.
#[derive(Clone, Copy)]
enum PhysicsSamplePresentation {
    Scalar,
    Component {
        group: &'static str,
        component: &'static str,
    },
    Summary {
        group: &'static str,
        label: &'static str,
        formula: &'static str,
    },
}

impl PhysicsSamplePresentation {
    fn to_signal_presentation(self) -> SignalPresentation {
        match self {
            Self::Scalar => SignalPresentation::Scalar,
            Self::Component { group, component } => SignalPresentation::Component {
                group: group.to_string(),
                component: component.to_string(),
            },
            Self::Summary {
                group,
                label,
                formula,
            } => SignalPresentation::Summary {
                group: group.to_string(),
                label: label.to_string(),
                formula: formula.to_string(),
            },
        }
    }
}

/// The time and shared recording policy of one pass, the same for every source.
struct RecordingPass {
    time: f64,
    rate_hz: f64,
    retention: usize,
    max_channels: usize,
}

impl RecordingPass {
    fn stamp(&self, signals: &SignalRegistry) -> RecordingStamp {
        (signals.recording_revision(), self.max_channels)
    }
}

/// List the source's channels when `catalog` is set, and append the samples of
/// its demanded ones when the pass is `due`. A channel that is not on the
/// cadence yet takes its first sample at once; the registry's rate rule spaces
/// it from the next batch. Returns whether the source has a listed channel.
fn retain_samples(
    signals: &mut SignalRegistry,
    state: &mut PhysicsTelemetryState,
    pass: &RecordingPass,
    facts: &SourceFacts,
    due: bool,
    catalog: bool,
    samples: &[PhysicsSample],
) -> bool {
    let _span = bevy::log::debug_span!("physics_telemetry_source_retention").entered();
    let source = state
        .sources
        .entry(facts.key)
        .or_insert_with(|| SourceRecorders::new(facts.group_path));
    source.observe(facts);
    let mut listed = false;
    for sample in samples {
        let slot = &mut source.channels[sample.channel as usize];
        if catalog {
            let slots = &mut state.slots;
            if !admit_channel(
                signals,
                slot,
                pass,
                facts,
                sample.channel,
                source.group_revision,
                slots,
            ) {
                continue;
            }
        }
        let Some(binding) = slot.binding.as_ref() else {
            continue;
        };
        listed = true;
        if !slot.demanded || slot.following && !due {
            continue;
        }
        let written = if slot.following {
            signals.append_bound_scalar(binding, pass.time, sample.value, pass.retention)
        } else {
            signals.record_bound_scalar(
                binding,
                pass.time,
                sample.value,
                pass.rate_hz,
                pass.retention,
            )
        };
        match written {
            Ok(written) => slot.following |= written && due,
            Err(error) => error!("physics telemetry: {error}"),
        }
    }
    source.starting = false;
    if catalog {
        source.stamp = Some(pass.stamp(signals));
    }
    listed
}

/// Hold a live recorder for one channel and publish its metadata and owner.
/// Returns whether the channel is listed; a full catalog refuses it until the
/// recorder membership or the limit changes.
fn admit_channel(
    signals: &mut SignalRegistry,
    slot: &mut ChannelRecorder,
    pass: &RecordingPass,
    facts: &SourceFacts,
    channel: PhysicsChannel,
    group_revision: u64,
    slots: &mut HashMap<usize, (SourceKey, PhysicsChannel)>,
) -> bool {
    if slot
        .binding
        .as_ref()
        .is_some_and(|binding| !signals.recording_is_current(binding))
    {
        *slot = ChannelRecorder {
            demanded: slot.demanded,
            ..Default::default()
        };
    }
    if slot.binding.is_some()
        && slot.published_group == Some(group_revision)
        && facts
            .owner
            .is_none_or(|owner| slot.global_owner == Some(owner))
    {
        return true;
    }
    let descriptor = channel.descriptor();
    let signal = SignalRef::new(facts.key.0, descriptor.path);
    if slot.binding.is_none() {
        if !physics_channel_allowed(signals, &signal, signals.scalar_count(), pass.max_channels) {
            return false;
        }
        let Some(binding) = signals.admit_scalar(&signal, pass.retention, pass.max_channels) else {
            return false;
        };
        slots.insert(binding.slot(), (facts.key, channel));
        slot.binding = Some(binding);
    }
    if let Some(owner) = facts.owner
        && slot.global_owner != Some(owner)
    {
        signals.associate_global_owner(&signal, owner);
        slot.global_owner = Some(owner);
    }
    if slot.published_group != Some(group_revision) {
        let _span = bevy::log::debug_span!("physics_telemetry_channel_metadata").entered();
        signals.update_meta(
            signal,
            SignalMeta {
                description: Some(descriptor.description.to_owned()),
                unit: Some(descriptor.unit.to_owned()),
                provenance: Some("avian".to_owned()),
                group_path: Some(facts.group_path.to_owned()),
                presentation: descriptor.presentation.to_signal_presentation(),
                exposure: Default::default(),
                ..Default::default()
            },
        );
        slot.published_group = Some(group_revision);
    }
    true
}

#[inline]
fn physics_channel_allowed(
    signals: &SignalRegistry,
    signal: &SignalRef,
    channel_count: usize,
    max_channels: usize,
) -> bool {
    // Below the limit append can admit any history; only a full catalog needs
    // the extra lookup. Cached producer identity does not prove live history.
    if channel_count >= max_channels && !signals.has_scalar_history(signal) {
        warn_once!(
            "physics telemetry: max_channels ({max_channels}) reached; additional state is not retained"
        );
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass_at(time: f64, max_channels: usize) -> RecordingPass {
        RecordingPass {
            time,
            rate_hz: 1.0,
            retention: 16,
            max_channels,
        }
    }

    fn body_facts(entity: Entity) -> SourceFacts<'static> {
        SourceFacts {
            key: (entity, SourceKind::Body),
            owner: None,
            group_path: "/Body",
            groups: 1,
        }
    }

    /// Isolates the producer/registry seam with settled metadata and bounded histories.
    #[test]
    #[ignore = "manual retention performance measurement"]
    fn settled_retention_benchmark() {
        let mut world = World::new();
        let entities: Vec<_> = (0..128).map(|_| world.spawn_empty().id()).collect();
        let mut signals = SignalRegistry::default();
        let mut state = PhysicsTelemetryState::default();
        let samples = vector_channels(LINEAR_VELOCITY, DVec3::new(1.0, 2.0, 3.0));
        signals.track_history_reads();
        for &entity in &entities {
            retain_samples(
                &mut signals,
                &mut state,
                &pass_at(0.0, 1024),
                &body_facts(entity),
                true,
                true,
                &samples,
            );
            for sample in &samples {
                let signal = SignalRef::new(entity, sample.channel.descriptor().path);
                assert!(signals.scalar_history(&signal).is_some());
            }
        }
        state.take_demand(&mut signals);
        let began = std::time::Instant::now();
        for time in 1..=6000 {
            let pass = pass_at(f64::from(time), 1024);
            for &entity in &entities {
                assert!(retain_samples(
                    &mut signals,
                    &mut state,
                    &pass,
                    &body_facts(entity),
                    true,
                    false,
                    &samples,
                ));
            }
        }
        let elapsed = began.elapsed();
        assert_eq!(signals.scalar_count(), 384);
        for entity in entities {
            for sample in &samples {
                let signal = SignalRef::new(entity, sample.channel.descriptor().path);
                assert_eq!(signals.scalar_history(&signal).unwrap().len(), 16);
            }
        }
        println!(
            "RETENTION_BENCH elapsed_ns={} samples=2304000 channels={}",
            elapsed.as_nanos(),
            signals.scalar_count()
        );
    }

    #[test]
    fn channel_admission_follows_live_registry_after_limit_and_removal() {
        let mut world = World::new();
        let entity = world.spawn_empty().id();
        let mut signals = SignalRegistry::default();
        let mut state = PhysicsTelemetryState::default();
        let mut record = |signals: &mut SignalRegistry, time, max_channels| {
            let pass = pass_at(time, max_channels);
            let facts = body_facts(entity);
            state.take_demand(signals);
            let work = state.work(&facts, pass.stamp(signals), true);
            work.any()
                && retain_samples(
                    signals,
                    &mut state,
                    &pass,
                    &facts,
                    true,
                    work.catalog,
                    &vector_channels(LINEAR_VELOCITY, DVec3::X),
                )
        };
        assert!(record(&mut signals, 0.0, 1));
        let signal = SignalRef::new(entity, "linear_velocity.x");
        assert_eq!(signals.scalar_count(), 1);
        assert!(!signals.has_scalar_history(&SignalRef::new(entity, "linear_velocity.y")));
        assert!(signals.scalar_history(&signal).unwrap().is_empty());
        assert!(
            record(&mut signals, 1.0, 0),
            "a lowered limit keeps the recorder"
        );
        assert_eq!(signals.scalar_history(&signal).unwrap().len(), 1);
        signals.remove_signal(&signal);
        assert!(!record(&mut signals, 2.0, 0));
        assert_eq!(signals.scalar_count(), 0);
        assert!(record(&mut signals, 3.0, 1));
        assert_eq!(signals.scalar_count(), 1);
        assert_eq!(
            signals.meta(&signal).unwrap().group_path.as_deref(),
            Some("/Body")
        );
        let point = signals.scalar_history(&signal).unwrap().back().unwrap();
        assert_eq!(point.time.to_bits(), 3.0f64.to_bits());
        assert_eq!(point.value.to_bits(), 1.0f64.to_bits());
    }

    #[test]
    fn acceleration_channels_report_acceleration_units() {
        let linear = vector_channels(LINEAR_ACCELERATION, DVec3::X);
        let angular = vector_channels(ANGULAR_ACCELERATION, DVec3::X);
        assert!(
            linear
                .iter()
                .all(|sample| sample.channel.descriptor().unit == "m/s^2")
        );
        assert!(
            angular
                .iter()
                .all(|sample| sample.channel.descriptor().unit == "rad/s^2")
        );
    }

    #[test]
    fn vector_channels_publish_typed_component_presentation() {
        let samples = vector_channels(LINEAR_VELOCITY, DVec3::new(1.0, 2.0, 3.0));

        assert_eq!(samples[0].channel.descriptor().path, "linear_velocity.x");
        assert_eq!(
            samples[0]
                .channel
                .descriptor()
                .presentation
                .to_signal_presentation(),
            SignalPresentation::Component {
                group: "linear_velocity".into(),
                component: "x".into(),
            }
        );
        assert_eq!(samples[2].channel.descriptor().path, "linear_velocity.z");
    }

    /// An app whose telemetry rate is 10 Hz over 60 Hz steps: a batch is due on
    /// ticks 0, 6, 12 and so on.
    fn recorder_app() -> App {
        let mut app = App::new();
        app.insert_resource(TelemetrySettings {
            default_rate_hz: 10.0,
            ..Default::default()
        })
        .insert_resource(TelemetryChannelLimit::default())
        .insert_resource(SignalRegistry::default())
        .insert_resource(SimTick(0))
        .insert_resource(MissionClock::default())
        .init_resource::<lunco_core_runtime::SimulationTimeline>()
        .init_resource::<PhysicsTelemetryState>()
        .add_systems(Update, retain_physics_telemetry);
        app
    }

    fn run_tick(app: &mut App, tick: u64) {
        app.world_mut().resource_mut::<SimTick>().0 = tick;
        app.update();
    }

    /// Read a history, which demands it from the next pass on.
    fn times(app: &App, signal: &SignalRef) -> Option<Vec<f64>> {
        let history = app
            .world()
            .resource::<SignalRegistry>()
            .scalar_history(signal)?;
        Some(history.iter().map(|sample| sample.time).collect())
    }

    fn body_path() -> UsdPrimPath {
        UsdPrimPath {
            stage_handle: default(),
            path: "/Rover".to_string(),
        }
    }

    #[test]
    fn a_body_lists_its_channels_and_records_the_ones_read() {
        let mut app = recorder_app();
        let body = app
            .world_mut()
            .spawn((
                body_path(),
                RigidBody::Dynamic,
                LinearVelocity(Vec3::ZERO),
                AngularVelocity(Vec3::ZERO),
                SolvedBodyAcceleration::default(),
                Position::from_xyz(2.0, 3.0, 4.0),
                Rotation(Quat::from_rotation_y(0.25)),
                ComputedMass::new(2.0),
                ComputedCenterOfMass::new(0.1, 0.2, 0.3),
                ComputedAngularInertia::new(Vec3::splat(3.0)),
            ))
            .id();

        run_tick(&mut app, 0);
        let registry = app.world().resource::<SignalRegistry>();
        for channel in [
            "position.x",
            "orientation.quat.w",
            "yaw",
            "pitch",
            "roll",
            "mass",
            "center_of_mass.x",
            "inertia.xx",
        ] {
            assert!(
                registry.has_scalar_history(&SignalRef::new(body, channel)),
                "missing generic rigid-body telemetry channel {channel}"
            );
        }
        assert!(app.world().get::<SignalSource>(body).is_some());

        let speed = SignalRef::new(body, "linear_velocity.x");
        let unread = SignalRef::new(body, "linear_velocity.y");
        assert_eq!(times(&app, &speed), Some(vec![]), "listed, not recorded");

        run_tick(&mut app, 1);
        assert_eq!(times(&app, &speed).unwrap().len(), 1, "recorded at once");
        run_tick(&mut app, 2);
        assert_eq!(times(&app, &speed).unwrap().len(), 1, "then at its rate");
        let set_acceleration = |app: &mut App, tick: u64| {
            let mut sample = app
                .world_mut()
                .get_mut::<SolvedBodyAcceleration>(body)
                .unwrap();
            sample.linear_world = DVec3::X * 12.0;
            sample.tick = Some(tick);
            sample.valid = true;
        };
        set_acceleration(&mut app, 6);
        run_tick(&mut app, 6);
        assert_eq!(
            times(&app, &speed).unwrap().len(),
            1,
            "the batch is closer to the first sample than the rate allows"
        );

        // The acceleration has its first valid value at this tick.
        let acceleration = SignalRef::new(body, "linear_acceleration.x");
        assert_eq!(times(&app, &acceleration), Some(vec![]));
        set_acceleration(&mut app, 12);
        run_tick(&mut app, 12);
        let registry = app.world().resource::<SignalRegistry>();
        let sample = registry
            .scalar_history(&acceleration)
            .and_then(lunco_signal::ScalarHistory::back)
            .expect("a read acceleration is recorded");
        assert!((sample.value - 12.0).abs() < 1.0e-12);
        assert!((sample.time - 0.2).abs() < 1.0e-12);
        assert_eq!(
            registry.meta(&acceleration).unwrap().group_path.as_deref(),
            Some("/Rover")
        );

        // A demanded channel stays recorded without another read, and an
        // unread one stays empty.
        run_tick(&mut app, 18);
        run_tick(&mut app, 24);
        assert_eq!(times(&app, &speed).unwrap().len(), 4);
        assert_eq!(times(&app, &unread), Some(vec![]));

        // A clock that restarts restarts the history.
        run_tick(&mut app, 0);
        assert_eq!(times(&app, &speed), Some(vec![0.0]));
    }

    #[test]
    fn removed_body_retires_transient_state_but_preserves_history() {
        let mut app = recorder_app();
        let body = app
            .world_mut()
            .spawn((
                body_path(),
                RigidBody::Dynamic,
                LinearVelocity(Vec3::X),
                AngularVelocity(Vec3::ZERO),
            ))
            .id();

        run_tick(&mut app, 0);
        let signal = SignalRef::new(body, "linear_velocity.x");
        assert_eq!(times(&app, &signal), Some(vec![]));
        run_tick(&mut app, 6);
        assert_eq!(times(&app, &signal).unwrap().len(), 1);

        app.world_mut().entity_mut(body).remove::<RigidBody>();
        run_tick(&mut app, 12);

        let state = app.world().resource::<PhysicsTelemetryState>();
        assert!(!state.sources.contains_key(&(body, SourceKind::Body)));
        assert!(state.slots.is_empty());
        assert_eq!(times(&app, &signal).unwrap().len(), 1);
    }
}
