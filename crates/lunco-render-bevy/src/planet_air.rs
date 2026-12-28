//! The air of the scene, for both renderers.
//!
//! The sky and the haze have one owner: the dome projection computes the sky and
//! publishes the [`SunlitAir`] that it did it with. The renderer dims the light
//! between surfaces and the camera with the same coefficients and lights the air
//! with the same tables, so a mountain fades into the sky behind it. A scene
//! without such a sky has no air, and nothing here has a cost for it.
//!
//! The path tracer sends its rays through this air. The rasterizer shows it on
//! each camera with [`AirHaze`]: on every surface, opaque or see-through, that is
//! shaded by the lit functions, and on volumes.
//! See-through surfaces over a traced picture are drawn by the rasterizer, so
//! cameras have it with either renderer.
//!
//! The sky behind the scene is taken as it is: it already is the light of all the
//! air along a ray. The `DirectionalLight` of the Sun has the colour that the air
//! leaves at the camera. The lit surfaces and the path tracer take the colour
//! outside the air instead ([`DimmedByAir`]) and dim it for the height of each point.

use bevy::pbr::air::{AirHaze, DimmedByAir, PlanetAir, PlanetAirTables, ViewAir};
use bevy::prelude::*;
use bevy::render::{Extract, ExtractSchedule, RenderApp};
use lunco_environment::air::{AirTables, SunThroughAir, SunlitAir};
use lunco_render::{EditorPreviewCamera, SceneCamera, camera::CameraFeedCamera};
use std::sync::Arc;

/// The tables of the sky, and their copy for the graphics card.
type TablesInUse = Option<(Arc<AirTables>, Arc<PlanetAirTables>)>;

pub(crate) fn build(app: &mut App) {
    app.add_systems(Update, show_air)
        .add_observer(dim_sun)
        .add_observer(undim_sun);
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.add_systems(ExtractSchedule, extract_planet_air);
    }
}

fn dim_sun(event: On<Insert<SunThroughAir>>, suns: Query<&SunThroughAir>, mut commands: Commands) {
    if let Ok(sun) = suns.get(event.entity) {
        commands.entity(event.entity).try_insert(DimmedByAir {
            outside: sun.outside,
        });
    }
}

fn undim_sun(event: On<Remove<SunThroughAir>>, mut commands: Commands) {
    commands.entity(event.entity).try_remove::<DimmedByAir>();
}

/// Every camera of the scene shows the air: the window, the views of a take and
/// the pictures in the picture. A preview shows an asset by itself.
fn show_air(
    cameras: Query<
        Entity,
        (
            With<Camera3d>,
            Or<(With<SceneCamera>, With<CameraFeedCamera>)>,
            Without<EditorPreviewCamera>,
            Without<AirHaze>,
        ),
    >,
    mut commands: Commands,
) {
    for camera in &cameras {
        commands.entity(camera).try_insert(AirHaze);
    }
}

/// Whether the picture of a view has the air that it shall have. The first
/// picture with air waits for the pipeline of the light in it.
pub(crate) fn air_is_drawn(air: Option<&PlanetAir>, shows_air: bool, has_air: bool) -> bool {
    air.is_none() || !shows_air || has_air
}

/// The markers of a view for [`air_is_drawn`].
pub(crate) type AirOfView = (Has<AirHaze>, Has<ViewAir>);

fn extract_planet_air(
    skies: Extract<Query<&SunlitAir>>,
    present: Option<Res<PlanetAir>>,
    mut tables: Local<TablesInUse>,
    mut commands: Commands,
) {
    // The dome projection gives no air to a scene that has several.
    let Ok(air) = skies.single() else {
        if present.is_some() {
            commands.remove_resource::<PlanetAir>();
        }
        *tables = None;
        return;
    };
    if !tables
        .as_ref()
        .is_some_and(|(sky, _)| Arc::ptr_eq(sky, &air.tables))
    {
        *tables = Some((air.tables.clone(), Arc::new(planet_tables(&air.tables))));
    }
    if let Some((_, tables)) = tables.as_ref() {
        commands.insert_resource(planet_air(air, tables.clone()));
    }
}

/// The graphics card reads the tables in single precision.
fn planet_tables(tables: &AirTables) -> PlanetAirTables {
    let (transmittance_size, transmittance) = tables.transmittance_table();
    let (multiple_size, multiple) = tables.multiple_scattering_table();
    PlanetAirTables::new(
        (
            transmittance_size,
            transmittance.iter().map(|v| v.as_vec3()),
        ),
        (multiple_size, multiple.iter().map(|v| v.as_vec3())),
    )
    .expect("the tables of the sky have the sizes that they state")
}

/// The parameters in single precision, which is the boundary to the graphics
/// card. Heights stay exact because the card adds them to `eye_height` and never
/// subtracts two radii.
fn planet_air(sunlit: &SunlitAir, tables: Arc<PlanetAirTables>) -> PlanetAir {
    let air = sunlit.tables.air();
    let aerosol_extinction = air.aerosol_extinction_per_m();
    PlanetAir {
        eye: sunlit.eye,
        eye_height: sunlit.eye_height_m as f32,
        up: sunlit.up,
        ground_radius: sunlit.tables.ground_radius_m() as f32,
        top_height: air.top_height_m as f32,
        to_sun: sunlit.toward_sun,
        solar_illuminance: sunlit.solar_illuminance.as_vec3(),
        sun_angular_radius: sunlit.tables.sun_angular_radius_rad() as f32,
        gas_scattering: air.rayleigh_scattering_per_m.as_vec3(),
        gas_scale_height: air.rayleigh_scale_height_m as f32,
        aerosol_extinction: aerosol_extinction.as_vec3(),
        aerosol_scattering: (aerosol_extinction * air.aerosol_single_scattering_albedo).as_vec3(),
        aerosol_scale_height: air.aerosol_scale_height_m as f32,
        aerosol_asymmetry: air.aerosol_asymmetry as f32,
        ozone_absorption: air.ozone_absorption_per_m.as_vec3(),
        ozone_center: air.ozone_centre_m as f32,
        ozone_half_width: air.ozone_half_width_m as f32,
        tables,
    }
}
