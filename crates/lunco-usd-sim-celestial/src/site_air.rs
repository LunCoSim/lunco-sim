//! `LunCoAtmosphereAPI`: what the scene's site states about the air of its body.
//!
//! The schema belongs on the root of the scene. It has no fallback values: what a site
//! does not author is as the body registry says. Every anchored root gets a [`SiteAir`],
//! so its readers need no second case for a site that states nothing. A flat scene has
//! no site and gets one only with the schema, which then names the body.

use super::ComposedReader;
use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_celestial::air::SiteAir;
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneChangeBatch};
use lunco_usd_bevy_stage::canonical::CanonicalStages;
use openusd::sdf::Path as SdfPath;

const ATMOSPHERE_API: &str = "LunCoAtmosphereAPI";

/// What the root of a scene states. `None` for a flat scene that does not speak of air.
pub(crate) fn read_root_air(
    reader: &ComposedReader<'_>,
    root: &SdfPath,
    anchored: bool,
) -> Option<SiteAir> {
    (anchored || reader.has_api_schema(root, ATMOSPHERE_API)).then(|| read_site_air(reader, root))
}

/// Read what a site states. A value of a wrong type becomes one that no air has, so
/// the owner of the sky refuses it by its name.
fn read_site_air(reader: &ComposedReader<'_>, path: &SdfPath) -> SiteAir {
    if !reader.has_api_schema(path, ATMOSPHERE_API) {
        return SiteAir::default();
    }
    let real = |name: &str| {
        let name = format!("lunco:atmosphere:{name}");
        reader
            .has_authored_attribute(path, &name)
            .then(|| reader.real(path, &name).unwrap_or(f64::NAN))
    };
    let vector = |name: &str| {
        let name = format!("lunco:atmosphere:{name}");
        reader.has_authored_attribute(path, &name).then(|| {
            reader
                .vec3_f64(path, &name)
                .map_or(DVec3::NAN, DVec3::from_array)
        })
    };
    const ENABLED: &str = "lunco:atmosphere:enabled";
    let enabled = reader.boolean(path, ENABLED);
    if enabled.is_none() && reader.has_authored_attribute(path, ENABLED) {
        error!(
            "[usd-celestial] {} has a `{ENABLED}` that is no bool; the site keeps its air",
            path.as_str()
        );
    }
    SiteAir {
        enabled: enabled.unwrap_or(true),
        // No body has the id 0, so a value of a wrong type is refused by name too.
        body: super::read_i32_strict(reader, path, "lunco:atmosphere:body").unwrap_or(Some(0)),
        star_gain: real("starGain").unwrap_or(1.0),
        top_height_m: real("topHeight"),
        rayleigh_scattering_per_m: vector("rayleighScattering"),
        rayleigh_scale_height_m: real("rayleighScaleHeight"),
        turbidity: real("turbidity"),
        aerosol_angstrom_exponent: real("aerosolAngstromExponent"),
        aerosol_single_scattering_albedo: real("aerosolSingleScatteringAlbedo"),
        aerosol_scale_height_m: real("aerosolScaleHeight"),
        aerosol_asymmetry: real("aerosolAsymmetry"),
        ozone_absorption_per_m: vector("ozoneAbsorption"),
        ozone_centre_m: real("ozoneCentre"),
        ozone_half_width_m: real("ozoneHalfWidth"),
        ground_albedo: vector("groundAlbedo"),
    }
}

/// An edit of the site's air changes the scene in place.
pub(crate) fn refresh_site_air(
    mut changes: MessageReader<UsdSceneChangeBatch>,
    stages: Option<NonSend<CanonicalStages>>,
    mut sites: Query<(&UsdPrimPath, &mut SiteAir)>,
) {
    for change in changes.read() {
        let Some(stage) = stages.as_deref().and_then(|s| s.get(change.stage_id)) else {
            continue;
        };
        for (prim, mut air) in &mut sites {
            if prim.stage_handle.id() != change.stage_id
                || !change.info_prim_paths.contains(&prim.path)
            {
                continue;
            }
            let Ok(path) = SdfPath::new(&prim.path) else {
                continue;
            };
            air.set_if_neq(read_site_air(&stage.view(), &path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(attributes: &str) -> SiteAir {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "site.usda",
            &format!(
                "#usda 1.0\ndef Xform \"Site\" (prepend apiSchemas = \
                 [\"LunCoAnchorAPI\", \"LunCoAtmosphereAPI\"])\n{{\n{attributes}\n}}\n"
            ),
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build site");
        read_site_air(&stage.view(), &SdfPath::new("/Site").unwrap())
    }

    #[test]
    fn a_site_states_only_what_it_authors() {
        assert_eq!(read(""), SiteAir::default());
        let hazy = read("double lunco:atmosphere:turbidity = 4");
        assert_eq!(hazy.turbidity, Some(4.0));
        assert_eq!(hazy.rayleigh_scattering_per_m, None);
        assert_eq!(read("int lunco:atmosphere:body = 399").body, Some(399));
        assert!(!read("bool lunco:atmosphere:enabled = false").enabled);
        let wrong = read("string lunco:atmosphere:turbidity = \"thick\"");
        assert!(wrong.turbidity.is_some_and(f64::is_nan));
    }
}
