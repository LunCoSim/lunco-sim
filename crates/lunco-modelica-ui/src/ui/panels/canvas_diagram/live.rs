//! The values the diagram shows: those of the running model, or else of the
//! latest shown run.

use std::collections::HashMap;

use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_experiments::ExperimentRegistry;
use lunco_modelica_runtime::{ModelicaModel, ModelicaVariables};

use crate::ui::core_observers::PlaybackEntities;
use crate::ui::document_context::ModelicaDocuments;

/// The value of an input while the model runs, and what it may be set to.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Input {
    pub name: String,
    pub value: f64,
    pub declared: Option<(f64, f64)>,
}

#[derive(Default)]
pub(super) struct Live {
    /// By path from the shown class.
    pub values: HashMap<String, f64>,
    pub inputs: Vec<Input>,
    /// Whether time passes in the simulation.
    pub running: bool,
}

/// Also give the values of `instance` the names they have inside its class.
fn enter_instance(values: &mut HashMap<String, f64>, instance: Option<&str>) {
    let Some(instance) = instance.filter(|name| !name.is_empty()) else {
        return;
    };
    let prefix = format!("{instance}.");
    let inside = values.iter().filter_map(|(name, value)| {
        let name = name.strip_prefix(&prefix)?;
        Some((name.to_owned(), *value))
    });
    let inside: Vec<_> = inside.collect();
    values.extend(inside);
}

pub(super) fn read(world: &World, doc: DocumentId, instance: Option<&str>) -> Live {
    let simulator = world.resource::<ModelicaDocuments>().simulator_for(doc);
    let model = simulator.and_then(|entity| {
        let model = world.get::<ModelicaModel>(entity)?;
        let variables = world.get::<ModelicaVariables>(entity);
        if variables.is_none() {
            warn_once!("the model on {entity:?} has no variables to show in its diagram");
        }
        Some((model, variables?))
    });
    let Some((model, variables)) = model else {
        return Live {
            values: values_of_run(world, doc).unwrap_or_default(),
            ..default()
        };
    };
    let parameters = model.parameters.iter();
    let known = parameters.chain(&model.inputs);
    let mut values: HashMap<String, f64> = known
        .map(|(name, value)| (name.to_string(), *value))
        .collect();
    let computed = variables.values().into_iter();
    values.extend(computed.map(|(name, value)| (name.to_string(), *value)));
    enter_instance(&mut values, instance);
    values.insert("time".to_owned(), model.current_time);
    let mut inputs: Vec<_> = model
        .inputs
        .iter()
        .map(|(name, value)| {
            let facts = model.variable_metadata.as_ref();
            let facts = facts.and_then(|facts| facts.get(name));
            let limits = facts.and_then(|facts| facts.minimum.zip(facts.maximum));
            Input {
                name: name.to_string(),
                value: *value,
                declared: limits.filter(|(low, high)| high > low),
            }
        })
        .collect();
    inputs.sort_by(|a, b| a.name.cmp(&b.name));
    Live {
        values,
        inputs,
        running: !model.paused,
    }
}

/// The values of the latest run the active graph shows, at the time its cursor
/// is on or else at the end.
fn values_of_run(world: &World, doc: DocumentId) -> Option<HashMap<String, f64>> {
    let twin = lunco_modelica_core::sim_target::twin_id_for_doc(doc);
    let graph = world
        .get_resource::<lunco_experiments_ui::ActivePlot>()
        .copied()
        .unwrap_or_default()
        .or_default(crate::ui::viz::DEFAULT_MODELICA_GRAPH);
    let graphs = world.get_resource::<lunco_experiments_ui::PlotPanelStates>();
    // A graph that has not shown this document yet hides none of its runs.
    let chosen = graphs
        .and_then(|graphs| graphs.get(graph))
        .filter(|graph| graph.last_twin.as_ref() == Some(&twin) && graph.auto_show_attempted)
        .map(|graph| &graph.visible_experiments);
    let runs = world
        .get_resource::<ExperimentRegistry>()?
        .list_for_twin(&twin);
    let run = runs.iter().rev().find(|run| {
        run.result.is_some()
            && crate::ui::doc_pin::run_is_in_active_scope(world, run.id)
            && chosen.is_none_or(|chosen| chosen.contains(&run.id))
    })?;
    let result = run.result.as_ref()?;
    let last = result.times.len().checked_sub(1)?;
    let cursor = graphs.and_then(|graphs| graphs.scrub(graph));
    let index = cursor.map_or(last, |time| nearest(&result.times, time));
    let mut values: HashMap<_, _> = result
        .series
        .iter()
        .filter_map(|(name, samples)| {
            let value = samples.get(index).filter(|value| value.is_finite())?;
            Some((name.clone(), *value))
        })
        .collect();
    values.insert("time".to_owned(), result.times[index]);
    Some(values)
}

fn nearest(times: &[f64], time: f64) -> usize {
    let distance = |index: &usize| (times[*index] - time).abs();
    (0..times.len())
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        .unwrap_or_default()
}

/// The entity whose signals belong to a document: the running model, or else
/// the player of its runs.
pub(super) fn signals_of(world: &World, doc: DocumentId) -> Option<Entity> {
    let documents = world.resource::<ModelicaDocuments>();
    // Several models may run one document; always the same one is shown.
    let live = documents
        .iter_doc_for_entity()
        .filter(|(_, of)| *of == doc)
        .map(|(entity, _)| entity)
        .min_by_key(|entity| entity.to_bits());
    let players = world.get_resource::<PlaybackEntities>();
    live.or_else(|| players?.0.get(&doc).copied())
}

/// The signals of a document that change during a run, by name.
pub(super) fn varying_signals(world: &World, doc: DocumentId) -> Vec<(Entity, String)> {
    let Some(entity) = signals_of(world, doc) else {
        return Vec::new();
    };
    let Some(registry) = world.get_resource::<lunco_viz::SignalRegistry>() else {
        return Vec::new();
    };
    let model = world.get::<ModelicaModel>(entity);
    let fixed = |path: &str| {
        model.is_some_and(|model| {
            model.parameters.contains_key(path) || model.inputs.contains_key(path)
        })
    };
    let signals = registry.iter_scalar().map(|(signal, _)| signal);
    let signals = signals.filter(|signal| signal.entity == entity && !fixed(&signal.path));
    let mut signals: Vec<_> = signals
        .map(|signal| (entity, signal.path.clone()))
        .collect();
    signals.sort_by(|a, b| a.1.cmp(&b.1));
    signals
}

/// The range of the control of an input. Without a declared one it only grows,
/// and only when something else sets the value outside it: a range that followed
/// the control would run away from the hand that holds it.
pub(super) fn range(input: &Input, known: Option<(f64, f64)>) -> (f64, f64) {
    if let Some(declared) = input.declared {
        return declared;
    }
    let far = input.value.abs().max(1.0) * 2.0;
    let (low, high) = known.unwrap_or(if input.value < 0.0 {
        (-far, far)
    } else {
        (0.0, far)
    });
    (
        if input.value < low { -far } else { low },
        if input.value > high { far } else { high },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_class_inside_the_model_sees_its_own_names() {
        let values = [("tank.level", 2.0), ("level", 9.0), ("tanker.level", 5.0)];
        let mut values: HashMap<_, _> = values
            .map(|(name, value)| (name.to_owned(), value))
            .into_iter()
            .collect();
        enter_instance(&mut values, Some("tank"));
        assert_eq!(values["level"], 2.0);
        assert_eq!(values["tanker.level"], 5.0);
    }

    #[test]
    fn the_range_of_a_control_does_not_follow_the_control() {
        let mut input = Input {
            name: "valve.opening".to_owned(),
            value: 3.0,
            declared: None,
        };
        let start = range(&input, None);
        assert_eq!(start, (0.0, 6.0));
        input.value = 6.0;
        assert_eq!(range(&input, Some(start)), start);
        input.value = 10.0;
        assert_eq!(range(&input, Some(start)), (0.0, 20.0));
        input.declared = Some((0.0, 1.0));
        assert_eq!(range(&input, Some(start)), (0.0, 1.0));
    }
}
