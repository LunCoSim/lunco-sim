import super::lunco_noise::{hash13,hash_axes,hash_mixed};

fn partition_samples(previous: f32, cumulative: f32, demand: f32,
    budget: u32, intervals: u32) -> u32 {
    let remaining=f32(budget-intervals);
    return 1u+u32(round(cumulative/demand*remaining))
        -u32(round(previous/demand*remaining));
}

// Wrap the lattice itself, so periodic advection needs one 3D evaluation
// instead of crossfading two complete fields. Quantize frequency to 1/1024:
// one transported phase period then contains an integer number of cells.
fn periodic_noise(q: vec3<f32>, scale: f32, seed: f32) -> f32 {
    let period=max(1.0,round(1024.0*scale));
    let frequency=period/1024.0;
    let seed_phase=(seed-floor(seed/1024.0)*1024.0)*frequency;
    let p=vec3<f32>(q.xy*frequency,q.z*frequency+seed_phase);
    let cell=floor(p);
    let f=fract(p);let u=f*f*(3.0-2.0*f);
    let z0=cell.z-floor(cell.z/period)*period;
    let z1=select(z0+1.0,0.0,z0+1.0>=period);
    let low=hash_axes(vec3<f32>(cell.xy,z0));
    let high=hash_axes(vec3<f32>(cell.xy+vec2<f32>(1.0),z1));
    let n000=hash_mixed(low.x^low.y^low.z);
    let n100=hash_mixed(high.x^low.y^low.z);
    let n010=hash_mixed(low.x^high.y^low.z);
    let n110=hash_mixed(high.x^high.y^low.z);
    let n001=hash_mixed(low.x^low.y^high.z);
    let n101=hash_mixed(high.x^low.y^high.z);
    let n011=hash_mixed(low.x^high.y^high.z);
    let n111=hash_mixed(high.x^high.y^high.z);
    return mix(mix(mix(n000,n100,u.x),mix(n010,n110,u.x),u.y),
        mix(mix(n001,n101,u.x),mix(n011,n111,u.x),u.y),u.z);
}

fn axial_noise(z: f32, seed: f32) -> f32 {
    // Integer wrapping joins values and slopes without two 3D fields.
    let cell=floor(z);
    let a=hash13(vec3<f32>(seed,0.0,(cell-floor(cell/1024.0)*1024.0)));
    let b=hash13(vec3<f32>(seed,0.0,(cell+1.0-floor((cell+1.0)/1024.0)*1024.0)));
    let f=fract(z);
    return mix(a,b,f*f*(3.0-2.0*f));
}

fn centerline_offset(z: f32, phase: f32, seed: f32, radius: f32,
    bound_radius: f32, strength: f32, development: f32) -> vec2<f32> {
    // One translation per cross-section preserves its area. Its support stays
    // inside the physical observation envelope; gas station radii are unchanged.
    let q=z-phase;
    let warp=vec2<f32>(axial_noise(q,seed),axial_noise(q,seed+31.0))-0.5;
    let margin=max(0.0,bound_radius-radius);
    let amplitude=min(0.2*radius,1.41421356237*margin);
    return warp*amplitude*clamp(strength,0.0,1.0)*development;
}

fn radial_weight(radial: f32, development: f32, sigma: f32) -> f32 {
    let r=radial/sigma;
    if r>=1.0 {return 0.0;}
    let r2=r*r; let r4=r2*r2; let r8=r4*r4;
    let edge=1.0-r8; let core=1.0-r2; let core2=core*core;
    return mix((45.0/32.0)*edge*edge,5.0*core2*core2,development)/(sigma*sigma);
}

// Exact visible length fraction for a piecewise-constant integration segment.
// Averaging these over covered MSAA samples preserves partial opaque coverage
// without running the material field once for every sample.
fn segment_visibility(start: f32, width: f32, opaque_exit: f32) -> f32 {
    return clamp((opaque_exit-start)/width,0.0,1.0);
}

/// What one plume is made of, the same at all of its points.
struct Plume {
    bound_radius_m: f32,
    length_m: f32,
    exit_radius_m: f32,
    exit_temperature_k: f32,
    /// The transported distance, in exit radii.
    phase: f32,
    seed: f32,
    flicker: f32,
    flicker_scale: f32,
    core_fraction: f32,
    /// Width of the bright core far downstream, a share of the plume's.
    core_width: f32,
    /// Where the light starts to fade to nothing at the end, a share of the length.
    fade_start: f32,
    /// cd/m2 per metre for each W/m3.
    radiant_to_luminous: f32,
    fuel: vec3<f32>,
    core_color: vec3<f32>,
    edge_color: vec3<f32>,
    inner_hot_color: vec3<f32>,
    inner_edge_color: vec3<f32>,
}

/// The part of a plume between two stations of its profile.
struct PlumeSpan {
    /// Shares of the length.
    node0: f32,
    node1: f32,
    radius0: f32,
    radius1: f32,
    temperature0: f32,
    temperature1: f32,
    /// Logarithms of the emission in W/m3.
    log_emission0: f32,
    log_emission1: f32,
}

/// Where the profile's stations lie: denser near the exit.
fn plume_node(station: u32) -> f32 {
    return f32(station*station)/16.0;
}

/// Light from one point of a span, in cd/m2 per metre. `p` is in the space where the plume is a
/// cylinder of radius 1 about Y, from y = -0.5 at the exit to 0.5.
fn plume_emission(p: vec3<f32>, plume: Plume, span: PlumeSpan) -> vec3<f32> {
    let a=p.y+0.5;
    let f=clamp((a-span.node0)/(span.node1-span.node0),0.0,1.0);
    let radius=mix(span.radius0,span.radius1,f);
    let temperature=mix(span.temperature0,span.temperature1,f);
    let emission=exp(mix(span.log_emission0,span.log_emission1,f));
    if length(p.xz)*plume.bound_radius_m>1.15*radius {return vec3<f32>(0.0);}
    let z=a*plume.length_m;
    // Both layers leave the entire exit disk. A narrow rendering core is
    // a downstream optical profile, never a smaller physical nozzle.
    let development=smoothstep(0.0,4.0*plume.exit_radius_m,z);
    let sigma=mix(1.0,plume.core_width,development);
    // Convected spatial texture uses Modelica distance: pause, time scaling
    // and shutdown share the simulation clock, with no render-clock mirror.
    let q=vec3<f32>(p.x*plume.bound_radius_m/plume.exit_radius_m,
        p.z*plume.bound_radius_m/plume.exit_radius_m,z/plume.exit_radius_m-plume.phase);
    let offset=centerline_offset(z/plume.exit_radius_m,plume.phase,plume.seed,radius,
        plume.bound_radius_m,plume.flicker,development);
    let radial=length(p.xz*plume.bound_radius_m-offset)/radius;
    if radial>=1.0 {return vec3<f32>(0.0);}
    let n0=periodic_noise(q,1.7,plume.seed);
    let n1=periodic_noise(q,plume.flicker_scale,plume.seed+53.0);
    let noise_weight=smoothstep(0.25,0.75,0.7*n0+0.3*n1);
    let intermittent=noise_weight*noise_weight*noise_weight;
    // An attached jet has a filled, coherent exit, with increasing
    // downstream structure. Noise attenuates, never creates radiant power.
    let texture=mix(1.0,intermittent,clamp(plume.flicker,0.0,1.0)*development);
    let outer_weight=radial_weight(radial,development,1.0)*(1.0-plume.core_fraction);
    let inner_weight=radial_weight(radial,development,sigma)*plume.core_fraction;
    let tail=1.0-smoothstep(plume.fade_start,1.0,a);
    let hot=clamp(temperature/max(1.0,plume.exit_temperature_k),0.0,1.0)*(1.0-radial*radial);
    let tint=mix(plume.edge_color*plume.fuel,plume.core_color*mix(plume.fuel,vec3<f32>(1.0),0.7),hot);
    let chroma=tint/max(0.000001,dot(tint,vec3<f32>(0.2126,0.7152,0.0722)));
    let inner_hot=clamp(temperature/max(1.0,plume.exit_temperature_k),0.0,1.0)
        *max(0.0,1.0-radial*radial/(sigma*sigma));
    let inner_tint=mix(plume.inner_edge_color*plume.fuel,
        plume.inner_hot_color*mix(plume.fuel,vec3<f32>(1.0),0.7),inner_hot);
    let inner_chroma=inner_tint/max(0.000001,dot(inner_tint,vec3<f32>(0.2126,0.7152,0.0722)));
    let luminous_emission=emission*plume.radiant_to_luminous;
    return (chroma*outer_weight+inner_chroma*inner_weight)*luminous_emission*texture*tail;
}
