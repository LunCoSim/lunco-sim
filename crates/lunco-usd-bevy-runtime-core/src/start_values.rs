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

/// One authored attribute that starts with another value.
///
/// It is the general form of a start value: any attribute the scene authors,
/// such as an input of a script or a setting of a camera, by its prim path and
/// its USD name. Bodies and model parameters have their own forms above because
/// their values are given in the scene frame and by the model's names.
#[derive(Reflect, serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
#[reflect(Default)]
pub struct SceneStartAttribute {
    /// Prim path in the opened scene.
    pub path: String,
    /// USD name of an attribute that prim authors, such as `inputs:view`.
    pub name: String,
    /// The value as USD text in the attribute's own type and units: `12.5`,
    /// `true`, `(0, 1, 0)`. The quotes of a string or token and the `@` of an
    /// asset path may be left out.
    pub value: String,
}

impl SceneStartAttribute {
    /// Read `PRIM.ATTRIBUTE=VALUE`, the form of the `--set` launch option.
    pub fn parse(assignment: &str) -> Result<Self, String> {
        let wanted = "needs PRIM.ATTRIBUTE=VALUE, such as /World/Display.inputs:view=Track";
        let (target, value) = assignment
            .split_once('=')
            .ok_or_else(|| format!("`{assignment}` {wanted}"))?;
        // A prim path has no dot, so the first one after it begins the name.
        let (path, name) = target
            .split_once('.')
            .ok_or_else(|| format!("`{assignment}` {wanted}"))?;
        let (path, name) = (path.trim(), name.trim());
        if !path.starts_with('/') || name.is_empty() {
            return Err(format!("`{assignment}` {wanted}"));
        }
        Ok(Self {
            path: path.to_owned(),
            name: name.to_owned(),
            value: value.trim().to_owned(),
        })
    }

    /// The value as the document's attribute operation takes it for `type_name`.
    fn literal(&self, type_name: &str) -> String {
        let value = self.value.trim();
        let unquoted = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'));
        match type_name {
            // The operation takes a string's content itself.
            "string" => unquoted.unwrap_or(value).to_owned(),
            "token" if unquoted.is_none() => format!("\"{value}\""),
            "asset" if !value.starts_with('@') => format!("@{value}@"),
            _ => value.to_owned(),
        }
    }
}

/// Start values given when the application was launched (`--set`). They belong
/// to every opening of the startup scene in this run, and to nothing else.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct LaunchStartAttributes(pub Vec<SceneStartAttribute>);

impl LaunchStartAttributes {
    /// Every `--set PRIM.ATTRIBUTE=VALUE` of a command line.
    pub fn from_args(args: &[String]) -> Result<Self, String> {
        let mut attributes = Vec::new();
        let mut index = 0;
        while index < args.len() {
            let assignment = if args[index] == "--set" {
                index += 1;
                Some(args.get(index).map(String::as_str).unwrap_or_default())
            } else {
                args[index].strip_prefix("--set=")
            };
            if let Some(assignment) = assignment {
                attributes.push(
                    SceneStartAttribute::parse(assignment)
                        .map_err(|error| format!("`--set` {error}"))?,
                );
            }
            index += 1;
        }
        let request = SceneStartRequest {
            attributes: attributes.clone(),
            ..Default::default()
        };
        request
            .check()
            .map_err(|error| format!("`--set`: {error}"))?;
        Ok(Self(attributes))
    }
}

/// The complete start state requested for one scene opening.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SceneStartRequest {
    pub bodies: Vec<SceneStartBody>,
    pub parameters: Vec<SceneStartParameters>,
    pub attributes: Vec<SceneStartAttribute>,
    /// Some of the values were given at launch: a run that cannot use them ends.
    pub from_launch: bool,
}

impl SceneStartRequest {
    pub(crate) fn is_empty(&self) -> bool {
        self.bodies.is_empty() && self.parameters.is_empty() && self.attributes.is_empty()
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
        let mut seen = HashSet::new();
        for attribute in &self.attributes {
            let (path, name) = (attribute.path.as_str(), attribute.name.as_str());
            if name.is_empty() {
                return Err(format!("a start value of `{path}` names no attribute"));
            }
            if !seen.insert((path, name)) {
                return Err(format!("attribute `{name}` of `{path}` is given twice"));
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
    if let Some(reason) = document.parse_error() {
        return Err(StageInputError::Preparation(format!(
            "`{root_id}` is not valid USD: {reason}"
        )));
    }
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
    for attribute in &request.attributes {
        ops.push(attribute_op(reader, attribute)?);
    }
    Ok(ops)
}

/// An opinion on an attribute the scene authors, in that attribute's type.
fn attribute_op(
    reader: &dyn UsdReadObject,
    attribute: &SceneStartAttribute,
) -> Result<UsdOp, String> {
    let (path, name) = (attribute.path.as_str(), attribute.name.as_str());
    let prim = existing_prim(reader, path)?;
    // A start value replaces a value; it does not add an attribute, which a
    // misspelt name would otherwise do without any effect and without a word.
    let type_name = reader
        .attr_type_name(&prim, name)
        .ok_or_else(|| format!("`{path}` authors no attribute `{name}`"))?;
    if !reader.connections(&prim, name).is_empty() {
        return Err(format!(
            "`{name}` of `{path}` is connected, so its value comes from its source"
        ));
    }
    let value = attribute.literal(&type_name);
    if type_name != "string" {
        lunco_usd_authoring::author::parse_attribute_value(&type_name, &value).map_err(|_| {
            format!(
                "`{name}` of `{path}` is `{type_name}` and cannot be `{}`",
                attribute.value
            )
        })?;
    }
    Ok(UsdOp::SetAttribute {
        edit_target: LayerId::view(),
        path: path.to_owned(),
        name: name.to_owned(),
        type_name,
        value,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| (*arg).to_string()).collect()
    }

    #[test]
    fn a_launch_value_names_a_prim_an_attribute_and_a_value() {
        let launch = LaunchStartAttributes::from_args(&args(&[
            "luncosim",
            "--set",
            "/World/Display.inputs:view=Track",
            "--set=/World/Rig/Chase.lunco:cameraAim:offset=(55, 12, 45)",
            "--set",
            "/World/State.note=a = b.c",
        ]))
        .unwrap();
        let read: Vec<_> = launch
            .0
            .iter()
            .map(|a| (a.path.as_str(), a.name.as_str(), a.value.as_str()))
            .collect();
        assert_eq!(
            read,
            [
                ("/World/Display", "inputs:view", "Track"),
                ("/World/Rig/Chase", "lunco:cameraAim:offset", "(55, 12, 45)"),
                ("/World/State", "note", "a = b.c"),
            ]
        );
        assert_eq!(
            LaunchStartAttributes::from_args(&args(&["luncosim", "--scene", "a.usda"])),
            Ok(LaunchStartAttributes::default())
        );
        for bad in [
            vec!["luncosim", "--set"],
            vec!["luncosim", "--set", "/World/Display.inputs:view"],
            vec!["luncosim", "--set", "/World/Display=3"],
            vec!["luncosim", "--set", "Display.inputs:view=3"],
            vec!["luncosim", "--set", "/World/Display.=3"],
            vec!["luncosim", "--set=/A.b=1", "--set=/A.b=2"],
        ] {
            let error = LaunchStartAttributes::from_args(&args(&bad)).unwrap_err();
            assert!(error.contains("--set"), "{bad:?}: {error}");
        }
    }

    #[test]
    fn a_value_is_written_as_its_type_reads_it() {
        let value = |text: &str, type_name: &str| {
            SceneStartAttribute {
                value: text.to_owned(),
                ..Default::default()
            }
            .literal(type_name)
        };
        assert_eq!(value("Track", "token"), "\"Track\"");
        assert_eq!(value("\"Track\"", "token"), "\"Track\"");
        assert_eq!(value("\"two words\"", "string"), "two words");
        assert_eq!(value("two words", "string"), "two words");
        assert_eq!(value("sim/a.rhai", "asset"), "@sim/a.rhai@");
        assert_eq!(value("@sim/a.rhai@", "asset"), "@sim/a.rhai@");
        assert_eq!(value(" 12.5 ", "double"), "12.5");
        assert_eq!(value("(1, 2, 3)", "double3"), "(1, 2, 3)");
    }
}
