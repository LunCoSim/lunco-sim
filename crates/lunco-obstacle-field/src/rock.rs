//! Procedural faceted rock meshes.
//!
//! A buried core and smaller fractured blocks share one seeded mesh per size
//! bucket. Each block uses 12 triangles, including on the highest quality tier.

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
// `bevy_mesh`, not `bevy::render` — `PrimitiveTopology` is re-exported from
// `wgpu-types` and needs no render pipeline. See docs/architecture/render-decoupling.md.
use bevy_mesh::Indices;
use bevy_mesh::PrimitiveTopology;
use rand::RngExt;
use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::SeedableRng;

fn axis(i: usize) -> Vec3 {
    match i % 3 {
        0 => Vec3::X,
        1 => Vec3::Y,
        _ => Vec3::Z,
    }
}

/// Split the normals along a fracture but share corner positions across faces.
fn append_box(
    positions: &mut Vec<[f32; 3]>,
    normals: &mut Vec<[f32; 3]>,
    uvs: &mut Vec<[f32; 2]>,
    indices: &mut Vec<u32>,
    half: Vec3,
    offset: Vec3,
    rot: Quat,
    cuts: [f32; 8],
) {
    let h = [half.x, half.y, half.z];
    for a in 0..3 {
        let b = (a + 1) % 3;
        let c = (a + 2) % 3;
        let na = axis(a);
        for &sign in &[-1.0f32, 1.0] {
            let center = na * sign * h[a];
            let du = axis(b) * h[b];
            let dv = axis(c) * h[c];
            let corners = [
                center - du - dv,
                center + du - dv,
                center + du + dv,
                center - du + dv,
            ];
            let start = positions.len() as u32;
            for corner in corners {
                let cut = cuts[corner.cmpgt(Vec3::ZERO).bitmask() as usize];
                let p = rot * (corner * cut) + offset;
                let radial = corner.normalize_or_zero();
                let normal = rot * (na * sign).lerp(radial, 0.74).normalize();
                positions.push([p.x, p.y, p.z]);
                normals.push([normal.x, normal.y, normal.z]);
                uvs.push([0.0, 0.0]);
            }
            // Material is double-sided, so winding is cosmetic — keep it
            // consistent per face direction anyway.
            if sign > 0.0 {
                indices.extend_from_slice(&[
                    start,
                    start + 1,
                    start + 2,
                    start,
                    start + 2,
                    start + 3,
                ]);
            } else {
                indices.extend_from_slice(&[
                    start,
                    start + 2,
                    start + 1,
                    start,
                    start + 3,
                    start + 2,
                ]);
            }
        }
    }
}

/// Build a faceted rock mesh of roughly `radius` metres from `cube_count` merged
/// boxes. `seed` makes the shape deterministic (and varied across seeds).
pub fn faceted_rock_mesh(seed: u64, cube_count: usize, radius: f32) -> Mesh {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    for i in 0..cube_count.max(1) {
        // Keep the largest fragment centred on the contact sphere. Smaller
        // fragments overlap it even when their longest axes tilt away.
        let (half, offset) = if i == 0 {
            (Vec3::new(0.51, 0.49, 0.45), Vec3::new(0.0, 0.09, 0.0))
        } else {
            (
                Vec3::new(
                    rng.random_range(0.27..0.43),
                    rng.random_range(0.19..0.36),
                    rng.random_range(0.22..0.39),
                ),
                Vec3::new(
                    rng.random_range(-0.34..0.34),
                    rng.random_range(0.01..0.28),
                    rng.random_range(-0.34..0.34),
                ),
            )
        };
        let rot = Quat::from_euler(
            EulerRot::XYZ,
            rng.random_range(0.0..std::f32::consts::TAU),
            rng.random_range(0.0..std::f32::consts::TAU),
            rng.random_range(0.0..std::f32::consts::TAU),
        );
        append_box(
            &mut positions,
            &mut normals,
            &mut uvs,
            &mut indices,
            half * radius,
            offset * radius,
            rot,
            std::array::from_fn(|_| rng.random_range(0.75..1.12)),
        );
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    let colors: Vec<_> = positions
        .iter()
        .map(|p| {
            let dust = (0.7 - p[1] / radius.max(f32::MIN_POSITIVE)).clamp(0.0, 1.0);
            let tone = 0.59 + 0.18 * dust;
            [tone, tone * 0.97, tone * 0.94, 1.0]
        })
        .collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}
