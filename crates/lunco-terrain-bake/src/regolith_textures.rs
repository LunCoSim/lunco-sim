//! Regolith detail as the graphics card takes it: every raster with all its
//! smaller levels. A browser has no pool threads, so its bake worker makes them.

use lunco_terrain_core::RegolithDetailMaps;
use lunco_texture::{Rgba8MipMode, rgba8_mip_chain};

/// The two textures of a bake. A level follows the next larger one.
#[derive(Debug, Clone, PartialEq)]
pub struct RegolithTextures {
    pub res: usize,
    pub levels: u32,
    /// Tangent-space normal. The alpha holds the grey tone, so a shader reads
    /// both with one sample.
    pub normal: Vec<u8>,
    pub surface: Vec<u8>,
    pub albedo_mean_linear: f32,
}

impl RegolithTextures {
    pub fn new(maps: RegolithDetailMaps) -> Self {
        let res = maps.res;
        let chain = |data, mode| {
            rgba8_mip_chain(data, res, res, mode)
                .expect("regolith detail rasters are square and complete")
        };
        let (tone, _) = chain(maps.albedo_srgb, Rgba8MipMode::SrgbColor);
        let (mut normal, levels) = chain(maps.normal, Rgba8MipMode::Normal);
        for (normal, tone) in normal.chunks_exact_mut(4).zip(tone.chunks_exact(4)) {
            normal[3] = tone[0];
        }
        let (surface, _) = chain(maps.surface, Rgba8MipMode::Linear);
        Self {
            res,
            levels,
            normal,
            surface,
            albedo_mean_linear: maps.albedo_mean_linear,
        }
    }

    /// Both textures and the mean, one after the other: how a web worker sends
    /// them.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.normal.len() * 2 + 4);
        bytes.extend_from_slice(&self.normal);
        bytes.extend_from_slice(&self.surface);
        bytes.extend_from_slice(&self.albedo_mean_linear.to_le_bytes());
        bytes
    }

    /// Read [`Self::to_bytes`] of a bake at `res`; `None` for any other content.
    pub fn from_bytes(res: usize, mut bytes: Vec<u8>) -> Option<Self> {
        let levels = res.checked_ilog2()? + 1;
        let texels: usize = (0..levels).map(|level| (res >> level).max(1).pow(2)).sum();
        let texture = texels * 4;
        if bytes.len() != texture * 2 + 4 {
            return None;
        }
        let mean = bytes.split_off(texture * 2);
        let albedo_mean_linear = f32::from_le_bytes(mean.try_into().ok()?);
        if !(albedo_mean_linear.is_finite() && albedo_mean_linear > 0.0) {
            return None;
        }
        let surface = bytes.split_off(texture);
        Some(Self {
            res,
            levels,
            normal: bytes,
            surface,
            albedo_mean_linear,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_terrain_core::{RegolithDetailSpec, bake_regolith_detail};

    #[test]
    fn textures_carry_every_level_and_cross_to_the_page_unchanged() {
        let maps = bake_regolith_detail(&RegolithDetailSpec::lunar(64));
        let tone: Vec<u8> = maps.albedo_srgb.iter().step_by(4).copied().collect();
        let textures = RegolithTextures::new(maps);
        assert_eq!(textures.levels, 7);
        // The alpha of the normal raster is the grey tone, down to its mean.
        let alpha: Vec<u8> = textures.normal.iter().skip(3).step_by(4).copied().collect();
        assert_eq!(alpha[..tone.len()], tone);
        let mean = tone.iter().map(|t| f64::from(*t)).sum::<f64>() / tone.len() as f64;
        assert!((f64::from(*alpha.last().unwrap()) - mean).abs() < 4.0);

        let bytes = textures.to_bytes();
        assert!(RegolithTextures::from_bytes(32, bytes.clone()).is_none());
        assert!(RegolithTextures::from_bytes(64, bytes[1..].to_vec()).is_none());
        assert_eq!(RegolithTextures::from_bytes(64, bytes), Some(textures));
    }
}
