//! `--record-signals`: port values written beside a take, one row per picture.
//!
//! The World that simulates samples the requested ports in every update
//! ([`RecordSignalsPlugin`]) and stamps the sample with its simulation tick.
//! The recorder reads the sample of the tick a picture shows, so a row holds
//! exactly the state in its picture. When the window records a simulation in
//! another World, the sample crosses with the recording clock's state.
//!
//! A row is kept for each picture asked for and enters the file when that
//! picture is written, so the file has one row per written picture.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use lunco_luncosim_core::launch_options::similar_names;
pub use lunco_usd_bevy_scene::signals::RecordSignals;
use lunco_usd_bevy_scene::signals::StageCheck;

/// The requested ports at one simulation tick.
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct RecordSignalSample {
    /// The tick the values belong to.
    pub tick: u64,
    /// One value per requested signal, `None` for a port that has not produced
    /// one yet; or the first signal the scene does not have.
    pub values: Result<Vec<Option<f64>>, String>,
    /// The signals the composed scene cannot have, known before it is loaded.
    pub refused: Option<String>,
}

/// Samples the requested ports. Added to the World that simulates.
pub struct RecordSignalsPlugin;

impl Plugin for RecordSignalsPlugin {
    fn build(&self, app: &mut App) {
        // After the fixed cycles and `Update`, before the `Last` readers.
        app.add_systems(
            PostUpdate,
            sample_signals.run_if(resource_exists::<RecordSignals>),
        );
    }
}

/// `stage` keeps what the composed stage says, which is asked for once.
fn sample_signals(world: &mut World, mut stage: Local<Option<StageCheck>>) {
    let Some(tick) = world.get_resource::<lunco_core_runtime::SimTick>() else {
        return;
    };
    let tick = tick.0;
    let signals = world.resource::<RecordSignals>();
    if stage.is_none() {
        // The scripts of the scene run before its first picture.
        *stage = signals.check_stage(world, true, similar_names);
        for signal in stage.iter().flat_map(|check| &check.awaited) {
            warn!(
                "[offline-record] {signal} (the take ends with an error if no script adds it before the first picture)"
            );
        }
    }
    let sample = RecordSignalSample {
        tick,
        values: signals.read(world, similar_names),
        refused: stage.as_ref().and_then(|check| check.refused.clone()),
    };
    if world.get_resource::<RecordSignalSample>() != Some(&sample) {
        world.insert_resource(sample);
    }
}

/// The state of one picture.
#[derive(Clone, Debug, PartialEq)]
struct SignalRow {
    sim_s: f64,
    wall_s: f64,
    values: Vec<Option<f64>>,
}

/// The rows of the take in progress. Exists from the start of a take that
/// records signals until its file is written.
#[derive(Resource, Debug)]
pub(crate) struct SignalLog {
    signals: RecordSignals,
    path: PathBuf,
    started: web_time::Instant,
    /// Rows of pictures asked for and not yet written, oldest first.
    asked: VecDeque<SignalRow>,
    /// Rows of the written pictures.
    written: Vec<SignalRow>,
}

impl SignalLog {
    pub(crate) fn new(signals: RecordSignals, output: &Path) -> Self {
        Self {
            signals,
            path: signals_path(output),
            started: web_time::Instant::now(),
            asked: VecDeque::new(),
            written: Vec::new(),
        }
    }

    /// Keep the state of the picture being asked for.
    pub(crate) fn picture_asked(&mut self, sim_s: f64, values: Vec<Option<f64>>) {
        self.asked.push_back(SignalRow {
            sim_s,
            wall_s: self.started.elapsed().as_secs_f64(),
            values,
        });
    }

    /// The oldest picture asked for is written.
    pub(crate) fn picture_written(&mut self) {
        self.written.extend(self.asked.pop_front());
    }

    /// Write the file. Its rows are those of the written pictures.
    pub(crate) fn finish(self) -> Result<(), String> {
        if self.written.is_empty() {
            return Ok(());
        }
        let bytes = self.to_csv()?;
        lunco_storage::write_file_sync(&self.path, &bytes)
            .map_err(|error| format!("cannot write {}: {error}", self.path.display()))?;
        info!(
            "[offline-record] wrote {} signal rows to {}",
            self.written.len(),
            self.path.display()
        );
        for (column, signal) in self.signals.iter().enumerate() {
            if self.written.iter().all(|row| row.values[column].is_none()) {
                return Err(format!("{signal}: the port had no value in any picture"));
            }
        }
        Ok(())
    }

    fn to_csv(&self) -> Result<Vec<u8>, String> {
        let failed = |error: csv::Error| format!("cannot write the signals as CSV: {error}");
        let mut writer = csv::Writer::from_writer(Vec::new());
        let mut header = vec![
            "picture".to_owned(),
            "sim_s".to_owned(),
            "wall_s".to_owned(),
        ];
        header.extend(self.signals.iter().map(ToString::to_string));
        writer.write_record(&header).map_err(failed)?;
        for (picture, row) in self.written.iter().enumerate() {
            let mut fields = vec![
                picture.to_string(),
                row.sim_s.to_string(),
                row.wall_s.to_string(),
            ];
            fields.extend(
                row.values
                    .iter()
                    .map(|value| value.map_or_else(String::new, |value| value.to_string())),
            );
            writer.write_record(&fields).map_err(failed)?;
        }
        writer
            .into_inner()
            .map_err(|error| format!("cannot write the signals as CSV: {error}"))
    }
}

/// `take.mp4` has its signals in `take.csv`; a directory of pictures holds
/// them in `signals.csv`. A take of several cameras has one such file, because
/// their pictures of one number show one step.
fn signals_path(output: &Path) -> PathBuf {
    if crate::screenshot::output_is_video(output) {
        output.with_extension("csv")
    } else {
        output.join("signals.csv")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signal_the_world_cannot_resolve_is_an_error_that_names_it() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.insert_resource(lunco_core_runtime::SimTick(4));
        world.insert_resource(RecordSignals::parse("/World/Rover.speed").unwrap());
        world.run_system_once(sample_signals).unwrap();
        let sample = world.resource::<RecordSignalSample>();
        assert_eq!(sample.tick, 4);
        assert_eq!(sample.refused, None, "no stage is composed yet");
        assert!(
            sample
                .values
                .as_ref()
                .unwrap_err()
                .starts_with("/World/Rover.speed: ")
        );
    }

    #[test]
    fn the_file_holds_a_row_for_each_written_picture_and_no_other() {
        let signals = RecordSignals::parse("/World/A.x,/World/B.y").unwrap();
        let mut log = SignalLog::new(signals, Path::new("shots"));
        for picture in 0..3 {
            log.picture_asked(
                f64::from(picture) * 0.5,
                vec![Some(f64::from(picture) * 0.25), None],
            );
        }
        log.picture_written();
        log.picture_written();
        let text = String::from_utf8(log.to_csv().unwrap()).unwrap();
        let rows: Vec<Vec<&str>> = text.lines().map(|line| line.split(',').collect()).collect();
        assert_eq!(rows.len(), 3, "a header and the two written pictures");
        assert_eq!(
            rows[0],
            ["picture", "sim_s", "wall_s", "/World/A.x", "/World/B.y"]
        );
        assert_eq!(
            (rows[1][0], rows[1][1], rows[1][3], rows[1][4]),
            ("0", "0", "0", "")
        );
        assert_eq!(
            (rows[2][0], rows[2][1], rows[2][3], rows[2][4]),
            ("1", "0.5", "0.25", "")
        );
    }

    #[test]
    fn the_file_is_beside_the_film_or_with_the_pictures() {
        assert_eq!(
            signals_path(Path::new("out/take.mp4")),
            Path::new("out/take.csv")
        );
        assert_eq!(
            signals_path(Path::new("out/shots.v2")),
            Path::new("out/shots.v2/signals.csv")
        );
    }
}
