//! Shared authored connector names used by environmental and celestial bridges.
//!
//! These are data-contract names only. Runtime behavior belongs to the owning
//! environment or celestial domain, while connections remain generic.

/// Stable engine identity of an internal direction source, such as the
/// celestial `sun` and `earth` the lighting systems resolve. Authored scenes
/// do not name sources by string: a probe publishes the scene Sun through its
/// fixed outputs, and a `LunCoSightLine` targets any other prim by
/// relationship and publishes the fixed [`SIGHT_LINE_OUTPUTS`].
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DirectionSourceId(String);

impl std::borrow::Borrow<str> for DirectionSourceId {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl DirectionSourceId {
    /// Parse lower-case ASCII ids beginning with a letter and containing only
    /// letters, digits, and underscores. A trailing underscore is forbidden.
    pub fn parse(value: &str) -> Option<Self> {
        let mut chars = value.chars();
        let first = chars.next()?;
        (first.is_ascii_lowercase()
            && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
            && !value.ends_with('_'))
        .then(|| Self(value.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod direction_source_tests {
    use super::DirectionSourceId;

    #[test]
    fn direction_source_ids_follow_the_identifier_grammar() {
        assert!(DirectionSourceId::parse("spacecraft_7").is_some());
        assert!(DirectionSourceId::parse("7_spacecraft").is_none());
        assert!(DirectionSourceId::parse("spacecraft_").is_none());
        assert!(DirectionSourceId::parse("Sun").is_none());
    }
}

/// SimComponent **output** connector carrying the magnitude of local
/// gravitational acceleration (m/s²).
///
/// Cosim itself never produces this value — it would have to hardcode a
/// constant, and the master algorithm stays domain-agnostic. Instead a domain
/// system (lunco-environment's gravity bridge) writes the entity's real
/// [`LocalGravity`](https://docs.rs) magnitude into this output each tick, so
/// gravity flows through an ordinary output→input [`crate::SimConnection`] like
/// any other signal — correct on the Moon, Earth, or any body.
pub const GRAVITY_SOURCE_CONNECTOR: &str = "gravity_accel";
/// Local gravity vector components expressed in the probe frame (m/s²).
pub const GRAVITY_X_SOURCE_CONNECTOR: &str = "gravity_x";
pub const GRAVITY_Y_SOURCE_CONNECTOR: &str = "gravity_y";
pub const GRAVITY_Z_SOURCE_CONNECTOR: &str = "gravity_z";

/// The scene Sun is an environment fact of every probe, like gravity: unit
/// direction in the probe mount frame, apparent angular radius (rad), and the
/// visible fraction of its disc through terrain and the probe's optical proxies.
pub const SUN_DIRECTION_X_OUTPUT: &str = "sun_direction_x";
pub const SUN_DIRECTION_Y_OUTPUT: &str = "sun_direction_y";
pub const SUN_DIRECTION_Z_OUTPUT: &str = "sun_direction_z";
pub const SUN_ANGULAR_RADIUS_OUTPUT: &str = "sun_angular_radius";
pub const SUN_VISIBILITY_OUTPUT: &str = "sun_visibility";
/// Physical direct-normal solar irradiance at an environment probe, W/m².
pub const SUN_IRRADIANCE_SOURCE_CONNECTOR: &str = "sun_irradiance_w_m2";

/// Static output contract of a `LunCoEnvironmentProbeAPI` source prim.
///
/// These are schema-declared properties, so they are not necessarily present in
/// a live prim's authored `property_names()` list. The USD runtime projection
/// uses this contract to materialize fixed environmental scalars: gravity and
/// the scene Sun. Geometry and visibility of any other target belong to
/// `LunCoSightLine` children.
pub const ENVIRONMENT_PROBE_BASE_OUTPUTS: &[&str] = &[
    GRAVITY_SOURCE_CONNECTOR,
    GRAVITY_X_SOURCE_CONNECTOR,
    GRAVITY_Y_SOURCE_CONNECTOR,
    GRAVITY_Z_SOURCE_CONNECTOR,
    SUN_DIRECTION_X_OUTPUT,
    SUN_DIRECTION_Y_OUTPUT,
    SUN_DIRECTION_Z_OUTPUT,
    SUN_ANGULAR_RADIUS_OUTPUT,
    SUN_VISIBILITY_OUTPUT,
    SUN_IRRADIANCE_SOURCE_CONNECTOR,
];

/// Probe outputs describing the scene Sun's geometry, resolved by the
/// environment owner when wired.
pub const SUN_GEOMETRY_OUTPUTS: &[&str] = &[
    SUN_DIRECTION_X_OUTPUT,
    SUN_DIRECTION_Y_OUTPUT,
    SUN_DIRECTION_Z_OUTPUT,
    SUN_ANGULAR_RADIUS_OUTPUT,
];

/// `LunCoSightLine` outputs: unit direction to the target in the parent probe's
/// mount frame.
pub const SIGHT_DIRECTION_X_OUTPUT: &str = "direction_x";
pub const SIGHT_DIRECTION_Y_OUTPUT: &str = "direction_y";
pub const SIGHT_DIRECTION_Z_OUTPUT: &str = "direction_z";
/// Probe-origin to target-origin distance, m; absent for a directional light.
pub const SIGHT_RANGE_OUTPUT: &str = "range_m";
/// Apparent angular radius of the target disc, rad.
pub const SIGHT_ANGULAR_RADIUS_OUTPUT: &str = "angular_radius";
/// Visible fraction of the target disc through terrain and optical proxies.
pub const SIGHT_VISIBILITY_OUTPUT: &str = "visibility";

/// Static output contract of a `LunCoSightLine` prim, mirroring its schema.
pub const SIGHT_LINE_OUTPUTS: &[&str] = &[
    SIGHT_DIRECTION_X_OUTPUT,
    SIGHT_DIRECTION_Y_OUTPUT,
    SIGHT_DIRECTION_Z_OUTPUT,
    SIGHT_RANGE_OUTPUT,
    SIGHT_ANGULAR_RADIUS_OUTPUT,
    SIGHT_VISIBILITY_OUTPUT,
];

/// Outputs of a `LunCoOrbitStateAPI` prim: the celestial time, in seconds since
/// J2000 (TDB), at the end of the interval a model is stepped over, and the
/// celestial seconds that pass per simulation second.
pub const ORBIT_CELESTIAL_TIME_OUTPUT: &str = "celestial_time_s";
pub const ORBIT_CELESTIAL_RATE_OUTPUT: &str = "celestial_rate";
pub const ORBIT_STATE_OUTPUTS: &[&str] =
    &[ORBIT_CELESTIAL_TIME_OUTPUT, ORBIT_CELESTIAL_RATE_OUTPUT];
/// Inputs of a `LunCoOrbitStateAPI` prim: the celestial time a state belongs to,
/// and its position and velocity in the central body's inertial equatorial frame.
pub const ORBIT_STATE_TIME_INPUT: &str = "orbit_time_s";
pub const ORBIT_POSITION_INPUTS: [&str; 3] =
    ["orbit_position_x", "orbit_position_y", "orbit_position_z"];
pub const ORBIT_VELOCITY_INPUTS: [&str; 3] =
    ["orbit_velocity_x", "orbit_velocity_y", "orbit_velocity_z"];
pub const ORBIT_STATE_INPUTS: &[&str] = &[
    ORBIT_STATE_TIME_INPUT,
    ORBIT_POSITION_INPUTS[0],
    ORBIT_POSITION_INPUTS[1],
    ORBIT_POSITION_INPUTS[2],
    ORBIT_VELOCITY_INPUTS[0],
    ORBIT_VELOCITY_INPUTS[1],
    ORBIT_VELOCITY_INPUTS[2],
];

/// Outputs every `LunCoDatasetAPI` prim adds to the ones it declares: 1 while
/// all its values are measured or stated for the current instant and 0
/// otherwise, the age of the oldest sample, and that sample's UTC POSIX time.
pub const DATASET_VALID_OUTPUT: &str = "valid";
pub const DATASET_AGE_OUTPUT: &str = "age_s";
/// Also the input a live `LunCoDatasetAPI` prim takes its samples' time from.
pub const DATASET_SAMPLE_TIME: &str = "sample_time";
pub const DATASET_OUTPUTS: &[&str] = &[
    DATASET_VALID_OUTPUT,
    DATASET_AGE_OUTPUT,
    DATASET_SAMPLE_TIME,
];

/// Prefix of the SimComponent **output** connectors `lunco-celestial`'s link bridge
/// writes on every link node, one set per authored peer `class`:
///
/// ```text
/// link_<class-segment>_range_m        metres to the best peer of that class
/// link_<class-segment>_connected      1.0 = geometry closes, 0.0 = severed
/// link_<class-segment>_elevation_deg  that peer's elevation above the local horizon
/// ```
///
/// Cosim stays domain-agnostic and a domain system writes the real value each
/// solve, so an RF model (`CommsLink.mo`) receives it through an ordinary
/// output→input [`crate::SimConnection`].
///
/// WHY PER CLASS: `LinkState` already hands every peer to anything that can hold a list
/// (rhai, the API, the UI). Cosim is the one consumer that cannot — a Modelica port is a
/// fixed scalar — so N peers must reduce. `class` is the authored routing group that
/// exists for exactly this (three DSN complexes all author `class = "earth"`), which
/// keeps the choice of link with the AUTHOR:
///
/// The Celestial USD/Modelica adapter performs the exact, injective class-to-port
/// conversion defined by `LunCoLinkAPI`; it does not compare case-folded labels.
///
/// ```usda
/// float inputs:link_range_m.connect = </…/Comms.outputs:link_relay_range_m>
/// ```
///
/// The model keeps generic inputs; the connection picks the link. Same `CommsLink.mo`
/// serves a relay uplink here and direct-to-Earth there, and a two-radio vehicle
/// instantiates it twice — no policy in the kernel, none in the model.
///
/// The kernel publishes GEOMETRY and only geometry: metres and a verdict, never a data
/// rate. Turning metres into bits/s is the authored channel model's job. And `connected`
/// is the geometry verdict ALONE — a peer can be in plain sight and still too far to
/// close the link budget; that verdict belongs to the model.
pub const LINK_CONNECTOR_PREFIX: &str = "link_";

/// Outputs whose absent sample must stop a causal exchange rather than
/// contribute a fabricated zero. The producer owns readiness and diagnostics.
#[derive(bevy::prelude::Component, Clone, Debug)]
pub struct RequiredOutputSamples(pub Vec<String>);
