//! Validated component updates for the mounted scene's presentation.

use bevy::prelude::*;
use lunco_command_contracts::Ack;
use lunco_core::{ActiveCommandId, CommandOrigin, GlobalEntityId, SceneMountState, on_command};
use lunco_render::{PbrLook, PbrViewColor, ViewColorChannel};
pub use lunco_scene_command_contracts::{SceneViewBatch, SceneViewWrite};
use lunco_scene_command_contracts::{SceneViewValue, SetSceneView};
use lunco_scripting_bridge_core::ScriptInstanceRetired;
use lunco_usd_bevy_scene::billboard::{BillboardViewOcclusion, BillboardViewText, UsdBillboard};
use lunco_usd_bevy_scene::{
    RuntimeVisibilityOverride,
    visibility::{prepare_runtime_visibility, presentation_actor, reconcile_runtime_visibility},
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Register an owner for a named presentation property. Validation reads the
/// current world. Application publishes only that property's runtime state and
/// must be infallible for the value and target that passed validation.
#[derive(Resource, Default)]
pub struct SceneViewProperties(HashMap<&'static str, SceneViewProperty>);

/// Component-only owners commit validated writes without further world reads
/// that could reject the entire batch. Derived owners prepare their complete
/// affected state before any component owner publishes.
type ApplySceneViewProperty =
    fn(&mut World, Entity, SceneViewValue, Option<GlobalEntityId>) -> bool;
type PreparedSceneViewProperty = Box<dyn FnOnce(&mut World)>;
type PrepareSceneViewProperty = fn(
    &World,
    Vec<(Entity, SceneViewValue)>,
    Option<GlobalEntityId>,
) -> Result<PreparedSceneViewProperty, String>;

#[derive(Clone, Copy)]
enum PropertyOwner {
    Component(ApplySceneViewProperty),
    Derived(PrepareSceneViewProperty),
}

#[derive(Clone, Copy)]
struct SceneViewProperty {
    validate: fn(&World, Entity, &SceneViewValue) -> Result<(), String>,
    owner: PropertyOwner,
}

impl SceneViewProperties {
    fn register(
        &mut self,
        name: &'static str,
        validate: fn(&World, Entity, &SceneViewValue) -> Result<(), String>,
        owner: PropertyOwner,
    ) {
        assert!(
            self.0
                .insert(name, SceneViewProperty { validate, owner })
                .is_none(),
            "duplicate scene view property: {name}"
        );
    }
}

/// View writes a command (`SetSceneView`, `SetSceneParticipation`) applied in
/// the simulation World. A split host forwards it to the World that presents
/// the scene, which applies the same writes there.
#[derive(Event, Clone, Debug)]
pub struct SceneViewsApplied {
    pub origin: Option<CommandOrigin>,
    pub batches: Vec<SceneViewBatch>,
}

/// The scene view property owners, for a World that presents a scene it does
/// not simulate. Such a World receives [`SceneViewsApplied`] from the
/// simulation and applies the writes with [`apply_writes`]; the commands that
/// make them run in the simulation.
pub struct SceneViewPlugin;

impl Plugin for SceneViewPlugin {
    fn build(&self, app: &mut App) {
        lunco_api::add_plugin_once::<lunco_api::registry::ApiEntityRegistryPlugin>(
            app,
            lunco_api::registry::ApiEntityRegistryPlugin,
        );
        install(app);
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<SceneViewProperties>()
        .register_type::<PbrLook>()
        .register_type::<PbrViewColor>()
        .add_observer(retire_script_colors)
        .add_observer(transfer_split_color)
        .add_observer(retire_script_billboards)
        .add_observer(retire_script_billboard_occlusion)
        .add_observer(retire_script_visibility)
        .add_systems(
            lunco_core::SceneTeardown,
            (
                clear_billboard_views,
                clear_billboard_occlusion_views,
                clear_visibility_views,
                clear_color_views,
            ),
        );
    app.world_mut()
        .resource_mut::<SceneViewProperties>()
        .register(
            "billboard.text",
            validate_billboard_text,
            PropertyOwner::Component(apply_billboard_text),
        );
    app.world_mut()
        .resource_mut::<SceneViewProperties>()
        .register(
            "billboard.occlude",
            validate_billboard_occlusion,
            PropertyOwner::Component(apply_billboard_occlusion),
        );
    app.world_mut()
        .resource_mut::<SceneViewProperties>()
        .register(
            "visibility",
            validate_visibility,
            PropertyOwner::Derived(prepare_visibility),
        );
    app.world_mut()
        .resource_mut::<SceneViewProperties>()
        .register(
            "material.base_color",
            validate_color,
            PropertyOwner::Component(|world, target, value, script| {
                apply_color(world, target, value, script, |color| &mut color.base_color)
            }),
        );
    app.world_mut()
        .resource_mut::<SceneViewProperties>()
        .register(
            "material.emissive",
            validate_color,
            PropertyOwner::Component(|world, target, value, script| {
                apply_color(world, target, value, script, |color| &mut color.emissive)
            }),
        );
}

#[on_command(SetSceneView)]
pub(crate) fn on_set_scene_view(
    trigger: On<SetSceneView>,
    active: Res<ActiveCommandId>,
    reply: lunco_api::executor::CommandReply,
    mut commands: Commands,
) -> lunco_core::CommandOutcome {
    let origin = active.origin();
    let batches = trigger.event().batches.clone();
    reply.queue(&mut commands, move |world| {
        apply_writes(world, origin.clone(), batches.clone())?;
        // The World that presents the scene applies the same writes.
        world.trigger(SceneViewsApplied { origin, batches });
        Ok(Ack::default())
    })
}

/// Validate and apply view writes for a command from `origin`.
pub fn apply_writes(
    world: &mut World,
    origin: Option<CommandOrigin>,
    batches: Vec<SceneViewBatch>,
) -> Result<(), String> {
    let _span = bevy::log::info_span!("apply_scene_view", entities = batches.len()).entered();
    if batches.len() > 256
        || batches
            .iter()
            .map(|batch| batch.writes.len())
            .sum::<usize>()
            > 256
    {
        return Err("scene view accepts at most 256 writes".into());
    }
    let script = presentation_actor(world, origin)?;
    let mounts = world
        .get_resource::<SceneMountState>()
        .ok_or_else(|| "SetSceneView requires a mounted scene".to_owned())?;
    let registry = world.resource::<SceneViewProperties>();
    let mut targets = HashSet::with_capacity(batches.len());
    let mut last_write = HashMap::new();
    let mut prepared = Vec::new();
    for SceneViewBatch { target, writes } in batches {
        if !targets.insert(target) {
            return Err(format!("duplicate scene view target {target:?}"));
        }
        let root = lunco_usd_bevy_scene::scene_root_in_world(world, target)
            .map_err(|error| format!("cannot resolve scene for {target:?}: {error:?}"))?;
        if !root.is_some_and(|root| mounts.contains_root(root))
            || lunco_usd_bevy_scene::is_preview_only_entity(world, target)
        {
            return Err(format!("{target:?} is outside the mounted scene"));
        }
        for write in writes {
            let property = registry
                .0
                .get_key_value(write.property.as_str())
                .ok_or_else(|| format!("unknown scene view property {:?}", write.property))?;
            let (&name, owner) = property;
            (owner.validate)(world, target, &write.value)?;
            last_write.insert((target, name), prepared.len());
            prepared.push((target, name, owner.owner, write.value));
        }
    }
    let mut derived = BTreeMap::new();
    let mut components = Vec::new();
    for (index, (target, name, owner, value)) in prepared.into_iter().enumerate() {
        if last_write[&(target, name)] != index {
            continue;
        }
        match owner {
            PropertyOwner::Component(apply) => components.push((target, apply, value)),
            PropertyOwner::Derived(prepare) => {
                derived
                    .entry(name)
                    .or_insert_with(|| (prepare, Vec::new()))
                    .1
                    .push((target, value));
            }
        }
    }
    let mut commits = Vec::new();
    for (_, (prepare, writes)) in derived {
        commits.push(prepare(world, writes, script)?);
    }
    for (target, apply, value) in components {
        apply(world, target, value, script);
    }
    for commit in commits {
        commit(world);
    }
    Ok(())
}

fn validate_billboard_text(
    world: &World,
    target: Entity,
    value: &SceneViewValue,
) -> Result<(), String> {
    if world.get::<UsdBillboard>(target).is_none() {
        return Err(format!("{target:?} has no enabled billboard"));
    }
    if !matches!(value, SceneViewValue::Text { .. } | SceneViewValue::Clear) {
        return Err("billboard.text requires Text or Clear".into());
    }
    if matches!(value, SceneViewValue::Text { value } if value.len() > 4096) {
        return Err("billboard.text accepts at most 4096 UTF-8 bytes".into());
    }
    Ok(())
}

fn apply_billboard_text(
    world: &mut World,
    target: Entity,
    value: SceneViewValue,
    script: Option<GlobalEntityId>,
) -> bool {
    let mut entity = world.entity_mut(target);
    match value {
        SceneViewValue::Text { value } => {
            let next = BillboardViewText {
                template: value,
                script,
            };
            if let Some(mut text) = entity.get_mut::<BillboardViewText>() {
                text.set_if_neq(next)
            } else {
                entity.insert(next);
                true
            }
        }
        SceneViewValue::Bool { .. } | SceneViewValue::LinearRgb { .. } => {
            unreachable!("validated billboard text")
        }
        SceneViewValue::Clear => {
            if script.is_none()
                || entity
                    .get::<BillboardViewText>()
                    .is_some_and(|text| text.script == script)
            {
                let changed = entity.contains::<BillboardViewText>();
                entity.remove::<BillboardViewText>();
                changed
            } else {
                false
            }
        }
    }
}

fn retire_script_billboards(
    retired: On<ScriptInstanceRetired>,
    targets: Query<(Entity, &BillboardViewText)>,
    mut commands: Commands,
) {
    for (entity, text) in &targets {
        if text.script == Some(retired.script) {
            commands.entity(entity).try_remove::<BillboardViewText>();
        }
    }
}

fn clear_billboard_views(mut commands: Commands, targets: Query<Entity, With<BillboardViewText>>) {
    for target in &targets {
        commands.entity(target).try_remove::<BillboardViewText>();
    }
}

fn validate_billboard_occlusion(
    world: &World,
    target: Entity,
    value: &SceneViewValue,
) -> Result<(), String> {
    if world.get::<UsdBillboard>(target).is_none() {
        return Err(format!("{target:?} has no enabled billboard"));
    }
    if !matches!(value, SceneViewValue::Bool { .. } | SceneViewValue::Clear) {
        return Err("billboard.occlude requires Bool or Clear".into());
    }
    Ok(())
}

/// Publish or withdraw the runtime occlusion rule of one label. As with the
/// runtime text, a scenario may clear only the value it published itself.
fn apply_billboard_occlusion(
    world: &mut World,
    target: Entity,
    value: SceneViewValue,
    script: Option<GlobalEntityId>,
) -> bool {
    let mut entity = world.entity_mut(target);
    match value {
        SceneViewValue::Bool { value } => {
            let next = BillboardViewOcclusion {
                occlude: value,
                script,
            };
            if let Some(mut current) = entity.get_mut::<BillboardViewOcclusion>() {
                current.set_if_neq(next)
            } else {
                entity.insert(next);
                true
            }
        }
        SceneViewValue::Text { .. } | SceneViewValue::LinearRgb { .. } => {
            unreachable!("validated billboard occlusion")
        }
        SceneViewValue::Clear => {
            if script.is_none()
                || entity
                    .get::<BillboardViewOcclusion>()
                    .is_some_and(|current| current.script == script)
            {
                let changed = entity.contains::<BillboardViewOcclusion>();
                entity.remove::<BillboardViewOcclusion>();
                changed
            } else {
                false
            }
        }
    }
}

fn retire_script_billboard_occlusion(
    retired: On<ScriptInstanceRetired>,
    targets: Query<(Entity, &BillboardViewOcclusion)>,
    mut commands: Commands,
) {
    for (entity, value) in &targets {
        if value.script == Some(retired.script) {
            commands
                .entity(entity)
                .try_remove::<BillboardViewOcclusion>();
        }
    }
}

fn clear_billboard_occlusion_views(
    mut commands: Commands,
    targets: Query<Entity, With<BillboardViewOcclusion>>,
) {
    for target in &targets {
        commands
            .entity(target)
            .try_remove::<BillboardViewOcclusion>();
    }
}

/// Validate a local presentation visibility write without admitting new geometry.
fn validate_visibility(
    _world: &World,
    _target: Entity,
    value: &SceneViewValue,
) -> Result<(), String> {
    if !matches!(value, SceneViewValue::Bool { .. } | SceneViewValue::Clear) {
        return Err("visibility requires Bool or Clear".into());
    }
    Ok(())
}

fn prepare_visibility(
    world: &World,
    writes: Vec<(Entity, SceneViewValue)>,
    script: Option<GlobalEntityId>,
) -> Result<PreparedSceneViewProperty, String> {
    let writes: Vec<_> = writes
        .into_iter()
        .map(|(target, value)| (target, visibility_value(&value)))
        .collect();
    let prepared = prepare_runtime_visibility(world, &writes, script)?;
    Ok(Box::new(move |world| prepared.apply(world)))
}

fn visibility_value(value: &SceneViewValue) -> Option<bool> {
    match value {
        SceneViewValue::Bool { value } => Some(*value),
        SceneViewValue::Clear => None,
        _ => unreachable!("validated visibility"),
    }
}

/// Restore authored visibility when the publishing scenario retires.
fn retire_script_visibility(
    retired: On<ScriptInstanceRetired>,
    targets: Query<(Entity, &RuntimeVisibilityOverride)>,
    mut commands: Commands,
) {
    let owner = retired.script;
    let roots = targets
        .iter()
        .filter_map(|(entity, value)| (value.script == Some(owner)).then_some(entity))
        .collect::<Vec<_>>();
    if roots.is_empty() {
        return;
    }
    commands.queue(move |world: &mut World| {
        for &entity in &roots {
            if world
                .get::<RuntimeVisibilityOverride>(entity)
                .is_some_and(|value| value.script == Some(owner))
            {
                world
                    .entity_mut(entity)
                    .remove::<RuntimeVisibilityOverride>();
            }
        }
        reconcile_runtime_visibility(world, &roots);
    });
}

/// Clear scene-local presentation overrides at teardown.
fn clear_visibility_views(world: &mut World) {
    let roots = world
        .query_filtered::<Entity, With<RuntimeVisibilityOverride>>()
        .iter(world)
        .collect::<Vec<_>>();
    for &entity in &roots {
        world
            .entity_mut(entity)
            .remove::<RuntimeVisibilityOverride>();
    }
    reconcile_runtime_visibility(world, &roots);
}

fn color_target(world: &World, target: Entity) -> Entity {
    world
        .get::<lunco_usd_bevy_scene::UsdVisualMeshTarget>(target)
        .map_or(target, |mesh| mesh.0)
}

fn validate_color(world: &World, target: Entity, value: &SceneViewValue) -> Result<(), String> {
    let target = color_target(world, target);
    if !world.entities().contains(target) {
        return Err("material draw entity is no longer live".into());
    }
    match value {
        SceneViewValue::Clear => Ok(()),
        SceneViewValue::LinearRgb { value } if value.iter().all(|v| v.is_finite() && *v >= 0.0) => {
            world
                .get::<PbrLook>(target)
                .map(|_| ())
                .ok_or_else(|| format!("{target:?} has no PBR appearance"))
        }
        _ => Err("PBR colour requires a finite non-negative LinearRgb or Clear".into()),
    }
}

fn apply_color(
    world: &mut World,
    target: Entity,
    value: SceneViewValue,
    script: Option<GlobalEntityId>,
    channel: fn(&mut PbrViewColor) -> &mut Option<ViewColorChannel>,
) -> bool {
    let target = color_target(world, target);
    let mut entity = world.entity_mut(target);
    let old = entity.get::<PbrViewColor>().copied().unwrap_or_default();
    let mut new = old;
    let slot = channel(&mut new);
    match value {
        SceneViewValue::LinearRgb { value: rgb } => *slot = Some(ViewColorChannel { rgb, script }),
        SceneViewValue::Clear if script.is_none() || slot.is_some_and(|c| c.script == script) => {
            *slot = None
        }
        SceneViewValue::Clear => return false,
        _ => unreachable!("validated PBR colour"),
    }
    if new == old {
        return false;
    }
    if new == PbrViewColor::default() {
        entity.remove::<PbrViewColor>();
    } else {
        entity.insert(new);
    }
    true
}

fn transfer_split_color(
    split: On<Insert<lunco_usd_bevy_scene::UsdVisualMeshTarget>>,
    targets: Query<(&lunco_usd_bevy_scene::UsdVisualMeshTarget, &PbrViewColor)>,
    mut commands: Commands,
) {
    if let Ok((mesh, color)) = targets.get(split.entity) {
        commands.entity(mesh.0).try_insert(*color);
        commands.entity(split.entity).try_remove::<PbrViewColor>();
    }
}

fn retire_script_colors(
    retired: On<ScriptInstanceRetired>,
    targets: Query<(Entity, &PbrViewColor)>,
    mut commands: Commands,
) {
    let owner = Some(retired.script);
    for (target, color) in &targets {
        if [color.base_color, color.emissive]
            .into_iter()
            .flatten()
            .any(|channel| channel.script == owner)
        {
            commands.queue(move |world: &mut World| {
                let Ok(mut entity) = world.get_entity_mut(target) else {
                    return;
                };
                let Some(current) = entity.get::<PbrViewColor>() else {
                    return;
                };
                let next = PbrViewColor {
                    base_color: current.base_color.filter(|channel| channel.script != owner),
                    emissive: current.emissive.filter(|channel| channel.script != owner),
                };
                if next == *current {
                    return;
                }
                if next == PbrViewColor::default() {
                    entity.remove::<PbrViewColor>();
                } else {
                    entity.insert(next);
                }
            });
        }
    }
}

fn clear_color_views(targets: Query<Entity, With<PbrViewColor>>, mut commands: Commands) {
    for target in &targets {
        commands.entity(target).try_remove::<PbrViewColor>();
    }
}

#[cfg(test)]
mod billboard_occlusion_tests {
    use super::*;

    fn label(world: &mut World, occlude: bool) -> Entity {
        world
            .spawn(UsdBillboard {
                occlude,
                ..UsdBillboard::default()
            })
            .id()
    }

    #[test]
    fn only_enabled_billboards_take_a_boolean_occlusion() {
        let mut world = World::new();
        let target = label(&mut world, true);
        let plain = world.spawn_empty().id();
        let on = SceneViewValue::Bool { value: false };
        assert!(validate_billboard_occlusion(&world, target, &on).is_ok());
        assert!(validate_billboard_occlusion(&world, target, &SceneViewValue::Clear).is_ok());
        assert!(validate_billboard_occlusion(&world, plain, &on).is_err());
        let text = SceneViewValue::Text {
            value: "no".into(),
        };
        assert!(validate_billboard_occlusion(&world, target, &text).is_err());
    }

    #[test]
    fn a_scenario_clears_only_its_own_occlusion_value() {
        let mut world = World::new();
        let target = label(&mut world, true);
        let owner = Some(GlobalEntityId::from_raw(7));
        let other = Some(GlobalEntityId::from_raw(8));
        assert!(apply_billboard_occlusion(
            &mut world,
            target,
            SceneViewValue::Bool { value: false },
            owner
        ));
        assert_eq!(
            world.get::<BillboardViewOcclusion>(target),
            Some(&BillboardViewOcclusion {
                occlude: false,
                script: owner
            })
        );
        // Writing the same value again changes nothing.
        assert!(!apply_billboard_occlusion(
            &mut world,
            target,
            SceneViewValue::Bool { value: false },
            owner
        ));
        assert!(!apply_billboard_occlusion(
            &mut world,
            target,
            SceneViewValue::Clear,
            other
        ));
        assert!(world.get::<BillboardViewOcclusion>(target).is_some());
        assert!(apply_billboard_occlusion(
            &mut world,
            target,
            SceneViewValue::Clear,
            owner
        ));
        assert!(world.get::<BillboardViewOcclusion>(target).is_none());
    }
}
