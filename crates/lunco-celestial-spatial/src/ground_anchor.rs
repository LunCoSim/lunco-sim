//! Placement of [`GroundAnchor`] entities on the terrain of their scene.
//!
//! The ground comes from the search behind the `GroundAtGeolocation` query, so
//! an authored placement and a script's question about the same latitude and
//! longitude agree. An anchored entity stays in the scene hierarchy: only its
//! parent-local pose is written, and the physics bodies it carries take the same
//! pose before their admission.
//!
//! An entity without a place is hidden and reported in `RuntimeDiagnostics`.
//! While a terrain is still being prepared it waits; outside the finished map it
//! is refused, and its bodies are paused.

use avian3d::prelude::{Collider, ColliderDisabled, ColliderOf, Position, RigidBody, Rotation};
use bevy::ecs::system::SystemParam;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_celestial::geo::{
    GeodeticAnchor, GeodeticAnchorRefused, GroundAnchor, SceneSite, SiteAnchor,
};
use lunco_core::{DiagnosticSeverity, RuntimeDiagnostic, RuntimeDiagnostics};
use lunco_core_runtime::{SimulationProgress, SimulationProgressKey, SimulationProgressOwner};
use lunco_physics::{PhysicsJointLink, PhysicsObjectPaused, PhysicsPoseSeeded};
use lunco_spatial::coords::grid_relative_pose;
use lunco_terrain_surface::query::TerrainHeightSampler;
use lunco_terrain_surface::{DemHeightField, DemTerrainRequest, TerrainPoseInPhysicsFrame};

use crate::queries::ground_on_vertical;

const PRODUCER: &str = "ground-anchor";

/// What the placement has done for one [`GroundAnchor`].
#[derive(Component, Debug, Clone)]
pub(crate) struct GroundAnchorState {
    /// Parent-local rotation the scene authored, which carries the heading.
    authored_rotation: Quat,
    /// The anchor the entity stands at now.
    placed: Option<GroundAnchor>,
    /// The visibility to restore, while the entity is hidden for want of a place.
    hidden: Option<Visibility>,
    /// The anchor whose refusal has been logged.
    refused: Option<GroundAnchor>,
}

/// Why an anchored entity has no place.
enum Unplaced {
    /// The scene can still supply it.
    Waiting(&'static str, String),
    /// The finished scene cannot supply it.
    Refused(&'static str, String),
}

/// The facts that can change where an anchored entity stands.
#[derive(SystemParam)]
pub(crate) struct GroundAnchorChanges<'w, 's> {
    terrain: Query<
        'w,
        's,
        (),
        (
            With<DemHeightField>,
            Or<(Changed<DemHeightField>, Changed<TerrainPoseInPhysicsFrame>)>,
        ),
    >,
    site: Query<'w, 's, (), (With<SiteAnchor>, Changed<GeodeticAnchor>)>,
    anchors: Query<'w, 's, (), Or<(Changed<GroundAnchor>, Changed<GeodeticAnchorRefused>)>>,
    bodies: Query<'w, 's, (), Or<(Added<RigidBody>, Added<Collider>)>>,
    removed_terrain: RemovedComponents<'w, 's, DemHeightField>,
    removed_anchor: RemovedComponents<'w, 's, GroundAnchor>,
    removed_refusal: RemovedComponents<'w, 's, GeodeticAnchorRefused>,
}

impl GroundAnchorChanges<'_, '_> {
    /// `(anything changed, the ground itself changed)`.
    fn take(&mut self) -> (bool, bool) {
        let removed_terrain = self.removed_terrain.read().count() > 0;
        let removed = self.removed_anchor.read().count() + self.removed_refusal.read().count() > 0;
        let ground = removed_terrain || !self.terrain.is_empty() || !self.site.is_empty();
        let any = ground || removed || !self.anchors.is_empty() || !self.bodies.is_empty();
        (any, ground)
    }
}

/// The scene's elevation maps and whether more are being prepared.
#[derive(SystemParam)]
pub(crate) struct SceneGround<'w, 's> {
    site: SceneSite<'w, 's>,
    roots: Query<'w, 's, Entity, With<SiteAnchor>>,
    /// The maps with a place in the active physics frame.
    terrains: Query<
        'w,
        's,
        (
            Entity,
            &'static DemHeightField,
            &'static TerrainPoseInPhysicsFrame,
        ),
    >,
    requested: Query<'w, 's, (), (With<DemTerrainRequest>, Without<DemHeightField>)>,
    unplaced: Query<'w, 's, (), (With<DemHeightField>, Without<TerrainPoseInPhysicsFrame>)>,
    progress: Option<Res<'w, SimulationProgress>>,
}

impl SceneGround<'_, '_> {
    /// Whether a terrain without a height field or a place yet is on its way.
    fn is_preparing(&self) -> bool {
        !self.requested.is_empty()
            || !self.unplaced.is_empty()
            || self.progress.as_deref().is_some_and(|progress| {
                progress.blockers().any(|blocker| {
                    blocker.key.owner == SimulationProgressOwner::TerrainPreparation
                        && !self.terrains.iter().any(|(terrain, ..)| {
                            blocker.key == SimulationProgressKey::terrain_preparation(terrain)
                        })
                })
            })
    }

    /// The site-frame position and local vertical of `anchor`.
    fn resolve(
        &self,
        anchor: &GroundAnchor,
        sampler: &TerrainHeightSampler,
    ) -> Result<(DVec3, DVec3), Unplaced> {
        let Some(frame) = self.site.frame() else {
            return Err(Unplaced::Waiting(
                "ground-anchor-no-site",
                "the scene has no site frame: its root must author `lunco:anchor:*` for a known body"
                    .to_owned(),
            ));
        };
        if frame.body_id != anchor.body {
            return Err(Unplaced::Refused(
                "ground-anchor-body",
                format!(
                    "the anchor names body {}, but the scene stands on body {}",
                    anchor.body, frame.body_id
                ),
            ));
        }
        if self.terrains.is_empty() {
            return Err(Unplaced::Waiting(
                "ground-anchor-no-terrain",
                "the scene has no elevation map to stand on".to_owned(),
            ));
        }
        let (lat, lon) = (anchor.lat_deg, anchor.lon_deg);
        match ground_on_vertical(&frame, lat, lon, |x, z| sampler.sample(x, z)) {
            Ok(Some((ground, _))) => {
                let up = frame.up_at(lat, lon);
                Ok((ground + up * anchor.height_above_ground_m, up))
            }
            Ok(None) if self.is_preparing() => Err(Unplaced::Waiting(
                "ground-anchor-no-terrain",
                format!("no elevation map covers {lat}, {lon} yet"),
            )),
            Ok(None) => Err(Unplaced::Refused(
                "ground-anchor-outside-map",
                format!("{lat}, {lon} lies outside the scene's elevation map"),
            )),
            Err(error) => Err(Unplaced::Refused("ground-anchor-unsettled", error)),
        }
    }
}

/// The scene hierarchy and the physics state below an anchored entity.
#[derive(SystemParam)]
pub(crate) struct AnchoredSubtree<'w, 's> {
    parents: Query<'w, 's, &'static ChildOf>,
    children: Query<'w, 's, &'static Children>,
    grids: Query<'w, 's, &'static Grid>,
    bodies: Query<'w, 's, (&'static RigidBody, Has<lunco_core::PhysicsStatePending>)>,
    poses: Query<
        'w,
        's,
        (
            &'static mut Position,
            &'static mut Rotation,
            Has<RigidBody>,
            Has<ColliderOf>,
        ),
        With<PhysicsPoseSeeded>,
    >,
    joint_links: Query<'w, 's, (Entity, &'static PhysicsJointLink)>,
    colliders: Query<'w, 's, (Entity, Option<&'static ColliderOf>), With<Collider>>,
    physics_frame: Option<Res<'w, lunco_spatial::ActivePhysicsFrame>>,
}

impl AnchoredSubtree<'_, '_> {
    /// `root` and every entity below it.
    fn members(&self, root: Entity) -> Vec<Entity> {
        let mut members = vec![root];
        members.extend(self.children.iter_descendants(root));
        members
    }

    /// Whether the subtree has a body whose pose the simulation owns: one that
    /// can move and has passed its admission.
    fn is_moving(&self, members: &[Entity]) -> bool {
        members.iter().any(|member| {
            self.bodies
                .get(*member)
                .is_ok_and(|(body, pending)| *body != RigidBody::Static && !pending)
        })
    }

    /// Whether the seeded physics poses below are in the frame of `site`.
    fn physics_frame_is(&self, site: Entity, members: &[Entity]) -> bool {
        self.physics_frame
            .as_deref()
            .is_none_or(|frame| frame.0 == site)
            || !members.iter().any(|member| self.poses.contains(*member))
    }

    /// Give the bodies of a re-placed subtree the pose their transforms now
    /// compose to. The physics bridge reads a seeded pose again only at the next
    /// fixed step, after the initial poses have been judged. A renewed
    /// [`PhysicsPoseSeeded`] refreshes the collider bounds with it, and an
    /// attached collider is seeded again from its body.
    fn carry_physics(
        &mut self,
        site: Entity,
        members: &[Entity],
        spatial: &Query<(Option<&CellCoord>, &Transform)>,
        commands: &mut Commands,
    ) {
        for &member in members {
            let Ok((mut position, mut rotation, is_body, is_attached)) = self.poses.get_mut(member)
            else {
                continue;
            };
            let mut entity = commands.entity(member);
            entity.try_remove::<PhysicsPoseSeeded>();
            if is_attached && !is_body {
                continue;
            }
            let Some((site_position, site_rotation)) =
                grid_relative_pose(member, site, &self.parents, &self.grids, spatial)
            else {
                continue;
            };
            position.0 = site_position;
            rotation.0 = site_rotation.as_quat();
            entity.try_insert(PhysicsPoseSeeded);
        }
    }

    /// Keep the bodies and colliders of a refused subtree out of the simulation.
    fn pause_physics(&self, members: &[Entity], commands: &mut Commands) {
        let bodies: Vec<Entity> = members
            .iter()
            .copied()
            .filter(|member| self.bodies.contains(*member))
            .collect();
        lunco_physics::pause_physics_members(&bodies, &self.joint_links, &self.colliders, commands);
        for &body in &bodies {
            commands
                .entity(body)
                .try_remove::<lunco_physics::PhysicsInitializationPending>()
                .try_remove::<lunco_core::PhysicsStatePending>();
        }
        for &member in members {
            if !self.bodies.contains(member)
                && self
                    .colliders
                    .get(member)
                    .is_ok_and(|(_, owner)| owner.is_none())
            {
                commands
                    .entity(member)
                    .try_insert((ColliderDisabled, PhysicsObjectPaused));
            }
        }
    }
}

type SpatialReads<'w, 's> = Query<'w, 's, (Option<&'static CellCoord>, &'static Transform)>;
type SpatialWrites<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static mut CellCoord>,
        &'static mut Transform,
        Option<&'static mut Visibility>,
    ),
>;

/// Stand every [`GroundAnchor`] on the terrain, and report the ones without a
/// place. A placed entity is placed again when its anchor changes, and when the
/// ground changes unless the simulation moves it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_ground_anchors(
    anchors: Query<(
        Entity,
        &GroundAnchor,
        Option<&GroundAnchorState>,
        Option<&Name>,
    )>,
    refusals: Query<(Entity, &GeodeticAnchorRefused, Option<&Name>)>,
    retired: Query<(Entity, &GroundAnchorState), Without<GroundAnchor>>,
    mut changes: GroundAnchorChanges,
    ground: SceneGround,
    mut subtree: AnchoredSubtree,
    mut spatial: ParamSet<(SpatialReads, SpatialWrites)>,
    mut diagnostics: Option<ResMut<RuntimeDiagnostics>>,
    mut waiting: Local<bool>,
    mut commands: Commands,
) {
    let (changed, ground_changed) = changes.take();
    if !changed && !*waiting {
        return;
    }
    *waiting = false;

    // An entity whose anchor was withdrawn is shown again where it is.
    for (entity, state) in &retired {
        if let Some(shown) = state.hidden
            && let Ok((_, _, Some(mut visibility))) = spatial.p1().get_mut(entity)
        {
            *visibility = shown;
        }
        commands.entity(entity).try_remove::<GroundAnchorState>();
    }

    let subject = |entity: Entity, name: Option<&Name>| {
        name.map_or_else(|| format!("{entity:?}"), |name| name.as_str().to_owned())
    };
    let mut findings: Vec<RuntimeDiagnostic> = refusals
        .iter()
        .map(|(entity, refusal, name)| RuntimeDiagnostic {
            code: "geodetic-anchor-invalid".to_owned(),
            severity: DiagnosticSeverity::Error,
            producer: PRODUCER.to_owned(),
            subject: subject(entity, name),
            message: refusal.reason.clone(),
        })
        .collect();

    let sampler = TerrainHeightSampler::of_terrains(&ground.terrains);
    // An anchored entity below another one is placed after it.
    let mut order: Vec<(usize, Entity)> = anchors
        .iter()
        .map(|(entity, ..)| (subtree.parents.iter_ancestors(entity).count(), entity))
        .collect();
    order.sort_unstable();

    for (_, entity) in order {
        let Ok((_, anchor, state, name)) = anchors.get(entity) else {
            continue;
        };
        let members = subtree.members(entity);
        let is_placed = state.is_some_and(|state| state.placed == Some(*anchor));
        if is_placed && (!ground_changed || subtree.is_moving(&members)) {
            continue;
        }
        let Some(mut next) = state.cloned().or_else(|| {
            let authored_rotation = spatial.p0().get(entity).ok()?.1.rotation;
            Some(GroundAnchorState {
                authored_rotation,
                placed: None,
                hidden: None,
                refused: None,
            })
        }) else {
            continue;
        };

        let place = ground.resolve(anchor, &sampler).and_then(|(position, up)| {
            let detached = || {
                Unplaced::Waiting(
                    "ground-anchor-detached",
                    "the prim is not mounted below the anchored scene root".to_owned(),
                )
            };
            let site = ground.roots.single().map_err(|_| detached())?;
            let parent = subtree
                .parents
                .get(entity)
                .map_err(|_| detached())?
                .parent();
            let (parent_position, parent_rotation) = grid_relative_pose(
                parent,
                site,
                &subtree.parents,
                &subtree.grids,
                &spatial.p0(),
            )
            .ok_or_else(detached)?;
            if !subtree.physics_frame_is(site, &members) {
                return Err(detached());
            }
            let to_parent = parent_rotation.normalize().inverse();
            let lean = DQuat::from_rotation_arc(DVec3::Y, up);
            let rotation = to_parent * lean * parent_rotation * next.authored_rotation.as_dquat();
            Ok((
                site,
                parent,
                to_parent * (position - parent_position),
                rotation.normalize(),
            ))
        });

        match place {
            Ok((site, parent, position, rotation)) => {
                if let Ok((cell, mut transform, visibility)) = spatial.p1().get_mut(entity) {
                    // The cell and offset, or the offset alone below an
                    // ordinary prim, are the native storage of the f64 pose.
                    let translation = match (cell, subtree.grids.get(parent)) {
                        (Some(mut cell), Ok(grid)) => {
                            let (new_cell, translation) = grid.translation_to_grid(position);
                            cell.set_if_neq(new_cell);
                            translation
                        }
                        _ => position.as_vec3(),
                    };
                    let pose = Transform {
                        translation,
                        rotation: rotation.as_quat(),
                        scale: transform.scale,
                    };
                    transform.set_if_neq(pose);
                    if let (Some(mut visibility), Some(shown)) = (visibility, next.hidden.take()) {
                        *visibility = shown;
                    }
                }
                subtree.carry_physics(site, &members, &spatial.p0(), &mut commands);
                next.placed = Some(*anchor);
                next.refused = None;
            }
            Err(unplaced) => {
                next.placed = None;
                if next.hidden.is_none()
                    && let Ok((_, _, Some(mut visibility))) = spatial.p1().get_mut(entity)
                {
                    next.hidden = Some(*visibility);
                    *visibility = Visibility::Hidden;
                }
                let subject = subject(entity, name);
                let (severity, code, message) = match unplaced {
                    Unplaced::Waiting(code, message) => {
                        *waiting = true;
                        next.refused = None;
                        (DiagnosticSeverity::Warning, code, message)
                    }
                    Unplaced::Refused(code, message) => {
                        subtree.pause_physics(&members, &mut commands);
                        if next.refused != Some(*anchor) {
                            warn!("[celestial] {subject} is not placed: {message}");
                            next.refused = Some(*anchor);
                        }
                        (DiagnosticSeverity::Error, code, message)
                    }
                };
                findings.push(RuntimeDiagnostic {
                    code: code.to_owned(),
                    severity,
                    producer: PRODUCER.to_owned(),
                    subject,
                    message,
                });
            }
        }
        commands.entity(entity).try_insert(next);
    }

    findings.sort_by(|a, b| (&a.subject, &a.code).cmp(&(&b.subject, &b.code)));
    if let Some(diagnostics) = diagnostics.as_mut() {
        let unchanged = diagnostics
            .findings
            .iter()
            .filter(|finding| finding.producer == PRODUCER)
            .eq(findings.iter());
        if !unchanged {
            diagnostics.replace_producer(PRODUCER, findings);
        }
    }
}
