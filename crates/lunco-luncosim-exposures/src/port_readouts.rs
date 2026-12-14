//! Publish port readouts that presentation consumers request.
//!
//! Each [`PortReadoutRequest`] names a prim and a port. Once per simulation
//! tick, and whenever the requests or the mounted scene change, the reader
//! resolves the prim in the active scene through [`UsdPrimIndex`], reads the
//! port through [`PortRegistry`] (its owner, with the unit from the port's
//! metadata) and writes the formatted value into the requested exposure
//! property. A prim or port that does not exist is recorded in
//! [`PortReadouts::missing`] and its property is withdrawn, so a stale value
//! is never shown.
//!
//! The values are held through [`HeldProperties`]: a projection that replaces
//! the namespace gets them back without waiting for the next tick, and a
//! namespace no producer presents is shown while it carries a readout, so a
//! surface made only of port bindings needs no projection policy.

use std::collections::BTreeMap;

use bevy::prelude::*;
use lunco_exposure_core::{
    EngineExposures, ExposureValue, HeldProperties, HeldValues, PortReadoutRequest, PortReadouts,
};
use lunco_port_core::ports::PortRegistry;
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_bevy_scene::prim_index::UsdPrimIndex;

#[derive(Default)]
pub(crate) struct ReadoutState {
    revision: Option<u64>,
    tick: Option<u64>,
    root: Option<Entity>,
    /// The values of the last read, held in their namespaces.
    values: HeldValues,
    held: HeldProperties,
}

enum Reading {
    Value(String),
    NoSample,
    Missing(String),
}

/// The live entity of `prim` in the mounted scene `root`, or why there is none.
pub(crate) fn resolve_live_prim(
    world: &World,
    root: Option<Entity>,
    prim: &str,
) -> Result<Entity, String> {
    let root = root.ok_or_else(|| "no scene is mounted".to_owned())?;
    let stage = world
        .get::<UsdPrimPath>(root)
        .map(|prim| prim.stage_handle.id())
        .ok_or_else(|| "the mounted scene has no USD stage".to_owned())?;
    let index = world
        .get_resource::<UsdPrimIndex>()
        .ok_or_else(|| "the USD prim index is not installed".to_owned())?;
    index
        .unique_live_prim(world, stage, Some(root), prim)?
        .ok_or_else(|| "the active scene has no such prim".to_owned())
}

fn read(
    world: &World,
    registry: &PortRegistry,
    root: Option<Entity>,
    request: &PortReadoutRequest,
) -> Reading {
    let entity = match resolve_live_prim(world, root, &request.prim) {
        Ok(entity) => entity,
        Err(reason) => return Reading::Missing(reason),
    };
    let infos =
        registry.entity_port_infos_for_names(world, entity, std::slice::from_ref(&request.port));
    let Some(info) = infos.iter().find(|info| info.name == request.port) else {
        return Reading::Missing("the prim declares no such port".to_owned());
    };
    match info.value {
        Some(value) => {
            Reading::Value(request.format(value, info.metadata.unit.as_ref().map(|unit| unit.id())))
        }
        None => Reading::NoSample,
    }
}

/// Read every requested port and publish it; see the module documentation.
pub(crate) fn publish_port_readouts(world: &mut World, mut state: Local<ReadoutState>) {
    let Some(readouts) = world.get_resource::<PortReadouts>() else {
        return;
    };
    let revision = readouts.revision();
    let tick = world
        .get_resource::<lunco_core_runtime::SimTick>()
        .map(|tick| tick.0);
    let root = world
        .get_resource::<lunco_core::SceneMountState>()
        .and_then(|mount| mount.active_root());
    let disturbed = world
        .get_resource::<EngineExposures>()
        .is_some_and(|exposures| state.held.disturbed(exposures));
    if state.revision == Some(revision) && state.tick == tick && state.root == root {
        // Nothing to read again; only put back values another producer
        // replaced, such as a projection preparing the same namespace.
        if disturbed {
            let ReadoutState { held, values, .. } = &mut *state;
            if let Some(mut exposures) = world.get_resource_mut::<EngineExposures>() {
                held.apply(&mut exposures, values);
            }
        }
        return;
    }
    state.revision = Some(revision);
    state.tick = tick;
    state.root = root;

    let registry = world.get_resource::<PortRegistry>().cloned();
    let mut values = HeldValues::new();
    let mut missing = BTreeMap::new();
    for request in readouts.requests() {
        let reading = match &registry {
            Some(registry) => read(world, registry, root, request),
            None => Reading::Missing("no port registry is installed".to_owned()),
        };
        match reading {
            Reading::Value(text) => {
                values.insert(
                    (request.namespace.clone(), request.property.clone()),
                    ExposureValue::Text(text),
                );
            }
            Reading::NoSample => {}
            Reading::Missing(reason) => {
                missing.insert(request.clone(), reason);
            }
        }
    }
    state.values = values;
    let ReadoutState { held, values, .. } = &mut *state;
    if let Some(mut exposures) = world.get_resource_mut::<EngineExposures>() {
        held.apply(&mut exposures, values);
    }

    let mut readouts = world.resource_mut::<PortReadouts>();
    if readouts.missing != missing {
        readouts.missing = missing;
    }
}
