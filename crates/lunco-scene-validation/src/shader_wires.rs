//! Facts about shader files: connections that drive no parameter of them, and
//! shaders that do not fit the terminal of their material.
//!
//! `lunco-usd-sim-shader` owns the rule for which connections drive a
//! parameter. This module turns the rest into lint facts, and asks the shader
//! file whether an undeclared input names one of its parameters.

use crate::runtime_ui_lint::CompanionRead;
use crate::validate::ValidationReport;
use lunco_hooks::HookValue as H;
use lunco_materials::{ParamSchema, ShaderStage, validate_shader_stage};
use lunco_usd_sim_shader::wires::{ShaderPrimWire, UndeclaredWire};
use std::collections::BTreeMap;

/// The facts that [`read_shaders`] fills.
pub(crate) const PARAMETER_WIRES: &str = "shader_parameter_wires";
pub(crate) const STAGE_ERRORS: &str = "shader_stage_errors";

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

/// Read the shaders of a report with the caller's reader. The lint facts get the
/// undeclared wires that name a parameter, and the geometry whose shader the
/// renderer refuses for its stage. An input that the shader does not name is an
/// ordinary simulation port.
pub(crate) async fn read_shaders(
    report: &mut ValidationReport,
    read: impl Fn(String) -> CompanionRead,
) {
    let mut shaders = BTreeMap::<String, Result<String, String>>::new();
    let wires = std::mem::take(&mut report.shader_wires);
    let used = wires
        .drawn
        .iter()
        .map(|drawn| (&drawn.source_asset, &drawn.geometry))
        .chain(
            wires
                .undeclared
                .iter()
                .map(|wire| (&wire.source_asset, &wire.shader)),
        );
    for (source_asset, user) in used {
        if !shaders.contains_key(source_asset) {
            let source = read(source_asset.clone())
                .await
                .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string()));
            if let Err(error) = &source {
                report.errors.push(format!(
                    "shader `{source_asset}` of {user} cannot be read: {error}"
                ));
                report.ok = false;
            }
            shaders.insert(source_asset.clone(), source);
        }
    }
    let parameters = wires
        .undeclared
        .into_iter()
        .filter_map(|wire| {
            let source = shaders.get(&wire.source_asset)?.as_ref().ok()?;
            parameter_fact(&ParamSchema::parse(source)?, wire)
        })
        .collect();
    let refused = wires
        .drawn
        .into_iter()
        .filter_map(|drawn| {
            let source = shaders.get(&drawn.source_asset)?.as_ref().ok()?;
            let stage = if drawn.volume {
                ShaderStage::Volume
            } else {
                ShaderStage::Fragment
            };
            let error = validate_shader_stage(source, stage).err()?;
            Some(H::map([
                ("geometry", H::str(drawn.geometry)),
                ("shader_path", H::str(drawn.source_asset)),
                ("error", H::str(error.to_string())),
            ]))
        })
        .collect();
    if let Some(H::Map(entries)) = &mut report.lint_facts {
        for (fact, values) in [(PARAMETER_WIRES, parameters), (STAGE_ERRORS, refused)] {
            if let Some((_, existing)) = entries.iter_mut().find(|(key, _)| key == fact) {
                *existing = H::Array(values);
            }
        }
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
