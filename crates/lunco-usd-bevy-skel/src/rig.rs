//! UsdSkel facts of one `SkelRoot` and their evaluation, without ECS.
//!
//! The OpenUSD queries resolve bindings, joint orders and poses. This module
//! turns their answers into canonical Bevy transforms, joint attributes and
//! morph targets.

use bevy::math::{DMat4, DQuat};
use bevy::mesh::morph::{MAX_MORPH_WEIGHTS, MorphAttributes};
use bevy::mesh::{Mesh, VertexAttributeValues};
use bevy::prelude::{Mat4, Transform, Vec3};
use lunco_usd_bevy_mesh::build_usd_mesh_with_points;
use lunco_usd_bevy_stage::{StageView, UsdRead, project_transform_matrix_d, stage_convention};
use openusd::gf;
use openusd::sdf::Path as SdfPath;
use openusd::usd::{Prim, PrimPredicate, SchemaBase, TimeCode};
use openusd_schemas::geom::XformCache;
use openusd_schemas::skel::{
    AnimMapper, AnimQuery, Animation, BindingAPI, BlendShapeQuery, Cache, InfluenceInterpolation,
    Pose, Root, SkeletonQuery, SkinningMethod, SkinningQuery, skinning,
};

/// Influences of one vertex the renderer blends.
const INFLUENCES: usize = 4;

/// How a prim follows its skeleton.
pub(crate) enum Follow {
    /// One transform moves the whole prim.
    Rigid(RigidPart),
    /// Each vertex blends joints.
    Skinned(Skin),
    /// Only blend shapes move the prim.
    Still,
}

/// A prim that one set of joint influences moves as a whole.
pub(crate) struct RigidPart {
    query: SkinningQuery,
    /// The prim that gets the transform: the bound prim, or the one above it
    /// that holds only prims which move alike.
    moved: Prim,
    /// Skeleton space to the space of the prim's parent, unless it moves.
    to_parent: Option<gf::Mat4d>,
    /// Its influences, or the prims between it and the skeleton, have time
    /// samples of their own.
    follows_scene: bool,
}

/// The joints that the vertices of a prim use.
pub(crate) struct Skin {
    /// Joint attributes name an entry of this list, which names a joint of the
    /// skeleton.
    pub(crate) joints: Vec<usize>,
    pub(crate) inverse_bind: Vec<Mat4>,
    points: PointInfluences,
}

struct PointInfluences {
    joints: Vec<[u16; INFLUENCES]>,
    weights: Vec<[f32; INFLUENCES]>,
}

/// The blend shapes of a prim that have offsets.
pub(crate) struct Shapes {
    query: BlendShapeQuery,
    /// Where the weight of each shape is in [`Skeleton::shape_names`].
    order: Vec<usize>,
    /// The sub-shape each morph target shows.
    targets: Vec<usize>,
}

/// One prim that a skeleton moves.
pub(crate) struct Part {
    pub(crate) path: SdfPath,
    pub(crate) follow: Follow,
    pub(crate) shapes: Option<Shapes>,
}

/// One skeleton and the prims bound to it.
pub(crate) struct Skeleton {
    pub(crate) path: SdfPath,
    query: SkeletonQuery,
    pub(crate) parts: Vec<Part>,
    /// The blend shapes of all parts.
    shape_names: Vec<String>,
    /// The animations read so far; the one the scene binds is the first.
    clips: Vec<Clip>,
    binds_clip: bool,
}

/// One `SkelAnimation` and where its channels go in a skeleton.
struct Clip {
    query: AnimQuery,
    joints: AnimMapper,
    shapes: AnimMapper,
    /// Time codes of the first and the last key.
    first: f64,
    last: f64,
}

/// An animation of a [`Skeleton`] at a time code; no animation is the rest pose.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Moment {
    clip: Option<usize>,
    time: f64,
}

/// What one skeleton shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Frame {
    pub(crate) now: Moment,
    /// The moment that fades out, and the share of `now`.
    pub(crate) before: Option<(Moment, f64)>,
    /// The time code of the scene, for the time samples of the parts themselves.
    pub(crate) scene: f64,
}

/// The skeletons below one `SkelRoot`.
pub(crate) struct Rig {
    pub(crate) skeletons: Vec<Skeleton>,
    /// Prims outside the `SkelRoot` that the rig was read from.
    pub(crate) sources: Vec<SdfPath>,
    /// What the rig leaves at rest, and why.
    pub(crate) problems: Vec<String>,
}

/// The pose of one skeleton at one time.
pub(crate) struct SkeletonPose {
    local: Vec<gf::Mat4d>,
    skinning: Pose,
    /// The weight of each of [`Skeleton::shape_names`].
    weights: Vec<f32>,
    scene: TimeCode,
}

impl Rig {
    /// Read every skeleton bound below the `SkelRoot` at `root`.
    pub(crate) fn read(view: &StageView<'_>, root: &SdfPath) -> Result<Self, String> {
        let text = |error: &dyn std::fmt::Display| format!("{root}: {error}");
        let skel_root = Root::get(view.stage(), root.clone())
            .map_err(|error| text(&error))?
            .ok_or_else(|| format!("{root} is not a SkelRoot"))?;
        let mut cache = Cache::new();
        let all = PrimPredicate::DEFAULT_PROXIES;
        cache
            .populate(&skel_root, all)
            .map_err(|error| text(&error))?;
        let mut rig = Rig {
            skeletons: Vec::new(),
            sources: Vec::new(),
            problems: Vec::new(),
        };
        for binding in cache
            .skel_bindings(&skel_root, all)
            .map_err(|error| text(&error))?
        {
            let path = binding.skeleton().path().clone();
            let query = cache
                .skel_query(binding.skeleton())
                .map_err(|error| text(&error))?;
            let Some(query) = query else {
                rig.problems.push(format!(
                    "{path}: `joints` is not a valid joint order; a parent must come before its \
                     children"
                ));
                continue;
            };
            rig.sources.push(path.clone());
            let bound = query.anim_query().cloned();
            if let Some(anim) = &bound {
                rig.sources.push(anim.animation().path().clone());
            }
            let clip = match check_skeleton(&query, &path)
                .and_then(|()| bound.map(|anim| Clip::read(anim, &query)).transpose())
            {
                Ok(clip) => clip,
                Err(problem) => {
                    rig.problems.push(problem);
                    continue;
                }
            };
            let mut parts = Vec::new();
            let mut shape_names = Vec::new();
            for target in binding.skinning_targets() {
                match rig.part(view, &query, target, &mut shape_names) {
                    Ok(Some(part)) => parts.push(part),
                    Ok(None) => {}
                    Err(problem) => rig
                        .problems
                        .push(format!("{}: {problem}", target.prim().path())),
                }
            }
            let parts = move_together(view, &query, root, parts);
            let mut skeleton = Skeleton {
                path,
                query,
                parts,
                shape_names,
                binds_clip: clip.is_some(),
                clips: Vec::new(),
            };
            if let Some(clip) = clip {
                skeleton.add(clip);
            }
            rig.skeletons.push(skeleton);
        }
        rig.sources.retain(|path| !path.has_prefix(root));
        Ok(rig)
    }

    /// Read the `SkelAnimation` at `path` for every skeleton of the rig.
    pub(crate) fn load_clip(&mut self, view: &StageView<'_>, path: &SdfPath) -> Result<(), String> {
        if !self.sources.contains(path) {
            self.sources.push(path.clone());
        }
        if self.skeletons.is_empty() {
            return Err("the figure has no usable skeleton".into());
        }
        for skeleton in &mut self.skeletons {
            if skeleton.clip_at(path).is_some() {
                continue;
            }
            let animation = Animation::get(view.stage(), path.clone())
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("{path} is not a SkelAnimation"))?;
            let query = AnimQuery::new(animation).map_err(|error| error.to_string())?;
            let clip = Clip::read(query, &skeleton.query)?;
            skeleton.add(clip);
        }
        Ok(())
    }

    /// The first key of the animation that the scene binds.
    pub(crate) fn first_key(&self) -> Option<f64> {
        self.skeletons
            .iter()
            .find(|skeleton| skeleton.binds_clip)
            .map(|skeleton| skeleton.clips[0].first)
    }

    fn part(
        &mut self,
        view: &StageView<'_>,
        skeleton: &SkeletonQuery,
        query: &SkinningQuery,
        shape_names: &mut Vec<String>,
    ) -> Result<Option<Part>, String> {
        let path = query.prim().path().clone();
        let is_mesh = view.type_name(&path).as_deref() == Some("Mesh");
        // Physics owns the pose of a collider, in simulation time.
        if view.has_api_schema(&path, "PhysicsCollisionAPI") {
            return Err(
                "a collider cannot follow a skeleton; give the collider a body of its own \
                 and bind only the drawn prim"
                    .into(),
            );
        }
        let shapes = self.shapes(query, is_mesh, shape_names)?;
        let authors_influences = !query
            .time_samples()
            .map_err(|error| error.to_string())?
            .is_empty();
        let follow = if !query.has_joint_influences() {
            Follow::Still
        } else if query.skinning_method().is_none() {
            return Err("`primvars:skel:skinningMethod` names no known method".into());
        } else if query.interpolation() == InfluenceInterpolation::Constant {
            if view
                .resets_xform_stack(&path)
                .map_err(|error| error.to_string())?
            {
                return Err("a rigid part of a skeleton cannot reset its transform stack".into());
            }
            let moving_frames = frames_between(&path, skeleton.skeleton().path())
                .iter()
                .any(|path| {
                    view.transform_might_be_time_varying(path)
                        .unwrap_or_default()
                });
            let to_parent = (!moving_frames)
                .then(|| skeleton_to_parent(skeleton, query.prim(), None))
                .transpose()?;
            Follow::Rigid(RigidPart {
                query: query.clone(),
                moved: query.prim().clone(),
                to_parent,
                follows_scene: authors_influences || moving_frames,
            })
        } else {
            if !is_mesh {
                return Err("joint weights per point are supported on a Mesh only".into());
            }
            if authors_influences {
                return Err("joint influences with time samples are not supported".into());
            }
            if query.skinning_method() != Some(SkinningMethod::ClassicLinear) {
                return Err(
                    "a mesh with joint weights per point is skinned with `classicLinear` only"
                        .into(),
                );
            }
            Follow::Skinned(Skin::read(view, skeleton, query)?)
        };
        if matches!(follow, Follow::Still) && shapes.is_none() {
            return Ok(None);
        }
        Ok(Some(Part {
            path,
            follow,
            shapes,
        }))
    }

    fn shapes(
        &mut self,
        query: &SkinningQuery,
        is_mesh: bool,
        shape_names: &mut Vec<String>,
    ) -> Result<Option<Shapes>, String> {
        if !query.has_blend_shapes() {
            return Ok(None);
        }
        if !is_mesh {
            return Err("blend shapes are supported on a Mesh only".into());
        }
        let binding = BindingAPI::from_prim(query.prim().clone())
            .map_err(|error| error.to_string())?
            .ok_or("blend shapes need the SkelBindingAPI")?;
        let shapes = BlendShapeQuery::new(&binding).map_err(|error| error.to_string())?;
        for index in 0..shapes.num_blend_shapes() {
            match shapes.blend_shape(index) {
                Some(shape) => self.sources.push(shape.path().clone()),
                None => return Err(format!("blend shape target {index} is not a BlendShape")),
            }
        }
        let names = query.blend_shape_order().unwrap_or_default();
        if names.len() != shapes.num_blend_shapes() {
            return Err(format!(
                "{} names in `skel:blendShapes`, but {} in `skel:blendShapeTargets`",
                names.len(),
                shapes.num_blend_shapes()
            ));
        }
        let targets: Vec<usize> = shapes
            .sub_shape_point_offsets()
            .map_err(|error| error.to_string())?
            .iter()
            .enumerate()
            .filter(|(_, offsets)| !offsets.is_empty())
            .map(|(index, _)| index)
            .collect();
        if targets.len() > MAX_MORPH_WEIGHTS {
            return Err(format!(
                "{} blend shapes and inbetweens; at most {MAX_MORPH_WEIGHTS} can be drawn",
                targets.len()
            ));
        }
        if targets.is_empty() {
            return Ok(None);
        }
        let order = names
            .iter()
            .map(|name| {
                shape_names
                    .iter()
                    .position(|known| known == name)
                    .unwrap_or_else(|| {
                        shape_names.push(name.clone());
                        shape_names.len() - 1
                    })
            })
            .collect();
        Ok(Some(Shapes {
            query: shapes,
            order,
            targets,
        }))
    }
}

fn check_skeleton(query: &SkeletonQuery, path: &SdfPath) -> Result<(), String> {
    if !query.has_bind_pose() {
        return Err(format!(
            "{path}: `bindTransforms` needs one matrix for each of the {} joints",
            query.joint_order().len()
        ));
    }
    if query.anim_query().is_none() && !query.has_rest_pose() {
        return Err(format!(
            "{path}: `restTransforms` needs one matrix for each joint, because no animation is \
             bound"
        ));
    }
    Ok(())
}

impl Clip {
    fn read(query: AnimQuery, skeleton: &SkeletonQuery) -> Result<Self, String> {
        let text = |error: &dyn std::fmt::Display| error.to_string();
        let path = query.animation().path().clone();
        let skeleton_path = skeleton.skeleton().path();
        let joints = AnimMapper::new(query.joint_order(), skeleton.joint_order());
        if !query.joint_order().is_empty() && joints.is_null() {
            return Err(format!("{path} names no joint of {skeleton_path}"));
        }
        let joint_keys = query
            .joint_transform_time_samples()
            .map_err(|error| text(&error))?;
        let shape_keys = query
            .blend_shape_weight_time_samples()
            .map_err(|error| text(&error))?;
        let keys = || joint_keys.iter().chain(&shape_keys).copied();
        let first = keys().reduce(f64::min).unwrap_or(0.0);
        let clip = Self {
            shapes: AnimMapper::new(query.blend_shape_order(), &[]),
            joints,
            first,
            last: keys().reduce(f64::max).unwrap_or(first),
            query,
        };
        if !clip.query.joint_order().is_empty()
            && clip
                .query
                .joint_local_transforms(TimeCode::new(first))
                .map_err(|error| text(&error))?
                .is_none()
        {
            return Err(format!(
                "{path}: `translations`, `rotations` and `scales` each need one value for each \
                 of the {} joints",
                clip.query.joint_order().len()
            ));
        }
        if !clip.moves_all_joints() && !skeleton.has_rest_pose() {
            return Err(format!(
                "{skeleton_path}: `restTransforms` needs one matrix for each joint, because \
                 {path} does not move all of them"
            ));
        }
        Ok(clip)
    }

    fn moves_all_joints(&self) -> bool {
        !self.query.joint_order().is_empty() && !self.joints.is_sparse()
    }

    /// The joint transforms below their parents; `rest` places the joints that
    /// the animation leaves out.
    fn local(
        &self,
        rest: Option<&[gf::Mat4d]>,
        joints: usize,
        time: TimeCode,
    ) -> Result<Option<Vec<gf::Mat4d>>, String> {
        let mut local = match rest {
            Some(rest) => rest.to_vec(),
            None if self.moves_all_joints() => vec![gf::Mat4d::IDENTITY; joints],
            None => return Ok(None),
        };
        if self.query.joint_order().is_empty() {
            return Ok(Some(local));
        }
        let Some(moved) = self
            .query
            .joint_local_transforms(time)
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        Ok(self.joints.remap_into(&moved, &mut local).then_some(local))
    }

    fn weights(&self, shapes: usize, time: TimeCode) -> Result<Vec<f32>, String> {
        let weights = self
            .query
            .blend_shape_weights(time)
            .map_err(|error| error.to_string())?
            .filter(|weights| weights.len() == self.shapes.source_len());
        Ok(match weights {
            Some(weights) => self.shapes.remap(&weights, 0.0),
            None => vec![0.0; shapes],
        })
    }
}

/// The transform `share` of the way from `a` to `b`. A turn goes the shorter way.
fn between(a: &gf::Mat4d, b: &gf::Mat4d, share: f64) -> gf::Mat4d {
    let parts =
        |matrix: &gf::Mat4d| DMat4::from_cols_array(&matrix.0).to_scale_rotation_translation();
    let ((scale_a, turn_a, place_a), (scale_b, turn_b, place_b)) = (parts(a), parts(b));
    let turn_b = if turn_a.dot(turn_b) < 0.0 {
        -turn_b
    } else {
        turn_b
    };
    // Interpolation along a straight line needs no function whose last bit
    // differs between computers.
    let turn = (turn_a * (1.0 - share) + turn_b * share).normalize();
    let matrix = DMat4::from_scale_rotation_translation(
        scale_a + (scale_b - scale_a) * share,
        DQuat::from_vec4(turn.into()),
        place_a + (place_b - place_a) * share,
    );
    gf::Mat4d(matrix.to_cols_array())
}

/// Move a prim once instead of each prim directly below it, where all of them
/// take the same place and turn from the skeleton.
fn move_together(
    view: &StageView<'_>,
    skeleton: &SkeletonQuery,
    root: &SdfPath,
    mut parts: Vec<Part>,
) -> Vec<Part> {
    let mut shared = Vec::new();
    for part in &parts {
        if let Some(above) = part.path.parent()
            && above != *root
            && above.has_prefix(root)
            && !shared.contains(&above)
        {
            shared.push(above);
        }
    }
    for above in shared {
        let below = |part: &Part| part.path.parent().as_ref() == Some(&above);
        let Some(moved) = common_move(view, skeleton, &above, parts.iter().filter(|p| below(p)))
        else {
            continue;
        };
        parts.retain(|part| !below(part));
        parts.push(Part {
            path: above,
            follow: Follow::Rigid(moved),
            shapes: None,
        });
    }
    parts
}

/// The move of `above` that gives every one of `parts`, the bound prims
/// directly below it, the place its own influences ask for. `None` where they
/// differ or where something else below `above` would move too.
fn common_move<'a>(
    view: &StageView<'_>,
    skeleton: &SkeletonQuery,
    above: &SdfPath,
    parts: impl Iterator<Item = &'a Part>,
) -> Option<RigidPart> {
    let mut rigid = Vec::new();
    for part in parts {
        let Follow::Rigid(follow) = &part.follow else {
            return None;
        };
        // A transform of its own would be added to the shared one.
        let in_place = XformCache::new(None)
            .local_transform(follow.query.prim())
            .is_ok_and(|(local, _)| local == gf::Mat4d::IDENTITY)
            && !view
                .transform_might_be_time_varying(&part.path)
                .unwrap_or(true);
        if part.shapes.is_some() || follow.follows_scene || !in_place {
            return None;
        }
        rigid.push((&part.path, &follow.query));
    }
    let (&(_, first), others) = rigid.split_first()?;
    if others.is_empty() || view.resets_xform_stack(above).unwrap_or(true) {
        return None;
    }
    let influences = |query: &SkinningQuery| {
        Some((
            query.joint_influences(None).ok()??,
            query.geom_bind_transform(None).ok()?,
            query.joint_order().map(<[String]>::to_vec),
            query.skinning_method(),
        ))
    };
    let wanted = influences(first)?;
    let alike = others
        .iter()
        .all(|(_, query)| influences(query).is_some_and(|own| own == wanted));
    let nothing_else = view
        .children(above)
        .iter()
        .all(|child| rigid.iter().any(|(path, _)| *path == child) || has_no_place(view, child));
    if !alike || !nothing_else {
        return None;
    }
    let moved = first.prim().parent()?;
    let to_parent = skeleton_to_parent(skeleton, &moved, None).ok()?;
    Some(RigidPart {
        query: first.clone(),
        moved,
        to_parent: Some(to_parent),
        follows_scene: false,
    })
}

/// Whether a prim and all prims below it are materials or folders of them.
fn has_no_place(view: &StageView<'_>, path: &SdfPath) -> bool {
    matches!(
        view.type_name(path).as_deref(),
        Some("Scope" | "Material" | "Shader" | "NodeGraph")
    ) && view
        .children(path)
        .iter()
        .all(|child| has_no_place(view, child))
}

/// The prims whose own transforms place a part's parent against the skeleton.
fn frames_between(part: &SdfPath, skeleton: &SdfPath) -> Vec<SdfPath> {
    let parent = part.parent();
    let above = |path: Option<SdfPath>| {
        path.into_iter()
            .flat_map(|path| path.ancestors().collect::<Vec<_>>())
            .filter(|path| !path.is_abs_root())
            .collect::<Vec<_>>()
    };
    let (a, b) = (above(parent), above(Some(skeleton.clone())));
    a.iter()
        .filter(|path| !b.contains(path))
        .chain(b.iter().filter(|path| !a.contains(path)))
        .cloned()
        .collect()
}

/// Skeleton space to the space of the parent of `prim`.
fn skeleton_to_parent(
    skeleton: &SkeletonQuery,
    prim: &Prim,
    time: Option<TimeCode>,
) -> Result<gf::Mat4d, String> {
    let mut frames = XformCache::new(time);
    let mut world = |prim| {
        frames
            .local_to_world_transform(prim)
            .map_err(|error| error.to_string())
    };
    let skeleton = world(skeleton.skeleton().prim())?;
    let parent = match prim.parent() {
        Some(parent) => world(&parent)?,
        None => gf::Mat4d::IDENTITY,
    };
    let inverse = parent
        .inverse()
        .ok_or("the transform of the parent prim has no inverse")?;
    Ok(skeleton * inverse)
}

/// Gf matrices are row-major for row vectors, which is the column-major storage
/// of the same transform for column vectors.
fn canonical(view: &StageView<'_>, matrix: gf::Mat4d) -> Result<DMat4, String> {
    let convention = stage_convention(view).map_err(|_| "invalid stage units".to_string())?;
    Ok(convention.canonical_local_matrix_d(DMat4::from_cols_array(&matrix.0)))
}

fn canonical_pose(
    view: &StageView<'_>,
    matrix: gf::Mat4d,
    path: &SdfPath,
) -> Result<(Transform, bevy::math::DVec3), String> {
    let matrix = canonical(view, matrix)?;
    let pose = project_transform_matrix_d(matrix, path).map_err(|error| error.to_string())?;
    Ok((pose, matrix.w_axis.truncate()))
}

impl Skin {
    fn read(
        view: &StageView<'_>,
        skeleton: &SkeletonQuery,
        query: &SkinningQuery,
    ) -> Result<Self, String> {
        let wrong_shape = "`primvars:skel:jointIndices` and `primvars:skel:jointWeights` need \
                           `elementSize` values for each point";
        let (mut indices, mut weights) = query
            .joint_influences(None)
            .map_err(|error| error.to_string())?
            .ok_or(wrong_shape)?;
        let per_point = query.influences_per_component();
        if !(skinning::sort_influences(&mut indices, &mut weights, per_point)
            && skinning::resize_influences(&mut indices, per_point, INFLUENCES)
            && skinning::resize_weights(&mut weights, per_point, INFLUENCES)
            && skinning::normalize_weights(&mut weights, INFLUENCES, f32::EPSILON))
        {
            return Err(wrong_shape.into());
        }
        // `skel:joints` gives the prim an order of its own.
        let skeleton_joints = skeleton.joint_order();
        let order: Vec<Option<usize>> = match query.joint_order() {
            Some(names) => names
                .iter()
                .map(|name| skeleton_joints.iter().position(|joint| joint == name))
                .collect(),
            None => (0..skeleton_joints.len()).map(Some).collect(),
        };
        let bind = query
            .geom_bind_transform(None)
            .map_err(|error| error.to_string())?;
        let inverse_bind = skeleton
            .inverse_bind_transforms()
            .ok_or("the skeleton has no bind pose")?;
        let mut skin = Skin {
            joints: Vec::new(),
            inverse_bind: Vec::new(),
            points: PointInfluences {
                joints: Vec::with_capacity(indices.len() / INFLUENCES),
                weights: weights
                    .chunks_exact(INFLUENCES)
                    .map(|run| [run[0], run[1], run[2], run[3]])
                    .collect(),
            },
        };
        let mut slots = vec![None; order.len()];
        for (run, run_weights) in indices
            .chunks_exact(INFLUENCES)
            .zip(weights.chunks_exact(INFLUENCES))
        {
            let mut joints = [0; INFLUENCES];
            for ((slot, &index), &weight) in joints.iter_mut().zip(run).zip(run_weights) {
                if weight == 0.0 {
                    continue;
                }
                let index = usize::try_from(index)
                    .ok()
                    .filter(|&index| index < order.len())
                    .ok_or_else(|| format!("joint index {index} names no joint"))?;
                let joint = order[index].ok_or_else(|| {
                    format!("`skel:joints` entry {index} is no joint of the skeleton")
                })?;
                if slots[index].is_none() {
                    let next = u16::try_from(skin.joints.len())
                        .map_err(|_| "too many joints".to_string())?;
                    slots[index] = Some(next);
                    skin.joints.push(joint);
                    skin.inverse_bind
                        .push(canonical(view, bind * inverse_bind[joint])?.as_mat4());
                }
                *slot = slots[index].unwrap_or_default();
            }
            skin.points.joints.push(joints);
        }
        if skin.joints.is_empty() {
            return Err("no point has a joint weight".into());
        }
        Ok(skin)
    }
}

impl Part {
    /// The mesh of a part whose vertices move, or `None` for one that moves as
    /// a whole.
    pub(crate) fn mesh(&self, view: &StageView<'_>) -> Result<Option<Mesh>, String> {
        let skin = match &self.follow {
            Follow::Skinned(skin) => Some(skin),
            _ => None,
        };
        if skin.is_none() && self.shapes.is_none() {
            return Ok(None);
        }
        let (mut mesh, points) = build_usd_mesh_with_points(view, &self.path)
            .ok_or("the points and faces give no triangle")?;
        if let Some(Skin { points: of, .. }) = skin {
            let count = view.points3(&self.path, "points").len();
            if of.joints.len() != count {
                return Err(format!(
                    "joint influences for {} points, but the mesh has {count}",
                    of.joints.len()
                ));
            }
            mesh.insert_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(
                    points.iter().map(|&p| of.joints[p as usize]).collect(),
                ),
            );
            mesh.insert_attribute(
                Mesh::ATTRIBUTE_JOINT_WEIGHT,
                points
                    .iter()
                    .map(|&p| of.weights[p as usize])
                    .collect::<Vec<_>>(),
            );
            mesh.generate_skinned_mesh_bounds()
                .map_err(|error| error.to_string())?;
        }
        if let Some(shapes) = &self.shapes {
            shapes.add_to(view, &mut mesh, &points)?;
            // The box of each joint must hold every shape as well.
            if let Some(mut bounds) = mesh.skinned_mesh_bounds().cloned() {
                let reach = Shapes::reach(&mesh);
                for part in &mut bounds.aabbs {
                    part.half_size += Vec3::splat(reach);
                }
                mesh.set_skinned_mesh_bounds(Some(bounds));
            }
        }
        Ok(Some(mesh))
    }
}

impl Shapes {
    fn add_to(&self, view: &StageView<'_>, mesh: &mut Mesh, points: &[u32]) -> Result<(), String> {
        let convention = stage_convention(view).map_err(|_| "invalid stage units".to_string())?;
        let count = points.iter().max().map_or(0, |&last| last as usize + 1);
        let text = |error: openusd::Error| error.to_string();
        let indices = self.query.blend_shape_point_indices().map_err(text)?;
        let offsets = self.query.sub_shape_point_offsets().map_err(text)?;
        let normals = self.query.sub_shape_normal_offsets().map_err(text)?;
        let mut targets = Vec::with_capacity(self.targets.len() * points.len());
        for &target in &self.targets {
            let of = &indices[self.query.blend_shape_index(target)];
            let spread = |values: &[gf::Vec3f]| -> Result<Vec<Vec3>, String> {
                let mut all = vec![Vec3::ZERO; count];
                if values.is_empty() {
                    return Ok(all);
                }
                if !of.is_empty() && of.len() != values.len() {
                    return Err(format!(
                        "a blend shape has {} offsets for {} `pointIndices`",
                        values.len(),
                        of.len()
                    ));
                }
                for (at, value) in values.iter().enumerate() {
                    let point = match of.get(at) {
                        Some(&point) => usize::try_from(point)
                            .map_err(|_| "a blend shape has a negative point index")?,
                        None => at,
                    };
                    // A point that no triangle uses has no vertex to move.
                    if let Some(slot) = all.get_mut(point) {
                        *slot = Vec3::new(value.x, value.y, value.z);
                    }
                }
                Ok(all)
            };
            let moved = spread(&offsets[target])?;
            let turned = spread(&normals[target])?;
            targets.extend(points.iter().map(|&point| {
                MorphAttributes::new(
                    convention.point(moved[point as usize]),
                    convention.dir(turned[point as usize]),
                    Vec3::ZERO,
                )
            }));
        }
        mesh.set_morph_targets(targets);
        Ok(())
    }

    /// The weight of each morph target.
    pub(crate) fn weights(&self, pose: &SkeletonPose) -> Vec<f32> {
        let weights: Vec<f32> = self
            .order
            .iter()
            .map(|&shape| pose.weights[shape])
            .collect();
        match self.query.flattened_sub_shape_weights(&weights) {
            Some(all) => self.targets.iter().map(|&target| all[target]).collect(),
            None => vec![0.0; self.targets.len()],
        }
    }

    /// How far these shapes can move a vertex from its place, in metres.
    pub(crate) fn reach(mesh: &Mesh) -> f32 {
        let vertices = mesh.count_vertices().max(1);
        mesh.get_morph_targets()
            .into_iter()
            .flat_map(|targets| targets.chunks_exact(vertices))
            .map(|target| {
                target
                    .iter()
                    .map(|vertex| vertex.position.length())
                    .fold(0.0, f32::max)
            })
            .sum()
    }
}

impl RigidPart {
    /// The pose of the prim below its parent.
    pub(crate) fn pose(
        &self,
        view: &StageView<'_>,
        skeleton: &Skeleton,
        pose: &SkeletonPose,
    ) -> Result<(Transform, bevy::math::DVec3), String> {
        let path = self.moved.path();
        let skinned = self
            .query
            .skinned_transform(&pose.skinning, pose.scene)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("{path}: the joint influences name no joint"))?;
        let to_parent = match self.to_parent {
            Some(fixed) => fixed,
            None => skeleton_to_parent(&skeleton.query, &self.moved, Some(pose.scene))?,
        };
        canonical_pose(view, skinned * to_parent, path)
    }
}

impl Skeleton {
    pub(crate) fn joint_names(&self) -> &[String] {
        self.query.joint_order()
    }

    pub(crate) fn joint_parent(&self, joint: usize) -> Option<usize> {
        self.query.topology().parent(joint)
    }

    fn add(&mut self, mut clip: Clip) {
        clip.shapes = AnimMapper::new(clip.query.blend_shape_order(), &self.shape_names);
        self.clips.push(clip);
    }

    fn clip_at(&self, path: &SdfPath) -> Option<usize> {
        self.clips
            .iter()
            .position(|clip| clip.query.animation().path() == path)
    }

    /// The animation at `path`, or the bound one, at the time code that `time`
    /// gives for its first and last key. `None` when `path` is not loaded.
    pub(crate) fn moment(
        &self,
        path: Option<&SdfPath>,
        time: impl FnOnce(f64, f64) -> f64,
    ) -> Option<Moment> {
        let clip = match path {
            Some(path) => Some(self.clip_at(path)?),
            None => self.binds_clip.then_some(0),
        };
        Some(Moment {
            clip,
            time: clip.map_or(0.0, |clip| {
                let Clip { first, last, .. } = self.clips[clip];
                time(first, last)
            }),
        })
    }

    /// Whether the pose depends on the time of the scene besides the animation.
    pub(crate) fn follows_scene(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(&part.follow, Follow::Rigid(part) if part.follows_scene))
    }

    fn at(&self, moment: Moment) -> Result<(Vec<gf::Mat4d>, Vec<f32>), String> {
        let rest = self.query.rest_local_transforms();
        let shapes = self.shape_names.len();
        let time = TimeCode::new(moment.time);
        let (local, weights) = match moment.clip.map(|clip| &self.clips[clip]) {
            Some(clip) => (
                clip.local(rest, self.query.joint_order().len(), time)?,
                clip.weights(shapes, time)?,
            ),
            None => (rest.map(<[_]>::to_vec), vec![0.0; shapes]),
        };
        let local =
            local.ok_or_else(|| format!("{} has no pose at time code {time:?}", self.path))?;
        Ok((local, weights))
    }

    pub(crate) fn pose(&self, frame: Frame) -> Result<SkeletonPose, String> {
        let (mut local, mut weights) = self.at(frame.now)?;
        if let Some((before, share)) = frame.before {
            let (old, old_weights) = self.at(before)?;
            for (new, old) in local.iter_mut().zip(&old) {
                *new = between(old, new, share);
            }
            for (new, old) in weights.iter_mut().zip(old_weights) {
                *new = old + (*new - old) * share as f32;
            }
        }
        let no_pose = || format!("{} has no bind pose", self.path);
        let inverse_bind = self.query.inverse_bind_transforms().ok_or_else(no_pose)?;
        let skinning = skinning::joint_local_to_skel_space(&local, self.query.topology(), None)
            .and_then(|joints| skinning::skinning_transforms(&joints, inverse_bind))
            .ok_or_else(no_pose)?;
        Ok(SkeletonPose {
            local,
            skinning: Pose::from(skinning),
            weights,
            scene: TimeCode::new(frame.scene),
        })
    }

    /// The transform of a joint below its parent joint.
    pub(crate) fn joint_pose(
        &self,
        view: &StageView<'_>,
        pose: &SkeletonPose,
        joint: usize,
    ) -> Result<Transform, String> {
        canonical_pose(view, pose.local[joint], &self.path).map(|(pose, _)| pose)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Affine3A;
    use lunco_usd_bevy_stage::canonical::CanonicalStage;
    use openusd::gf::vec3f;

    /// An arm of two joints on a Z-up stage in centimetres. `Skin` bends at the
    /// elbow, `Cap` is moved whole by the forearm, and `Face` has two shapes.
    const ARM: &str = r#"#usda 1.0
(
    metersPerUnit = 0.01
    upAxis = "Z"
)
def SkelRoot "Arm" (prepend apiSchemas = ["SkelBindingAPI"])
{
    rel skel:skeleton = </Arm/Skel>
    def Skeleton "Skel" (prepend apiSchemas = ["SkelBindingAPI"])
    {
        uniform token[] joints = ["Upper", "Upper/Fore"]
        uniform matrix4d[] bindTransforms = [
            ((1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (0, 0, 0, 1)),
            ((1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (100, 0, 0, 1))]
        uniform matrix4d[] restTransforms = [
            ((1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (0, 0, 0, 1)),
            ((1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (100, 0, 0, 1))]
        rel skel:animationSource = </Arm/Skel/Bend>
        def SkelAnimation "Bend"
        {
            uniform token[] joints = ["Upper/Fore"]
            float3[] translations = [(100, 0, 0)]
            quatf[] rotations.timeSamples = {
                0: [(1, 0, 0, 0)],
                10: [(0.70710677, 0, 0, 0.70710677)],
            }
            half3[] scales = [(1, 1, 1)]
            uniform token[] blendShapes = ["Smile", "Blink"]
            float[] blendShapeWeights.timeSamples = { 0: [0, 0], 10: [1, 0.5] }
        }
    }
    def Mesh "Skin" (prepend apiSchemas = ["SkelBindingAPI"])
    {
        point3f[] points = [(0, 0, 0), (200, 0, 0), (100, 50, 20)]
        int[] faceVertexCounts = [3]
        int[] faceVertexIndices = [0, 1, 2]
        int[] primvars:skel:jointIndices = [0, 0, 0, 0, 0,  1, 0, 0, 0, 0,  0, 1, 0, 0, 0] (elementSize = 5 interpolation = "vertex")
        float[] primvars:skel:jointWeights = [1, 0, 0, 0, 0,  1, 0, 0, 0, 0,  0.5, 0.5, 0, 0, 0] (elementSize = 5 interpolation = "vertex")
        matrix4d primvars:skel:geomBindTransform = ((1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (0, 0, 5, 1))
    }
    def Xform "Parts"
    {
        double3 xformOp:translate = (0, 0, 30)
        uniform token[] xformOpOrder = ["xformOp:translate"]
        def Sphere "Cap" (prepend apiSchemas = ["SkelBindingAPI"])
        {
            int[] primvars:skel:jointIndices = [1] (elementSize = 1 interpolation = "constant")
            float[] primvars:skel:jointWeights = [1] (elementSize = 1 interpolation = "constant")
            matrix4d primvars:skel:geomBindTransform = ((1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (150, 0, 0, 1))
        }
    }
    def Mesh "Face" (prepend apiSchemas = ["SkelBindingAPI"])
    {
        point3f[] points = [(0, 0, 0), (100, 0, 0), (0, 100, 0)]
        int[] faceVertexCounts = [3]
        int[] faceVertexIndices = [0, 1, 2]
        uniform token[] skel:blendShapes = ["Blink", "Smile"]
        rel skel:blendShapeTargets = [</Arm/Face/Blink>, </Arm/Face/Smile>]
        def BlendShape "Blink"
        {
            uniform vector3f[] offsets = [(0, 0, 10)]
            uniform int[] pointIndices = [2]
        }
        def BlendShape "Smile"
        {
            uniform vector3f[] offsets = [(0, 0, 0), (0, 0, 20), (0, 0, 0)]
        }
    }
}
"#;

    fn stage(usda: &str) -> CanonicalStage {
        CanonicalStage::from_recipe(&lunco_usd_compose::recipe::StageRecipe::from_source(
            "t.usda", usda,
        ))
        .expect("stage")
    }

    /// The bound animation at a time code.
    fn at(time: f64) -> Frame {
        Frame {
            now: Moment {
                clip: Some(0),
                time,
            },
            before: None,
            scene: time,
        }
    }

    fn arm() -> SdfPath {
        SdfPath::new("/Arm").unwrap()
    }

    fn part<'a>(rig: &'a Rig, name: &str) -> &'a Part {
        rig.skeletons[0]
            .parts
            .iter()
            .find(|part| part.path.name() == Some(name))
            .expect("part")
    }

    /// The vertices the renderer draws, in the space of the skeleton.
    fn drawn(
        stage: &CanonicalStage,
        skeleton: &Skeleton,
        skin: &Skin,
        mesh: &Mesh,
        time: f64,
    ) -> Vec<Vec3> {
        let view = stage.view();
        let pose = skeleton.pose(at(time)).unwrap();
        let mut joints: Vec<Affine3A> = Vec::new();
        for joint in 0..skeleton.joint_names().len() {
            let local = skeleton
                .joint_pose(&view, &pose, joint)
                .unwrap()
                .compute_affine();
            joints.push(match skeleton.joint_parent(joint) {
                Some(parent) => joints[parent] * local,
                None => local,
            });
        }
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("positions")
        };
        let Some(VertexAttributeValues::Uint16x4(indices)) =
            mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX)
        else {
            panic!("joint indices")
        };
        let Some(VertexAttributeValues::Float32x4(weights)) =
            mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
        else {
            panic!("joint weights")
        };
        positions
            .iter()
            .zip(indices.iter().zip(weights))
            .map(|(position, (indices, weights))| {
                (0..INFLUENCES)
                    .filter(|&i| weights[i] > 0.0)
                    .map(|i| {
                        let slot = indices[i] as usize;
                        let matrix =
                            Mat4::from(joints[skin.joints[slot]]) * skin.inverse_bind[slot];
                        matrix.transform_point3(Vec3::from_array(*position)) * weights[i]
                    })
                    .sum()
            })
            .collect()
    }

    #[test]
    fn a_bent_mesh_matches_the_skinning_of_openusd() {
        let stage = stage(ARM);
        let view = stage.view();
        let rig = Rig::read(&view, &arm()).unwrap();
        assert!(rig.problems.is_empty(), "{:?}", rig.problems);
        let part = part(&rig, "Skin");
        let Follow::Skinned(skin) = &part.follow else {
            panic!("skinned")
        };
        let mesh = part.mesh(&view).unwrap().unwrap();
        let convention = stage_convention(&view).unwrap();
        let root = Root::get(view.stage(), arm()).unwrap().unwrap();
        let mut cache = Cache::new();
        cache.populate(&root, PrimPredicate::DEFAULT).unwrap();
        let query = cache
            .skinning_query(&view.stage().prim("/Arm/Skin").unwrap())
            .unwrap();
        let points = [
            vec3f(0.0, 0.0, 0.0),
            vec3f(200.0, 0.0, 0.0),
            vec3f(100.0, 50.0, 20.0),
        ];
        for time in [0.0, 5.0, 10.0] {
            let pose = rig.skeletons[0].pose(at(time)).unwrap();
            let expected = query
                .skinned_points(&pose.skinning, &points, TimeCode::new(time))
                .unwrap()
                .unwrap();
            let drawn = drawn(&stage, &rig.skeletons[0], skin, &mesh, time);
            assert_eq!(drawn.len(), expected.len());
            for (drawn, expected) in drawn.iter().zip(expected) {
                let expected = convention.point(Vec3::new(expected.x, expected.y, expected.z));
                assert!(drawn.abs_diff_eq(expected, 1e-5), "{drawn} != {expected}");
            }
        }
        // The hand swings a quarter turn about the vertical: 1 m out, 1 m aside.
        let hand = drawn(&stage, &rig.skeletons[0], skin, &mesh, 10.0)[1];
        assert!(hand.abs_diff_eq(Vec3::new(1.0, 0.05, -1.0), 1e-5), "{hand}");
    }

    #[test]
    fn a_rigid_part_keeps_its_place_below_its_parent() {
        let stage = stage(ARM);
        let view = stage.view();
        let rig = Rig::read(&view, &arm()).unwrap();
        let Follow::Rigid(cap) = &part(&rig, "Cap").follow else {
            panic!("rigid")
        };
        let skeleton = &rig.skeletons[0];
        // `Parts` lifts its children 0.3 m; the skeleton places the cap itself.
        let (rest, _) = cap
            .pose(&view, skeleton, &skeleton.pose(at(0.0)).unwrap())
            .unwrap();
        assert!(
            rest.translation
                .abs_diff_eq(Vec3::new(1.5, -0.3, 0.0), 1e-5)
        );
        let (bent, _) = cap
            .pose(&view, skeleton, &skeleton.pose(at(10.0)).unwrap())
            .unwrap();
        assert!(
            bent.translation
                .abs_diff_eq(Vec3::new(1.0, -0.3, -0.5), 1e-5)
        );
    }

    /// `ARM` with a hand of two shapes that take their influences from it.
    fn hand(ring: &str, more: &str) -> String {
        let hand = format!(
            r#"    def Xform "Hand" (prepend apiSchemas = ["SkelBindingAPI"])
    {{
        int[] primvars:skel:jointIndices = [1] (elementSize = 1 interpolation = "constant")
        float[] primvars:skel:jointWeights = [1] (elementSize = 1 interpolation = "constant")
        matrix4d primvars:skel:geomBindTransform = ((1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (150, 0, 0, 1))
        double3 xformOp:translate = (150, 0, 0)
        uniform token[] xformOpOrder = ["xformOp:translate"]
        def Scope "Looks" {{ def Material "Skin" {{}} }}
        def Sphere "Palm" {{}}
        def Sphere "Ring" (prepend apiSchemas = ["SkelBindingAPI"]) {{ {ring} }}
        {more}
    }}
"#
        );
        ARM.replacen(
            "    def Mesh \"Face\"",
            &(hand + "    def Mesh \"Face\""),
            1,
        )
    }

    #[test]
    fn shapes_that_move_alike_move_once() {
        let moved = |usda: &str| {
            let stage = stage(usda);
            let view = stage.view();
            let rig = Rig::read(&view, &arm()).unwrap();
            assert!(rig.problems.is_empty(), "{:?}", rig.problems);
            let skeleton = &rig.skeletons[0];
            let pose = skeleton.pose(at(10.0)).unwrap();
            let mut poses = std::collections::BTreeMap::new();
            for part in &skeleton.parts {
                if let Follow::Rigid(rigid) = &part.follow {
                    let (pose, _) = rigid.pose(&view, skeleton, &pose).unwrap();
                    poses.insert(part.path.to_string(), pose);
                }
            }
            poses.remove("/Arm/Parts/Cap");
            poses
        };
        let together = moved(&hand("", ""));
        assert_eq!(together.keys().collect::<Vec<_>>(), ["/Arm/Hand"]);

        // Another joint, a place of its own, or something that stays behind.
        let other_joint = r#"int[] primvars:skel:jointIndices = [0] (elementSize = 1 interpolation = "constant")"#;
        let own_place = r#"double3 xformOp:translate = (0, 9, 0)
            uniform token[] xformOpOrder = ["xformOp:translate"]"#;
        for apart in [
            hand(other_joint, ""),
            hand(own_place, ""),
            hand("", r#"def Xform "Mount" {}"#),
        ] {
            let apart = moved(&apart);
            assert_eq!(
                apart.keys().collect::<Vec<_>>(),
                ["/Arm/Hand/Palm", "/Arm/Hand/Ring"]
            );
            // `Hand` stays at its rest place and the palm moves below it.
            let rest = Transform::from_xyz(1.5, 0.0, 0.0);
            let palm = rest * apart["/Arm/Hand/Palm"];
            assert!(
                palm.to_matrix()
                    .abs_diff_eq(together["/Arm/Hand"].to_matrix(), 1e-5)
            );
        }
    }

    #[test]
    fn blend_shapes_follow_their_names_and_points() {
        let stage = stage(ARM);
        let view = stage.view();
        let rig = Rig::read(&view, &arm()).unwrap();
        let face = part(&rig, "Face");
        assert!(matches!(face.follow, Follow::Still));
        let mesh = face.mesh(&view).unwrap().unwrap();
        let shapes = face.shapes.as_ref().unwrap();
        // The animation lists `Smile` first and the mesh `Blink`.
        assert_eq!(
            shapes.weights(&rig.skeletons[0].pose(at(10.0)).unwrap()),
            [0.5, 1.0]
        );
        assert_eq!(
            shapes.weights(&rig.skeletons[0].pose(at(0.0)).unwrap()),
            [0.0, 0.0]
        );
        let targets = mesh.get_morph_targets().unwrap();
        let moved: Vec<Vec3> = targets.iter().map(|vertex| vertex.position).collect();
        let (up, none) = (Vec3::Y, Vec3::ZERO);
        let expected = [none, none, up * 0.1, none, up * 0.2, none];
        for (moved, expected) in moved.iter().zip(expected) {
            assert!(moved.abs_diff_eq(expected, 1e-6), "{moved} != {expected}");
        }
        assert!((Shapes::reach(&mesh) - 0.3).abs() < 1e-6);
    }

    /// Another animation of the scene plays on the same skeleton, and a change
    /// passes through the poses between.
    #[test]
    fn a_chosen_animation_plays_and_fades_in() {
        let other = ARM.replacen(
            "def SkelRoot \"Arm\"",
            "def SkelAnimation \"Lift\"
{
    uniform token[] joints = [\"Upper/Fore\"]
    float3[] translations = [(300, 0, 0)]
    quatf[] rotations = [(1, 0, 0, 0)]
    half3[] scales = [(1, 1, 1)]
    uniform token[] blendShapes = [\"Smile\"]
    float[] blendShapeWeights = [0.5]
}
def SkelRoot \"Arm\"",
            1,
        );
        let stage = stage(&other);
        let view = stage.view();
        let mut rig = Rig::read(&view, &arm()).unwrap();
        let lift = SdfPath::new("/Lift").unwrap();
        assert_eq!(rig.skeletons[0].moment(Some(&lift), |_, _| 0.0), None);
        rig.load_clip(&view, &lift).unwrap();
        assert!(rig.sources.contains(&lift));
        let skeleton = &rig.skeletons[0];
        let now = skeleton.moment(Some(&lift), |first, _| first).unwrap();
        let fore = |frame: Frame| {
            let pose = skeleton.pose(frame).unwrap();
            let shapes = part(&rig, "Face").shapes.as_ref().unwrap().weights(&pose);
            (pose.local[1].0[12], shapes)
        };
        let whole = Frame { now, ..at(0.0) };
        let half = Frame {
            before: Some((at(0.0).now, 0.5)),
            ..whole
        };
        assert_eq!(fore(at(0.0)).0, 100.0);
        assert_eq!(fore(whole), (300.0, vec![0.0, 0.5]));
        assert_eq!(fore(half), (200.0, vec![0.0, 0.25]));

        let skin = SdfPath::new("/Arm/Skin").unwrap();
        let problem = rig.load_clip(&view, &skin).unwrap_err();
        assert!(problem.contains("/Arm/Skin"), "{problem}");
    }

    /// The box that decides whether a bent mesh is in view holds its shapes too.
    #[test]
    fn the_box_of_a_bent_mesh_holds_its_shapes() {
        let bounds = |usda: &str| {
            let stage = stage(usda);
            let view = stage.view();
            let rig = Rig::read(&view, &arm()).unwrap();
            assert!(rig.problems.is_empty(), "{:?}", rig.problems);
            let mesh = part(&rig, "Skin").mesh(&view).unwrap().unwrap();
            mesh.skinned_mesh_bounds().unwrap().aabbs.clone()
        };
        let shaped = ARM.replacen(
            "        int[] faceVertexCounts = [3]",
            "        uniform token[] skel:blendShapes = [\"Smile\"]
        rel skel:blendShapeTargets = [</Arm/Face/Smile>]
        int[] faceVertexCounts = [3]",
            1,
        );
        for (plain, shaped) in bounds(ARM).iter().zip(bounds(&shaped)) {
            let more = shaped.half_size - plain.half_size;
            assert!(more.abs_diff_eq(Vec3::splat(0.2), 1e-5), "{more}");
        }
    }

    /// Wrong data names its prim and leaves the other parts moving.
    #[test]
    fn wrong_data_is_named() {
        let problem = |from: &str, to: &str| {
            assert!(ARM.contains(from), "{from}");
            let stage = stage(&ARM.replacen(from, to, 1));
            Rig::read(&stage.view(), &arm())
                .unwrap()
                .problems
                .join("\n")
        };
        let short = problem(
            "float3[] translations = [(100, 0, 0)]",
            "float3[] translations = []",
        );
        assert!(
            short.contains("Bend") && short.contains("translations"),
            "{short}"
        );
        let order = problem(r#"["Upper", "Upper/Fore"]"#, r#"["Upper/Fore", "Upper"]"#);
        assert!(order.contains("parent"), "{order}");
        let joint = problem("[0, 0, 0, 0, 0,  1,", "[7, 0, 0, 0, 0,  1,");
        assert!(
            joint.contains("/Arm/Skin") && joint.contains('7'),
            "{joint}"
        );
        let collider = problem(
            r#"def Sphere "Cap" (prepend apiSchemas = ["SkelBindingAPI"])"#,
            r#"def Sphere "Cap" (prepend apiSchemas = ["SkelBindingAPI", "PhysicsCollisionAPI"])"#,
        );
        assert!(collider.contains("/Arm/Parts/Cap"), "{collider}");
        let names = problem(r#"["Blink", "Smile"]"#, r#"["Blink"]"#);
        assert!(names.contains("/Arm/Face"), "{names}");
    }
}
