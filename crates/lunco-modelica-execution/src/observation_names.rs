//! Observation names cross the worker wire once per model.
//!
//! A live model publishes the same variables after every step. The worker sends
//! their names with the first observation and whenever they change; every other
//! message holds the values alone, in the order of the names sent last.

use std::collections::HashMap;

use bevy::prelude::Entity;
use lunco_modelica_runtime::ModelicaWorkerResponse;
use rumoca_core::VarName;
use serde::{Deserialize, Serialize};

/// The observation of one participant result.
#[derive(Debug, Serialize, Deserialize)]
pub struct WireObservation {
    /// Present when the names differ from the ones this worker sent last.
    names: Option<Vec<VarName>>,
    values: Vec<f64>,
}

/// The names one worker has sent, by model.
#[derive(Default)]
pub struct SentNames(HashMap<Entity, Vec<VarName>>);

impl SentNames {
    /// Take the observation out of `response`.
    pub fn pack(&mut self, response: &mut ModelicaWorkerResponse) -> Option<WireObservation> {
        let ModelicaWorkerResponse::Participant(result) = response else {
            return None;
        };
        if result.outputs.is_empty() {
            return None;
        }
        let outputs = std::mem::take(&mut result.outputs);
        let sent = self.0.entry(result.entity).or_default();
        let known = sent.iter().eq(outputs.iter().map(|(name, _)| name));
        if !known {
            *sent = outputs.iter().map(|(name, _)| name.clone()).collect();
        }
        Some(WireObservation {
            names: (!known).then(|| sent.clone()),
            values: outputs.into_iter().map(|(_, value)| value).collect(),
        })
    }

    /// Forget a model. `true` when the receiver must forget it too.
    pub fn retire(&mut self, entity: Entity) -> bool {
        self.0.remove(&entity).is_some()
    }
}

/// The names received from every worker, by worker and model.
#[derive(Default)]
pub struct ReceivedNames(HashMap<(usize, Entity), Vec<VarName>>);

impl ReceivedNames {
    /// Put the observation of `worker` back into `response`.
    pub fn unpack(
        &mut self,
        worker: usize,
        observation: WireObservation,
        response: &mut ModelicaWorkerResponse,
    ) -> Result<(), String> {
        let ModelicaWorkerResponse::Participant(result) = response else {
            return Err("a Modelica preparation reply carries an observation".into());
        };
        let key = (worker, result.entity);
        if let Some(names) = observation.names {
            self.0.insert(key, names);
        }
        let names = self.0.get(&key).map(Vec::as_slice).unwrap_or_default();
        if names.len() != observation.values.len() {
            return Err(format!(
                "Modelica worker {worker} sent {} values for the {} names of {}",
                observation.values.len(),
                names.len(),
                result.entity
            ));
        }
        result.outputs = names.iter().cloned().zip(observation.values).collect();
        Ok(())
    }

    pub fn retire(&mut self, worker: usize, entity: Entity) {
        self.0.remove(&(worker, entity));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_modelica_runtime::ModelicaResult;

    fn response(entity: u32, outputs: &[(&str, f64)]) -> ModelicaWorkerResponse {
        let mut result = ModelicaResult::worker_failure(String::new());
        result.worker_failure = None;
        result.entity = Entity::from_raw_u32(entity).unwrap();
        result.outputs = outputs
            .iter()
            .map(|(name, value)| (VarName::intern(name), *value))
            .collect();
        ModelicaWorkerResponse::Participant(result)
    }

    /// Send `response` over the wire; the received outputs and the message size.
    fn send(
        sent: &mut SentNames,
        received: &mut ReceivedNames,
        mut response: ModelicaWorkerResponse,
    ) -> (Vec<(VarName, f64)>, usize) {
        let config = bincode::config::standard();
        let packed = sent.pack(&mut response).unwrap();
        let bytes = bincode::serde::encode_to_vec(&packed, config).unwrap();
        let (packed, _) = bincode::serde::decode_from_slice(&bytes, config).unwrap();
        received.unpack(0, packed, &mut response).unwrap();
        let ModelicaWorkerResponse::Participant(result) = response else {
            unreachable!()
        };
        (result.outputs, bytes.len())
    }

    fn outputs(outputs: &[(&str, f64)]) -> Vec<(VarName, f64)> {
        outputs
            .iter()
            .map(|(name, value)| (VarName::intern(name), *value))
            .collect()
    }

    #[test]
    fn names_are_sent_once_and_again_when_they_change() {
        let (mut sent, mut received) = Default::default();
        let first = [("motor.torque", 1.5), ("battery.soc", -0.0)];
        let second = [("motor.torque", f64::MIN_POSITIVE), ("battery.soc", 0.1)];
        let changed = [("battery.soc", 0.1), ("motor.torque", 2.0)];
        let (got, with_names) = send(&mut sent, &mut received, response(1, &first));
        assert_eq!(got, outputs(&first));
        assert!(got[1].1.is_sign_negative());
        let (got, values_only) = send(&mut sent, &mut received, response(1, &second));
        assert_eq!(got, outputs(&second));
        assert_eq!(with_names - values_only, 1 + 2 + 12 + 11);
        // Another model and another order each bring their own names.
        let (got, _) = send(&mut sent, &mut received, response(2, &changed));
        assert_eq!(got, outputs(&changed));
        let (got, _) = send(&mut sent, &mut received, response(1, &changed));
        assert_eq!(got, outputs(&changed));
    }

    #[test]
    fn values_without_their_names_are_refused() {
        let (mut sent, mut received): (SentNames, ReceivedNames) = Default::default();
        let entity = Entity::from_raw_u32(1).unwrap();
        send(&mut sent, &mut received, response(1, &[("x", 1.0)]));
        received.retire(0, entity);
        let mut next = response(1, &[("x", 2.0)]);
        let packed = sent.pack(&mut next).unwrap();
        assert!(received.unpack(0, packed, &mut next).is_err());
        assert!(sent.retire(entity) && !sent.retire(entity));
        send(&mut sent, &mut received, response(1, &[("x", 3.0)]));
    }
}
