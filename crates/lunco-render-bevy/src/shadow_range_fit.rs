//! Fit directional cascades to a scene smaller than the sharpest one.
//!
//! The Graphics profile and authored USD select shadow ranges for terrain: tens
//! of metres for the first cascade. When everything that can receive a shadow
//! lies well inside that first cascade (a satellite in orbit seen from a metre
//! away), one texel and the biases are as large as the object itself, so its
//! shadows smear and crawl as it turns.
//!
//! The selected range stays the authority. The fit is written just before Bevy
//! builds the cascades and taken back in the next `First`, so commands, saved
//! settings and authored edits never read or save a fitted value. A scene with
//! any receiver beyond the first cascade keeps the selected range unchanged.

use bevy::{
    camera::{
        primitives::Aabb,
        visibility::{InheritedVisibility, RenderLayers, VisibilitySystems},
    },
    light::{
        CascadeShadowConfig, CascadeShadowConfigBuilder, NotShadowReceiver, SimulationLightSystems,
    },
    math::Affine3A,
    prelude::*,
};
use lunco_render::EditorPreviewLight;

/// Range steps per halving, so a drifting receiver changes the texel size
/// rarely.
const STEPS_PER_OCTAVE: f32 = 2.0;
/// A smaller step is taken once the receivers need this much less.
const SHRINK_BELOW: f32 = 0.6;
/// The fitted range covers at least this many minimum shadow distances.
const MIN_RANGE_RATIO: f32 = 4.0;

/// The selected shadow settings of a light whose cascades are fitted for the
/// frame being drawn.
#[derive(Component)]
struct FittedShadowRange {
    selected: CascadeShadowConfig,
    selected_depth_bias: f32,
    range_m: f32,
    applied: bool,
}

type Receivers<'w, 's> = Query<
    'w,
    's,
    (
        &'static GlobalTransform,
        &'static Aabb,
        &'static InheritedVisibility,
        Option<&'static RenderLayers>,
    ),
    (With<Mesh3d>, Without<NotShadowReceiver>),
>;

pub(super) fn build(app: &mut App) {
    app.add_systems(First, restore_selected_ranges).add_systems(
        PostUpdate,
        fit_shadow_ranges
            .after(TransformSystems::Propagate)
            .after(VisibilitySystems::CalculateBounds)
            .after(VisibilitySystems::VisibilityPropagate)
            .before(SimulationLightSystems::UpdateDirectionalLightCascades),
    );
}

fn restore_selected_ranges(
    mut lights: Query<(
        &mut CascadeShadowConfig,
        &mut DirectionalLight,
        &mut FittedShadowRange,
    )>,
) {
    for (mut config, mut light, mut fitted) in &mut lights {
        if std::mem::take(&mut fitted.applied) {
            // The selection itself has not changed.
            config
                .bypass_change_detection()
                .clone_from(&fitted.selected);
            light.bypass_change_detection().shadow_depth_bias = fitted.selected_depth_bias;
        }
    }
}

/// Nearest and farthest distance from `point` to an oriented box, in metres.
fn box_distances(world_from_box: Affine3A, bounds: &Aabb, point: Vec3) -> (f32, f32) {
    let offset = world_from_box.transform_point3a(bounds.center) - Vec3A::from(point);
    let mut nearest = Vec3A::ZERO;
    let mut farthest = Vec3A::ZERO;
    for axis in 0..3 {
        let column = world_from_box.matrix3.col(axis);
        let length = column.length();
        let half = length * bounds.half_extents[axis];
        let along = if length > 0.0 {
            (offset.dot(column) / length).abs()
        } else {
            0.0
        };
        nearest[axis] = (along - half).max(0.0);
        farthest[axis] = along + half;
    }
    (nearest.length(), farthest.length())
}

/// Distance from the cameras to the farthest receiver inside the shadow range,
/// or `None` when one reaches past `first_m` and the selection must stand.
fn receiver_reach(
    receivers: &Receivers,
    views: &[(Vec3, RenderLayers)],
    first_m: f32,
    maximum_m: f32,
) -> Option<f32> {
    let mut reach = 0.0_f32;
    for (transform, bounds, visible, layers) in receivers {
        if !visible.get() {
            continue;
        }
        let layers = layers.unwrap_or_default();
        for (eye, view_layers) in views {
            if !view_layers.intersects(layers) {
                continue;
            }
            let (nearest, farthest) = box_distances(transform.affine(), bounds, *eye);
            if nearest > maximum_m {
                continue;
            }
            // Also declines a non-finite pose.
            if !(farthest < first_m) {
                return None;
            }
            reach = reach.max(farthest);
        }
    }
    (reach > 0.0).then_some(reach)
}

/// Smallest range step covering `reach`, holding the previous step while it
/// still covers the receivers without much waste.
fn range_step(reach: f32, minimum_m: f32, previous: Option<f32>) -> f32 {
    let needed = reach.max(minimum_m * MIN_RANGE_RATIO);
    if let Some(previous) = previous
        && needed <= previous
        && needed > previous * SHRINK_BELOW
    {
        return previous;
    }
    ((needed.log2() * STEPS_PER_OCTAVE).ceil() / STEPS_PER_OCTAVE).exp2()
}

fn fit_shadow_ranges(
    mut commands: Commands,
    cameras: Query<(&Camera, &GlobalTransform, Option<&RenderLayers>), With<Camera3d>>,
    receivers: Receivers,
    mut lights: Query<
        (
            Entity,
            &mut CascadeShadowConfig,
            &mut DirectionalLight,
            Option<&RenderLayers>,
            Option<&mut FittedShadowRange>,
        ),
        // A preview owns the range of its own studio light.
        Without<EditorPreviewLight>,
    >,
) {
    for (entity, mut config, mut light, layers, previous) in &mut lights {
        let layers = layers.unwrap_or_default();
        let (Some(&first_m), Some(&maximum_m)) = (config.bounds.first(), config.bounds.last())
        else {
            continue;
        };
        let range_m = light
            .shadow_maps_enabled
            .then(|| {
                let views: Vec<_> = cameras
                    .iter()
                    .filter(|(camera, _, view)| {
                        camera.is_active && view.unwrap_or_default().intersects(layers)
                    })
                    .map(|(_, transform, view)| {
                        (transform.translation(), view.cloned().unwrap_or_default())
                    })
                    .collect();
                receiver_reach(&receivers, &views, first_m, maximum_m)
            })
            .flatten()
            .map(|reach| {
                let held = previous.as_deref().map(|fitted| fitted.range_m);
                range_step(reach, config.minimum_distance, held)
            })
            .filter(|range_m| *range_m < first_m);
        let Some(range_m) = range_m else {
            if previous.is_some() {
                commands.entity(entity).remove::<FittedShadowRange>();
            }
            continue;
        };
        let fitted = CascadeShadowConfigBuilder {
            num_cascades: config.bounds.len(),
            minimum_distance: config.minimum_distance,
            first_cascade_far_bound: range_m * 0.5,
            maximum_distance: range_m,
            overlap_proportion: config.overlap_proportion,
        }
        .build();
        let state = FittedShadowRange {
            selected: std::mem::replace(config.bypass_change_detection(), fitted),
            selected_depth_bias: light.shadow_depth_bias,
            range_m,
            applied: true,
        };
        // The normal bias is in texels and scales by itself; this one is in metres.
        light.bypass_change_detection().shadow_depth_bias *= range_m / first_m;
        match previous {
            Some(mut previous) => *previous = state,
            None => {
                commands.entity(entity).insert(state);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> (App, Entity) {
        let mut app = App::new();
        app.add_systems(First, restore_selected_ranges)
            .add_systems(PostUpdate, fit_shadow_ranges);
        app.world_mut().spawn((
            Camera3d::default(),
            Camera::default(),
            GlobalTransform::default(),
        ));
        let light = app
            .world_mut()
            .spawn((
                DirectionalLight {
                    shadow_maps_enabled: true,
                    shadow_depth_bias: 0.06,
                    ..default()
                },
                selected(),
            ))
            .id();
        (app, light)
    }

    fn selected() -> CascadeShadowConfig {
        CascadeShadowConfigBuilder {
            num_cascades: 3,
            minimum_distance: 0.1,
            first_cascade_far_bound: 40.0,
            maximum_distance: 1500.0,
            overlap_proportion: 0.1,
        }
        .build()
    }

    fn receiver(app: &mut App, distance: f32, half: f32) -> Entity {
        app.world_mut()
            .spawn((
                Mesh3d(Handle::default()),
                Aabb {
                    center: Vec3A::ZERO,
                    half_extents: Vec3A::splat(half),
                },
                GlobalTransform::from_translation(Vec3::NEG_Z * distance),
                InheritedVisibility::VISIBLE,
            ))
            .id()
    }

    fn range(app: &App, light: Entity) -> (f32, f32, f32) {
        let config = app.world().get::<CascadeShadowConfig>(light).unwrap();
        let bias = app
            .world()
            .get::<DirectionalLight>(light)
            .unwrap()
            .shadow_depth_bias;
        (config.bounds[0], *config.bounds.last().unwrap(), bias)
    }

    #[test]
    fn a_scene_inside_the_first_cascade_gets_cascades_of_its_own_size() {
        let (mut app, light) = app();
        receiver(&mut app, 1.0, 0.2);
        // A planet far outside the shadow range takes no part.
        receiver(&mut app, 7.0e6, 1.0e5);
        app.update();
        let (_, far, bias) = range(&app, light);
        assert!((1.2..2.5).contains(&far), "{far}");
        assert!((bias - 0.06 * far / 40.0).abs() < 1.0e-6);
        let bounds = &app
            .world()
            .get::<CascadeShadowConfig>(light)
            .unwrap()
            .bounds;
        assert_eq!(bounds.len(), 3);
    }

    #[test]
    fn a_receiver_past_the_first_cascade_keeps_the_selected_range() {
        let (mut app, light) = app();
        receiver(&mut app, 1.0, 0.2);
        let ground = receiver(&mut app, 100.0, 90.0);
        app.update();
        let expected = (40.0, *selected().bounds.last().unwrap(), 0.06);
        assert_eq!(range(&app, light), expected);
        // The same ground opted out of receiving shadows takes no part.
        app.world_mut().entity_mut(ground).insert(NotShadowReceiver);
        app.update();
        assert!(range(&app, light).1 < 3.0);
        app.world_mut()
            .entity_mut(ground)
            .remove::<NotShadowReceiver>();
        app.update();
        assert_eq!(range(&app, light), expected);
    }

    #[test]
    fn everything_outside_the_draw_reads_the_selection() {
        #[derive(Resource, Default)]
        struct Seen(Vec<(f32, f32)>);
        let (mut app, light) = app();
        app.init_resource::<Seen>().add_systems(
            Update,
            |lights: Query<(&CascadeShadowConfig, &DirectionalLight)>, mut seen: ResMut<Seen>| {
                let (config, light) = lights.single().unwrap();
                seen.0.push((config.bounds[0], light.shadow_depth_bias));
            },
        );
        receiver(&mut app, 1.0, 0.2);
        app.update();
        app.update();
        app.update();
        assert_eq!(app.world().resource::<Seen>().0, [(40.0, 0.06); 3]);
        // An edit made to the selection between draws is kept.
        app.world_mut()
            .run_system_cached(restore_selected_ranges)
            .unwrap();
        app.world_mut()
            .get_mut::<DirectionalLight>(light)
            .unwrap()
            .shadow_depth_bias = 0.08;
        app.update();
        app.update();
        assert_eq!(app.world().resource::<Seen>().0[4], (40.0, 0.08));
    }

    #[test]
    fn a_drifting_receiver_does_not_change_the_step() {
        let step = range_step(1.9, 0.1, None);
        for reach in [1.9, 1.95, 1.8, 1.5, 1.3] {
            assert_eq!(range_step(reach, 0.1, Some(step)), step);
        }
        assert!(range_step(step * 1.01, 0.1, Some(step)) > step);
        assert!(range_step(step * 0.5, 0.1, Some(step)) < step);
        assert!(range_step(0.01, 0.1, None) >= 0.4);
    }

    #[test]
    fn box_distances_follow_the_orientation() {
        let bounds = Aabb {
            center: Vec3A::ZERO,
            half_extents: Vec3A::new(1.0, 2.0, 3.0),
        };
        let turned = Affine3A::from_rotation_translation(
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Vec3::X * 10.0,
        );
        let (nearest, farthest) = box_distances(turned, &bounds, Vec3::ZERO);
        assert!((nearest - 7.0).abs() < 1.0e-4, "{nearest}");
        assert!((farthest - Vec3::new(13.0, 2.0, 1.0).length()).abs() < 1.0e-4);
    }
}
