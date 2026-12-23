//! Contact markers: a screen-constant marker shown while a link node has contact.
//!
//! The marker is authored geometry (`LunCoMarkerAPI`) with a child program naming
//! [`DRIVER_ID`]. It shows while any peer of its link node is connected, as the
//! `link.connected` policy decides, so a station needs no script to light up.
//!
//! The marker's node is the one it sits with: the link nodes under the marker's
//! nearest ancestor that contains any. A dish keeps its node at the feed, deep
//! inside the mechanism, and its marker beside the building; both belong to the
//! station. `links.rhai` resolves a named assembly the same way.
//!
//! The driver writes the marker's visibility gate, never its `Visibility`: the
//! marker scaler owns that and combines the gate with the marker's own range.

use std::collections::HashMap;

use bevy::prelude::*;
use lunco_celestial_spatial_core::{LinkNode, LinkState};
use lunco_core::programs::{ProgramDriverAppExt, ProgramDriverId};
use lunco_render::{ScreenConstantMarker, ScreenConstantMarkerVisibility};

const DRIVER_ID: &str = "link_marker";

pub(crate) fn build(app: &mut App) {
    app.register_program_driver(
        DRIVER_ID,
        gate_link_markers.run_if(contact_may_have_changed),
    );
}

fn contact_may_have_changed(
    mut started: Local<bool>,
    states: Query<(), Changed<LinkState>>,
    drivers: Query<(), Or<(Changed<ProgramDriverId>, Added<ScreenConstantMarker>)>>,
    nodes: Query<(), Added<LinkNode>>,
    mut removed: RemovedComponents<LinkState>,
) -> bool {
    let removed = removed.read().count() > 0;
    let first = !std::mem::replace(&mut *started, true);
    first || removed || !states.is_empty() || !drivers.is_empty() || !nodes.is_empty()
}

fn gate_link_markers(
    mut commands: Commands,
    drivers: Query<(Entity, &ProgramDriverId)>,
    markers: Query<Option<&ScreenConstantMarkerVisibility>, With<ScreenConstantMarker>>,
    nodes: Query<(Entity, Option<&LinkState>), With<LinkNode>>,
    parents: Query<&ChildOf>,
) {
    let mut markers_to_gate = drivers
        .iter()
        .filter(|(_, id)| id.0 == DRIVER_ID)
        .filter_map(|(driver, _)| {
            std::iter::once(driver)
                .chain(parents.iter_ancestors(driver))
                .find(|entity| markers.contains(*entity))
        })
        .peekable();
    if markers_to_gate.peek().is_none() {
        return;
    }

    // Every entity that is or contains a link node, and whether one has contact.
    let mut contact: HashMap<Entity, bool> = HashMap::new();
    for (node, state) in &nodes {
        let connected = state.is_some_and(|state| state.peers.iter().any(|peer| peer.connected));
        for entity in std::iter::once(node).chain(parents.iter_ancestors(node)) {
            *contact.entry(entity).or_default() |= connected;
        }
    }

    for marker in markers_to_gate {
        let visible = parents
            .iter_ancestors(marker)
            .find_map(|ancestor| contact.get(&ancestor).copied())
            .unwrap_or(false);
        let gate = ScreenConstantMarkerVisibility { visible };
        if markers.get(marker).ok().flatten() != Some(&gate) {
            commands.entity(marker).try_insert(gate);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_celestial_spatial_core::LinkPeer;

    fn state(connected: bool) -> LinkState {
        LinkState {
            peers: vec![LinkPeer {
                peer: 1,
                connected,
                range_m: 1.0,
                light_time_s: 0.0,
                elevation_deg: None,
                class: None,
            }],
        }
    }

    /// A station: the node deep in its antenna, the marker beside the antenna.
    fn station(app: &mut App, scene: Entity, connected: bool) -> (Entity, Entity) {
        let world = app.world_mut();
        let root = world.spawn(ChildOf(scene)).id();
        let antenna = world.spawn(ChildOf(root)).id();
        let node = world
            .spawn((ChildOf(antenna), LinkNode::default(), state(connected)))
            .id();
        let marker = world
            .spawn((ChildOf(root), ScreenConstantMarker::default()))
            .id();
        world.spawn((ChildOf(marker), ProgramDriverId(DRIVER_ID.into())));
        (node, marker)
    }

    fn shown(app: &App, marker: Entity) -> bool {
        app.world()
            .get::<ScreenConstantMarkerVisibility>(marker)
            .unwrap()
            .visible
    }

    #[test]
    fn a_marker_follows_the_contact_of_its_own_station() {
        let mut app = App::new();
        build(&mut app);
        let scene = app.world_mut().spawn_empty().id();
        let (node, marker) = station(&mut app, scene, false);
        let (_, other) = station(&mut app, scene, true);
        app.update();
        assert!(!shown(&app, marker));
        assert!(shown(&app, other));

        app.world_mut().entity_mut(node).insert(state(true));
        app.update();
        assert!(shown(&app, marker));

        app.world_mut().entity_mut(node).remove::<LinkState>();
        app.update();
        assert!(!shown(&app, marker));
        assert!(shown(&app, other));
    }
}
