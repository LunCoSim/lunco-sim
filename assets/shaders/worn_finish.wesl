//!@capability lunco.shadow-receiver.surface.v1
//!@capability lunco.surface.v1
import bevy_pbr::render::forward_io::VertexOutput;
import lunco::shaders::lunco_noise::{fbm_rot_gradient, hash13, noise_footprint_weight, vnoise, vnoise_gradient};
import lunco::shaders::pbr_lit::{lit_surface, surface_point};
import lunco::shaders::surface::{SurfacePoint, SurfaceSample};

//! Paint, bare metal, cloth: one plain colour with the unevenness of a made thing. Geometry in metres;
//! a scale on the prim is allowed for. With `wear`, `grain` and `dust` at 0 it is a plain material.
//! `wear` mottles colour and gloss, `grain` roughens the surface over a few millimetres, and moon dust lies on what is
//! lower than the height `dust_y` of the geometry, thickest on faces that look up its Y axis.
//! For things that are built, each off at 0:
//! - `panel_m`: sheets of this size with seams, screws along them and a tone of their own, for hulls and halls.
//! - `fold`: folds of foil or cloth, or the grains of a heap, `folds_per_m` of them in a metre.
//! - `settled`: dust on every face that looks up the Y axis, and thrown against the first metre above `dust_y`.
//! Seams, screws and folds that become smaller than a pixel fade into the mean.
//!@ui      base_color color "Colour of the clean surface"
//!@default base_color 0.5,0.5,0.5
//!@ui      roughness 0 1 "Mean roughness"
//!@default roughness  0.5
//!@ui      metallic 0 1 "Metal under the dust"
//!@default metallic   0.0
//!@ui      wear 0 1 "Mottling of colour and gloss"
//!@default wear       0.5
//!@ui      grain 0 1 "Unevenness over a few millimetres"
//!@default grain      0.15
//!@ui      dust 0 1 "Moon dust on the lower part"
//!@default dust       0.0
//!@default dust_y     0.0
//!@ui      panel_m 0 6 "Size of a sheet, 0 for none"
//!@default panel_m    0.0
//!@ui      fold 0 1 "Folds"
//!@default fold       0.0
//!@ui      folds_per_m 1 200 "Folds in a metre"
//!@default folds_per_m 20.0
//!@ui      settled 0 1 "Dust on top faces and the lowest metre"
//!@default settled    0.0
struct Material {
    base_color: vec3<f32>,
    roughness: f32,
    metallic: f32,
    wear: f32,
    grain: f32,
    dust: f32,
    dust_y: f32,
    panel_m: f32,
    fold: f32,
    folds_per_m: f32,
    settled: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

/// What sheets and folds change. `bend` tilts the normal, in the axes of the geometry.
struct Built {
    color: vec3<f32>,
    roughness: f32,
    metallic: f32,
    bend: vec3<f32>,
}

/// Sheets of `size_m` with seams between them. `p` in metres and `n` are in the axes of the geometry, `px` is a pixel.
fn add_panels(clean: Built, p: vec3<f32>, n: vec3<f32>, px: f32, size_m: f32) -> Built {
    var b = clean;
    // Planes through the object, one every sheet on each axis. A plane that lies along the surface makes no seam.
    let across = sqrt(max(vec3<f32>(1.0) - n*n, vec3<f32>(0.0)));
    let crosses = step(vec3<f32>(0.35), across);
    let size = vec3<f32>(size_m, 0.62*size_m, size_m);
    let s = (p - 0.04*n)/size + vec3<f32>(0.37, 0.21, 0.43);
    let away = (fract(s + 0.5) - 0.5)*size;
    let gap = abs(away)/max(across, vec3<f32>(0.05));
    let wide = 0.006; let soft = max(px, 0.002);
    let line = (1.0 - smoothstep(vec3<f32>(wide), vec3<f32>(wide + soft), gap))*crosses*min(1.0, 2.0*wide/soft);
    let seam = max(line.x, max(line.y, line.z));
    let tone = hash13(floor(s) + 3.0) - 0.5;
    b.color *= 1.0 + 0.16*tone;
    b.roughness += 0.12*tone;
    // The edge of a sheet is pressed in a little: light catches it on one side.
    let press = (1.0 - smoothstep(vec3<f32>(0.0), vec3<f32>(0.03), gap))*crosses*clamp(0.02/max(px, 0.0001), 0.0, 1.0);
    b.bend += 0.35*press*sign(away);
    // Screws 3 cm beside the seams, one every 15 cm.
    let near = noise_footprint_weight(px/0.02, vec2<f32>(1.0, 2.0));
    if near > 0.01 {
        let along = (fract(p/0.15) - 0.5)*0.15;
        let beside = abs(gap - vec3<f32>(0.03));
        let an = abs(n);
        var spot = 1.0;
        if an.y >= an.x && an.y >= an.z { spot = min(length(vec2<f32>(beside.x, along.z)), length(vec2<f32>(beside.z, along.x))); }
        else if an.x >= an.z { spot = min(length(vec2<f32>(beside.y, along.z)), length(vec2<f32>(beside.z, along.y))); }
        else { spot = min(length(vec2<f32>(beside.x, along.y)), length(vec2<f32>(beside.y, along.x))); }
        let screw = (1.0 - smoothstep(0.007, 0.007 + soft, spot))*near;
        b.color = mix(b.color, vec3<f32>(0.34, 0.35, 0.37), 0.8*screw);
        b.metallic = mix(b.metallic, 0.8, screw);
    }
    b.color *= 1.0 - 0.72*seam;
    b.roughness = mix(b.roughness, 0.9, seam);
    return b;
}

fn add_folds(flat_one: Built, p: vec3<f32>, px: f32, fold: f32, per_m: f32) -> Built {
    var b = flat_one;
    let foot = px*per_m; let window = vec2<f32>(1.0, 2.0);
    let folds = fbm_rot_gradient(p*per_m, 3, 0.55, foot, window);
    b.bend -= fold*folds.yzw;
    b.color *= 1.0 + 0.7*fold*(folds.x - 0.5);
    // Folds too small to see make the surface rougher instead.
    b.roughness += 0.2*fold*(1.0 - noise_footprint_weight(foot, window));
    return b;
}

fn surface_at(at: SurfacePoint, m: Material) -> SurfaceSample {
    let p = at.position*at.scale; let px = at.footprint_m;
    let broad = vnoise(p*1.9 + 5.0); let mid = mix(0.5, vnoise(p*13.0), 1.0 - smoothstep(0.03, 0.09, px));
    let near = 1.0 - smoothstep(0.003, 0.010, px);
    let rough = vnoise_gradient(p*90.0);
    let mottle = (0.6*broad + 0.4*mid - 0.5)*m.wear;
    var color = m.base_color*(1.0 + 0.30*mottle);
    var roughness = m.roughness + 0.25*mottle;
    var metallic = m.metallic;
    var bend = vec3<f32>(0.0);
    let built = m.panel_m > 0.0 || m.fold > 0.0;
    if built {
        let n = normalize(transpose(at.rotation)*at.normal);
        var b = Built(color, roughness, metallic, bend);
        if m.panel_m > 0.0 { b = add_panels(b, p, n, px, m.panel_m); }
        if m.fold > 0.0 { b = add_folds(b, p, px, m.fold, m.folds_per_m); }
        color = b.color; roughness = b.roughness; metallic = b.metallic;
        bend = at.rotation*(b.bend - n*dot(n, b.bend));
    }
    // Gravity is close to the geometry's Y for everything here that gets dusty.
    let up = max((transpose(at.rotation)*at.normal).y, 0.0);
    let low = smoothstep(m.dust_y + 0.25, m.dust_y - 0.25, p.y + 0.5*(broad - 0.5));
    var dust = clamp(m.dust*low*(0.35 + 0.65*up)*(0.55 + 0.9*mid), 0.0, 0.95);
    if m.settled > 0.0 {
        let cloud = fbm_rot_gradient(p*1.7, 4, 0.55, px*1.7, vec2<f32>(1.0, 2.0)).x;
        let height = p.y - m.dust_y;
        let thrown = (1.0 - smoothstep(0.0, 1.1, height + 0.9*(cloud - 0.5)))*step(-0.2, height);
        dust = max(dust, clamp(m.settled*(0.75*smoothstep(0.55, 0.98, up) + 0.6*thrown)*(0.35 + 1.3*cloud), 0.0, 0.85));
    }
    color = mix(color, vec3<f32>(0.20, 0.19, 0.18), dust);
    var normal = normalize(at.normal + at.rotation*rough.yzw*m.grain*near*0.10);
    if built { normal = normalize(normal + bend); }
    return SurfaceSample(false, color, clamp(roughness + 0.4*dust, 0.06, 1.0), metallic*(1.0 - dust), 0.5, normal, vec3<f32>(0.0));
}
@fragment
fn fragment(input: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    return lit_surface(input, is_front, surface_at(surface_point(input), mat));
}
