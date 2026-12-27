//!@capability lunco.shadow-receiver.surface.v1
import super::medium::MediumSample;
import super::plume_field::{Plume,PlumeSpan,plume_emission,plume_node,partition_samples,segment_visibility};
import super::volume::{VolumeLight,VolumeRay,no_light,solid_samples};
import super::volume_resolution::volume_march_start;

//! Optically thin, energy-bounded combustion emission. Modelica supplies five
//! radius/temperature/emissivity stations and transported distance. Interpolate
//! the state and integrate j ds; no gas dynamics or engine policy runs here.
//! One Cylinder bounds both normalized optical components. The core fraction
//! partitions one radiative estimate. Area-preserving axial warp and bounded
//! attenuation keep the emitted field within that estimate.
//! The path tracer reads the same emission through `medium_at`.
//!@capability lunco.medium.v1
//!@default fuel_color_r 1.0
//!@default fuel_color_g 1.0
//!@default fuel_color_b 1.0
//!@default core_color 1.0,1.0,1.0
//!@default throttle 0.0
//!@default plume_length_fraction 0.0
//!@default edge_color 1.0,0.5,0.2
//!@default flicker 0.8
//!@default flicker_scale 6.0
//!@default steps 128.0
//!@default core_fraction 0.7
//!@default core_width 0.45
//!@default inner_hot_color 1.0,1.0,1.0
//!@default inner_edge_color 1.0,0.5,0.2
//!@ui      fade_start 0 0.95 "Where the end fade starts, a share of the length"
//!@default fade_start 0.85
//!@default seed 0.0
//!@default bound_radius_m 0.0
//!@default profile_length_m 0.0
//!@default flow_phase_sin 0.0
//!@default flow_phase_cos 1.0
//!@default luminous_efficacy_lm_w 0.0
//!@default radius_m_0 0.0
//!@default radius_m_1 0.0
//!@default radius_m_2 0.0
//!@default radius_m_3 0.0
//!@default radius_m_4 0.0
//!@default temperature_k_0 0.0
//!@default temperature_k_1 0.0
//!@default temperature_k_2 0.0
//!@default temperature_k_3 0.0
//!@default temperature_k_4 0.0
//!@default emission_w_m3_0 0.0
//!@default emission_w_m3_1 0.0
//!@default emission_w_m3_2 0.0
//!@default emission_w_m3_3 0.0
//!@default emission_w_m3_4 0.0
struct Material {
    fuel_color_r: f32,
    fuel_color_g: f32,
    fuel_color_b: f32,
    core_color: vec3<f32>,
    throttle: f32,
    plume_length_fraction: f32,
    edge_color: vec3<f32>,
    flicker: f32,
    flicker_scale: f32,
    steps: f32,
    core_fraction: f32,
    core_width: f32,
    inner_hot_color: vec3<f32>,
    inner_edge_color: vec3<f32>,
    fade_start: f32,
    seed: f32,
    bound_radius_m: f32,
    profile_length_m: f32,
    flow_phase_sin: f32,
    flow_phase_cos: f32,
    luminous_efficacy_lm_w: f32,
    radius_m_0: f32,
    radius_m_1: f32,
    radius_m_2: f32,
    radius_m_3: f32,
    radius_m_4: f32,
    temperature_k_0: f32,
    temperature_k_1: f32,
    temperature_k_2: f32,
    temperature_k_3: f32,
    temperature_k_4: f32,
    emission_w_m3_0: f32,
    emission_w_m3_1: f32,
    emission_w_m3_2: f32,
    emission_w_m3_3: f32,
    emission_w_m3_4: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;

/// Whether the engine runs and its profile is known.
fn is_lit(m: Material) -> bool {
    return !(m.throttle<=0.0 || m.plume_length_fraction<=0.0 || m.profile_length_m<=0.0
        || m.bound_radius_m<=0.0 || m.radius_m_0<=0.0);
}

fn plume_of(m: Material) -> Plume {
    return Plume(m.bound_radius_m,m.profile_length_m,m.radius_m_0,m.temperature_k_0,
        atan2(m.flow_phase_sin,m.flow_phase_cos)*1024.0/6.283185307179586,
        m.seed,m.flicker,m.flicker_scale,clamp(m.core_fraction,0.0,1.0),clamp(m.core_width,0.1,1.0),clamp(m.fade_start,0.0,0.95),
        m.luminous_efficacy_lm_w/(4.0*3.14159265359),
        max(vec3<f32>(m.fuel_color_r,m.fuel_color_g,m.fuel_color_b),vec3<f32>(0.0)),
        m.core_color,m.edge_color,m.inner_hot_color,m.inner_edge_color);
}

/// The plume emits, and lets all light through.
fn medium_at(position: vec3<f32>, m: Material) -> MediumSample {
    return MediumSample(0.0,0.0,vec3<f32>(0.0),emission_at(position,m));
}

fn medium_majorant(m: Material) -> f32 {
    return 0.0;
}

fn emission_at(p: vec3<f32>, m: Material) -> vec3<f32> {
    if !is_lit(m) {return vec3<f32>(0.0);}
    let station=min(u32(sqrt(max(p.y+0.5,0.0))*4.0),3u);
    let radii=array<f32,5>(m.radius_m_0,m.radius_m_1,m.radius_m_2,m.radius_m_3,m.radius_m_4);
    let temps=array<f32,5>(m.temperature_k_0,m.temperature_k_1,m.temperature_k_2,m.temperature_k_3,m.temperature_k_4);
    let emissivity=array<f32,5>(m.emission_w_m3_0,m.emission_w_m3_1,m.emission_w_m3_2,m.emission_w_m3_3,m.emission_w_m3_4);
    if emissivity[station]<=0.0 || emissivity[station+1u]<=0.0 {return vec3<f32>(0.0);}
    let span=PlumeSpan(plume_node(station),plume_node(station+1u),radii[station],radii[station+1u],
        temps[station],temps[station+1u],log(emissivity[station]),log(emissivity[station+1u]));
    return plume_emission(p,plume_of(m),span);
}

fn safe_direction(d: vec3<f32>) -> vec3<f32> {
    return select(vec3<f32>(-1.0),vec3<f32>(1.0),d>=vec3<f32>(0.0))*max(abs(d),vec3<f32>(0.00001));
}

/// Along the way the plume counts in lengths of its unit cylinder.
fn light_along(ray: VolumeRay) -> VolumeLight {
    if !is_lit(mat) { return no_light(); }
    let eye=ray.start;
    let units_per_metre=length(ray.direction);
    let toward=ray.direction/units_per_metre;
    // One ray through the pixel's middle serves all of its samples, and each
    // covered sample keeps its own opaque exit.
    let solids=solid_samples(ray);
    if solids.count==0u {return no_light();}
    let scene_exit=solids.farthest_m*units_per_metre;
    let inv=1.0/safe_direction(toward);
    let maximum_samples=u32(clamp(mat.steps,16.0,512.0));
    let radii=array<f32,5>(mat.radius_m_0,mat.radius_m_1,mat.radius_m_2,mat.radius_m_3,mat.radius_m_4);
    let temps=array<f32,5>(mat.temperature_k_0,mat.temperature_k_1,mat.temperature_k_2,mat.temperature_k_3,mat.temperature_k_4);
    let emissivity=array<f32,5>(mat.emission_w_m3_0,mat.emission_w_m3_1,mat.emission_w_m3_2,mat.emission_w_m3_3,mat.emission_w_m3_4);
    let plume=plume_of(mat);
    let march_start=volume_march_start(ray.pixel,0.5,plume.phase);
    var radiance=vec3<f32>(0.0);
    let metres_per_unit=length(toward*vec3<f32>(mat.bound_radius_m,mat.profile_length_m,mat.bound_radius_m));
    var entries: array<f32,4>;
    var exits: array<f32,4>;
    var demands: array<f32,4>;
    var demand=0.0;
    var interval_count=0u;
    var first=1.0e30;var last=0.0;
    for(var station=0u;station<4u;station+=1u) {
        if emissivity[station]<=0.0 || emissivity[station+1u]<=0.0 {continue;}
        let node0=plume_node(station);
        let node1=plume_node(station+1u);
        let bound=min(1.0,1.15*max(radii[station],radii[station+1u])/mat.bound_radius_m);
        let slab0=(vec3<f32>(-bound,node0-0.5,-bound)-eye)*inv;
        let slab1=(vec3<f32>(bound,node1-0.5,bound)-eye)*inv;
        let near=min(slab0,slab1);let far=max(slab0,slab1);
        let entry=max(0.0,max(near.x,max(near.y,near.z)));
        let exit=min(scene_exit,min(far.x,min(far.y,far.z)));
        if exit<=entry {continue;}
        entries[station]=entry;exits[station]=exit;
        first=min(first,entry);last=max(last,exit);
        let target_step=max(0.00001,radii[station]*plume.core_width*0.08);
        demands[station]=max(1.0,ceil((exit-entry)*metres_per_unit/target_step));
        demand+=demands[station];interval_count+=1u;
    }
    if interval_count==0u {return no_light();}
    let budget=min(maximum_samples,u32(demand));
    var cumulative=0.0;
    for(var station=0u;station<4u;station+=1u) {
        if demands[station]==0.0 {continue;}
        let previous=cumulative;
        cumulative+=demands[station];
        let count=partition_samples(previous,cumulative,demand,budget,interval_count);
        let entry=entries[station];let exit=exits[station];
        let step=(exit-entry)/f32(count);let ds=step*metres_per_unit;
        let span=PlumeSpan(plume_node(station),plume_node(station+1u),radii[station],radii[station+1u],
            temps[station],temps[station+1u],log(emissivity[station]),log(emissivity[station+1u]));
        for(var i=0u;i<count;i+=1u) {
            let segment_start=entry+f32(i)*step;
            var visibility=0.0;
            for(var sample=0u;sample<solids.count;sample+=1u) {
                visibility+=segment_visibility(segment_start,step,solids.distance_m[sample]*units_per_metre);
            }
            visibility/=f32(solids.count);
            let p=eye+toward*(segment_start+march_start*step);
            radiance+=plume_emission(p,plume,span)*ds*visibility;
        }
    }
    return VolumeLight(radiance,0.0,0.5*(first+last)/units_per_metre);
}
