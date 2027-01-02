//! Shades each ground pixel once.
//!
//! The ground has triangles of a pixel or two, and a GPU shades every triangle in blocks of 2 x 2 pixels. So the tiles
//! only record in the deferred prepass which place a pixel shows (`ground_record.wesl`). Triangles that cover the view
//! then shade it. See `docs/architecture/terrain-layered-rendering.md`.
import bevy_pbr::render::{forward_io::{Vertex, VertexOutput}, mesh_functions, mesh_view_bindings::view, view_transformations};
@if(DEPTH_PREPASS && DEFERRED_PREPASS)
import bevy_pbr::render::mesh_view_bindings::{deferred_prepass_texture, depth_prepass_texture};
import super::ground_record::{record_ground, unpack_direction};

struct Ground {
    surface: VertexOutput,
    uv_gradients: mat2x2<f32>,
    /// The samples that show this ground.
    samples: u32,
}

/// The mesh is degenerate for every other pass; here its texture coordinates span the view. It has one triangle for each
/// sample of a pixel, and `normal.x` is the number of the sample.
@vertex
fn vertex(vertex: Vertex) -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4<f32>(vertex.uv * 2.0 - 1.0, 0.5, 1.0);
    out.uv = vertex.uv;
    out.world_normal = vec3<f32>(vertex.normal.x, 1.0, 0.0);
    var samples = 1.0;
    @if(MULTISAMPLED && !GROUND_SAMPLES_4) samples = 2.0;
    @if(MULTISAMPLED && GROUND_SAMPLES_4) samples = 4.0;
    if (vertex.normal.x + 0.5 > samples) { out.position = vec4<f32>(0.0, 0.0, 0.0, 1.0); }
    out.world_position = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    @if(VERTEX_OUTPUT_INSTANCE_INDEX) out.instance_index = vertex.instance_index;
    return out;
}

/// The line of sight through `frag`, as far as it gains one metre of depth.
fn line_of_sight(frag: vec2<f32>) -> vec3<f32> {
    let ndc = view_transformations::uv_to_ndc(view_transformations::frag_coord_to_uv(frag));
    let seen = view_transformations::position_ndc_to_view(vec3<f32>(ndc, 0.5));
    return view_transformations::direction_view_to_world(seen / -seen.z);
}

/// Where a sample lies, from the middle of its pixel.
@if(MULTISAMPLED)
fn sample_place(own: i32) -> vec2<f32> {
    @if(!GROUND_SAMPLES_4) return vec2<f32>(0.25 - 0.5 * f32(own));
    @if(GROUND_SAMPLES_4) {
        var places = array<vec2<f32>, 4>(
            vec2<f32>(-0.125, -0.375), vec2<f32>(0.375, -0.125), vec2<f32>(-0.375, 0.125), vec2<f32>(0.125, 0.375));
        return places[own];
    }
}

/// A view without a record shows no ground.
@if(!(DEPTH_PREPASS && DEFERRED_PREPASS))
fn load_ground(at: VertexOutput, half_extent: f32) -> Ground {
    var ground: Ground;
    ground.surface = at;
    discard;
    return ground;
}

/// `half_extent`: half of the size of the DEM, which spans the texture coordinates.
@if(DEPTH_PREPASS && DEFERRED_PREPASS)
fn load_ground(at: VertexOutput, half_extent: f32) -> Ground {
    let pixel = vec2<i32>(at.position.xy);
    let own = i32(at.world_normal.x + 0.5);
    @if(!MULTISAMPLED) let record = textureLoad(deferred_prepass_texture, pixel, 0);
    @if(!MULTISAMPLED) let depth = textureLoad(depth_prepass_texture, pixel, 0);
    @if(MULTISAMPLED) let record = textureLoad(deferred_prepass_texture, pixel, own);
    @if(MULTISAMPLED) let depth = textureLoad(depth_prepass_texture, pixel, own);
    if (record_ground(record) != mesh_functions::get_tag(at.instance_index)) { discard; }
    var samples = 1u;
    // Samples that show the same triangle have the same record. The first one shades for all of them.
    @if(MULTISAMPLED) {
        samples = 0u;
        for (var i = 0; i < i32(textureNumSamples(deferred_prepass_texture)); i += 1) {
            if (all(textureLoad(deferred_prepass_texture, pixel, i) == record)) { samples |= 1u << u32(i); }
        }
        if (firstTrailingBit(samples) < u32(own)) { discard; }
    }
    var ground: Ground;
    ground.surface = at;
    ground.surface.position.z = depth;
    ground.surface.uv = bitcast<vec2<f32>>(record.xy);
    ground.surface.world_normal = unpack_direction(record.z);
    // Seen from the eye: small differences between places far from the origin keep their precision.
    let sight = line_of_sight(at.position.xy);
    let plane = unpack_direction(record.w);
    var place = sight * -view_transformations::depth_ndc_to_view_z(depth);
    // The depth belongs to the place of the sample. The tiles recorded their place for the middle of the pixel.
    @if(MULTISAMPLED) {
        let sample_sight = line_of_sight(at.position.xy + sample_place(own));
        place *= dot(plane, sample_sight) / dot(plane, sight);
    }
    ground.surface.world_position = vec4<f32>(view.world_position + place, 1.0);
    // The same differences as `dpdx` and `dpdy` of the triangle: to the other pixel of the 2 x 2 block.
    let side = vec2<f32>(1 - 2 * (pixel & vec2<i32>(1)));
    let height = dot(plane, place);
    let right = line_of_sight(at.position.xy + vec2<f32>(side.x, 0.0));
    let down = line_of_sight(at.position.xy + vec2<f32>(0.0, side.y));
    let dx = (right * (height / dot(plane, right)) - place) * side.x;
    let dy = (down * (height / dot(plane, down)) - place) * side.y;
    let world_from_local = mesh_functions::get_world_from_local(at.instance_index);
    let linear = mat3x3<f32>(world_from_local[0].xyz, world_from_local[1].xyz, world_from_local[2].xyz);
    let per_metre = 1.0 / (2.0 * half_extent * dot(linear[0], linear[0]));
    ground.uv_gradients = mat2x2<f32>((transpose(linear) * dx).xz * per_metre, (transpose(linear) * dy).xz * per_metre);
    ground.samples = samples;
    return ground;
}
