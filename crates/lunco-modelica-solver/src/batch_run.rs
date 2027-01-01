//! One defined experiment, run to its stop time with its events recorded.

use rumoca_ir_dae::Dae;
use rumoca_sim::{SimOptions, SimulationSession};
use rumoca_solver::SimResult;

/// Why a batch run published no trajectory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchRunFailure {
    /// The caller stopped the run.
    Cancelled,
    /// The model, the options or the solver ended it.
    Failed(String),
}

fn failed(error: impl std::fmt::Display) -> BatchRunFailure {
    BatchRunFailure::Failed(error.to_string())
}

/// How often a native run lets its caller see progress and stop it. The solver
/// ends a step there, so this is not tied to the density of the output.
#[cfg(not(target_arch = "wasm32"))]
const CHECKPOINTS: usize = 100;

/// Run `dae` over `times` and return the solver's whole trace: a row at each of
/// `times`, and at each event a row before and a row after it.
///
/// `admit` receives the number of variables and may refuse the run before the
/// trace is allocated. `proceed` receives the time reached; `false` cancels.
pub fn run_batch(
    dae: &Dae,
    options: &SimOptions,
    times: &[f64],
    admit: impl FnOnce(usize) -> Result<(), String>,
    proceed: impl FnMut(f64) -> bool,
) -> Result<SimResult, BatchRunFailure> {
    let component = SimulationSession::prepare_component(dae, options)
        .map_err(failed)?
        .into_component();
    admit(
        component
            .runtime_view()
            .model()
            .visible_projection()
            .scalar_count(),
    )
    .map_err(BatchRunFailure::Failed)?;
    let result = drive(component, options, times, proceed)?;
    let end = times.last().copied();
    if !reaches(result.times.last().copied(), end) {
        return Err(BatchRunFailure::Failed(match &result.termination {
            Some(stop) => format!(
                "the model terminated the run at t={}: {}",
                stop.time, stop.message
            ),
            None => format!(
                "solver stopped at t={:?} while the output grid ends at t={end:?}",
                result.times.last()
            ),
        }));
    }
    Ok(result)
}

/// Whether the last row stands at the end of the grid. An event may end a step
/// within roundoff of an output time; the solver records that row as the output.
fn reaches(last: Option<f64>, end: Option<f64>) -> bool {
    match (last, end) {
        (Some(last), Some(end)) => {
            (end - last).abs() <= rumoca_solver::fmi_me::accepted_step_roundoff(end, 0.0)
        }
        (last, end) => last == end,
    }
}

/// A browser run owns its worker, which a cancellation terminates, and Rumoca
/// exports its WebAssembly execution backend only through this call.
#[cfg(target_arch = "wasm32")]
fn drive(
    component: rumoca_ir_solve::fmi::FmiComponent,
    options: &SimOptions,
    times: &[f64],
    mut proceed: impl FnMut(f64) -> bool,
) -> Result<SimResult, BatchRunFailure> {
    let _ = times;
    if !proceed(options.t_start) {
        return Err(BatchRunFailure::Cancelled);
    }
    rumoca_sim::simulate_fmi_component(component, options).map_err(failed)
}

/// Drive Rumoca's master algorithm in segments that share one output schedule.
#[cfg(not(target_arch = "wasm32"))]
fn drive(
    component: rumoca_ir_solve::fmi::FmiComponent,
    options: &SimOptions,
    times: &[f64],
    mut proceed: impl FnMut(f64) -> bool,
) -> Result<SimResult, BatchRunFailure> {
    use rumoca_sim::SimSolverMode as Mode;
    use rumoca_solver::ModelStateJacobianRequest as Jacobian;
    use rumoca_solver::fmi_me::{self, MeAdvanceOutcome, driver};

    let (name, jacobian) = match options.solver_mode {
        Mode::Bdf => ("bdf", Jacobian::FiniteAssembly),
        Mode::RkLike => ("rk45", Jacobian::NotRequested),
        Mode::FixedStep => ("fixed-step", Jacobian::NotRequested),
        other => return Err(failed(format!("no batch driver for solver mode {other:?}"))),
    };
    let backend = options
        .execution_policy
        .allows_native()
        .then(|| rumoca_sim::native_execution_backend(component.runtime_view().model()))
        .transpose()
        .map_err(failed)?
        .map(fmi_me::MeExecutionBackend::new);
    let backend =
        fmi_me::admit_execution_backend(options.execution_policy, backend).map_err(failed)?;
    let interval = options
        .dt
        .ok_or_else(|| failed("a batch run needs an output interval"))?;
    let artifact = fmi_me::MeModelArtifact::new(component);
    let config = fmi_me::MeInstanceConfig::new(name, options.rtol, options.t_start, options.t_end)
        .map_err(failed)?
        .with_model_state_jacobian_request(jacobian);
    let session_options = driver::batch_session_options(
        &artifact.root_location(),
        options.t_start,
        options.t_end,
        options.rtol,
        options.atol,
        interval,
        options.max_wall_seconds,
    )
    .map_err(failed)?;
    let host = fmi_me::MeRetainedComponent::instantiate(artifact.source(), &config, backend)
        .map_err(failed)?
        .into_lease(session_options)
        .map_err(failed)?;
    if host.is_terminated() {
        return Ok(host.finish());
    }
    let integrator = if host.state_count() == 0 {
        None
    } else {
        // The first step Rumoca's own batch entry proposes.
        let setup = host
            .numerical_setup(Some(interval.min(0.01)))
            .map_err(failed)?;
        Some(match options.solver_mode {
            Mode::Bdf => fmi_me::bdf::model_exchange_integrator(setup),
            Mode::FixedStep => {
                rumoca_solver::fixed_step::fixed_step_integrator(setup, Default::default())
                    .map_err(failed)?
            }
            _ => fmi_me::embedded::model_exchange_integrator(setup),
        })
    };
    let mut session = host.into_session(integrator).map_err(failed)?;
    let mut cursor = fmi_me::MeOutputCursor::new(times.to_vec()).map_err(failed)?;
    let stride = times.len().div_ceil(CHECKPOINTS).max(1);
    let last = times.len().saturating_sub(1);
    for (_, time) in times
        .iter()
        .enumerate()
        .filter(|(index, _)| index % stride == 0 || *index == last)
    {
        let outcome = session.advance_to(*time, &mut cursor).map_err(failed)?;
        if !proceed(session.time()) {
            return Err(BatchRunFailure::Cancelled);
        }
        if outcome != MeAdvanceOutcome::Yielded {
            break;
        }
    }
    Ok(session.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dae(source: &str, class: &str) -> std::sync::Arc<Dae> {
        let mut compiler = rumoca_compile::compile::Session::new(
            rumoca_compile::compile::SessionConfig::default(),
        );
        compiler.add_document("batch.mo", source).unwrap();
        compiler.compile_model(class).unwrap().dae
    }

    fn options(mode: rumoca_sim::SimSolverMode) -> SimOptions {
        SimOptions {
            solver_mode: mode,
            t_end: 1.0,
            dt: Some(0.25),
            ..Default::default()
        }
    }

    const GRID: [f64; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];
    const EVENT: &str = "model E Real x(start=0,fixed=true); equation der(x)=0; \
        when sample(0.1,1) then reinit(x,pre(x)+1); end when; end E;";

    #[test]
    fn every_solver_records_both_sides_of_an_event_off_the_grid() {
        use rumoca_sim::SimSolverMode as Mode;
        let dae = dae(EVENT, "E");
        for mode in [Mode::Bdf, Mode::RkLike, Mode::FixedStep] {
            let result = run_batch(&dae, &options(mode), &GRID, |_| Ok(()), |_| true).unwrap();
            let x = &result.data[result.names.iter().position(|name| name == "x").unwrap()];
            let at_event = result
                .times
                .iter()
                .zip(x)
                .filter(|(time, _)| (**time - 0.1).abs() < 1e-9)
                .map(|(_, value)| *value)
                .collect::<Vec<_>>();
            assert_eq!(at_event, [0.0, 1.0], "{mode:?}");
            for time in GRID {
                assert!(result.times.contains(&time), "{mode:?} lost t={time}");
            }
        }
    }

    #[test]
    fn a_run_whose_last_event_falls_within_roundoff_of_the_end_is_complete() {
        // The charge runs out at t = 36000, the end of the run, up to roundoff.
        let dae = dae(
            "model D Real q(start=1,fixed=true); Boolean empty; equation \
             empty = q <= 0; der(q) = if empty then 0 else -1/36000; end D;",
            "D",
        );
        let options = SimOptions {
            solver_mode: rumoca_sim::SimSolverMode::Bdf,
            t_end: 36000.0,
            dt: Some(60.0),
            rtol: 1e-9,
            atol: 1e-9,
            ..Default::default()
        };
        let grid = (0..=600).map(|i| f64::from(i) * 60.0).collect::<Vec<_>>();
        let result = run_batch(&dae, &options, &grid, |_| Ok(()), |_| true).unwrap();
        assert!((result.times.last().unwrap() - 36000.0).abs() < 1e-8);
    }

    #[test]
    fn the_end_of_the_grid_is_reached_within_roundoff_only() {
        assert!(reaches(Some(35999.99999999996), Some(36000.0)));
        assert!(!reaches(Some(35999.999), Some(36000.0)));
        assert!(!reaches(None, Some(1.0)));
    }

    #[test]
    fn a_run_stops_when_refused_cancelled_or_terminated_by_its_model() {
        let options = options(rumoca_sim::SimSolverMode::RkLike);
        let event = dae(EVENT, "E");
        let refused = run_batch(&event, &options, &GRID, |_| Err("too big".into()), |_| true);
        assert_eq!(
            refused.unwrap_err(),
            BatchRunFailure::Failed("too big".into())
        );
        let mut seen = Vec::new();
        let cancelled = run_batch(
            &event,
            &options,
            &GRID,
            |_| Ok(()),
            |time| {
                seen.push(time);
                time < 0.5
            },
        );
        assert_eq!(cancelled.unwrap_err(), BatchRunFailure::Cancelled);
        assert_eq!(seen, [0.0, 0.25, 0.5]);
        let ending = dae(
            "model T Real x(start=0,fixed=true); equation der(x)=1; \
             when x>0.6 then terminate(\"far enough\"); end when; end T;",
            "T",
        );
        let ended = run_batch(&ending, &options, &GRID, |_| Ok(()), |_| true).unwrap_err();
        assert!(
            matches!(&ended, BatchRunFailure::Failed(text) if text.contains("far enough")),
            "{ended:?}"
        );
    }
}
