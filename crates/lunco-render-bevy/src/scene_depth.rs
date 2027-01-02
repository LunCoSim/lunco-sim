//! Native opaque-depth lifetime for the volumes of a scene.
//!
//! Look/material/camera topology invalidates this owner. A drawn volume
//! enables Bevy's existing prepass on 3D views, including previews.
//! Only automatically supplied components are retired with the last consumer.
//! Ground that is shaded once per pixel (`ground_pass`) also needs the deferred
//! prepass, in the views that show it.
//! WebGL cannot copy the depth that a prepass draws, so in a page a volume does
//! without it (`shaders/volume_resolution.wesl`).

use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::{
    core_3d::DEPTH_PREPASS_TEXTURE_SUPPORTED,
    prepass::{DeferredPrepass, DepthPrepass, MultisampledDeferredPrepass},
};
use bevy::pbr::MeshMaterial3d;
use bevy::prelude::*;
use lunco_materials::ShaderLook;

use crate::ShaderMaterial;
use crate::ground_pass::GroundShade;

#[derive(Resource, Default)]
struct SceneDepthInvalidation;

#[derive(Component)]
struct AutomaticSceneDepth;

/// The deferred prepass of this view is here for the ground.
#[derive(Component)]
struct GroundView;

fn added<T: Component>(_event: On<Add<T>>, mut invalidation: ResMut<SceneDepthInvalidation>) {
    invalidation.set_changed();
}

fn inserted<T: Component>(_event: On<Insert<T>>, mut invalidation: ResMut<SceneDepthInvalidation>) {
    invalidation.set_changed();
}

fn removed<T: Component>(_event: On<Remove<T>>, mut invalidation: ResMut<SceneDepthInvalidation>) {
    invalidation.set_changed();
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<SceneDepthInvalidation>()
        .add_observer(inserted::<ShaderLook>)
        .add_observer(removed::<ShaderLook>)
        // Rebinding the same material's live parameters is not topology.
        .add_observer(added::<MeshMaterial3d<ShaderMaterial>>)
        .add_observer(removed::<MeshMaterial3d<ShaderMaterial>>)
        .add_observer(added::<Mesh3d>)
        .add_observer(removed::<Mesh3d>)
        .add_observer(added::<Camera3d>)
        .add_observer(removed::<Camera3d>)
        .add_observer(inserted::<GroundShade>)
        .add_observer(removed::<GroundShade>)
        .add_observer(inserted::<RenderLayers>)
        .add_observer(added::<DepthPrepass>)
        .add_observer(removed::<DepthPrepass>)
        .add_observer(inserted::<lunco_render::camera_image::CameraImageEffects>)
        .add_observer(removed::<lunco_render::camera_image::CameraImageEffects>)
        .add_systems(
            PostUpdate,
            // A view needs its record in the first frame that shades it.
            reconcile
                .run_if(resource_changed::<SceneDepthInvalidation>)
                .after(crate::ground_pass::GroundPassSystems),
        );
}

type GroundPrepass = (DeferredPrepass, MultisampledDeferredPrepass, GroundView);

fn reconcile(
    consumers: Query<&ShaderLook, (With<Mesh3d>, With<MeshMaterial3d<ShaderMaterial>>)>,
    grounds: Query<Option<&RenderLayers>, With<GroundShade>>,
    cameras: Query<
        (
            Entity,
            Option<&RenderLayers>,
            Has<GroundView>,
            Has<DepthPrepass>,
            Has<AutomaticSceneDepth>,
            Option<&lunco_render::camera_image::CameraImageEffects>,
        ),
        With<Camera3d>,
    >,
    retired_cameras: Query<
        Entity,
        (
            Or<(With<AutomaticSceneDepth>, With<GroundView>)>,
            Without<Camera3d>,
        ),
    >,
    mut commands: Commands,
) {
    let required = DEPTH_PREPASS_TEXTURE_SUPPORTED && consumers.iter().any(|look| look.medium);
    for (camera, layers, ground_view, has_depth, automatic, effect) in &cameras {
        let layers = layers.unwrap_or_default();
        let ground = grounds
            .iter()
            .any(|ground| ground.unwrap_or_default().intersects(layers));
        if ground && !ground_view {
            commands
                .entity(camera)
                .try_insert((MultisampledDeferredPrepass, GroundView));
        } else if !ground && ground_view {
            commands.entity(camera).try_remove::<GroundPrepass>();
        }
        let needed = required || ground || effect.is_some_and(|effect| effect.enabled());
        if needed && !has_depth {
            commands
                .entity(camera)
                .try_insert((DepthPrepass, AutomaticSceneDepth));
        } else if !needed && automatic {
            commands.entity(camera).try_remove::<DepthPrepass>();
            commands.entity(camera).try_remove::<AutomaticSceneDepth>();
        }
    }
    for camera in &retired_cameras {
        commands
            .entity(camera)
            .try_remove::<(DepthPrepass, AutomaticSceneDepth)>()
            .try_remove::<GroundPrepass>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_lifetime_follows_render_consumers() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        build(&mut app);
        let automatic = app.world_mut().spawn(Camera3d::default()).id();
        let explicit = app
            .world_mut()
            .spawn((Camera3d::default(), DepthPrepass))
            .id();
        let mut volume = ShaderLook::new("fog.wesl");
        volume.medium = true;
        let consumer = app
            .world_mut()
            .spawn((
                Mesh3d::default(),
                MeshMaterial3d::<ShaderMaterial>(Handle::default()),
                volume.clone(),
            ))
            .id();
        app.update();
        assert!(app.world().get::<DepthPrepass>(automatic).is_some());
        assert!(app.world().get::<AutomaticSceneDepth>(explicit).is_none());

        let late = app.world_mut().spawn(Camera3d::default()).id();
        app.update();
        assert!(app.world().get::<DepthPrepass>(late).is_some());

        app.world_mut().entity_mut(late).remove::<Camera3d>();
        app.update();
        assert!(app.world().get::<DepthPrepass>(late).is_none());
        assert!(app.world().get::<AutomaticSceneDepth>(late).is_none());

        app.world_mut().entity_mut(consumer).remove::<Mesh3d>();
        app.update();
        assert!(app.world().get::<DepthPrepass>(automatic).is_none());
        app.world_mut()
            .entity_mut(consumer)
            .insert(Mesh3d::default());
        app.update();
        assert!(app.world().get::<DepthPrepass>(automatic).is_some());

        // Removing the draw leaves its look alive. It must not keep camera
        // resources after the last real consumer retires.
        app.world_mut()
            .entity_mut(consumer)
            .remove::<MeshMaterial3d<ShaderMaterial>>();
        app.update();
        assert!(app.world().get::<DepthPrepass>(automatic).is_none());
        assert!(app.world().get::<DepthPrepass>(late).is_none());
        assert!(app.world().get::<DepthPrepass>(explicit).is_some());

        app.world_mut()
            .entity_mut(consumer)
            .insert(MeshMaterial3d::<ShaderMaterial>(Handle::default()));
        app.update();
        assert!(app.world().get::<DepthPrepass>(automatic).is_some());
        app.world_mut()
            .entity_mut(consumer)
            .insert(ShaderLook::new("paint.wesl"));
        app.update();
        assert!(app.world().get::<DepthPrepass>(automatic).is_none());
        app.world_mut().entity_mut(consumer).insert(volume);
        app.update();
        assert!(app.world().get::<DepthPrepass>(automatic).is_some());
        app.world_mut().despawn(consumer);
        app.update();
        assert!(app.world().get::<DepthPrepass>(automatic).is_none());
        assert!(app.world().get::<DepthPrepass>(explicit).is_some());
    }

    #[test]
    fn only_views_that_show_ground_get_the_deferred_prepass() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        build(&mut app);
        let [near, far] = [3, 4].map(|layer| {
            app.world_mut()
                .spawn((Camera3d::default(), RenderLayers::from_layers(&[0, layer])))
                .id()
        });
        let ground = app
            .world_mut()
            .spawn((GroundShade, RenderLayers::layer(3)))
            .id();
        app.update();
        let has = |app: &App, view| {
            (
                app.world().get::<DepthPrepass>(view).is_some(),
                app.world()
                    .get::<MultisampledDeferredPrepass>(view)
                    .is_some(),
            )
        };
        assert_eq!(
            [near, far].map(|view| has(&app, view)),
            [(true, true), (false, false)]
        );
        app.world_mut()
            .entity_mut(ground)
            .insert(RenderLayers::layer(4));
        app.update();
        assert_eq!(
            [near, far].map(|view| has(&app, view)),
            [(false, false), (true, true)]
        );
        app.world_mut().despawn(ground);
        app.update();
        assert_eq!([near, far].map(|view| has(&app, view)), [(false, false); 2]);
        assert!(app.world().get::<DeferredPrepass>(far).is_none());
    }
}
