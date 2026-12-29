//! Small craters and hummocks for every pixel of lunar ground.
//!
//! The same population as `crates/lunco-terrain-core/src/fine_craters.rs`, which gives its heights to the drawn mesh
//! and to contacts: **keep hash, profile and size classes in step with it.** This module gives slopes, the shadow a
//! bowl throws into itself, and the brightness of fresh material. Nothing depends on the distance of the camera; a
//! crater only fades when it gets smaller than a pixel.

struct FineCraters {
    /// Slope of the ground (dh/dx, dh/dz).
    slope: vec2<f32>,
    /// Part of the sunlight that the bowls let in.
    sun: f32,
    /// Brightness added by fresh craters.
    tone: f32,
}

/// PCG3D (Jarzynski and Olano, 2020), as 24-bit fractions.
fn fine_hash(cell: vec2<i32>, key: u32) -> vec3<f32> {
    var v = vec3<u32>(bitcast<u32>(cell.x), bitcast<u32>(cell.y), key) * 1664525u + 1013904223u;
    v.x += v.y * v.z; v.y += v.z * v.x; v.z += v.x * v.y;
    v = v ^ (v >> vec3<u32>(16u));
    v.x += v.y * v.z; v.y += v.z * v.x; v.z += v.x * v.y;
    return vec3<f32>(v >> vec3<u32>(8u)) / 16777216.0;
}

fn fine_strip_distance(p: vec2<f32>, ends: vec4<f32>) -> f32 {
    let a = p - ends.xy; let b = ends.zw - ends.xy;
    return length(a - b * clamp(dot(a, b) / max(dot(b, b), 1e-9), 0.0, 1.0));
}

/// `population`: seed, density, largest and smallest radius. `shape`: depth over radius of old and of fresh craters,
/// exponent of the age, steepness of the hummocks. `reach`: longest hummock, largest radius outside the fine map.
/// `clear_a`, `clear_b`: strips without craters above a size, `clear_rule`: width and size of each.
/// `sun`: direction to the Sun over the ground (x, z) and up (y); `pixel`: size of a pixel on the ground (m);
/// `outside`: 1 beyond the fine map, where its own larger craters are missing too.
fn fine_craters(p: vec2<f32>, population: vec4<f32>, shape: vec4<f32>, reach: vec4<f32>,
    clear_a: vec4<f32>, clear_b: vec4<f32>, clear_rule: vec4<f32>, sun: vec3<f32>, pixel: f32, outside: f32) -> FineCraters {
    var o = FineCraters(vec2<f32>(0.0), 1.0, 0.0);
    let seed = u32(population.x) * 64u;
    let toward = normalize(sun.xz + vec2<f32>(1.0e-6, 0.0));
    let rise = clamp(sun.y / max(length(sun.xz), 1.0e-3), 0.02, 50.0);
    let least = max(population.w, 0.01);
    // Classes above the largest radius exist only outside the fine map. They have negative numbers.
    var first = 0;
    if (outside > 0.0 && reach.y > population.z) { first = -i32(ceil(log2(reach.y / population.z))); }
    for (var k = first; k < 12; k++) {
        let high = population.z * exp2(-f32(k));
        if (high <= least || high < 0.8 * pixel) { break; }
        let low = max(0.5 * high, least);
        let size = 4.0 * high; let shift = 0.37 * f32(k);
        let presence = select(1.0, outside, k < 0);
        let corner = vec2<i32>(floor(p / size + shift - 0.5));
        let key = seed + bitcast<u32>(2 * k);
        for (var c = 0; c < 4; c++) {
            let cell = corner + vec2<i32>(c & 1, c >> 1u);
            let a = fine_hash(cell, key);
            if (a.x >= population.y) { continue; }
            let b = fine_hash(cell, key + 1u);
            let radius = 1.0 / sqrt((1.0 - b.x) / (low * low) + b.x / (high * high));
            let seen = presence * smoothstep(0.8, 2.2, radius / pixel);
            let center = (vec2<f32>(cell) + 0.2 + 0.6 * a.yz - shift) * size;
            let q = (p - center) / radius; let far = length(q);
            if (seen <= 0.0 || far >= 1.6667) { continue; }
            if (clear_rule.x > 0.0 && radius > clear_rule.y && fine_strip_distance(center, clear_a) < clear_rule.x + 1.5 * radius) { continue; }
            if (clear_rule.z > 0.0 && radius > clear_rule.w && fine_strip_distance(center, clear_b) < clear_rule.z + 1.5 * radius) { continue; }
            let fresh = pow(b.y, shape.z);
            let deep = mix(shape.x, shape.y, fresh);
            // Not quite round.
            let t2 = 6.2831853 * b.z; let t3 = 6.2831853 * fine_hash(cell, key + 32u).x;
            let u = select(vec2<f32>(1.0, 0.0), q / max(far, 1e-9), far > 1e-9);
            let two = vec2<f32>(u.x * u.x - u.y * u.y, 2.0 * u.x * u.y);
            let three = vec2<f32>(two.x * u.x - two.y * u.y, two.y * u.x + two.x * u.y);
            let round = 1.0 + 0.06 * dot(two, vec2<f32>(cos(t2), sin(t2))) + 0.035 * dot(three, vec2<f32>(cos(t3), sin(t3)));
            let d = far * round;
            var steep = 0.0;
            if (d < 1.0) {
                // height = -deep*a*(a + (1 - a)*fresh), a = 1 - d*d
                let s = 1.0 - d * d;
                steep = 2.0 * d * deep * (2.0 * s * (1.0 - fresh) + fresh);
            }
            let w = 1.0 - (d - 1.0) * (d - 1.0) / 0.25;
            let lip = 0.22 * fresh * deep;
            if (w > 0.0) { steep -= lip * 3.0 * w * w * 8.0 * (d - 1.0); }
            o.slope += seen * steep * round * u;
            // The side of the bowl towards the Sun throws its shadow in: compare the height of the rim with the ray's.
            if (d < 1.0) {
                let along = dot(q, toward);
                let way = -along + sqrt(max(along * along + 1.0 - min(far * far, 1.0), 0.0));
                let s = 1.0 - d * d;
                let above = deep * s * (s + (1.0 - s) * fresh) + lip * (1.0 - max(w, 0.0) * w * w) - way * rise;
                o.sun = min(o.sun, 1.0 - seen * smoothstep(0.0, 0.05, above));
            }
            o.tone += seen * fresh * fresh * 0.22 * exp(-max(d - 0.5, 0.0) * 1.6) * smoothstep(1.6, 1.2, d);
        }
    }
    // Hummocks. The longest waves exist only outside the fine map, too.
    var wave = reach.x; var k = 0;
    loop {
        if (shape.w <= 0.0 || wave < 0.16 || k >= 8) { break; }
        let seen = smoothstep(2.0, 5.0, wave / pixel);
        if (seen <= 0.0) { break; }
        o.slope += seen * shape.w * fine_swell(p / wave + 17.0 * f32(k), seed + 48u + u32(k));
        wave *= 0.47; k++;
    }
    if (outside > 0.0 && shape.w > 0.0) {
        wave = reach.x;
        for (var j = 1u; j < 8u; j++) {
            wave /= 0.47;
            if (wave > 4.0 * reach.y) { break; }
            o.slope += outside * smoothstep(2.0, 5.0, wave / pixel) * shape.w * fine_swell(p / wave - 17.0 * f32(j), seed + 56u + j);
        }
    }
    return o;
}

/// Slope of soft noise, for waves of length 1.
fn fine_swell(q: vec2<f32>, key: u32) -> vec2<f32> {
    let i = vec2<i32>(floor(q)); let f = fract(q);
    let w = f * f * (3.0 - 2.0 * f); let dw = 6.0 * f * (1.0 - f);
    let a = fine_hash(i, key).x; let b = fine_hash(i + vec2<i32>(1, 0), key).x;
    let c = fine_hash(i + vec2<i32>(0, 1), key).x; let d = fine_hash(i + vec2<i32>(1, 1), key).x;
    return vec2<f32>(dw.x * mix(b - a, d - c, w.y), dw.y * mix(c - a, d - b, w.x));
}
