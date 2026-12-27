//! Simulation connections and ports.
//!
//! Follows the FMI/SSP ontology: [`crate::SimConnection`] is a link between two
//! ports (SSP: Connection). The PORTS themselves are not declared by a component
//! here — every participant's port surface is answered by
//! [`lunco_port_core::ports::PortRegistry`], live, from whatever backend owns the
//! value.
//!
//! `startElement.startConnector → endElement.endConnector`

use bevy::prelude::*;

/// A connection between two simulation ports.
///
/// Copies the output value of `start_element.start_connector` to
/// the input of `end_element.end_connector` every simulation step.
///
/// ## Port Resolution
///
/// Connector names are resolved by the backend-specific propagation system:
///
/// - `"netForce"`, `"volume"`, etc. → [`crate::SimComponent`](crate::SimComponent) outputs
/// - `"position_y"`, `"force_y"`, etc. → Avian rigid-body outputs/inputs
///
/// ## Example
///
/// ```rust,ignore
/// commands.spawn(SimConnection {
///     start_element: balloon_entity,
///     start_connector: "netForce".into(),
///     end_element: balloon_entity,
///     end_connector: "force_y".into(),
///     scale: 1.0,
///     offset: 0.0,
/// });
/// ```
///
/// ## Affine transform (SSP `LinearTransformation`)
///
/// Source values convert to the target's declared unit before applying
/// `source_in_target_units * scale + offset`, following SSP. The authored gain
/// and offset therefore use target units. Both resolved unit definitions must
/// be compatible; when either side omits a base-unit definition, FMI specifies
/// copying the raw value before applying the authored transform.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component)]
pub struct SimConnection {
    /// Entity owning the source port.
    pub start_element: Entity,
    /// Name of the source port.
    pub start_connector: String,
    /// The source is the endpoint's **input** (commanded) side, not its output.
    ///
    /// USD says which by namespace: `</Rover.outputs:speed>` reads what the vessel
    /// PRODUCES, `</Rover.inputs:throttle>` reads what it was COMMANDED. Both are
    /// legitimate sources — a drive law consumes the vessel's throttle command —
    /// and the two can share a name on one entity (a joint's commanded setpoint and
    /// its measured angle are both `angle`), which is exactly why
    /// `PortRegistry::read_input_port` exists alongside `read_output_port`.
    ///
    /// `false` selects the output side; `true` selects the readable input side.
    pub start_is_input: bool,
    /// Entity owning the target port.
    pub end_element: Entity,
    /// Name of the target port (must be an input).
    pub end_connector: String,
    /// Multiplicative factor applied during propagation (SSP factor).
    pub scale: f64,
    /// Additive offset in target units, applied after conversion and scaling.
    pub offset: f64,
}

impl SimConnection {
    /// Total data-plane order, shared by initial admission and steady exchange.
    /// Distinct transforms of one source are distinct contributions; their
    /// coefficients must also break ties because f64 addition is not associative.
    pub fn compare_authoritative(&self, other: &Self, world: &World) -> std::cmp::Ordering {
        let gid = |entity| {
            world
                .get::<lunco_core::GlobalEntityId>(entity)
                .map(|id| id.get())
        };
        gid(self.end_element)
            .cmp(&gid(other.end_element))
            .then_with(|| self.end_element.to_bits().cmp(&other.end_element.to_bits()))
            .then_with(|| self.end_connector.cmp(&other.end_connector))
            .then_with(|| gid(self.start_element).cmp(&gid(other.start_element)))
            .then_with(|| self.start_connector.cmp(&other.start_connector))
            .then_with(|| self.start_is_input.cmp(&other.start_is_input))
            .then_with(|| {
                self.start_element
                    .to_bits()
                    .cmp(&other.start_element.to_bits())
            })
            .then_with(|| self.scale.to_bits().cmp(&other.scale.to_bits()))
            .then_with(|| self.offset.to_bits().cmp(&other.offset.to_bits()))
    }

    /// Resolve the complete SSP affine transform from the live port owners.
    /// Binding, initialization and compiled propagation share this one reader.
    /// The fixed-step fabric caches these coefficients until topology changes.
    pub fn resolved_transform(
        &self,
        registry: &lunco_port_core::ports::PortRegistry,
        world: &World,
    ) -> Result<(f64, f64), String> {
        if !self.scale.is_finite() || !self.offset.is_finite() {
            return Err("connection gain and offset must be finite".into());
        }
        let source = if self.start_is_input {
            registry.input_port_metadata(world, self.start_element, &self.start_connector)
        } else {
            registry.output_port_metadata(world, self.start_element, &self.start_connector)
        }
        .ok_or_else(|| {
            format!(
                "source port '{}' has no declared contract",
                self.start_connector
            )
        })?;
        let target = registry
            .input_port_metadata(world, self.end_element, &self.end_connector)
            .ok_or_else(|| {
                format!(
                    "target port '{}' has no declared input contract",
                    self.end_connector
                )
            })?;
        source
            .validate_contract()
            .map_err(|e| format!("invalid source contract: {e}"))?;
        target
            .validate_contract()
            .map_err(|e| format!("invalid target contract: {e}"))?;
        if !target.writable {
            return Err(format!(
                "target input '{}' is owned by '{}' and does not accept external writes",
                self.end_connector, target.authority
            ));
        }
        if let (Some(source_frame), Some(target_frame)) = (&source.frame, &target.frame)
            && source_frame != target_frame
        {
            return Err(format!(
                "connection coordinate frames differ: '{source_frame}' -> '{target_frame}'; an explicit frame transform is required"
            ));
        }
        let source_unit = source.unit.as_ref().and_then(|unit| unit.definition());
        let target_unit = target.unit.as_ref().and_then(|unit| unit.definition());
        let (unit_scale, unit_offset) = match (source_unit, target_unit) {
            (Some(source), Some(target)) => source
                .conversion_to(target)
                .map_err(|e| format!("connection unit conversion rejected: {e}"))?,
            _ => (1.0, 0.0), // FMI: an omitted BaseUnit leaves the raw connection value unchanged.
        };
        let scale = unit_scale * self.scale;
        let offset = unit_offset * self.scale + self.offset;
        if !scale.is_finite() || !offset.is_finite() || (self.scale != 0.0 && scale == 0.0) {
            return Err(
                "connection unit conversion and authored transform cannot be represented".into(),
            );
        }
        Ok((scale, offset))
    }
}

impl Default for SimConnection {
    fn default() -> Self {
        Self {
            start_element: Entity::PLACEHOLDER,
            start_connector: String::new(),
            start_is_input: false,
            end_element: Entity::PLACEHOLDER,
            end_connector: String::new(),
            scale: 1.0,
            offset: 0.0,
        }
    }
}

/// Persistent input setpoints that outrank the wiring fabric until released.
///
/// # Why a hold, and not just a write
///
/// Writing an input port directly works only while nothing else drives it. The
/// moment that port is a wire's target, the propagation system overwrites it on
/// the next tick: a raw port write reported success, the value
/// lasted under 16 ms, and from the caller's side that is indistinguishable from
/// a port that does not exist. Every "I set the throttle and nothing happened"
/// report has this shape.
///
/// Control and authored-program writes are held separately. A live control hold
/// takes precedence over a program hold, which takes precedence over wiring. The
/// propagation master applies the selected value in place of the accumulated
/// value; the accumulator itself is untouched.
///
/// A control intent is a level, not a pulse. It remains the latest value until
/// the owner explicitly releases it or possession is released. Authored program
/// holds survive possession changes so a running autopilot keeps its setpoints.
#[derive(Resource, Debug, Default)]
pub struct PortHolds {
    /// `(entity, port) → control and authored-program setpoints`.
    /// Names are indexed inside their entity so fixed-step readers can look up
    /// a borrowed `&str` without constructing an owned tuple key.
    holds: std::collections::HashMap<Entity, std::collections::HashMap<String, PortHold>>,
    /// Changes only when a live intent is added, changed, or removed. The
    /// propagation cache uses this to rebuild held target indices off the
    /// steady fixed-tick path.
    revision: u64,
    /// Changes only when an endpoint enters or leaves the live hold set.
    /// Value changes reuse the propagation fabric's admitted target slots.
    membership_revision: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct PortHold {
    control: Option<f64>,
    program: Option<f64>,
}

impl PortHold {
    fn resolved(self) -> Option<f64> {
        self.control.or(self.program)
    }

    fn is_empty(self) -> bool {
        self.control.is_none() && self.program.is_none()
    }
}

impl PortHolds {
    /// Whether this endpoint has accepted controller input. A neutral setpoint
    /// still owns the stick until explicit release; authored program setpoints
    /// do not establish manual authority.
    pub fn has_control(&self, entity: Entity) -> bool {
        self.holds
            .get(&entity)
            .is_some_and(|ports| ports.values().any(|hold| hold.control.is_some()))
    }

    /// Set a persistent control intent for `port` on `entity`.
    pub fn hold(&mut self, entity: Entity, port: impl Into<String>, value: f64) {
        self.set(entity, port.into(), value, false);
    }

    /// Set an authored program setpoint for `port` on `entity`.
    pub fn hold_program(&mut self, entity: Entity, port: impl Into<String>, value: f64) {
        self.set(entity, port.into(), value, true);
    }

    fn set(&mut self, entity: Entity, port: String, value: f64, program: bool) {
        let ports = self.holds.entry(entity).or_default();
        let added = !ports.contains_key(&port);
        let hold = ports.entry(port).or_default();
        let current = if program {
            &mut hold.program
        } else {
            &mut hold.control
        };
        if current.is_some_and(|current| current.to_bits() == value.to_bits()) {
            return;
        }
        *current = Some(value);
        self.bump_revision();
        if added {
            self.bump_membership_revision();
        }
    }

    /// Resolve a proposed layer write without mutating either hold layer.
    /// Input owners use this before their atomic backend commit, so a program
    /// write cannot temporarily replace an existing controller setpoint.
    pub fn effective_write(&self, entity: Entity, port: &str, value: f64, program: bool) -> f64 {
        let mut hold = self
            .holds
            .get(&entity)
            .and_then(|ports| ports.get(port))
            .copied()
            .unwrap_or_default();
        if program {
            hold.program = Some(value);
        } else {
            hold.control = Some(value);
        }
        hold.resolved()
            .expect("the proposed write supplies one hold layer")
    }

    /// Whether this endpoint holds a controller level larger in magnitude than
    /// `threshold`.
    pub fn holds_control_above(&self, entity: Entity, threshold: f64) -> bool {
        self.holds.get(&entity).is_some_and(|ports| {
            ports
                .values()
                .any(|hold| hold.control.is_some_and(|value| value.abs() > threshold))
        })
    }

    /// Controller levels owned by this endpoint, ordered by port name.
    pub fn control_levels(&self, entity: Entity) -> Vec<(String, f64)> {
        self.levels(entity, |hold| hold.control)
    }

    /// Authored program setpoints of this endpoint, ordered by port name.
    pub fn program_levels(&self, entity: Entity) -> Vec<(String, f64)> {
        self.levels(entity, |hold| hold.program)
    }

    fn levels(
        &self,
        entity: Entity,
        layer: impl Fn(&PortHold) -> Option<f64>,
    ) -> Vec<(String, f64)> {
        let mut levels = self
            .holds
            .get(&entity)
            .into_iter()
            .flat_map(|ports| {
                ports
                    .iter()
                    .filter_map(|(name, hold)| layer(hold).map(|value| (name.clone(), value)))
            })
            .collect::<Vec<_>>();
        levels.sort_by(|left, right| left.0.cmp(&right.0));
        levels
    }

    /// Read the operator layer without letting an equal program hold stand
    /// in for an admitted operator level.
    pub fn control_level(&self, entity: Entity, port: &str) -> Option<f64> {
        self.holds.get(&entity)?.get(port)?.control
    }

    /// Read one live intent by borrowed port name.
    #[inline]
    pub fn get(&self, entity: Entity, port: &str) -> Option<f64> {
        self.holds
            .get(&entity)
            .and_then(|ports| ports.get(port))
            .and_then(|hold| hold.resolved())
    }

    /// Iterate active intents without cloning names. The propagation engine
    /// uses this when hold membership or values change, rather than hashing
    /// every target against the hold table on every physics tick.
    pub fn iter(&self) -> impl Iterator<Item = (Entity, &str, f64)> + '_ {
        self.holds.iter().flat_map(|(&entity, ports)| {
            ports.iter().filter_map(move |(name, hold)| {
                hold.resolved().map(|value| (entity, name.as_str(), value))
            })
        })
    }

    /// End a hold early. `true` if one was live.
    pub fn release(&mut self, entity: Entity, port: &str) -> bool {
        let Some(ports) = self.holds.get_mut(&entity) else {
            return false;
        };
        let released = ports.remove(port).is_some();
        if ports.is_empty() {
            self.holds.remove(&entity);
        }
        if released {
            self.bump_revision();
            self.bump_membership_revision();
        }
        released
    }

    /// Release every persisted intent addressed to `entity`.
    pub fn clear_entity(&mut self, entity: Entity) {
        if self.holds.remove(&entity).is_some() {
            self.bump_revision();
            self.bump_membership_revision();
        }
    }

    /// Clear only operator/controller inputs for an endpoint. Authored program
    /// setpoints remain active through an authority handoff.
    pub fn clear_control_entity(&mut self, entity: Entity) {
        let Some(ports) = self.holds.get_mut(&entity) else {
            return;
        };
        let mut released = false;
        for hold in ports.values_mut() {
            if hold.control.take().is_some() {
                released = true;
            }
        }
        if !released {
            return;
        }
        let previous_len = ports.len();
        ports.retain(|_, hold| !hold.is_empty());
        let removed = ports.len() != previous_len;
        if ports.is_empty() {
            self.holds.remove(&entity);
        }
        self.bump_revision();
        if removed {
            self.bump_membership_revision();
        }
    }

    /// Clear every intent at a scene boundary while preserving the revision
    /// sequence observed by the propagation cache.
    pub fn clear_all(&mut self) {
        if !self.holds.is_empty() {
            self.holds.clear();
            self.bump_revision();
            self.bump_membership_revision();
        }
    }

    /// Current invalidation generation for cached hold-to-target indices.
    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Invalidation generation for the union of wired and explicitly held targets.
    #[inline]
    pub fn membership_revision(&self) -> u64 {
        self.membership_revision
    }

    #[inline]
    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    #[inline]
    fn bump_membership_revision(&mut self) {
        self.membership_revision = self.membership_revision.wrapping_add(1);
    }

    /// Return the names of every persisted intent addressed to `entity`.
    pub fn entity_port_names(&self, entity: Entity) -> Vec<String> {
        self.holds
            .get(&entity)
            .into_iter()
            .flat_map(|ports| ports.keys().cloned())
            .collect()
    }

    /// Return every entity with at least one persisted control intent.
    /// The result has no stable order; owners admitting ordered actions must
    /// sort by the entities' authoritative identities.
    pub fn held_entities(&self) -> Vec<Entity> {
        self.holds.keys().copied().collect()
    }

    /// Copy live holds into the flat view consumed by presentation code.
    pub fn snapshot(&self) -> std::collections::HashMap<(Entity, String), f64> {
        self.holds
            .iter()
            .flat_map(|(entity, ports)| {
                ports.iter().filter_map(move |(name, hold)| {
                    hold.resolved()
                        .map(|value| ((*entity, name.clone()), value))
                })
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.holds.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::{PortHolds, SimConnection};
    use bevy::prelude::World;

    #[test]
    fn a_held_controller_level_is_reported_above_the_threshold_only() {
        let mut world = World::new();
        let entity = world.spawn_empty().id();
        let other = world.spawn_empty().id();
        let mut holds = PortHolds::default();
        assert!(!holds.holds_control_above(entity, 1e-3));

        holds.hold(entity, "steer", 0.0);
        holds.hold_program(entity, "throttle", 1.0);
        assert!(
            !holds.holds_control_above(entity, 1e-3),
            "a zero controller level and a program level are not held controller input"
        );
        holds.hold(entity, "throttle", -0.5);
        assert!(holds.holds_control_above(entity, 1e-3));
        assert!(!holds.holds_control_above(other, 1e-3));
    }

    #[test]
    fn hold_revision_tracks_only_effective_intent_changes() {
        let mut world = World::new();
        let entity = world.spawn_empty().id();
        let mut holds = PortHolds::default();

        holds.hold(entity, "throttle", 0.25);
        let first = holds.revision();
        let membership = holds.membership_revision();
        assert_eq!(first, 1);
        assert_eq!(membership, 1);
        holds.hold(entity, "throttle", 0.25);
        assert_eq!(
            holds.revision(),
            first,
            "same intent keeps cached slots valid"
        );

        holds.hold(entity, "throttle", 0.5);
        assert_ne!(holds.revision(), first);
        assert_eq!(
            holds.membership_revision(),
            membership,
            "numeric changes reuse compiled target membership"
        );
        holds.hold_program(entity, "throttle", 0.4);
        assert_eq!(
            holds.membership_revision(),
            membership,
            "a second layer shares the existing endpoint"
        );
        assert!(holds.release(entity, "throttle"));
        assert!(holds.membership_revision() > membership);
        let released = holds.revision();
        assert!(!holds.release(entity, "throttle"));
        assert_eq!(holds.revision(), released);

        holds.hold(entity, "throttle", 0.75);
        holds.clear_all();
        assert!(holds.is_empty());
        assert!(holds.revision() > released);
    }

    #[test]
    fn control_release_reveals_authored_program_setpoint() {
        let mut world = World::new();
        let entity = world.spawn_empty().id();
        let mut holds = PortHolds::default();

        holds.hold_program(entity, "throttle", 0.4);
        holds.hold(entity, "throttle", 0.9);
        assert_eq!(holds.get(entity, "throttle"), Some(0.9));

        holds.clear_control_entity(entity);

        assert_eq!(holds.get(entity, "throttle"), Some(0.4));
        assert_eq!(
            holds.iter().collect::<Vec<_>>(),
            vec![(entity, "throttle", 0.4)]
        );
        assert!(!holds.is_empty());
    }
    #[test]
    fn connection_order_distinguishes_transforms_of_the_same_source() {
        let mut world = World::new();
        let source = world.spawn(lunco_core::GlobalEntityId::from_raw(10)).id();
        let target = world.spawn(lunco_core::GlobalEntityId::from_raw(20)).id();
        let order = |gains: [f64; 3]| {
            let mut wires: Vec<_> = gains
                .into_iter()
                .map(|scale| SimConnection {
                    start_element: source,
                    end_element: target,
                    start_connector: "out".into(),
                    end_connector: "in".into(),
                    scale,
                    ..Default::default()
                })
                .collect();
            wires.sort_by(|a, b| a.compare_authoritative(b, &world));
            wires
                .iter()
                .map(|wire| wire.scale.to_bits())
                .collect::<Vec<_>>()
        };
        assert_eq!(order([1e16, -1e16, 1.0]), order([1.0, 1e16, -1e16]));
        assert_eq!(order([1e16, -1e16, 1.0]), order([-1e16, 1.0, 1e16]));
    }
}

/// **A program's promise that it is fast enough to be trusted with a force** —
/// `docs/architecture/28-modelica-realtime-physics.md` §2.
///
/// Declared in USD as `lunco:program:realtimeSafe = true`, **never inferred**.
/// Only a program carrying it may drive an avian `force_*` / `torque_*` port on a
/// client-**predicted** `Dynamic` body: that requires a deterministic,
/// bounded-cost step — the same stop-times and the same work on every peer, every
/// tick. A model that takes 40ms to step, wired into a predicted body, diverges
/// from the server every frame it is late.
///
/// Absent is the default and means "not promised", which the wiring pass refuses a
/// force port (`lunco-usd-sim`'s `rewire_usd_connections`). Programs that never
/// touch physics — a supervisory script, a battery model — simply never declare it;
/// they are free to be stiff, adaptive, and slow, because state coupling cannot
/// desync a predicted body.
///
/// It is not a quality rating, and there is nothing below it: whether a program is
/// stepped in the live loop at all is decided by whether a live scene references it.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Reflect)]
#[reflect(Component)]
pub struct RealtimeSafe;
