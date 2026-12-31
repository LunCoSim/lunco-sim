//! Content-addressed **tile mesh bake cache** — `lunco-precompute` Substrate B
//! applied to the CDLOD tile bakes (see `docs/architecture/caching-and-precompute-strategy.md`).
//!
//! A tile's geometry is a pure function of `(composed surface, quad node, mesh
//! resolution)`, so it is cacheable across runs and — because the key derives
//! from [`SurfaceOracle::surface_key`] (base DEM heights + modifier parameters)
//! — byte-identical across peers. A warm reload of the same terrain streams its
//! near-field from disk instead of re-sampling the oracle per vertex; a live
//! layer edit changes the surface key, so stale entries are simply never matched
//! (content-addressed → no invalidation).
//!
//! The blob is a counts header and the mesh arrays as little-endian words. An
//! index count of zero states a regular grid, whose triangles and edge masks
//! follow from its resolution; only a tile stitched to the DEM boundary stores
//! its own. The words are split into byte planes, because the bytes of equal
//! significance in neighbouring vertices are alike and compress well. Bump
//! [`CACHE_FORMAT_VERSION`] on any bake-math or layout change.

use std::path::Path;
use std::sync::Arc;

use lunco_terrain_core::{HeightSource, QuadCoord, Square};

use crate::band::SurfaceBand;
use crate::oracle::SurfaceOracle;
use crate::tile_mesh::{TileMesh, TileTopology, bake_tile_mesh_with_boundary};

/// Current geometry/layout contract for persisted visual tile bakes. Bump on
/// changes to sampling math, boundary topology, normals, morphs, or blob layout.
/// The revision is part of the content key; incompatible bakes cannot be read.
const CACHE_FORMAT_VERSION: u64 = 21;

/// One tile bake as a [`lunco_precompute::Bake`] entry.
struct TileBake<'a> {
    oracle: &'a SurfaceOracle,
    coord: QuadCoord,
    region: Square,
    res: usize,
}

/// The cache subdirectory of this bake; `limit_computed_cache` bounds its size.
pub(crate) const CACHE_NAMESPACE: &str = "terrain/tiles";

impl lunco_precompute::Bake for TileBake<'_> {
    type Output = TileMesh;
    const NAMESPACE: &'static str = CACHE_NAMESPACE;
    /// A tile loads in under 1 ms. Plain and cratered ground bakes in 1 to 2 ms;
    /// synthesized detail and regional terrain take 6 to 18 ms.
    const WORTH_STORING: std::time::Duration = std::time::Duration::from_millis(4);

    fn key(&self) -> u64 {
        let mut h = lunco_precompute::Fnv1a::new();
        h.write_u64(CACHE_FORMAT_VERSION);
        h.write_u64(self.oracle.surface_key());
        h.write_u64(self.coord.depth as u64);
        h.write_u64(self.coord.x as u64);
        h.write_u64(self.coord.z as u64);
        h.write_u64(self.res as u64);
        // region/origin derive from (root extent, coord), but fold them anyway so
        // a root-extent change can never alias.
        h.write_u64(self.region.center[0].to_bits());
        h.write_u64(self.region.center[1].to_bits());
        h.write_u64(self.region.half.to_bits());
        h.finish()
    }

    fn bake(&self) -> TileMesh {
        // Each terrain product derives its filter from its own lattice through
        // [`SurfaceBand`]. The visual band keeps features ≥ 2·step (Nyquist for
        // this tile's vertex spacing); the
        // morph-target band lives on the parent's 2×-spaced lattice so it gates
        // at 4·step (a fully-morphed tile IS the parent surface).
        let step = self.region.side() / (self.res.max(2) - 1) as f64;
        // Scoped to THIS tile's footprint: the bake samples a `(res+2)²` lattice
        // (one ghost step past each edge) plus a 0.5 m morph-normal probe, so the
        // margin covers everything sampled and nothing more. Crater fields then
        // gather their handful of nearby placements once per tile instead of
        // per vertex — and a coarse tile's gate drops the small-crater carpet
        // outright rather than rejecting it 16 k times.
        let margin = 2.0 * step + 1.0;
        let limited = SurfaceBand::visual(step).limited_region(self.oracle, self.region, margin);
        let parent_limited =
            SurfaceBand::visual_parent(step).limited_region(self.oracle, self.region, margin);
        // Anchor Y at the FULL-oracle surface height under the tile centre — the same
        // value `spawn_tile`/the collider ring use to place the tile's `CellCoord`, so
        // mesh geometry and entity origin agree. (Full oracle, not `limited`, so the
        // placement matches what the visualiser samples with `hf.0.height_at`.)
        let origin_y = self
            .oracle
            .height_at(self.region.center[0], self.region.center[1]);
        let mesh = bake_tile_mesh_with_boundary(
            &limited,
            &parent_limited,
            self.oracle,
            self.region,
            self.res,
            f64::from(self.oracle.domain_half_extent()),
            self.region.center,
            origin_y,
            self.oracle.domain_resolution(),
        );
        local_material_uvs(mesh, self.oracle)
    }

    fn store(dir: &Path, out: &TileMesh) -> lunco_precompute::StorageResult<()> {
        lunco_precompute::store_blob(dir, "mesh.bin", &tile_mesh_to_bytes(out))
    }

    fn load(&self, dir: &Path) -> Option<TileMesh> {
        tile_mesh_from_bytes(&lunco_precompute::load_blob(dir, "mesh.bin")?, self.res)
    }
}

/// Keep authored site maps in their original metre frame when the geometry
/// domain extends beyond the site. The region's appearance owner can use UVs
/// outside [0, 1] to transition away from the local material.
fn local_material_uvs(mut mesh: TileMesh, oracle: &SurfaceOracle) -> TileMesh {
    let scale = oracle.domain_half_extent() / oracle.half_extent();
    if scale != 1.0 {
        for uv in &mut mesh.uvs {
            uv[0] = (uv[0] - 0.5) * scale + 0.5;
            uv[1] = (uv[1] - 0.5) * scale + 0.5;
        }
    }
    mesh
}

/// Bake one CDLOD tile through the content-addressed disk cache: load on a key
/// hit, bake + persist on a miss. Pure either way; safe off-thread.
pub fn bake_tile_mesh_cached(
    oracle: &SurfaceOracle,
    coord: QuadCoord,
    region: Square,
    res: usize,
) -> TileMesh {
    lunco_precompute::bake_or_load(
        &TileBake {
            oracle,
            coord,
            region,
            res,
        },
        &lunco_assets_core::cache_dir(),
    )
}

/// Wasm counterpart of [`bake_tile_mesh_cached`]. OPFS is asynchronous, so the
/// browser path performs the same content-addressed lookup at the async task
/// boundary instead of routing through the native-only synchronous cache API.
#[cfg(target_arch = "wasm32")]
pub async fn bake_tile_mesh_cached_async(
    oracle: std::sync::Arc<SurfaceOracle>,
    coord: QuadCoord,
    region: Square,
    res: usize,
) -> TileMesh {
    use lunco_precompute::Bake;

    let bake = TileBake {
        oracle: oracle.as_ref(),
        coord,
        region,
        res,
    };
    let key_hex = lunco_precompute::key_hex(bake.key());
    if let Some(blob) = lunco_storage::opfs_blob::read(TileBake::NAMESPACE, &key_hex).await {
        if let Some(mesh) = tile_mesh_from_bytes(&blob, res) {
            return mesh;
        }
    }

    let mesh = bake.bake();
    let blob = tile_mesh_to_bytes(&mesh);
    wasm_bindgen_futures::spawn_local(async move {
        lunco_storage::opfs_blob::write(TileBake::NAMESPACE, &key_hex, &blob).await;
    });
    mesh
}

/// Words per vertex: positions, morph targets, morph normals, normals, UVs.
const VERTEX_WORDS: usize = 3 + 3 + 3 + 3 + 2;
const EDGE_MASK_WORDS: usize = 4;
const HEADER_BYTES: usize = 16;

fn tile_mesh_to_bytes(m: &TileMesh) -> Vec<u8> {
    let (edge_masks, indices): (&[[u8; 4]], &[u32]) = if m.topology.is_grid {
        (&[], &[])
    } else {
        (&m.topology.edge_masks, &m.topology.indices)
    };
    let words: Vec<u32> = [
        m.positions.as_flattened(),
        m.morph_targets.as_flattened(),
        m.morph_normals.as_flattened(),
        m.normals.as_flattened(),
        m.uvs.as_flattened(),
    ]
    .into_iter()
    .flatten()
    .map(|value| value.to_bits())
    .chain(
        edge_masks
            .as_flattened()
            .iter()
            .map(|&mask| (f32::from(mask) / 255.0).to_bits()),
    )
    .chain(indices.iter().copied())
    .collect();
    let mut out = Vec::with_capacity(HEADER_BYTES + words.len() * 4);
    out.extend_from_slice(&(m.positions.len() as u64).to_le_bytes());
    out.extend_from_slice(&(indices.len() as u64).to_le_bytes());
    for plane in 0..4 {
        out.extend(words.iter().map(|word| word.to_le_bytes()[plane]));
    }
    out
}

fn tile_mesh_from_bytes(b: &[u8], resolution: usize) -> Option<TileMesh> {
    let (header, planes) = b.split_at_checked(HEADER_BYTES)?;
    let count = |bytes: &[u8]| usize::try_from(u64::from_le_bytes(bytes.try_into().ok()?)).ok();
    let verts = count(&header[..8])?;
    let idx_count = count(&header[8..])?;
    let regular = idx_count == 0;
    let grid = resolution.max(2).checked_pow(2)?;
    if verts < grid || (regular && verts != grid) || idx_count % 3 != 0 {
        return None;
    }
    // The size must match exactly (truncated or foreign → rebake).
    let vertex_words = VERTEX_WORDS + if regular { 0 } else { EDGE_MASK_WORDS };
    let word_count = verts.checked_mul(vertex_words)?.checked_add(idx_count)?;
    if planes.len() != word_count.checked_mul(4)? {
        return None;
    }
    let (low, high) = planes.split_at(word_count * 2);
    let ((b0, b1), (b2, b3)) = (low.split_at(word_count), high.split_at(word_count));
    let words: Vec<u32> = b0
        .iter()
        .zip(b1)
        .zip(b2.iter().zip(b3))
        .map(|((b0, b1), (b2, b3))| u32::from_le_bytes([*b0, *b1, *b2, *b3]))
        .collect();
    let (vertices, indices) = words.split_at(verts * vertex_words);
    let mut rest = vertices;
    let positions = take_vectors(&mut rest, verts)?;
    let morph_targets = take_vectors(&mut rest, verts)?;
    let morph_normals = take_vectors(&mut rest, verts)?;
    let normals = take_vectors(&mut rest, verts)?;
    let uvs = take_vectors(&mut rest, verts)?;
    let topology = if regular {
        TileTopology::grid(resolution.max(2))
    } else {
        if indices.iter().any(|&index| index as usize >= verts) {
            return None;
        }
        let edge_masks = take_vectors(&mut rest, verts)?
            .into_iter()
            .map(edge_mask)
            .collect::<Option<_>>()?;
        Arc::new(TileTopology {
            edge_masks,
            indices: indices.to_vec(),
            is_grid: false,
        })
    };
    Some(TileMesh {
        positions,
        morph_targets,
        morph_normals,
        normals,
        uvs,
        topology,
    })
}

/// A stored edge mask holds 1.0 for a member and 0.0 for the rest.
fn edge_mask(stored: [f32; 4]) -> Option<[u8; 4]> {
    stored
        .iter()
        .all(|&member| member == 0.0 || member == 1.0)
        .then(|| stored.map(|member| if member == 1.0 { u8::MAX } else { 0 }))
}

/// Take `count` vectors off the front of `words`. A value that is not finite
/// makes the blob invalid.
fn take_vectors<const N: usize>(words: &mut &[u32], count: usize) -> Option<Vec<[f32; N]>> {
    let (taken, rest) = words.split_at_checked(count.checked_mul(N)?)?;
    *words = rest;
    let (vectors, _) = taken.as_chunks::<N>();
    vectors
        .iter()
        .map(|vector| {
            let vector = vector.map(f32::from_bits);
            vector
                .iter()
                .all(|value| value.is_finite())
                .then_some(vector)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupted_tile_header_cannot_overflow_decode() {
        assert!(tile_mesh_from_bytes(&[255; 16], 2).is_none());
    }

    #[test]
    fn visual_bake_retains_submillimetre_measured_relief() {
        use lunco_obstacle_field::field::HeightGrid;
        use lunco_precompute::Bake;
        use std::sync::Arc;

        let mut grid = HeightGrid::new_flat(9, 4.0);
        grid.heights[4 * 9 + 5] = 0.0004;
        let oracle = SurfaceOracle::bare(Arc::new(grid));
        let mesh = TileBake {
            oracle: &oracle,
            coord: QuadCoord {
                depth: 2,
                x: 2,
                z: 2,
            },
            region: Square {
                center: [1.0, 1.0],
                half: 1.0,
            },
            res: 5,
        }
        .bake();
        // This interior tile's first row crosses the measured post at (1, 0).
        // Rendering keeps the source height at its explicit f32 boundary.
        assert_eq!(mesh.positions[2], [0.0, 0.0004_f32, -1.0]);
    }

    #[test]
    fn regional_mesh_preserves_site_material_coordinates() {
        use lunco_geotiff::{GeoFrame, GeoTransform};
        use lunco_obstacle_field::field::HeightGrid;
        use lunco_terrain_bake::regional::RegisteredRegionalSurface;
        use std::sync::Arc;
        let local = Arc::new(HeightGrid::new_flat(17, 8.0));
        let regional = Arc::new(HeightGrid::new_flat(33, 32.0));
        let geo = |half: f64, res| {
            GeoTransform::centred_square(2.0 * half, res, 1_737_400.0, 26.0, 3.0)
                .with_frame(GeoFrame::MoonMe)
        };
        let pair =
            RegisteredRegionalSurface::new(local, geo(8.0, 17), regional, geo(32.0, 33), 4.0, 0.0)
                .unwrap();
        let oracle = SurfaceOracle::registered(Arc::new(pair), Vec::new());
        let mesh = TileMesh {
            positions: vec![],
            morph_targets: vec![],
            morph_normals: vec![],
            normals: vec![],
            uvs: vec![[0.375, 0.625], [0.0, 1.0]],
            topology: TileTopology::grid(2),
        };
        let remapped = local_material_uvs(mesh, &oracle);
        assert_eq!(remapped.uvs, vec![[0.0, 1.0], [-1.5, 2.5]]);
    }

    /// Baked tiles come back bit for bit, whether their triangles are stored
    /// (at the DEM boundary) or follow from the resolution (everywhere else).
    #[test]
    fn baked_tiles_roundtrip_exactly() {
        use lunco_obstacle_field::field::HeightGrid;
        use lunco_precompute::Bake;
        use std::sync::Arc;

        let mut grid = HeightGrid::new_flat(33, 64.0);
        for (i, height) in grid.heights.iter_mut().enumerate() {
            *height = (i as f64 * 0.37).sin() * 3.0;
        }
        let oracle = SurfaceOracle::bare(Arc::new(grid));
        let res = 17;
        let word_bytes = |words: usize| HEADER_BYTES + words * 4;
        for (x, z, regular) in [(1, 1, true), (0, 0, false), (3, 1, false)] {
            let mesh = TileBake {
                oracle: &oracle,
                coord: QuadCoord { depth: 2, x, z },
                region: Square {
                    center: [x, z].map(|i| f64::from(i as u32) * 32.0 - 48.0),
                    half: 16.0,
                },
                res,
            }
            .bake();
            assert_eq!(mesh.topology.is_grid, regular);
            let bytes = tile_mesh_to_bytes(&mesh);
            if regular {
                assert_eq!(bytes.len(), word_bytes(res * res * VERTEX_WORDS));
            }
            let loaded = tile_mesh_from_bytes(&bytes, res).expect("roundtrip");
            assert_eq!(loaded, mesh);
            assert_eq!(
                Arc::ptr_eq(&loaded.topology, &mesh.topology),
                regular,
                "regular tiles share one topology"
            );
            assert_eq!(tile_mesh_from_bytes(&bytes, res + 1), None);
        }
    }

    #[test]
    fn roundtrip_bytes() {
        let stitched = |indices| {
            Arc::new(TileTopology {
                edge_masks: vec![[255, 0, 255, 0]; 4],
                indices,
                is_grid: false,
            })
        };
        let m = TileMesh {
            positions: vec![[0., 1., 0.], [1., 2., 0.], [0., 3., 1.], [1., 4., 1.]],
            morph_targets: vec![[0., 0., 0.], [1., 0., 0.], [0., 0., 1.], [1., 0., 1.]],
            morph_normals: vec![[1., 0., 0.]; 4],
            normals: vec![[0., 1., 0.]; 4],
            uvs: vec![[0., 0.], [1., 0.], [0., 1.], [1., 1.]],
            topology: stitched(vec![0, 1, 2, 2, 1, 3]),
        };
        let b = tile_mesh_to_bytes(&m);
        let r = tile_mesh_from_bytes(&b, 2).expect("roundtrip");
        assert_eq!(m, r);
        assert!(tile_mesh_from_bytes(&b, 3).is_none());
        assert!(tile_mesh_from_bytes(&[0; 16], 2).is_none());
        let mut invalid = m.clone();
        invalid.topology = stitched(vec![4, 1, 2, 2, 1, 3]);
        assert!(tile_mesh_from_bytes(&tile_mesh_to_bytes(&invalid), 2).is_none());
        invalid.topology = m.topology.clone();
        invalid.positions[0][1] = f32::NAN;
        assert!(tile_mesh_from_bytes(&tile_mesh_to_bytes(&invalid), 2).is_none());
        // Truncated / padded blobs are rejected (→ rebake), never mis-parsed.
        assert!(tile_mesh_from_bytes(&b[..b.len() - 1], 2).is_none());
        let mut padded = b;
        padded.push(0);
        assert!(tile_mesh_from_bytes(&padded, 2).is_none());
    }
}
