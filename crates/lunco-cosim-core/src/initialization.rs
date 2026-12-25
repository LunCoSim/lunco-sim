//! Initial causal input admission before checked solver construction.

use crate::{PortHolds, SimComponent, SimConnection};
use bevy::prelude::*;
use lunco_port_core::ports::PortRegistry;

/// Authored causal connections whose producer surfaces are still preparing.
/// The wiring owner clears these names when it can publish the real edges.
#[derive(Component, Debug, Default, PartialEq, Eq, Reflect)]
#[reflect(Component)]
pub struct PendingInputConnections(pub std::collections::BTreeSet<String>);

/// Output ports a producer has determined it can never publish in this scene,
/// with the reason. A missing sample on such a port is a failure, not a wait:
/// initialization admission rejects the consumer with this reason instead of
/// holding the scene for a value that will not arrive. The producer owns this
/// component and removes a port once it can publish it again.
#[derive(Component, Debug, Default, Clone, PartialEq, Eq)]
pub struct UnavailableOutputs(pub std::collections::BTreeMap<String, String>);

/// Why a participant's initialization admission is currently waiting: the
/// input and the source it needs a first sample from. Written by
/// [`connected_initial_inputs`] while it waits and removed once it admits or
/// fails, so readiness, API and UI can name what a loading scene waits on.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct InitialInputWait {
    pub input: String,
    pub source: Entity,
    pub source_port: String,
    pub reason: String,
}

impl InitialInputWait {
    /// One-line description, with the source named by its `Name` when present.
    pub fn describe(&self, world: &World) -> String {
        let source = world
            .get::<Name>(self.source)
            .map(|name| name.as_str().to_owned())
            .unwrap_or_else(|| format!("{:?}", self.source));
        format!(
            "input `{}` waits for `{}.{}`: {}",
            self.input, source, self.source_port, self.reason
        )
    }
}

/// One atomic initial-coordinate admission for a solver constructor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InitialInputAdmission {
    pub inputs: Vec<(String, f64)>,
    /// Source-state observations from the admitted coupled solution. The
    /// checked solver owner selects and constrains its free initial coordinates.
    pub state_values: Option<Vec<(String, f64)>>,
}

/// One-shot values certified by the coupled initialization owner.
/// These are solved initial values, not port holds or state start guesses.
#[derive(Component, Debug)]
pub struct ConsistentInitialInputs(pub InitialInputAdmission);

/// Hold a prepared participant until the initialization importer certifies the
/// connected live observations at t=0. This marker survives worker construction.
#[derive(Component, Default)]
pub struct CoupledInitializationPending {
    /// The constructor admitted for this transaction. The compile owner fills
    /// this once when it allocates a generated participant's successor session.
    pub expected_session: Option<u64>,
}

/// Read a causal source through its registered backend. A missing sample is
/// pending producer admission, never a numerical zero.
pub fn read_causal_sample(
    registry: &PortRegistry,
    world: &World,
    entity: Entity,
    name: &str,
    is_input: bool,
) -> Option<f64> {
    if is_input {
        registry.read_input_port(world, entity, name)
    } else {
        registry.read_output_port(world, entity, name)
    }
}

/// Capture the connected input values required by a new participant's
/// initialization, with the same source order and affine sum as propagation.
/// `None` waits for producer samples.
/// Authored holds have the same priority as in the regular exchange.
pub fn initialization_inputs(
    world: &mut World,
    target: Entity,
) -> Result<Option<InitialInputAdmission>, String> {
    if world.get::<SimComponent>(target).is_none()
        || world
            .get::<lunco_port_core::PortSurfacePending>(target)
            .is_some()
    {
        return Ok(None);
    }
    if let Some(inputs) = world.entity_mut(target).take::<ConsistentInitialInputs>() {
        return Ok(Some(inputs.0));
    }
    let input_names: std::collections::BTreeSet<_> = world
        .get::<SimComponent>(target)
        .expect("solver participant checked above")
        .inputs
        .keys()
        .map(str::to_owned)
        .collect();
    connected_initial_inputs(world, target, &input_names).map(|inputs| {
        inputs.map(|inputs| InitialInputAdmission {
            inputs,
            state_values: None,
        })
    })
}

/// Read a complete target input transaction, including all fan-in sources and
/// holds. A missing source waits without publishing a partial sum or a zero.
/// The solver initializer and connection binding consume this same sampler.
pub fn connected_initial_inputs(
    world: &mut World,
    target: Entity,
    input_names: &std::collections::BTreeSet<String>,
) -> Result<Option<Vec<(String, f64)>>, String> {
    let mut wait = None;
    let result = admit_connected_initial_inputs(world, target, input_names, &mut wait);
    if let Ok(mut entity) = world.get_entity_mut(target) {
        match (&result, wait) {
            (Ok(None), Some(wait)) => {
                if entity.get::<InitialInputWait>() != Some(&wait) {
                    entity.insert(wait);
                }
            }
            _ => {
                entity.remove::<InitialInputWait>();
            }
        }
    }
    result
}

fn admit_connected_initial_inputs(
    world: &mut World,
    target: Entity,
    input_names: &std::collections::BTreeSet<String>,
    wait: &mut Option<InitialInputWait>,
) -> Result<Option<Vec<(String, f64)>>, String> {
    let mut values = std::collections::BTreeMap::new();
    if let Some(pending) = world.get::<PendingInputConnections>(target) {
        for name in &pending.0 {
            if !input_names.contains(name) {
                continue;
            }
            let Some(value) = world
                .get_resource::<PortHolds>()
                .and_then(|holds| holds.get(target, name))
            else {
                *wait = Some(InitialInputWait {
                    input: name.clone(),
                    source: target,
                    source_port: name.clone(),
                    reason: "its producer connection is still being published".into(),
                });
                return Ok(None);
            };
            if !value.is_finite() {
                return Err(format!("initial input '{name}' has a non-finite hold"));
            }
            values.insert(name.clone(), value);
        }
    }
    let mut query = world.query::<&SimConnection>();
    let mut wires: Vec<_> = query
        .iter(world)
        .filter(|wire| wire.end_element == target && input_names.contains(&wire.end_connector))
        .cloned()
        .collect();
    wires.sort_by(|a, b| a.compare_authoritative(b, world));
    let registry = world
        .get_resource::<PortRegistry>()
        .ok_or("co-simulation port registry unavailable")?;
    for wire in wires {
        let held = world
            .get_resource::<PortHolds>()
            .and_then(|holds| holds.get(target, &wire.end_connector));
        if let Some(value) = held {
            if !value.is_finite() {
                return Err(format!(
                    "initial input '{}' has a non-finite hold",
                    wire.end_connector
                ));
            }
            values.insert(wire.end_connector, value);
            continue;
        }
        if let Some(component) = world.get::<SimComponent>(wire.start_element) {
            match &component.status {
                crate::SimStatus::Error(error) => {
                    return Err(format!(
                        "initial input '{}' producer failed: {error}",
                        wire.end_connector
                    ));
                }
                _ => {}
            }
        }
        if world
            .get::<lunco_port_core::PortSurfacePending>(wire.start_element)
            .is_some()
        {
            *wait = Some(InitialInputWait {
                input: wire.end_connector.clone(),
                source: wire.start_element,
                source_port: wire.start_connector.clone(),
                reason: "the source's port surface is still preparing".into(),
            });
            return Ok(None);
        }
        let declared = if wire.start_is_input {
            registry.has_input_port(world, wire.start_element, &wire.start_connector)
        } else {
            registry.has_output_port(world, wire.start_element, &wire.start_connector)
        };
        if !declared {
            return Err(format!(
                "initial input '{}' source port '{}' is not declared",
                wire.end_connector, wire.start_connector
            ));
        }
        let Some(source) = read_causal_sample(
            registry,
            world,
            wire.start_element,
            &wire.start_connector,
            wire.start_is_input,
        ) else {
            if let Some(reason) = world
                .get::<UnavailableOutputs>(wire.start_element)
                .and_then(|unavailable| unavailable.0.get(&wire.start_connector))
            {
                return Err(format!(
                    "initial input '{}' source port '{}' is unavailable: {reason}",
                    wire.end_connector, wire.start_connector
                ));
            }
            *wait = Some(InitialInputWait {
                input: wire.end_connector.clone(),
                source: wire.start_element,
                source_port: wire.start_connector.clone(),
                reason: "no first sample published yet".into(),
            });
            return Ok(None);
        };
        let (scale, offset) = wire.resolved_transform(registry, world)?;
        let contribution = source * scale + offset;
        let value = values.entry(wire.end_connector.clone()).or_insert(0.0);
        *value += contribution;
        if !source.is_finite() || !contribution.is_finite() || !value.is_finite() {
            return Err(format!(
                "initial input '{}' has a non-finite source or affine sum",
                wire.end_connector
            ));
        }
    }
    Ok(Some(values.into_iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unsampled_source_world() -> (World, Entity, Entity) {
        let mut world = World::new();
        world.init_resource::<PortRegistry>();
        world.init_resource::<PortHolds>();
        let mut probe = lunco_port_core::InputPorts::default();
        probe.values.declare("level".into());
        let source = world.spawn((probe, Name::new("/Probe"))).id();
        let mut component = SimComponent::default();
        component.inputs.declare("level".into());
        let target = world.spawn(component).id();
        world.spawn(SimConnection {
            start_element: source,
            start_connector: "level".into(),
            start_is_input: true,
            end_element: target,
            end_connector: "level".into(),
            scale: 1.0,
            offset: 0.0,
        });
        (world, source, target)
    }

    /// A missing first sample waits, and the wait names its input and source.
    #[test]
    fn unsampled_source_records_what_initialization_waits_for() {
        let (mut world, source, target) = unsampled_source_world();
        assert_eq!(initialization_inputs(&mut world, target), Ok(None));
        let wait = world
            .get::<InitialInputWait>(target)
            .expect("wait reason recorded");
        assert_eq!((wait.input.as_str(), wait.source), ("level", source));
        assert!(wait.describe(&world).contains("/Probe.level"));
    }

    /// A port its producer declared impossible fails instead of waiting.
    #[test]
    fn unavailable_source_port_fails_admission_with_its_reason() {
        let (mut world, source, target) = unsampled_source_world();
        assert_eq!(initialization_inputs(&mut world, target), Ok(None));
        world.entity_mut(source).insert(UnavailableOutputs(
            [("level".to_owned(), "the scene has no Sun".to_owned())].into(),
        ));
        let error = initialization_inputs(&mut world, target).unwrap_err();
        assert!(error.contains("the scene has no Sun"), "{error}");
        assert!(world.get::<InitialInputWait>(target).is_none());
    }

    #[test]
    fn pending_connections_require_samples_or_finite_holds() {
        let mut world = World::new();
        world.init_resource::<PortRegistry>();
        world.init_resource::<PortHolds>();
        let mut component = SimComponent::default();
        component.inputs.declare("initial_input".into());
        let entity = world
            .spawn((
                component,
                PendingInputConnections(std::collections::BTreeSet::from(["initial_input".into()])),
            ))
            .id();
        assert_eq!(initialization_inputs(&mut world, entity), Ok(None));
        let value = f64::from_bits(0x3ff0_0000_0000_0001);
        world
            .resource_mut::<PortHolds>()
            .hold(entity, "initial_input", value);
        assert_eq!(
            initialization_inputs(&mut world, entity),
            Ok(Some(InitialInputAdmission {
                inputs: vec![("initial_input".into(), value)],
                state_values: None,
            }))
        );
        world
            .resource_mut::<PortHolds>()
            .hold(entity, "initial_input", f64::NAN);
        assert_eq!(
            initialization_inputs(&mut world, entity),
            Err("initial input 'initial_input' has a non-finite hold".into())
        );
        world.entity_mut(entity).remove::<PendingInputConnections>();
        assert_eq!(
            initialization_inputs(&mut world, entity),
            Ok(Some(InitialInputAdmission::default()))
        );
    }
}
