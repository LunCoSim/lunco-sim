//! Brightness statistics of a captured frame, for tests that judge what a
//! camera actually shows.
//!
//! Luma is the display-referred Rec. 709 weighting of the 8-bit sRGB-encoded
//! channels, scaled to `0..=1`: the brightness a viewer sees on screen, not
//! scene radiance.

use image::RgbaImage;

/// Brightness statistics of one image or image region.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageMeasure {
    /// Measured width in pixels.
    pub width: u32,
    /// Measured height in pixels.
    pub height: u32,
    /// Mean luma over every pixel.
    pub mean_luma: f64,
    /// Mean of the sRGB-encoded red, green and blue channels, each `0..=1`.
    pub mean_rgb: [f64; 3],
    /// Brightest pixel's luma.
    pub max_luma: f64,
    /// Pixels whose luma exceeds the threshold.
    pub lit_count: u64,
    /// `lit_count` as a fraction of all pixels.
    pub lit_fraction: f64,
    /// Bounding box `[x, y, w, h]` of the lit pixels, or `None` when none is lit.
    pub lit_bbox: Option<[u32; 4]>,
}

/// Measure `image`, counting a pixel as lit when its luma exceeds `threshold`.
/// The threshold must lie strictly between 0 and 1.
pub fn measure_luma(image: &RgbaImage, threshold: f64) -> Result<ImageMeasure, String> {
    if !(threshold > 0.0 && threshold < 1.0) {
        return Err(format!(
            "luma threshold must lie strictly between 0 and 1, got {threshold}"
        ));
    }
    let (width, height) = image.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 {
        return Err("the image has no pixels".into());
    }
    let mut sum = 0.0;
    let mut channels = [0u64; 3];
    let mut max_luma: f64 = 0.0;
    let mut lit_count = 0u64;
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0u32, 0u32);
    for (x, y, pixel) in image.enumerate_pixels() {
        let [r, g, b, _] = pixel.0;
        let luma = (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0;
        sum += luma;
        for (total, channel) in channels.iter_mut().zip([r, g, b]) {
            *total += u64::from(channel);
        }
        max_luma = max_luma.max(luma);
        if luma > threshold {
            lit_count += 1;
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    Ok(ImageMeasure {
        width,
        height,
        mean_luma: sum / pixels as f64,
        mean_rgb: channels.map(|total| total as f64 / 255.0 / pixels as f64),
        max_luma,
        lit_count,
        lit_fraction: lit_count as f64 / pixels as f64,
        lit_bbox: (lit_count > 0).then(|| [x0, y0, x1 - x0 + 1, y1 - y0 + 1]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn a_lit_square_reports_its_box_and_fraction() {
        let mut image = RgbaImage::from_pixel(10, 8, Rgba([0, 0, 0, 255]));
        for x in 3..6 {
            for y in 2..4 {
                image.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        let m = measure_luma(&image, 0.5).unwrap();
        assert_eq!(m.lit_count, 6);
        assert_eq!(m.lit_bbox, Some([3, 2, 3, 2]));
        assert!((m.lit_fraction - 6.0 / 80.0).abs() < 1e-12);
        assert!((m.max_luma - 1.0).abs() < 1e-12);
        assert!((m.mean_luma - 6.0 / 80.0).abs() < 1e-9);
    }

    #[test]
    fn the_mean_colour_is_per_channel() {
        let mut image = RgbaImage::from_pixel(2, 1, Rgba([255, 0, 51, 255]));
        image.put_pixel(1, 0, Rgba([0, 0, 153, 255]));
        let [r, g, b] = measure_luma(&image, 0.5).unwrap().mean_rgb;
        assert!((r - 0.5).abs() < 1e-12 && g == 0.0 && (b - 0.4).abs() < 1e-12);
    }

    #[test]
    fn a_black_frame_has_no_lit_box_and_bad_thresholds_are_refused() {
        let image = RgbaImage::from_pixel(4, 4, Rgba([0, 0, 0, 255]));
        let m = measure_luma(&image, 0.1).unwrap();
        assert_eq!((m.lit_count, m.lit_bbox, m.max_luma), (0, None, 0.0));
        assert!(measure_luma(&image, 0.0).is_err());
        assert!(measure_luma(&image, 1.0).is_err());
        assert!(measure_luma(&image, f64::NAN).is_err());
        assert!(measure_luma(&RgbaImage::new(0, 0), 0.5).is_err());
    }
}
