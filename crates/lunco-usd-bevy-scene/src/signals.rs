//! Port values of the mounted scene, named by prim path and port.
//!
//! Recordings and scene tests write them to a file (`--record-signals`).

use bevy::prelude::*;
use lunco_port_core::ports::{PortDirection, PortRegistry};

use crate::prim_index::{MountedUsdScope, UsdPrimIndex};

/// One port of one prim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordSignal {
    /// Full USD prim path.
    pub prim: String,
    /// Port name, as the Ports panel spells it.
    pub port: String,
}

impl RecordSignal {
    /// The port's value, `None` when it has not produced one yet; or why the
    /// mounted scene does not have it.
    pub fn read(&self, world: &World) -> Result<Option<f64>, String> {
        read_signal(world, self).map_err(|reason| format!("{self}: {reason}"))
    }
}

impl std::fmt::Display for RecordSignal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}.{}", self.prim, self.port)
    }
}

/// The ports a run writes to a file, in column order.
///
/// A recording holds it in the World that records and in the World that
/// simulates.
#[derive(Resource, Clone, Debug, PartialEq, Eq)]
pub struct RecordSignals(Vec<RecordSignal>);

impl RecordSignals {
    /// Parse `/World/Rover.speed,/World/Engine.thrust`. The prim path ends at
    /// the first `.`; a port name may hold more of them.
    pub fn parse(list: &str) -> Result<Self, String> {
        let mut signals: Vec<RecordSignal> = Vec::new();
        for part in list.split(',') {
            let part = part.trim();
            let signal = part
                .split_once('.')
                .filter(|(prim, port)| prim.len() > 1 && prim.starts_with('/') && !port.is_empty())
                .map(|(prim, port)| RecordSignal {
                    prim: prim.to_owned(),
                    port: port.to_owned(),
                })
                .ok_or_else(|| {
                    format!("`{part}` is not a prim path and a port, such as /World/Rover.speed")
                })?;
            if signals.contains(&signal) {
                return Err(format!("`{signal}` is given twice"));
            }
            signals.push(signal);
        }
        Ok(Self(signals))
    }

    /// The signals, in column order.
    pub fn iter(&self) -> std::slice::Iter<'_, RecordSignal> {
        self.0.iter()
    }

    /// One value per signal, `None` for a port that has not produced one yet;
    /// or the first signal the mounted scene does not have.
    pub fn read(&self, world: &World) -> Result<Vec<Option<f64>>, String> {
        self.iter().map(|signal| signal.read(world)).collect()
    }
}

/// The live entity of a prim of the mounted scene.
pub fn scene_prim(world: &World, path: &str) -> Result<Entity, String> {
    let root = world
        .get_resource::<lunco_core::SceneMountState>()
        .and_then(|mount| mount.active_root())
        .ok_or("no scene is mounted")?;
    let scope = MountedUsdScope::from_source(world, root)?;
    world
        .get_resource::<UsdPrimIndex>()
        .ok_or("the USD prim index is not installed")?
        .unique_live_prim(world, scope.stage(), Some(scope.root()), path)?
        .ok_or_else(|| "the scene has no such prim".to_owned())
}

fn read_signal(world: &World, signal: &RecordSignal) -> Result<Option<f64>, String> {
    let entity = scene_prim(world, &signal.prim)?;
    let infos = world
        .get_resource::<PortRegistry>()
        .ok_or("the port registry is not installed")?
        .entity_port_infos_for_names(world, entity, std::slice::from_ref(&signal.port));
    // A joint has a commanded and a measured `angle`: the measured one is read.
    infos
        .iter()
        .find(|info| info.direction != PortDirection::In)
        .or_else(|| infos.first())
        .map(|info| info.value)
        .ok_or_else(|| "the prim has no such port".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_names_prims_and_ports() {
        let signals = RecordSignals::parse("/World/Rover.speed, /World/Plant.tank.level").unwrap();
        assert_eq!(
            signals.0,
            [
                RecordSignal {
                    prim: "/World/Rover".into(),
                    port: "speed".into(),
                },
                RecordSignal {
                    prim: "/World/Plant".into(),
                    port: "tank.level".into(),
                },
            ]
        );
        for bad in [
            "",
            "/World/Rover",
            "/World/Rover.",
            "Rover.speed",
            "/.speed",
            "/World/Rover.speed,",
            "/World/Rover.speed,/World/Rover.speed",
        ] {
            assert!(RecordSignals::parse(bad).is_err(), "{bad:?}");
        }
    }
}
