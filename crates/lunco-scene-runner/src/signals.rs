//! `--record-signals`: port values of a scene test, one row per fixed step.
//!
//! The values are read when a step is complete, after the physics solver and
//! the cycle's own checks. Reading changes no state, so a run gives the same
//! result with and without it. The file is written when the run ends, whatever
//! its verdict.

use std::path::PathBuf;

use bevy::prelude::*;
use lunco_luncosim_core::launch_options::similar_names;
use lunco_usd_bevy_scene::signals::{RecordSignals, StageCheck};

/// The simulated seconds whose steps are kept, both ends included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Window {
    from: f64,
    to: f64,
}

impl Window {
    /// Parse `48.5,51`.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        text.split_once(',')
            .and_then(|(from, to)| {
                Some(Self {
                    from: from.trim().parse().ok()?,
                    to: to.trim().parse().ok()?,
                })
            })
            .filter(|window| window.from >= 0.0 && window.to > window.from)
            .ok_or_else(|| format!("`{text}` is not two times in seconds, such as 48.5,51"))
    }
}

/// What `--record-signals`, `--signals-out` and `--signals-window` ask for.
#[derive(Clone, Debug)]
pub(crate) struct SignalRequest {
    pub(crate) signals: RecordSignals,
    pub(crate) output: PathBuf,
    pub(crate) window: Option<Window>,
}

impl SignalRequest {
    /// The request of a command line, or `None` when it has none.
    pub(crate) fn from_options(
        signals: Option<String>,
        output: Option<String>,
        window: Option<String>,
    ) -> Result<Option<Self>, String> {
        match (signals, output) {
            (Some(signals), Some(output)) => Ok(Some(Self {
                signals: RecordSignals::parse(&signals)
                    .map_err(|error| format!("--record-signals: {error}"))?,
                output: output.into(),
                window: window
                    .as_deref()
                    .map(Window::parse)
                    .transpose()
                    .map_err(|error| format!("--signals-window: {error}"))?,
            })),
            (None, None) if window.is_none() => Ok(None),
            (None, None) => Err("--signals-window needs --record-signals".to_owned()),
            _ => Err("--record-signals and --signals-out need each other".to_owned()),
        }
    }
}

struct StepRow {
    tick: u64,
    sim_s: f64,
    values: Vec<Option<f64>>,
}

/// The rows of the run.
#[derive(Resource)]
pub(crate) struct StepSignals {
    request: SignalRequest,
    rows: Vec<StepRow>,
    last_tick: u64,
}

/// Sample the request's ports at the end of every fixed step.
pub(crate) fn install(app: &mut App, request: SignalRequest) {
    app.insert_resource(StepSignals {
        request,
        rows: Vec::new(),
        last_tick: 0,
    })
    .add_systems(
        FixedLast,
        sample_step
            .after(lunco_time::FixedCycleVerificationSet)
            .run_if(lunco_time::fixed_cycle_integrated),
    );
}

/// The first requested signal that the ready scene does not have.
pub(crate) fn missing_signal(world: &World) -> Option<String> {
    let log = world.get_resource::<StepSignals>()?;
    log.request.signals.read(world, similar_names).err()
}

/// What the composed stage says about the request, `None` while no stage is
/// composed. The scene's scripts start after the signals are checked, so none
/// of them can add a prim or a port in time.
pub(crate) fn check_stage(world: &World) -> Option<StageCheck> {
    let log = world.get_resource::<StepSignals>()?;
    log.request.signals.check_stage(world, false, similar_names)
}

fn sample_step(world: &mut World) {
    let tick = world.resource::<lunco_core_runtime::SimTick>().0;
    let sim_s = world.resource::<Time<Fixed>>().elapsed_secs_f64();
    let log = world.resource::<StepSignals>();
    let kept = log
        .request
        .window
        .is_none_or(|window| (window.from..=window.to).contains(&sim_s));
    if tick == log.last_tick || !kept {
        return;
    }
    // A prim may leave the scene during a run. Its cells are empty from then on.
    let values = log
        .request
        .signals
        .iter()
        .map(|signal| signal.read(world).ok().flatten())
        .collect();
    let mut log = world.resource_mut::<StepSignals>();
    log.last_tick = tick;
    log.rows.push(StepRow {
        tick,
        sim_s,
        values,
    });
}

/// Write the file of a run that asked for one.
pub(crate) fn write(world: &World) -> Result<(), String> {
    let Some(log) = world.get_resource::<StepSignals>() else {
        return Ok(());
    };
    let output = &log.request.output;
    let bytes = to_csv(log).map_err(|error| format!("cannot write signals as CSV: {error}"))?;
    lunco_storage::write_file_sync(output, &bytes)
        .map_err(|error| format!("cannot write {}: {error}", output.display()))?;
    println!(
        "[test] wrote {} signal rows to {}",
        log.rows.len(),
        output.display()
    );
    Ok(())
}

fn to_csv(log: &StepSignals) -> Result<Vec<u8>, String> {
    let mut writer = csv::Writer::from_writer(Vec::new());
    let mut header = vec!["tick".to_owned(), "sim_s".to_owned()];
    header.extend(log.request.signals.iter().map(ToString::to_string));
    writer
        .write_record(&header)
        .map_err(|error| error.to_string())?;
    for row in &log.rows {
        let mut fields = vec![row.tick.to_string(), row.sim_s.to_string()];
        fields.extend(
            row.values
                .iter()
                .map(|value| value.map_or_else(String::new, |value| value.to_string())),
        );
        writer
            .write_record(&fields)
            .map_err(|error| error.to_string())?;
    }
    writer.into_inner().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Option<String> {
        Some(value.to_owned())
    }

    #[test]
    fn a_request_needs_signals_and_a_file() {
        let request =
            SignalRequest::from_options(text("/World/A.x"), text("a.csv"), text("1.5, 2"))
                .unwrap()
                .unwrap();
        assert_eq!(request.window, Some(Window { from: 1.5, to: 2.0 }));
        assert!(
            SignalRequest::from_options(None, None, None)
                .unwrap()
                .is_none()
        );
        for (signals, output, window) in [
            (text("/World/A.x"), None, None),
            (None, text("a.csv"), None),
            (None, None, text("1,2")),
            (text("A.x"), text("a.csv"), None),
            (text("/World/A.x"), text("a.csv"), text("2,1")),
            (text("/World/A.x"), text("a.csv"), text("2")),
        ] {
            assert!(SignalRequest::from_options(signals, output, window).is_err());
        }
    }

    #[test]
    fn a_row_holds_a_step_and_an_empty_cell_for_a_missing_value() {
        let request =
            SignalRequest::from_options(text("/World/A.x,/World/B.y"), text("a.csv"), None)
                .unwrap()
                .unwrap();
        let log = StepSignals {
            request,
            rows: vec![StepRow {
                tick: 3,
                sim_s: 0.05,
                values: vec![Some(0.25), None],
            }],
            last_tick: 3,
        };
        assert_eq!(
            String::from_utf8(to_csv(&log).unwrap()).unwrap(),
            "tick,sim_s,/World/A.x,/World/B.y\n3,0.05,0.25,\n"
        );
    }
}
