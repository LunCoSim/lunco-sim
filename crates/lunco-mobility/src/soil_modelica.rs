//! Prepared, state-free Modelica evaluation for a single wheel contact law.
//! The implicit axle solver may query this repeatedly without advancing a clock.
use rumoca_ir_solve::ScalarSlot;
use rumoca_solver::SolveRuntime;
use std::cell::{OnceCell, RefCell};

const INPUTS: [&str; 17] = [
    "normalLoad",
    "patchLoad",
    "radius",
    "width",
    "longitudinalVelocity",
    "lateralVelocity",
    "treadVelocity",
    "pressureGradient",
    "cohesion",
    "frictionAngle",
    "unitWeight",
    "shearLength",
    "treadFriction",
    "sideForceRatio",
    "measuredSpeed",
    "surfaceUnitWeight",
    "densityTransitionDepth",
];
const OUTPUTS: [&str; 7] = [
    "longitudinalForce",
    "lateralForce",
    "sinkage",
    "lateralDissipation",
    "rollingMoment",
    "rollingMomentLimit",
    "treadGainBound",
];

thread_local! {
    /// This thread's prepared kernel, prepared on first soil contact. The
    /// solver runtime is single-threaded, so each compute thread that solves
    /// wheels owns one. Pool threads live for the process, so the kernel does.
    static PREPARED: OnceCell<Option<&'static SoilModelica>> = const { OnceCell::new() };
}

pub(crate) struct SoilModelica {
    runtime: SolveRuntime,
    inputs: [usize; INPUTS.len()],
    outputs: [usize; OUTPUTS.len()],
    scratch: RefCell<(Vec<f64>, Vec<f64>)>,
}

impl SoilModelica {
    /// The calling thread's prepared contact kernel. State is entirely
    /// supplied by the native contact owner and every evaluation re-seeds its
    /// algebraic solve, so all threads' kernels give identical results.
    pub(crate) fn thread_prepared() -> Option<&'static SoilModelica> {
        PREPARED.with(|prepared| {
            *prepared.get_or_init(|| {
                let _span = bevy::log::info_span!("soil_modelica_prepare").entered();
                match SoilModelica::compile() {
                    Ok(model) => Some(Box::leak(Box::new(model))),
                    Err(error) => {
                        bevy::log::error!("Cannot prepare Modelica soil contact: {error}");
                        None
                    }
                }
            })
        })
    }

    pub(crate) fn compile() -> Result<Self, String> {
        let mut compiler = rumoca_compile::Session::new(Default::default());
        for (name, source) in [
            (
                "LunCo/package.mo",
                include_str!("../../../assets/models/LunCo/package.mo"),
            ),
            (
                "LunCo/Mobility/package.mo",
                include_str!("../../../assets/models/LunCo/Mobility/package.mo"),
            ),
            (
                "LunCo/Mobility/RegolithWheelContact.mo",
                include_str!("../../../assets/models/LunCo/Mobility/RegolithWheelContact.mo"),
            ),
        ] {
            compiler
                .add_document(name, source)
                .map_err(|e| e.to_string())?;
        }
        let compiled = compiler
            .compile_model("LunCo.Mobility.RegolithWheelContact")
            .map_err(|e| e.to_string())?;
        let model =
            rumoca_sim::lower_dae_for_native_preparation(&compiled.dae, &Default::default())
                .map_err(|e| e.to_string())?;
        let mut inputs = [0; INPUTS.len()];
        for (index, name) in INPUTS.iter().enumerate() {
            match model.problem.layout.binding(name) {
                Some(ScalarSlot::P { index: slot, .. }) => inputs[index] = slot,
                _ => {
                    return Err(format!(
                        "Modelica contact input {name} is not a parameter slot"
                    ));
                }
            }
        }
        let mut outputs = [0; OUTPUTS.len()];
        for (index, name) in OUTPUTS.iter().enumerate() {
            outputs[index] = model
                .problem
                .solver_index(name)
                .ok_or_else(|| format!("Modelica contact output {name} is not a solver slot"))?;
        }
        let params = model.parameters.to_vec();
        // The axle solver queries this law many times per wheel and tick, so
        // the runtime executes Rumoca's native compilation of the same rows. A
        // browser cannot run native code: Rumoca's interpreter evaluates them.
        #[cfg(not(target_arch = "wasm32"))]
        let backend = Some(rumoca_sim::native_execution_backend(&model)?);
        #[cfg(target_arch = "wasm32")]
        let backend = None;
        let runtime =
            SolveRuntime::new_with_execution_backend(&model, backend).map_err(|e| e.to_string())?;
        Ok(Self {
            runtime,
            inputs,
            outputs,
            scratch: RefCell::new((params, Vec::new())),
        })
    }

    pub(crate) fn evaluate(
        &self,
        values: [f64; INPUTS.len()],
    ) -> Result<[f64; OUTPUTS.len()], String> {
        let mut scratch = self.scratch.borrow_mut();
        let (params, solver_y) = &mut *scratch;
        for (&slot, value) in self.inputs.iter().zip(values) {
            params[slot] = value;
        }
        // This constitutive component has no integrated states. Re-seed the
        // algebraic result at every trial, so an earlier bisection evaluation
        // cannot affect the accepted result.
        self.runtime
            .full_solver_y_into(0.0, &[], params, 1e-10, 32, solver_y)
            .map_err(|e| e.to_string())?;
        let result = self.outputs.map(|slot| solver_y[slot]);
        if !result.iter().all(|x| x.is_finite()) {
            return Err("nonfinite Modelica wheel reaction".into());
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prescribed_modelica_contact_is_pure_and_resists_slip() {
        let evaluator = SoilModelica::compile().unwrap();
        let mut values = [
            186.,
            186.,
            0.465,
            0.28,
            0.116,
            1.325,
            0.10,
            980000.,
            760.,
            38.5_f64.to_radians(),
            2468.88,
            0.025,
            0.60,
            1.266,
            1.07,
            2468.88,
            0.,
        ];
        let loaded = evaluator.evaluate(values).unwrap();
        assert!(
            loaded[0] < 0. && loaded[1] < -200. && loaded[2] > 0. && loaded[3] > 0.,
            "loaded = {loaded:?}"
        );
        values[5] = -values[5];
        let opposite = evaluator.evaluate(values).unwrap();
        assert_eq!(loaded[0], opposite[0]);
        assert_eq!(loaded[1], -opposite[1]);
        assert!(loaded[4] > 0. && loaded[4] <= loaded[5] && loaded[6] > 0.);
        values[5] = -values[5];
        assert_eq!(loaded, evaluator.evaluate(values).unwrap());
        values[1] = 0.;
        let unloaded = evaluator.evaluate(values).unwrap();
        assert_eq!((unloaded[0], unloaded[1], unloaded[3]), (0., 0., 0.));
    }

    #[test]
    fn front_arc_sinkage_and_density_profile() {
        let evaluator = SoilModelica::compile().unwrap();
        // A slow sideways crawl, below the measured envelope, so the passive
        // soil reaction carries the lateral force.
        let deep = 1920. * 1.62;
        let mut values = [
            277.,
            277.,
            0.465,
            0.28,
            0.05,
            0.05,
            0.05,
            980000.,
            760.,
            38.5_f64.to_radians(),
            deep,
            0.025,
            0.60,
            0.3,
            1.07,
            deep,
            0.,
        ];
        let uniform = evaluator.evaluate(values).unwrap();
        // Bekker front-arc closed form for a linear pressure law.
        let expected =
            (3. * 277. / (2. * 2_f64.sqrt() * 980000. * 0.28 * 0.465_f64.sqrt())).powf(2. / 3.);
        assert!(
            (uniform[2] - expected).abs() < 1e-9,
            "sinkage = {}",
            uniform[2]
        );
        assert!((uniform[5] - 0.465 * 0.28 * 980000. * expected * expected / 2.).abs() < 1e-6);
        // Carrier's profile: the same strength, a looser surface layer.
        values[15] = 1300. * 1.62;
        values[16] = 0.18;
        let layered = evaluator.evaluate(values).unwrap();
        assert_eq!(layered[2], uniform[2]);
        assert!(layered[1].abs() < uniform[1].abs() && layered[1] < 0.);
        // A vanishing transition depth recovers the uniform deep soil.
        values[16] = 1e-9;
        let thin = evaluator.evaluate(values).unwrap();
        assert!((thin[1] - uniform[1]).abs() < 1e-6 * uniform[1].abs());
    }
}
