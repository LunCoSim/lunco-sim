//! Tells the owner of a generated environment when its filtered maps exist.
//!
//! Bevy filters a [`GeneratedEnvironmentMapLight`] in every render frame for
//! as long as the component is there, because its source may be a texture
//! that changes. The source of a USD dome is an image that does not change,
//! and filtering a 2048² cubemap costs the card several milliseconds a frame.
//! The main World cannot see whether the card has filtered a source, so the
//! renderer reports it: [`EnvironmentFiltered`] on the owner names the cubemap
//! whose filtered maps are complete. An owner with a constant source then
//! withdraws the request and keeps the maps.

use bevy::light::GeneratedEnvironmentMapLight;
use bevy::pbr::generate::{
    GeneratorBindGroups, GeneratorPipelines, RenderEnvironmentMap, filtering_system,
};
use bevy::prelude::*;
use bevy::render::{
    Extract, ExtractSchedule, MainWorld, Render, RenderApp, RenderSystems,
    render_resource::PipelineCache,
    sync_world::{MainEntity, RenderEntity},
};
use lunco_render::EnvironmentFiltered;

/// The cubemap the frame's filtering reads, beside Bevy's own render state.
#[derive(Component)]
struct FilterSource(AssetId<Image>);

/// Owners whose maps this frame filtered; delivered at the next extraction.
#[derive(Resource, Default)]
struct FilteredThisFrame(Vec<(Entity, AssetId<Image>)>);

pub(crate) fn build(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app
        .init_resource::<FilteredThisFrame>()
        .add_systems(ExtractSchedule, (deliver_filtered, extract_filter_sources))
        .add_systems(
            Render,
            note_filtered
                .after(filtering_system)
                .before(RenderSystems::Render),
        );
}

fn extract_filter_sources(
    sources: Extract<Query<(RenderEntity, &GeneratedEnvironmentMapLight)>>,
    mut commands: Commands,
) {
    for (entity, generated) in &sources {
        commands
            .entity(entity)
            .insert(FilterSource(generated.environment_map.id()));
    }
}

/// Bevy's passes ran for every entity that has their bind groups, once their
/// pipelines exist; the same conditions hold here.
fn note_filtered(
    filtered_now: Query<
        (&MainEntity, &FilterSource),
        (With<GeneratorBindGroups>, With<RenderEnvironmentMap>),
    >,
    pipelines: Option<Res<GeneratorPipelines>>,
    cache: Res<PipelineCache>,
    mut filtered: ResMut<FilteredThisFrame>,
) {
    let ready = pipelines.is_some_and(|pipelines| {
        [
            pipelines.downsample_first,
            pipelines.downsample_second,
            pipelines.copy,
            pipelines.radiance,
            pipelines.irradiance,
        ]
        .into_iter()
        .all(|pipeline| cache.get_compute_pipeline(pipeline).is_some())
    });
    if !ready {
        return;
    }
    filtered.0.extend(
        filtered_now
            .iter()
            .map(|(owner, source)| (owner.id(), source.0)),
    );
}

fn deliver_filtered(mut main: ResMut<MainWorld>, mut filtered: ResMut<FilteredThisFrame>) {
    for (owner, source) in filtered.0.drain(..) {
        let Ok(mut owner) = main.get_entity_mut(owner) else {
            continue;
        };
        // The request may have been withdrawn or given another source since.
        if owner
            .get::<GeneratedEnvironmentMapLight>()
            .is_none_or(|generated| generated.environment_map.id() != source)
        {
            continue;
        }
        if owner.get::<EnvironmentFiltered>().map(|done| done.0) != Some(source) {
            owner.insert(EnvironmentFiltered(source));
        }
    }
}
