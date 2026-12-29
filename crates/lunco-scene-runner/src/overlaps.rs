//! `--check-overlaps`: drawn parts that pass through each other during a scene test.
//!
//! The check looks at the drawn meshes, not at colliders, because a part
//! without a collider is the one that slips through unnoticed. Parts that move
//! together (one rigid body, or no body at all) are one group and are not
//! compared with each other. Meshes that a script or an animation moves within
//! their body are a group of their own from the first time they move.
//!
//! Two parts overlap where an edge of one crosses a face of the other. The
//! depth is how far that edge reaches past the face, on its shorter side; a
//! long part that goes right through scores its reach, a grazing one almost
//! nothing. One part wholly inside another crosses nothing and is not found.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use avian3d::parry::{
    bounding_volume::{Aabb, BoundingVolume},
    math::{Pose, Rotation, Vector},
    shape::{TriMesh, Triangle},
};
use avian3d::prelude::RigidBody;
use bevy::{
    ecs::system::SystemState,
    math::{DAffine3, DQuat, DVec3},
    mesh::{PrimitiveTopology, VertexAttributeValues},
    prelude::*,
};
use lunco_materials::look::ShaderLook;
use lunco_usd_bevy_scene::UsdPrimPath;

const DEFAULT_DEPTH_M: f64 = 0.005;
const DEFAULT_INTERVAL_S: f64 = 0.1;
/// A pose change below this is rounding, not motion.
const STILL_M: f64 = 1.0e-4;

/// What `--check-overlaps` and its options ask for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OverlapRequest {
    /// Overlaps up to this depth are allowed (m).
    depth: f64,
    /// Simulated time between two looks (s).
    interval: f64,
    allowed: Allowed,
    output: Option<PathBuf>,
}

/// Prims that are left out, and pairs of prims that may overlap. A path stands
/// for its whole subtree.
#[derive(Clone, Debug, Default, PartialEq)]
struct Allowed {
    ignored: Vec<String>,
    pairs: Vec<(String, String)>,
}

fn under(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl Allowed {
    /// One entry per line: `/A` leaves a prim out, `/A /B` allows a pair. `#`
    /// starts a comment.
    fn parse(text: &str) -> Result<Self, String> {
        let mut allowed = Self::default();
        for (index, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default();
            let paths: Vec<&str> = line.split_whitespace().collect();
            if let Some(bad) = paths.iter().find(|path| !path.starts_with('/')) {
                return Err(format!("line {}: `{bad}` is not a prim path", index + 1));
            }
            match paths[..] {
                [] => {}
                [one] => allowed.ignored.push(one.to_owned()),
                [a, b] => allowed.pairs.push((a.to_owned(), b.to_owned())),
                _ => {
                    return Err(format!("line {}: more than two prim paths", index + 1));
                }
            }
        }
        Ok(allowed)
    }

    fn ignores(&self, path: &str) -> bool {
        self.ignored.iter().any(|root| under(path, root))
    }

    fn allows(&self, a: &str, b: &str) -> bool {
        self.pairs
            .iter()
            .any(|(p, q)| under(a, p) && under(b, q) || under(a, q) && under(b, p))
    }
}

/// The raw command-line options.
#[derive(Default)]
pub(crate) struct OverlapOptions {
    pub(crate) enabled: bool,
    pub(crate) depth: Option<String>,
    pub(crate) interval: Option<String>,
    pub(crate) allow: Option<String>,
    pub(crate) output: Option<String>,
}

impl OverlapRequest {
    /// The request of a command line, or `None` when it has none.
    pub(crate) fn from_options(options: OverlapOptions) -> Result<Option<Self>, String> {
        if !options.enabled {
            let given = [
                &options.depth,
                &options.interval,
                &options.allow,
                &options.output,
            ];
            return if given.iter().any(|option| option.is_some()) {
                Err("the --overlap options need --check-overlaps".to_owned())
            } else {
                Ok(None)
            };
        }
        let positive = |name: &str, text: Option<String>, default: f64| match text {
            None => Ok(default),
            Some(text) => text
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && *value > 0.0)
                .ok_or_else(|| format!("{name} expects a positive number, got `{text}`")),
        };
        let allowed = match options.allow {
            None => Allowed::default(),
            Some(path) => {
                let bytes = lunco_storage::read_file_sync(std::path::Path::new(&path))
                    .map_err(|error| format!("--overlap-allow: cannot read {path}: {error}"))?;
                Allowed::parse(&String::from_utf8_lossy(&bytes))
                    .map_err(|error| format!("--overlap-allow: {path}, {error}"))?
            }
        };
        Ok(Some(Self {
            depth: positive("--overlap-depth", options.depth, DEFAULT_DEPTH_M)?,
            interval: positive("--overlap-every", options.interval, DEFAULT_INTERVAL_S)?,
            allowed,
            output: options.output.map(Into::into),
        }))
    }
}

/// A mesh as it is compared: its triangles with the scale applied.
struct Shape {
    mesh: AssetId<Mesh>,
    scale: Vec3,
    triangles: Option<Arc<TriMesh>>,
    /// Pose relative to its body when first seen.
    seat: Pose,
    moves_itself: bool,
}

/// One mesh at one moment.
struct Part {
    entity: Entity,
    path: String,
    /// The body that carries it, or itself when it moves on its own.
    group: Option<Entity>,
    pose: Pose,
    bounds: Aabb,
    triangles: Arc<TriMesh>,
}

/// What was found for one pair of prims.
struct Found {
    first_s: f64,
    last_s: f64,
    deepest_s: f64,
    depth: f64,
}

#[derive(Resource)]
pub(crate) struct OverlapCheck {
    request: OverlapRequest,
    shapes: HashMap<Entity, Shape>,
    /// How two parts lay to each other when they were last compared, and the depth found.
    compared: HashMap<(Entity, Entity), (Pose, f64)>,
    found: HashMap<(String, String), Found>,
    next_s: f64,
    looks: u32,
    parts: usize,
    spent: std::time::Duration,
}

/// Look at the drawn parts at the end of the updates that complete a step.
///
/// A scene test draws nothing and builds no meshes, so the check asks for them.
pub(crate) fn install(app: &mut App, request: OverlapRequest) {
    app.add_plugins(lunco_usd_bevy_runtime::UsdVisualPlugin);
    app.insert_resource(OverlapCheck {
        request,
        shapes: HashMap::new(),
        compared: HashMap::new(),
        found: HashMap::new(),
        next_s: 0.0,
        looks: 0,
        parts: 0,
        spent: std::time::Duration::ZERO,
    })
    .add_systems(Last, look);
}

/// The pose and scale of a mesh within the frame its transforms lead up to.
fn pose_of(transform: &DAffine3) -> (Vec3, Pose) {
    let (scale, rotation, translation) = transform.to_scale_rotation_translation();
    (scale.as_vec3(), placed(translation, rotation))
}

fn placed(translation: DVec3, rotation: DQuat) -> Pose {
    let rotation = Rotation::from_xyzw(rotation.x, rotation.y, rotation.z, rotation.w).normalize();
    Pose::from_parts(Vector::from_array(translation.to_array()), rotation)
}

fn affine(transform: &Transform) -> DAffine3 {
    DAffine3::from_scale_rotation_translation(
        transform.scale.as_dvec3(),
        transform.rotation.as_dquat(),
        transform.translation.as_dvec3(),
    )
}

/// Largest shift of a point one metre from the origin between two poses.
fn apart(a: &Pose, b: &Pose) -> f64 {
    [Vector::ZERO, Vector::X, Vector::Y, Vector::Z]
        .into_iter()
        .map(|point| (*a * point - *b * point).length())
        .fold(0.0, f64::max)
}

fn triangles_of(mesh: &Mesh, scale: Vec3) -> Option<TriMesh> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return None;
    }
    let VertexAttributeValues::Float32x3(points) = mesh.attribute(Mesh::ATTRIBUTE_POSITION)? else {
        return None;
    };
    let points: Vec<Vector> = points
        .iter()
        .map(|point| {
            Vector::from_array((Vec3::from_array(*point) * scale).to_array().map(f64::from))
        })
        .collect();
    let index: Vec<u32> = match mesh.indices() {
        Some(indices) => indices.iter().map(|index| index as u32).collect(),
        None => (0..points.len() as u32).collect(),
    };
    let faces: Vec<[u32; 3]> = index
        .as_chunks::<3>()
        .0
        .iter()
        .copied()
        .filter(|face| face.iter().all(|at| (*at as usize) < points.len()))
        .collect();
    (!faces.is_empty())
        .then(|| TriMesh::new(points, faces).ok())
        .flatten()
}

/// How far the edge from `p` to `q` reaches past the face, on its shorter side.
fn edge_past_face(p: Vector, q: Vector, face: &Triangle) -> Option<f64> {
    let normal = (face.b - face.a).cross(face.c - face.a).try_normalize()?;
    let (from, to) = ((p - face.a).dot(normal), (q - face.a).dot(normal));
    if from * to >= 0.0 {
        return None;
    }
    let at = p + (q - p) * (from / (from - to));
    let inside = [(face.a, face.b), (face.b, face.c), (face.c, face.a)]
        .into_iter()
        .all(|(a, b)| (b - a).cross(at - a).dot(normal) >= 0.0);
    inside.then(|| from.abs().min(to.abs()))
}

/// The depth at which two shapes cross, 0 when they do not. `b_in_a` places `b` in the frame of `a`.
fn crossing(a: &TriMesh, b: &TriMesh, b_in_a: &Pose) -> f64 {
    let near = |x: &avian3d::parry::partitioning::BvhNode,
                y: &avian3d::parry::partitioning::BvhNode| {
        x.aabb().intersects(&y.aabb().transform_by(b_in_a))
    };
    let mut depth = 0.0_f64;
    for (i, j) in a.bvh().leaf_pairs(b.bvh(), near) {
        let one = a.triangle(i);
        let other = b.triangle(j);
        let other = Triangle::new(*b_in_a * other.a, *b_in_a * other.b, *b_in_a * other.c);
        for (edges, face) in [(&one, &other), (&other, &one)] {
            for (p, q) in [(edges.a, edges.b), (edges.b, edges.c), (edges.c, edges.a)] {
                if let Some(past) = edge_past_face(p, q, face) {
                    depth = depth.max(past);
                }
            }
        }
    }
    depth
}

type Drawn<'w, 's> = Query<'w, 's, (Entity, &'static Mesh3d, Option<&'static ShaderLook>)>;

fn look(
    world: &mut World,
    state: &mut SystemState<(
        Drawn,
        Query<&ChildOf>,
        Query<(
            &Transform,
            Has<RigidBody>,
            Option<&UsdPrimPath>,
            Option<&Visibility>,
        )>,
        lunco_physics::SimulationPoseQuery,
        Res<Assets<Mesh>>,
        Res<Time<Fixed>>,
        ResMut<OverlapCheck>,
    )>,
) {
    let Ok((drawn, parents, about, poses, meshes, time, mut check)) = state.get_mut(world) else {
        return;
    };
    let now = time.elapsed_secs_f64();
    if now <= 0.0 || now + 1.0e-9 < check.next_s {
        return;
    }
    let began = std::time::Instant::now();
    let check = &mut *check;
    check.next_s = now + check.request.interval;
    check.looks += 1;

    let mut parts = Vec::new();
    'mesh: for (entity, mesh, look) in &drawn {
        // Gas, dust and light fill a shape without being a part.
        if look.is_some_and(|look| look.medium) {
            continue;
        }
        // The nearest prim names the mesh; the nearest body carries it. Draw
        // transforms are single precision and relative to a camera, which a
        // test does not have, so the place comes from the physics pose of the
        // body and the transforms below it.
        let (mut path, mut body) = (None, None);
        let mut within = DAffine3::IDENTITY;
        for at in std::iter::once(entity).chain(parents.iter_ancestors(entity)) {
            let Ok((transform, is_body, prim, visibility)) = about.get(at) else {
                continue;
            };
            if visibility == Some(&Visibility::Hidden) {
                continue 'mesh;
            }
            if path.is_none() {
                path = prim.map(|prim| prim.path.clone());
            }
            if body.is_none() {
                if is_body {
                    body = Some(at);
                } else {
                    within = affine(transform) * within;
                }
            }
        }
        let Some(path) = path.filter(|path| !check.request.allowed.ignores(path)) else {
            continue;
        };
        let Some((position, rotation)) = poses.pose(body.unwrap_or(entity)) else {
            continue;
        };
        let carrier = placed(position.0, rotation.0);
        let (scale, seat) = pose_of(&within);
        let (pose, seat) = match body {
            Some(_) => (carrier * seat, seat),
            None => (carrier, Pose::identity()),
        };
        let shape = check.shapes.entry(entity).or_insert_with(|| Shape {
            mesh: mesh.id(),
            scale: Vec3::ZERO,
            triangles: None,
            seat,
            moves_itself: false,
        });
        if shape.mesh != mesh.id() || !shape.scale.abs_diff_eq(scale, 1.0e-4) {
            let Some(asset) = meshes.get(&mesh.0) else {
                continue;
            };
            shape.moves_itself |= shape.triangles.is_some() && shape.mesh == mesh.id();
            shape.mesh = mesh.id();
            shape.scale = scale;
            shape.triangles = triangles_of(asset, scale).map(Arc::new);
            check
                .compared
                .retain(|(a, b), _| *a != entity && *b != entity);
        }
        shape.moves_itself |= body.is_some() && apart(&shape.seat, &seat) > 1.0e-3;
        let Some(triangles) = shape.triangles.clone() else {
            continue;
        };
        let group = if shape.moves_itself {
            Some(entity)
        } else {
            body
        };
        parts.push(Part {
            entity,
            path,
            group,
            pose,
            bounds: triangles.local_aabb().transform_by(&pose),
            triangles,
        });
    }
    check.parts = check.parts.max(parts.len());

    // Sweep along X: only parts whose extents meet are compared.
    parts.sort_by(|a, b| a.bounds.mins.x.total_cmp(&b.bounds.mins.x));
    for (i, a) in parts.iter().enumerate() {
        for b in &parts[i + 1..] {
            if b.bounds.mins.x > a.bounds.maxs.x {
                break;
            }
            // One prim may be drawn as many meshes, such as the tiles of a terrain.
            if a.group == b.group
                || a.path == b.path
                || !a.bounds.intersects(&b.bounds)
                || check.request.allowed.allows(&a.path, &b.path)
            {
                continue;
            }
            let (a, b) = if a.entity < b.entity { (a, b) } else { (b, a) };
            let b_in_a = a.pose.inverse() * b.pose;
            let key = (a.entity, b.entity);
            let depth = match check.compared.get(&key) {
                Some((before, depth)) if apart(before, &b_in_a) < STILL_M => *depth,
                _ => {
                    let depth = crossing(&a.triangles, &b.triangles, &b_in_a);
                    check.compared.insert(key, (b_in_a, depth));
                    depth
                }
            };
            if depth <= check.request.depth {
                continue;
            }
            let name = if a.path <= b.path {
                (a.path.clone(), b.path.clone())
            } else {
                (b.path.clone(), a.path.clone())
            };
            let found = check.found.entry(name).or_insert(Found {
                first_s: now,
                last_s: now,
                deepest_s: now,
                depth,
            });
            found.last_s = now;
            if depth > found.depth {
                found.depth = depth;
                found.deepest_s = now;
            }
        }
    }
    check.spent += began.elapsed();
}

/// Print and write what was found. `Some` names the number of overlaps that are not allowed.
pub(crate) fn report(world: &World) -> Result<Option<String>, String> {
    let Some(check) = world.get_resource::<OverlapCheck>() else {
        return Ok(None);
    };
    let mut found: Vec<_> = check.found.iter().collect();
    found.sort_by(|a, b| b.1.depth.total_cmp(&a.1.depth).then_with(|| a.0.cmp(b.0)));
    println!(
        "[test] overlap check: {} parts, {} looks, {:.1} s spent, {} overlaps",
        check.parts,
        check.looks,
        check.spent.as_secs_f64(),
        found.len()
    );
    for ((a, b), at) in &found {
        println!(
            "[test] OVERLAP {a} and {b}: {:.1} mm deep at {:.2} s, from {:.2} to {:.2} s",
            at.depth * 1.0e3,
            at.deepest_s,
            at.first_s,
            at.last_s
        );
    }
    if let Some(output) = &check.request.output {
        let rows: Vec<_> = found
            .iter()
            .map(|((a, b), at)| {
                serde_json::json!({
                    "a": a, "b": b, "depth_m": at.depth, "deepest_s": at.deepest_s,
                    "first_s": at.first_s, "last_s": at.last_s,
                })
            })
            .collect();
        let text = serde_json::to_string_pretty(&rows).map_err(|error| error.to_string())?;
        lunco_storage::write_file_sync(output, text.as_bytes())
            .map_err(|error| format!("cannot write {}: {error}", output.display()))?;
    }
    if check.parts == 0 {
        return Err("the overlap check saw no drawn parts".to_owned());
    }
    Ok((!found.is_empty()).then(|| format!("{} pairs of parts overlap", found.len())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(size: Vec3) -> TriMesh {
        triangles_of(&Cuboid::from_size(size).mesh().build(), Vec3::ONE).unwrap()
    }

    fn moved(x: f64, y: f64, z: f64) -> Pose {
        Pose::from_translation(Vector::new(x, y, z))
    }

    #[test]
    fn a_rod_through_a_door_is_deep_and_one_beside_it_is_not() {
        let door = block(Vec3::new(2.0, 2.0, 0.04));
        let rod = block(Vec3::new(0.05, 0.05, 1.0));
        assert!((crossing(&door, &rod, &moved(0.3, 0.2, 0.0)) - 0.48).abs() < 1.0e-3);
        // Only its end is through the front face.
        let grazing = crossing(&door, &rod, &moved(0.3, 0.2, 0.517));
        assert!((grazing - 0.003).abs() < 1.0e-4, "{grazing}");
        assert_eq!(crossing(&door, &rod, &moved(0.3, 0.2, 0.53)), 0.0);
        assert_eq!(crossing(&door, &rod, &moved(1.2, 0.2, 0.0)), 0.0);
    }

    #[test]
    fn a_list_allows_pairs_with_their_subtrees_and_leaves_prims_out() {
        let allowed =
            Allowed::parse("# mounts\n/A/Hinge /B   # pin in its eye\n\n/A/Plume\n").unwrap();
        assert!(allowed.allows("/B/Leaf", "/A/Hinge/Pin"));
        assert!(!allowed.allows("/B/Leaf", "/A/Hinges"));
        assert!(allowed.ignores("/A/Plume/Core") && !allowed.ignores("/A/Plumes"));
        assert!(Allowed::parse("A /B").is_err());
        assert!(Allowed::parse("/A /B /C").is_err());
    }

    #[test]
    fn the_options_need_the_check_and_positive_numbers() {
        let with = |enabled, depth: Option<&str>| {
            OverlapRequest::from_options(OverlapOptions {
                enabled,
                depth: depth.map(str::to_owned),
                ..Default::default()
            })
        };
        assert_eq!(with(false, None), Ok(None));
        assert!(with(false, Some("0.01")).is_err());
        assert!(with(true, Some("-1")).is_err());
        assert_eq!(with(true, Some("0.01")).unwrap().unwrap().depth, 0.01);
    }
}
