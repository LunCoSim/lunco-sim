//! Runtime imagery shown on a chosen prim instead of a DEM terrain.
//!
//! [`crate::imagery::SetTerrainImagery`] with a `target` drapes the product on
//! that prim: a flat field plane, or any authored ground mesh whose texture
//! coordinates are a planar map of its footprint. The geometry comes from the
//! composed stage and the site anchor places it.
//! Each texel of the drape covers the part of the mesh its UV square covers,
//! so the mesh's own texture coordinates define the footprint. A least-squares
//! affine fit from UV to site position recovers that map, and it must reproduce
//! every vertex. Each texel centre is then located on the body through the
//! site's tangent frame (the conversion `site_geolocation` uses) and sampled
//! from the decoded bands with [`GeoRaster`].
//!
//! The drape binds as the prim's overlay layer (`TextureLayer::Mineral` with
//! `weight_mineral`), which a shader declaring the overlay samples by UV, as
//! the terrain shader does. Clearing the drape restores the overlay the look
//! carried before it.

use bevy::ecs::system::SystemParam;
use bevy::math::{DMat3, DVec2, DVec3};
use bevy::mesh::{Mesh, VertexAttributeValues};
use bevy::prelude::*;
use lunco_celestial::{CelestialBodyRegistry, Geodetic, LocalTangentFrame, body_fixed_to_geodetic};
use lunco_celestial_spatial_core::SurfacePoseQuery;
use lunco_geotiff::{GeoRaster, SampleFilter};
use lunco_materials::{ParamValue, ShaderLook, ShaderTexture, TextureLayer};
use lunco_usd_bevy_mesh::{build_plane_mesh, build_usd_mesh};
use lunco_usd_bevy_scene::{ShapeDims, UsdPrimPath, read_shape_dims};
use lunco_usd_bevy_stage::canonical::{CanonicalStages, ComposedReadRequirement};
use lunco_usd_bevy_stage::{UsdRead, UsdStageAsset};
use openusd::sdf::Path as SdfPath;

use crate::imagery::TerrainImagery;

/// Largest band decoded for a prim drape, samples.
const MAX_SAMPLES: u64 = 8192 * 8192;

/// Where a prim's texture coordinates lie in the site frame and on the body.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PrimPlacement {
    /// Site position = `uv_to_site[0] * u + uv_to_site[1] * v + uv_to_site[2]`.
    uv_to_site: [DVec3; 3],
    /// The site anchor.
    anchor: Geodetic,
    /// Body radius, metres.
    radius_m: f64,
    /// Whether the body is Earth, the only body an ellipsoidal source lies on.
    earth: bool,
}

impl PrimPlacement {
    /// Affine map from site `(x, z)` to fractional texel `(col, row)` of an
    /// `n`-texel drape.
    pub(crate) fn site_to_texel(&self, n: usize) -> Result<[[f64; 3]; 2], String> {
        let [du, dv, origin] = self.uv_to_site;
        let det = du.x * dv.z - dv.x * du.z;
        if det.abs() < 1e-12 {
            return Err("the target's texture coordinates cover no ground (x/z) area".into());
        }
        // Inverse of [[du.x, dv.x], [du.z, dv.z]].
        let inv = [[dv.z / det, -dv.x / det], [-du.z / det, du.x / det]];
        let n = n as f64;
        let row = |r: [f64; 2]| [n * r[0], n * r[1], -n * (r[0] * origin.x + r[1] * origin.z)];
        Ok([row(inv[0]), row(inv[1])])
    }

    /// Body latitude/longitude (degrees) under texel `(col, row)` of an
    /// `n`-texel drape.
    fn texel_geographic(
        &self,
        frame: &LocalTangentFrame,
        n: usize,
        col: usize,
        row: usize,
    ) -> [f64; 2] {
        let u = (col as f64 + 0.5) / n as f64;
        let v = (row as f64 + 0.5) / n as f64;
        let [du, dv, origin] = self.uv_to_site;
        let site = du * u + dv * v + origin;
        let geo = body_fixed_to_geodetic(frame.to_frame(site), self.radius_m);
        [geo.lat_deg, geo.lon_deg]
    }
}

/// The scene facts a prim target is placed from. Its geometry is read from the
/// composed stage, because only a presentation World holds render meshes.
#[derive(SystemParam)]
pub(crate) struct PrimTargets<'w, 's> {
    prims: Query<
        'w,
        's,
        (
            &'static UsdPrimPath,
            Option<&'static Children>,
            &'static GlobalTransform,
        ),
    >,
    looks: Query<'w, 's, (), With<ShaderLook>>,
    poses: SurfacePoseQuery<'w, 's>,
    bodies: Option<Res<'w, CelestialBodyRegistry>>,
    stages: Option<NonSend<'w, CanonicalStages>>,
    stage_assets: Option<Res<'w, Assets<UsdStageAsset>>>,
}

/// USD geometry types whose surface carries a mesh.
const MESHED_TYPES: [&str; 7] = [
    "Mesh", "Plane", "Cube", "Sphere", "Cylinder", "Cone", "Capsule",
];

impl PrimTargets<'_, '_> {
    /// The geometry type of `prim` and, for a type whose texture coordinates
    /// can map a footprint, its mesh. `None` for a prim without geometry.
    fn geometry(&self, prim: &UsdPrimPath) -> Result<Option<(String, Option<Mesh>)>, String> {
        let stage = prim.stage_handle.id();
        let (Some(stages), Some(asset)) = (
            self.stages.as_deref(),
            self.stage_assets
                .as_deref()
                .and_then(|assets| assets.get(stage)),
        ) else {
            return Err(format!("the stage of {} is not loaded", prim.path));
        };
        let path = SdfPath::new(&prim.path).map_err(|error| error.to_string())?;
        let (reader, _) =
            stages.reader_for_composed_query(stage, asset, ComposedReadRequirement::Native);
        let Some(kind) = reader
            .type_name(&path)
            .filter(|kind| MESHED_TYPES.contains(&kind.as_str()))
        else {
            return Ok(None);
        };
        let mesh = match kind.as_str() {
            "Mesh" => build_usd_mesh(&reader, &path),
            "Plane" => match read_shape_dims(&reader, &path, &kind) {
                Some(ShapeDims::Plane {
                    width,
                    length,
                    axis,
                }) => Some(build_plane_mesh(width, length, axis)),
                _ => None,
            },
            _ => None,
        };
        Ok(Some((kind, mesh)))
    }

    /// The entity carrying `target`'s geometry — the target itself, or its one
    /// child with geometry — with its placement.
    pub(crate) fn resolve(&self, target: Entity) -> Result<(Entity, PrimPlacement), String> {
        let Ok((prim, children, _)) = self.prims.get(target) else {
            return Err(format!("target {target} is not a placed scene prim"));
        };
        let (entity, (kind, mesh)) = match self.geometry(prim)? {
            Some(geometry) => (target, geometry),
            None => {
                let mut meshed = Vec::new();
                for child in children.into_iter().flatten().copied() {
                    if let Ok((prim, _, _)) = self.prims.get(child)
                        && let Some(geometry) = self.geometry(prim)?
                    {
                        meshed.push((child, geometry));
                    }
                }
                match meshed.len() {
                    0 => return Err(format!("target {} has no mesh", prim.path)),
                    1 => meshed.remove(0),
                    _ => {
                        return Err(format!(
                            "target {} has several child meshes; name the one to drape",
                            prim.path
                        ));
                    }
                }
            }
        };
        if self.looks.get(entity).is_err() {
            return Err(format!(
                "target {} has no shader material to carry the overlay",
                prim.path
            ));
        }
        let mesh = mesh.ok_or_else(|| {
            format!(
                "target {} is a {kind} whose texture coordinates do not map a footprint; drape a Plane or a Mesh",
                prim.path
            )
        })?;
        let Ok((_, _, global)) = self.prims.get(entity) else {
            return Err(format!("target {entity} is not a placed scene prim"));
        };
        let pose = self
            .poses
            .site_pose(entity)
            .ok_or("the scene has no single site anchor to place the target")?;
        let radius_m = self
            .bodies
            .as_deref()
            .and_then(|bodies| bodies.get(pose.anchor.body))
            .ok_or("the site's body is not in the body registry")?
            .radius_m;
        let scale = global.to_scale_rotation_translation().0.as_dvec3();
        let to_site = |p: DVec3| pose.site_position.0 + pose.site_rotation * (scale * p);
        let uv_to_site = fit_uv_to_site(&mesh, to_site)?;
        Ok((
            entity,
            PrimPlacement {
                uv_to_site,
                anchor: pose.anchor.geodetic,
                radius_m,
                earth: pose.anchor.body == lunco_celestial::ephemeris_id::EARTH,
            },
        ))
    }
}

/// Least-squares affine map from a mesh's UV to site positions, refused unless
/// it reproduces every vertex: a mesh whose UVs are not a planar map of its
/// footprint cannot carry a georeferenced drape.
fn fit_uv_to_site(mesh: &Mesh, to_site: impl Fn(DVec3) -> DVec3) -> Result<[DVec3; 3], String> {
    let Some(VertexAttributeValues::Float32x3(positions)) =
        mesh.attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        return Err("the target's mesh has no positions".into());
    };
    let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0) else {
        return Err("the target's mesh has no texture coordinates (primvars:st)".into());
    };
    let samples: Vec<(DVec2, DVec3)> = uvs
        .iter()
        .zip(positions)
        .map(|(uv, p)| {
            (
                DVec2::new(f64::from(uv[0]), f64::from(uv[1])),
                to_site(DVec3::from(Vec3::from(*p))),
            )
        })
        .collect();
    let mut normal = DMat3::ZERO;
    let mut rhs = [DVec3::ZERO; 3];
    for (uv, site) in &samples {
        let basis = DVec3::new(uv.x, uv.y, 1.0);
        normal += DMat3::from_cols(basis * basis.x, basis * basis.y, basis * basis.z);
        for (axis, value) in rhs.iter_mut().zip([site.x, site.y, site.z]) {
            *axis += basis * value;
        }
    }
    if normal.determinant().abs() < 1e-12 {
        return Err("the target's texture coordinates are degenerate".into());
    }
    let inverse = normal.inverse();
    let [wx, wy, wz] = rhs.map(|b| inverse * b);
    let uv_to_site = [
        DVec3::new(wx.x, wy.x, wz.x),
        DVec3::new(wx.y, wy.y, wz.y),
        DVec3::new(wx.z, wy.z, wz.z),
    ];
    let (min, max) = samples.iter().fold(
        (DVec3::INFINITY, DVec3::NEG_INFINITY),
        |(min, max), (_, site)| (min.min(*site), max.max(*site)),
    );
    let tolerance = 1e-3 + 1e-4 * (max - min).length();
    let worst = samples
        .iter()
        .map(|(uv, site)| {
            (uv_to_site[0] * uv.x + uv_to_site[1] * uv.y + uv_to_site[2] - *site).length()
        })
        .fold(0.0, f64::max);
    if worst > tolerance {
        return Err(format!(
            "the target's texture coordinates are not a planar map of its footprint (a vertex is {worst:.3} m off)"
        ));
    }
    Ok(uv_to_site)
}

/// One decoded band sampled at every texel of an `n`-texel drape.
pub(crate) fn sample_band(
    bytes: &[u8],
    placement: &PrimPlacement,
    n: usize,
    filter: SampleFilter,
) -> Result<Vec<f64>, String> {
    let raster = GeoRaster::decode(bytes, MAX_SAMPLES).map_err(|error| error.to_string())?;
    let datum = raster.source().datum;
    if datum.is_sphere() {
        let radius = datum.semi_major_m;
        if (radius - placement.radius_m).abs() > placement.radius_m * 1e-6 {
            return Err(format!(
                "imagery sphere radius {radius} m differs from the site body's {} m",
                placement.radius_m
            ));
        }
    } else if !placement.earth {
        return Err("an ellipsoidal (WGS84) source needs a site on Earth".into());
    }
    let frame = LocalTangentFrame::body_fixed(&placement.anchor, placement.radius_m);
    let mut values = Vec::with_capacity(n * n);
    for row in 0..n {
        for col in 0..n {
            let [lat, lon] = placement.texel_geographic(&frame, n, col, row);
            values.push(raster.sample(lat, lon, filter).unwrap_or(f64::NAN));
        }
    }
    Ok(values)
}

/// Marks a prim that shows runtime imagery, holding the overlay its look
/// carried before the drape replaced it.
#[derive(Component, Debug, Clone, Default)]
pub(crate) struct ImageryPrim {
    authored: Option<(Option<ShaderTexture>, Option<ParamValue>)>,
}

/// Binds prim drapes in every World that holds looks: the simulation, whose
/// queries report the overlay, and the window, which draws it.
pub(crate) struct PrimImageryPlugin;

impl Plugin for PrimImageryPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            bind_prim_imagery.before(lunco_materials::ShaderLookApplySet),
        );
    }
}

/// Bind each prim's published drape onto its look's overlay layer, and
/// restore the previous overlay when the drape goes away. A look rewritten by
/// its owner while a drape is shown is captured again as the overlay to
/// restore.
pub(crate) fn bind_prim_imagery(
    mut prims: Query<
        (&TerrainImagery, &mut ShaderLook, &mut ImageryPrim),
        Or<(Changed<TerrainImagery>, Changed<ShaderLook>)>,
    >,
) {
    for (imagery, mut look, mut prim) in &mut prims {
        let current = look.textures.get(&TextureLayer::Mineral);
        match &imagery.drape {
            Some(drape) => {
                if current != Some(&drape.texture) {
                    prim.authored = Some((
                        current.cloned(),
                        look.values().get("weight_mineral").cloned(),
                    ));
                    look.textures
                        .insert(TextureLayer::Mineral, drape.texture.clone());
                }
                let weight = ParamValue::F32(drape.opacity);
                if look.values().get("weight_mineral") != Some(&weight) {
                    look.set_value("weight_mineral", weight);
                }
            }
            None => {
                let Some((texture, weight)) = prim.authored.take() else {
                    continue;
                };
                match texture {
                    Some(texture) => {
                        look.textures.insert(TextureLayer::Mineral, texture);
                    }
                    None => {
                        look.textures.remove(&TextureLayer::Mineral);
                    }
                }
                match weight {
                    Some(weight) => look.set_value("weight_mineral", weight),
                    None => {
                        look.remove_value("weight_mineral");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};

    fn quad(positions: Vec<[f32; 3]>, uvs: Vec<[f32; 2]>) -> Mesh {
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::MAIN_WORLD,
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]))
    }

    #[test]
    fn a_field_plane_maps_its_uvs_onto_its_footprint_and_back() {
        let plane = Plane3d::default().mesh().size(400.0, 200.0).build();
        let offset = DVec3::new(100.0, 0.0, -50.0);
        let uv_to_site = fit_uv_to_site(&plane, |p| p + offset).unwrap();
        let site = |u: f64, v: f64| uv_to_site[0] * u + uv_to_site[1] * v + uv_to_site[2];
        // Bevy's plane: u runs east (+x) and v south (+z) across its size.
        assert!((site(0.0, 0.0) - DVec3::new(-100.0, 0.0, -150.0)).length() < 1e-6);
        assert!((site(1.0, 1.0) - DVec3::new(300.0, 0.0, 50.0)).length() < 1e-6);
        let placement = PrimPlacement {
            uv_to_site,
            anchor: Geodetic::new(45.0, 20.0, 0.0),
            radius_m: 6_371_000.0,
            earth: true,
        };
        let to_texel = placement.site_to_texel(4).unwrap();
        let texel = |x: f64, z: f64| {
            [
                to_texel[0][0] * x + to_texel[0][1] * z + to_texel[0][2],
                to_texel[1][0] * x + to_texel[1][1] * z + to_texel[1][2],
            ]
        };
        assert_eq!(texel(-100.0, -150.0), [0.0, 0.0]);
        let far = texel(300.0, 50.0);
        assert!((far[0] - 4.0).abs() < 1e-9 && (far[1] - 4.0).abs() < 1e-9);
    }

    #[test]
    fn uvs_that_are_not_a_planar_map_are_refused() {
        // A flat quad with one corner's UV swapped onto another.
        let folded = quad(
            vec![
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [10.0, 0.0, 10.0],
                [0.0, 0.0, 10.0],
            ],
            vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
        );
        let error = fit_uv_to_site(&folded, |p| p).unwrap_err();
        assert!(error.contains("not a planar map"), "{error}");
        let collapsed = quad(
            vec![
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [10.0, 0.0, 10.0],
                [0.0, 0.0, 10.0],
            ],
            vec![[0.5, 0.5]; 4],
        );
        assert!(
            fit_uv_to_site(&collapsed, |p| p)
                .unwrap_err()
                .contains("degenerate")
        );
        // A wall: UVs span height, not ground.
        let wall = quad(
            vec![
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [10.0, 10.0, 0.0],
                [0.0, 10.0, 0.0],
            ],
            vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        );
        let uv_to_site = fit_uv_to_site(&wall, |p| p).unwrap();
        let placement = PrimPlacement {
            uv_to_site,
            anchor: Geodetic::new(0.0, 0.0, 0.0),
            radius_m: 1.0e6,
            earth: false,
        };
        assert!(
            placement
                .site_to_texel(8)
                .unwrap_err()
                .contains("no ground")
        );
    }
}
