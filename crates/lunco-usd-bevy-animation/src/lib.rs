//! USD `timeSamples` animation projection for Bevy.
//!
//! The plugin owns only time-domain binding, topology planning, and sampling
//! of render-free transform/appearance intent. Initial scene projection and
//! the `CanonicalStages` resource are owned by `lunco-usd-bevy`; install this
//! plugin after that visual adapter.

use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use openusd::sdf::Path as SdfPath;

use lunco_render::{PbrLook, SurfaceAlpha};
use lunco_usd_bevy_core::live_edit::{UsdLiveEditOwner, UsdLiveEditRegistry};
use lunco_usd_bevy_scene::{
    UsdAnimated, UsdAnimatedTransform, UsdPoseExternal, UsdPoseGeometryBasis, UsdPrimPath,
    UsdSampledVisibility, UsdVisualMeshTarget, UsdVisualVisibility,
    visibility::{UsdVisibilityReconcileSet, VisibilityProjectionChanged},
};
use lunco_usd_bevy_stage::canonical::CanonicalStages;
use lunco_usd_bevy_stage::read::{
    attr_has_time_samples, read_primvar_vec3_at, read_token_at, read_vec3_f64_at,
    stage_time_codes_per_second,
};
use lunco_usd_bevy_stage::{UsdReadObject, UsdStageAsset};

/// Install the USD animation planner and samplers.
///
/// The visual adapter must be installed first because it initializes
/// `UsdStageAsset`, `CanonicalStages`, and the scene entities carrying
/// `UsdAnimated`. This package intentionally does not install visual plugins.
pub struct UsdAnimationPlugin;

impl Plugin for UsdAnimationPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_time::TimePlugin>() {
            app.add_plugins(lunco_time::TimePlugin);
        }
        app.init_resource::<UsdLiveEditRegistry>();
        app.world_mut()
            .resource_mut::<UsdLiveEditRegistry>()
            .register(UsdLiveEditOwner::new(
                "usd-animation",
                |_, _, attribute| attribute == "xformOpOrder",
                None,
                |world, stage, changes| refresh_animation_topology(world, stage, changes.keys()),
            ));
        app.add_observer(|removed: On<Remove<UsdAnimated>>, mut commands: Commands| {
            commands
                .entity(removed.entity)
                .try_remove::<UsdAnimatedTransform>();
        });
        app.add_message::<lunco_usd_bevy_scene::UsdSceneChangeBatch>();
        app.add_systems(
            Update,
            refresh_sampled_channels
                .after(lunco_usd_bevy_scene::UsdVisualProjectionSet)
                .run_if(
                    bevy::ecs::schedule::common_conditions::on_message::<
                        lunco_usd_bevy_scene::UsdSceneChangeBatch,
                    >,
                )
                .before(plan_usd_animation),
        );
        app.add_systems(
            Update,
            (
                clear_animation_plans_on_stage_reload.run_if(
                    bevy::ecs::schedule::common_conditions::on_message::<AssetEvent<UsdStageAsset>>,
                ),
                plan_usd_animation,
            )
                .chain(),
        );
        app.add_systems(
            PostUpdate,
            (sample_usd_animation, sample_usd_material_animation)
                .chain()
                .in_set(lunco_usd_bevy_scene::UsdAnimationSampleSet)
                .run_if(lunco_time::scene_time_ready)
                .before(UsdVisibilityReconcileSet)
                .before(bevy::transform::TransformSystems::Propagate),
        );
    }
}

/// Re-plan affected animation owners when a property gains or loses samples.
fn refresh_sampled_channels(
    mut changes: MessageReader<lunco_usd_bevy_scene::UsdSceneChangeBatch>,
    rebound: Query<
        (
            &UsdPrimPath,
            Ref<lunco_usd_bevy_scene::UsdSurfaceDependencies>,
        ),
        (
            Changed<lunco_usd_bevy_scene::UsdSurfaceDependencies>,
            Without<lunco_usd_bevy_scene::UsdSceneProjectionFailed>,
        ),
    >,
    mut commands: Commands,
) {
    for change in changes.read() {
        let mut affected = std::collections::BTreeSet::new();
        for (prim, deps) in &rebound {
            if !deps.is_added()
                && prim.stage_handle.id() == change.stage_id
                && let Ok(path) = SdfPath::new(&prim.path)
            {
                affected.insert(path);
            }
        }
        let mut shaders = std::collections::BTreeSet::new();
        for property in &change.sample_paths {
            let Some((prim, name)) = property.split_once('.') else {
                continue;
            };
            let Ok(path) = SdfPath::new(prim) else {
                continue;
            };
            if name.starts_with("xformOp:")
                || matches!(name, "visibility" | "primvars:displayColor")
            {
                affected.insert(path);
            } else if lunco_usd_bevy_core::animation::ANIMATED_SHADER_INPUTS.contains(&name) {
                shaders.insert(path);
            }
        }
        if affected.is_empty() && shaders.is_empty() {
            continue;
        }
        let stage_id = change.stage_id;
        commands.queue(move |world: &mut World| {
            if !shaders.is_empty() {
                let mut surfaces =
                    world.query::<(&UsdPrimPath, &lunco_usd_bevy_scene::UsdSurfaceDependencies)>();
                for (prim, deps) in surfaces.iter(world) {
                    if prim.stage_handle.id() == stage_id
                        && !deps.0.is_disjoint(&shaders)
                        && let Ok(path) = SdfPath::new(&prim.path)
                    {
                        affected.insert(path);
                    }
                }
            }
            refresh_animation_topology(world, stage_id, affected.iter());
        });
    }
}

/// Reconcile native animation topology once after a committed order-edit batch.
fn refresh_animation_topology<'a>(
    world: &mut World,
    stage_id: AssetId<UsdStageAsset>,
    paths: impl Iterator<Item = &'a SdfPath>,
) {
    let facts = {
        let Some(stage) = world
            .get_non_send::<CanonicalStages>()
            .and_then(|stages| stages.get(stage_id))
        else {
            return;
        };
        let reader = stage.view();
        paths
            .map(|path| {
                (
                    path.to_string(),
                    lunco_usd_bevy_core::animation::prim_is_animated(&reader, path),
                )
            })
            .collect::<std::collections::HashMap<_, _>>()
    };
    let index = world.resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
    let mut targets: Vec<_> = facts
        .into_iter()
        .flat_map(|(path, animated)| {
            index
                .in_stage(stage_id, &path)
                .iter()
                .map(move |entity| (path.clone(), *entity, animated.clone()))
        })
        .collect();
    targets.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut commands = world.commands();
    for (_, entity, animated) in targets {
        match animated {
            Ok(true) => {
                commands
                    .entity(entity)
                    .insert_if_new(UsdAnimated::default())
                    .try_remove::<AnimationPlan>();
            }
            Ok(false) => {
                commands
                    .entity(entity)
                    .try_remove::<(UsdAnimated, AnimationPlan)>();
            }
            Err(message) => reject_animation_projection(&mut commands, entity, message),
        }
    }
}

/// Reject invalid native animation facts before any further sampling.
fn reject_animation_projection(commands: &mut Commands, entity: Entity, message: String) {
    commands
        .entity(entity)
        .try_insert((
            lunco_usd_bevy_scene::UsdSceneProjectionFailed(message.clone()),
            Visibility::Hidden,
        ))
        .try_remove::<(UsdAnimated, AnimationPlan)>();
    lunco_core::trigger_runtime_error(commands, "usd-visual-sync-failed", message);
}

/// The transform channel that drives an [`AnimationPlan`] prim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XformDrive {
    /// The authored `xformOpOrder` stack is sampled as a whole.
    OpOrder,
    /// No valid transform stack was authored.
    None,
}

/// Resolved material-animation channels cached for one animated prim.
#[derive(Debug, Clone)]
pub struct MaterialPlan {
    /// Bound `UsdPreviewSurface`, if any.
    pub shader: Option<SdfPath>,
    /// The shader's diffuse-color input carries time samples.
    pub diffuse: bool,
    /// The geometry display-color primvar carries time samples.
    pub geom_color: bool,
    /// The shader's opacity input carries time samples.
    pub opacity: bool,
}

/// Tier-one memo of an animated prim's authored channel topology.
#[derive(Component, Debug, Clone)]
pub struct AnimationPlan {
    /// Parsed prim path retained for per-frame sampling.
    pub path: SdfPath,
    /// Stage time codes per second.
    pub time_codes_per_second: f64,
    /// Transform channel selected by authored USD topology.
    pub xform: XformDrive,
    /// Whether visibility is time-sampled.
    pub visibility: bool,
    /// Material channels selected by the bound shader/primvar topology.
    pub material: Option<MaterialPlan>,
}

/// Derive one animated prim's channel plan after its stage is available.
pub fn plan_usd_animation(
    stages: Res<Assets<UsdStageAsset>>,
    mut canonical: NonSendMut<CanonicalStages>,
    mut commands: Commands,
    q: Query<(Entity, &UsdPrimPath), (With<UsdAnimated>, Without<AnimationPlan>)>,
) {
    for (entity, prim) in &q {
        let Some(stage_asset) = stages.get(&prim.stage_handle) else {
            continue;
        };
        if stage_asset.recipe.is_none() {
            error!("[usd-animation] animated stage has no native composition recipe");
            continue;
        }
        let Some(stage) = canonical.get_or_build(prim.stage_handle.id(), stage_asset) else {
            continue;
        };
        let view = stage.view();
        let reader = &view;
        let Ok(path) = SdfPath::new(prim.path.as_str()) else {
            continue;
        };

        let xform = match reader.transform_might_be_time_varying(&path) {
            Ok(true) => XformDrive::OpOrder,
            Ok(false) => XformDrive::None,
            Err(error) => {
                reject_animation_projection(&mut commands, entity, error.to_string());
                continue;
            }
        };
        let shader = match reader.bound_shader(&path) {
            Ok(shader) => shader,
            Err(message) => {
                reject_animation_projection(&mut commands, entity, message);
                continue;
            }
        };
        let diffuse = shader
            .as_ref()
            .is_some_and(|shader| attr_has_time_samples(reader, shader, "inputs:diffuseColor"));
        let geom_color = !diffuse && attr_has_time_samples(reader, &path, "primvars:displayColor");
        let opacity = shader
            .as_ref()
            .is_some_and(|shader| attr_has_time_samples(reader, shader, "inputs:opacity"));
        let material = (diffuse || geom_color || opacity).then_some(MaterialPlan {
            shader,
            diffuse,
            geom_color,
            opacity,
        });

        if xform == XformDrive::OpOrder {
            commands.entity(entity).insert_if_new(UsdAnimatedTransform);
        } else {
            commands.entity(entity).try_remove::<UsdAnimatedTransform>();
        }
        commands.entity(entity).try_insert(AnimationPlan {
            time_codes_per_second: stage_time_codes_per_second(reader),
            xform,
            visibility: attr_has_time_samples(reader, &path, "visibility"),
            material,
            path,
        });
    }
}

/// Drop plans whose stage asset was modified so topology is derived again.
pub fn clear_animation_plans_on_stage_reload(
    mut events: MessageReader<AssetEvent<UsdStageAsset>>,
    mut commands: Commands,
    q: Query<(Entity, &UsdPrimPath), With<AnimationPlan>>,
) {
    let reloaded: Vec<AssetId<UsdStageAsset>> = events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Modified { id } | AssetEvent::LoadedWithDependencies { id } => Some(*id),
            _ => None,
        })
        .collect();
    if reloaded.is_empty() {
        return;
    }
    for (entity, prim) in &q {
        if reloaded.contains(&prim.stage_handle.id()) {
            commands.entity(entity).remove::<AnimationPlan>();
        }
    }
}

/// Sample authored xform and visibility channels at each entity's resolved time.
/// A prim whose pose has another owner ([`UsdPoseExternal`]) keeps that pose.
pub fn sample_usd_animation(
    presentation_time: Res<lunco_time::SimulationPresentationTime>,
    resolved: Res<lunco_time::ResolvedDomains>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
    mut q: Query<
        (
            Entity,
            &UsdPrimPath,
            &AnimationPlan,
            &mut Transform,
            &mut UsdAnimated,
            Option<&UsdVisualVisibility>,
            Option<&UsdSampledVisibility>,
            Option<&mut CellCoord>,
            Option<&ChildOf>,
            Option<&lunco_time::TimeBinding>,
            Has<UsdPoseExternal>,
            Option<&UsdPoseGeometryBasis>,
            Option<&mut lunco_spatial::ExactTranslation>,
        ),
        With<UsdAnimated>,
    >,
    grids: Query<&Grid>,
    mut commands: Commands,
    mut visibility_changes: MessageWriter<VisibilityProjectionChanged>,
) {
    for (
        entity,
        prim,
        plan,
        mut transform,
        mut animation,
        visibility,
        sampled,
        cell,
        parent,
        binding,
        external_pose,
        geometry_basis,
        exact_translation,
    ) in &mut q
    {
        let Some(_stage_asset) = stages.get(&prim.stage_handle) else {
            continue;
        };
        let Some(stage) = canonical.get(prim.stage_handle.id()) else {
            warn_once!("[usd-animation] native temporal stage is unavailable; refusing sample");
            continue;
        };
        let view = stage.view();
        let reader = &view;
        let Some(time_secs) = animation_time(binding, &resolved, &presentation_time) else {
            warn_once!("[usd-animation] a bound animation domain has no resolved sample");
            continue;
        };
        let time = time_secs * plan.time_codes_per_second;
        if !external_pose && matches!(plan.xform, XformDrive::OpOrder) {
            let sampled_transform = match stage.sample_animated_transform(&plan.path, time) {
                Ok(Some(sample)) => sample,
                Ok(None) => {
                    reject_animation_projection(
                        &mut commands,
                        entity,
                        format!("missing animated transform stack at {}", plan.path),
                    );
                    continue;
                }
                Err(error) => {
                    reject_animation_projection(&mut commands, entity, error.to_string());
                    continue;
                }
            };
            let mut next = sampled_transform.pose;
            if let Some(UsdPoseGeometryBasis(basis)) = geometry_basis {
                next.rotation *= *basis;
            }
            let grid_pose = parent
                .and_then(|parent| grids.get(parent.parent()).ok())
                .zip(sampled_transform.grid_translation)
                .map(|(grid, position)| grid.translation_to_grid(position));
            if let Some((next_cell, local_translation)) = grid_pose {
                let Some(mut cell) = cell else {
                    error_once!(
                        "[usd-animation] {} is a grid-direct animated double3 transform without CellCoord",
                        plan.path.as_str()
                    );
                    continue;
                };
                if *cell != next_cell {
                    *cell = next_cell;
                }
                next.translation = local_translation;
            } else if let Some(position) = sampled_transform.grid_translation {
                next.translation = position.as_vec3();
            }
            if let Some(position) = sampled_transform.grid_translation {
                let exact = lunco_spatial::ExactTranslation(position);
                match exact_translation {
                    Some(mut current) => {
                        current.set_if_neq(exact);
                    }
                    None => {
                        commands.entity(entity).try_insert(exact);
                    }
                }
            }
            animation.pose_time_code = time;
            if *transform != next {
                *transform = next;
            }
        }
        if plan.visibility
            && visibility.is_some_and(|state| state.animated && state.failure.is_none())
        {
            let next = match read_token_at(reader, &plan.path, "visibility", time).as_deref() {
                Some("inherited") => true,
                Some("invisible") => false,
                _ => {
                    error_once!(
                        "[usd-animation] invalid sampled ordinary visibility at {}",
                        plan.path
                    );
                    false
                }
            };
            if sampled.is_none_or(|sample| sample.0 != next) {
                commands
                    .entity(entity)
                    .try_insert(UsdSampledVisibility(next));
                visibility_changes.write(VisibilityProjectionChanged(entity));
            }
        }
    }
}

/// Sample authored shader and display-color animation into [`PbrLook`] intent.
pub fn sample_usd_material_animation(
    presentation_time: Res<lunco_time::SimulationPresentationTime>,
    resolved: Res<lunco_time::ResolvedDomains>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
    q: Query<
        (
            &UsdPrimPath,
            Entity,
            &AnimationPlan,
            Option<&UsdVisualMeshTarget>,
            Option<&lunco_time::TimeBinding>,
        ),
        With<UsdAnimated>,
    >,
    mut looks: Query<&mut PbrLook>,
) {
    for (prim, entity, plan, target, binding) in &q {
        let Some(material) = &plan.material else {
            continue;
        };
        let Ok(mut look) = looks.get_mut(target.map_or(entity, |target| target.0)) else {
            continue;
        };
        let Some(_stage_asset) = stages.get(&prim.stage_handle) else {
            continue;
        };
        let Some(stage) = canonical.get(prim.stage_handle.id()) else {
            warn_once!("[usd-animation] native temporal stage is unavailable; refusing sample");
            continue;
        };
        let view = stage.view();
        let reader = &view;
        let Some(time_secs) = animation_time(binding, &resolved, &presentation_time) else {
            warn_once!("[usd-animation] a bound animation domain has no resolved sample");
            continue;
        };
        let time = time_secs * plan.time_codes_per_second;
        let color_source = if material.diffuse {
            material.shader.as_ref()
        } else if material.geom_color {
            Some(&plan.path)
        } else {
            None
        };
        if let Some(source) = color_source {
            let sampled = if material.diffuse {
                read_vec3_f64_at(reader, source, "inputs:diffuseColor", time)
            } else {
                read_primvar_vec3_at(reader, source, "primvars:displayColor", time)
            };
            if let Some(color) = sampled {
                let alpha = look.base_color.alpha;
                let next =
                    LinearRgba::new(color[0] as f32, color[1] as f32, color[2] as f32, alpha);
                if look.base_color != next {
                    look.base_color = next;
                }
            }
        }
        if material.opacity {
            if let Some(opacity) = reader.real_f32_at(
                material.shader.as_ref().unwrap_or(&plan.path),
                "inputs:opacity",
                time,
            ) {
                let mut next = look.base_color;
                next.alpha = opacity;
                if opacity < 1.0 && look.alpha == SurfaceAlpha::Opaque {
                    look.alpha = SurfaceAlpha::Blend;
                }
                if look.base_color != next {
                    look.base_color = next;
                }
            }
        }
    }
}

fn animation_time(
    binding: Option<&lunco_time::TimeBinding>,
    resolved: &lunco_time::ResolvedDomains,
    presentation_time: &lunco_time::SimulationPresentationTime,
) -> Option<f64> {
    match binding {
        Some(binding) => resolved.get(binding.domain),
        None => Some(presentation_time.sim_secs),
    }
}
