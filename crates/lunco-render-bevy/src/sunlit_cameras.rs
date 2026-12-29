//! Sun shadows only for the cameras that show the 3D scene.
//!
//! Bevy fits the shadow cascades of a directional light to every active camera and
//! then finds the shadow casters of each cascade. The cameras of the interface show
//! no lit object, so their cascades are never drawn.

use bevy::{
    light::{Cascades, SimulationLightSystems},
    prelude::*,
};

pub(super) fn build(app: &mut App) {
    app.add_systems(
        PostUpdate,
        drop_cascades_of_interface_cameras
            .after(SimulationLightSystems::UpdateDirectionalLightCascades)
            .before(SimulationLightSystems::UpdateLightFrusta),
    );
}

fn drop_cascades_of_interface_cameras(
    mut lights: Query<&mut Cascades>,
    interface: Query<(), (With<Camera>, Without<Camera3d>)>,
) {
    for mut cascades in &mut lights {
        cascades
            .cascades
            .retain(|view, _| !interface.contains(*view));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_scene_camera_keeps_its_cascades() {
        let mut app = App::new();
        build(&mut app);
        let world = app.world_mut();
        let scene = world.spawn(Camera3d::default()).id();
        let interface = world.spawn(Camera2d).id();
        let mut cascades = Cascades::default();
        cascades.cascades.insert(scene, Vec::new());
        cascades.cascades.insert(interface, Vec::new());
        let light = world.spawn(cascades).id();

        app.update();

        let cascades = &app.world().get::<Cascades>(light).unwrap().cascades;
        assert!(cascades.contains_key(&scene));
        assert!(!cascades.contains_key(&interface));
    }
}
