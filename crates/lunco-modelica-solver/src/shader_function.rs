//! A Modelica model as a shader function.
//!
//! A shader reads the generated module like any other WESL module:
//!
//! ```wgsl
//! import super::modelica::cloud_lumps::{Inputs, evaluate};
//! let lump = evaluate(Inputs(x, y, z, turns)).lump;
//! ```
//!
//! The model holds equations between its inputs and outputs and nothing else: no
//! state, event, clock, table or implicit equation. Its parameters keep their
//! values. Every variable is one Real, which the shader holds in single precision,
//! so a model that needs exact whole numbers keeps them below 2^24.

use rumoca_ir_dae::{Dae, VariableCausality, VariableRole};
use std::fmt::Write;

/// Why a model is no shader function.
#[derive(Debug)]
pub struct ShaderFunctionError(String);

impl std::fmt::Display for ShaderFunctionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ShaderFunctionError {}

/// The WESL module of a compiled model. `class` is its qualified name.
pub fn wesl_module(dae: &Dae, class: &str) -> Result<String, ShaderFunctionError> {
    let refused = |reason: String| ShaderFunctionError(format!("{class}: {reason}"));
    let model = rumoca_sim::lower_dae_for_native_preparation(dae, &Default::default())
        .map_err(|error| refused(error.to_string()))?;
    if !model.external_tables.is_empty() {
        return Err(refused("a shader function has no tables".into()));
    }
    let problem = &model.problem;
    let owners = &problem.continuous.refresh_owners;
    let schedule = owners.native_assignment_schedule().ok_or_else(|| {
        let reason = owners
            .native_assignment_refusal()
            .map_or_else(String::new, |reason| format!(": {reason}"));
        refused(format!(
            "its equations do not give each output directly{reason}"
        ))
    })?;
    if !schedule.derived_outputs().is_empty() || !schedule.input_runs().is_empty() {
        return Err(refused(
            "a shader function has Real inputs and outputs only".into(),
        ));
    }
    let evaluation =
        rumoca_compile::codegen::render_wgsl_value_function(schedule, &model.pure_calls)
            .map_err(|error| refused(error.to_string()))?;

    let layout = &problem.layout;
    let inputs: Vec<String> = problem.solve_layout.input_scalar_names().iter().collect();
    let outputs: Vec<String> = dae.inspect(|view| {
        view.variables()
            .filter(|(_, variable)| {
                variable.role() != VariableRole::Input
                    && variable.causality() == VariableCausality::Output
            })
            .map(|(_, variable)| variable.name().as_str().to_owned())
            .collect()
    });
    if let Some(name) = inputs.iter().chain(&outputs).find(|name| !is_field(name)) {
        return Err(refused(format!(
            "`{name}` is no single Real with a plain name"
        )));
    }
    if inputs.is_empty() || outputs.is_empty() {
        return Err(refused(
            "a shader function has an input and an output".into(),
        ));
    }

    let mut arguments: Vec<String> = model.parameters.iter().map(|v| format!("{v:?}")).collect();
    arguments.resize(layout.p_scalars(), "0.0".into());
    for name in &inputs {
        let index = problem
            .solve_layout
            .input_parameter_index(name)
            .filter(|index| *index < arguments.len())
            .ok_or_else(|| refused(format!("input `{name}` has no place")))?;
        arguments[index] = format!("inputs.{name}");
    }
    let results = outputs
        .iter()
        .map(|name| match layout.binding(name) {
            Some(rumoca_ir_solve::ScalarSlot::Y { index, .. }) => Ok(format!("y[{index}]")),
            _ => Err(refused(format!("output `{name}` is not calculated"))),
        })
        .collect::<Result<Vec<_>, _>>()?;

    let fields = |names: &[String]| {
        names.iter().fold(String::new(), |mut fields, name| {
            // Writing to a String does not fail.
            let _ = writeln!(fields, "    {name}: f32,");
            fields
        })
    };
    let mut module = format!(
        "//! Generated from the Modelica model {class} by
//! `cargo run -p lunco-modelica-solver --example gen_shader_functions`.
//! Change the model, not this file.

struct Inputs {{
{}}}

struct Outputs {{
{}}}

fn evaluate(inputs: Inputs) -> Outputs {{
    let y = rumoca_evaluate(array<f32, {}>({}), 0.0);
    return Outputs({});
}}
",
        fields(&inputs),
        fields(&outputs),
        arguments.len().max(1),
        arguments.join(", "),
        results.join(", "),
    );
    for line in evaluation.lines().map(str::trim_end) {
        if !line.is_empty() {
            module += line;
            module.push('\n');
        }
    }
    Ok(module)
}

fn is_field(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::wesl_module;

    fn module(source: &str) -> Result<String, String> {
        let mut session = rumoca_compile::Session::default();
        session.update_document("probe.mo", source);
        let model = session.compile_model("Probe").map_err(|e| e.to_string())?;
        wesl_module(&model.dae, "Probe").map_err(|e| e.to_string())
    }

    #[test]
    fn a_model_of_equations_becomes_a_function_of_its_inputs() {
        let wesl = module(
            "model Probe input Real a, b; parameter Real k = 3; output Real sum, twice; protected Real s; equation s = a + k*b; sum = s; twice = 2*s; end Probe;",
        )
        .expect("a shader function");
        assert!(
            wesl.contains("struct Inputs {\n    a: f32,\n    b: f32,\n}"),
            "{wesl}"
        );
        assert!(
            wesl.contains("struct Outputs {\n    sum: f32,\n    twice: f32,\n}"),
            "{wesl}"
        );
        assert!(wesl.contains("(3.0, inputs.a, inputs.b), 0.0)"), "{wesl}");
    }

    #[test]
    fn a_model_with_a_state_or_a_vector_is_refused() {
        for source in [
            "model Probe input Real a; output Real x(start = 0, fixed = true); equation der(x) = a - x; end Probe;",
            "model Probe input Real a[2]; output Real x; equation x = a[1] + a[2]; end Probe;",
        ] {
            let refusal = module(source).expect_err("no shader function");
            assert!(refusal.starts_with("Probe: "), "{refusal}");
        }
    }
}
