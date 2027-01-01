//! Meshes without vertices: kept from the renderer and reported with the USD
//! prim that draws them.

use std::collections::HashMap;

use bevy::asset::{AssetEvent, RenderAssetUsages};
use bevy::prelude::*;
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_bevy_stage::UsdRead;
use openusd::sdf::Path as SdfPath;

use crate::TransientUsdCurveView;

/// Whether the renderer would find nothing to draw in `mesh`. `None` when its
/// vertex data has already moved to the render world.
fn has_no_vertices(mesh: &Mesh) -> Option<bool> {
    let mut lengths = mesh
        .try_attributes()
        .ok()?
        .map(|(_, values)| values.len())
        .peekable();
    Some(lengths.peek().is_none() || lengths.any(|length| length == 0))
}

/// Whether a `Mesh` prim whose build gave no mesh states geometry of its own. A
/// prim that authors no topology is a holder for geometry that comes later.
pub fn authors_mesh_topology(reader: &impl UsdRead, path: &SdfPath) -> bool {
    ["points", "faceVertexCounts", "faceVertexIndices"]
        .into_iter()
        .any(|attribute| reader.has_authored_attribute(path, attribute))
}

struct EmptyMesh {
    /// The usage to restore when the owner fills the mesh.
    usage: RenderAssetUsages,
    reported: bool,
}

/// Meshes that arrived without vertices and wait for their owner to fill them.
#[derive(Resource, Default)]
pub struct EmptyMeshes(HashMap<AssetId<Mesh>, EmptyMesh>);

/// Keep a mesh that arrives without vertices out of render extraction until it
/// has some. Runs between the asset events of a frame and its extraction.
///
/// A mesh the renderer already holds is left alone, so emptying it still
/// retires its GPU copy.
pub fn withhold_empty_meshes(
    mut events: MessageReader<AssetEvent<Mesh>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut empty: ResMut<EmptyMeshes>,
) {
    for event in events.read() {
        let (id, added) = match event {
            AssetEvent::Added { id } => (*id, true),
            AssetEvent::Modified { id } => (*id, false),
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                // Most meshes that go away were never held, and a write here
                // makes the report look at every object.
                if empty.0.contains_key(id) {
                    empty.0.remove(id);
                }
                continue;
            }
            AssetEvent::LoadedWithDependencies { .. } => continue,
        };
        let Some(mesh) = meshes.get(id) else {
            continue;
        };
        let usage = mesh.asset_usage;
        let draws = usage.contains(RenderAssetUsages::RENDER_WORLD);
        match has_no_vertices(mesh) {
            Some(true) if draws && (added || empty.0.contains_key(&id)) => {
                debug!("[usd-bevy-mesh] mesh {id:?} has no vertices yet; kept from the renderer");
                empty
                    .0
                    .entry(id)
                    .or_insert(EmptyMesh {
                        usage,
                        reported: false,
                    })
                    .usage = usage;
                if let Some(mesh) = meshes.get_mut_untracked(id) {
                    mesh.asset_usage = RenderAssetUsages::MAIN_WORLD;
                }
            }
            Some(false) if empty.0.contains_key(&id) => {
                if let Some(held) = empty.0.remove(&id)
                    && !draws
                    && let Some(mesh) = meshes.get_mut_untracked(id)
                {
                    mesh.asset_usage = held.usage;
                }
            }
            _ => {}
        }
    }
}

/// Name the USD prim that draws each withheld mesh, once per mesh. A new
/// withheld mesh is looked up in every object, and an object that got another
/// mesh is looked up alone.
///
/// A curve whose live view is supplied at runtime is empty until its owner
/// fills it, and an object outside every USD prim has no authored source: both
/// are left unreported.
pub fn report_empty_meshes(
    mut empty: ResMut<EmptyMeshes>,
    changed: Query<(Entity, &Mesh3d), (Changed<Mesh3d>, Without<TransientUsdCurveView>)>,
    drawn: Query<(Entity, &Mesh3d), Without<TransientUsdCurveView>>,
    prims: Query<&UsdPrimPath>,
    parents: Query<&ChildOf>,
    names: Query<&Name>,
) {
    if empty.0.values().all(|mesh| mesh.reported) {
        return;
    }
    let all_objects = empty.is_changed().then(|| drawn.iter());
    let changed_objects = all_objects.is_none().then(|| changed.iter());
    let mut found = HashMap::<AssetId<Mesh>, Vec<String>>::new();
    for (entity, mesh) in all_objects
        .into_iter()
        .flatten()
        .chain(changed_objects.into_iter().flatten())
    {
        if empty.0.get(&mesh.0.id()).is_none_or(|mesh| mesh.reported) {
            continue;
        }
        let Some(prim) = std::iter::once(entity)
            .chain(parents.iter_ancestors(entity))
            .find_map(|owner| prims.get(owner).ok().map(|prim| (owner, prim)))
        else {
            continue;
        };
        let label = match (prim, names.get(entity)) {
            ((owner, prim), Ok(name)) if owner != entity => {
                format!("{} (object `{name}` below it)", prim.path)
            }
            ((_, prim), _) => prim.path.clone(),
        };
        found.entry(mesh.0.id()).or_default().push(label);
    }
    let mut reports = Vec::new();
    for (id, mut labels) in found {
        if let Some(mesh) = empty.0.get_mut(&id) {
            mesh.reported = true;
        }
        labels.sort();
        reports.push(labels);
    }
    reports.sort();
    for labels in reports {
        warn!("[usd-bevy-mesh] {}", empty_mesh_message(&labels));
    }
}

fn empty_mesh_message(labels: &[String]) -> String {
    let others = match labels.len() {
        0 | 1 => String::new(),
        count => format!(" and {} more that share its mesh", count - 1),
    };
    format!(
        "{}{others}: the mesh has no vertices, so nothing is drawn; author its geometry or remove it",
        labels.first().map_or("", String::as_str)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::AssetEventSystems;

    fn blank() -> Mesh {
        Mesh::new(
            bevy_mesh::PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_resource::<EmptyMeshes>()
            .add_systems(
                PostUpdate,
                (withhold_empty_meshes, report_empty_meshes)
                    .chain()
                    .after(AssetEventSystems),
            );
        app
    }

    fn add(app: &mut App, mesh: Mesh) -> Handle<Mesh> {
        app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh)
    }

    fn renders(app: &App, handle: &Handle<Mesh>) -> bool {
        app.world()
            .resource::<Assets<Mesh>>()
            .get(handle)
            .unwrap()
            .asset_usage
            .contains(RenderAssetUsages::RENDER_WORLD)
    }

    fn reported(app: &App, handle: &Handle<Mesh>) -> Option<bool> {
        app.world()
            .resource::<EmptyMeshes>()
            .0
            .get(&handle.id())
            .map(|mesh| mesh.reported)
    }

    fn prim(path: &str) -> UsdPrimPath {
        UsdPrimPath {
            stage_handle: Handle::default(),
            path: path.into(),
        }
    }

    #[test]
    fn a_mesh_is_empty_without_attributes_or_with_an_empty_one() {
        assert_eq!(has_no_vertices(&blank()), Some(true));
        let zero =
            blank().with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, Vec::<[f32; 3]>::new());
        assert_eq!(has_no_vertices(&zero), Some(true));
        assert_eq!(
            has_no_vertices(&Mesh::from(Cuboid::new(1.0, 1.0, 1.0))),
            Some(false)
        );
    }

    #[test]
    fn an_empty_mesh_below_a_prim_is_withheld_and_reported() {
        let mut app = app();
        let empty = add(&mut app, blank());
        let solid = add(&mut app, Mesh::from(Cuboid::new(1.0, 1.0, 1.0)));
        let owner = app.world_mut().spawn(prim("/Lander/Visual")).id();
        app.world_mut()
            .spawn((Mesh3d(empty.clone()), ChildOf(owner)));
        app.world_mut()
            .spawn((prim("/Lander/Box"), Mesh3d(solid.clone())));
        app.update();
        assert!(!renders(&app, &empty));
        assert_eq!(reported(&app, &empty), Some(true));
        assert!(renders(&app, &solid));
        assert_eq!(reported(&app, &solid), None);
    }

    #[test]
    fn a_mesh_filled_later_draws_and_is_not_reported() {
        let mut app = app();
        let curve = add(&mut app, blank());
        let loose = add(&mut app, blank());
        app.world_mut().spawn((
            prim("/Route/Curve"),
            Mesh3d(curve.clone()),
            TransientUsdCurveView,
        ));
        app.world_mut().spawn(Mesh3d(loose.clone()));
        app.update();
        for handle in [&curve, &loose] {
            assert!(!renders(&app, handle));
            assert_eq!(reported(&app, handle), Some(false));
        }
        let positions = vec![[0.0f32; 3]; 3];
        {
            let mut meshes = app.world_mut().resource_mut::<Assets<Mesh>>();
            *meshes.get_mut(&curve).unwrap() = Mesh::from(Cuboid::new(1.0, 1.0, 1.0));
            meshes
                .get_mut(&loose)
                .unwrap()
                .insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
        }
        app.update();
        for handle in [&curve, &loose] {
            assert!(renders(&app, handle));
            assert_eq!(reported(&app, handle), None);
        }
    }

    #[test]
    fn the_message_names_the_prim_and_counts_the_sharers() {
        let labels = ["/A".to_owned(), "/B".to_owned(), "/C".to_owned()];
        assert!(empty_mesh_message(&labels[..1]).starts_with("/A: the mesh has no vertices"));
        assert!(empty_mesh_message(&labels).starts_with("/A and 2 more that share its mesh:"));
    }
}
