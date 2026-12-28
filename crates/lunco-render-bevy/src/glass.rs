//! Glass in the pictures of the rasterizer.
//!
//! A material with transmission, which a glTF model can bring, shows what is behind
//! it from a copy of the picture. A camera makes the copy only with
//! [`ScreenSpaceTransmission`], and every lit shader of that camera is then compiled
//! with one texture more. So the cameras of the scene have it while there is such a
//! material, and a scene without glass pays nothing. The path tracer has no such pass.

use bevy::pbr::ScreenSpaceTransmission;
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::solari::pathtracer::Pathtracer;
use lunco_render::{EditorPreviewCamera, SceneCamera, camera::CameraFeedCamera};

/// The materials with transmission.
#[derive(Resource, Default)]
struct GlassMaterials(HashSet<AssetId<StandardMaterial>>);

pub(crate) fn build(app: &mut App) {
    app.init_resource::<GlassMaterials>()
        .add_systems(Update, (find_glass, show_glass).chain());
}

fn find_glass(
    mut events: MessageReader<AssetEvent<StandardMaterial>>,
    materials: Res<Assets<StandardMaterial>>,
    mut glass: ResMut<GlassMaterials>,
) {
    for event in events.read() {
        let (AssetEvent::Added { id }
        | AssetEvent::Modified { id }
        | AssetEvent::Removed { id }
        | AssetEvent::Unused { id }
        | AssetEvent::LoadedWithDependencies { id }) = event;
        if materials
            .get(*id)
            .is_some_and(|material| material.specular_transmission > 0.0)
        {
            glass.0.insert(*id);
        } else if glass.0.contains(id) {
            glass.0.remove(id);
        }
    }
}

type ShowsGlass = (Has<ScreenSpaceTransmission>, Has<Pathtracer>);

fn show_glass(
    glass: Res<GlassMaterials>,
    cameras: Query<
        (Entity, ShowsGlass),
        (
            With<Camera3d>,
            Or<(With<SceneCamera>, With<CameraFeedCamera>)>,
            Without<EditorPreviewCamera>,
        ),
    >,
    mut commands: Commands,
) {
    for (camera, (shows, traced)) in &cameras {
        let wanted = !traced && !glass.0.is_empty();
        if wanted && !shows {
            commands
                .entity(camera)
                .try_insert(ScreenSpaceTransmission::default());
        } else if !wanted && shows {
            commands
                .entity(camera)
                .try_remove::<ScreenSpaceTransmission>();
        }
    }
}
