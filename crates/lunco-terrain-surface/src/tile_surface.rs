//! The points of a drawn tile that the application reads.

use std::sync::Arc;

use crate::tile_mesh::{TileMesh, TileTopology};

/// The arrays of a drawn tile that the application reads: camera collision,
/// publication admission and queries.
#[derive(Debug)]
pub(crate) struct TileSurface {
    points: Points,
    pub(crate) topology: Arc<TileTopology>,
}

#[derive(Debug)]
enum Points {
    /// A regular grid. All points of a column share `x` and `u`, all points of
    /// a row share `z` and `v`, and a morph target moves only in height.
    Grid {
        columns: Box<[Line]>,
        rows: Box<[Line]>,
        /// The height of each point and of its morph target, row by row.
        heights: Box<[[f32; 2]]>,
    },
    /// Any other tile, such as one stitched to the edge of the terrain.
    List {
        positions: Box<[[f32; 3]]>,
        morph_targets: Box<[[f32; 3]]>,
        uvs: Box<[[f32; 2]]>,
    },
}

/// What the points of one grid row or column share.
#[derive(Clone, Copy, Debug)]
struct Line {
    position: f32,
    uv: f32,
}

impl TileSurface {
    /// Keep the points of `mesh` exactly, as a grid if they form one.
    pub(crate) fn new(mesh: &TileMesh) -> Self {
        Self {
            points: grid(mesh).unwrap_or_else(|| Points::List {
                positions: mesh.positions.as_slice().into(),
                morph_targets: mesh.morph_targets.as_slice().into(),
                uvs: mesh.uvs.as_slice().into(),
            }),
            topology: mesh.topology.clone(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        match &self.points {
            Points::Grid { heights, .. } => heights.len(),
            Points::List { positions, .. } => positions.len(),
        }
    }

    /// The position of a point and of its morph target.
    pub(crate) fn point(&self, index: usize) -> Option<[[f32; 3]; 2]> {
        match &self.points {
            Points::Grid {
                columns,
                rows,
                heights,
            } => {
                let heights = heights.get(index)?;
                let x = columns[index % columns.len()].position;
                let z = rows[index / columns.len()].position;
                Some(heights.map(|y| [x, y, z]))
            }
            Points::List {
                positions,
                morph_targets,
                ..
            } => Some([*positions.get(index)?, *morph_targets.get(index)?]),
        }
    }

    pub(crate) fn uv(&self, index: usize) -> Option<[f32; 2]> {
        match &self.points {
            Points::Grid {
                columns,
                rows,
                heights,
            } => (index < heights.len()).then(|| {
                [
                    columns[index % columns.len()].uv,
                    rows[index / columns.len()].uv,
                ]
            }),
            Points::List { uvs, .. } => uvs.get(index).copied(),
        }
    }

    /// The bytes that this tile alone keeps. The topology of a regular grid
    /// belongs to all tiles of its resolution.
    pub(crate) fn retained_bytes(&self) -> usize {
        let points = match &self.points {
            Points::Grid {
                columns,
                rows,
                heights,
            } => size_of_val(&**columns) + size_of_val(&**rows) + size_of_val(&**heights),
            Points::List {
                positions,
                morph_targets,
                uvs,
            } => size_of_val(&**positions) + size_of_val(&**morph_targets) + size_of_val(&**uvs),
        };
        points
            + if self.topology.is_grid {
                0
            } else {
                self.topology.bytes()
            }
    }
}

/// The points of `mesh` as a grid, if that gives back every bit of them.
fn grid(mesh: &TileMesh) -> Option<Points> {
    let count = mesh.positions.len();
    let side = count.isqrt();
    if !mesh.topology.is_grid
        || side == 0
        || side * side != count
        || mesh.morph_targets.len() != count
        || mesh.uvs.len() != count
    {
        return None;
    }
    let line = |index: usize, position_axis: usize, uv_axis: usize| Line {
        position: mesh.positions[index][position_axis],
        uv: mesh.uvs[index][uv_axis],
    };
    let columns: Box<[Line]> = (0..side).map(|column| line(column, 0, 0)).collect();
    let rows: Box<[Line]> = (0..side).map(|row| line(row * side, 2, 1)).collect();
    let mut heights = Vec::with_capacity(count);
    for (index, ((position, target), uv)) in mesh
        .positions
        .iter()
        .zip(&mesh.morph_targets)
        .zip(&mesh.uvs)
        .enumerate()
    {
        let (column, row) = (columns[index % side], rows[index / side]);
        let shared = [column.position, row.position, column.uv, row.uv].map(f32::to_bits);
        if [position[0], position[2], uv[0], uv[1]].map(f32::to_bits) != shared
            || [target[0], target[2]].map(f32::to_bits) != shared[..2]
        {
            return None;
        }
        heights.push([position[1], target[1]]);
    }
    Some(Points::Grid {
        columns,
        rows,
        heights: heights.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tile_mesh::{bake_tile_mesh, bake_tile_mesh_with_boundary};
    use lunco_terrain_core::{HeightSource, quadtree::Square};

    struct Slope;
    impl HeightSource for Slope {
        fn height_at(&self, x: f64, z: f64) -> f64 {
            0.013 * x * x - 0.007 * x * z + 0.3 * z
        }
    }

    fn assert_exact(surface: &TileSurface, mesh: &TileMesh) {
        assert_eq!(surface.len(), mesh.positions.len());
        for index in 0..surface.len() {
            let point = [mesh.positions[index], mesh.morph_targets[index]];
            assert_eq!(
                surface.point(index).unwrap().map(|p| p.map(f32::to_bits)),
                point.map(|p| p.map(f32::to_bits))
            );
            assert_eq!(surface.uv(index), Some(mesh.uvs[index]));
        }
        assert_eq!(surface.point(surface.len()), None);
        assert_eq!(surface.uv(surface.len()), None);
    }

    #[test]
    fn a_grid_tile_keeps_every_point_in_a_quarter_of_the_memory() {
        let region = Square {
            center: [12.3, -45.6],
            half: 7.7,
        };
        let mesh = bake_tile_mesh(&Slope, &Slope, region, 49, 100.0, region.center, 1.1);
        let surface = TileSurface::new(&mesh);
        assert_exact(&surface, &mesh);
        assert!(matches!(surface.points, Points::Grid { .. }));
        let full = 32 * mesh.positions.len();
        assert!(surface.retained_bytes() < full * 3 / 10);
    }

    #[test]
    fn a_tile_that_is_no_grid_keeps_its_list_of_points() {
        let region = Square {
            center: [50.0, 50.0],
            half: 50.0,
        };
        let stitched = bake_tile_mesh_with_boundary(
            &Slope,
            &Slope,
            &Slope,
            region,
            17,
            100.0,
            region.center,
            0.0,
            65,
        );
        let mut moved = bake_tile_mesh(&Slope, &Slope, region, 17, 1000.0, region.center, 0.0);
        moved.morph_targets[20][0] += 0.5;
        for mesh in [stitched, moved] {
            let surface = TileSurface::new(&mesh);
            assert_exact(&surface, &mesh);
            assert!(matches!(surface.points, Points::List { .. }));
        }
    }
}
