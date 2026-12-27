//! Connections that carry simulation values to shader parameters.
//!
//! A wire is authored on the drawn geometry, and the bound `Shader` prim
//! declares the parameter with its resting value. This module owns that rule:
//! the projection reads [`driven_shader_inputs`], and validation reads
//! [`stage_shader_wires`], which lists the wires that the rule leaves without a
//! reader.

use lunco_materials::to_snake_case;
use lunco_usd_bevy_stage::MaterialTerminal;
use lunco_usd_bevy_stage::read::UsdReadObject;
use openusd::sdf::Path as SdfPath;
use std::collections::{BTreeMap, BTreeSet};

/// A connection on an input of a `Shader` prim, from outside its material
/// network. One material shares one value, so the projection does not read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderPrimWire {
    pub shader: String,
    /// The input name without its `inputs:` prefix.
    pub input: String,
    pub source: String,
    /// The shader has WESL source, whose parameters geometry can drive.
    pub wesl: bool,
    /// The geometry that draws with this shader.
    pub geometry: Vec<String>,
}

/// A connected input on geometry that the bound WESL `Shader` prim does not
/// declare. Only the shader file can say whether it names a parameter: every
/// simulation port has the same `inputs:` spelling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndeclaredWire {
    pub geometry: String,
    /// The input name without its `inputs:` prefix.
    pub input: String,
    pub source: String,
    pub shader: String,
    /// Identifier of the shader's `info:wesl:sourceAsset`.
    pub source_asset: String,
    /// The `Shader` prim declares the parameter under its canonical name, which
    /// the geometry spells differently.
    pub declared: bool,
    /// The geometry is also a program, whose own input can have this name.
    pub program: bool,
}

/// Geometry drawn with a WESL shader. Only the shader file can say whether it
/// fits the terminal that the material connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawnShader {
    pub geometry: String,
    /// Identifier of the shader's `info:wesl:sourceAsset`.
    pub source_asset: String,
    /// The material connects `outputs:volume`.
    pub volume: bool,
}

/// What a stage says of its WESL shaders that needs a reader: the wires that
/// drive no shader parameter, and the shaders that geometry is drawn with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StageShaderWires {
    pub shader_prims: Vec<ShaderPrimWire>,
    pub undeclared: Vec<UndeclaredWire>,
    pub drawn: Vec<DrawnShader>,
}

/// The parameters that a `Shader` prim declares, by their canonical name.
fn declared_parameters(reader: &dyn UsdReadObject, shader_prim: &SdfPath) -> BTreeSet<String> {
    reader
        .attr_names(shader_prim)
        .iter()
        .filter_map(|attr| {
            attr.strip_prefix("inputs:")
                .map(|name| to_snake_case(name).into_owned())
        })
        .collect()
}

/// The connected inputs of a prim: name without `inputs:`, and first source.
fn connected_inputs(reader: &dyn UsdReadObject, prim: &SdfPath) -> Vec<(String, String)> {
    reader
        .attr_names(prim)
        .iter()
        .filter_map(|attr| {
            let name = attr.strip_prefix("inputs:")?;
            Some((name.to_owned(), reader.connection_source(prim, attr)?))
        })
        .collect()
}

/// The shader parameters this prim drives through a connection —
/// `float inputs:glow.connect = </Lander/LegPX_Spring.outputs:force>`.
///
/// The connection itself is not resolved here. `rewire_usd_connections` turns every
/// `inputs:*.connect` on every prim into a `SimConnection` regardless of target, and
/// this crate's shader-parameter port backend receives the write. This pass
/// identifies the shader parameters and whether the material must be private.
///
/// `inputs:` is the engine's spelling for every port, so the prim's connected inputs
/// must be intersected with the parameters the bound shader actually declares. A
/// landing leg carries `inputs:altitude` and `inputs:descent_rate` feeding its
/// Modelica strut model on the same prim that binds a material; those are simulation
/// wires and touch no uniform.
pub(crate) fn driven_shader_inputs(
    reader: &dyn UsdReadObject,
    prim: &SdfPath,
    shader_prim: &SdfPath,
) -> BTreeSet<String> {
    let declared = declared_parameters(reader, shader_prim);
    connected_inputs(reader, prim)
        .into_iter()
        .filter_map(|(name, _)| declared.contains(&name).then_some(name))
        .collect()
}

/// Whether the shader projection draws this prim with its bound material.
fn is_drawn(reader: &dyn UsdReadObject, prim: &SdfPath) -> bool {
    matches!(
        reader.type_name(prim).as_deref(),
        Some(
            "Mesh"
                | "Cube"
                | "Sphere"
                | "Cylinder"
                | "Cone"
                | "Capsule"
                | "Plane"
                | "NurbsPatch"
                | "BasisCurves"
                | "NurbsCurves"
        )
    ) || reader.has_api_schema(prim, "LunCoTerrainAPI")
}

fn is_shading_prim(reader: &dyn UsdReadObject, prim: &SdfPath) -> bool {
    matches!(
        reader.type_name(prim).as_deref(),
        Some("Material" | "Shader" | "NodeGraph")
    )
}

fn wesl_source(reader: &dyn UsdReadObject, shader: &SdfPath) -> Result<Option<String>, String> {
    Ok(reader
        .asset_identifier(shader, "info:wesl:sourceAsset")
        .map_err(|error| error.to_string())?
        .filter(|source| !source.is_empty()))
}

/// Every wire of the stage that no shader reads, and every shader in use.
pub fn stage_shader_wires(
    reader: &dyn UsdReadObject,
    prims: &[SdfPath],
) -> Result<StageShaderWires, String> {
    let mut wires = StageShaderWires::default();
    for prim in prims {
        let connected = connected_inputs(reader, prim);
        if reader.type_name(prim).as_deref() == Some("Shader") {
            let wesl = wesl_source(reader, prim)?.is_some();
            for (input, source) in connected {
                let shading = lunco_usd_bevy_stage::parent_prim_path(&source)
                    .is_some_and(|source| is_shading_prim(reader, &source));
                if !shading {
                    wires.shader_prims.push(ShaderPrimWire {
                        shader: prim.to_string(),
                        input,
                        source,
                        wesl,
                        geometry: Vec::new(),
                    });
                }
            }
            continue;
        }
        if !is_drawn(reader, prim) {
            continue;
        }
        // A malformed binding is the projection's own diagnostic.
        let Ok(Some(bound)) = reader.bound_terminal(prim) else {
            continue;
        };
        let shader = bound.path;
        let Some(source_asset) = wesl_source(reader, &shader)? else {
            continue;
        };
        wires.drawn.push(DrawnShader {
            geometry: prim.to_string(),
            source_asset: source_asset.clone(),
            volume: bound.terminal == MaterialTerminal::Volume,
        });
        let declared = declared_parameters(reader, &shader);
        let program = reader.has_api_schema(prim, "LunCoProgramAPI");
        for (input, source) in connected {
            if declared.contains(&input) {
                continue;
            }
            wires.undeclared.push(UndeclaredWire {
                geometry: prim.to_string(),
                declared: declared.contains(to_snake_case(&input).as_ref()),
                input,
                source,
                shader: shader.to_string(),
                source_asset: source_asset.clone(),
                program,
            });
        }
    }
    if wires.shader_prims.is_empty() {
        return Ok(wires);
    }
    let mut geometry = BTreeMap::<String, Vec<String>>::new();
    for prim in prims.iter().filter(|prim| is_drawn(reader, prim)) {
        if let Ok(Some(shader)) = reader.bound_shader(prim) {
            geometry
                .entry(shader.to_string())
                .or_default()
                .push(prim.to_string());
        }
    }
    for wire in &mut wires.shader_prims {
        wire.geometry = geometry.get(&wire.shader).cloned().unwrap_or_default();
    }
    Ok(wires)
}
