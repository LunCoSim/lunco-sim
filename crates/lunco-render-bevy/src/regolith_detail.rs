//! Binds the engine's synthesized regolith detail into shader materials.
//!
//! [`RegolithDetail`] is published by `lunco-terrain-surface` once its bake is
//! uploaded. Every [`ShaderMaterial`] whose reflected schema declares
//! `regolith_detail_on` and whose look binds no authored detail scan receives
//! the three detail rasters, the tile size and the albedo mean, with
//! `regolith_detail_on = 1`. The shader then scales that detail by the look's
//! authored `regolith_detail_strength`. A material with an authored detail scan
//! keeps it and gets `regolith_detail_on = 0`, so its own detail weights apply.
//!
//! The binder reacts to material asset events (creation, schema reflection, a
//! look rebuild) and sweeps every material once when the resource is replaced
//! (a Graphics resolution change). Values are compared before `get_mut`, so its
//! own writes settle after one confirming pass.

use bevy::prelude::*;
use lunco_materials::RegolithDetail;
use lunco_materials::dyn_params::ParamValue;

use crate::shader_material::ShaderMaterial;

/// The engine-owned uniform that selects the synthesized regolith detail.
const REGOLITH_DETAIL_ON: &str = "regolith_detail_on";

/// The detail rasters this binder last published, so a replaced bake can
/// reclaim slots that still hold the previous engine images.
#[derive(Default)]
struct BoundRegolithDetail {
    previous: Option<RegolithDetail>,
}

/// Is this detail slot free for the engine detail: empty, or holding an engine
/// image from the current or previous bake?
fn engine_owned(slot: Option<&Handle<Image>>, engine: &[&Handle<Image>]) -> bool {
    slot.is_none_or(|handle| engine.iter().any(|owned| owned.id() == handle.id()))
}

/// The textures and uniforms one material should carry, or `None` when its
/// shader does not take the engine regolith detail.
fn desired(
    material: &ShaderMaterial,
    detail: &RegolithDetail,
    previous: Option<&RegolithDetail>,
) -> Option<bool> {
    material.schema.field(REGOLITH_DETAIL_ON)?;
    let mut owned = vec![&detail.albedo, &detail.normal, &detail.surface];
    if let Some(previous) = previous {
        owned.extend([&previous.albedo, &previous.normal, &previous.surface]);
    }
    Some(
        engine_owned(material.detail_albedo_map.as_ref(), &owned)
            && engine_owned(material.detail_normal_map.as_ref(), &owned)
            && engine_owned(material.detail_surface_map.as_ref(), &owned),
    )
}

fn is_bound(material: &ShaderMaterial, detail: &RegolithDetail, use_engine: bool) -> bool {
    let on = material.get_scalar(REGOLITH_DETAIL_ON);
    if !use_engine {
        return on == Some(0.0);
    }
    on == Some(1.0)
        && material.detail_albedo_map.as_ref().map(Handle::id) == Some(detail.albedo.id())
        && material.detail_normal_map.as_ref().map(Handle::id) == Some(detail.normal.id())
        && material.detail_surface_map.as_ref().map(Handle::id) == Some(detail.surface.id())
        && material.get_scalar("detail_tile_size_m") == Some(detail.tile_size_m)
        && material.get_scalar("detail_albedo_mean") == Some(detail.albedo_mean_linear)
}

fn bind(material: &mut ShaderMaterial, detail: &RegolithDetail, use_engine: bool) {
    if !use_engine {
        material.set(REGOLITH_DETAIL_ON, ParamValue::F32(0.0));
        return;
    }
    material.detail_albedo_map = Some(detail.albedo.clone());
    material.detail_normal_map = Some(detail.normal.clone());
    material.detail_surface_map = Some(detail.surface.clone());
    material.set_many([
        (REGOLITH_DETAIL_ON, ParamValue::F32(1.0)),
        ("detail_tile_size_m", ParamValue::F32(detail.tile_size_m)),
        (
            "detail_albedo_mean",
            ParamValue::F32(detail.albedo_mean_linear),
        ),
    ]);
}

fn bind_regolith_detail(
    detail: Option<Res<RegolithDetail>>,
    materials: Option<ResMut<Assets<ShaderMaterial>>>,
    mut events: MessageReader<AssetEvent<ShaderMaterial>>,
    mut bound: Local<BoundRegolithDetail>,
) {
    let (Some(detail), Some(mut materials)) = (detail, materials) else {
        events.clear();
        return;
    };
    let ids: Vec<AssetId<ShaderMaterial>> = if detail.is_changed() {
        events.clear();
        materials.ids().collect()
    } else {
        events
            .read()
            .filter_map(|event| match event {
                AssetEvent::Added { id }
                | AssetEvent::Modified { id }
                | AssetEvent::LoadedWithDependencies { id } => Some(*id),
                _ => None,
            })
            .collect()
    };
    let previous = bound
        .previous
        .as_ref()
        .filter(|previous| **previous != *detail);
    for id in ids {
        let Some(material) = materials.get(id) else {
            continue;
        };
        let Some(use_engine) = desired(material, &detail, previous) else {
            continue;
        };
        if is_bound(material, &detail, use_engine) {
            continue;
        }
        if let Some(mut material) = materials.get_mut(id) {
            bind(&mut material, &detail, use_engine);
        }
    }
    if detail.is_changed() {
        bound.previous = Some(detail.clone());
    }
}

/// Is this detail slot the engine's synthesized regolith rather than an
/// authored scan? The look reconciler treats such a slot as matching a look
/// that authors no detail texture.
pub(crate) fn is_engine_detail(
    slot: Option<&Handle<Image>>,
    detail: Option<&RegolithDetail>,
) -> bool {
    match (slot, detail) {
        (Some(handle), Some(detail)) => [&detail.albedo, &detail.normal, &detail.surface]
            .iter()
            .any(|owned| owned.id() == handle.id()),
        _ => false,
    }
}

pub(crate) fn build(app: &mut App) {
    // After asset events are emitted, so a material created or rebuilt this
    // frame is bound before render extraction.
    app.add_systems(
        PostUpdate,
        bind_regolith_detail.after(bevy::asset::AssetEventSystems),
    );
}
