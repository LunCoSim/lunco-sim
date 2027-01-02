//! Draws the parts that do not move against each other as one piece.
//!
//! A vehicle has far more drawn parts than moving groups, and every drawn part
//! costs time in culling, shadows and extraction of each frame. This module
//! groups plain parts below the nearest ancestor that moves and draws each group
//! with one mesh. Colour, roughness and metallic of the parts stand in a small
//! table that all pieces share, so that parts of different colours need one
//! material.
//!
//! - A part keeps its entity, mesh, transform and colliders. Only its
//!   `ViewVisibility` goes: without one, Bevy neither culls, shadows nor extracts
//!   a mesh. Giving it back draws the part again in the same frame.
//! - What moves is observed, not guessed from names. Simulated bodies and the
//!   frames of BigSpace are roots from the start; any other node becomes one when
//!   it is seen moving, and stays one when it moves again.
//! - [`release_disturbed`] runs before the visibility checks, so a part that
//!   changes is drawn as it is now in the frame of the change.
//! - Copies of an object share the merged mesh, by content.

use std::collections::BTreeMap;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};

use avian3d::prelude::RigidBody;
use bevy::asset::{AssetId, RenderAssetUsages, StrongHandle};
use bevy::camera::visibility::{
    NoFrustumCulling, RenderLayers, ViewVisibility, VisibilityRange, VisibilitySystems,
};
use bevy::image::ImageSampler;
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::math::Affine3A;
use bevy::mesh::{morph::MeshMorphWeights, skinning::SkinnedMesh};
use bevy::mesh::{Indices, MeshTag, PrimitiveTopology, VertexAttributeValues};
use bevy::pbr::{MeshMaterial3d, StandardMaterial, wireframe::Wireframe};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, PipelineCache, TextureDimension, TextureFormat};
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use bevy::time::Real;
use big_space::prelude::{CellCoord, Grid};
use lunco_core::{
    Command, DiagnosticSeverity, NoSelectionBounds, RuntimeDiagnostic, RuntimeDiagnostics,
    on_command, register_commands,
};
use lunco_materials::ShaderLook;
use lunco_render::{
    FailedPbrLook, MergedInto, MergedPiece, OfflineImageSampling, PartMerge, PartMergeReport,
    PartMergeSettings, PbrLook, PbrLookKey, PbrTextures, PbrViewColor, PendingPbrLook,
    SurfaceAlpha,
};
use lunco_usd_bevy_scene::{UsdPreviewOnly, UsdPrimPath};

use crate::RenderProfile;

/// Owner of the findings in `RuntimeDiagnostics`.
const PRODUCER: &str = "part-merge";
/// Seconds between two searches for parts to merge.
const PASS_INTERVAL: f64 = 0.5;
/// Merged meshes that are built at one time.
const BUILDS_AT_ONCE: usize = 4;
/// A node that was disturbed this often is never merged with its parent again: a
/// wheel that stands now will turn later.
const DISTURBANCES_TO_STAY_APART: u32 = 2;
/// Frames in which a new piece and its parts are both drawn, so that the
/// renderer has the piece before the parts go.
const OVERLAP_FRAMES: u32 = 6;
/// Of those, frames without a pipeline that still compiles.
const SETTLED_FRAMES: u64 = 3;
/// Side of the colour table in texels.
const TABLE_SIDE: u32 = 64;

pub(super) fn build(app: &mut App) {
    let settled = SettledFrames::default();
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        settled.0.store(0, Ordering::Relaxed);
        render_app
            .insert_resource(settled.clone())
            .add_systems(Render, count_settled_frames.in_set(RenderSystems::Cleanup));
    }
    register_all_commands(app);
    app.insert_resource(settled)
        .init_resource::<PartMergeSettings>()
        .init_resource::<PartMergeReport>()
        .init_resource::<Merger>()
        .register_type::<PartMerge>()
        .add_systems(
            PostUpdate,
            (release_disturbed, hand_over, merge_still_parts)
                .chain()
                .after(TransformSystems::Propagate)
                .after(VisibilitySystems::VisibilityPropagate)
                .before(VisibilitySystems::CalculateBounds),
        );
}

/// Switches the merging of still parts for this viewer, as the Graphics settings
/// do. The report is in `RenderInventory`.
#[Command(default, window)]
pub struct SetPartMerging {
    pub enabled: bool,
}

#[on_command(SetPartMerging)]
fn on_set_part_merging(trigger: On<SetPartMerging>, mut settings: ResMut<PartMergeSettings>) {
    let enabled = trigger.event().enabled;
    if settings.enabled != enabled {
        settings.enabled = enabled;
    }
}

register_commands!(on_set_part_merging);

/// Rendered frames since a pipeline last waited for its compilation. Without a
/// renderer there is nothing to wait for.
#[derive(Resource, Clone)]
struct SettledFrames(Arc<AtomicU64>);

impl Default for SettledFrames {
    fn default() -> Self {
        Self(Arc::new(AtomicU64::new(u64::MAX)))
    }
}

fn count_settled_frames(cache: Res<PipelineCache>, settled: Res<SettledFrames>) {
    if cache.waiting_pipelines().next().is_some() {
        settled.0.store(0, Ordering::Relaxed);
    } else {
        settled.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// Marks the nodes whose motion is observed.
#[derive(Component)]
struct Watched;

/// What is known of a watched node.
struct Motion {
    transform: Transform,
    parent: Option<Entity>,
    still_since: f64,
    disturbances: u32,
}

impl Motion {
    fn disturb(&mut self, now: f64, settings: &PartMergeSettings) {
        // A node in motion is disturbed in every frame, and that counts once.
        if self.disturbances == 0 || now - self.still_since > settings.still_seconds * 0.5 {
            self.disturbances += 1;
        }
        self.still_since = now;
    }

    fn is_still(&self, now: f64, settings: &PartMergeSettings) -> bool {
        now - self.still_since >= settings.still_seconds
    }

    /// Whether the node is the root of what is below it.
    fn is_apart(&self, now: f64, settings: &PartMergeSettings) -> bool {
        self.disturbances >= DISTURBANCES_TO_STAY_APART
            || self.disturbances > 0 && !self.is_still(now, settings)
    }
}

/// How a part looks, apart from its entry in the colour table.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Style {
    rest: PbrLookKey,
    casts: bool,
    receives: bool,
}

#[derive(Clone, PartialEq)]
struct Part {
    mesh: AssetId<Mesh>,
    look: PbrLook,
    style: Style,
    root: Entity,
    root_from_part: Affine3A,
    /// The nodes below the root, the part included.
    nodes: Vec<Entity>,
}

/// Why a part is drawn on its own now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Reason {
    NoPlainLook,
    Loading,
    OwnLook,
    Highlighted,
    SpecialDraw,
    AnimatedLook,
    SeeThrough,
    Images,
    Hidden,
    NoPlace,
    Preview,
    Author,
    NotStill,
    NotAuthored,
    OtherGeometry,
    Large,
    NoNeighbour,
    TableFull,
    Waiting,
}

impl Reason {
    const fn text(self) -> &'static str {
        match self {
            Self::NoPlainLook => "has no plain look",
            Self::Loading => "is still loading",
            Self::OwnLook => "has a look of its own",
            Self::Highlighted => "is highlighted",
            Self::SpecialDraw => "is drawn in a special way",
            Self::AnimatedLook => "has an animated look",
            Self::SeeThrough => "is see-through",
            Self::Images => "has images",
            Self::Hidden => "is hidden",
            Self::NoPlace => "is not placed in the scene",
            Self::Preview => "is in a preview",
            Self::Author => "is kept separate by its author",
            Self::NotStill => "has not been still for long enough",
            Self::NotAuthored => "is not a part of the scene file",
            Self::OtherGeometry => "has geometry of another kind",
            Self::Large => "is large enough to be drawn on its own",
            Self::NoNeighbour => "has no neighbour to merge with",
            Self::TableFull => "has no room in the colour table",
            Self::Waiting => "waits for its piece",
        }
    }

    /// Whether the part stays separate for as long as the scene is as it is.
    const fn lasts(self) -> bool {
        !matches!(
            self,
            Self::Loading
                | Self::Highlighted
                | Self::Hidden
                | Self::NoPlace
                | Self::Preview
                | Self::Author
                | Self::NotStill
                | Self::Waiting
        )
    }
}

type ContentKey = Vec<(AssetId<Mesh>, [u32; 12], u32)>;

/// The parts that one piece may hold: the same node, place and shadows.
type GroupKey = (Entity, IVec3, Style);

struct Group {
    key: GroupKey,
    center: Vec3,
    look: PbrLook,
    vertices: usize,
    parts: Vec<(Entity, Part)>,
}

struct Build {
    key: ContentKey,
    task: Task<(Mesh, Vec<usize>)>,
    /// A source mesh changed meanwhile.
    stale: bool,
}

struct Shared {
    mesh: Weak<StrongHandle>,
    first_triangles: Vec<usize>,
}

struct Piece {
    key: GroupKey,
    vertices: usize,
    parts: Vec<(Entity, Part)>,
    frames: u32,
    /// The parts are no longer drawn beside the piece.
    alone: bool,
}

#[derive(Resource, Default)]
struct Merger {
    motion: HashMap<Entity, Motion>,
    pieces: HashMap<Entity, Piece>,
    /// Pieces by the nodes whose motion would tear them.
    below: HashMap<Entity, Vec<Entity>>,
    builds: Vec<Build>,
    shared: HashMap<ContentKey, Shared>,
    /// New meshes, until the next pass has made their pieces.
    ready: Vec<Handle<Mesh>>,
    table: ColorTable,
    /// Whether parts were merged in the last frame.
    merges: bool,
    next_pass: f64,
}

/// Colour, roughness and metallic of the merged parts.
#[derive(Default)]
struct ColorTable {
    entries: HashMap<[u16; 5], u32>,
    images: Option<[Handle<Image>; 2]>,
}

impl ColorTable {
    fn entry_of(look: &PbrLook) -> [u16; 5] {
        let color = look.base_color;
        [
            color.red,
            color.green,
            color.blue,
            look.perceptual_roughness,
            look.metallic,
        ]
        .map(|value| half::f16::from_f32(value).to_bits())
    }

    /// The entry of `look`, and whether the images changed. `None` if the table
    /// is full.
    fn admit(&mut self, look: &PbrLook, images: &mut Assets<Image>) -> Option<(u32, bool)> {
        let entry = Self::entry_of(look);
        if let Some(index) = self.entries.get(&entry) {
            return Some((*index, false));
        }
        let index = self.entries.len() as u32;
        if index >= TABLE_SIDE * TABLE_SIDE {
            return None;
        }
        let handles = self.images.get_or_insert_with(|| {
            [(); 2].map(|()| {
                let mut image = Image::new_fill(
                    Extent3d {
                        width: TABLE_SIDE,
                        height: TABLE_SIDE,
                        depth_or_array_layers: 1,
                    },
                    TextureDimension::D2,
                    &[0; 8],
                    TextureFormat::Rgba16Float,
                    RenderAssetUsages::default(),
                );
                image.sampler = ImageSampler::nearest();
                images.add(image)
            })
        });
        let one = half::f16::ONE.to_bits();
        let [red, green, blue, roughness, metallic] = entry;
        // The renderer reads the roughness from green and the metallic from blue.
        let texels = [[red, green, blue, one], [one, roughness, metallic, one]];
        for (handle, texel) in handles.iter().zip(texels) {
            let mut image = images.get_mut(handle)?;
            let data = image.data.as_mut()?;
            let start = index as usize * 8;
            data[start..start + 8].copy_from_slice(bytemuck::cast_slice(&texel));
        }
        self.entries.insert(entry, index);
        Some((index, true))
    }

    fn uv(index: u32) -> [f32; 2] {
        [index % TABLE_SIDE, index / TABLE_SIDE]
            .map(|texel| (texel as f32 + 0.5) / TABLE_SIDE as f32)
    }
}

/// The look of a piece without what its parts read from the table.
fn rest_of(look: &PbrLook) -> PbrLook {
    PbrLook {
        base_color: LinearRgba::WHITE,
        perceptual_roughness: 1.0,
        metallic: 1.0,
        ..look.clone()
    }
}

type PartData = (
    &'static Mesh3d,
    &'static PbrLook,
    &'static InheritedVisibility,
    Has<MeshMaterial3d<StandardMaterial>>,
    Has<NotShadowCaster>,
    Has<NotShadowReceiver>,
);

type HasLookOfItsOwn = Or<(With<ShaderLook>, With<FailedPbrLook>)>;

type IsDrawnSpecially = Or<(
    With<SkinnedMesh>,
    With<MeshMorphWeights>,
    With<VisibilityRange>,
    With<NoFrustumCulling>,
    With<MeshTag>,
    With<Wireframe>,
    With<Pickable>,
    With<RenderLayers>,
)>;

/// Everything that decides whether and with what a part is merged.
#[derive(bevy::ecs::system::SystemParam)]
struct Scene<'w, 's> {
    parts: Query<'w, 's, PartData, Without<MergedPiece>>,
    own_looks: Query<'w, 's, (), HasLookOfItsOwn>,
    highlighted: Query<'w, 's, (), With<PbrViewColor>>,
    pending: Query<'w, 's, (), With<PendingPbrLook>>,
    choices: Query<'w, 's, (&'static PartMerge, Option<&'static UsdPrimPath>)>,
    parents: Query<'w, 's, &'static ChildOf>,
    special: Query<'w, 's, (), IsDrawnSpecially>,
    nodes: Query<
        'w,
        's,
        (
            Option<&'static Transform>,
            Option<&'static ChildOf>,
            Option<&'static RigidBody>,
            Option<&'static PartMerge>,
            Has<CellCoord>,
            Has<Grid>,
            Has<UsdPrimPath>,
            Has<UsdPreviewOnly>,
        ),
    >,
    visible: Query<'w, 's, &'static InheritedVisibility>,
    drawn: Query<'w, 's, (), With<ViewVisibility>>,
    meshes: Res<'w, Assets<Mesh>>,
    settings: Res<'w, PartMergeSettings>,
    profile: Res<'w, RenderProfile>,
    sampling: Option<Res<'w, OfflineImageSampling>>,
}

impl Scene<'_, '_> {
    /// Merging follows the clock of the computer, and a recording has the same
    /// pictures on every computer, so a recording draws every part by itself. A
    /// broadcast follows that clock as well.
    fn merges(&self) -> bool {
        let recording = self
            .sampling
            .as_ref()
            .is_some_and(|sampling| sampling.capture_settings.is_some() && !sampling.broadcast);
        self.settings.enabled && !self.profile.is_fast() && !recording
    }

    /// The part as it would be merged now, or why it is drawn on its own. Nodes
    /// that are not watched yet are listed in `unknown`.
    fn part(
        &self,
        entity: Entity,
        motion: &HashMap<Entity, Motion>,
        now: f64,
        unknown: &mut Vec<Entity>,
    ) -> Result<Part, Reason> {
        let (mesh, look, visible, bound, not_caster, not_receiver) =
            self.parts.get(entity).map_err(|_| Reason::NoPlainLook)?;
        if self.own_looks.contains(entity) {
            return Err(Reason::OwnLook);
        }
        if self.highlighted.contains(entity) {
            return Err(Reason::Highlighted);
        }
        if !bound || self.pending.contains(entity) {
            return Err(Reason::Loading);
        }
        if self.special.contains(entity) {
            return Err(Reason::SpecialDraw);
        }
        if look.unshared {
            return Err(Reason::AnimatedLook);
        }
        if look.alpha != SurfaceAlpha::Opaque {
            return Err(Reason::SeeThrough);
        }
        if look.textures != PbrTextures::default() {
            return Err(Reason::Images);
        }
        if !visible.get() {
            return Err(Reason::Hidden);
        }
        let (root, root_from_part, nodes) = self.place(entity, motion, now, unknown)?;
        if self.visible.get(root).is_ok_and(|root| !root.get()) {
            return Err(Reason::Hidden);
        }
        Ok(Part {
            mesh: mesh.0.id(),
            look: look.clone(),
            style: Style {
                rest: rest_of(look).key(),
                casts: !not_caster,
                receives: !not_receiver,
            },
            root,
            root_from_part,
            nodes,
        })
    }

    fn hidden_as_a_whole(&self, entity: Entity, root: Entity) -> bool {
        [entity, root].iter().all(|entity| {
            self.visible
                .get(*entity)
                .is_ok_and(|visible| !visible.get())
        })
    }

    /// The prim whose author asked for `entity` to be drawn together with others.
    fn joined_by_author(&self, entity: Entity) -> Option<Entity> {
        std::iter::once(entity)
            .chain(self.parents.iter_ancestors(entity))
            .find_map(|node| Some((node, self.choices.get(node).ok()?.0)))
            .and_then(|(node, choice)| (*choice == PartMerge::Together).then_some(node))
    }

    /// The parts that stay separate although their author asked for the
    /// opposite, as one finding for each prim with that choice.
    fn refusals(&self, refused: &[(Entity, Reason)]) -> Vec<RuntimeDiagnostic> {
        if !self
            .choices
            .iter()
            .any(|(choice, _)| *choice == PartMerge::Together)
        {
            return Vec::new();
        }
        let mut by_subject: BTreeMap<String, BTreeMap<Reason, usize>> = BTreeMap::new();
        for (entity, reason) in refused.iter().filter(|(_, reason)| reason.lasts()) {
            let Some(chosen) = self.joined_by_author(*entity) else {
                continue;
            };
            let prim = self.choices.get(chosen).ok().and_then(|(_, prim)| prim);
            let subject = prim.map_or_else(|| chosen.to_string(), |prim| prim.path.clone());
            *by_subject
                .entry(subject)
                .or_default()
                .entry(*reason)
                .or_default() += 1;
        }
        by_subject
            .into_iter()
            .map(|(subject, reasons)| {
                let parts: usize = reasons.values().sum();
                let reasons: Vec<_> = reasons
                    .iter()
                    .map(|(reason, parts)| format!("{parts} x {}", reason.text()))
                    .collect();
                RuntimeDiagnostic {
                    code: "draw-merge-together-refused".into(),
                    severity: DiagnosticSeverity::Warning,
                    producer: PRODUCER.into(),
                    message: format!(
                        "`{} = together`, but {parts} part(s) below are drawn by themselves: {}",
                        PartMerge::PROPERTY,
                        reasons.join(", ")
                    ),
                    subject,
                }
            })
            .collect()
    }

    /// The nearest node at or above `entity` that moves, with the nodes below it.
    fn place(
        &self,
        entity: Entity,
        motion: &HashMap<Entity, Motion>,
        now: f64,
        unknown: &mut Vec<Entity>,
    ) -> Result<(Entity, Affine3A, Vec<Entity>), Reason> {
        let mut choice = None;
        let mut authored = false;
        let mut found = None;
        let mut settling = false;
        let mut root_from_part = Affine3A::IDENTITY;
        let mut nodes = Vec::new();
        let mut node = entity;
        for depth in 0.. {
            let Ok((transform, parent, body, merge, cell, grid, prim, preview)) =
                self.nodes.get(node)
            else {
                return Err(Reason::NoPlace);
            };
            if preview {
                return Err(Reason::Preview);
            }
            choice = choice.or(merge.copied());
            // A mesh of a prim is on the prim or in a node that the projection
            // put below it. Terrain tiles, rocks and trails have neither.
            authored |= prim && depth <= 2;
            if found.is_none() {
                let body = body.is_some_and(|body| !matches!(body, RigidBody::Static));
                let moved = motion.get(&node);
                let moves = moved.is_some_and(|moved| moved.is_apart(now, &self.settings));
                if body || cell || grid || moves || parent.is_none() {
                    found = Some(node);
                } else {
                    match moved {
                        Some(moved) => settling |= !moved.is_still(now, &self.settings),
                        None => {
                            unknown.push(node);
                            settling = true;
                        }
                    }
                    let Some(transform) = transform else {
                        return Err(Reason::NoPlace);
                    };
                    root_from_part = Affine3A::from_mat4(transform.to_matrix()) * root_from_part;
                    nodes.push(node);
                }
            }
            match parent {
                Some(parent) => node = parent.parent(),
                None => break,
            }
        }
        match choice.unwrap_or_default() {
            PartMerge::Never => return Err(Reason::Author),
            PartMerge::Together => {}
            PartMerge::Auto if settling => return Err(Reason::NotStill),
            PartMerge::Auto => {}
        }
        if !authored {
            return Err(Reason::NotAuthored);
        }
        found
            .map(|root| (root, root_from_part, nodes))
            .ok_or(Reason::NoPlace)
    }
}

impl Merger {
    /// Draws the parts of a piece on their own again.
    fn release(&mut self, piece: Entity, commands: &mut Commands) {
        let Some(old) = self.pieces.remove(&piece) else {
            return;
        };
        commands.entity(piece).try_despawn();
        for (entity, part) in old.parts {
            let mut entity = commands.entity(entity);
            entity.try_remove::<MergedInto>();
            if old.alone {
                entity.try_insert(ViewVisibility::HIDDEN);
            }
            for node in part.nodes {
                if let Some(pieces) = self.below.get_mut(&node) {
                    pieces.retain(|other| *other != piece);
                    if pieces.is_empty() {
                        self.below.remove(&node);
                    }
                }
            }
        }
    }

    fn spawn(
        &mut self,
        group: Group,
        mesh: Handle<Mesh>,
        first_triangles: &[usize],
        root_transform: GlobalTransform,
        commands: &mut Commands,
    ) {
        let place = Transform::from_translation(group.center);
        let piece = commands
            .spawn((
                Mesh3d(mesh),
                group.look,
                place,
                // Transforms have been propagated for this frame.
                root_transform * place,
                Visibility::Inherited,
                InheritedVisibility::VISIBLE,
                NoSelectionBounds,
                MergedPiece {
                    parts: first_triangles
                        .iter()
                        .zip(&group.parts)
                        .map(|(first, (entity, _))| (*first, *entity))
                        .collect(),
                },
                ChildOf(group.key.0),
            ))
            .id();
        if !group.key.2.receives {
            commands.entity(piece).insert(NotShadowReceiver);
        }
        for (entity, part) in &group.parts {
            commands.entity(*entity).try_insert(MergedInto(piece));
            for node in &part.nodes {
                let pieces = self.below.entry(*node).or_default();
                if !pieces.contains(&piece) {
                    pieces.push(piece);
                }
            }
        }
        let piece_state = Piece {
            key: group.key,
            vertices: group.vertices,
            parts: group.parts,
            frames: 0,
            alone: false,
        };
        self.pieces.insert(piece, piece_state);
    }

    fn release_below(&mut self, node: Entity, commands: &mut Commands) {
        for piece in self.below.get(&node).cloned().unwrap_or_default() {
            self.release(piece, commands);
        }
    }
}

type ChangedPart = Or<(
    Changed<PbrLook>,
    Changed<Mesh3d>,
    Changed<InheritedVisibility>,
    Added<ViewVisibility>,
    Added<NotShadowCaster>,
    Added<NotShadowReceiver>,
    Added<ShaderLook>,
    Added<PbrViewColor>,
    Added<Wireframe>,
    Added<Pickable>,
    Added<RenderLayers>,
    Added<NoFrustumCulling>,
    Added<VisibilityRange>,
)>;

type ChangedNode = Or<(
    Changed<Transform>,
    Changed<ChildOf>,
    Changed<RigidBody>,
    Added<CellCoord>,
)>;

/// Gives a part back its own drawing in the frame in which it moves, changes its
/// look, is hidden or leaves the scene.
#[allow(clippy::too_many_arguments)]
fn release_disturbed(
    time: Res<Time<Real>>,
    scene: Scene,
    mut merger: ResMut<Merger>,
    nodes: Query<
        (Entity, &Transform, Option<&ChildOf>, Ref<RigidBody>),
        (With<Watched>, ChangedNode),
    >,
    loose_nodes: Query<
        (Entity, &Transform, Option<&ChildOf>),
        (With<Watched>, Without<RigidBody>, ChangedNode),
    >,
    changed: Query<(Entity, &MergedInto), ChangedPart>,
    merged: Query<&MergedInto>,
    choices: Query<(), Changed<PartMerge>>,
    mut mesh_events: MessageReader<AssetEvent<Mesh>>,
    (
        mut gone_nodes,
        mut gone_parts,
        mut gone_pieces,
        mut gone_materials,
        mut gone_not_casters,
        mut gone_not_receivers,
        mut gone_choices,
    ): (
        RemovedComponents<Watched>,
        RemovedComponents<MergedInto>,
        RemovedComponents<MergedPiece>,
        RemovedComponents<MeshMaterial3d<StandardMaterial>>,
        RemovedComponents<NotShadowCaster>,
        RemovedComponents<NotShadowReceiver>,
        RemovedComponents<PartMerge>,
    ),
    mut commands: Commands,
) {
    let now = time.elapsed_secs_f64();
    let settings = *scene.settings;
    let merger = &mut *merger;

    let modified: HashSet<AssetId<Mesh>> = mesh_events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Modified { id } | AssetEvent::Removed { id } => Some(*id),
            _ => None,
        })
        .collect();
    if !modified.is_empty() {
        let uses = |key: &ContentKey| key.iter().any(|(mesh, ..)| modified.contains(mesh));
        merger.shared.retain(|key, _| !uses(key));
        for build in &mut merger.builds {
            build.stale |= uses(&build.key);
        }
        let torn: Vec<_> = merger
            .pieces
            .iter()
            .filter(|(_, piece)| {
                piece
                    .parts
                    .iter()
                    .any(|(_, part)| modified.contains(&part.mesh))
            })
            .map(|(piece, old)| {
                let parts = old.parts.iter();
                let changed = parts.filter(|(_, part)| modified.contains(&part.mesh));
                (
                    *piece,
                    changed.map(|(entity, _)| *entity).collect::<Vec<_>>(),
                )
            })
            .collect();
        for (piece, parts) in torn {
            for part in parts {
                if let Some(motion) = merger.motion.get_mut(&part) {
                    motion.disturb(now, &settings);
                }
            }
            merger.release(piece, &mut commands);
        }
    }

    // Everything is grouped anew after a choice that concerns all parts.
    let regroup = scene.settings.is_changed()
        || scene.merges() != merger.merges
        || !choices.is_empty()
        || gone_choices.read().count() > 0;
    merger.merges = scene.merges();
    if regroup {
        for piece in merger.pieces.keys().copied().collect::<Vec<_>>() {
            merger.release(piece, &mut commands);
        }
        merger.next_pass = now;
    }

    for piece in gone_pieces.read() {
        merger.release(piece, &mut commands);
    }
    for node in gone_nodes.read() {
        merger.motion.remove(&node);
        merger.release_below(node, &mut commands);
    }

    let loose = loose_nodes
        .iter()
        .map(|(node, at, parent)| (node, at, parent, false));
    let bodies = nodes
        .iter()
        .map(|(node, at, parent, body)| (node, at, parent, body.is_changed()));
    for (node, transform, parent, new_body) in loose.chain(bodies) {
        let Some(motion) = merger.motion.get_mut(&node) else {
            continue;
        };
        let parent = parent.map(ChildOf::parent);
        // A write of the same pose is no motion.
        if motion.transform == *transform && motion.parent == parent && !new_body {
            continue;
        }
        motion.transform = *transform;
        motion.parent = parent;
        motion.disturb(now, &settings);
        merger.release_below(node, &mut commands);
    }

    let suspects: HashSet<(Entity, Entity)> = changed
        .iter()
        .map(|(entity, piece)| (entity, piece.0))
        .chain(
            gone_materials
                .read()
                .chain(gone_not_casters.read())
                .chain(gone_not_receivers.read())
                .filter_map(|entity| merged.get(entity).ok().map(|piece| (entity, piece.0))),
        )
        .collect();
    for (entity, piece) in suspects {
        let Some(known) = merger.pieces.get(&piece).and_then(|piece| {
            let parts = &mut piece.parts.iter();
            parts
                .find(|(part, _)| *part == entity)
                .map(|(_, part)| (part, piece.alone))
        }) else {
            continue;
        };
        // Inserting `Visibility` brings a `ViewVisibility` along.
        let drawn_twice = known.1 && scene.drawn.contains(entity);
        let fits = !drawn_twice
            && scene
                .part(entity, &merger.motion, now, &mut Vec::new())
                .is_ok_and(|part| {
                    part.mesh == known.0.mesh
                        && part.look == known.0.look
                        && part.style == known.0.style
                });
        if !fits {
            // The whole object was hidden or shown if its root was.
            if !drawn_twice && scene.hidden_as_a_whole(entity, known.0.root) {
                continue;
            }
            if let Some(motion) = merger.motion.get_mut(&entity) {
                motion.disturb(now, &settings);
            }
            merger.release(piece, &mut commands);
        }
    }

    // A part that left the scene without its nodes.
    for entity in gone_parts.read() {
        if merged.contains(entity) {
            continue;
        }
        let pieces = merger.pieces.iter();
        let torn = pieces
            .filter(|(_, piece)| piece.parts.iter().any(|(part, _)| *part == entity))
            .map(|(piece, _)| *piece)
            .next();
        if let Some(piece) = torn {
            merger.release(piece, &mut commands);
        }
    }
}

/// Takes the parts out of drawing once the renderer has their piece.
fn hand_over(mut merger: ResMut<Merger>, settled: Res<SettledFrames>, mut commands: Commands) {
    let settled = settled.0.load(Ordering::Relaxed) >= SETTLED_FRAMES;
    for piece in merger.pieces.values_mut().filter(|piece| !piece.alone) {
        piece.frames = piece.frames.saturating_add(1);
        if piece.frames < OVERLAP_FRAMES || !settled {
            continue;
        }
        piece.alone = true;
        for (entity, _) in &piece.parts {
            commands.entity(*entity).try_remove::<ViewVisibility>();
        }
    }
}

/// Positions, normals and triangles of a part, or why it cannot be merged.
struct Geometry {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    triangles: Vec<u32>,
    root_from_part: Affine3A,
    uv: [f32; 2],
}

fn vertex_count(mesh: &Mesh, most: usize) -> Result<usize, Reason> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return Err(Reason::OtherGeometry);
    }
    let attributes = mesh.try_attributes().map_err(|_| Reason::OtherGeometry)?;
    let plain = [
        Mesh::ATTRIBUTE_POSITION.id,
        Mesh::ATTRIBUTE_NORMAL.id,
        Mesh::ATTRIBUTE_TANGENT.id,
        Mesh::ATTRIBUTE_UV_0.id,
        Mesh::ATTRIBUTE_UV_1.id,
    ];
    if attributes
        .into_iter()
        .any(|(attribute, _)| !plain.contains(&attribute.id))
        || mesh.try_has_morph_targets().unwrap_or(true)
        || vectors(mesh, Mesh::ATTRIBUTE_NORMAL).is_none()
    {
        return Err(Reason::OtherGeometry);
    }
    match vectors(mesh, Mesh::ATTRIBUTE_POSITION) {
        Some([]) | None => Err(Reason::OtherGeometry),
        Some(positions) if positions.len() > most => Err(Reason::Large),
        Some(positions) => Ok(positions.len()),
    }
}

fn vectors(mesh: &Mesh, attribute: bevy::mesh::MeshVertexAttribute) -> Option<&[[f32; 3]]> {
    match mesh.try_attribute_option(attribute) {
        Ok(Some(VertexAttributeValues::Float32x3(values))) => Some(values),
        _ => None,
    }
}

fn geometry(mesh: &Mesh, root_from_part: Affine3A, uv: [f32; 2]) -> Option<Geometry> {
    let positions = vectors(mesh, Mesh::ATTRIBUTE_POSITION)?.to_vec();
    let triangles = match mesh.try_indices_option().ok()? {
        Some(Indices::U16(indices)) => indices.iter().map(|index| u32::from(*index)).collect(),
        Some(Indices::U32(indices)) => indices.clone(),
        None => (0..positions.len() as u32).collect(),
    };
    Some(Geometry {
        normals: vectors(mesh, Mesh::ATTRIBUTE_NORMAL)?.to_vec(),
        positions,
        triangles,
        root_from_part,
        uv,
    })
}

/// One mesh of all `parts`, and the first triangle of each.
///
/// A mirrored part keeps its winding: Bevy culls a mirrored instance by the
/// winding that it has on the screen, and the merged vertices have the same one.
fn merge(parts: Vec<Geometry>) -> (Mesh, Vec<usize>) {
    let vertices = parts.iter().map(|part| part.positions.len()).sum();
    let mut positions = Vec::with_capacity(vertices);
    let mut normals = Vec::with_capacity(vertices);
    let mut uvs = Vec::with_capacity(vertices);
    let mut triangles: Vec<u32> = Vec::new();
    let mut first_triangles = Vec::with_capacity(parts.len());
    for part in parts {
        first_triangles.push(triangles.len() / 3);
        let base = positions.len() as u32;
        let whole = part.triangles.len() / 3 * 3;
        triangles.extend(part.triangles[..whole].iter().map(|index| base + index));
        uvs.extend(std::iter::repeat_n(part.uv, part.positions.len()));
        let normal_matrix = part.root_from_part.matrix3.inverse().transpose();
        positions.extend(part.positions.into_iter().map(|position| {
            part.root_from_part
                .transform_point3(Vec3::from(position))
                .to_array()
        }));
        normals.extend(part.normals.into_iter().map(|normal| {
            (normal_matrix * Vec3::from(normal))
                .normalize_or_zero()
                .to_array()
        }));
    }
    let indices = if positions.len() <= usize::from(u16::MAX) {
        Indices::U16(triangles.into_iter().map(|index| index as u16).collect())
    } else {
        Indices::U32(triangles)
    };
    // The main world keeps the vertices for the mouse.
    let mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_indices(indices);
    (mesh, first_triangles)
}

type Loose = (
    With<Mesh3d>,
    With<PbrLook>,
    Without<MergedInto>,
    Without<MergedPiece>,
);

/// Recent Events shows the findings until they no longer apply.
fn publish(diagnostics: &mut Option<ResMut<RuntimeDiagnostics>>, findings: Vec<RuntimeDiagnostic>) {
    let Some(diagnostics) = diagnostics else {
        return;
    };
    let known = diagnostics
        .findings
        .iter()
        .filter(|finding| finding.producer == PRODUCER);
    if !known.eq(&findings) {
        diagnostics.replace_producer(PRODUCER, findings);
    }
}

/// Looks for parts that have been still, builds their meshes in the background
/// and spawns the pieces.
#[allow(clippy::too_many_arguments)]
fn merge_still_parts(
    time: Res<Time<Real>>,
    scene: Scene,
    mut merger: ResMut<Merger>,
    mut report: ResMut<PartMergeReport>,
    mut diagnostics: Option<ResMut<RuntimeDiagnostics>>,
    loose: Query<Entity, Loose>,
    roots: Query<&GlobalTransform>,
    piece_materials: Query<&MeshMaterial3d<StandardMaterial>, With<MergedPiece>>,
    mut assets: ParamSet<(ResMut<Assets<Image>>, ResMut<Assets<StandardMaterial>>)>,
    mut commands: Commands,
) {
    let now = time.elapsed_secs_f64();
    let merger = &mut *merger;

    let mut finished = Vec::new();
    merger.builds.retain_mut(|build| {
        let Some(product) = block_on(poll_once(&mut build.task)) else {
            return true;
        };
        if !build.stale {
            finished.push((std::mem::take(&mut build.key), product));
        }
        false
    });
    for (key, (mesh, first_triangles)) in finished {
        // This system reads the meshes, so a command stores the new one.
        commands.queue(move |world: &mut World| {
            let handle = world.resource_mut::<Assets<Mesh>>().add(mesh);
            let Handle::Strong(strong) = &handle else {
                return;
            };
            let shared = Shared {
                mesh: Arc::downgrade(strong),
                first_triangles,
            };
            let mut merger = world.resource_mut::<Merger>();
            merger.shared.insert(key, shared);
            merger.ready.push(handle);
            merger.next_pass = 0.0;
        });
    }

    if !merger.merges {
        report.set_if_neq(PartMergeReport::default());
        publish(&mut diagnostics, Vec::new());
        return;
    }
    if now < merger.next_pass {
        return;
    }
    merger.next_pass = now + PASS_INTERVAL;

    let most = scene.settings.max_vertices;
    let cell_m = scene.settings.cell_m.max(1.0);
    let mut refused: Vec<(Entity, Reason)> = Vec::new();
    let mut groups: HashMap<GroupKey, Vec<(Entity, Part, usize)>> = HashMap::default();
    let mut unknown = Vec::new();
    for entity in &loose {
        let part = scene
            .part(entity, &merger.motion, now, &mut unknown)
            .and_then(|part| {
                let mesh = scene.meshes.get(part.mesh).ok_or(Reason::Loading)?;
                let vertices = vertex_count(mesh, most)?;
                Ok((part, vertices))
            });
        match part {
            Ok((part, vertices)) => {
                let at = Vec3::from(part.root_from_part.translation);
                let cell = (at / cell_m).round().as_ivec3();
                let key = (part.root, cell, part.style);
                groups
                    .entry(key)
                    .or_default()
                    .push((entity, part, vertices));
            }
            Err(reason) => refused.push((entity, reason)),
        }
    }
    for node in unknown {
        if merger.motion.contains_key(&node) {
            continue;
        }
        let Ok((Some(transform), parent, ..)) = scene.nodes.get(node) else {
            continue;
        };
        let motion = Motion {
            transform: *transform,
            parent: parent.map(ChildOf::parent),
            still_since: now,
            disturbances: 0,
        };
        merger.motion.insert(node, motion);
        commands.entity(node).try_insert(Watched);
    }

    let mut table_grew = false;
    for (group_key, mut parts) in groups {
        let (root, cell, style) = group_key;
        if let [(entity, part, count)] = parts.as_slice() {
            // A part that comes late, or fits again, joins a piece with room for
            // it. The next pass builds that piece anew, with the part.
            let with_room = merger
                .pieces
                .iter()
                .find(|(_, piece)| piece.key == group_key && piece.vertices + count <= most)
                .map(|(piece, _)| *piece);
            let reason = match with_room {
                None => Reason::NoNeighbour,
                Some(piece) => match merger.table.admit(&part.look, &mut assets.p0()) {
                    None => Reason::TableFull,
                    Some((_, grew)) => {
                        table_grew |= grew;
                        merger.release(piece, &mut commands);
                        Reason::Waiting
                    }
                },
            };
            refused.push((*entity, reason));
            continue;
        }
        let center = cell.as_vec3() * cell_m;
        let cell_from_root = Affine3A::from_translation(-center);
        // By content, so that equal objects come to the same mesh.
        let bits = |part: &Part| {
            (cell_from_root * part.root_from_part)
                .to_cols_array()
                .map(f32::to_bits)
        };
        parts.sort_by_cached_key(|(_, part, _)| {
            (bits(part), part.mesh, ColorTable::entry_of(&part.look))
        });
        let mut pending: Vec<(usize, Vec<(Entity, Part)>)> = vec![(0, Vec::new())];
        for (entity, part, count) in parts {
            if pending.last().is_some_and(|(sum, _)| sum + count > most) {
                pending.push((0, Vec::new()));
            }
            let (vertices, parts) = pending.last_mut().expect("starts with one");
            *vertices += count;
            parts.push((entity, part));
        }
        for (vertices, parts) in pending {
            if parts.len() < 2 {
                refused.extend(parts.iter().map(|part| (part.0, Reason::NoNeighbour)));
                continue;
            }
            let mut key: ContentKey = Vec::with_capacity(parts.len());
            for (_, part) in &parts {
                let Some((entry, grew)) = merger.table.admit(&part.look, &mut assets.p0()) else {
                    break;
                };
                table_grew |= grew;
                key.push((part.mesh, bits(part), entry));
            }
            if key.len() < parts.len() {
                refused.extend(parts.iter().map(|part| (part.0, Reason::TableFull)));
                continue;
            }
            let mut look = rest_of(&parts[0].1.look);
            look.no_shadow_cast = !style.casts;
            let images = merger
                .table
                .images
                .as_ref()
                .expect("an entry makes the images");
            look.textures.base_color = Some(images[0].clone());
            look.textures.metallic_roughness = Some(images[1].clone());
            let group = Group {
                key: group_key,
                center,
                look,
                vertices,
                parts,
            };
            let shared = merger.shared.get(&key).and_then(|shared| {
                let mesh = Handle::Strong(shared.mesh.upgrade()?);
                Some((mesh, shared.first_triangles.clone()))
            });
            if let Some((mesh, first_triangles)) = shared {
                let root_transform = roots.get(root).copied().unwrap_or_default();
                merger.spawn(group, mesh, &first_triangles, root_transform, &mut commands);
                continue;
            }
            refused.extend(group.parts.iter().map(|part| (part.0, Reason::Waiting)));
            if merger.builds.len() >= BUILDS_AT_ONCE
                || merger.builds.iter().any(|build| build.key == key)
            {
                continue;
            }
            let sources: Option<Vec<_>> = group
                .parts
                .iter()
                .zip(&key)
                .map(|((_, part), (_, _, entry))| {
                    let mesh = scene.meshes.get(part.mesh)?;
                    geometry(
                        mesh,
                        cell_from_root * part.root_from_part,
                        ColorTable::uv(*entry),
                    )
                })
                .collect();
            if let Some(sources) = sources {
                merger.builds.push(Build {
                    key,
                    task: AsyncComputeTaskPool::get().spawn(async move { merge(sources) }),
                    stale: false,
                });
            }
        }
    }
    // The pieces of this pass hold the mesh from now on.
    merger.ready.clear();
    merger
        .shared
        .retain(|_, shared| shared.mesh.strong_count() > 0);
    if table_grew {
        // A material keeps the picture that its image had when it was prepared.
        let used: HashSet<_> = piece_materials
            .iter()
            .map(|material| material.0.id())
            .collect();
        let mut materials = assets.p1();
        for material in used {
            let _ = materials.get_mut(material);
        }
    }

    let mut separate = BTreeMap::new();
    for (_, reason) in &refused {
        *separate.entry(reason.text()).or_default() += 1;
    }
    // A part may still get a neighbour while others load.
    let complete = !refused
        .iter()
        .any(|(_, reason)| matches!(reason, Reason::Loading | Reason::Waiting));
    if complete {
        publish(&mut diagnostics, scene.refusals(&refused));
    }
    report.set_if_neq(PartMergeReport {
        merged_parts: merger.pieces.values().map(|piece| piece.parts.len()).sum(),
        pieces: merger.pieces.len(),
        meshes: merger.shared.len(),
        separate,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn triangle() -> Mesh {
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 3])
        .with_inserted_indices(Indices::U32(vec![0, 1, 2]))
    }

    struct Bench {
        app: App,
        mesh: Handle<Mesh>,
    }

    impl Bench {
        fn new() -> Self {
            let mut app = App::new();
            app.add_plugins((
                bevy::app::TaskPoolPlugin::default(),
                bevy::asset::AssetPlugin::default(),
                bevy::transform::TransformPlugin,
                bevy::camera::visibility::VisibilityPlugin,
            ))
            .init_asset::<Mesh>()
            .init_asset::<Image>()
            .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
            .init_asset::<StandardMaterial>()
            .init_resource::<RenderProfile>()
            .init_resource::<Time<Real>>();
            build(&mut app);
            let mesh = app
                .world_mut()
                .resource_mut::<Assets<Mesh>>()
                .add(triangle());
            let mut bench = Self { app, mesh };
            bench.pass(0.0);
            bench
        }

        fn pass(&mut self, seconds: f64) {
            self.app
                .world_mut()
                .resource_mut::<Time<Real>>()
                .update_with_duration(Duration::from_secs_f64(seconds));
            self.app.update();
        }

        /// Long enough to merge what rests, with the background work done.
        fn rest(&mut self) {
            for _ in 0..60 {
                self.pass(0.25);
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn object(&mut self, x: f32) -> (Entity, [Entity; 3]) {
            let prim = UsdPrimPath {
                stage_handle: Handle::default(),
                path: "/Object/Part".into(),
            };
            let world = self.app.world_mut();
            // The top of a scene has no place.
            let scene = world.spawn_empty().id();
            let root = world
                .spawn((
                    Transform::from_xyz(x, 0.0, 0.0),
                    Visibility::Inherited,
                    RigidBody::Kinematic,
                    ChildOf(scene),
                ))
                .id();
            let colors = [LinearRgba::RED, LinearRgba::GREEN, LinearRgba::BLUE];
            let mut y = 0.0;
            let parts = colors.map(|color| {
                y += 1.0;
                world
                    .spawn((
                        Mesh3d(self.mesh.clone()),
                        MeshMaterial3d::<StandardMaterial>::default(),
                        PbrLook::matte(color),
                        Transform::from_xyz(0.0, y, 0.0),
                        prim.clone(),
                        ChildOf(root),
                    ))
                    .id()
            });
            (root, parts)
        }

        fn has<C: Component>(&self, entity: Entity) -> bool {
            self.app.world().get::<C>(entity).is_some()
        }

        fn pieces(&mut self) -> Vec<(Entity, Handle<Mesh>, MergedPiece)> {
            let world = self.app.world_mut();
            world
                .query::<(Entity, &Mesh3d, &MergedPiece)>()
                .iter(world)
                .map(|(entity, mesh, piece)| (entity, mesh.0.clone(), piece.clone()))
                .collect()
        }

        fn each_is_drawn_once(&mut self, parts: &[Entity]) {
            let pieces = self.pieces();
            for part in parts {
                let in_pieces = pieces
                    .iter()
                    .filter(|(.., piece)| piece.parts.iter().any(|(_, other)| other == part))
                    .count();
                let alone = usize::from(self.has::<ViewVisibility>(*part));
                assert_eq!(in_pieces + alone, 1, "{part}");
            }
        }
    }

    #[test]
    fn parts_of_every_colour_become_one_piece_that_copies_share() {
        let mut bench = Bench::new();
        let (root, parts) = bench.object(0.0);
        let (_, copies) = bench.object(50.0);
        bench.pass(0.1);
        assert!(bench.pieces().is_empty(), "waits until the parts are still");
        bench.rest();
        let pieces = bench.pieces();
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0].1, pieces[1].1, "one mesh for both objects");
        bench.each_is_drawn_once(&parts);
        bench.each_is_drawn_once(&copies);
        let report = bench.app.world().resource::<PartMergeReport>();
        assert_eq!(
            (report.merged_parts, report.pieces, report.meshes),
            (6, 2, 1)
        );

        // The whole object moves without leaving its piece.
        bench
            .app
            .world_mut()
            .get_mut::<Transform>(root)
            .unwrap()
            .translation
            .x = 7.0;
        bench.pass(0.1);
        assert_eq!(bench.pieces().len(), 2);
    }

    #[test]
    fn a_changed_part_is_drawn_on_its_own_in_the_same_frame() {
        type Change = fn(&mut World, Entity);
        let changes: [(&str, Change); 6] = [
            ("moved", |world, part| {
                world.get_mut::<Transform>(part).unwrap().translation.z = 1.0;
            }),
            ("recoloured", |world, part| {
                world.get_mut::<PbrLook>(part).unwrap().base_color = LinearRgba::WHITE;
            }),
            ("hidden", |world, part| {
                *world.get_mut::<Visibility>(part).unwrap() = Visibility::Hidden;
            }),
            ("highlighted", |world, part| {
                world.entity_mut(part).insert(PbrViewColor::default());
            }),
            ("without a material", |world, part| {
                world
                    .entity_mut(part)
                    .remove::<MeshMaterial3d<StandardMaterial>>();
            }),
            ("with another mesh", |world, part| {
                let mesh = world.resource_mut::<Assets<Mesh>>().add(triangle());
                world.entity_mut(part).insert(Mesh3d(mesh));
            }),
        ];
        for (name, change) in changes {
            let mut bench = Bench::new();
            let (_, parts) = bench.object(0.0);
            bench.rest();
            assert!(!bench.has::<ViewVisibility>(parts[1]), "{name}");
            change(bench.app.world_mut(), parts[1]);
            bench.pass(0.01);
            assert!(bench.pieces().is_empty(), "{name}");
            bench.each_is_drawn_once(&parts);
        }
    }

    #[test]
    fn a_removed_part_or_object_leaves_no_piece() {
        let mut bench = Bench::new();
        let (root, parts) = bench.object(0.0);
        bench.rest();
        bench.app.world_mut().entity_mut(parts[0]).despawn();
        bench.pass(0.01);
        assert!(bench.pieces().is_empty());
        bench.each_is_drawn_once(&parts[1..]);
        bench.rest();
        assert_eq!(bench.pieces().len(), 1, "the others merge again");
        bench.app.world_mut().entity_mut(root).despawn();
        bench.pass(0.01);
        assert!(bench.pieces().is_empty());
        let merger = bench.app.world().resource::<Merger>();
        assert!(merger.below.is_empty() && merger.pieces.is_empty());
    }

    #[test]
    fn the_author_and_the_viewer_decide() {
        let mut bench = Bench::new();
        let (kept, parts) = bench.object(0.0);
        let (eager, _) = bench.object(50.0);
        let world = bench.app.world_mut();
        world.entity_mut(kept).insert(PartMerge::Never);
        world.entity_mut(eager).insert(PartMerge::Together);
        for _ in 0..12 {
            bench.pass(0.1);
            std::thread::sleep(Duration::from_millis(2));
        }
        let pieces = bench.pieces();
        assert_eq!(pieces.len(), 1, "before the parts have rested");
        assert!(
            pieces[0]
                .2
                .parts
                .iter()
                .all(|(_, part)| !parts.contains(part))
        );
        bench.rest();
        assert_eq!(bench.pieces().len(), 1);

        let mut settings = bench.app.world_mut().resource_mut::<PartMergeSettings>();
        settings.enabled = false;
        bench.pass(0.01);
        assert!(bench.pieces().is_empty());
        bench.rest();
        assert!(bench.pieces().is_empty());
        bench.each_is_drawn_once(&parts);
    }

    #[test]
    fn a_recording_draws_every_part_by_itself() {
        let mut bench = Bench::new();
        let (_, parts) = bench.object(0.0);
        bench.app.init_resource::<OfflineImageSampling>();
        bench.rest();
        assert_eq!(bench.pieces().len(), 1);
        let mut sampling = bench.app.world_mut().resource_mut::<OfflineImageSampling>();
        sampling.capture_settings = Some(lunco_render::RendererSettings::default());
        bench.pass(0.01);
        bench.each_is_drawn_once(&parts);
        bench.rest();
        assert!(bench.pieces().is_empty());
        let report = bench.app.world().resource::<PartMergeReport>();
        assert_eq!(*report, PartMergeReport::default());
        // One that people watch while it is made draws the pieces again.
        let mut sampling = bench.app.world_mut().resource_mut::<OfflineImageSampling>();
        sampling.broadcast = true;
        bench.rest();
        assert_eq!(bench.pieces().len(), 1);
    }

    #[test]
    fn parts_that_cannot_join_as_their_author_wishes_are_reported() {
        let findings = |bench: &Bench| {
            bench
                .app
                .world()
                .resource::<RuntimeDiagnostics>()
                .findings
                .clone()
        };
        let mut bench = Bench::new();
        bench.app.init_resource::<RuntimeDiagnostics>();
        let (root, parts) = bench.object(0.0);
        let (_, others) = bench.object(50.0);
        let world = bench.app.world_mut();
        world.entity_mut(root).insert((
            PartMerge::Together,
            UsdPrimPath {
                stage_handle: Handle::default(),
                path: "/Rover".into(),
            },
        ));
        bench.rest();
        assert!(findings(&bench).is_empty(), "every part joined");

        // The second object has the same glass, but nobody asked there.
        for part in [parts[0], others[0]] {
            let mut look = bench.app.world_mut().get_mut::<PbrLook>(part).unwrap();
            look.alpha = SurfaceAlpha::Blend;
        }
        bench.rest();
        let found = findings(&bench);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].subject, "/Rover");
        assert_eq!(found[0].code, "draw-merge-together-refused");
        assert!(found[0].message.contains("1 x is see-through"), "{found:?}");

        let mut look = bench.app.world_mut().get_mut::<PbrLook>(parts[0]).unwrap();
        look.alpha = SurfaceAlpha::Opaque;
        bench.rest();
        assert!(findings(&bench).is_empty(), "repaired");
        bench.each_is_drawn_once(&parts);
        let mut sizes: Vec<_> = bench
            .pieces()
            .iter()
            .map(|piece| piece.2.parts.len())
            .collect();
        sizes.sort_unstable();
        assert_eq!(sizes, [2, 3], "the repaired part joined the piece again");
    }

    #[test]
    fn a_late_part_joins_only_a_piece_with_room() {
        let mut bench = Bench::new();
        let (root, parts) = bench.object(0.0);
        bench.rest();
        // The triangle has three vertices, so three of them fill a piece.
        let mut settings = bench.app.world_mut().resource_mut::<PartMergeSettings>();
        settings.max_vertices = 9;
        bench.rest();
        let full = bench.pieces()[0].0;
        let late = |bench: &mut Bench, root| {
            let part = bench.object(50.0).1[0];
            let world = bench.app.world_mut();
            world.entity_mut(part).insert(ChildOf(root));
            part
        };
        let part = late(&mut bench, root);
        bench.rest();
        assert!(bench.has::<ViewVisibility>(part));
        assert!(bench.has::<MergedPiece>(full), "the full piece stays");

        let mut settings = bench.app.world_mut().resource_mut::<PartMergeSettings>();
        settings.max_vertices = 15;
        bench.rest();
        let another = late(&mut bench, root);
        bench.rest();
        let all = [parts[0], parts[1], parts[2], part, another];
        bench.each_is_drawn_once(&all);
        let pieces = bench.pieces();
        assert!(
            pieces.iter().any(|piece| piece.2.parts.len() == 5),
            "the last part joined the other four"
        );
    }

    #[test]
    fn a_node_that_moves_gets_a_piece_of_its_own() {
        let mut bench = Bench::new();
        let (root, parts) = bench.object(0.0);
        let world = bench.app.world_mut();
        let wheel = world
            .spawn((Transform::default(), Visibility::Inherited, ChildOf(root)))
            .id();
        for part in &parts[1..] {
            world.entity_mut(*part).insert(ChildOf(wheel));
        }
        for _ in 0..80 {
            bench
                .app
                .world_mut()
                .get_mut::<Transform>(wheel)
                .unwrap()
                .rotate_z(0.1);
            bench.pass(0.1);
            std::thread::sleep(Duration::from_millis(1));
        }
        let pieces = bench.pieces();
        assert_eq!(pieces.len(), 1);
        let drawn: Vec<_> = pieces[0].2.parts.iter().map(|(_, part)| *part).collect();
        assert_eq!(drawn.len(), 2);
        assert!(!drawn.contains(&parts[0]));
        let parent = bench.app.world().get::<ChildOf>(pieces[0].0).unwrap();
        assert_eq!(parent.parent(), wheel);
    }

    #[test]
    fn a_node_that_moved_again_stays_apart() {
        let mut bench = Bench::new();
        let (root, parts) = bench.object(0.0);
        let world = bench.app.world_mut();
        let wheel = world
            .spawn((Transform::default(), Visibility::Inherited, ChildOf(root)))
            .id();
        for part in &parts[1..] {
            world.entity_mut(*part).insert(ChildOf(wheel));
        }
        bench.rest();
        // One motion may be an edit; after the second the wheel is on its own.
        for expected in [3, 2] {
            let world = bench.app.world_mut();
            world.get_mut::<Transform>(wheel).unwrap().rotate_z(0.1);
            bench.pass(0.1);
            bench.each_is_drawn_once(&parts);
            bench.rest();
            // A new choice groups everything anew.
            bench
                .app
                .world_mut()
                .resource_mut::<PartMergeSettings>()
                .set_changed();
            bench.rest();
            let pieces = bench.pieces();
            assert_eq!(pieces.len(), 1);
            assert_eq!(pieces[0].2.parts.len(), expected);
        }
    }

    #[test]
    fn merged_vertices_are_where_the_parts_were() {
        let mirrored = Affine3A::from_scale_rotation_translation(
            Vec3::new(-2.0, 1.0, 1.0),
            Quat::from_rotation_y(0.5),
            Vec3::new(3.0, 4.0, 5.0),
        );
        let places = [Affine3A::IDENTITY, mirrored];
        let parts = places
            .iter()
            .map(|place| geometry(&triangle(), *place, [0.25, 0.75]).unwrap())
            .collect();
        let (mesh, first) = merge(parts);
        assert_eq!(first, [0, 1]);
        let positions = vectors(&mesh, Mesh::ATTRIBUTE_POSITION).unwrap();
        let expected = mirrored.transform_point3(Vec3::X);
        assert_eq!(Vec3::from(positions[4]), expected);
        let Some(Indices::U16(indices)) = mesh.indices() else {
            panic!("a small mesh has short indices");
        };
        assert_eq!(indices[..], [0, 1, 2, 3, 4, 5]);
        let normal = Vec3::from(vectors(&mesh, Mesh::ATTRIBUTE_NORMAL).unwrap()[3]);
        let expected = Quat::from_rotation_y(0.5) * Vec3::Z;
        assert!(normal.distance(expected) < 1e-6);
    }

    #[test]
    fn the_table_holds_each_look_once() {
        let mut images = Assets::<Image>::default();
        let mut table = ColorTable::default();
        let look = PbrLook {
            perceptual_roughness: 0.25,
            metallic: 0.5,
            ..PbrLook::matte(LinearRgba::rgb(0.5, 0.25, 0.125))
        };
        assert_eq!(
            table.admit(&PbrLook::default(), &mut images),
            Some((0, true))
        );
        assert_eq!(table.admit(&look, &mut images), Some((1, true)));
        assert_eq!(table.admit(&look, &mut images), Some((1, false)));
        let handles = table.images.as_ref().unwrap();
        let texel = |image: usize| -> [f32; 4] {
            let data = images.get(&handles[image]).unwrap().data.as_ref().unwrap();
            let bits: [u16; 4] = bytemuck::pod_read_unaligned(&data[8..16]);
            bits.map(|bits| half::f16::from_bits(bits).to_f32())
        };
        assert_eq!(texel(0), [0.5, 0.25, 0.125, 1.0]);
        assert_eq!(texel(1), [1.0, 0.25, 0.5, 1.0]);
    }
}
