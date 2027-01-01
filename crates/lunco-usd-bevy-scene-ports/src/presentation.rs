//! What the ports drove, and how the window draws it.
//!
//! The ports write the simulation's own components. The window is another World:
//! it receives the latest [`DrivenSceneProperties`] of each entity, keeps those
//! of ticks it does not present yet, and draws the state between the two ticks
//! around the drawn moment. A rope so ends at the platform that the physics
//! snapshot places for the same moment.

use std::collections::VecDeque;

use bevy::light::{PointLight, SpotLight};
use bevy::prelude::*;
use lunco_core_runtime::SimTick;
use lunco_time::{SimulationPresentationTime, SimulationPresentationTimeSet};

use crate::ScenePropertySlot;

/// Slots with one value of their own; a turn is kept as an attitude.
const VALUES: usize = ScenePropertySlot::ScaleZ as usize + 1;

/// The properties of an entity that its input ports have set.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct DrivenSceneProperties {
    /// Simulation tick of the latest write.
    tick: u64,
    values: [Option<f32>; VALUES],
    turn: Option<Turn>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Turn {
    /// The attitude it turns from.
    from: Quat,
    /// Angles about the own x, y and z axis, radians.
    angles: [f64; 3],
    /// The attitude it turned to.
    to: Quat,
}

impl DrivenSceneProperties {
    pub(crate) fn turned(&self, axis: usize) -> f64 {
        self.turn.map_or(0.0, |turn| turn.angles[axis])
    }
}

/// Change the record of `entity`. An equal record stays unchanged.
fn update(world: &mut World, entity: Entity, change: impl FnOnce(&mut DrivenSceneProperties)) {
    let tick = world.get_resource::<SimTick>().map_or(0, |tick| tick.0);
    let mut entity = world.entity_mut(entity);
    let old = entity.get::<DrivenSceneProperties>();
    let mut new = old.cloned().unwrap_or_default();
    change(&mut new);
    if old == Some(&new) {
        return;
    }
    new.tick = tick;
    match entity.get_mut::<DrivenSceneProperties>() {
        Some(mut driven) => *driven = new,
        None => {
            entity.insert(new);
        }
    }
}

pub(crate) fn record(world: &mut World, entity: Entity, slot: usize, value: f32) {
    update(world, entity, |driven| driven.values[slot] = Some(value));
}

/// Turn the entity to `angle` about its own `axis`.
pub(crate) fn turn(world: &mut World, entity: Entity, axis: usize, angle: f64) {
    let rotation = world
        .get::<Transform>(entity)
        .expect("prepared turn input keeps its transform through commit")
        .rotation;
    let mut turn = world
        .get::<DrivenSceneProperties>(entity)
        .and_then(|driven| driven.turn)
        .unwrap_or(Turn {
            from: rotation,
            angles: [0.0; 3],
            to: rotation,
        });
    // Another owner has placed it since: that is what it turns from now.
    if turn.to != rotation {
        turn.from = rotation;
    }
    turn.angles[axis] = angle;
    let about = |axis: Vec3, angle: f64| {
        let half = 0.5 * angle;
        // The rendered attitude is a native `f32` quaternion.
        Quat::from_vec4((axis * libm::sin(half) as f32).extend(libm::cos(half) as f32))
    };
    turn.to = (turn.from
        * about(Vec3::X, turn.angles[0])
        * about(Vec3::Y, turn.angles[1])
        * about(Vec3::Z, turn.angles[2]))
    .normalize();
    if turn.to != rotation
        && let Some(mut transform) = world.get_mut::<Transform>(entity)
    {
        transform.rotation = turn.to;
    }
    update(world, entity, |driven| driven.turn = Some(turn));
}

/// The received states of one entity of the window, oldest first.
#[derive(Component, Debug, Default)]
pub struct ArrivingSceneProperties {
    states: VecDeque<DrivenSceneProperties>,
    /// The latest state is drawn, and nothing changes until the next arrives.
    at_rest: bool,
}

impl ArrivingSceneProperties {
    /// Take the next state of a presentation entity, or drop all when `None`.
    pub fn receive(entity: &mut EntityWorldMut, state: Option<DrivenSceneProperties>) {
        let Some(state) = state else {
            entity.remove::<Self>();
            return;
        };
        if !entity.contains::<Self>() {
            entity.insert(Self::default());
        }
        if let Some(mut arriving) = entity.get_mut::<Self>() {
            arriving.states.push_back(state);
            arriving.at_rest = false;
        }
    }

    /// The states that the drawn moment, within the step to `tick`, lies between.
    fn around(&mut self, tick: u64) -> Option<(&DrivenSceneProperties, &DrivenSceneProperties)> {
        while self.states.get(1).is_some_and(|next| next.tick < tick) {
            self.states.pop_front();
        }
        let end = self.states.iter().rev().find(|state| state.tick <= tick)?;
        let first = self.states.front()?;
        Some((if first.tick < tick { first } else { end }, end))
    }
}

/// Draws the driven scene properties in a presentation World.
pub struct ScenePropertyPresentationPlugin;

impl Plugin for ScenePropertyPresentationPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            RunFixedMainLoop,
            draw_driven_properties
                .in_set(RunFixedMainLoopSystems::AfterFixedMainLoop)
                .after(SimulationPresentationTimeSet),
        );
    }
}

fn draw_driven_properties(
    tick: Res<SimTick>,
    moment: Res<SimulationPresentationTime>,
    mut entities: Query<(
        &mut ArrivingSceneProperties,
        Option<&mut Transform>,
        Option<&mut PointLight>,
        Option<&mut SpotLight>,
    )>,
) {
    let phase = moment.interpolation.clamp(0.0, 1.0) as f32;
    for (mut arriving, mut transform, mut point, mut spot) in &mut entities {
        let arriving = arriving.bypass_change_detection();
        if arriving.at_rest {
            continue;
        }
        let only = arriving.states.len() == 1;
        let Some((start, end)) = arriving.around(tick.0) else {
            continue;
        };
        let at = |slot: ScenePropertySlot| {
            let end = end.values[slot as usize]?;
            Some(start.values[slot as usize].map_or(end, |start| start + (end - start) * phase))
        };
        if let Some(transform) = &mut transform {
            use ScenePropertySlot as Slot;
            let mut next = **transform;
            for (value, slot) in [
                (&mut next.translation.x, Slot::TranslationX),
                (&mut next.translation.y, Slot::TranslationY),
                (&mut next.translation.z, Slot::TranslationZ),
                (&mut next.scale.x, Slot::ScaleX),
                (&mut next.scale.y, Slot::ScaleY),
                (&mut next.scale.z, Slot::ScaleZ),
            ] {
                if let Some(driven) = at(slot) {
                    *value = driven;
                }
            }
            if let Some(end) = end.turn {
                next.rotation = start
                    .turn
                    .map_or(end.to, |start| start.to.slerp(end.to, phase));
            }
            transform.set_if_neq(next);
        }
        let mut lit = true;
        macro_rules! light {
            ($light:expr) => {
                if let Some(light) = $light {
                    let light = &mut **light;
                    draw_light(
                        &mut light.intensity,
                        &mut light.radius,
                        &mut light.color,
                        at,
                    );
                    true
                } else {
                    false
                }
            };
        }
        if end.values[..=ScenePropertySlot::LightColorB as usize]
            .iter()
            .any(Option::is_some)
        {
            lit = light!(&mut point) || light!(&mut spot);
        }
        // A light component that is still to come needs the values then.
        arriving.at_rest = only && lit;
    }
}

fn draw_light(
    intensity: &mut f32,
    radius: &mut f32,
    color: &mut Color,
    at: impl Fn(ScenePropertySlot) -> Option<f32>,
) {
    use ScenePropertySlot as Slot;
    if let Some(value) = at(Slot::LightIntensity) {
        *intensity = value;
    }
    if let Some(value) = at(Slot::LightRadius) {
        *radius = value;
    }
    let rgb = [Slot::LightColorR, Slot::LightColorG, Slot::LightColorB].map(at);
    if rgb.iter().any(Option::is_some) {
        let mut linear = color.to_linear();
        let [red, green, blue] = rgb;
        linear.red = red.unwrap_or(linear.red);
        linear.green = green.unwrap_or(linear.green);
        linear.blue = blue.unwrap_or(linear.blue);
        *color = Color::LinearRgba(linear);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn driven(tick: u64, scale_y: f32, turn: f32) -> DrivenSceneProperties {
        let mut driven = DrivenSceneProperties { tick, ..default() };
        driven.values[ScenePropertySlot::ScaleY as usize] = Some(scale_y);
        driven.turn = Some(Turn {
            from: Quat::IDENTITY,
            angles: [0.0; 3],
            to: Quat::from_rotation_z(turn),
        });
        driven
    }

    /// The window draws the state of the drawn moment: not a later one that has
    /// arrived already, and the latest one for as long as no other arrives.
    #[test]
    fn a_driven_part_is_drawn_between_its_ticks() {
        let mut app = App::new();
        app.init_resource::<SimTick>()
            .init_resource::<SimulationPresentationTime>();
        let part = app.world_mut().spawn(Transform::default()).id();
        for state in [
            driven(10, 2.0, 0.0),
            driven(11, 4.0, 0.2),
            driven(14, 5.0, 0.4),
        ] {
            ArrivingSceneProperties::receive(&mut app.world_mut().entity_mut(part), Some(state));
        }
        let draw = app.world_mut().register_system(draw_driven_properties);
        for (tick, phase, scale, turn) in [
            (9, 0.5, 1.0, 0.0),
            (10, 0.5, 2.0, 0.0),
            (11, 0.25, 2.5, 0.05),
            (11, 1.0, 4.0, 0.2),
            (13, 0.5, 4.0, 0.2),
            (14, 0.5, 4.5, 0.3),
            (15, 0.5, 5.0, 0.4),
            (900, 0.5, 5.0, 0.4),
        ] {
            let world = app.world_mut();
            world.resource_mut::<SimTick>().0 = tick;
            world
                .resource_mut::<SimulationPresentationTime>()
                .interpolation = phase;
            world.run_system(draw).unwrap();
            let drawn = world.get::<Transform>(part).unwrap();
            assert!(
                (drawn.scale.y - scale).abs() < 1.0e-5
                    && drawn.rotation.angle_between(Quat::from_rotation_z(turn)) < 1.0e-3,
                "step to {tick}, {phase}: {drawn:?}"
            );
        }
        let arriving = app.world().get::<ArrivingSceneProperties>(part).unwrap();
        assert!(arriving.at_rest && arriving.states.len() == 1);
    }

    /// Values that precede the window's light are drawn once it is there.
    #[test]
    fn a_later_light_takes_the_driven_values() {
        let mut app = App::new();
        app.init_resource::<SimTick>()
            .init_resource::<SimulationPresentationTime>();
        let lamp = app.world_mut().spawn(Transform::default()).id();
        let mut state = DrivenSceneProperties::default();
        state.values[ScenePropertySlot::LightIntensity as usize] = Some(700.0);
        ArrivingSceneProperties::receive(&mut app.world_mut().entity_mut(lamp), Some(state));
        let draw = app.world_mut().register_system(draw_driven_properties);
        app.world_mut().run_system(draw).unwrap();
        app.world_mut()
            .entity_mut(lamp)
            .insert(PointLight::default());
        app.world_mut().run_system(draw).unwrap();
        assert_eq!(
            app.world().get::<PointLight>(lamp).unwrap().intensity,
            700.0
        );
    }
}
