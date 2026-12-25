//! Integration test: writes a minimal USDA fixture to disk and loads it through
//! the storage-backed native composition path.
//!
//! Asserts on the render-free appearance **intent** ([`PbrLook`]) rather than on a
//! `StandardMaterial`: `lunco-usd-bevy` no longer names `bevy_pbr` (see
//! `docs/architecture/render-decoupling.md`), and `lunco-render-bevy`'s own tests
//! cover the `PbrLook` → `StandardMaterial` binding. Every channel asserted here
//! belongs to the generic appearance projection contract. Asset-specific
//! annotation appearance is asserted by the production Rhai graphics scene,
//! where composed USD is the authoritative input.

use bevy::prelude::*;
use lunco_render::{PbrLook, SurfaceAlpha};
use lunco_usd_bevy::{UsdProjectionPlugin, UsdVisualPlugin};
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneProjected};
use lunco_usd_bevy_stage::UsdStageAsset;
use lunco_usd_compose::recipe::StageRecipe;

#[path = "../../lunco-usd-viewport-runtime/tests/support/quality.rs"]
mod quality;

/// Which kind of host projects the stage.
#[derive(Clone, Copy, PartialEq)]
enum Host {
    /// A window host: it installs `UsdVisualPlugin` and decodes images.
    Window,
    /// A simulation host: it projects appearance intent but presents nothing.
    Simulation,
}

/// A host with the graphics profile that projection waits for.
fn projection_app(host: Host) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(AssetPlugin::default());

    // Register assets manually to avoid full render plugin dependencies
    app.init_asset::<UsdStageAsset>();
    app.init_asset::<Mesh>();
    app.init_asset::<Image>();

    app.add_plugins(UsdProjectionPlugin);
    if host == Host::Window {
        app.add_plugins(UsdVisualPlugin);
    }
    app.world_mut()
        .resource_mut::<lunco_render::RenderingQualitySettings>()
        .apply_profile(quality::preview_quality());
    app
}

#[test]
fn test_usd_material_binding_parsing() {
    let mut app = projection_app(Host::Window);

    // Setup a mock USD stage with a Material, Shader and a bound Cube Mesh
    let usda_content = r#"#usda 1.0
(
    defaultPrim = "World"
)

def Xform "World"
{
    def Material "MyMaterial"
    {
        token outputs:surface.connect = </World/MyMaterial/PbrShader.outputs:surface>

        def Shader "PbrShader"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor = (1.0, 0.5, 0.25)
            float inputs:roughness = 0.75
            float inputs:metallic = 0.25
            color3f inputs:emissiveColor = (0.1, 0.2, 0.3)
            token outputs:surface
        }
    }

    def Cube "MeshWithMaterial" (
        apiSchemas = ["MaterialBindingAPI"]
    )
    {
        rel material:binding = </World/MyMaterial>
        double size = 2.0
    }
}
"#;

    // The material resolves from the asset's prepared composed projection. The
    // same recipe remains available to the live canonical stage for edits.
    let mut stages = app.world_mut().resource_mut::<Assets<UsdStageAsset>>();
    let stage_handle = stages.add(
        UsdStageAsset::from_recipe(StageRecipe::from_source("scene.usda", usda_content))
            .expect("prepare stage asset"),
    );

    // Spawn the MeshWithMaterial entity representing the USD prim
    let test_entity = app
        .world_mut()
        .spawn((
            Name::new("MeshWithMaterial"),
            UsdPrimPath {
                stage_handle,
                path: "/World/MeshWithMaterial".to_string(),
            },
        ))
        .id();

    // Run the systems to trigger visual synchronization
    app.update();

    // Check if the entity was processed and has visual sync
    assert!(app.world().get::<UsdSceneProjected>(test_entity).is_some());

    // Verify the appearance intent exists
    let look = app
        .world()
        .get::<PbrLook>(test_entity)
        .expect("Entity should have a PbrLook component");

    // Assert PBR properties parsed from shader network matches expectation
    assert!((look.base_color.red - 1.0).abs() < 1e-4);
    assert!((look.base_color.green - 0.5).abs() < 1e-4);
    assert!((look.base_color.blue - 0.25).abs() < 1e-4);

    assert!((look.perceptual_roughness - 0.75).abs() < 1e-4);
    assert!((look.metallic - 0.25).abs() < 1e-4);

    let emissive = look.emissive;
    assert!((emissive.red - 0.1).abs() < 1e-4);
    assert!((emissive.green - 0.2).abs() < 1e-4);
    assert!((emissive.blue - 0.3).abs() < 1e-4);

    // A static material shares its (content-keyed) material with every identical
    // look — only an ANIMATED one opts out.
    assert!(!look.unshared, "a static material must stay shareable");
}

/// Helper: parse a USDA stage, bind it to one prim, run the visual sync, and
/// return the resulting appearance intent.
fn material_for(usda: &str, prim_path: &str) -> PbrLook {
    material_for_optional(usda, prim_path).expect("entity should have a PbrLook")
}

/// Run the production USD visual projection and preserve the distinction
/// between a valid look and a rejected authored material.  A missing look is
/// the important assertion for malformed USD: a type error must not produce a
/// plausible appearance intent at the consumer boundary.
fn material_for_optional(usda: &str, prim_path: &str) -> Option<PbrLook> {
    material_in(Host::Window, usda, prim_path)
}

/// Project one prim in the given host and return its appearance intent.
fn material_in(host: Host, usda: &str, prim_path: &str) -> Option<PbrLook> {
    let mut app = projection_app(host);

    let stage_handle = {
        let mut stages = app.world_mut().resource_mut::<Assets<UsdStageAsset>>();
        stages.add(
            UsdStageAsset::from_recipe(StageRecipe::from_source("scene.usda", usda))
                .expect("prepare stage asset"),
        )
    };
    let entity = app
        .world_mut()
        .spawn((
            Name::new("Bound"),
            UsdPrimPath {
                stage_handle,
                path: prim_path.to_string(),
            },
        ))
        .id();
    app.update();

    app.world().get::<PbrLook>(entity).cloned()
}

const OPACITY_STAGE: &str = r#"#usda 1.0
( defaultPrim = "World" )
def Xform "World"
{
    def Material "Glass"
    {
        token outputs:surface.connect = </World/Glass/S.outputs:surface>
        def Shader "S"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor = (0.2, 0.4, 0.8)
            float inputs:opacity = 0.4
            float inputs:ior = 1.45
            token outputs:surface
        }
    }
    def Cube "Pane" ( apiSchemas = ["MaterialBindingAPI"] )
    {
        rel material:binding = </World/Glass>
        double size = 2.0
    }
}
"#;

/// `inputs:opacity < 1` → base-color alpha + alpha-blended; `inputs:ior` binds.
#[test]
fn opacity_drives_alpha_blend_and_ior() {
    let look = material_for(OPACITY_STAGE, "/World/Pane");
    assert!(
        (look.base_color.alpha - 0.4).abs() < 1e-4,
        "alpha from inputs:opacity"
    );
    assert!(
        matches!(look.alpha, SurfaceAlpha::Blend),
        "sub-1 opacity → Blend"
    );
    assert!((look.ior - 1.45).abs() < 1e-4, "ior bound");
}

const ADDITIVE_STAGE: &str = r#"#usda 1.0
( defaultPrim = "World" )
def Xform "World"
{
    def Material "Glow"
    {
        token outputs:surface.connect = </World/Glow/S.outputs:surface>
        def Shader "S"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor = (1.0, 0.2, 0.02)
            float inputs:opacity = 0.4
            token outputs:surface
        }
    }
    def Cube "Plume" ( apiSchemas = ["MaterialBindingAPI", "LunCoSurfaceAPI"] )
    {
        rel material:binding = </World/Glow>
        bool lunco:surface:additive = true
        double size = 2.0
    }
}
"#;

/// The authored surface policy wins over preview-surface opacity: an emissive
/// volume must add radiance without darkening the surface behind it.
#[test]
fn authored_additive_surface_uses_additive_blending() {
    let look = material_for(ADDITIVE_STAGE, "/World/Plume");
    assert!(matches!(look.alpha, SurfaceAlpha::Add));
}

const CUTOUT_STAGE: &str = r#"#usda 1.0
( defaultPrim = "World" )
def Xform "World"
{
    def Material "Foliage"
    {
        token outputs:surface.connect = </World/Foliage/S.outputs:surface>
        def Shader "S"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor = (0.1, 0.6, 0.1)
            float inputs:opacityThreshold = 0.5
            token outputs:surface
        }
    }
    def Cube "Leaf" ( apiSchemas = ["MaterialBindingAPI"] )
    {
        rel material:binding = </World/Foliage>
        double size = 2.0
    }
}
"#;

/// A non-zero `inputs:opacityThreshold` → cutout (`SurfaceAlpha::Mask`).
#[test]
fn opacity_threshold_is_alpha_mask() {
    let look = material_for(CUTOUT_STAGE, "/World/Leaf");
    match look.alpha {
        SurfaceAlpha::Mask(t) => assert!((t - 0.5).abs() < 1e-4),
        other => panic!("expected Mask(0.5), got {other:?}"),
    }
}

/// An opaque material (no opacity authored) stays `Opaque` — no needless
/// transparent pass.
#[test]
fn opaque_material_stays_opaque() {
    let look = material_for(
        OPACITY_STAGE
            .replace("float inputs:opacity = 0.4\n", "")
            .as_str(),
        "/World/Pane",
    );
    assert!(
        matches!(look.alpha, SurfaceAlpha::Opaque),
        "no opacity → Opaque"
    );
    assert!((look.base_color.alpha - 1.0).abs() < 1e-4);
}

const MALFORMED_ROUGHNESS_STAGE: &str = r#"#usda 1.0
( defaultPrim = "World" )
def Xform "World"
{
    def Material "Look"
    {
        token outputs:surface.connect = </World/Look/Surface.outputs:surface>
        def Shader "Surface"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor = (0.2, 0.3, 0.4)
            string inputs:roughness = "not-a-number"
            token outputs:surface
        }
    }
    def Cube "Body" ( apiSchemas = ["MaterialBindingAPI"] )
    {
        rel material:binding = </World/Look>
        double size = 2.0
    }
}
"#;

/// An authored wrong-type shader input must not silently select the
/// `UsdPreviewSurface` roughness default.
#[test]
fn malformed_shader_scalar_does_not_use_preview_default() {
    assert!(
        material_for_optional(MALFORMED_ROUGHNESS_STAGE, "/World/Body").is_none(),
        "wrong USD roughness type must reject the PBR intent"
    );
}

const OUT_OF_RANGE_ROUGHNESS_STAGE: &str = r#"#usda 1.0
( defaultPrim = "World" )
def Xform "World"
{
    def Material "Look"
    {
        token outputs:surface.connect = </World/Look/Surface.outputs:surface>
        def Shader "Surface"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor = (0.2, 0.3, 0.4)
            float inputs:roughness = 2.0
            token outputs:surface
        }
    }
    def Cube "Body" ( apiSchemas = ["MaterialBindingAPI"] )
    {
        rel material:binding = </World/Look>
        double size = 2.0
    }
}
"#;

/// Unit-interval Preview Surface inputs are rejected, never clamped into a
/// different authored look.
#[test]
fn out_of_range_shader_scalar_is_rejected() {
    assert!(
        material_for_optional(OUT_OF_RANGE_ROUGHNESS_STAGE, "/World/Body").is_none(),
        "out-of-range roughness must not be clamped or defaulted"
    );
}

const SPECULAR_STAGE: &str = r#"#usda 1.0
( defaultPrim = "World" )
def Xform "World"
{
    def Material "Spec"
    {
        token outputs:surface.connect = </World/Spec/S.outputs:surface>
        def Shader "S"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor = (0.8, 0.8, 0.8)
            int inputs:useSpecularWorkflow = 1
            color3f inputs:specularColor = (0.9, 0.1, 0.1)
            float inputs:metallic = 0.7
            float inputs:clearcoat = 1.0
            float inputs:clearcoatRoughness = 0.2
            token outputs:surface
        }
    }
    def Cube "Body" ( apiSchemas = ["MaterialBindingAPI"] )
    {
        rel material:binding = </World/Spec>
        double size = 2.0
    }
}
"#;

/// Specular workflow forces `metallic = 0`; clearcoat + clearcoatRoughness map 1:1.
///
/// KNOWN GAP: the `specularColor` TINT is not carried — `PbrLook` has no
/// `specular_tint` channel, so a specular-workflow prim renders with an untinted
/// (white) specular highlight. Closing it means adding one field to `PbrLook` and
/// to `lunco-render-bevy`'s `standard_material()`; no scene in the repo authors one.
#[test]
fn specular_workflow_and_clearcoat_bind() {
    let look = material_for(SPECULAR_STAGE, "/World/Body");
    assert!(
        (look.metallic - 0.0).abs() < 1e-4,
        "specular workflow → metallic 0"
    );
    assert!((look.clearcoat - 1.0).abs() < 1e-4, "clearcoat bound");
    assert!(
        (look.clearcoat_perceptual_roughness - 0.2).abs() < 1e-4,
        "clearcoatRoughness bound"
    );
}

const TEXTURED_STAGE: &str = r#"#usda 1.0
( defaultPrim = "World" )
def Xform "World"
{
    def Material "Look"
    {
        token outputs:surface.connect = </World/Look/Surface.outputs:surface>
        def Shader "Surface"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor.connect = </World/Look/Albedo.outputs:rgb>
            float inputs:roughness = 0.8
            token outputs:surface
        }
        def Shader "Albedo"
        {
            uniform token info:id = "UsdUVTexture"
            asset inputs:file = @lunco://textures/albedo.png@
            float3 outputs:rgb
        }
    }
    def Cube "Body" ( apiSchemas = ["MaterialBindingAPI"] )
    {
        rel material:binding = </World/Look>
        double size = 2.0
    }
}
"#;

/// Only a host that presents images asks for them. A simulation host has no
/// image loader, so a request there can only end in a missing-loader error.
#[test]
fn only_a_presenting_host_requests_textures() {
    let window = material_in(Host::Window, TEXTURED_STAGE, "/World/Body")
        .expect("the window host projects the textured look");
    assert!(
        window.textures.base_color.is_some(),
        "the window host requests the texture"
    );

    let simulation = material_in(Host::Simulation, TEXTURED_STAGE, "/World/Body")
        .expect("the simulation host projects the textured look");
    assert!(
        simulation.textures.base_color.is_none(),
        "the simulation host holds no texture"
    );
    assert!(
        (simulation.perceptual_roughness - 0.8).abs() < 1e-4,
        "untextured channels keep their authored value"
    );
}

const PACKED_STAGE: &str = r#"#usda 1.0
( defaultPrim = "World" )
def Xform "World"
{
    def Material "Look"
    {
        token outputs:surface.connect = </World/Look/Surface.outputs:surface>
        def Shader "Surface"
        {
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor = (0.6, 0.6, 0.6)
            float inputs:roughness.connect = </World/Look/Packed.outputs:g>
            float inputs:metallic.connect = </World/Look/Packed.outputs:b>
            token outputs:surface
        }
        def Shader "Packed"
        {
            uniform token info:id = "UsdUVTexture"
            asset inputs:file = @lunco://textures/packed.png@
            token inputs:sourceColorSpace = "raw"
            float outputs:g
            float outputs:b
        }
    }
    def Cube "Body" ( apiSchemas = ["MaterialBindingAPI"] )
    {
        rel material:binding = </World/Look>
        double size = 2.0
    }
}
"#;

/// A connected picture gives roughness and metallic their values: the factors
/// it is multiplied by are 1, not the values of unconnected inputs (metallic 0
/// would switch the picture off).
#[test]
fn a_roughness_and_metallic_picture_is_not_scaled_away() {
    let look = material_in(Host::Window, PACKED_STAGE, "/World/Body")
        .expect("the packed look projects");
    assert!(look.textures.metallic_roughness.is_some(), "the picture is requested");
    assert!((look.metallic - 1.0).abs() < 1e-6, "metallic factor {}", look.metallic);
    assert!(
        (look.perceptual_roughness - 1.0).abs() < 1e-6,
        "roughness factor {}",
        look.perceptual_roughness
    );
}

/// The renderer reads roughness from green and metallic from blue of one
/// picture; a network wired otherwise would be drawn from the wrong channel.
#[test]
fn roughness_and_metallic_read_their_own_channels() {
    for (from, to) in [
        ("roughness.connect = </World/Look/Packed.outputs:g>", "roughness.connect = </World/Look/Packed.outputs:r>"),
        ("metallic.connect = </World/Look/Packed.outputs:b>", "metallic.connect = </World/Look/Packed.outputs:g>"),
    ] {
        let miswired = PACKED_STAGE.replace(from, to);
        assert_ne!(miswired, PACKED_STAGE);
        assert!(
            material_in(Host::Window, &miswired, "/World/Body").is_none(),
            "`{to}` must reject the look"
        );
    }
}

/// A host that skips the image still rejects a texture that names no file.
#[test]
fn a_texture_without_a_file_is_rejected_in_every_host() {
    let malformed = TEXTURED_STAGE.replace(
        "asset inputs:file = @lunco://textures/albedo.png@",
        "asset inputs:file",
    );
    assert_ne!(malformed, TEXTURED_STAGE);
    for host in [Host::Window, Host::Simulation] {
        assert!(
            material_in(host, &malformed, "/World/Body").is_none(),
            "a texture without a file must reject the look"
        );
    }
}
