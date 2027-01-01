//! Modelica participants presented in the window World.
//!
//! The simulation owns every [`ModelicaModel`] and steps it. The window's
//! workbench panels read a replica on the presentation entity with the same
//! [`GlobalEntityId`]: the participant's facts, its inputs and clock, and its
//! [`ModelicaVariables`]. Names cross once per inventory layout; afterwards a
//! row carries the values in inventory order. A participant that neither
//! advanced nor changed sends no row.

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
    /// Input names in the order of `inputs`, when they changed.
    input_names: Option<Vec<String>>,
    inputs: Vec<f64>,
    values: Vec<f64>,
}

/// A participant as the simulation last described it.
struct HeldParticipant {
    facts: ModelicaRowFacts,
    names: Vec<String>,
    current_time: f64,
    input_names: Vec<String>,
    inputs: Vec<f64>,
    values: Vec<f64>,
}

impl HeldParticipant {
    fn write_inputs(&self, inputs: &mut HashMap<String, f64>, renamed: bool) {
        if renamed {
            inputs.clear();
        }
        for (name, value) in self.input_names.iter().zip(&self.inputs) {
            match inputs.get_mut(name) {
                Some(input) => *input = *value,
                None => {
                    inputs.insert(name.clone(), *value);
                }
            }
        }
    }
}

/// Which parts of a [`HeldParticipant`] its latest row changed.
#[derive(Clone, Copy)]
struct ChangedParts {
    facts: bool,
    names: bool,
    input_names: bool,
}

/// What the simulation last sent for one participant.
struct SentModelicaRow {
    id: GlobalEntityId,
    facts: ModelicaRowFacts,
    layout: ModelicaValueLayout,
    current_time: f64,
    input_names: Vec<String>,
    inputs: Vec<f64>,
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
        let previous = sent.remove(&entity).filter(|row| row.id == *id);
        let layout = variables.layout();
        let inputs: Vec<f64> = model.inputs.values().copied().collect();
        let (facts, names, input_names, sent_row) = match previous {
            Some(mut row) => {
                let facts = (!row.facts.same_as(&model)).then(|| ModelicaRowFacts::of(&model));
                let renamed = row.layout != layout;
                let input_names = (!row.input_names.iter().eq(model.inputs.keys()))
                    .then(|| model.inputs.keys().cloned().collect::<Vec<_>>());
                // The inputs of a running participant go along with its next result.
                let advanced = row.current_time.to_bits() != model.current_time.to_bits()
                    || variables.is_changed()
                    || model.paused && row.inputs != inputs;
                if facts.is_none() && !renamed && input_names.is_none() && !advanced {
                    sent.insert(entity, row);
                    continue;
                }
                if let Some(facts) = &facts {
                    row.facts = facts.clone();
                }
                if let Some(names) = &input_names {
                    row.input_names.clone_from(names);
                }
                let names = renamed.then(|| variables.values().keys().cloned().collect());
                row.layout = layout;
                row.current_time = model.current_time;
                row.inputs.clone_from(&inputs);
                (facts, names, input_names, row)
            }
            None => {
                let facts = ModelicaRowFacts::of(&model);
                let input_names: Vec<_> = model.inputs.keys().cloned().collect();
                let row = SentModelicaRow {
                    id: *id,
                    facts: facts.clone(),
                    layout,
                    current_time: model.current_time,
                    input_names: input_names.clone(),
                    inputs: inputs.clone(),
                };
                let names = variables.values().keys().cloned().collect();
                (Some(facts), Some(names), Some(input_names), row)
            }
        };
        sent.insert(entity, sent_row);
        rows.push((
            *id,
            Some(ModelicaRow {
                standalone: !has_prim,
                facts,
                names,
                current_time: model.current_time,
                input_names,
                inputs,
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
            .resource::<lunco_core::GlobalEntityIndex>()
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
            input_names: row.input_names.is_some(),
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
        if let Some(names) = row.input_names {
            held.input_names = names;
        }
        held.current_time = row.current_time;
        held.inputs = row.inputs;
        held.values = row.values;
        return Ok(());
    }
    let (Some(facts), Some(names), Some(input_names)) = (row.facts, row.names, row.input_names)
    else {
        return Err("its first row describes no facts and variables");
    };
    participants.0.insert(
        id,
        HeldParticipant {
            facts,
            names,
            current_time: row.current_time,
            input_names,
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
                held.write_inputs(&mut model.inputs, changed.input_names);
            }
            None => {
                let mut model = ModelicaModel {
                    current_time: held.current_time,
                    ..default()
                };
                held.write_inputs(&mut model.inputs, true);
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
            input_names: true,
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
        window.init_resource::<lunco_core::GlobalEntityIndex>();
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
            .resource::<lunco_core::GlobalEntityIndex>()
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
    fn inputs_cross_with_the_next_result_and_an_unchanged_participant_sends_nothing() {
        let (mut simulation, mut window, receiver) = mirror();
        let id = GlobalEntityId::from_raw(7);
        let mut model = ModelicaModel::default();
        model.inputs.insert("valve".into(), 0.25);
        let participant = simulation
            .world_mut()
            .spawn((id, model, values(&[("level", 1.0)])))
            .id();
        publish(&mut simulation, &mut window, &receiver);
        let entity = resolve(&window, id).unwrap();
        let shown = |window: &App| {
            let model = window.world().get::<ModelicaModel>(entity).unwrap();
            let mut inputs: Vec<_> = model.inputs.clone().into_iter().collect();
            inputs.sort_by(|a, b| a.0.cmp(&b.0));
            inputs
        };
        assert_eq!(shown(&window), [("valve".to_owned(), 0.25)]);

        // The simulation touches its model in every step.
        simulation
            .world_mut()
            .get_mut::<ModelicaModel>(participant)
            .unwrap()
            .set_changed();
        simulation.update();
        assert!(receiver.is_empty());

        let write = |simulation: &mut App, name: &str, value: f64, time: f64| {
            let mut model = simulation
                .world_mut()
                .get_mut::<ModelicaModel>(participant)
                .unwrap();
            model.inputs.insert(name.into(), value);
            model.current_time = time;
        };
        write(&mut simulation, "valve", 0.5, 0.0);
        simulation.update();
        assert!(receiver.is_empty(), "the model has no result yet");
        write(&mut simulation, "valve", 0.75, 1.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(shown(&window), [("valve".to_owned(), 0.75)]);

        // A paused model has no next result: its inputs cross alone.
        simulation
            .world_mut()
            .get_mut::<ModelicaModel>(participant)
            .unwrap()
            .paused = true;
        publish(&mut simulation, &mut window, &receiver);
        write(&mut simulation, "pump", 1.0, 1.0);
        publish(&mut simulation, &mut window, &receiver);
        let both = [("pump".to_owned(), 1.0), ("valve".to_owned(), 0.75)];
        assert_eq!(shown(&window), both);
        write(&mut simulation, "valve", 0.1, 1.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(shown(&window)[1].1, 0.1);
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
