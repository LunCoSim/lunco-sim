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

    fn write(self, model: &mut ModelicaModel) {
        model.model_name = self.model_name;
        model.document = self.document;
        model.session_id = self.session_id;
        model.is_compiled = self.is_compiled;
        model.paused = self.paused;
        model.parameters = self.parameters;
        model.variable_metadata = self.variable_metadata;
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

impl ModelicaRow {
    /// Fold a later row of the same participant into this one.
    fn merge(&mut self, later: ModelicaRow) {
        self.standalone = later.standalone;
        if later.facts.is_some() {
            self.facts = later.facts;
        }
        if later.names.is_some() {
            self.names = later.names;
        }
        self.current_time = later.current_time;
        self.inputs = later.inputs;
        self.values = later.values;
    }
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

/// Rows of participants whose presentation entity is not bound yet.
#[derive(Resource, Default)]
struct PendingModelicaRows(HashMap<GlobalEntityId, ModelicaRow>);

/// A presentation entity the window created for a participant without a
/// prim; it is removed with the participant.
#[derive(Component)]
struct StandaloneModelicaReplica;

fn apply_modelica_rows(world: &mut World, rows: Vec<(GlobalEntityId, Option<ModelicaRow>)>) {
    if !world.contains_resource::<PendingModelicaRows>() {
        world.init_resource::<PendingModelicaRows>();
        world.add_observer(apply_modelica_rows_on_bind);
    }
    for (id, row) in rows {
        let entity = world
            .resource::<lunco_api::ApiEntityRegistry>()
            .resolve(&id)
            .filter(|entity| world.get_entity(*entity).is_ok());
        let Some(row) = row else {
            world.resource_mut::<PendingModelicaRows>().0.remove(&id);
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
        match entity {
            Some(entity) => apply_modelica_row(world, entity, row),
            None if row.standalone => {
                let entity = world.spawn((id, StandaloneModelicaReplica)).id();
                apply_modelica_row(world, entity, row);
            }
            None => {
                let mut pending = world.resource_mut::<PendingModelicaRows>();
                match pending.0.get_mut(&id) {
                    Some(held) => held.merge(row),
                    None => {
                        pending.0.insert(id, row);
                    }
                }
            }
        }
    }
}

fn apply_modelica_row(world: &mut World, entity: Entity, row: ModelicaRow) {
    let mut entity = world.entity_mut(entity);
    match (entity.get_mut::<ModelicaModel>(), row.facts) {
        (Some(mut model), facts) => {
            if let Some(facts) = facts {
                facts.write(&mut model);
            }
            model.current_time = row.current_time;
            model.inputs = row.inputs;
        }
        (None, Some(facts)) => {
            let mut model = ModelicaModel {
                current_time: row.current_time,
                inputs: row.inputs,
                ..default()
            };
            facts.write(&mut model);
            entity.insert(model);
        }
        (None, None) => {
            error!(
                "[presentation] Modelica values arrived for {} before its participant facts",
                entity.id()
            );
            return;
        }
    }
    let result = match row.names {
        Some(names) => ModelicaVariables::from_values(names.into_iter().zip(row.values).collect())
            .map(|variables| {
                entity.insert(variables);
            }),
        None => match entity.get_mut::<ModelicaVariables>() {
            Some(mut variables) => variables.overwrite_in_order(&row.values),
            None => Err("the replica has no variable inventory".to_owned()),
        },
    };
    if let Err(error) = result {
        error!(
            "[presentation] Modelica participant {}: {error}",
            entity.id()
        );
    }
}

/// Apply the row held for an identity when its presentation entity binds.
fn apply_modelica_rows_on_bind(bound: On<Insert<GlobalEntityId>>, mut commands: Commands) {
    let entity = bound.entity;
    commands.queue(move |world: &mut World| {
        let Some(id) = world.get::<GlobalEntityId>(entity).copied() else {
            return;
        };
        let Some(row) = world.resource_mut::<PendingModelicaRows>().0.remove(&id) else {
            return;
        };
        apply_modelica_row(world, entity, row);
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
}
