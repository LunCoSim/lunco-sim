//! Facts about connections that drive no shader parameter.
//!
//! `lunco-usd-sim-shader` owns the rule for which connections drive a
//! parameter. This module turns the rest into lint facts, and asks the shader
//! file whether an undeclared input names one of its parameters.

use crate::runtime_ui_lint::CompanionRead;
use crate::validate::ValidationReport;
use lunco_hooks::HookValue as H;
use lunco_materials::ParamSchema;
use lunco_usd_sim_shader::wires::{ShaderPrimWire, UndeclaredWire};
use std::collections::BTreeMap;

/// The fact that [`read_parameters`] fills.
pub(crate) const PARAMETER_WIRES: &str = "shader_parameter_wires";

/// Connections on `Shader` prims, which the projection does not read.
pub(crate) fn shader_prim_facts(wires: Vec<ShaderPrimWire>) -> H {
    H::Array(
        wires
            .into_iter()
            .map(|wire| {
                H::map([
                    ("shader", H::str(wire.shader)),
                    ("input", H::str(wire.input)),
                    ("source", H::str(wire.source)),
                    ("wesl", H::Bool(wire.wesl)),
                    (
                        "geometry",
                        H::Array(wire.geometry.into_iter().map(H::str).collect()),
                    ),
                ])
            })
            .collect(),
    )
}

/// Read the shader of each undeclared wire of a report with the caller's
/// reader, and add the wires that name a parameter of it to the lint facts. An
/// input that the shader does not name is an ordinary simulation port.
pub(crate) async fn read_parameters(
    report: &mut ValidationReport,
    read: impl Fn(String) -> CompanionRead,
) {
    let mut shaders = BTreeMap::<String, Result<Option<ParamSchema>, String>>::new();
    let mut facts = Vec::new();
    for wire in std::mem::take(&mut report.undeclared_shader_wires) {
        if !shaders.contains_key(&wire.source_asset) {
            let schema = read(wire.source_asset.clone())
                .await
                .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string()))
                .map(|source| ParamSchema::parse(&source));
            if let Err(error) = &schema {
                report.errors.push(format!(
                    "shader `{}` of {} cannot be read: {error}",
                    wire.source_asset, wire.shader
                ));
                report.ok = false;
            }
            shaders.insert(wire.source_asset.clone(), schema);
        }
        if let Some(Ok(Some(schema))) = shaders.get(&wire.source_asset) {
            facts.extend(parameter_fact(schema, wire));
        }
    }
    if let Some(H::Map(entries)) = &mut report.lint_facts
        && let Some((_, existing)) = entries.iter_mut().find(|(key, _)| key == PARAMETER_WIRES)
    {
        *existing = H::Array(facts);
    }
}

fn parameter_fact(schema: &ParamSchema, wire: UndeclaredWire) -> Option<H> {
    let parameter = lunco_materials::to_snake_case(&wire.input).into_owned();
    let field = schema.field(&parameter)?;
    Some(H::map([
        ("geometry", H::str(wire.geometry)),
        ("input", H::str(wire.input)),
        ("source", H::str(wire.source)),
        ("shader", H::str(wire.shader)),
        ("shader_path", H::str(wire.source_asset)),
        (
            "scalar",
            H::Bool(field.ty == lunco_materials::ParamType::F32),
        ),
        ("declared", H::Bool(wire.declared)),
        ("program", H::Bool(wire.program)),
        ("parameter", H::str(parameter)),
    ]))
}
