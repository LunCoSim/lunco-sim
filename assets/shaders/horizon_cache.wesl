//! Draws the sun visibility of a terrain heightfield: one texel per height node,
//! the share of the open solar disc that the terrain lets through. The terrain
//! shaders read the image instead of marching the heightfield in every fragment.
import super::heightfield_sun::sun_visibility;
import super::solar_disc::disc_above_skyline;

struct Drawing {
    // Terrain-local direction to the Sun; w = tangent of its angular radius.
    sun: vec4<f32>,
    march: vec4<f32>,
    size: vec2<f32>,
    res: f32,
    samples: u32,
}

@group(0) @binding(0) var height_map: texture_2d<f32>;
@group(0) @binding(1) var<uniform> drawing: Drawing;

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let elevation = atan2(drawing.sun.y, length(drawing.sun.xz));
    let radius = atan(drawing.sun.w);
    let open = disc_above_skyline(elevation, radius, 0.0);
    if (open <= 0.0) { return vec4<f32>(0.0); }
    let last = drawing.res - 1.0;
    let node = floor(position.xy);
    // A grid of rays inside the texel keeps a long shadow edge from aliasing.
    // They stay inside the footprint: nothing is known beyond its border.
    var seen = 0.0;
    for (var y = 0u; y < drawing.samples; y++) {
        for (var x = 0u; x < drawing.samples; x++) {
            let offset = (vec2<f32>(f32(x), f32(y)) + 0.5) / f32(drawing.samples) - 0.5;
            let uv = clamp(node + offset, vec2<f32>(0.0), vec2<f32>(last)) / last;
            seen += sun_visibility(height_map, uv, drawing.sun.xyz, radius, drawing.march,
                drawing.size, drawing.res, elevation);
        }
    }
    let transmission = seen / (f32(drawing.samples * drawing.samples) * open);
    return vec4<f32>(transmission, 0.0, 0.0, 1.0);
}
