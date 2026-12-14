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
//! A namespace that no producer presents (see `ExposureSurface::presented`)
//! belongs to the readouts: the reader shows it while it carries a value and
//! withdraws its presentation after the last one, so a surface made only of
//! port bindings needs no projection policy. If another producer hides an
//! owned namespace, the reader leaves its visibility to that producer.

use std::collections::{BTreeMap, BTreeSet};

use bevy::prelude::*;
use lunco_exposure_core::{EngineExposures, ExposureValue, PortReadoutRequest, PortReadouts};
use lunco_port_core::ports::PortRegistry;
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_bevy_scene::prim_index::UsdPrimIndex;

#[derive(Default)]
pub(crate) struct ReadoutState {
    revision: Option<u64>,
    tick: Option<u64>,
    root: Option<Entity>,
    /// Properties this reader wrote, so a withdrawn request takes its value.
    published: BTreeSet<(String, String)>,
    /// Namespaces the reader created because no other producer publishes them.
    owned: BTreeSet<String>,
}

enum Reading {
    Value(String),
    NoSample,
    Missing(String),
}

fn read(
    world: &World,
    registry: &PortRegistry,
    root: Option<Entity>,
    request: &PortReadoutRequest,
) -> Reading {
    let Some(root) = root else {
        return Reading::Missing("no scene is mounted".to_owned());
    };
    let Some(stage) = world
        .get::<UsdPrimPath>(root)
        .map(|prim| prim.stage_handle.id())
    else {
        return Reading::Missing("the mounted scene has no USD stage".to_owned());
    };
    let Some(index) = world.get_resource::<UsdPrimIndex>() else {
        return Reading::Missing("the USD prim index is not installed".to_owned());
    };
    let entity = match index.unique_live_prim(world, stage, Some(root), &request.prim) {
        Ok(Some(entity)) => entity,
        Ok(None) => return Reading::Missing("the active scene has no such prim".to_owned()),
        Err(error) => return Reading::Missing(error),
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
    if state.revision == Some(revision) && state.tick == tick && state.root == root {
        return;
    }
    state.revision = Some(revision);
    state.tick = tick;
    state.root = root;

    let requests: Vec<PortReadoutRequest> = readouts.requests().iter().cloned().collect();
    let registry = world.get_resource::<PortRegistry>().cloned();
    let readings: Vec<(PortReadoutRequest, Reading)> = requests
        .into_iter()
        .map(|request| {
            let reading = match &registry {
                Some(registry) => read(world, registry, root, &request),
                None => Reading::Missing("no port registry is installed".to_owned()),
            };
            (request, reading)
        })
        .collect();

    let mut missing = BTreeMap::new();
    let mut published = BTreeSet::new();
    if let Some(mut exposures) = world.get_resource_mut::<EngineExposures>() {
        for (request, reading) in &readings {
            let key = (request.namespace.clone(), request.property.clone());
            match reading {
                Reading::Value(text) => {
                    let current = exposures.surfaces.get(&request.namespace);
                    let presented = current.is_some_and(|surface| surface.presented);
                    let shown = current.is_some_and(|surface| surface.visible);
                    if state.owned.contains(&request.namespace) {
                        if presented && !shown {
                            // Another producer hid it: that producer decides.
                            state.owned.remove(&request.namespace);
                        }
                    } else if !presented {
                        state.owned.insert(request.namespace.clone());
                    }
                    if state.owned.contains(&request.namespace) {
                        exposures.writer(&request.namespace).visible(true);
                    }
                    exposures
                        .writer(&request.namespace)
                        .property(&request.property, ExposureValue::Text(text.clone()));
                    published.insert(key);
                }
                Reading::NoSample => {}
                Reading::Missing(reason) => {
                    missing.insert(request.clone(), reason.clone());
                }
            }
        }
        for (namespace, property) in state.published.difference(&published) {
            if exposures.surfaces.contains_key(namespace) {
                exposures.writer(namespace).remove_property(property);
            }
        }
        let carrying: BTreeSet<&String> =
            published.iter().map(|(namespace, _)| namespace).collect();
        let retired: Vec<String> = state
            .owned
            .iter()
            .filter(|namespace| !carrying.contains(namespace))
            .cloned()
            .collect();
        for namespace in retired {
            if exposures.surfaces.contains_key(&namespace) {
                exposures.writer(&namespace).withdraw_presentation();
            }
            state.owned.remove(&namespace);
        }
    }
    state.published = published;

    let mut readouts = world.resource_mut::<PortReadouts>();
    if readouts.missing != missing {
        readouts.missing = missing;
    }
}
