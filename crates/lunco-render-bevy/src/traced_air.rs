//! The air of the scene for the path tracer.
//!
//! The sky and the haze have one owner: the dome projection computes the sky and
//! publishes the [`SunlitAir`] that it did it with. The path tracer dims rays
//! between surfaces with the same coefficients and lights the air with the same
//! tables, so a mountain fades into the sky behind it. A scene without such a sky
//! has no air, and its rays pass as in a vacuum.
//!
//! A ray that leaves the scene takes the sky as it is, which already is the light
//! of all the air along it. The `DirectionalLight` of the Sun already has the
//! colour that the air leaves at the camera, so rays to it are not dimmed again;
//! the light that the air scatters starts from the illuminance outside it.

use bevy::prelude::*;
use bevy::render::Extract;
use bevy::solari::scene::{RaytracingAir, RaytracingAirTables};
use lunco_environment::air::{AirTables, SunlitAir};
use lunco_render::{RendererStatus, RenderingBackend};
use std::sync::Arc;

/// The tables of the sky, and their copy for the graphics card.
type TablesInUse = Option<(Arc<AirTables>, Arc<RaytracingAirTables>)>;

pub(crate) fn extract_traced_air(
    skies: Extract<Query<&SunlitAir>>,
    status: Extract<Res<RendererStatus>>,
    traced: Option<Res<RaytracingAir>>,
    mut tables: Local<TablesInUse>,
    mut commands: Commands,
) {
    // The dome projection gives no air to a scene that has several.
    let air = skies
        .single()
        .ok()
        .filter(|_| status.requested == RenderingBackend::PathTracer);
    let Some(air) = air else {
        if traced.is_some() {
            commands.remove_resource::<RaytracingAir>();
        }
        *tables = None;
        return;
    };
    if !tables
        .as_ref()
        .is_some_and(|(sky, _)| Arc::ptr_eq(sky, &air.tables))
    {
        *tables = Some((air.tables.clone(), Arc::new(traced_tables(&air.tables))));
    }
    if let Some((_, tables)) = tables.as_ref() {
        commands.insert_resource(traced_air(air, tables.clone()));
    }
}

/// The graphics card reads the tables in single precision.
fn traced_tables(tables: &AirTables) -> RaytracingAirTables {
    let (transmittance_size, transmittance) = tables.transmittance_table();
    let (multiple_size, multiple) = tables.multiple_scattering_table();
    RaytracingAirTables::new(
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
fn traced_air(sunlit: &SunlitAir, tables: Arc<RaytracingAirTables>) -> RaytracingAir {
    let air = sunlit.tables.air();
    let aerosol_extinction = air.aerosol_extinction_per_m();
    RaytracingAir {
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
