//! `LunCoDatasetAPI` prims: reference data as a co-simulation participant.
//!
//! A participant publishes its outputs on the fixed tick, before the causal
//! exchange, so a value read from a file or written by a data source reaches
//! models, scripts, displays and telemetry through the same ports as the output
//! of a model. It never waits: a file is read in the background while the
//! participant is `Compiling`, and a source that stops writing only makes the
//! values old.

use crate::raster_asset::RasterAsset;
use bevy::asset::{AssetPath, UntypedAssetId};
use bevy::ecs::system::SystemParam;
use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_assets_runtime::TimeSeriesAsset;
use lunco_celestial::SiteFrame;
use lunco_core_runtime::{SimTick, SimulationTimeline};
use lunco_cosim_core::{
    DATASET_AGE_OUTPUT, DATASET_OUTPUTS, DATASET_SAMPLE_TIME, DATASET_VALID_OUTPUT,
    DeclaredOutputPorts, ScalarPortMap, SimComponent, SimStatus,
};
use lunco_geotiff::SampleFilter;
use lunco_port_core::{ScalarPortContract, ScalarPortContracts, units::EngineUnit};
use lunco_usd_bevy_stage::UsdReadObject;
use openusd::sdf::Path as SdfPath;
use std::collections::BTreeMap;

const PRODUCER: &str = "dataset";
const GEOGRAPHIC_INPUTS: [&str; 2] = ["latitude", "longitude"];
const SITE_INPUTS: [&str; 3] = ["position_x", "position_y", "position_z"];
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
    /// One band of a georeferenced raster, read at the place the inputs name.
    Raster {
        raster: Handle<RasterAsset>,
        filter: SampleFilter,
        place: Place,
    },
    /// Inputs of the same names, written while the simulation runs.
    Live,
}

/// How the inputs name the place a raster is read at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// Latitude and longitude in degrees of the raster's own datum.
    Geographic,
    /// A position in the site frame, m.
    Site,
}

impl Source {
    fn artifact(&self) -> Option<UntypedAssetId> {
        match self {
            Source::Replay(series) => Some(series.id().untyped()),
            Source::Raster { raster, .. } => Some(raster.id().untyped()),
            Source::Constants | Source::Live => None,
        }
    }
}

/// The files participants read.
#[derive(SystemParam)]
pub(crate) struct Artifacts<'w> {
    series: Res<'w, Assets<TimeSeriesAsset>>,
    rasters: Res<'w, Assets<RasterAsset>>,
}

/// The file a participant reads, once it is loaded.
#[derive(Clone, Copy)]
enum Loaded<'a> {
    Series(&'a TimeSeriesAsset),
    Raster(&'a RasterAsset),
}

impl Artifacts<'_> {
    fn get(&self, source: &Source) -> Option<Loaded<'_>> {
        match source {
            Source::Replay(series) => self.series.get(series).map(Loaded::Series),
            Source::Raster { raster, .. } => self.rasters.get(raster).map(Loaded::Raster),
            Source::Constants | Source::Live => None,
        }
    }
}

impl Loaded<'_> {
    fn sha256(&self) -> &str {
        match self {
            Loaded::Series(series) => &series.sha256,
            Loaded::Raster(raster) => &raster.sha256,
        }
    }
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
    /// Authored value of each input the source reads.
    inputs: BTreeMap<String, Option<f64>>,
    units: BTreeMap<String, String>,
    /// The capture that already names this participant's artifact.
    recorded_in: Option<u64>,
}

/// The participant's file has not been bound to its outputs yet.
#[derive(Component)]
pub(crate) struct DatasetLoading;

/// What a `LunCoDatasetAPI` prim declares, or why it cannot be a participant.
/// `locate` turns the authored artifact path into its address and asset path.
pub(crate) fn read(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    asset_server: &AssetServer,
    locate: impl FnOnce(&str) -> Result<(String, AssetPath<'static>), String>,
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
    let declared_inputs: Vec<String> = reader
        .attr_names(path)
        .iter()
        .filter_map(|name| crate::declared_port_name(name, "inputs:"))
        .collect();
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
            let (address, file) = locate(&authored)?;
            let extension = address.rsplit_once('.').map(|(_, extension)| extension);
            let source = if extension.is_some_and(|extension| {
                extension.eq_ignore_ascii_case("tif") || extension.eq_ignore_ascii_case("tiff")
            }) {
                if outputs.len() != 1 {
                    return Err("reads a raster, which has one value; declare one output".into());
                }
                Source::Raster {
                    raster: asset_server.load(file),
                    filter: raster_filter(reader, path)?,
                    place: raster_place(&declared_inputs)?,
                }
            } else {
                Source::Replay(asset_server.load(file))
            };
            (source, address)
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
    let inputs = match &source {
        Source::Raster { place, .. } => {
            let names: &[&str] = match place {
                Place::Geographic => &GEOGRAPHIC_INPUTS,
                Place::Site => &SITE_INPUTS,
            };
            names
                .iter()
                .map(|name| {
                    let value = reader.real(path, &format!("inputs:{name}"));
                    ((*name).to_owned(), value)
                })
                .collect()
        }
        Source::Live => outputs
            .keys()
            .map(|name| (name.clone(), outputs[name].or(Some(0.0))))
            .chain([(DATASET_SAMPLE_TIME.to_owned(), Some(0.0))])
            .collect(),
        Source::Constants | Source::Replay(_) => BTreeMap::new(),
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
        inputs,
        units,
        recorded_in: None,
    })
}

fn raster_filter(reader: &dyn UsdReadObject, path: &SdfPath) -> Result<SampleFilter, String> {
    match reader.text(path, "lunco:dataset:filter").as_deref() {
        None | Some("bilinear") => Ok(SampleFilter::Bilinear),
        Some("nearest") => Ok(SampleFilter::Nearest),
        Some(filter) => Err(format!("has the unknown `lunco:dataset:filter` `{filter}`")),
    }
}

fn raster_place(declared: &[String]) -> Result<Place, String> {
    let has = |names: &[&str]| names.iter().all(|name| declared.iter().any(|d| d == name));
    match (has(&GEOGRAPHIC_INPUTS), has(&SITE_INPUTS)) {
        (true, false) => Ok(Place::Geographic),
        (false, true) => Ok(Place::Site),
        _ => Err(
            "reads a raster and needs either `inputs:latitude` and `inputs:longitude`, or \
             `inputs:position_x`, `inputs:position_y` and `inputs:position_z`"
                .into(),
        ),
    }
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
        for (name, value) in &self.inputs {
            component.inputs.declare(name.clone());
            if let Some(value) = value {
                component.inputs.set(name, *value);
            }
        }
        if self.source.artifact().is_some() {
            component.status = SimStatus::Compiling;
        } else {
            self.start(&mut component);
        }
        component
    }

    /// Begin publishing: until its first sample an output has its authored
    /// value, or none.
    fn start(&self, component: &mut SimComponent) {
        component.outputs.invalidate_samples();
        for (name, value) in &self.outputs {
            if let Some(value) = value {
                component.outputs.set(name, *value);
            }
        }
        component.status = SimStatus::Running;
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

    fn contracts(&self, data: Option<Loaded>) -> Result<ScalarPortContracts, String> {
        let mut entries = vec![
            (DATASET_VALID_OUTPUT.to_owned(), "1"),
            (DATASET_AGE_OUTPUT.to_owned(), "s"),
            (DATASET_SAMPLE_TIME.to_owned(), "s"),
        ];
        let series = match data {
            Some(Loaded::Series(data)) => Some(&data.series),
            _ => None,
        };
        if let Source::Raster { place, .. } = &self.source {
            let unit = match place {
                Place::Geographic => "deg",
                Place::Site => "m",
            };
            entries.extend(self.inputs.keys().map(|name| (name.clone(), unit)));
        }
        for name in self.outputs.keys() {
            let channel = series.and_then(|series| series.channel(name));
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

    /// Every output with a sample at `now` (UTC POSIX seconds), the time of the
    /// oldest sample used, and whether every output is valid.
    fn read(
        &self,
        now: f64,
        inputs: &ScalarPortMap,
        data: Option<Loaded>,
        site: Option<&SiteFrame>,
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
                // A raster has no time of its own: only the place can be missing.
                Source::Raster { filter, place, .. } => {
                    match sample_raster(data, *filter, *place, inputs, site) {
                        Some(value) => Some((value, now, true)),
                        None => {
                            reading.valid = false;
                            continue;
                        }
                    }
                }
                Source::Live => live_time.and_then(|time| Some((*inputs.get(name)?, time, true))),
                Source::Replay(_) => match data {
                    Some(Loaded::Series(data)) => data
                        .series
                        .channel(name)
                        .and_then(|channel| data.series.read(channel, now))
                        .map(|sample| (sample.value, sample.sample_unix_s, sample.valid)),
                    _ => None,
                },
            };
            match sample {
                Some((value, time, valid)) => {
                    reading.values.push((name.as_str(), value));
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
    /// Outputs without a sample are left out and keep what they published.
    values: Vec<(&'a str, f64)>,
    sample_unix_s: Option<f64>,
    valid: bool,
}

impl Reading<'_> {
    /// Write the values for `now` and report whether any changed.
    fn publish(self, now: f64, outputs: &mut ScalarPortMap) -> bool {
        let time = self.sample_unix_s;
        let status = [
            Some((DATASET_VALID_OUTPUT, f64::from(u8::from(self.valid)))),
            time.map(|time| (DATASET_AGE_OUTPUT, now - time)),
            time.map(|time| (DATASET_SAMPLE_TIME, time)),
        ];
        let mut changed = false;
        for (name, value) in self.values.into_iter().chain(status.into_iter().flatten()) {
            changed |= outputs.set_existing(name, value).unwrap_or(false);
        }
        changed
    }
}

fn sample_raster(
    data: Option<Loaded>,
    filter: SampleFilter,
    place: Place,
    inputs: &ScalarPortMap,
    site: Option<&SiteFrame>,
) -> Option<f64> {
    let Some(Loaded::Raster(data)) = data else {
        return None;
    };
    let input = |name| inputs.get(name).copied().filter(|value| value.is_finite());
    let (latitude, longitude) = match place {
        Place::Geographic => (input(GEOGRAPHIC_INPUTS[0])?, input(GEOGRAPHIC_INPUTS[1])?),
        Place::Site => {
            let [x, y, z] = SITE_INPUTS.map(input);
            let point = site?.geodetic_of(DVec3::new(x?, y?, z?));
            (point.lat_deg, point.lon_deg)
        }
    };
    data.raster.sample(latitude, longitude, filter)
}

/// Why a raster read at site positions does not lie on the scene's site.
fn off_site(place: Place, data: &RasterAsset, site: Option<&SiteFrame>) -> Option<String> {
    if place == Place::Geographic {
        return None;
    }
    let Some(site) = site else {
        return Some("reads a raster at a site position, but the scene has no site anchor".into());
    };
    let earth = site.body_id == lunco_celestial::ephemeris_id::EARTH;
    let datum = data.raster.source().datum;
    datum.check_body(site.radius_m, earth).err()
}

/// Why a loaded file cannot drive the participant's outputs.
fn unbound_output(participant: &DatasetParticipant, data: Loaded) -> Option<String> {
    let Loaded::Series(data) = data else {
        return None;
    };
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

/// Bind each file once it is read, and again when it is replaced.
pub(crate) fn bind_loaded_datasets(
    mut changed_series: MessageReader<AssetEvent<TimeSeriesAsset>>,
    mut changed_rasters: MessageReader<AssetEvent<RasterAsset>>,
    mut participants: Query<(
        Entity,
        &lunco_usd_bevy_scene::UsdPrimPath,
        &mut DatasetParticipant,
        &mut SimComponent,
        Has<DatasetLoading>,
    )>,
    data: Artifacts,
    asset_server: Res<AssetServer>,
    registry: Option<Res<lunco_assets_datasets::DatasetRegistry>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mount: Option<Res<lunco_core::SceneMountState>>,
    mut commands: Commands,
) {
    fn modified<A: Asset>(event: &AssetEvent<A>) -> Option<UntypedAssetId> {
        match event {
            AssetEvent::Modified { id } => Some(id.untyped()),
            _ => None,
        }
    }
    let replaced: Vec<_> = changed_series
        .read()
        .filter_map(modified)
        .chain(changed_rasters.read().filter_map(modified))
        .collect();
    for (entity, prim, mut participant, mut component, loading) in &mut participants {
        let Some(id) = participant.source.artifact() else {
            continue;
        };
        if !loading && !replaced.contains(&id) {
            continue;
        }
        let bound = match data.get(&participant.source) {
            Some(loaded) => match unbound_output(&participant, loaded) {
                Some(problem) => Err(problem),
                None => participant.contracts(Some(loaded)),
            },
            // A declared artifact may still be downloading; its publication
            // restarts the load.
            None if lunco_assets_datasets::required_asset_data_wait(
                id,
                &asset_server,
                registry.as_deref(),
                roots.as_deref(),
                mount.as_ref().and_then(|mount| mount.active_root()),
                &mut commands,
            )
            .is_some() =>
            {
                continue;
            }
            None => match asset_server.load_state(id) {
                bevy::asset::LoadState::Failed(error) => Err(format!(
                    "could not read `{}`: {error}",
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
                participant.start(&mut component);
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
    data: Artifacts,
    site: lunco_celestial::SceneSite,
    mut participants: Query<(Entity, &DatasetParticipant, &mut SimComponent)>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
) {
    let now = lunco_time::tdb_jd_to_utc_unix_s(clock.epoch_jd(tick.0, &timeline));
    let mut frame = None;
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
        let loaded = data.get(&participant.source);
        let mut place = None;
        if let (Source::Raster { place: named, .. }, Some(Loaded::Raster(raster))) =
            (&participant.source, loaded)
        {
            place = frame.get_or_insert_with(|| site.frame()).as_ref();
            if let Some(problem) = off_site(*named, raster, place) {
                error!("[cosim] dataset `{}`: {problem}", participant.artifact);
                component.status = SimStatus::Error(problem);
                continue;
            }
        }
        let reading = participant.read(now, &component.inputs, loaded, place);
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
    data: Artifacts,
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
        let Some(loaded) = data.get(&participant.source) else {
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
                sha256: loaded.sha256().to_owned(),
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
            inputs: BTreeMap::from([
                ("level".to_owned(), Some(0.0)),
                (DATASET_SAMPLE_TIME.to_owned(), Some(0.0)),
            ]),
            units: BTreeMap::new(),
            recorded_in: None,
        };
        let mut component = station.surface();
        let topology = component.outputs.topology_key();
        let mut publish = |now: f64| {
            let reading = station.read(now, &component.inputs, None, None);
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
