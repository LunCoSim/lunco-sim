//! The picture of a sky, as the renderer draws it.
//!
//! The owner of the sky computes what one height and one Sun see
//! ([`crate::air::SkyView`]) and asks for a picture of it with [`SkyDrawings`]. The
//! renderer draws the six faces of the cubemap and reports each one that exists, so
//! no texels go from the processor to the card.

use crate::air::{AirTables, SkyView, sky_direction};
use bevy::asset::Handle;
use bevy::image::Image;
use bevy::math::{DVec3, UVec2, Vec3, Vec4};
use bevy::prelude::Component;
use core::f64::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Values of the Sun's disc, from its lower edge to its upper one.
pub const SUN_DISC_VALUES: usize = 16;

/// Everything that is drawn into the cubemap of a sky.
///
/// The axes are X = the Sun's azimuth and Y = up. Light is in the units of the
/// texels. The values are in single precision, which is the boundary to the card.
#[derive(Clone, Debug, PartialEq)]
pub struct SkyPicture {
    /// Texels along a side of a face.
    pub face_size: u32,
    /// The table of the [`SkyView`]: its columns with its rows above the horizon,
    /// and its rows below it.
    pub table_size: (UVec2, u32),
    pub table: Vec<Vec4>,
    /// Zenith angles in radians.
    pub edge: f32,
    pub horizon: f32,
    pub toward_sun: Vec3,
    /// Of the Sun: the elevation of its centre and its radius, in radians.
    pub sun_elevation: f32,
    pub sun_radius: f32,
    /// Light of the Sun's disc at equal steps of elevation.
    pub sun_disc: [Vec4; SUN_DISC_VALUES],
    pub stars: Vec<PictureStar>,
}

/// A star above the horizon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PictureStar {
    pub direction: Vec3,
    /// Its illuminance at the camera, in units of texels times steradians.
    pub light: Vec3,
}

/// What a picture is made for.
#[derive(Clone, Copy, Debug)]
pub struct PictureOf {
    pub face_size: u32,
    pub height_m: f64,
    pub sun_elevation_rad: f64,
    /// Solar illuminance outside the air, lux per channel.
    pub illuminance: DVec3,
    /// Luminance of a texel with the value 1, cd/m².
    pub texel_luminance: f64,
    /// Largest luminance of the drawn Sun, cd/m².
    pub sun_disc_luminance: f64,
}

impl SkyPicture {
    /// `stars` are directions in the axes of the picture and illuminances in lux at
    /// the camera.
    pub fn new(
        of: PictureOf,
        tables: &AirTables,
        view: &SkyView,
        stars: impl IntoIterator<Item = (DVec3, DVec3)>,
    ) -> Self {
        let radius = tables.sun_angular_radius_rad();
        let texels = |luminance: DVec3| (luminance / of.texel_luminance).as_vec3();
        let solid_angle = TAU * (1.0 - libm::cos(radius));
        let disc = |i: usize| {
            if solid_angle <= 0.0 {
                return Vec4::ZERO;
            }
            let across = 2.0 * i as f64 / (SUN_DISC_VALUES - 1) as f64 - 1.0;
            let elevation = of.sun_elevation_rad + across * radius;
            let light = tables.transmittance(of.height_m, libm::sin(elevation)) * of.illuminance
                / solid_angle;
            let limit = of.sun_disc_luminance / light.max_element().max(f64::MIN_POSITIVE);
            texels(light * limit.min(1.0)).extend(0.0)
        };
        Self {
            face_size: of.face_size,
            table_size: view.table_size(),
            table: view
                .table()
                .map(|radiance| texels(radiance * of.illuminance).extend(0.0))
                .collect(),
            edge: view.edge_rad() as f32,
            horizon: view.horizon_rad() as f32,
            toward_sun: sky_direction(FRAC_PI_2 - of.sun_elevation_rad, 0.0).as_vec3(),
            sun_elevation: of.sun_elevation_rad as f32,
            sun_radius: radius as f32,
            sun_disc: core::array::from_fn(disc),
            stars: stars
                .into_iter()
                .map(|(direction, lux)| PictureStar {
                    direction: direction.as_vec3(),
                    light: texels(lux),
                })
                .collect(),
        }
    }
}

/// One cubemap to draw.
#[derive(Clone, Debug)]
pub struct SkyDrawing {
    /// A cubemap that can be rendered to, with faces of the size of `picture`.
    pub target: Handle<Image>,
    pub picture: Arc<SkyPicture>,
    drawn: Arc<AtomicBool>,
}

impl SkyDrawing {
    pub fn new(target: Handle<Image>, picture: SkyPicture) -> Self {
        Self {
            target,
            picture: Arc::new(picture),
            drawn: Arc::default(),
        }
    }

    /// The renderer has submitted this drawing.
    pub fn mark_drawn(&self) {
        self.drawn.store(true, Ordering::Release);
    }

    pub fn is_drawn(&self) -> bool {
        self.drawn.load(Ordering::Acquire)
    }
}

/// The cubemaps that the owner of a sky waits for.
#[derive(Component, Clone, Debug, Default)]
pub struct SkyDrawings(pub Vec<SkyDrawing>);

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_celestial::air::Air;

    #[test]
    fn a_picture_has_the_light_of_its_view() {
        let tables = AirTables::new(Air::EARTH, 6.371e6, 0.00465).expect("the air is valid");
        let of = PictureOf {
            face_size: 64,
            height_m: 2.0,
            sun_elevation_rad: 0.02,
            illuminance: DVec3::splat(100_000.0),
            texel_luminance: 8.0,
            sun_disc_luminance: 60_000.0,
        };
        let view = SkyView::new(&tables, of.height_m, of.sun_elevation_rad);
        let star = (DVec3::Y, DVec3::splat(16.0));
        let picture = SkyPicture::new(of, &tables, &view, [star]);
        let (above, below) = picture.table_size;
        assert_eq!(picture.table.len() as u32, above.x * (above.y + below));
        // The last row above the horizon is the zenith
        let zenith = picture.table[(above.x * (above.y - 1)) as usize].truncate();
        let expected = (view.radiance(DVec3::Y) * 12_500.0).as_vec3();
        assert!((zenith - expected).abs().max_element() < 1e-3 * expected.max_element());
        // Low in the air, the upper edge of the Sun is brighter and less red
        let [lower, .., upper] = picture.sun_disc;
        assert!(upper.y > lower.y && upper.y / upper.x > lower.y / lower.x);
        assert!(
            picture
                .sun_disc
                .iter()
                .all(|light| light.max_element() <= 7_500.0)
        );
        assert_eq!(picture.stars[0].light, Vec3::splat(2.0));
    }
}
