//! Draws a face of the cubemap of a sky from its table (`SkyPicture` in
//! `lunco-environment`), with the Sun's disc and the stars.
//!
//! The axes are X = the Sun's azimuth and Y = up. Cameras look a cubemap up with the
//! third axis reversed.

const PI = 3.14159265358979;
const SUN_DISC_VALUES = 16u;
// The largest number of a half float.
const BRIGHTEST = 65504.0;

struct Sky {
    toward_sun: vec3<f32>,
    // Angles in radians. The edge of the air and the horizon are zenith angles.
    sun_radius: f32,
    sun_elevation: f32,
    edge: f32,
    horizon: f32,
    face_size: f32,
    // Columns, rows above the horizon and rows below it.
    table_size: vec3<u32>,
    face: u32,
    // From the lower edge of the disc to the upper one.
    sun_disc: array<vec4<f32>, SUN_DISC_VALUES>,
}

@group(0) @binding(0) var<uniform> sky_of: Sky;
@group(0) @binding(1) var table: texture_2d<f32>;

// The direction through a place of the face, in texels from its corner.
fn direction_at(place: vec2<f32>) -> vec3<f32> {
    let at = 2.0 * place / sky_of.face_size - 1.0;
    var d: vec3<f32>;
    switch sky_of.face {
        case 0u: { d = vec3(1.0, -at.y, -at.x); }
        case 1u: { d = vec3(-1.0, -at.y, at.x); }
        case 2u: { d = vec3(at.x, 1.0, at.y); }
        case 3u: { d = vec3(at.x, -1.0, -at.y); }
        case 4u: { d = vec3(at.x, -at.y, 1.0); }
        default: { d = vec3(-at.x, -at.y, -1.0); }
    }
    return normalize(vec3(d.xy, -d.z));
}

// The place of a direction on the face, from -1 to 1, and its distance from the
// centre of the cube along the face's axis: the inverse of `direction_at`.
fn place_on_face(direction: vec3<f32>) -> vec3<f32> {
    let d = vec3(direction.xy, -direction.z);
    switch sky_of.face {
        case 0u: { return vec3(-d.z, -d.y, d.x); }
        case 1u: { return vec3(d.z, -d.y, -d.x); }
        case 2u: { return vec3(d.x, d.z, d.y); }
        case 3u: { return vec3(d.x, -d.z, -d.y); }
        case 4u: { return vec3(d.x, -d.y, d.z); }
        default: { return vec3(-d.x, -d.y, -d.z); }
    }
}

fn zenith_angle(direction: vec3<f32>) -> f32 {
    return atan2(length(direction.xz), direction.y);
}

// The table between its values. `row` counts from `first`.
fn table_at(first: u32, rows: u32, column: f32, row: f32) -> vec3<f32> {
    let corner = min(vec2<u32>(vec2(column, row)), vec2(sky_of.table_size.x, rows) - 2u);
    let part = vec2(column, row) - vec2<f32>(corner);
    let at = vec2(corner.x, first + corner.y);
    let low = mix(textureLoad(table, at, 0).rgb, textureLoad(table, at + vec2(1u, 0u), 0).rgb, part.x);
    let high = mix(textureLoad(table, at + vec2(0u, 1u), 0).rgb, textureLoad(table, at + 1u, 0).rgb, part.x);
    return mix(low, high, part.y);
}

// `SkyView::radiance`.
fn light_from(direction: vec3<f32>) -> vec3<f32> {
    let zenith = zenith_angle(direction);
    let azimuth = atan2(abs(direction.z), direction.x);
    let column = sqrt(azimuth / PI) * f32(sky_of.table_size.x - 1u);
    let above = sky_of.table_size.y;
    let below = sky_of.table_size.z;
    if zenith > sky_of.horizon {
        let part = sqrt((zenith - sky_of.horizon) / (PI - sky_of.horizon));
        return table_at(above, below, column, saturate(part) * f32(below - 1u));
    }
    if zenith < sky_of.edge { return vec3(0.0); }
    let part = sqrt((sky_of.horizon - zenith) / (sky_of.horizon - sky_of.edge));
    return table_at(0u, above, column, saturate(part) * f32(above - 1u));
}

fn sun_disc(direction: vec3<f32>) -> vec3<f32> {
    let zenith = zenith_angle(direction);
    // The chord, which keeps its precision over a small angle
    if zenith > sky_of.horizon || distance(direction, sky_of.toward_sun) > 2.0 * sin(0.5 * sky_of.sun_radius) {
        return vec3(0.0);
    }
    let up_the_disc = (0.5 * PI - zenith - sky_of.sun_elevation) / sky_of.sun_radius;
    let place = saturate(0.5 * up_the_disc + 0.5) * f32(SUN_DISC_VALUES - 1u);
    let value = min(u32(place), SUN_DISC_VALUES - 2u);
    return mix(sky_of.sun_disc[value].rgb, sky_of.sun_disc[value + 1u].rgb, place - f32(value));
}

@fragment
fn sky(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let direction = direction_at(position.xy);
    // The widest texel, in the middle of a face
    let texel = 2.0 / sky_of.face_size;
    var light = vec3(0.0);
    if abs(zenith_angle(direction) - sky_of.horizon) < texel {
        for (var i = 0u; i < 16u; i++) {
            light += light_from(direction_at(position.xy + (vec2(f32(i % 4u), f32(i / 4u)) - 1.5) / 4.0));
        }
        light /= 16.0;
    } else {
        light = light_from(direction);
    }
    if sky_of.sun_radius > 0.0 && distance(direction, sky_of.toward_sun) < sky_of.sun_radius + texel {
        var disc = vec3(0.0);
        for (var i = 0u; i < 64u; i++) {
            disc += sun_disc(direction_at(position.xy + (vec2(f32(i % 8u), f32(i / 8u)) - 3.5) / 8.0));
        }
        light += disc / 64.0;
    }
    return vec4(light * min(BRIGHTEST / max(max(light.r, light.g), max(light.b, 1.0)), 1.0), 1.0);
}

struct StarCorner {
    @builtin(position) position: vec4<f32>,
    // Texels from the star.
    @location(0) offset: vec2<f32>,
    @location(1) @interpolate(flat) light: vec3<f32>,
}

// A star spreads over the four texels around it, so it moves smoothly.
@vertex
fn star_corner(
    @builtin(vertex_index) corner: u32,
    @location(0) direction: vec3<f32>,
    @location(1) light: vec3<f32>,
) -> StarCorner {
    // Two triangles with the corners 0 1 2 and 2 1 3
    let index = select(corner, array(2u, 1u, 3u)[max(corner, 3u) - 3u], corner > 2u);
    let offset = vec2(f32(index & 1u), f32(index >> 1u)) * 2.0 - 1.0;
    let on_face = place_on_face(direction);
    if on_face.z <= 0.0 {
        // Behind the face
        return StarCorner(vec4(0.0, 0.0, 2.0, 1.0), offset, vec3(0.0));
    }
    let place = on_face.xy / on_face.z;
    let texel = 2.0 / sky_of.face_size;
    let solid_angle = texel * texel / pow(1.0 + dot(place, place), 1.5);
    let at = place + offset * texel;
    return StarCorner(vec4(at.x, -at.y, 0.0, 1.0), offset, light / solid_angle);
}

@fragment
fn star(in: StarCorner) -> @location(0) vec4<f32> {
    let part = saturate(1.0 - abs(in.offset));
    return vec4(in.light * part.x * part.y, 0.0);
}
