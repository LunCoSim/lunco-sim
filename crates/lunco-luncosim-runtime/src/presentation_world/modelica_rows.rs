//! Modelica participants presented in the window World.
//!
//! The simulation owns every [`ModelicaModel`] and steps it. The window's
//! workbench panels read a replica on the presentation entity with the same
//! [`GlobalEntityId`]: the participant's facts, its inputs and clock, and its
//! [`ModelicaVariables`]. Variable names cross once per inventory layout;
//! afterwards a row carries the values in inventory order.

use super::{FeedApply, FeedMessage, PresentationFeed, publish_presentation_feed};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use lunco_core::GlobalEntityId;
use lunco_modelica_runtime::{
    ModelicaModel, ModelicaScalarMetadata, ModelicaValueLayout, ModelicaVariables,
};
use lunco_usd_bevy_scene::UsdPrimPath;
use std::collections::BTreeMap;
use std::sync::Arc;

type VariableMetadata = Option<Arc<BTreeMap<String, ModelicaScalarMetadata>>>;

/// A participant's facts that change with its session or its authoring.
#[derive(Clone)]
struct ModelicaRowFacts {
    model_name: String,
    document: lunco_doc::DocumentId,
    session_id: u64,
    is_compiled: bool,
    paused: bool,
    parameters: HashMap<String, f64>,
    variable_metadata: VariableMetadata,
}

impl ModelicaRowFacts {
    fn of(model: &ModelicaModel) -> Self {
        Self {
            model_name: model.model_name.clone(),
            document: model.document,
            session_id: model.session_id,
            is_compiled: model.is_compiled,
            paused: model.paused,
            parameters: model.parameters.clone(),
            variable_metadata: model.variable_metadata.clone(),
        }
    }

    fn same_as(&self, model: &ModelicaModel) -> bool {
        self.model_name == model.model_name
            && self.document == model.document
            && self.session_id == model.session_id
            && self.is_compiled == model.is_compiled
            && self.paused == model.paused
            && self.parameters == model.parameters
            && match (&self.variable_metadata, &model.variable_metadata) {
                (Some(sent), Some(current)) => Arc::ptr_eq(sent, current),
                (None, None) => true,
                _ => false,
            }
    }

    fn write(&self, model: &mut ModelicaModel) {
        model.model_name.clone_from(&self.model_name);
        model.document = self.document;
        model.session_id = self.session_id;
        model.is_compiled = self.is_compiled;
        model.paused = self.paused;
        model.parameters.clone_from(&self.parameters);
        model.variable_metadata.clone_from(&self.variable_metadata);
    }
}

/// One participant's change since the simulation last sent it.
struct ModelicaRow {
    /// The participant has no prim, so the window creates its entity.
    standalone: bool,
    facts: Option<ModelicaRowFacts>,
    /// Variable names in inventory order, when the layout changed.
    names: Option<Vec<String>>,
    current_time: f64,
    inputs: HashMap<String, f64>,
    values: Vec<f64>,
}

/// A participant as the simulation last described it.
struct HeldParticipant {
    facts: ModelicaRowFacts,
    names: Vec<String>,
    current_time: f64,
    inputs: HashMap<String, f64>,
    values: Vec<f64>,
}

/// Which parts of a [`HeldParticipant`] its latest row changed.
#[derive(Clone, Copy)]
struct ChangedParts {
    facts: bool,
    names: bool,
}

/// What the simulation last sent for one participant.
struct SentModelicaRow {
    id: GlobalEntityId,
    facts: ModelicaRowFacts,
    layout: ModelicaValueLayout,
}

/// Present the simulation's Modelica participants in the window World, for
/// the workbench panels that read them.
pub fn mirror_modelica_rows_to_presentation(app: &mut App) {
    app.add_systems(Last, send_modelica_rows.before(publish_presentation_feed));
}

#[allow(clippy::type_complexity)]
fn send_modelica_rows(
    models: Query<(
        Entity,
        &GlobalEntityId,
        Ref<ModelicaModel>,
        Ref<ModelicaVariables>,
        Has<UsdPrimPath>,
    )>,
    mut removed: RemovedComponents<ModelicaModel>,
    mut sent: Local<HashMap<Entity, SentModelicaRow>>,
    mut feed: ResMut<PresentationFeed>,
) {
    let mut rows: Vec<(GlobalEntityId, Option<ModelicaRow>)> = Vec::new();
    for entity in removed.read() {
        if let Some(row) = sent.remove(&entity) {
            rows.push((row.id, None));
        }
    }
    for (entity, id, model, variables, has_prim) in &models {
        if !model.is_changed() && !variables.is_changed() {
            continue;
        }
        let previous = sent.get(&entity).filter(|row| row.id == *id);
        let facts = match previous {
            Some(row) if row.facts.same_as(&model) => None,
            _ => Some(ModelicaRowFacts::of(&model)),
        };
        let layout = variables.layout();
        let names = match previous {
            Some(row) if row.layout == layout => None,
            _ => Some(variables.values().keys().cloned().collect()),
        };
        if let Some(facts) = &facts {
            sent.insert(
                entity,
                SentModelicaRow {
                    id: *id,
                    facts: facts.clone(),
                    layout: layout.clone(),
                },
            );
        } else if names.is_some()
            && let Some(row) = sent.get_mut(&entity)
        {
            row.layout = layout;
        }
        rows.push((
            *id,
            Some(ModelicaRow {
                standalone: !has_prim,
                facts,
                names,
                current_time: model.current_time,
                inputs: model.inputs.clone(),
                values: variables.values().values().copied().collect(),
            }),
        ));
    }
    if rows.is_empty() {
        return;
    }
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| apply_modelica_rows(world, rows),
    ))));
}

/// Every participant the simulation has. Its presentation entity can bind
/// later than its rows arrive, and the window can build that entity again.
#[derive(Resource, Default)]
struct HeldParticipants(HashMap<GlobalEntityId, HeldParticipant>);

/// A presentation entity the window created for a participant without a
/// prim; it is removed with the participant.
#[derive(Component)]
struct StandaloneModelicaReplica;

fn apply_modelica_rows(world: &mut World, rows: Vec<(GlobalEntityId, Option<ModelicaRow>)>) {
    if !world.contains_resource::<HeldParticipants>() {
        world.init_resource::<HeldParticipants>();
        world.add_observer(apply_modelica_rows_on_bind);
    }
    for (id, row) in rows {
        let entity = world
            .resource::<lunco_api::ApiEntityRegistry>()
            .resolve(&id)
            .filter(|entity| world.get_entity(*entity).is_ok());
        let Some(row) = row else {
            world.resource_mut::<HeldParticipants>().0.remove(&id);
            let Some(entity) = entity else {
                continue;
            };
            if world.get::<StandaloneModelicaReplica>(entity).is_some() {
                world.despawn(entity);
            } else {
                world
                    .entity_mut(entity)
                    .remove::<(ModelicaModel, ModelicaVariables)>();
            }
            continue;
        };
        let standalone = row.standalone;
        let changed = ChangedParts {
            facts: row.facts.is_some(),
            names: row.names.is_some(),
        };
        if let Err(error) = hold_participant(world, id, row) {
            error!("[presentation] Modelica participant {id:?}: {error}");
            continue;
        }
        let entity = match entity {
            Some(entity) => entity,
            None if standalone => world.spawn((id, StandaloneModelicaReplica)).id(),
            None => continue,
        };
        present_participant(world, entity, id, changed);
    }
}

/// Fold a row into what the window holds for its participant.
fn hold_participant(
    world: &mut World,
    id: GlobalEntityId,
    row: ModelicaRow,
) -> Result<(), &'static str> {
    let mut participants = world.resource_mut::<HeldParticipants>();
    if let Some(held) = participants.0.get_mut(&id) {
        if let Some(facts) = row.facts {
            held.facts = facts;
        }
        if let Some(names) = row.names {
            held.names = names;
        }
        held.current_time = row.current_time;
        held.inputs = row.inputs;
        held.values = row.values;
        return Ok(());
    }
    let (Some(facts), Some(names)) = (row.facts, row.names) else {
        return Err("its first row describes no facts and variables");
    };
    participants.0.insert(
        id,
        HeldParticipant {
            facts,
            names,
            current_time: row.current_time,
            inputs: row.inputs,
            values: row.values,
        },
    );
    Ok(())
}

/// Bring `entity` up to date with the participant held for `id`: what changed,
/// and everything on an entity that has no replica yet.
fn present_participant(
    world: &mut World,
    entity: Entity,
    id: GlobalEntityId,
    changed: ChangedParts,
) {
    let mut inserted = None;
    let mut variables = None;
    let result = world.resource_scope(|world, participants: Mut<HeldParticipants>| {
        let Some(held) = participants.0.get(&id) else {
            return Ok(());
        };
        let mut entity = world.entity_mut(entity);
        match entity.get_mut::<ModelicaModel>() {
            Some(mut model) => {
                if changed.facts {
                    held.facts.write(&mut model);
                }
                model.current_time = held.current_time;
                model.inputs.clone_from(&held.inputs);
            }
            None => {
                let mut model = ModelicaModel {
                    current_time: held.current_time,
                    inputs: held.inputs.clone(),
                    ..default()
                };
                held.facts.write(&mut model);
                inserted = Some(model);
            }
        }
        match entity.get_mut::<ModelicaVariables>() {
            Some(mut current) if !changed.names => current.overwrite_in_order(&held.values),
            _ => ModelicaVariables::from_values(
                held.names
                    .iter()
                    .cloned()
                    .zip(held.values.iter().copied())
                    .collect(),
            )
            .map(|built| variables = Some(built)),
        }
    });
    let mut entity = world.entity_mut(entity);
    if let Some(model) = inserted {
        entity.insert(model);
    }
    if let Some(variables) = variables {
        entity.insert(variables);
    }
    if let Err(error) = result {
        error!("[presentation] Modelica participant {id:?}: {error}");
    }
}

/// Present the participant held for an identity on the entity it binds to.
fn apply_modelica_rows_on_bind(bound: On<Insert<GlobalEntityId>>, mut commands: Commands) {
    let entity = bound.entity;
    commands.queue(move |world: &mut World| {
        let Some(id) = world.get::<GlobalEntityId>(entity).copied() else {
            return;
        };
        let all = ChangedParts {
            facts: true,
            names: true,
        };
        present_participant(world, entity, id, all);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::Receiver;

    /// A simulation App that mirrors its participants and a window App
    /// that indexes identities and applies what the feed carries.
    fn mirror() -> (App, App, Receiver<FeedMessage>) {
        let (end, link) = super::super::presentation_channel();
        let mut simulation = App::new();
        simulation
            .insert_resource(end.feed)
            .add_systems(Update, send_modelica_rows);
        let mut window = App::new();
        window.add_plugins(lunco_api::ApiEntityRegistryPlugin);
        (simulation, window, link.receiver)
    }

    fn publish(simulation: &mut App, window: &mut App, receiver: &Receiver<FeedMessage>) {
        simulation.update();
        let world = window.world_mut();
        while let Ok(message) = receiver.try_recv() {
            if let FeedMessage::Apply(apply) = message {
                (apply.0)(world);
            }
        }
        world.flush();
    }

    fn values(names: &[(&str, f64)]) -> ModelicaVariables {
        ModelicaVariables::from_values(
            names
                .iter()
                .map(|(name, value)| ((*name).to_owned(), *value))
                .collect(),
        )
        .unwrap()
    }

    fn resolve(window: &App, id: GlobalEntityId) -> Option<Entity> {
        window
            .world()
            .resource::<lunco_api::ApiEntityRegistry>()
            .resolve(&id)
    }

    #[test]
    fn a_standalone_participant_is_presented_stepped_and_retired() {
        let (mut simulation, mut window, receiver) = mirror();
        let id = GlobalEntityId::from_raw(7);
        let participant = simulation
            .world_mut()
            .spawn((
                id,
                ModelicaModel {
                    model_name: "Tank".into(),
                    current_time: 0.5,
                    ..default()
                },
                values(&[("level", 1.0), ("flow", 2.0)]),
            ))
            .id();
        publish(&mut simulation, &mut window, &receiver);
        let entity = resolve(&window, id).expect("the window presents the participant");
        let model = window.world().get::<ModelicaModel>(entity).unwrap();
        assert_eq!(model.model_name, "Tank");
        assert_eq!(model.current_time, 0.5);
        let shown: Vec<_> = window
            .world()
            .get::<ModelicaVariables>(entity)
            .unwrap()
            .values()
            .iter()
            .map(|(name, value)| (name.clone(), *value))
            .collect();
        assert_eq!(shown, [("level".to_owned(), 1.0), ("flow".to_owned(), 2.0)]);

        // A step keeps the layout: the clock and values cross in order.
        {
            let mut entity = simulation.world_mut().entity_mut(participant);
            entity.get_mut::<ModelicaModel>().unwrap().current_time = 1.0;
            entity
                .get_mut::<ModelicaVariables>()
                .unwrap()
                .overwrite_in_order(&[3.0, 4.0])
                .unwrap();
        }
        publish(&mut simulation, &mut window, &receiver);
        let variables = window.world().get::<ModelicaVariables>(entity).unwrap();
        assert_eq!(variables.values()["level"], 3.0);
        assert_eq!(variables.values()["flow"], 4.0);
        assert_eq!(
            window
                .world()
                .get::<ModelicaModel>(entity)
                .unwrap()
                .current_time,
            1.0
        );

        simulation.world_mut().despawn(participant);
        publish(&mut simulation, &mut window, &receiver);
        assert!(window.world().get_entity(entity).is_err());
    }

    #[test]
    fn a_prim_participant_waits_for_its_presentation_entity() {
        let (mut simulation, mut window, receiver) = mirror();
        let id = GlobalEntityId::from_raw(9);
        simulation.world_mut().spawn((
            id,
            UsdPrimPath {
                stage_handle: Handle::default(),
                path: "/Rover/Power".into(),
            },
            ModelicaModel {
                model_name: "Battery".into(),
                ..default()
            },
            values(&[("soc", 0.9)]),
        ));
        publish(&mut simulation, &mut window, &receiver);
        assert!(
            resolve(&window, id).is_none(),
            "the window creates no entity for a prim participant"
        );

        let entity = window.world_mut().spawn(id).id();
        window.world_mut().flush();
        assert_eq!(
            window
                .world()
                .get::<ModelicaModel>(entity)
                .unwrap()
                .model_name,
            "Battery"
        );
        assert_eq!(
            window
                .world()
                .get::<ModelicaVariables>(entity)
                .unwrap()
                .values()["soc"],
            0.9
        );
    }

    #[test]
    fn a_rebuilt_presentation_entity_has_the_whole_participant_again() {
        let (mut simulation, mut window, receiver) = mirror();
        let id = GlobalEntityId::from_raw(9);
        let participant = simulation
            .world_mut()
            .spawn((
                id,
                UsdPrimPath {
                    stage_handle: Handle::default(),
                    path: "/Rover/Power".into(),
                },
                ModelicaModel {
                    model_name: "Battery".into(),
                    ..default()
                },
                values(&[("soc", 0.9)]),
            ))
            .id();
        let step = |simulation: &mut App, time: f64, soc: f64| {
            let mut entity = simulation.world_mut().entity_mut(participant);
            entity.get_mut::<ModelicaModel>().unwrap().current_time = time;
            entity
                .get_mut::<ModelicaVariables>()
                .unwrap()
                .overwrite_in_order(&[soc])
                .unwrap();
        };
        let shown = |window: &App, entity: Entity| {
            let model = window.world().get::<ModelicaModel>(entity).unwrap();
            let variables = window.world().get::<ModelicaVariables>(entity).unwrap();
            (
                model.model_name.clone(),
                model.current_time,
                variables.values()["soc"],
            )
        };
        let first = window.world_mut().spawn(id).id();
        window.world_mut().flush();
        publish(&mut simulation, &mut window, &receiver);
        step(&mut simulation, 1.0, 0.8);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(shown(&window, first), ("Battery".to_owned(), 1.0, 0.8));

        // The simulation sends nothing for the window's own rebuild.
        window.world_mut().despawn(first);
        let rebuilt = window.world_mut().spawn(id).id();
        window.world_mut().flush();
        assert_eq!(shown(&window, rebuilt), ("Battery".to_owned(), 1.0, 0.8));

        step(&mut simulation, 2.0, 0.7);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(shown(&window, rebuilt), ("Battery".to_owned(), 2.0, 0.7));

        // A participant the simulation retired does not come back.
        simulation.world_mut().despawn(participant);
        publish(&mut simulation, &mut window, &receiver);
        window.world_mut().despawn(rebuilt);
        let later = window.world_mut().spawn(id).id();
        window.world_mut().flush();
        assert!(window.world().get::<ModelicaModel>(later).is_none());
    }
}
