//! The state a scene is opened with: model parameters, body poses and body
//! velocities that replace the authored ones for that run of the scene.
//!
//! Each of these is already an authored USD attribute that the projection reads
//! while it builds the scene. Start values are therefore opinions on those same
//! attributes, kept in the session layer of the scene's stage: they are in place
//! before the first simulation step because nothing is built without them, and
//! they never enter the document, its history or its saved files.
//!
//! The values are checked against the composed scene while it is being prepared,
//! before the running scene is torn down.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use bevy::asset::AssetServer;
use bevy::math::{DMat4, DQuat, DVec3};
use bevy::prelude::*;
use lunco_scene_authoring::local_pose::local_pose_ops;
use lunco_usd_bevy_core::program::MODELICA_PARAMETER_PREFIX;
use lunco_usd_bevy_stage::canonical::CanonicalStage;
use lunco_usd_bevy_stage::{UsdReadObject, stage_convention};
use lunco_usd_document::document::{DocumentStageInput, LayerId, UsdDocument, UsdOp};
use openusd::sdf::{Data, Path as SdfPath, Value};

const RIGID_BODY_API: &str = "PhysicsRigidBodyAPI";
const PROGRAM_API: &str = "LunCoProgramAPI";
const LINEAR_VELOCITY: &str = "physics:velocity";
const ANGULAR_VELOCITY: &str = "physics:angularVelocity";
const INPUT_PREFIX: &str = "inputs:";

/// Pose and velocity one rigid body starts with. An omitted field keeps the
/// authored value. All fields use the scene frame (metres, Y up), as
/// `world_pose` reports it.
#[derive(Reflect, serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
#[reflect(Default)]
pub struct SceneStartBody {
    /// Prim path of the rigid body in the opened scene.
    pub path: String,
    /// Position in metres.
    pub position: Option<[f64; 3]>,
    /// Orientation quaternion, `[x, y, z, w]`.
    pub rotation: Option<[f64; 4]>,
    /// Linear velocity in metres per second.
    pub velocity: Option<[f64; 3]>,
    /// Angular velocity in radians per second.
    pub angular_velocity: Option<[f64; 3]>,
}

/// Parameter values one Modelica program starts with.
#[derive(Reflect, serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
#[reflect(Default)]
pub struct SceneStartParameters {
    /// Prim path of the program in the opened scene.
    pub path: String,
    /// `(parameter_name, value)` pairs. The scene must author each parameter,
    /// as `parameters:<name>` or as an unconnected `inputs:<name>`.
    pub values: Vec<(String, f64)>,
}

/// The complete start state requested for one scene opening.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SceneStartRequest {
    pub bodies: Vec<SceneStartBody>,
    pub parameters: Vec<SceneStartParameters>,
}

impl SceneStartRequest {
    pub(crate) fn is_empty(&self) -> bool {
        self.bodies.is_empty() && self.parameters.is_empty()
    }

    /// Refuse what is wrong whatever the scene contains.
    pub(crate) fn check(&self) -> Result<(), String> {
        let mut seen = HashSet::new();
        for body in &self.bodies {
            let path = &body.path;
            if !seen.insert(path.as_str()) {
                return Err(format!("body `{path}` is given twice"));
            }
            let vectors = [
                ("position", body.position.as_ref().map(|v| v.as_slice())),
                ("rotation", body.rotation.as_ref().map(|v| v.as_slice())),
                ("velocity", body.velocity.as_ref().map(|v| v.as_slice())),
                (
                    "angular_velocity",
                    body.angular_velocity.as_ref().map(|v| v.as_slice()),
                ),
            ];
            if vectors.iter().all(|(_, value)| value.is_none()) {
                return Err(format!("body `{path}` has no start value"));
            }
            for (name, value) in vectors {
                if value.is_some_and(|value| value.iter().any(|v| !v.is_finite())) {
                    return Err(format!("{name} of body `{path}` is not finite"));
                }
            }
            if body
                .rotation
                .is_some_and(|q| (DQuat::from_array(q).length() - 1.0).abs() > 1e-3)
            {
                return Err(format!(
                    "rotation of body `{path}` is not a unit quaternion [x, y, z, w]"
                ));
            }
        }
        let mut seen = HashSet::new();
        for program in &self.parameters {
            let path = &program.path;
            if program.values.is_empty() {
                return Err(format!("program `{path}` has no start value"));
            }
            for (name, value) in &program.values {
                if !seen.insert((path.as_str(), name.as_str())) {
                    return Err(format!("parameter `{name}` of `{path}` is given twice"));
                }
                if !value.is_finite() {
                    return Err(format!("parameter `{name}` of `{path}` is not finite"));
                }
            }
        }
        Ok(())
    }
}

/// Why a scene could not be prepared for opening.
pub(crate) enum StageInputError {
    /// The document's own layers could not be prepared.
    Preparation(String),
    /// The start values do not fit the scene.
    StartValues(String),
}

/// A prepared stage input and the start values that belong to it.
pub(crate) struct PreparedStageInput {
    pub input: DocumentStageInput,
    pub start_values: Option<Arc<Data>>,
}

/// Prepare a document's stage input on a worker, with its start values checked
/// against the scene they are for.
pub(crate) fn prepare_stage_input(
    document: &UsdDocument,
    root_id: &str,
    request: &SceneStartRequest,
    server: &AssetServer,
    roots: &lunco_assets_core::TwinRoots,
) -> Result<PreparedStageInput, StageInputError> {
    let input = document
        .capture_stage_input(root_id, false)
        .map_err(|error| StageInputError::Preparation(error.to_string()))?;
    let start_values = if request.is_empty() {
        None
    } else {
        // Referenced vehicles are addressable only in the composed scene, so
        // the checks need its whole layer closure.
        let origin = lunco_assets_core::asset_path::load_asset_path(root_id, None, None, None)
            .map_err(|error| StageInputError::Preparation(error.to_string()))?;
        let recipe = bevy::tasks::block_on(
            lunco_usd_bevy_stage::compose::fetch_stage_recipe_from_asset_reader(
                server,
                origin,
                input.recipe.clone(),
                &HashMap::new(),
                Some(roots),
                lunco_usd_compose::recipe::StageClosureLimits::default(),
            ),
        )
        .map_err(|error| StageInputError::Preparation(error.to_string()))?;
        let ops = {
            let stage = CanonicalStage::from_recipe(&recipe)
                .map_err(|error| StageInputError::Preparation(error.to_string()))?;
            start_value_ops(&stage.view(), request).map_err(StageInputError::StartValues)?
        };
        let layer = document
            .overlay_from_ops(recipe, ops)
            .map_err(|error| StageInputError::StartValues(error.to_string()))?;
        Some(Arc::new(layer))
    };
    Ok(PreparedStageInput {
        input,
        start_values,
    })
}

/// Lower a request to typed opinions on the attributes the projection reads.
fn start_value_ops(
    reader: &dyn UsdReadObject,
    request: &SceneStartRequest,
) -> Result<Vec<UsdOp>, String> {
    let mut ops = body_ops(reader, &request.bodies)?;
    for program in &request.parameters {
        parameter_ops(reader, program, &mut ops)?;
    }
    Ok(ops)
}

fn existing_prim(reader: &dyn UsdReadObject, path: &str) -> Result<SdfPath, String> {
    let prim =
        SdfPath::new(path).map_err(|error| format!("`{path}` is not a prim path: {error}"))?;
    if prim.is_property() || !reader.has_prim(&prim) {
        return Err(format!("the scene has no prim `{path}`"));
    }
    Ok(prim)
}

fn body_ops(reader: &dyn UsdReadObject, bodies: &[SceneStartBody]) -> Result<Vec<UsdOp>, String> {
    let mut prims = Vec::with_capacity(bodies.len());
    for body in bodies {
        let prim = existing_prim(reader, &body.path)?;
        if !reader.has_api_schema(&prim, RIGID_BODY_API) {
            return Err(format!("`{}` is not a rigid body", body.path));
        }
        prims.push((prim, body));
    }
    // A body under another given body starts relative to that body's start pose.
    prims.sort_by_key(|(prim, _)| prim.as_str().matches('/').count());

    let convention = stage_convention(reader).map_err(|error| error.to_string())?;
    let mut placed: BTreeMap<String, (DMat4, DMat4)> = BTreeMap::new();
    let mut ops = Vec::new();
    for (prim, body) in prims {
        let path = body.path.as_str();
        let authored = world_matrix(reader, &prim)?;
        let moved_by = nearest_placed(&placed, &prim);
        let inherited = moved_by * authored;
        let (scale, rotation, translation) = inherited.to_scale_rotation_translation();
        let world_rotation = body
            .rotation
            .map_or(rotation, |q| DQuat::from_array(q).normalize());
        let world_position = body.position.map_or(translation, DVec3::from_array);
        if body.position.is_some() || body.rotation.is_some() {
            let parent = match prim.parent().filter(|parent| !parent.is_abs_root()) {
                Some(parent) if !resets_stack(reader, &prim)? => {
                    moved_by * world_matrix(reader, &parent)?
                }
                _ => DMat4::IDENTITY,
            };
            let (_, parent_rotation, _) = parent.to_scale_rotation_translation();
            ops.extend(local_pose_ops(
                reader,
                &LayerId::view(),
                path,
                0.0,
                body.position
                    .map(|_| parent.inverse().transform_point3(world_position)),
                body.rotation
                    .map(|_| (parent_rotation.inverse() * world_rotation).normalize()),
                None,
            )?);
            let start =
                DMat4::from_scale_rotation_translation(scale, world_rotation, world_position);
            placed.insert(prim.as_str().to_owned(), (authored, start));
        }
        // UsdPhysics states both velocities about the body's own axes, the
        // angular one in degrees per second.
        let to_body = world_rotation.inverse();
        let metres_per_unit = convention.length(1.0);
        for (name, value) in [
            (
                LINEAR_VELOCITY,
                body.velocity
                    .map(|v| to_body * DVec3::from_array(v) / metres_per_unit),
            ),
            (
                ANGULAR_VELOCITY,
                body.angular_velocity
                    .map(|v| to_body * DVec3::from_array(v) * (180.0 / std::f64::consts::PI)),
            ),
        ] {
            let Some(value) = value else { continue };
            // The schema stores both as `vector3f`; this is the one narrowing.
            let schema = value.as_vec3();
            if !schema.is_finite() {
                return Err(format!("{name} of `{path}` is too large"));
            }
            ops.push(set_attribute(
                path,
                name,
                "vector3f",
                Value::from(schema.to_array()),
            )?);
        }
    }
    Ok(ops)
}

fn world_matrix(reader: &dyn UsdReadObject, prim: &SdfPath) -> Result<DMat4, String> {
    let matrix = lunco_usd_bevy_stage::world_transform_matrix_d_at(reader, prim, 0.0)
        .map_err(|error| error.to_string())?;
    if matrix.determinant() == 0.0 {
        return Err(format!("`{prim}` has a singular transform"));
    }
    Ok(matrix)
}

fn resets_stack(reader: &dyn UsdReadObject, prim: &SdfPath) -> Result<bool, String> {
    reader
        .resets_xform_stack(prim)
        .map_err(|error| error.to_string())
}

/// How far the nearest given ancestor body moves everything below it.
fn nearest_placed(placed: &BTreeMap<String, (DMat4, DMat4)>, prim: &SdfPath) -> DMat4 {
    let mut ancestor = prim.parent();
    while let Some(path) = ancestor {
        if let Some((authored, start)) = placed.get(path.as_str()) {
            return *start * authored.inverse();
        }
        ancestor = path.parent();
    }
    DMat4::IDENTITY
}

fn parameter_ops(
    reader: &dyn UsdReadObject,
    program: &SceneStartParameters,
    ops: &mut Vec<UsdOp>,
) -> Result<(), String> {
    let path = program.path.as_str();
    let prim = existing_prim(reader, path)?;
    if !reader.has_api_schema(&prim, PROGRAM_API) {
        return Err(format!("`{path}` is not a program with parameters"));
    }
    for (name, value) in &program.values {
        let parameter = format!("{MODELICA_PARAMETER_PREFIX}{name}");
        let input = format!("{INPUT_PREFIX}{name}");
        let attribute = if reader.attr_value(&prim, &parameter).is_some() {
            parameter
        } else if !reader.connections(&prim, &input).is_empty() {
            return Err(format!(
                "`{name}` of `{path}` is a connected input, so its start value comes from its source"
            ));
        } else if reader.attr_value(&prim, &input).is_some() {
            input
        } else {
            return Err(format!("`{path}` has no parameter `{name}`"));
        };
        let type_name = reader
            .attr_type_name(&prim, &attribute)
            .ok_or_else(|| format!("parameter `{name}` of `{path}` has no type"))?;
        let not_representable =
            || format!("parameter `{name}` of `{path}` is `{type_name}` and cannot be {value}");
        let whole = value.fract() == 0.0;
        let typed = match type_name.as_str() {
            "double" => Value::Double(*value),
            "float" if (*value as f32).is_finite() => Value::Float(*value as f32),
            "int" if whole && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(value) => {
                Value::Int(*value as i32)
            }
            // Beyond 2^53 a double no longer names one integer.
            "int64" if whole && value.abs() <= 9_007_199_254_740_992.0 => {
                Value::Int64(*value as i64)
            }
            _ => return Err(not_representable()),
        };
        ops.push(set_attribute(path, &attribute, &type_name, typed)?);
    }
    Ok(())
}

fn set_attribute(path: &str, name: &str, type_name: &str, value: Value) -> Result<UsdOp, String> {
    Ok(UsdOp::SetAttribute {
        edit_target: LayerId::view(),
        path: path.to_owned(),
        name: name.to_owned(),
        type_name: type_name.to_owned(),
        value: openusd::usda::TextWriter::value_to_string(&value)
            .map_err(|error| error.to_string())?,
    })
}
