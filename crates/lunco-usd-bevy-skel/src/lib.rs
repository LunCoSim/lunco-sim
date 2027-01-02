//! Skeletal animation from UsdSkel.
//!
//! A `SkelRoot` prim is read with the UsdSkel queries of OpenUSD. A prim that
//! one set of joint influences moves as a whole gets its transform from the
//! skeleton and is drawn as any other prim. Prims below one `Xform` that move
//! alike are moved once, through that `Xform`. A mesh with joint weights per point
//! becomes a Bevy skinned mesh over joint entities below its `Skeleton`, and
//! blend shapes become morph targets. Both are blended by the renderer.
//!
//! The pose follows the presentation time of the simulation, as every other USD
//! animation. `LunCoSkelPlaybackAPI` or [`PlaySkelAnimation`] give a figure a
//! loop, a rate and an animation of its own over that time.

mod play;
mod rig;

use std::collections::HashMap;

use bevy::camera::primitives::MeshAabb;
use bevy::camera::visibility::{DynamicSkinnedMeshBounds, NoAutoAabb};
use bevy::math::DVec3;
use bevy::mesh::morph::MeshMorphWeights;
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::prelude::*;
use lunco_render::SharedMeshAsset;
use lunco_usd_bevy_mesh::build_usd_mesh;
use lunco_usd_bevy_scene::prim_index::UsdPrimIndex;
use lunco_usd_bevy_scene::{
    UsdPoseExternal, UsdPoseGeometryBasis, UsdPrimPath, UsdSceneChangeBatch,
    UsdSceneGeometryPending, UsdSceneProjected, UsdSkelRoot,
};
use lunco_usd_bevy_stage::canonical::CanonicalStages;
use lunco_usd_bevy_stage::read::stage_time_codes_per_second;
use lunco_usd_bevy_stage::{
    StageView, UsdStageAsset, local_transform_matrix_d_at, read_transform_from_usd,
};
use openusd::sdf::Path as SdfPath;

pub use play::{PlaySkelAnimation, SkelClip, SkelPlayback};
use rig::{Follow, Frame, Rig, Shapes, Skeleton};

/// Plays UsdSkel animation. Install it after the USD projection.
pub struct UsdSkelPlugin;

/// A `SkelRoot` whose rig must be read again once its prims are projected.
#[derive(Component)]
struct RigPending;

/// The joint of a skeleton that an entity stands for.
#[derive(Component, Debug, Clone)]
pub struct UsdSkelJoint(pub String);

/// The rigs of the loaded scenes, by the entity of their `SkelRoot`. OpenUSD
/// queries stay on the thread of their stage.
#[derive(Default)]
struct Rigs(HashMap<Entity, LiveRig>);

struct LiveRig {
    rig: Rig,
    root: SdfPath,
    stage: AssetId<UsdStageAsset>,
    time_codes_per_second: f64,
    /// What the scene asks for, unless the figure follows the time of the scene.
    authored: Option<SkelClip>,
    skeletons: Vec<LiveSkeleton>,
    /// The playback that could not be posed. The figure keeps its last pose until
    /// it gets another one or its prims are edited.
    stopped: Option<Option<SkelPlayback>>,
}

/// The entities of one skeleton, in the order of its [`Skeleton`].
struct LiveSkeleton {
    /// One for each joint, or none when no mesh bends.
    joints: Vec<Entity>,
    parts: Vec<Entity>,
    shown: Option<Frame>,
}

impl Plugin for UsdSkelPlugin {
    fn build(&self, app: &mut App) {
        register_all_commands(app);
        app.init_non_send::<Rigs>()
            .add_message::<UsdSceneChangeBatch>()
            .add_observer(|root: On<Insert<UsdSkelRoot>>, mut commands: Commands| {
                commands.entity(root.entity).try_insert(RigPending);
            })
            .add_observer(
                |root: On<Remove<UsdSkelRoot>>,
                 mut rigs: NonSendMut<Rigs>,
                 mut commands: Commands| {
                    release(&mut rigs, root.entity, &mut commands);
                    commands.entity(root.entity).try_remove::<RigPending>();
                },
            )
            .add_systems(
                Update,
                (
                    (read_changed_rigs, read_reloaded_rigs)
                        .run_if(any_with_component::<UsdSkelRoot>),
                    bind_rigs.run_if(any_with_component::<RigPending>),
                )
                    .chain()
                    .after(lunco_usd_bevy_scene::UsdVisualProjectionSet),
            )
            .add_systems(
                PostUpdate,
                pose_rigs
                    .in_set(lunco_usd_bevy_scene::UsdAnimationSampleSet)
                    .run_if(lunco_time::scene_time_ready)
                    .run_if(|rigs: NonSend<Rigs>| !rigs.0.is_empty())
                    .before(bevy::transform::TransformSystems::Propagate),
            );
    }
}

/// Take a rig away from the entities it drives, and name its parts.
fn release(rigs: &mut Rigs, root: Entity, commands: &mut Commands) -> Vec<Released> {
    let mut released = Vec::new();
    let Some(live) = rigs.0.remove(&root) else {
        return released;
    };
    for (skeleton, entities) in live.rig.skeletons.iter().zip(&live.skeletons) {
        for (joint, entity) in entities.joints.iter().enumerate() {
            if skeleton.joint_parent(joint).is_none() {
                commands.entity(*entity).try_despawn();
            }
        }
        for (part, entity) in skeleton.parts.iter().zip(&entities.parts) {
            released.push(Released {
                entity: *entity,
                path: part.path.clone(),
                moved: matches!(part.follow, Follow::Rigid(_)),
                bent: matches!(part.follow, Follow::Skinned(_)) || part.shapes.is_some(),
            });
            let mut entity = commands.entity(*entity);
            match part.follow {
                Follow::Rigid(_) => {
                    entity.try_remove::<UsdPoseExternal>();
                }
                Follow::Skinned(_) => {
                    entity.try_remove::<(SkinnedMesh, DynamicSkinnedMeshBounds)>();
                }
                Follow::Still => {}
            }
            if part.shapes.is_some() {
                entity.try_remove::<(MeshMorphWeights, NoAutoAabb)>();
            }
        }
    }
    released
}

/// A prim that a rig no longer drives.
struct Released {
    entity: Entity,
    path: SdfPath,
    /// The skeleton placed it.
    moved: bool,
    /// Its mesh was made to bend.
    bent: bool,
}

impl Released {
    /// Put the prim back as it is authored.
    fn rest(
        self,
        view: &StageView<'_>,
        basis: Option<&UsdPoseGeometryBasis>,
        meshes: Option<&mut Assets<Mesh>>,
        commands: &mut Commands,
    ) {
        let mut entity = commands.entity(self.entity);
        if self.moved
            && let Ok(mut pose) = read_transform_from_usd(view, &self.path)
        {
            let exact = local_transform_matrix_d_at(view, &self.path, 0.0)
                .ok()
                .flatten()
                .map_or(DVec3::ZERO, |matrix| matrix.w_axis.truncate());
            if let Some(UsdPoseGeometryBasis(basis)) = basis {
                pose.rotation *= *basis;
            }
            entity.try_insert((pose, lunco_spatial::ExactTranslation(exact)));
        }
        if self.bent
            && let Some(meshes) = meshes
            && let Some(mesh) = build_usd_mesh(view, &self.path)
        {
            entity.try_insert(Mesh3d(meshes.add(mesh)));
        }
    }
}

/// Read a rig again when an edit touches a prim it was read from.
fn read_changed_rigs(
    mut changes: MessageReader<UsdSceneChangeBatch>,
    rigs: NonSend<Rigs>,
    mut commands: Commands,
) {
    for change in changes.read() {
        let changed: Vec<SdfPath> = change
            .resynced_prim_paths
            .iter()
            .chain(&change.info_prim_paths)
            .filter_map(|path| SdfPath::new(path).ok())
            .collect();
        for (entity, live) in &rigs.0 {
            let reads = |path: &SdfPath| {
                path.has_prefix(&live.root)
                    || live.root.has_prefix(path)
                    || live
                        .rig
                        .sources
                        .iter()
                        .any(|source| path.has_prefix(source) || source.has_prefix(path))
            };
            if live.stage == change.stage_id && changed.iter().any(reads) {
                commands.entity(*entity).try_insert(RigPending);
            }
        }
    }
}

/// Read a rig again when its stage was replaced.
fn read_reloaded_rigs(
    mut events: MessageReader<AssetEvent<UsdStageAsset>>,
    rigs: NonSend<Rigs>,
    mut commands: Commands,
) {
    for event in events.read() {
        let AssetEvent::Modified { id } = event else {
            continue;
        };
        for (entity, live) in &rigs.0 {
            if live.stage == *id {
                commands.entity(*entity).try_insert(RigPending);
            }
        }
    }
}

/// Read each pending rig and give its parts their joints, once every prim it
/// moves is projected.
#[allow(clippy::too_many_arguments)]
fn bind_rigs(
    pending: Query<(Entity, &UsdPrimPath), With<RigPending>>,
    stages: Res<Assets<UsdStageAsset>>,
    mut canonical: NonSendMut<CanonicalStages>,
    mut rigs: NonSendMut<Rigs>,
    index: Res<UsdPrimIndex>,
    parents: Query<&ChildOf>,
    projected: Query<(Has<UsdSceneGeometryPending>, Has<Mesh3d>), With<UsdSceneProjected>>,
    bases: Query<&UsdPoseGeometryBasis>,
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    mut bind_poses: Option<ResMut<Assets<SkinnedMeshInverseBindposes>>>,
    mut commands: Commands,
) {
    for (root, prim) in &pending {
        let id = prim.stage_handle.id();
        let Some(asset) = stages.get(&prim.stage_handle) else {
            continue;
        };
        let Ok(root_path) = SdfPath::new(&prim.path) else {
            continue;
        };
        let Some(stage) = canonical.get_or_build(id, asset) else {
            continue;
        };
        let view = stage.view();
        let mut rig = match Rig::read(&view, &root_path) {
            Ok(rig) => rig,
            Err(problem) => {
                release(&mut rigs, root, &mut commands);
                commands.entity(root).try_remove::<RigPending>();
                report(&mut commands, problem);
                continue;
            }
        };
        // Several mounts of one stage have an entity each for one prim.
        let below = |path: &SdfPath| {
            index
                .in_stage(id, path.as_str())
                .iter()
                .copied()
                .find(|&entity| {
                    entity == root || parents.iter_ancestors(entity).any(|above| above == root)
                })
        };
        let ready = |path: &SdfPath| {
            below(path).filter(|&entity| matches!(projected.get(entity), Ok((false, _))))
        };
        let all_ready = rig.skeletons.iter().all(|skeleton| {
            ready(&skeleton.path).is_some()
                && skeleton
                    .parts
                    .iter()
                    .all(|part| ready(&part.path).is_some())
        });
        if !all_ready {
            // A skeleton outside its `SkelRoot` never gets an entity below it.
            if let Some(outside) = rig
                .skeletons
                .iter()
                .find(|skeleton| !skeleton.path.has_prefix(&root_path))
            {
                let problem = format!("{} must be below the SkelRoot {root_path}", outside.path);
                release(&mut rigs, root, &mut commands);
                commands.entity(root).try_remove::<RigPending>();
                report(&mut commands, problem);
            }
            continue;
        }
        let released = release(&mut rigs, root, &mut commands);
        commands.entity(root).try_remove::<RigPending>();

        let mut problems = std::mem::take(&mut rig.problems);
        let mut live = Vec::with_capacity(rig.skeletons.len());
        for skeleton in &mut rig.skeletons {
            let Some(skeleton_entity) = below(&skeleton.path) else {
                continue;
            };
            let mut joints = Vec::new();
            let mut entities = Vec::with_capacity(skeleton.parts.len());
            let mut parts = std::mem::take(&mut skeleton.parts);
            parts.retain_mut(|part| {
                let Some(entity) = below(&part.path) else {
                    return false;
                };
                let drawn = matches!(projected.get(entity), Ok((_, true)));
                let mesh = match part.mesh(&view) {
                    Ok(mesh) => mesh,
                    Err(problem) => {
                        problems.push(format!("{}: {problem}", part.path));
                        return false;
                    }
                };
                // A host without a renderer has only the parts that move whole.
                if let (Some(mesh), true, Some(meshes), Some(bind_poses)) =
                    (mesh, drawn, &mut meshes, &mut bind_poses)
                {
                    let mut target = commands.entity(entity);
                    if part.shapes.is_some() {
                        bind_shapes(&mut target, &mesh);
                    }
                    target
                        .try_remove::<SharedMeshAsset>()
                        .try_insert(Mesh3d(meshes.add(mesh)));
                    if let Follow::Skinned(skin) = &part.follow {
                        if joints.is_empty() {
                            joints = spawn_joints(&mut commands, skeleton, skeleton_entity);
                        }
                        commands.entity(entity).try_insert((
                            SkinnedMesh {
                                inverse_bindposes: bind_poses.add(skin.inverse_bind.clone()),
                                joints: skin.joints.iter().map(|&joint| joints[joint]).collect(),
                            },
                            DynamicSkinnedMeshBounds,
                        ));
                    }
                } else if !matches!(part.follow, Follow::Rigid(_)) {
                    return false;
                }
                if matches!(part.follow, Follow::Rigid(_)) {
                    commands.entity(entity).try_insert(UsdPoseExternal);
                }
                entities.push(entity);
                true
            });
            skeleton.parts = parts;
            live.push(LiveSkeleton {
                joints,
                parts: entities,
                shown: None,
            });
        }
        let authored = SkelClip::authored(&view, &root_path).unwrap_or_else(|problem| {
            problems.push(problem);
            None
        });
        for problem in problems {
            report(&mut commands, problem);
        }
        for part in released {
            if !live
                .iter()
                .any(|skeleton: &LiveSkeleton| skeleton.parts.contains(&part.entity))
            {
                let basis = bases.get(part.entity).ok();
                part.rest(&view, basis, meshes.as_deref_mut(), &mut commands);
            }
        }
        rigs.0.insert(
            root,
            LiveRig {
                rig,
                root: root_path,
                stage: id,
                time_codes_per_second: stage_time_codes_per_second(&view),
                authored,
                skeletons: live,
                stopped: None,
            },
        );
    }
}

/// The box that decides whether a mesh is in view must hold every shape. The
/// box of a skinned mesh follows its joints.
fn bind_shapes(target: &mut EntityCommands, mesh: &Mesh) {
    target.try_insert(MeshMorphWeights::Value {
        weights: vec![
            0.0;
            mesh.get_morph_targets().map_or(0, <[_]>::len) / mesh.count_vertices().max(1)
        ],
    });
    if mesh.skinned_mesh_bounds().is_none()
        && let Some(mut bounds) = mesh.get_aabb()
    {
        bounds.half_extents += Vec3A::splat(Shapes::reach(mesh));
        target.try_insert((bounds, NoAutoAabb));
    }
}

fn spawn_joints(
    commands: &mut Commands,
    skeleton: &Skeleton,
    skeleton_entity: Entity,
) -> Vec<Entity> {
    let mut joints: Vec<Entity> = Vec::with_capacity(skeleton.joint_names().len());
    for (joint, name) in skeleton.joint_names().iter().enumerate() {
        // The joint order has every parent before its children.
        let parent = skeleton
            .joint_parent(joint)
            .map_or(skeleton_entity, |parent| joints[parent]);
        joints.push(
            commands
                .spawn((
                    Name::new(format!("{}:{name}", skeleton.path)),
                    UsdSkelJoint(name.clone()),
                    Transform::default(),
                    ChildOf(parent),
                ))
                .id(),
        );
    }
    joints
}

lunco_core::register_commands!(play::on_play_skel_animation);

/// Move every rig to its time.
fn pose_rigs(
    presentation_time: Res<lunco_time::SimulationPresentationTime>,
    canonical: NonSend<CanonicalStages>,
    mut rigs: NonSendMut<Rigs>,
    playbacks: Query<&SkelPlayback>,
    mut poses: PoseQuery,
    mut weights: Query<&mut MeshMorphWeights>,
    mut commands: Commands,
) {
    for (root, live) in &mut rigs.0 {
        let playback = playbacks.get(*root).ok();
        if let Some(stopped) = &live.stopped {
            if stopped.as_ref() == playback {
                continue;
            }
            live.stopped = None;
        }
        let Some(stage) = canonical.get(live.stage) else {
            continue;
        };
        let view = stage.view();
        let posed = live
            .frames(&view, playback, presentation_time.sim_secs)
            .and_then(|frames| pose_rig(live, &view, frames, &mut poses, &mut weights));
        if let Err(problem) = posed {
            live.stopped = Some(playback.cloned());
            report(&mut commands, problem);
        }
    }
}

impl LiveRig {
    /// What each skeleton shows at `seconds` of simulation.
    fn frames(
        &mut self,
        view: &StageView<'_>,
        playback: Option<&SkelPlayback>,
        seconds: f64,
    ) -> Result<Vec<Frame>, String> {
        let per_second = self.time_codes_per_second;
        let scene = seconds * per_second;
        let share = playback.map_or(1.0, |playback| playback.share(seconds));
        let (now, before) = match playback {
            Some(playback) if share == 0.0 => (playback.before.as_ref(), None),
            Some(playback) if share < 1.0 => (Some(&playback.clip), Some(playback.before.as_ref())),
            Some(playback) => (Some(&playback.clip), None),
            None => (self.authored.as_ref(), None),
        };
        // This World may not have read the chosen animation yet.
        let mut path_of = |clip: Option<&SkelClip>| -> Result<Option<SdfPath>, String> {
            let Some(animation) = clip.and_then(|clip| clip.animation.as_ref()) else {
                return Ok(None);
            };
            let path = SdfPath::new(animation).map_err(|error| error.to_string())?;
            self.rig.load_clip(view, &path)?;
            Ok(Some(path))
        };
        let now_path = path_of(now)?;
        let before_path = before.map(&mut path_of).transpose()?.flatten();
        let moment = |skeleton: &Skeleton, clip: Option<&SkelClip>, path: Option<&SdfPath>| {
            skeleton
                .moment(path, |first, last| match clip {
                    Some(clip) => clip.time_code(seconds, per_second, first, last),
                    None => scene.clamp(first, last),
                })
                .ok_or_else(|| format!("{} did not load its animation", skeleton.path))
        };
        self.rig
            .skeletons
            .iter()
            .map(|skeleton| {
                Ok(Frame {
                    now: moment(skeleton, now, now_path.as_ref())?,
                    before: before
                        .map(|before| moment(skeleton, before, before_path.as_ref()))
                        .transpose()?
                        .map(|before| (before, share)),
                    scene: if skeleton.follows_scene() { scene } else { 0.0 },
                })
            })
            .collect()
    }
}

type PoseQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Transform,
        Option<&'static UsdPoseGeometryBasis>,
        Option<&'static mut lunco_spatial::ExactTranslation>,
    ),
>;

fn pose_rig(
    live: &mut LiveRig,
    view: &StageView<'_>,
    frames: Vec<Frame>,
    poses: &mut PoseQuery,
    weights: &mut Query<&mut MeshMorphWeights>,
) -> Result<(), String> {
    for ((skeleton, entities), frame) in live
        .rig
        .skeletons
        .iter()
        .zip(&mut live.skeletons)
        .zip(frames)
    {
        if entities.shown == Some(frame) {
            continue;
        }
        let pose = skeleton.pose(frame)?;
        entities.shown = Some(frame);
        for (joint, entity) in entities.joints.iter().enumerate() {
            if let Ok((mut transform, ..)) = poses.get_mut(*entity) {
                transform.set_if_neq(skeleton.joint_pose(view, &pose, joint)?);
            }
        }
        for (part, entity) in skeleton.parts.iter().zip(&entities.parts) {
            if let Follow::Rigid(rigid) = &part.follow
                && let Ok((mut transform, basis, exact)) = poses.get_mut(*entity)
            {
                let (mut next, position) = rigid.pose(view, skeleton, &pose)?;
                if let Some(UsdPoseGeometryBasis(basis)) = basis {
                    next.rotation *= *basis;
                }
                transform.set_if_neq(next);
                if let Some(mut exact) = exact {
                    exact.set_if_neq(lunco_spatial::ExactTranslation(position));
                }
            }
            if let Some(shapes) = &part.shapes
                && let Ok(mut shown) = weights.get_mut(*entity)
            {
                let next = shapes.weights(&pose);
                let same =
                    matches!(&*shown, MeshMorphWeights::Value { weights } if *weights == next);
                if !same {
                    *shown = MeshMorphWeights::Value { weights: next };
                }
            }
        }
    }
    Ok(())
}

/// Say what stays at rest and why.
fn report(commands: &mut Commands, problem: String) {
    error!("[usd-skel] {problem}");
    lunco_core::trigger_runtime_error(commands, "usd-skel-rejected", problem);
}
