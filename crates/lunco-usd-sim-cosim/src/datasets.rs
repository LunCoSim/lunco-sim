//! `LunCoDatasetAPI` prims: reference data as a co-simulation participant.
//!
//! A participant publishes its outputs on the fixed tick, before the causal
//! exchange, so a value read from a file or written by a data source reaches
//! models, scripts, displays and telemetry through the same ports as the output
//! of a model. It never waits: a file is read in the background while the
//! participant is `Compiling`, and a source that stops writing only makes the
//! values old.

use bevy::prelude::*;
use lunco_assets_runtime::TimeSeriesAsset;
use lunco_core_runtime::{SimTick, SimulationTimeline};
use lunco_cosim_core::{
    DATASET_AGE_OUTPUT, DATASET_OUTPUTS, DATASET_SAMPLE_TIME, DATASET_VALID_OUTPUT,
    DeclaredOutputPorts, ScalarPortMap, SimComponent, SimStatus,
};
use lunco_port_core::{ScalarPortContract, ScalarPortContracts, units::EngineUnit};
use lunco_usd_bevy_stage::UsdReadObject;
use openusd::sdf::Path as SdfPath;
use std::collections::BTreeMap;

const PRODUCER: &str = "dataset";
/// `MissionClock` and the tick give UTC only once the scene's epoch is chosen.
type Clock<'w> = (
    Res<'w, SimTick>,
    Res<'w, lunco_time::MissionClock>,
    Res<'w, SimulationTimeline>,
);

/// Where a participant's values come from.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    /// Authored values only.
    Constants,
    /// A prepared time series at its resolved asset address.
    Replay(Handle<TimeSeriesAsset>),
    /// Inputs of the same names, written while the simulation runs.
    Live,
}

/// The authored half of a dataset participant.
#[derive(Component, Debug)]
pub(crate) struct DatasetParticipant {
    source: Source,
    artifact: String,
    /// Greatest valid sample age, s; `None` leaves it to the series.
    max_age_s: Option<f64>,
    /// Authored value of each declared output.
    outputs: BTreeMap<String, Option<f64>>,
    units: BTreeMap<String, String>,
    /// The capture that already names this participant's artifact.
    recorded_in: Option<u64>,
}

/// The participant's time series has not been bound to its outputs yet.
#[derive(Component)]
pub(crate) struct DatasetLoading;

/// What a `LunCoDatasetAPI` prim declares, or why it cannot be a participant.
/// `load` turns the authored artifact path into its address and handle.
pub(crate) fn read(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    load: impl FnOnce(&str) -> Result<(String, Handle<TimeSeriesAsset>), String>,
) -> Result<DatasetParticipant, String> {
    if let Some(schema) = [
        "LunCoProgramAPI",
        "LunCoEnvironmentProbeAPI",
        "PhysicsRigidBodyAPI",
    ]
    .into_iter()
    .find(|schema| reader.has_api_schema(path, schema))
    {
        return Err(format!("is also a {schema}; put the data on its own prim"));
    }
    let outputs: BTreeMap<String, Option<f64>> = reader
        .attr_names(path)
        .iter()
        .filter_map(|name| crate::declared_port_name(name, "outputs:"))
        .filter(|name| !DATASET_OUTPUTS.contains(&name.as_str()))
        .map(|name| {
            let value = reader.real(path, &format!("outputs:{name}"));
            (name, value)
        })
        .collect();
    if outputs.is_empty() {
        return Err("declares no `double outputs:<name>`".into());
    }
    if let Some((name, _)) = outputs
        .iter()
        .find(|(_, value)| value.is_some_and(|value| !value.is_finite()))
    {
        return Err(format!(
            "has a value of `outputs:{name}` that is not finite"
        ));
    }
    let mut units = BTreeMap::new();
    let stated = match reader.attr_value(path, "lunco:dataset:units") {
        None => Vec::new(),
        Some(openusd::sdf::Value::StringVec(entries)) => entries,
        Some(_) => return Err("has `lunco:dataset:units` that are not a `string[]`".into()),
    };
    for entry in stated {
        let (name, unit) = entry
            .split_once('=')
            .filter(|(name, unit)| outputs.contains_key(*name) && !unit.trim().is_empty())
            .ok_or_else(|| {
                format!("has the unit `{entry}`; write `name=symbol` for a declared output")
            })?;
        units.insert(name.to_owned(), unit.to_owned());
    }
    let max_age_s = match reader.real(path, "lunco:dataset:maxAge") {
        None => None,
        Some(age) if age == 0.0 => None,
        Some(age) if age.is_finite() && age > 0.0 => Some(age),
        Some(age) => return Err(format!("has a `lunco:dataset:maxAge` of {age}")),
    };
    let authored = reader
        .asset(path, "lunco:dataset:artifact")
        .filter(|artifact| !artifact.is_empty());
    let mode = reader.text(path, "lunco:dataset:mode");
    let (source, artifact) = match (mode.as_deref().unwrap_or("replay"), authored) {
        ("replay", Some(authored)) => {
            let (address, handle) = load(&authored)?;
            (Source::Replay(handle), address)
        }
        ("replay", None) => (Source::Constants, String::new()),
        ("live", None) if max_age_s.is_some() => (Source::Live, String::new()),
        ("live", None) => {
            return Err("is live and needs a positive `lunco:dataset:maxAge`".into());
        }
        ("live", Some(_)) => {
            return Err("is live and cannot also read `lunco:dataset:artifact`".into());
        }
        (mode, _) => return Err(format!("has the unknown `lunco:dataset:mode` `{mode}`")),
    };
    if source == Source::Constants
        && let Some((name, _)) = outputs.iter().find(|(_, value)| value.is_none())
    {
        return Err(format!(
            "gives `outputs:{name}` neither a value nor a time series"
        ));
    }
    Ok(DatasetParticipant {
        source,
        artifact,
        max_age_s,
        outputs,
        units,
        recorded_in: None,
    })
}

impl DatasetParticipant {
    /// The participant's port surface, with every output declared and none
    /// published. Samples then only change values: a name that appeared with its
    /// first sample would retire the bindings of connections already in use.
    fn surface(&self) -> SimComponent {
        let mut component = SimComponent {
            model_name: "Dataset".into(),
            status: SimStatus::Running,
            ..default()
        };
        for name in self.output_names() {
            component.outputs.declare(name.to_owned());
        }
        if self.source == Source::Live {
            component.inputs = self
                .outputs
                .iter()
                .map(|(name, value)| (name.clone(), value.unwrap_or_default()))
                .chain([(DATASET_SAMPLE_TIME.to_owned(), 0.0)])
                .collect();
        }
        if matches!(self.source, Source::Replay(_)) {
            component.status = SimStatus::Compiling;
        }
        component
    }

    fn output_names(&self) -> impl Iterator<Item = &str> {
        self.outputs
            .keys()
            .map(String::as_str)
            .chain(DATASET_OUTPUTS.iter().copied())
    }

    /// Put the participant and its port surface on `entity`.
    pub(crate) fn install(self, entity: &mut EntityCommands) -> Result<(), String> {
        let component = self.surface();
        let names = self.output_names().map(str::to_owned).collect();
        let contracts = self.contracts(None)?;
        let loading = component.status == SimStatus::Compiling;
        entity.try_insert((component, DeclaredOutputPorts::new(names), contracts, self));
        if loading {
            entity.try_insert(DatasetLoading);
        } else {
            entity.try_remove::<DatasetLoading>();
        }
        Ok(())
    }

    fn contracts(&self, data: Option<&TimeSeriesAsset>) -> Result<ScalarPortContracts, String> {
        let mut entries = vec![
            (DATASET_VALID_OUTPUT.to_owned(), "1"),
            (DATASET_AGE_OUTPUT.to_owned(), "s"),
            (DATASET_SAMPLE_TIME.to_owned(), "s"),
        ];
        for name in self.outputs.keys() {
            let channel = data.and_then(|data| data.series.channel(name));
            let stated = self.units.get(name).map(String::as_str);
            match (channel, stated) {
                (Some(channel), Some(stated)) if channel.unit != stated => {
                    return Err(format!(
                        "states `{name}` in `{stated}`, but its time series is in `{}`",
                        channel.unit
                    ));
                }
                (Some(channel), _) => entries.push((name.clone(), &channel.unit)),
                (None, Some(stated)) => entries.push((name.clone(), stated)),
                (None, None) => {}
            }
        }
        let entries = entries
            .into_iter()
            .map(|(name, unit)| {
                let unit = EngineUnit::named(unit).map_err(|error| error.to_string())?;
                let contract = ScalarPortContract {
                    unit: Some(unit),
                    ..default()
                };
                Ok((name, contract))
            })
            .collect::<Result<Vec<_>, String>>()?;
        ScalarPortContracts::new(entries)
    }

    /// Every output's value at `now` (UTC POSIX seconds), the time of the
    /// oldest sample used, and whether all of them are valid.
    fn read(
        &self,
        now: f64,
        inputs: &ScalarPortMap,
        data: Option<&TimeSeriesAsset>,
    ) -> Reading<'_> {
        let mut reading = Reading {
            values: Vec::with_capacity(self.outputs.len()),
            sample_unix_s: Some(now),
            valid: true,
        };
        let live_time = inputs
            .get(DATASET_SAMPLE_TIME)
            .copied()
            .filter(|time| self.source == Source::Live && time.is_finite() && *time > 0.0);
        for (name, authored) in &self.outputs {
            let sample = match &self.source {
                Source::Constants => authored.map(|value| (value, now, true)),
                Source::Live => live_time.and_then(|time| Some((*inputs.get(name)?, time, true))),
                Source::Replay(_) => data.and_then(|data| {
                    let sample = data.series.read(data.series.channel(name)?, now)?;
                    Some((sample.value, sample.sample_unix_s, sample.valid))
                }),
            };
            match sample {
                Some((value, time, valid)) => {
                    reading.values.push((name.as_str(), Some(value)));
                    reading.sample_unix_s = reading.sample_unix_s.map(|oldest| {
                        // A live source's clock may run ahead of the simulation.
                        if self.source == Source::Live {
                            time
                        } else {
                            oldest.min(time)
                        }
                    });
                    reading.valid &= valid;
                }
                None => {
                    reading.values.push((name.as_str(), *authored));
                    reading.sample_unix_s = None;
                    reading.valid = false;
                }
            }
        }
        reading.valid &= match (reading.sample_unix_s, self.max_age_s) {
            (Some(time), Some(max_age)) => (now - time).abs() <= max_age,
            (time, None) => time.is_some(),
            (None, Some(_)) => false,
        };
        reading
    }
}

struct Reading<'a> {
    values: Vec<(&'a str, Option<f64>)>,
    sample_unix_s: Option<f64>,
    valid: bool,
}

impl Reading<'_> {
    /// Write the values for `now` and report whether any changed.
    fn publish(self, now: f64, outputs: &mut ScalarPortMap) -> bool {
        let time = self.sample_unix_s;
        let status = [
            (DATASET_VALID_OUTPUT, Some(f64::from(u8::from(self.valid)))),
            (DATASET_AGE_OUTPUT, time.map(|time| now - time)),
            (DATASET_SAMPLE_TIME, time),
        ];
        let values = || self.values.iter().copied().chain(status);
        // Only a replaced file can take a published value back.
        let mut changed = values()
            .any(|(name, value)| value.is_none() && outputs.get(name).is_some())
            && outputs.invalidate_samples();
        for (name, value) in values() {
            if let Some(value) = value {
                changed |= outputs.set_existing(name, value).unwrap_or(false);
            }
        }
        changed
    }
}

/// Why a loaded series cannot drive the participant's outputs.
fn unbound_output(participant: &DatasetParticipant, data: &TimeSeriesAsset) -> Option<String> {
    let (name, _) = participant
        .outputs
        .iter()
        .find(|(name, _)| data.series.channel(name).is_none())?;
    let channels: Vec<_> = data
        .series
        .channels
        .iter()
        .map(|channel| channel.name.as_str())
        .collect();
    Some(format!(
        "`{}` has no channel `{name}` for `outputs:{name}`; it has {}",
        participant.artifact,
        channels.join(", ")
    ))
}

/// Bind each time series once it is read, and again when its file is replaced.
pub(crate) fn bind_loaded_datasets(
    mut changed: MessageReader<AssetEvent<TimeSeriesAsset>>,
    mut participants: Query<(
        Entity,
        &lunco_usd_bevy_scene::UsdPrimPath,
        &mut DatasetParticipant,
        &mut SimComponent,
        Has<DatasetLoading>,
    )>,
    data: Res<Assets<TimeSeriesAsset>>,
    asset_server: Res<AssetServer>,
    registry: Option<Res<lunco_assets_datasets::DatasetRegistry>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mount: Option<Res<lunco_core::SceneMountState>>,
    mut commands: Commands,
) {
    let replaced: Vec<_> = changed
        .read()
        .filter_map(|event| match event {
            AssetEvent::Modified { id } => Some(*id),
            _ => None,
        })
        .collect();
    for (entity, prim, mut participant, mut component, loading) in &mut participants {
        let Source::Replay(handle) = &participant.source else {
            continue;
        };
        let id = handle.id();
        if !loading && !replaced.contains(&id) {
            continue;
        }
        let bound = match data.get(id) {
            Some(loaded) => match unbound_output(&participant, loaded) {
                Some(problem) => Err(problem),
                None => participant.contracts(Some(loaded)),
            },
            // A declared artifact may still be downloading; its publication
            // restarts the load.
            None if lunco_assets_datasets::required_asset_data_pending(
                id,
                &asset_server,
                registry.as_deref(),
                roots.as_deref(),
                mount.as_ref().and_then(|mount| mount.active_root()),
                &mut commands,
            ) =>
            {
                continue;
            }
            None => match asset_server.load_state(id) {
                bevy::asset::LoadState::Failed(error) => Err(format!(
                    "could not read the time series `{}`: {error}",
                    participant.artifact
                )),
                _ => continue,
            },
        };
        participant.recorded_in = None;
        let mut entity = commands.entity(entity);
        entity.try_remove::<DatasetLoading>();
        match bound {
            Ok(contracts) => {
                entity.try_insert(contracts);
                component.status = SimStatus::Running;
            }
            Err(problem) => {
                error!("[cosim] dataset {}: {problem}", prim.path);
                component.status = SimStatus::Error(problem);
            }
        }
    }
}

/// Publish every participant's values for the tick being admitted.
pub(crate) fn publish_datasets(
    (tick, clock, timeline): Clock,
    data: Res<Assets<TimeSeriesAsset>>,
    mut participants: Query<(Entity, &DatasetParticipant, &mut SimComponent)>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
) {
    let now = lunco_time::tdb_jd_to_utc_unix_s(clock.epoch_jd(tick.0, &timeline));
    for (entity, participant, mut component) in &mut participants {
        if component.status != SimStatus::Running {
            continue;
        }
        let now = match &now {
            Ok(now) => *now,
            Err(error) => {
                faults.raise(
                    "dataset-clock-invalid",
                    Some(entity),
                    PRODUCER,
                    error.to_string(),
                );
                continue;
            }
        };
        let loaded = match &participant.source {
            Source::Replay(handle) => data.get(handle),
            Source::Constants | Source::Live => None,
        };
        let reading = participant.read(now, &component.inputs, loaded);
        let updated = reading.publish(now, &mut component.bypass_change_detection().outputs);
        if updated {
            component.set_changed();
        }
    }
}

/// Whether a session capture is running, whose record must name its sources.
pub(crate) fn capture_is_recording(
    stream: Option<Res<lunco_core_session::SessionInputStream>>,
) -> bool {
    stream.is_some_and(|stream| stream.is_recording())
}

/// Name each replayed artifact and its content in the running capture.
pub(crate) fn record_dataset_sources(
    tick: Res<SimTick>,
    stream: Res<lunco_core_session::SessionInputStream>,
    scene: Res<lunco_core::SceneTransitionCoordinator>,
    data: Res<Assets<TimeSeriesAsset>>,
    mut pending: ResMut<lunco_core_session::PendingSessionInputs>,
    mut order: ResMut<lunco_control_core::SimulationInputOrderAllocator>,
    mut participants: Query<(
        Entity,
        &lunco_core::GlobalEntityId,
        &mut DatasetParticipant,
        &SimComponent,
    )>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
) {
    let (Some(capture), Some(generation)) = (stream.capture_id(), scene.completed_generation())
    else {
        return;
    };
    let mut unrecorded: Vec<_> = participants
        .iter_mut()
        .filter(|(_, _, participant, component)| {
            participant.recorded_in != Some(capture) && component.status == SimStatus::Running
        })
        .collect();
    // Record order is part of the capture; it must not follow archetype order.
    unrecorded.sort_unstable_by_key(|(_, id, _, _)| id.get());
    for (entity, id, mut participant, _) in unrecorded {
        participant.recorded_in = Some(capture);
        let Source::Replay(handle) = &participant.source else {
            continue;
        };
        let Some(loaded) = data.get(handle) else {
            continue;
        };
        let admitted = pending.admit(
            &mut order,
            lunco_core_session::SessionInputProducer::RuntimeLifecycle,
            *id,
            generation,
            tick.0 + 1,
            lunco_core_session::SessionInputPayload::SourceArtifact {
                artifact: participant.artifact.clone(),
                sha256: loaded.sha256.clone(),
            },
            None,
        );
        if let Err(error) = admitted {
            faults.raise("dataset-record-refused", Some(entity), PRODUCER, error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_do_not_change_the_port_surface() {
        let station = DatasetParticipant {
            source: Source::Live,
            artifact: String::new(),
            max_age_s: Some(2.0),
            outputs: BTreeMap::from([("level".to_owned(), None)]),
            units: BTreeMap::new(),
            recorded_in: None,
        };
        let mut component = station.surface();
        let topology = component.outputs.topology_key();
        let mut publish = |now: f64| {
            let reading = station.read(now, &component.inputs, None);
            reading.publish(now, &mut component.outputs);
            let read = |name: &str| component.outputs.get(name).copied();
            assert_eq!(component.outputs.topology_key(), topology);
            let published = (read("level"), read(DATASET_VALID_OUTPUT));
            component.inputs.set("level", 7.0);
            component.inputs.set(DATASET_SAMPLE_TIME, 100.0);
            published
        };
        assert_eq!(publish(99.0), (None, Some(0.0)));
        assert_eq!(publish(101.0), (Some(7.0), Some(1.0)));
        assert_eq!(publish(103.0), (Some(7.0), Some(0.0)));
    }
}
