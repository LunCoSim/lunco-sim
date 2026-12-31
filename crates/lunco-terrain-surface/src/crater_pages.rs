//! One texture of small craters for each view of a terrain that has them. The
//! renderer fills it ([`lunco_render::crater_pages`]).

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::math::DVec2;
use bevy::prelude::*;
use lunco_core::{AppSceneExt, SceneResource};
use lunco_materials::{ParamValue, ShaderLook, TextureLayer};
use lunco_render::crater_pages::{CRATER_PAGE_LEVELS, CraterPageView, CraterPageViews};
use lunco_terrain_core::HeightSource;
use wgpu_types::{
    Extent3d, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor,
    TextureViewDimension,
};

use crate::{
    oracle::DemHeightField,
    stream_viz::{LodTileOf, TerrainDetailDemands, TerrainDiagnosticTile},
};

/// A smaller page would serve little of the picture.
const SMALLEST_SIDE: u32 = 1024;
/// Memory for the pages of all views (bytes): one page of 2048 texels a side.
const MEMORY: u64 = 1 << 28;
const TEXEL_BYTES: u64 = 8;

/// Side of the pages (texels) for a rendering quality and a number of views,
/// zero when they get none.
fn page_side(quality: u32, views: usize) -> u32 {
    let mut side = quality.next_power_of_two();
    let bytes = |side: u32| {
        u64::from(side).pow(2) * u64::from(CRATER_PAGE_LEVELS) * TEXEL_BYTES * views as u64
    };
    while bytes(side) > MEMORY {
        side /= 2;
    }
    if side < SMALLEST_SIDE { 0 } else { side }
}

/// The page of each terrain and camera. Its images go with the scene.
#[derive(Resource, Default)]
pub(crate) struct TerrainCraterPages {
    side: u32,
    pages: HashMap<(Entity, Entity), Handle<Image>>,
}
impl SceneResource for TerrainCraterPages {}

/// An empty page. Its texels are zero, which the shader takes for not filled.
fn page_image(side: u32) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: CRATER_PAGE_LEVELS,
        },
        TextureDimension::D2,
        TextureFormat::Rgba16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.usage |= TextureUsages::STORAGE_BINDING;
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..default()
    });
    image
}

type CraterLook<'a> = (
    &'a LodTileOf,
    &'a lunco_render::camera::SceneViewGeometry,
    &'a mut ShaderLook,
);

fn bind_page(
    pages: &mut TerrainCraterPages,
    demands: &TerrainDetailDemands,
    images: &mut Assets<Image>,
    source: &LodTileOf,
    view: &lunco_render::camera::SceneViewGeometry,
    mut look: Mut<ShaderLook>,
) {
    let key = (source.0, view.camera);
    let craters =
        matches!(look.values().get("fine_craters"), Some(ParamValue::Vec4(v)) if v[2] > 0.0);
    let wanted = craters
        && pages.side > 0
        && demands
            .relief_foci(source.0)
            .any(|(camera, ..)| camera == view.camera);
    let side = pages.side;
    let page = wanted.then(|| {
        pages
            .pages
            .entry(key)
            .or_insert_with(|| images.add(page_image(side)))
            .clone()
            .into()
    });
    if look.textures.get(&TextureLayer::CraterPage) != page.as_ref() {
        match page {
            Some(page) => look.textures.insert(TextureLayer::CraterPage, page),
            None => look.textures.remove(&TextureLayer::CraterPage),
        };
    }
}

/// Give the tiles of each view its page, and drop the pages of views that ended.
fn bind_pages(
    mut pages: ResMut<TerrainCraterPages>,
    demands: Res<TerrainDetailDemands>,
    images: Option<ResMut<Assets<Image>>>,
    quality: Res<lunco_render::RenderingQualitySettings>,
    mut tiles: ParamSet<(
        Query<CraterLook, Without<TerrainDiagnosticTile>>,
        Query<CraterLook, (Without<TerrainDiagnosticTile>, Changed<ShaderLook>)>,
    )>,
) {
    let Some(mut images) = images else {
        return;
    };
    let Ok(profile) = quality.validated_profile() else {
        return;
    };
    let side = page_side(
        profile.terrain_derived_map_resolution as u32,
        demands.perspective_views(),
    );
    let kept = pages.pages.len();
    pages
        .bypass_change_detection()
        .pages
        .retain(|(terrain, view), _| {
            demands
                .relief_foci(*terrain)
                .any(|(camera, ..)| camera == *view)
        });
    if side != pages.side || kept != pages.pages.len() {
        if side != pages.side {
            pages.side = side;
            pages.pages.clear();
        }
        for (source, view, look) in &mut tiles.p0() {
            bind_page(&mut pages, &demands, &mut images, source, view, look);
        }
        return;
    }
    for (source, view, look) in &mut tiles.p1() {
        bind_page(&mut pages, &demands, &mut images, source, view, look);
    }
}

/// Say where the cameras of this frame are.
fn publish_views(
    pages: Res<TerrainCraterPages>,
    demands: Res<TerrainDetailDemands>,
    fields: Query<&DemHeightField>,
    mut views: ResMut<CraterPageViews>,
) {
    if pages.pages.is_empty() && views.0.is_empty() {
        return;
    }
    views.0.clear();
    for ((terrain, view), image) in &pages.pages {
        let Ok(field) = fields.get(*terrain) else {
            continue;
        };
        let Some((_, eye, _, _, focal_px)) = demands
            .relief_foci(*terrain)
            .find(|(camera, ..)| camera == view)
        else {
            continue;
        };
        let extent = f64::from(field.0.half_extent());
        let ground = field
            .0
            .height_at(eye.x.clamp(-extent, extent), eye.z.clamp(-extent, extent));
        views.0.push(CraterPageView {
            image: image.clone(),
            eye: DVec2::new(eye.x, eye.z),
            pixel_m: (eye.y - ground).max(0.0) / focal_px,
        });
    }
}

pub(crate) fn register(app: &mut App) {
    // A page has no compute shaders to fill it with.
    if cfg!(target_arch = "wasm32") {
        return;
    }
    app.init_scene_resource::<TerrainCraterPages>()
        .init_resource::<CraterPageViews>();
    app.add_systems(
        lunco_core_runtime::PresentationSettle,
        bind_pages
            .after(crate::relief_pages::bind_pages)
            .before(lunco_materials::ShaderLookApplySet),
    );
    app.add_systems(
        Update,
        bind_pages
            .after(crate::relief_pages::bind_pages)
            .before(lunco_materials::ShaderLookApplySet)
            .in_set(lunco_core::RuntimeCycleSet::Visualization),
    );
    app.add_systems(
        PostUpdate,
        publish_views.after(crate::stream_viz::collect_terrain_detail_demands),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pages_of_all_views_share_one_amount_of_memory() {
        assert_eq!(page_side(2048, 1), 2048);
        assert_eq!(page_side(4096, 1), 2048);
        assert_eq!(page_side(2048, 4), 1024);
        assert_eq!(page_side(2048, 5), 0);
        assert_eq!(page_side(1024, 1), 1024);
        assert_eq!(page_side(512, 1), 0);
    }
}
