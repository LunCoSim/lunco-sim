//! Media for the path tracer: what fills a geometry whose material connects
//! `outputs:volume`.
//!
//! The rasterizer draws such a [`ShaderLook`] with its WESL shader. The path
//! tracer traces the same parameters as a [`RaytracingMedium`]. A medium that
//! it cannot trace is refused by name and never left out of a picture.

use bevy::prelude::*;
use bevy::render::Extract;
use bevy::render::sync_world::{MainEntity, MainEntityHashMap};
use bevy::solari::pathtracer::PathtracerOverruns;
use bevy::solari::scene::{
    RaytracingMedium, RaytracingMediumContent, RaytracingMediumShape, RaytracingOrder,
};
use lunco_materials::medium::{BOUND_HALF_PARAM, BOUND_SHAPE_PARAM};
use lunco_materials::{
    FIELD_MEDIUM_CAPABILITY, MediumBound, ParamValue, ShaderLook, ShaderLookSourceInterface,
    UNIFORM_MEDIUM_CAPABILITY,
};
use std::ops::Range;

use crate::ShaderMaterial;
use crate::traced_functions::TracedFunction;

/// The largest optical depth along the longest line through one even medium.
/// Light that scatters in a thicker one mostly ends at the path tracer's limit
/// of 256 events, and the picture would lack it.
const MAX_OPTICAL_DEPTH: f64 = 128.0;

/// The largest majorant times length of a ray through a medium that is a
/// function: `MAX_MAJORANT_DEPTH` in `media.wesl` of the path tracer. Such a
/// medium is mostly thinner than its majorant.
const MAX_MAJORANT_DEPTH: u32 = 256;

/// What a custom shader look is to the path tracer.
#[derive(Debug, PartialEq)]
pub(crate) enum MediumAdmission {
    /// The shader draws a surface.
    Surface,
    /// The volume shader is not ready for the path tracer yet.
    Pending,
    /// The bound has no volume. The flame of an engine that has not run yet is
    /// such a medium: the simulation drives the size of its geometry.
    Empty,
    Medium(RaytracingMedium),
}

/// The medium of a look, from the parameters of its material. `field` is what
/// the path tracer knows of the functions of the look's shader. An error
/// completes the sentence that starts with the geometry's name.
pub(crate) fn admit_medium(
    look: &ShaderLook,
    source: Option<&ShaderLookSourceInterface>,
    material: &ShaderMaterial,
    field: TracedFunction,
    transform: &GlobalTransform,
) -> Result<MediumAdmission, String> {
    let declares =
        |capability: &str| source.is_some_and(|source| source.capabilities.contains(capability));
    let uniform = declares(UNIFORM_MEDIUM_CAPABILITY);
    let function = declares(FIELD_MEDIUM_CAPABILITY);
    if !look.medium {
        return if uniform || function {
            Err(format!(
                "has the medium shader `{}` on outputs:surface; a medium is connected to outputs:volume",
                look.shader
            ))
        } else {
            Ok(MediumAdmission::Surface)
        };
    }
    let Some(source) = source else {
        return Ok(MediumAdmission::Pending);
    };
    // Its error names the line, so it comes before the general one.
    if function && let TracedFunction::Broken(problem) = field {
        return Err(problem);
    }
    if !source.source_valid {
        return Err(format!(
            "has the volume shader `{}`, which did not load or is not valid",
            look.shader
        ));
    }
    if !uniform && !function {
        return Err(format!(
            "has the volume shader `{}`, which the path tracer cannot trace: it does not declare the capability {UNIFORM_MEDIUM_CAPABILITY} or {FIELD_MEDIUM_CAPABILITY}",
            look.shader
        ));
    }

    let values = &material.values;
    let value = |name: &str| values.get(name).or_else(|| source.defaults.get(name));
    let missing = |name: &str| format!("has a medium without a usable input `{name}`");
    let scalar = |name: &str| match value(name) {
        Some(ParamValue::F32(value)) => Ok(*value),
        _ => Err(missing(name)),
    };
    let vector = |name: &str| match value(name) {
        Some(ParamValue::Vec3([x, y, z]) | ParamValue::Vec4([x, y, z, _])) => Ok([*x, *y, *z]),
        _ => Err(missing(name)),
    };
    let bound = MediumBound::from_params(scalar(BOUND_SHAPE_PARAM)?, vector(BOUND_HALF_PARAM)?)
        .ok_or_else(|| missing(BOUND_SHAPE_PARAM))?;
    let content = if function {
        let TracedFunction::Ready(kind) = field else {
            return Ok(MediumAdmission::Pending);
        };
        if transform.affine().matrix3.determinant() == 0.0 {
            return Ok(MediumAdmission::Empty);
        }
        RaytracingMediumContent::Field {
            kind,
            // The block may hold integers, so it stays bits.
            parameters: material
                .raw
                .map(|vector| UVec4::from_array(vector.to_array().map(f32::to_bits))),
        }
    } else {
        RaytracingMediumContent::Even {
            extinction: scalar("extinction")?,
            albedo: Vec3::from_array(vector("albedo")?),
            asymmetry: scalar("asymmetry")?,
            emission: Vec3::from_array(vector("emission")?),
        }
    };
    let medium = RaytracingMedium {
        shape: match bound {
            MediumBound::Sphere { radius } => RaytracingMediumShape::Sphere {
                radius: radius as f32,
            },
            MediumBound::Cylinder {
                radius,
                half_height,
            } => RaytracingMediumShape::Cylinder {
                radius: radius as f32,
                half_height: half_height as f32,
            },
            MediumBound::Cube { half_size } => RaytracingMediumShape::Cuboid {
                half_size: Vec3::splat(half_size as f32),
            },
        },
        content,
        sampled_as_light: look.volume_light,
    };
    medium.check(transform)?;
    if let RaytracingMediumContent::Even { extinction, .. } = medium.content {
        let depth = f64::from(extinction) * longest_chord(bound, transform);
        if depth.is_nan() || depth > MAX_OPTICAL_DEPTH {
            return Err(format!(
                "has a medium with an optical depth of {depth:.0}, and the path tracer draws up to {MAX_OPTICAL_DEPTH:.0}: lower its extinction or its size"
            ));
        }
    }
    Ok(MediumAdmission::Medium(medium))
}

/// The longest straight line inside a bound, in world metres.
fn longest_chord(bound: MediumBound, transform: &GlobalTransform) -> f64 {
    let axes = transform.affine().matrix3;
    let [x, y, z] = [axes.x_axis, axes.y_axis, axes.z_axis].map(|axis| axis.as_dvec3());
    match bound {
        MediumBound::Sphere { radius } => 2.0 * radius * x.length().max(y.length()).max(z.length()),
        MediumBound::Cylinder {
            radius,
            half_height,
        } => 2.0 * (radius * x.length().max(z.length())).hypot(half_height * y.length()),
        MediumBound::Cube { half_size } => {
            let diagonals = [x + y + z, x + y - z, x - y + z, x - y - z];
            2.0 * half_size
                * diagonals
                    .iter()
                    .fold(0.0, |longest: f64, line| longest.max(line.length()))
        }
    }
}

/// The geometry that the current picture traces as a medium, and its name for
/// an error. The forward pass over the traced picture leaves it out.
#[derive(Resource, Default)]
pub(crate) struct TracedMedia(MainEntityHashMap<String>);

impl TracedMedia {
    pub(crate) fn contains(&self, entity: &MainEntity) -> bool {
        self.0.contains_key(entity)
    }

    /// The prim path of a medium, or its entity if it has none.
    pub(crate) fn name(&self, entity: Entity) -> String {
        match self.0.get(&MainEntity::from(entity)) {
            Some(path) if !path.is_empty() => format!("`{path}`"),
            _ => format!("Entity {entity}"),
        }
    }
}

pub(crate) fn extract_traced_media(
    media: Extract<Query<(Entity, Option<&RaytracingOrder>), With<RaytracingMedium>>>,
    mut traced: ResMut<TracedMedia>,
) {
    traced.0.clear();
    traced.0.extend(media.iter().map(|(entity, order)| {
        let path = order.map(|order| order.0.clone()).unwrap_or_default();
        (MainEntity::from(entity), path)
    }));
}

/// Why an image that has all its samples lacks light, if it does. `name` gives
/// the name of the medium at a place in the counts.
pub(crate) fn overrun_problem(
    overruns: &PathtracerOverruns,
    name: impl Fn(usize) -> String,
) -> Option<String> {
    if overruns.passed_backs > 0 {
        return Some(format!(
            "{} camera rays of the path tracer ended behind more than 64 backs of one-sided surfaces, so the picture lacks their light: make those surfaces doubleSided or hide them",
            overruns.passed_backs
        ));
    }
    for (index, medium) in overruns.media.iter().enumerate() {
        let problem = if medium.invalid_samples > 0 {
            format!(
                "has a medium shader that returned a value that is not a number or not allowed, on {} paths: extinction, majorant and emission are zero or more, albedo is 0 to 1, asymmetry -0.95 to 0.95",
                medium.invalid_samples
            )
        } else if medium.above_majorant > 0 {
            format!(
                "has a medium shader with an extinction above its majorant, on {} paths, so the picture shows the medium too thin: medium_majorant must be a limit for all of medium_at",
                medium.above_majorant
            )
        } else if medium.too_thick > 0 {
            format!(
                "has a medium with a majorant times length over {MAX_MAJORANT_DEPTH}, on {} paths: lower its extinction or its size, or return a closer medium_majorant",
                medium.too_thick
            )
        } else if medium.tracking_steps > 0 {
            format!(
                "has a medium that {} paths did not cross in 512 steps: lower its extinction or its size, or return a closer medium_majorant",
                medium.tracking_steps
            )
        } else {
            continue;
        };
        return Some(format!("{} {problem}", name(index)));
    }
    if overruns.cut_outs > 0 {
        return Some(format!(
            "{} paths of the path tracer met more than 64 holes of surface shaders on one ray, so the picture lacks their light: hide some of those surfaces",
            overruns.cut_outs
        ));
    }
    (overruns.field_evaluations > 0).then(|| {
        format!(
            "{} paths of the path tracer ended after 4096 calls of medium shaders, so the picture lacks their light: lower the extinction of the media, or return a closer medium_majorant",
            overruns.field_evaluations
        )
    })
}

/// The ranges of a list between the entries that are left out.
pub(crate) fn kept_ranges(left_out: impl Iterator<Item = bool>) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (index, left_out) in left_out.enumerate() {
        if left_out {
            continue;
        }
        match ranges.last_mut() {
            Some(range) if range.end == index => range.end += 1,
            _ => ranges.push(index..index + 1),
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::solari::pathtracer::MediumOverruns;
    use std::collections::BTreeMap;

    const FOG: &str = "shaders/uniform_medium.wesl";

    fn source() -> ShaderLookSourceInterface {
        ShaderLookSourceInterface {
            shader: FOG.into(),
            source_valid: true,
            capabilities: [UNIFORM_MEDIUM_CAPABILITY.to_owned()].into(),
            defaults: [
                ("extinction".to_owned(), ParamValue::F32(0.0)),
                ("asymmetry".to_owned(), ParamValue::F32(0.0)),
                ("albedo".to_owned(), ParamValue::Vec3([1.0; 3])),
                ("emission".to_owned(), ParamValue::Vec3([0.0; 3])),
            ]
            .into(),
            ..default()
        }
    }

    fn volume() -> ShaderLook {
        let mut look = ShaderLook::new(FOG);
        look.medium = true;
        look
    }

    fn values(bound: MediumBound, extinction: f32) -> BTreeMap<String, ParamValue> {
        bound
            .params()
            .into_iter()
            .chain([("extinction", ParamValue::F32(extinction))])
            .map(|(name, value)| (name.to_owned(), value))
            .collect()
    }

    fn material(values: BTreeMap<String, ParamValue>) -> ShaderMaterial {
        ShaderMaterial {
            values,
            ..default()
        }
    }

    fn admit(
        bound: MediumBound,
        extinction: f32,
        transform: Transform,
    ) -> Result<MediumAdmission, String> {
        admit_medium(
            &volume(),
            Some(&source()),
            &material(values(bound, extinction)),
            TracedFunction::Pending,
            &transform.into(),
        )
    }

    const BALL: MediumBound = MediumBound::Sphere { radius: 2.0 };

    #[test]
    fn a_volume_look_becomes_the_medium_of_its_parameters() {
        let mut values = values(BALL, 0.25);
        values.insert("albedo".into(), ParamValue::Vec4([0.9, 0.8, 0.7, 1.0]));
        let material = material(values);
        let still = GlobalTransform::IDENTITY;
        assert_eq!(
            admit_medium(
                &volume(),
                Some(&source()),
                &material,
                TracedFunction::Pending,
                &still
            ),
            Ok(MediumAdmission::Medium(RaytracingMedium {
                shape: RaytracingMediumShape::Sphere { radius: 2.0 },
                content: RaytracingMediumContent::Even {
                    extinction: 0.25,
                    albedo: Vec3::new(0.9, 0.8, 0.7),
                    asymmetry: 0.0,
                    emission: Vec3::ZERO,
                },
                sampled_as_light: false,
            }))
        );
        let mut light = volume();
        light.volume_light = true;
        let admitted = admit_medium(
            &light,
            Some(&source()),
            &material,
            TracedFunction::Pending,
            &still,
        );
        assert!(
            matches!(admitted, Ok(MediumAdmission::Medium(medium)) if medium.sampled_as_light),
            "{admitted:?}"
        );
        assert_eq!(
            admit_medium(&volume(), None, &material, TracedFunction::Pending, &still),
            Ok(MediumAdmission::Pending)
        );
    }

    #[test]
    fn a_function_becomes_a_medium_when_the_path_tracer_has_it() {
        let source = ShaderLookSourceInterface {
            capabilities: [FIELD_MEDIUM_CAPABILITY.to_owned()].into(),
            ..source()
        };
        let mut material = material(values(BALL, 0.25));
        material.raw[1] = Vec4::new(1.0, 2.0, 3.0, f32::from_bits(7));
        let admit = |look: &ShaderLook, field: TracedFunction, scale: Vec3| {
            let transform = GlobalTransform::from_scale(scale);
            admit_medium(look, Some(&source), &material, field, &transform)
        };
        let ready = TracedFunction::Ready(3);

        let Ok(MediumAdmission::Medium(medium)) = admit(&volume(), ready.clone(), Vec3::ONE) else {
            panic!("the medium is traced");
        };
        let RaytracingMediumContent::Field { kind, parameters } = medium.content else {
            panic!("the content is a function");
        };
        assert_eq!(kind, 3);
        assert_eq!(parameters[1].x, 1.0_f32.to_bits());
        assert_eq!(parameters[1].w, 7, "an integer keeps its bits");

        assert_eq!(
            admit(&volume(), TracedFunction::Pending, Vec3::ONE),
            Ok(MediumAdmission::Pending)
        );
        assert_eq!(
            admit(
                &volume(),
                TracedFunction::Broken("is broken".into()),
                Vec3::ONE
            ),
            Err("is broken".into())
        );
        assert_eq!(
            admit(&volume(), ready.clone(), Vec3::new(0.0, 1.0, 0.0)),
            Ok(MediumAdmission::Empty)
        );
        assert!(admit(&volume(), ready.clone(), Vec3::splat(f32::NAN)).is_err());
        let surface = admit(&ShaderLook::new(FOG), ready, Vec3::ONE).unwrap_err();
        assert!(surface.contains("on outputs:surface"), "{surface}");
    }

    #[test]
    fn an_overrun_names_its_medium() {
        let name = |index: usize| format!("`/Smoke{index}`");
        let mut overruns = PathtracerOverruns::default();
        assert_eq!(overrun_problem(&overruns, name), None);
        overruns.cut_outs = 4;
        let holes = overrun_problem(&overruns, name).unwrap();
        assert!(
            holes.starts_with("4 paths") && holes.contains("64 holes"),
            "{holes}"
        );
        overruns.cut_outs = 0;
        overruns.field_evaluations = 5;
        let spent = overrun_problem(&overruns, name).unwrap();
        assert!(
            spent.starts_with("5 paths") && spent.contains("4096"),
            "{spent}"
        );
        for (medium, says) in [
            (
                MediumOverruns {
                    tracking_steps: 1,
                    ..default()
                },
                "512 steps",
            ),
            (
                MediumOverruns {
                    above_majorant: 1,
                    ..default()
                },
                "above its majorant",
            ),
            (
                MediumOverruns {
                    invalid_samples: 1,
                    ..default()
                },
                "not a number",
            ),
            (
                MediumOverruns {
                    too_thick: 1,
                    ..default()
                },
                "over 256",
            ),
        ] {
            overruns.media[2] = medium;
            let problem = overrun_problem(&overruns, name).unwrap();
            assert!(
                problem.starts_with("`/Smoke2` ") && problem.contains(says),
                "{problem}"
            );
        }
    }

    #[test]
    fn a_shader_and_its_terminal_must_agree() {
        let still = GlobalTransform::IDENTITY;
        let material = material(values(BALL, 0.25));
        let surface = ShaderLook::new(FOG);
        let plain = ShaderLookSourceInterface {
            capabilities: default(),
            ..source()
        };
        assert_eq!(
            admit_medium(
                &surface,
                Some(&plain),
                &material,
                TracedFunction::Pending,
                &still
            ),
            Ok(MediumAdmission::Surface)
        );
        let refused = |look: &ShaderLook, source: &ShaderLookSourceInterface| {
            admit_medium(
                look,
                Some(source),
                &material,
                TracedFunction::Pending,
                &still,
            )
            .unwrap_err()
        };
        assert!(refused(&surface, &source()).contains("on outputs:surface"));
        assert!(refused(&volume(), &plain).contains(UNIFORM_MEDIUM_CAPABILITY));
        let broken = ShaderLookSourceInterface {
            source_valid: false,
            ..source()
        };
        assert!(refused(&volume(), &broken).contains("not valid"));
    }

    #[test]
    fn a_medium_without_a_bound_is_refused() {
        let mut values = values(BALL, 0.25);
        values.remove(BOUND_HALF_PARAM);
        let error = admit_medium(
            &volume(),
            Some(&source()),
            &material(values),
            TracedFunction::Pending,
            &GlobalTransform::IDENTITY,
        )
        .unwrap_err();
        assert!(error.contains(BOUND_HALF_PARAM), "{error}");
    }

    #[test]
    fn the_optical_depth_counts_the_longest_line_in_the_world() {
        let limit = |bound, scale: Vec3, extinction: f32| {
            admit(bound, extinction, Transform::from_scale(scale)).is_ok()
        };
        // Sphere: 2 * 2 m * 3 = 12 m.
        let stretched = Vec3::new(1.0, 3.0, 1.0);
        assert!(limit(BALL, stretched, 10.6));
        assert!(!limit(BALL, stretched, 10.7));
        // Cylinder: 2 * hypot(3 m, 4 m) = 10 m.
        let can = MediumBound::Cylinder {
            radius: 3.0,
            half_height: 2.0,
        };
        assert!(limit(can, Vec3::new(1.0, 2.0, 1.0), 12.7));
        assert!(!limit(can, Vec3::new(1.0, 2.0, 1.0), 12.9));
        // Box of 2 m by 4 m by 4 m: its diagonal is 6 m.
        let cube = MediumBound::Cube { half_size: 1.0 };
        assert!(limit(cube, Vec3::new(1.0, 2.0, 2.0), 21.3));
        assert!(!limit(cube, Vec3::new(1.0, 2.0, 2.0), 21.4));

        let error = admit(BALL, 50.0, Transform::IDENTITY).unwrap_err();
        assert!(error.contains("optical depth of 200"), "{error}");
        assert!(admit(BALL, f32::NAN, Transform::IDENTITY).is_err());
        assert!(admit(BALL, 0.1, Transform::from_scale(Vec3::new(1.0, 0.0, 1.0))).is_err());
    }

    #[test]
    fn the_forward_pass_keeps_what_is_not_traced() {
        let kept = |left_out: &[bool]| -> Vec<(usize, usize)> {
            kept_ranges(left_out.iter().copied())
                .iter()
                .map(|range| (range.start, range.end))
                .collect()
        };
        assert!(kept(&[]).is_empty());
        assert_eq!(kept(&[false, false, false]), [(0, 3)]);
        assert_eq!(kept(&[true, false, false, true, false]), [(1, 3), (4, 5)]);
        assert!(kept(&[true, true]).is_empty());
    }
}
