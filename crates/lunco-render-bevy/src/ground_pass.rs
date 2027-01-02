//! Shades the ground once per pixel.
//!
//! The triangles of ground tiles are a pixel or two wide. A GPU shades each of
//! them in blocks of 2 x 2 pixels, so most of that work is thrown away. Here the
//! tiles only record in the deferred prepass which place a pixel shows
//! (`shaders/ground_record.wesl`), and one draw that covers the view shades it
//! (`shaders/ground_pass.wesl`), with the shader of the tiles.
//!
//! A surface takes part when its fragment shader declares [`SHADE_ONCE`] and its
//! vertex shader follows the distance. Tiles that look the same, apart from what
//! only their vertex shader reads, are one *ground*. Each ground has a number,
//! which its tiles record (`MeshTag`), and one [`GroundShade`].
//!
//! Where the graphics device cannot do this, or a scene has more than [`GROUNDS`]
//! grounds, the tiles draw as any other surface. The picture is the same.

use bevy::asset::AssetEventSystems;
use bevy::camera::visibility::{NoFrustumCulling, RenderLayers, VisibilitySystems};
use bevy::core_pipeline::{
    core_3d::DEPTH_PREPASS_TEXTURE_SUPPORTED, deferred::DEFERRED_PREPASS_FORMAT,
};
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::light::NotShadowCaster;
use bevy::mesh::{MeshTag, PrimitiveTopology};
use bevy::pbr::MeshMaterial3d;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::render_resource::{TextureUsages, WgpuFeatures};
use bevy::render::renderer::{RenderAdapter, RenderDevice};
use bevy::shader::Shader;
use big_space::prelude::CellCoord;

use crate::ShaderMaterial;
use crate::shader_material::GroundPass;

/// Declared by a fragment shader that shades recorded ground when `GROUND_RESOLVE`
/// is defined.
pub(crate) const SHADE_ONCE: &str = "lunco.ground.shade-once.v1";

/// The numbers that fit in a record. 0 is no ground.
const GROUNDS: usize = 15;

/// Parameters that only the vertex shader of a tile reads.
const VERTEX_ONLY: [&str; 4] = ["morph_start", "morph_end", "morph_floor", "stitch_edges"];

/// Draws the shading of one ground in every view that shows a tile of it.
#[derive(Component)]
pub(crate) struct GroundShade;

/// Decides which ground is recorded and shaded in this frame.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GroundPassSystems;

#[derive(Resource)]
struct GroundAssets {
    record: Handle<Shader>,
    shade: Handle<Shader>,
    mesh: Handle<Mesh>,
}

/// The sample counts that a view can have here, as bits: 1, 2 and 4.
#[derive(Resource, Default)]
struct GroundSupport(u32);

/// What surfaces draw with a material, kept by the changes of their material.
#[derive(Resource, Default)]
struct Surfaces {
    of_material: HashMap<AssetId<ShaderMaterial>, EntityHashSet>,
    material: EntityHashMap<AssetId<ShaderMaterial>>,
    changed: bool,
}

impl Surfaces {
    fn remove(&mut self, entity: Entity) {
        let Some(material) = self.material.remove(&entity) else {
            return;
        };
        self.changed = true;
        if let Some(surfaces) = self.of_material.get_mut(&material) {
            surfaces.remove(&entity);
            if surfaces.is_empty() {
                self.of_material.remove(&material);
            }
        }
    }
}

/// Tiles of one ground share a material, a parent and a rotation.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TileKind {
    material: AssetId<ShaderMaterial>,
    parent: Option<Entity>,
    rotation: [u32; 4],
}

struct Ground {
    kinds: Vec<TileKind>,
    shade: Entity,
    material: Handle<ShaderMaterial>,
    layers: RenderLayers,
}

/// The grounds by number, less one.
#[derive(Resource, Default)]
struct Grounds {
    grounds: [Option<Ground>; GROUNDS],
    materials: HashSet<AssetId<ShaderMaterial>>,
}

pub(crate) fn build(app: &mut App) {
    if !DEPTH_PREPASS_TEXTURE_SUPPORTED {
        return;
    }
    app.init_resource::<Surfaces>()
        .init_resource::<Grounds>()
        .init_resource::<GroundSupport>()
        .add_observer(
            |event: On<Insert<MeshMaterial3d<ShaderMaterial>>>,
             materials: Query<&MeshMaterial3d<ShaderMaterial>>,
             mut surfaces: ResMut<Surfaces>| {
                let Ok(material) = materials.get(event.entity) else {
                    return;
                };
                surfaces.remove(event.entity);
                surfaces.material.insert(event.entity, material.id());
                surfaces
                    .of_material
                    .entry(material.id())
                    .or_default()
                    .insert(event.entity);
                surfaces.changed = true;
            },
        )
        .add_observer(
            |event: On<Remove<MeshMaterial3d<ShaderMaterial>>>, mut surfaces: ResMut<Surfaces>| {
                surfaces.remove(event.entity)
            },
        )
        .add_systems(Startup, prepare)
        .add_systems(
            PostUpdate,
            update
                .in_set(GroundPassSystems)
                .run_if(resource_exists::<GroundAssets>)
                .after(lunco_render::LookRebind)
                .before(AssetEventSystems)
                .before(TransformSystems::Propagate)
                .before(VisibilitySystems::CalculateBounds),
        )
        .add_systems(
            PostUpdate,
            follow_tiles
                .run_if(resource_exists::<GroundAssets>)
                .after(GroundPassSystems)
                .after(crate::horizon_shade::wire_terrain_materials)
                .before(AssetEventSystems),
        );
}

fn prepare(
    adapter: Option<Res<RenderAdapter>>,
    device: Option<Res<RenderDevice>>,
    assets: Option<Res<AssetServer>>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    mut support: ResMut<GroundSupport>,
    mut commands: Commands,
) {
    let (Some(assets), Some(mut meshes)) = (assets, meshes) else {
        return;
    };
    if let (Some(adapter), Some(device)) = (adapter, device) {
        support.0 = 1;
        let format = adapter.get_texture_format_features(DEFERRED_PREPASS_FORMAT);
        // Without this feature a device only has what every device has: one sample.
        if device
            .features()
            .contains(WgpuFeatures::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
            && format
                .allowed_usages
                .contains(TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING)
        {
            for samples in [2, 4] {
                if format.flags.sample_count_supported(samples) {
                    support.0 |= samples;
                }
            }
        }
    }
    commands.insert_resource(GroundAssets {
        record: assets.load("lunco://shaders/ground_record.wesl"),
        shade: assets.load("lunco://shaders/ground_pass.wesl"),
        mesh: meshes.add(view_triangles()),
    });
}

/// A triangle for each sample of a pixel. Two corners of each are the same, so that
/// no stage but the vertex stage of `ground_pass.wesl` draws any of it, and they are
/// so far away that every camera is inside of the bounds.
fn view_triangles() -> Mesh {
    const FAR: f32 = 1.0e6;
    let sample = |sample: usize| [[sample as f32, 1.0, 0.0]; 3];
    Mesh::new(
        PrimitiveTopology::TriangleList,
        bevy::asset::RenderAssetUsages::default(),
    )
    .with_inserted_attribute(
        Mesh::ATTRIBUTE_POSITION,
        [[-FAR; 3], [FAR; 3], [FAR; 3]].repeat(4),
    )
    .with_inserted_attribute(
        Mesh::ATTRIBUTE_NORMAL,
        (0..4).flat_map(sample).collect::<Vec<_>>(),
    )
    .with_inserted_attribute(
        Mesh::ATTRIBUTE_UV_0,
        [[0.0, 0.0], [2.0, 0.0], [0.0, 2.0]].repeat(4),
    )
}

fn can_record(material: &ShaderMaterial) -> bool {
    material.vertex_lod_morph
        && material.alpha_mode == AlphaMode::Opaque
        && !material.double_sided
        && material.schema.capabilities.contains(SHADE_ONCE)
}

/// Whether two materials shade a place on the ground the same.
fn shade_the_same(a: &ShaderMaterial, b: &ShaderMaterial) -> bool {
    let images = |m: &ShaderMaterial| {
        [
            &m.height_map,
            &m.albedo_map,
            &m.mineral_map,
            &m.surface_map,
            &m.normal_map,
            &m.shadow_cache,
            &m.continuation_albedo_map,
            &m.continuation_surface_map,
            &m.surface_annotations,
            &m.detail_albedo_map,
            &m.detail_normal_map,
            &m.detail_surface_map,
            &m.displacement_map,
            &m.regional_albedo_map,
            &m.terrain_relief_map,
        ]
        .map(|image| image.as_ref().map(Handle::id))
    };
    a.shader == b.shader && images(a) == images(b) && shading_block(a) == shading_block(b)
}

fn same_ground(materials: &Assets<ShaderMaterial>, a: &TileKind, b: &TileKind) -> bool {
    a.parent == b.parent
        && a.rotation == b.rotation
        && (a.material == b.material
            || materials
                .get(a.material)
                .zip(materials.get(b.material))
                .is_some_and(|(a, b)| shade_the_same(a, b)))
}

/// The parameters without those that only the vertex shader reads.
fn shading_block(material: &ShaderMaterial) -> [Vec4; lunco_materials::dyn_params::BLOCK_VEC4S] {
    let mut block = material.raw;
    for field in VERTEX_ONLY
        .iter()
        .filter_map(|name| material.schema.field(name))
    {
        let first = field.offset / 4;
        for number in first..first + field.ty.size() / 4 {
            if let Some(row) = block.get_mut(number / 4) {
                row[number % 4] = 0.0;
            }
        }
    }
    block
}

fn shading(tile: &ShaderMaterial, shader: &Handle<Shader>) -> ShaderMaterial {
    ShaderMaterial {
        ground: GroundPass::Shade(shader.clone()),
        vertex_shader: None,
        vertex_lod_morph: false,
        ..tile.clone()
    }
}

type Tiles<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        Option<&'static CellCoord>,
        Option<&'static ChildOf>,
        Option<&'static RenderLayers>,
        Option<&'static MeshTag>,
    ),
    (With<Mesh3d>, Without<GroundShade>),
>;

fn update(
    assets: Res<GroundAssets>,
    support: Res<GroundSupport>,
    cameras: Query<&Msaa, With<Camera3d>>,
    tiles: Tiles,
    mut surfaces: ResMut<Surfaces>,
    mut known: ResMut<Grounds>,
    mut materials: ResMut<Assets<ShaderMaterial>>,
    mut commands: Commands,
) {
    let known = &mut *known;
    let supported = support.0 != 0
        && cameras
            .iter()
            .all(|samples| support.0 & samples.samples() != 0);
    let recording: HashSet<_> = surfaces
        .of_material
        .keys()
        .copied()
        .filter(|id| supported && materials.get(*id).is_some_and(can_record))
        .collect();
    // Tiles get new values at different times. Grounds split while they differ and join again after.
    let firsts: Vec<_> = known
        .grounds
        .iter()
        .flatten()
        .map(|ground| ground.kinds[0])
        .collect();
    let split = known.grounds.iter().flatten().any(|ground| {
        ground
            .kinds
            .iter()
            .any(|kind| !same_ground(&materials, kind, &ground.kinds[0]))
    });
    let joined = firsts.iter().enumerate().any(|(number, first)| {
        firsts[..number]
            .iter()
            .any(|other| same_ground(&materials, first, other))
    });
    if surfaces.changed || split || joined || recording != known.materials {
        surfaces.changed = false;
        regroup(
            &assets,
            &surfaces,
            &tiles,
            known,
            recording,
            &mut materials,
            &mut commands,
        );
    }
}

/// The shading has the values that its tiles got in this frame, such as the Sun's direction.
fn follow_tiles(
    assets: Res<GroundAssets>,
    known: Res<Grounds>,
    mut materials: ResMut<Assets<ShaderMaterial>>,
) {
    for ground in known.grounds.iter().flatten() {
        let Some(tile) = materials.get(ground.kinds[0].material) else {
            continue;
        };
        if materials
            .get(&ground.material)
            .is_some_and(|shade| !shade_the_same(tile, shade))
        {
            let wanted = shading(tile, &assets.shade);
            if let Some(mut shade) = materials.get_mut(&ground.material) {
                *shade = wanted;
            }
        }
    }
}

/// Gives each tile the number of its ground. A ground keeps its number while it has tiles.
fn regroup(
    assets: &GroundAssets,
    surfaces: &Surfaces,
    tiles: &Tiles,
    known: &mut Grounds,
    recording: HashSet<AssetId<ShaderMaterial>>,
    materials: &mut Assets<ShaderMaterial>,
    commands: &mut Commands,
) {
    let mut kinds: HashMap<TileKind, Vec<Entity>> = HashMap::new();
    for material in &recording {
        for &entity in surfaces.of_material.get(material).into_iter().flatten() {
            if let Ok((transform, _, parent, ..)) = tiles.get(entity) {
                let kind = TileKind {
                    material: *material,
                    parent: parent.map(ChildOf::parent),
                    rotation: transform.rotation.to_array().map(f32::to_bits),
                };
                kinds.entry(kind).or_default().push(entity);
            }
        }
    }
    let same_ground = |a: &TileKind, b: &TileKind| same_ground(materials, a, b);
    let mut members: [Vec<TileKind>; GROUNDS] = Default::default();
    for (number, ground) in known.grounds.iter().enumerate() {
        for kind in ground.iter().flat_map(|ground| &ground.kinds) {
            if !kinds.contains_key(kind) {
                continue;
            }
            let joins = members[..=number]
                .iter()
                .position(|kinds| kinds.first().is_some_and(|first| same_ground(first, kind)));
            if let Some(number) = joins.or(members[number].is_empty().then_some(number)) {
                members[number].push(*kind);
            }
        }
    }
    let placed: HashSet<TileKind> = members.iter().flatten().copied().collect();
    let mut left: Vec<_> = kinds
        .iter()
        .filter(|(kind, _)| !placed.contains(*kind))
        .map(|(kind, tiles)| (tiles.iter().min().copied(), *kind))
        .collect();
    left.sort_unstable_by_key(|(tile, _)| *tile);
    let mut refused = HashSet::new();
    for (_, kind) in left {
        let number = members
            .iter()
            .position(|kinds| kinds.first().is_some_and(|first| same_ground(first, &kind)))
            .or_else(|| members.iter().position(Vec::is_empty));
        match number {
            Some(number) => members[number].push(kind),
            None => {
                refused.insert(kind.material);
            }
        }
    }
    // A material records or it does not, for all its tiles.
    for kinds in &mut members {
        kinds.retain(|kind| !refused.contains(&kind.material));
    }

    for material in surfaces.of_material.keys() {
        let record = recording.contains(material) && !refused.contains(material);
        let Some(current) = materials.get(*material).map(|material| &material.ground) else {
            continue;
        };
        if record != matches!(current, GroundPass::Record(_))
            && !matches!(current, GroundPass::Shade(_))
            && let Some(mut material) = materials.get_mut(*material)
        {
            material.ground = if record {
                GroundPass::Record(assets.record.clone())
            } else {
                GroundPass::None
            };
        }
    }

    for (number, members) in members.into_iter().enumerate() {
        let tag = number as u32 + 1;
        let slot = &mut known.grounds[number];
        let Some(&first) = members.first() else {
            if let Some(ground) = slot.take() {
                commands.entity(ground.shade).try_despawn();
            }
            continue;
        };
        let mut layers = RenderLayers::none();
        for &tile in members.iter().filter_map(|kind| kinds.get(kind)).flatten() {
            let Ok((.., own_layers, own_tag)) = tiles.get(tile) else {
                continue;
            };
            layers = layers.union(own_layers.unwrap_or_default());
            if own_tag.is_none_or(|own| own.value != tag) {
                commands.entity(tile).try_insert(MeshTag::new(tag));
            }
        }
        // Only the parent and the rotation of its place matter, so it stays when its first tile goes.
        if let Some(ground) = slot.as_mut()
            && ground.kinds[0].parent == first.parent
            && ground.kinds[0].rotation == first.rotation
        {
            ground.kinds = members;
            if ground.layers != layers {
                ground.layers = layers.clone();
                commands.entity(ground.shade).try_insert(layers);
            }
            continue;
        }
        if let Some(ground) = slot.take() {
            commands.entity(ground.shade).try_despawn();
        }
        let place = kinds[&first].first().and_then(|tile| tiles.get(*tile).ok());
        let (Some((transform, cell, ..)), Some(look)) = (
            place,
            materials
                .get(first.material)
                .map(|tile| shading(tile, &assets.shade)),
        ) else {
            continue;
        };
        let material = materials.add(look);
        let mut shade = commands.spawn((
            GroundShade,
            MeshTag::new(tag),
            Mesh3d(assets.mesh.clone()),
            MeshMaterial3d(material.clone()),
            layers.clone(),
            *transform,
            NoFrustumCulling,
            NotShadowCaster,
            lunco_core::SceneOwned,
            lunco_core::SystemManaged,
            Name::new("Ground shading"),
        ));
        if let Some(cell) = cell {
            shade.insert(*cell);
        }
        if let Some(parent) = first.parent {
            shade.insert(ChildOf(parent));
        }
        *slot = Some(Ground {
            kinds: members,
            shade: shade.id(),
            material,
            layers,
        });
    }
    known.materials = recording;
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_materials::{ParamSchema, ParamValue};

    const SOURCE: &str = "//!@capability lunco.ground.shade-once.v1
struct Material {
    sun: vec4<f32>,
    morph_start: f32,
    stitch_edges: vec4<f32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;
@fragment fn fragment() -> @location(0) vec4<f32> { return mat.sun; }";

    fn app(samples: u32) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<ShaderMaterial>();
        build(&mut app);
        app.insert_resource(GroundSupport(samples))
            .insert_resource(GroundAssets {
                record: default(),
                shade: default(),
                mesh: default(),
            });
        app
    }

    fn material(app: &mut App, sun: f32, morph: f32) -> Handle<ShaderMaterial> {
        let mut material = ShaderMaterial {
            schema: std::sync::Arc::new(ParamSchema::parse(SOURCE).expect("a schema")),
            vertex_lod_morph: true,
            ..default()
        };
        material.set("sun", ParamValue::Vec4([sun; 4]));
        material.set("morph_start", ParamValue::F32(morph));
        material.set("stitch_edges", ParamValue::Vec4([morph; 4]));
        app.world_mut()
            .resource_mut::<Assets<ShaderMaterial>>()
            .add(material)
    }

    fn tile(app: &mut App, material: &Handle<ShaderMaterial>, layer: usize) -> Entity {
        app.world_mut()
            .spawn((
                Mesh3d::default(),
                MeshMaterial3d(material.clone()),
                Transform::default(),
                RenderLayers::layer(layer),
            ))
            .id()
    }

    fn tag(app: &App, tile: Entity) -> u32 {
        app.world().get::<MeshTag>(tile).map_or(0, |tag| tag.value)
    }

    fn shades(app: &mut App) -> Vec<(u32, RenderLayers, Vec4)> {
        let found: Vec<_> = app
            .world_mut()
            .query_filtered::<(&MeshTag, &RenderLayers, &MeshMaterial3d<ShaderMaterial>), With<GroundShade>>()
            .iter(app.world())
            .map(|(tag, layers, material)| (tag.value, layers.clone(), material.id()))
            .collect();
        let materials = app.world().resource::<Assets<ShaderMaterial>>();
        let mut shades: Vec<_> = found
            .into_iter()
            .map(|(tag, layers, id)| (tag, layers, materials.get(id).unwrap().raw[0]))
            .collect();
        shades.sort_by_key(|shade| shade.0);
        shades
    }

    #[test]
    fn tiles_that_shade_the_same_are_one_ground() {
        let mut app = app(1);
        let near = material(&mut app, 1.0, 10.0);
        let far = material(&mut app, 1.0, 20.0);
        let other = material(&mut app, 2.0, 10.0);
        let tiles = [
            tile(&mut app, &near, 3),
            tile(&mut app, &far, 4),
            tile(&mut app, &other, 3),
        ];
        app.update();
        let [first, same, second] = tiles.map(|tile| tag(&app, tile));
        assert_eq!(first, same);
        let mut expected = [
            (first, RenderLayers::from_layers(&[3, 4]), Vec4::ONE),
            (second, RenderLayers::layer(3), Vec4::splat(2.0)),
        ];
        expected.sort_by_key(|shade| shade.0);
        assert_eq!(expected.each_ref().map(|shade| shade.0), [1, 2]);
        assert_eq!(shades(&mut app), expected);

        // The other ground keeps its number and its shade follows its tiles.
        app.world_mut().despawn(tiles[0]);
        app.world_mut().despawn(tiles[1]);
        app.world_mut()
            .resource_mut::<Assets<ShaderMaterial>>()
            .get_mut(&other)
            .unwrap()
            .set("sun", ParamValue::Vec4([5.0; 4]));
        app.update();
        assert_eq!(tag(&app, tiles[2]), second);
        assert_eq!(
            shades(&mut app),
            [(second, RenderLayers::layer(3), Vec4::splat(5.0))]
        );
        app.world_mut().despawn(tiles[2]);
        app.update();
        assert!(shades(&mut app).is_empty());
    }

    #[test]
    fn a_ground_is_split_only_while_its_tiles_shade_differently() {
        let mut app = app(1);
        let near = material(&mut app, 1.0, 10.0);
        let far = material(&mut app, 1.0, 20.0);
        let tiles = [tile(&mut app, &near, 0), tile(&mut app, &far, 0)];
        app.update();
        assert_eq!(shades(&mut app).len(), 1);
        app.world_mut()
            .resource_mut::<Assets<ShaderMaterial>>()
            .get_mut(&far)
            .unwrap()
            .set("sun", ParamValue::Vec4([3.0; 4]));
        app.update();
        assert_eq!(shades(&mut app).len(), 2);
        assert_ne!(tag(&app, tiles[0]), tag(&app, tiles[1]));
        app.world_mut()
            .resource_mut::<Assets<ShaderMaterial>>()
            .get_mut(&near)
            .unwrap()
            .set("sun", ParamValue::Vec4([3.0; 4]));
        app.update();
        assert_eq!(shades(&mut app).len(), 1);
        assert_eq!(tag(&app, tiles[0]), tag(&app, tiles[1]));
    }

    #[test]
    fn a_ground_without_a_number_draws_as_any_surface() {
        let mut app = app(1);
        let looks: Vec<_> = (0..GROUNDS + 1)
            .map(|sun| material(&mut app, sun as f32, 1.0))
            .collect();
        for look in &looks {
            tile(&mut app, look, 0);
        }
        app.update();
        assert_eq!(shades(&mut app).len(), GROUNDS);
        let materials = app.world().resource::<Assets<ShaderMaterial>>();
        let forward = looks
            .iter()
            .filter(|look| materials.get(*look).unwrap().ground == GroundPass::None);
        assert_eq!(forward.count(), 1);
    }

    #[test]
    fn tiles_draw_as_any_surface_where_a_view_has_samples_the_device_cannot_record() {
        let mut app = app(1);
        let look = material(&mut app, 1.0, 1.0);
        tile(&mut app, &look, 0);
        app.update();
        assert_eq!(shades(&mut app).len(), 1);
        app.world_mut().spawn((Camera3d::default(), Msaa::Sample2));
        app.update();
        assert!(shades(&mut app).is_empty());
        let materials = app.world().resource::<Assets<ShaderMaterial>>();
        assert_eq!(materials.get(&look).unwrap().ground, GroundPass::None);
    }
}
