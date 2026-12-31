//! The bound of a medium: the geometry whose material fills it through
//! `outputs:volume`, as shader parameters.
//!
//! The gprim owns the shape and its size. The USD shader projection writes them
//! into the look, so the rasterizer's shader and the path tracer read one value.

use crate::ParamValue;

/// A shader whose medium is the same everywhere in its bound. It declares the
/// inputs `extinction`, `albedo`, `asymmetry` and `emission` and the engine
/// inputs of [`MediumBound`].
pub const UNIFORM_MEDIUM_CAPABILITY: &str = "lunco.medium.uniform.v1";

/// A shader whose medium is a function of the position. It declares the
/// functions `medium_at` and `medium_majorant` of `lunco://shaders/medium.wesl`,
/// which the path tracer calls with the shader's own parameters.
pub const FIELD_MEDIUM_CAPABILITY: &str = "lunco.medium.v1";

/// Largest side of a volume shader's grid.
const MAX_GRID_SIDE: u32 = 256;

/// The texels of the grid that a volume shader declares with a line such as
/// `//!@grid 160 48 160`, or none. The renderer stores `grid_point` in it.
pub fn volume_grid_size(source: &str) -> Option<[u32; 3]> {
    let sides = source
        .lines()
        .find_map(|line| line.trim().strip_prefix("//!@grid"))?;
    let mut sides = sides.split_whitespace().map(|side| {
        side.parse()
            .ok()
            .filter(|side| (1..=MAX_GRID_SIDE).contains(side))
    });
    Some([sides.next()??, sides.next()??, sides.next()??])
}

/// Engine input: which shape the bound is.
pub const BOUND_SHAPE_PARAM: &str = "bound_shape";
/// Engine input: half of the bound's size along its local axes, metres.
pub const BOUND_HALF_PARAM: &str = "bound_half_m";

/// The volume that a medium fills, centred on the origin of its geometry.
/// Lengths are metres before the geometry's own transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MediumBound {
    Sphere {
        radius: f64,
    },
    /// A cylinder along the mesh's local Y axis.
    Cylinder {
        radius: f64,
        half_height: f64,
    },
    Cube {
        half_size: f64,
    },
}

impl MediumBound {
    /// The bound as shader parameters. The parameter block is single precision.
    pub fn params(self) -> [(&'static str, ParamValue); 2] {
        let (shape, half) = match self {
            Self::Sphere { radius } => (0.0, [radius; 3]),
            Self::Cylinder {
                radius,
                half_height,
            } => (1.0, [radius, half_height, radius]),
            Self::Cube { half_size } => (2.0, [half_size; 3]),
        };
        [
            (BOUND_SHAPE_PARAM, ParamValue::F32(shape)),
            (
                BOUND_HALF_PARAM,
                ParamValue::Vec3(half.map(|length| length as f32)),
            ),
        ]
    }

    /// The bound that [`params`](Self::params) wrote, or nothing for a shape it
    /// does not write.
    pub fn from_params(shape: f32, half: [f32; 3]) -> Option<Self> {
        let [x, y, _] = half.map(f64::from);
        if shape == 0.0 {
            Some(Self::Sphere { radius: x })
        } else if shape == 1.0 {
            Some(Self::Cylinder {
                radius: x,
                half_height: y,
            })
        } else if shape == 2.0 {
            Some(Self::Cube { half_size: x })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bound_survives_the_parameter_block() {
        for bound in [
            MediumBound::Sphere { radius: 2.5 },
            MediumBound::Cylinder {
                radius: 0.5,
                half_height: 4.0,
            },
            MediumBound::Cube { half_size: 8.0 },
        ] {
            let [
                (BOUND_SHAPE_PARAM, ParamValue::F32(shape)),
                (BOUND_HALF_PARAM, ParamValue::Vec3(half)),
            ] = bound.params()
            else {
                panic!("the parameters have the registered names and types");
            };
            assert_eq!(MediumBound::from_params(shape, half), Some(bound));
        }
        assert_eq!(MediumBound::from_params(3.0, [1.0; 3]), None);
        assert_eq!(MediumBound::from_params(f32::NAN, [1.0; 3]), None);
    }
}
