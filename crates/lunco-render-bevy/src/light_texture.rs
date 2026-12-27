//! Report lights whose authored texture no renderer draws.
//!
//! Neither the rasterizer nor the path tracer maps an image across a rectangle
//! light. The light keeps its flat colour, so the picture is close enough to
//! show and different enough to say so, by name.

use bevy::prelude::*;
use lunco_render::UndrawnLightTexture;
use lunco_usd_bevy_scene::UsdPrimPath;

const PRODUCER: &str = "render-light-texture";

pub(super) fn build(app: &mut App) {
    app.add_systems(PostUpdate, report_undrawn_light_textures);
}

fn report_undrawn_light_textures(
    lights: Query<(Entity, Option<&UsdPrimPath>, Option<&Name>), With<UndrawnLightTexture>>,
    added: Query<(), Added<UndrawnLightTexture>>,
    mut removed: RemovedComponents<UndrawnLightTexture>,
    diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
) {
    if removed.read().count() == 0 && added.is_empty() {
        return;
    }
    let Some(mut diagnostics) = diagnostics else {
        return;
    };
    diagnostics.replace_producer(
        PRODUCER,
        lights
            .iter()
            .map(|(entity, prim, name)| lunco_core::RuntimeDiagnostic {
                code: "light-texture-unsupported".to_owned(),
                severity: lunco_core::DiagnosticSeverity::Warning,
                producer: PRODUCER.to_owned(),
                subject: prim
                    .map(|prim| prim.path.clone())
                    .or_else(|| name.map(ToString::to_string))
                    .unwrap_or_else(|| format!("light {entity}")),
                message: "inputs:texture:file on a rectangle light is not supported; \
                          the light is drawn with its flat colour"
                    .to_owned(),
            }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_textured_light_is_named_until_its_texture_is_gone() {
        let mut app = App::new();
        app.init_resource::<lunco_core::RuntimeDiagnostics>();
        build(&mut app);
        let light = app
            .world_mut()
            .spawn((Name::new("Softbox"), UndrawnLightTexture))
            .id();
        app.update();
        let findings = &app
            .world()
            .resource::<lunco_core::RuntimeDiagnostics>()
            .findings;
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].subject, "Softbox");

        app.world_mut()
            .entity_mut(light)
            .remove::<UndrawnLightTexture>();
        app.update();
        assert!(
            app.world()
                .resource::<lunco_core::RuntimeDiagnostics>()
                .findings
                .is_empty()
        );
    }
}
