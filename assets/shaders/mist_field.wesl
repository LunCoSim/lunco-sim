import super::plume_field::periodic_noise;

//! The fog that `mist.wesl` draws, as a function of the place, for either renderer.
//!
//! The layer starts at the top of the cold wall and thickens down it (power 0.7 of the
//! distance, between a falling layer's 0.7 and a swept one's 0.8). Past the wall it widens by
//! a tenth of a metre for each metre and thins. The breeze presses it flat on the side it
//! blows on and carries fog off the other side, falling as it goes. The billows and wisps move
//! with the fog; their size, `billow_m`, is set by eye.

struct Mist {
    /// Light lost in each metre of the thickest fog.
    fog_per_m: f32,
    layer_m: f32,
    stream_mps: f32,
    edge: f32,
    trail_m: f32,
    breeze_mps: vec2<f32>,
    /// Metres that the pattern has moved, down the hull and with the breeze.
    fallen_m: f32,
    drifted_m: f32,
    radius_m: f32,
    wall_m: f32,
    below_m: f32,
    billow_m: f32,
}

/// The thinnest layer the samples can show.
const LEAST_DRAWN_M = 0.7;

/// Fog in a layer `thick` metres thick at `off` metres from the wall, as a share of the
/// thickest: most at the wall, none at `edge` of the layer. A layer thinner than the
/// samples can show is drawn wider and as much fainter.
fn layer(off: f32, thick: f32, edge: f32) -> f32 {
    let drawn = max(thick, LEAST_DRAWN_M);
    return pow(max(0.0, 1.0 - off/(drawn*max(edge, 0.05))), 1.3)*thick/drawn;
}

/// Light lost in each metre at a point, at most `fog_per_m`. `y` is counted from the lower
/// end of the wall.
fn fog(p: vec3<f32>, m: Mist) -> f32 {
    if m.fog_per_m < 0.003 || m.layer_m <= 0.0 { return 0.0; }
    let wall = max(m.wall_m, 1.0); let down = wall - p.y;
    let r = length(p.xz); let off = r - m.radius_m;
    if off < 0.0 || down <= 0.0 || p.y < -m.below_m { return 0.0; }
    let fall = max(m.stream_mps, 0.5);
    let breeze = length(m.breeze_mps);
    let lee = m.breeze_mps/max(breeze, 1.0e-3); let blown = breeze/(breeze + fall);
    let around = p.xz/max(r, 1.0e-3); let size = max(m.billow_m, 0.05);
    let fallen = p.y + m.fallen_m;
    // Billows and finer wisps, both carried down the hull with the fog.
    let billow = 0.65*periodic_noise(vec3<f32>(around*(2.44*m.radius_m + 5.6*off), fallen), 0.144/size, 3.0)
        + 0.35*periodic_noise(vec3<f32>(around*(2.33*m.radius_m + 4.0*off), fallen), 0.48/size, 9.0);
    // On the wall, and below it.
    let past = max(down - wall, 0.0);
    let grown = m.layer_m*pow(min(down, wall)/wall, 0.7);
    let facing = dot(around, lee);
    let thick = (grown*(1.0 - 0.7*max(0.0, -facing)*blown) + 0.1*past)*(0.35 + 1.5*billow);
    let lasts = 1.0 - smoothstep(0.35, 1.0, past/max(m.trail_m, 0.5));
    var sum = layer(off, thick, m.edge)*grown/max(grown + 0.1*past, 1.0e-3)*lasts;
    // Off the side that the breeze leaves: a point there got its fog from the wall, higher up
    // by the fall on the way.
    let along = dot(p.xz, lee); let beside = p.x*lee.y - p.z*lee.x; let r2 = m.radius_m*m.radius_m;
    if breeze > 0.2 && along > 0.0 && beside*beside < r2 {
        let gone = along - sqrt(r2 - beside*beside);
        let from_down = down - gone*fall/breeze;
        if gone > 0.0 && from_down > 0.0 && from_down < wall {
            let source = m.layer_m*pow(from_down/wall, 0.7); let wide = source + 0.25*gone;
            let drifted = along - m.drifted_m;
            let wisp = 0.6*periodic_noise(vec3<f32>(beside, 0.36*p.y, drifted), 0.45/size, 17.0)
                + 0.4*periodic_noise(vec3<f32>(2.6*beside, 2.6*along, fallen), 0.5/size, 5.0);
            let side = 1.0 - smoothstep(0.55, 1.0, beside*beside/r2);
            sum += 0.4*source/wide*side*(1.0 - smoothstep(0.3, 1.0, gone/max(0.4*m.trail_m, 0.5)))
                *smoothstep(0.36, 0.7, wisp)*smoothstep(0.0, 0.6, gone);
        }
    }
    return m.fog_per_m*min(sum, 1.0);
}

/// Distance from the hull's axis beyond which there is no fog.
fn fog_reach(m: Mist) -> f32 {
    let breeze = length(m.breeze_mps);
    // How far the breeze carries fog in the time in which it falls past the bound.
    let carried = select(0.0, min(max(0.4*m.trail_m, 0.5), (m.wall_m + m.below_m)*breeze/max(m.stream_mps, 0.5)), breeze > 0.2);
    // The billows make a layer up to 1.85 times as thick.
    return m.radius_m + max(max(1.85*(m.layer_m + 0.1*min(m.trail_m, m.below_m)), LEAST_DRAWN_M), carried);
}
