//! `--state-trace` and `--entity-seed`: compare two runs of one scene step by step.
//!
//! The trace has one line per fixed step with a hash of every moving body, and
//! one line per body under it. A plain `diff` of two traces starts at the first
//! step and names the first body that differ. Reading changes no state.

use std::fmt::Write;
use std::path::PathBuf;

use avian3d::prelude::{AngularVelocity, LinearVelocity, Position, RigidBody, Rotation};
use bevy::prelude::*;
use lunco_physics::PhysicsOrderKey;

/// Enough freed entity numbers for every entity of the largest test scene.
const SHUFFLED_ENTITIES: usize = 1 << 17;

/// Leave the World with free entity numbers in a random order, so that entities
/// spawned from now on are not numbered in spawn order. The same scene must
/// still give the same bits.
pub(crate) fn shuffle_entity_numbers(world: &mut World, seed: u64) {
    let mut random = super::Xorshift64Star::new(seed);
    let mut spawned: Vec<Entity> = (0..SHUFFLED_ENTITIES)
        .map(|_| world.spawn_empty().id())
        .collect();
    for last in (1..spawned.len()).rev() {
        let other = (random.next_unit() * (last + 1) as f64) as usize;
        spawned.swap(last, other);
    }
    for entity in spawned {
        world.despawn(entity);
    }
}

#[derive(Resource)]
struct StateTrace {
    output: PathBuf,
    text: String,
    last_tick: u64,
}

pub(crate) fn install(app: &mut App, output: PathBuf) {
    app.insert_resource(StateTrace {
        output,
        text: String::new(),
        last_tick: 0,
    })
    .add_systems(
        FixedLast,
        record_step
            .after(lunco_time::FixedCycleVerificationSet)
            .run_if(lunco_time::fixed_cycle_integrated),
    );
}

/// The key of a body without the id of its Twin, which every process draws anew.
fn scene_name(key: &str) -> String {
    let mut parts = key.split("twin://");
    let mut name = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        name.push_str("twin:/");
        name.push_str(part.find('/').map_or("", |end| &part[end..]));
    }
    name
}

fn record_step(
    mut trace: ResMut<StateTrace>,
    tick: Res<lunco_core_runtime::SimTick>,
    bodies: Query<(
        &RigidBody,
        Option<&PhysicsOrderKey>,
        &Position,
        &Rotation,
        &LinearVelocity,
        &AngularVelocity,
    )>,
) {
    if tick.0 == trace.last_tick {
        return;
    }
    trace.last_tick = tick.0;
    let mut rows: Vec<(String, u64)> = bodies
        .iter()
        .filter(|(body, ..)| body.is_dynamic())
        .map(|(_, key, position, rotation, linear, angular)| {
            let mut hash = lunco_hash::Fnv1a::new();
            for value in position.to_array() {
                hash.write_u64(value.to_bits());
            }
            for value in rotation.to_array() {
                hash.write_u64(value.to_bits().into());
            }
            for value in linear.to_array().into_iter().chain(angular.to_array()) {
                hash.write_u64(value.to_bits().into());
            }
            (
                key.map_or_else(|| "(no order key)".to_owned(), |key| scene_name(&key.0)),
                hash.finish(),
            )
        })
        .collect();
    rows.sort_unstable();
    let mut all = lunco_hash::Fnv1a::new();
    for (key, hash) in &rows {
        all.write_bytes(key.as_bytes()).write_u64(*hash);
    }
    let _ = writeln!(trace.text, "step {} {:016x}", tick.0, all.finish());
    for (key, hash) in rows {
        let _ = writeln!(trace.text, "  {hash:016x} {key}");
    }
}

/// Write the file of a run that asked for one.
pub(crate) fn write(world: &World) -> Result<(), String> {
    let Some(trace) = world.get_resource::<StateTrace>() else {
        return Ok(());
    };
    lunco_storage::write_file_sync(&trace.output, trace.text.as_bytes())
        .map_err(|error| format!("cannot write {}: {error}", trace.output.display()))?;
    println!("[test] wrote the state trace to {}", trace.output.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_has_one_name_in_every_process() {
        let named = |id: &str| scene_name(&format!("21:twin://{id}/a.usda4:/Car|/Car/Wheel"));
        assert_eq!(named("0f"), named("a7"));
        assert_eq!(named("0f"), "21:twin://a.usda4:/Car|/Car/Wheel");
        assert_eq!(scene_name("|/Car"), "|/Car");
    }

    #[test]
    fn a_seed_gives_new_entities_other_numbers_and_repeats_them() {
        let numbers = |seed: Option<u64>| {
            let mut world = World::new();
            if let Some(seed) = seed {
                shuffle_entity_numbers(&mut world, seed);
            }
            (0..32)
                .map(|_| world.spawn_empty().id().index_u32())
                .collect::<Vec<_>>()
        };
        assert!(numbers(None).is_sorted());
        assert!(!numbers(Some(7)).is_sorted());
        assert_eq!(numbers(Some(7)), numbers(Some(7)));
        assert_ne!(numbers(Some(7)), numbers(Some(8)));
    }
}
