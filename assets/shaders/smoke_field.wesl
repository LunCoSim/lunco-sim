import super::lunco_noise::vnoise;
import super::modelica::cloud_lumps::{Inputs, evaluate};
import super::plume_field::periodic_noise;

//! The cloud that `smoke.wesl` draws, as a function of the place, for either renderer.
//! Heights count from the surface that the cloud lies on, and lengths are metres.
//!
//! The cloud spreads along the surface and billows up at its edge; a jet keeps a shaft
//! through it clear. The flame of the jet spreads over the ground as a sheet. The shape,
//! speed and light are set by eye from films of launches.

struct Smoke {
    level: f32,
    bound_m: f32,
    /// Light lost in each metre of a full cloud with a bound of 420 m.
    thickness: f32,
    drift_m: vec2<f32>,
    /// Turns of the pattern's clock, 0 to 1.
    turns: f32,
    jet_m: f32,
    splash_m: f32,
    fire_luminance_cd_m2: f32,
    fire_color: vec3<f32>,
    /// Over 0.5: the lumps come from the Modelica model.
    modelica_lumps: f32,
}

struct SmokePoint {
    /// Light lost in each metre.
    extinction: f32,
    /// How high the point is in the cloud, 0 to 1.
    high: f32,
    /// How far out it is, 0 at the cloud's middle, 1 at its edge.
    out: f32,
}

const PERIOD_S = 7.0;
/// Seconds in one turn of the clock.
const CLOCK_S = 448.0;

/// How many times smaller this cloud is than one with a bound of 420 m.
fn shrink(s: Smoke) -> f32 { return 420.0/s.bound_m; }

/// The lumps of the cloud at a point (already to scale), `age` seconds into one swelling;
/// `seed` tells one swelling from the next. The whole pattern grows outwards from the
/// source and rises, so a lump keeps its round shape as it goes. Each layer of noise is
/// folded about its middle, which gives round lumps with sharp folds between them.
fn puffs(p: vec3<f32>, age: f32, seed: f32) -> f32 {
    let s = exp(-(age - 3.5)*0.13);
    let q = vec3<f32>(p.x*s, p.y*s - age*3.0, p.z*s) + seed*17.3;
    // A slow noise pushes the point about and each layer is turned its own way, so that the
    // square cells of the noise line up neither with each other nor with the ground.
    let w = q + 70.0*(vec3<f32>(vnoise(q*0.019 + 3.1), vnoise(q*0.019 + 11.7), vnoise(q*0.019 + 23.3)) - 0.5);
    let a = vec3<f32>(0.866*w.x - 0.5*w.z, w.y, 0.5*w.x + 0.866*w.z);
    let q1 = vec3<f32>(a.x, 0.94*a.y - 0.342*a.z, 0.342*a.y + 0.94*a.z);
    let q2 = turned(w); let q3 = turned(q2); let q4 = turned(q3);
    return abs(2.0*vnoise(q1*0.011) - 1.0)*0.48 + abs(2.0*vnoise(q2*0.027 + 7.0) - 1.0)*0.28
        + abs(2.0*vnoise(q3*0.068 + 19.0) - 1.0)*0.16 + abs(2.0*vnoise(q4*0.17 + 5.0) - 1.0)*0.08;
}
fn turned(p: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(0.8*p.y + 0.6*p.z, -0.8*p.x + 0.36*p.y - 0.48*p.z, -0.6*p.x - 0.48*p.y + 0.64*p.z);
}

/// Radius and height of the cloud as it is now.
fn reach_now(s: Smoke) -> f32 { return s.bound_m*(0.12 + 0.6*s.level); }
fn swelling(s: Smoke) -> f32 { return (0.35 + 0.65*s.level)/shrink(s); }

/// Whether there is a cloud to draw.
fn is_there(s: Smoke) -> bool { return s.level >= 0.01 && s.bound_m > 0.0; }

/// Light lost in each metre that `cloud` does not exceed.
fn thickest(s: Smoke) -> f32 {
    if !is_there(s) { return 0.0; }
    return max(s.thickness, 0.0)*shrink(s)*s.level;
}

/// The smooth dome that the lumps are cut out of, at a point.
struct Dome {
    /// Light lost in each metre where the cloud is full; 0 outside the dome.
    extinction: f32,
    /// 1 at the source, nothing at the edge and at the top.
    full: f32,
    high: f32,
    out: f32,
}

/// Height of the dome at `out` of its radius.
fn roof_at(out: f32, s: Smoke) -> f32 { return (50.0 + 230.0*out*(1.0 - out*out))*swelling(s); }

fn dome(p: vec3<f32>, s: Smoke) -> Dome {
    let nothing = Dome(0.0, 0.0, 0.0, 0.0);
    if !is_there(s) { return nothing; }
    let from_middle = p.xz - s.drift_m;
    let r = length(from_middle); let reach = reach_now(s);
    if r > reach || p.y < 0.0 { return nothing; }
    let out = r/reach;
    let roof = roof_at(out, s);
    if p.y > roof { return nothing; }
    let high = p.y/roof;
    var shaft = 1.0;
    if s.jet_m > 0.0 { shaft = smoothstep(1.2, 3.0, length(p.xz)/s.jet_m); }
    // A cloud that the wind takes to the side of the bound fades out there.
    let inside = 1.0 - smoothstep(0.85, 1.0, length(p.xz)/s.bound_m);
    return Dome(thickest(s)*shaft*inside, 1.0 - max(out*out, high), clamp(2.0*high, 0.0, 1.0), out);
}

/// The lumps at a point, 0 to 1: the part of the cloud that takes time to work out.
fn lumps(p: vec3<f32>, s: Smoke) -> f32 {
    let q = vec3<f32>(p.x - s.drift_m.x, p.y, p.z - s.drift_m.y)*shrink(s);
    if s.modelica_lumps > 0.5 { return evaluate(Inputs(q.x, q.y, q.z, s.turns)).lump; }
    // The pattern swells for one period at a time, in two copies half a period apart that
    // fade into each other. Each turn of the clock holds a whole number of periods.
    let t = s.turns*CLOCK_S/PERIOD_S; let count = CLOCK_S/PERIOD_S;
    let one = fract(t); let two = fract(t + 0.5); let second = floor(t + 0.5);
    return mix(puffs(q, one*PERIOD_S, floor(t)),
        puffs(q, two*PERIOD_S, select(second, second - count, second >= count) + 71.0), abs(1.0 - 2.0*one));
}

/// The cloud where the dome has these lumps. They decide where it ends, so its surface
/// is lumps and folds and not a smooth dome.
fn lumpy(d: Dome, lump: f32) -> SmokePoint {
    return SmokePoint(d.extinction*smoothstep(0.0, 0.22, d.full + 0.95*lump - 0.74), d.high, d.out);
}

/// The cloud at a point over the surface.
fn cloud(p: vec3<f32>, s: Smoke) -> SmokePoint {
    let d = dome(p, s);
    if d.extinction <= 0.0 { return SmokePoint(0.0, 0.0, 0.0); }
    return lumpy(d, lumps(p, s));
}

/// Height over which there is no cloud.
fn top_now(s: Smoke) -> f32 { return 140.0*swelling(s); }

/// How thick the sheet of flame is, `r` metres from the jet: it widens as a jet along a
/// wall does.
fn sheet_height(r: f32) -> f32 { return 2.0 + 0.1*r; }

/// Light that the sheet of flame gives in each metre through it, in cd/m2.
fn sheet_glow(at: vec2<f32>, s: Smoke) -> vec3<f32> {
    let r = length(at);
    if s.splash_m <= 1.0 || r >= s.splash_m { return vec3<f32>(0.0); }
    // Streaks run outwards at some 150 and 220 m/s and break up further out. The way of
    // each is a whole number of the noise's periods in one turn of the clock.
    let out = r/s.splash_m; let around = at/max(r, 1.0e-3); let turn = 1024.0*s.turns;
    let streak = 0.6*periodic_noise(vec3<f32>(around*2.134, 0.01524*r - turn), 3.28, 1.0)
        + 0.4*periodic_noise(vec3<f32>(around*1.794, 0.01039*r - turn), 10.59, 5.0);
    let glow = (1.0 - smoothstep(0.25, 1.0, out + 0.5*(streak - 0.5)*out))*(0.35 + 1.3*streak*streak);
    // The middle, where the jet lands, is paler.
    let fire = s.fire_color*s.fire_luminance_cd_m2;
    return mix(fire*vec3<f32>(1.0, 0.72, 0.53), mix(fire, vec3<f32>(s.fire_luminance_cd_m2), 0.6),
        clamp(1.0 - 1.6*out, 0.0, 1.0))*0.065*glow;
}
