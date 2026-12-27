//! Media for the path tracer: what fills a geometry whose material connects
//! `outputs:volume`.
//!
//! The rasterizer draws such a [`ShaderLook`] with its WESL shader. The path
//! tracer traces the same parameters as a [`RaytracingMedium`]. A medium that
//! it cannot trace is refused by name and never left out of a picture.

use bevy::prelude::*;
use bevy::render::Extract;
use bevy::render::sync_world::{MainEntity, MainEntityHashSet};
use bevy::solari::scene::{RaytracingMedium, RaytracingMediumShape};
use lunco_materials::medium::{BOUND_HALF_PARAM, BOUND_SHAPE_PARAM};
use lunco_materials::{
    MediumBound, ParamValue, ShaderLook, ShaderLookSourceInterface, UNIFORM_MEDIUM_CAPABILITY,
};
use std::collections::BTreeMap;
use std::ops::Range;

/// The largest optical depth along the longest line through one medium. Light
/// that scatters in a thicker one mostly ends at the path tracer's limit of 256
/// events, and the picture would lack it.
const MAX_OPTICAL_DEPTH: f64 = 128.0;

/// What a custom shader look is to the path tracer.
#[derive(Debug, PartialEq)]
pub(crate) enum MediumAdmission {
    /// The shader draws a surface.
    Surface,
    /// The source of the volume shader is not reflected yet.
    Pending,
    Medium(RaytracingMedium),
}

/// The medium of a look, from the parameter values of its material. An error
/// completes the sentence that starts with the geometry's name.
pub(crate) fn admit_medium(
    look: &ShaderLook,
    source: Option<&ShaderLookSourceInterface>,
    values: &BTreeMap<String, ParamValue>,
    transform: &GlobalTransform,
) -> Result<MediumAdmission, String> {
    let uniform =
        source.is_some_and(|source| source.capabilities.contains(UNIFORM_MEDIUM_CAPABILITY));
    if !look.medium {
        return if uniform {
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
    if !source.source_valid {
        return Err(format!(
            "has the volume shader `{}`, which did not load or is not valid",
            look.shader
        ));
    }
    if !uniform {
        return Err(format!(
            "has the volume shader `{}`, which the path tracer cannot trace: it does not declare the capability {UNIFORM_MEDIUM_CAPABILITY}",
            look.shader
        ));
    }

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
        extinction: scalar("extinction")?,
        albedo: Vec3::from_array(vector("albedo")?),
        asymmetry: scalar("asymmetry")?,
        emission: Vec3::from_array(vector("emission")?),
    };
    medium.check(transform)?;
    let depth = f64::from(medium.extinction) * longest_chord(bound, transform);
    if depth.is_nan() || depth > MAX_OPTICAL_DEPTH {
        return Err(format!(
            "has a medium with an optical depth of {depth:.0}, and the path tracer draws up to {MAX_OPTICAL_DEPTH:.0}: lower its extinction or its size"
        ));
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

/// The geometry that the current picture traces as a medium. The forward pass
/// over the traced picture leaves it out.
#[derive(Resource, Default)]
pub(crate) struct TracedMedia(MainEntityHashSet);

impl TracedMedia {
    pub(crate) fn contains(&self, entity: &MainEntity) -> bool {
        self.0.contains(entity)
    }
}

pub(crate) fn extract_traced_media(
    media: Extract<Query<Entity, With<RaytracingMedium>>>,
    mut traced: ResMut<TracedMedia>,
) {
    traced.0.clear();
    traced.0.extend(media.iter().map(MainEntity::from));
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

    fn admit(
        bound: MediumBound,
        extinction: f32,
        transform: Transform,
    ) -> Result<MediumAdmission, String> {
        admit_medium(
            &volume(),
            Some(&source()),
            &values(bound, extinction),
            &transform.into(),
        )
    }

    const BALL: MediumBound = MediumBound::Sphere { radius: 2.0 };

    #[test]
    fn a_volume_look_becomes_the_medium_of_its_parameters() {
        let mut values = values(BALL, 0.25);
        values.insert("albedo".into(), ParamValue::Vec4([0.9, 0.8, 0.7, 1.0]));
        let still = GlobalTransform::IDENTITY;
        assert_eq!(
            admit_medium(&volume(), Some(&source()), &values, &still),
            Ok(MediumAdmission::Medium(RaytracingMedium {
                shape: RaytracingMediumShape::Sphere { radius: 2.0 },
                extinction: 0.25,
                albedo: Vec3::new(0.9, 0.8, 0.7),
                asymmetry: 0.0,
                emission: Vec3::ZERO,
            }))
        );
        assert_eq!(
            admit_medium(&volume(), None, &values, &still),
            Ok(MediumAdmission::Pending)
        );
    }

    #[test]
    fn a_shader_and_its_terminal_must_agree() {
        let still = GlobalTransform::IDENTITY;
        let values = values(BALL, 0.25);
        let surface = ShaderLook::new(FOG);
        let plain = ShaderLookSourceInterface {
            capabilities: default(),
            ..source()
        };
        assert_eq!(
            admit_medium(&surface, Some(&plain), &values, &still),
            Ok(MediumAdmission::Surface)
        );
        let refused = |look: &ShaderLook, source: &ShaderLookSourceInterface| {
            admit_medium(look, Some(source), &values, &still).unwrap_err()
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
            &values,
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
