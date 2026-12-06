//! Projection of canonical stage edits into ECS, shared by every World that
//! holds a canonical stage.
//!
//! [`UsdStageReplayPlugin`] installs the drain that turns committed canonical
//! stage changes into projected entity updates. The simulation World installs
//! it through `UsdSceneRuntimePlugin`, which also owns documents and the Twin
//! projection. A presentation World installs only this plugin: it receives the
//! edit ops the simulation applied ([`StageEditLog`]) and replays them with
//! [`replay_stage_op`], the same op-to-stage mapping the simulation uses.

use std::collections::HashMap;

use bevy::asset::AssetId;
use bevy::prelude::*;
use lunco_usd_bevy_stage::UsdStageAsset;
use lunco_usd_document::document::UsdOp;

/// The `PreUpdate` drain of committed canonical stage changes.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct UsdStageChangeProjectionSet;

/// Install the canonical stage change drain and the resources it reads.
pub struct UsdStageReplayPlugin;

impl Plugin for UsdStageReplayPlugin {
    fn build(&self, app: &mut App) {
        use lunco_core::AppSceneExt;
        app.add_message::<lunco_usd_bevy_scene::UsdSceneChangeBatch>()
            .add_message::<lunco_usd_bevy_scene::UsdSceneProjectionReset>()
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .init_resource::<crate::live_consume::LiveTransformEditHints>()
            .init_resource::<crate::live_consume::PendingStageProjections>()
            .init_resource::<crate::native_assets::PendingNativeAssetPaths>()
            .init_scene_resource::<crate::UsdProjectionVisuals>();
        if !app.is_plugin_added::<lunco_usd_bevy_scene::prim_index::UsdPrimIndexPlugin>() {
            app.add_plugins(lunco_usd_bevy_scene::prim_index::UsdPrimIndexPlugin);
        }
        app.add_systems(Last, crate::live_consume::settle_projection_visuals)
            .add_systems(
                PreUpdate,
                crate::live_consume::project_stage_changes
                    .in_set(UsdStageChangeProjectionSet)
                    .in_set(lunco_core::RuntimeCycleSet::Lifecycle)
                    .run_if(resource_exists::<bevy::asset::AssetServer>)
                    .run_if(
                        resource_exists::<
                            bevy::asset::Assets<lunco_usd_bevy_stage::source::UsdSourceBytes>,
                        >,
                    ),
            );
    }
}

/// Apply one document edit op to a World's canonical stage for `stage`, with
/// the mapping the simulation's Twin projection uses. The change reaches ECS
/// through [`UsdStageChangeProjectionSet`]. An op whose projection reads the
/// authored document layer ([`replays_without_document`] is false) is
/// rejected: a World without the document mirrors it by stage replacement.
pub fn replay_stage_op(
    world: &mut World,
    stage: AssetId<UsdStageAsset>,
    op: &UsdOp,
) -> Result<(), String> {
    if !replays_without_document(op) {
        return Err(
            "the op projects from the authored document layer and cannot be replayed".to_owned(),
        );
    }
    crate::twin_projection::apply_incremental_op_to_stage(world, stage, op);
    Ok(())
}

/// Whether the op carries everything its stage projection needs. The Twin
/// projection reconciles the remaining ops from the document's authored layer.
pub fn replays_without_document(op: &UsdOp) -> bool {
    !matches!(
        op,
        UsdOp::RemoveXformOp { .. }
            | UsdOp::RestoreXformOp { .. }
            | UsdOp::RemoveAttribute { .. }
            | UsdOp::RestoreProperty { .. }
            | UsdOp::SetTimeSample { .. }
            | UsdOp::RemoveTimeSample { .. }
            | UsdOp::CopyProperty { .. }
            | UsdOp::RemoveRelationship { .. }
    )
}

/// Replace a World's canonical stage for `stage` with `replacement` and
/// reproject the whole stage. The replacement must satisfy the stage
/// convention; a rejected replacement leaves the current stage in place.
pub fn replace_stage(
    world: &mut World,
    stage: AssetId<UsdStageAsset>,
    replacement: lunco_usd_bevy_stage::canonical::CanonicalStage,
) -> Result<(), String> {
    if let Err(error) = lunco_usd_bevy_stage::stage_convention(&replacement.view()) {
        return Err(format!(
            "replacement stage convention cannot be admitted: {error}"
        ));
    }
    let Some(mut stages) =
        world.get_non_send_mut::<lunco_usd_bevy_stage::canonical::CanonicalStages>()
    else {
        return Err("the World holds no canonical stages".to_owned());
    };
    stages.replace_rebuilt(stage, replacement, None);
    // The replacement's root notice enters native address admission before
    // the live consumer resets and reprojects stage-owned ECS state.
    crate::live_consume::note_projection_work(
        world,
        stage,
        crate::live_consume::ProjectionWork::FullStage,
        "/",
    );
    Ok(())
}

/// Edit ops each canonical stage received incrementally, in order. A consumer
/// that mirrors stages installs this resource; the Twin projection appends to
/// it only while it exists. A stage replacement is not an op: consumers detect
/// it with `CanonicalStages::replacement_count` and read the replaced stage.
#[derive(Resource, Default)]
pub struct StageEditLog {
    ops: HashMap<AssetId<UsdStageAsset>, Vec<UsdOp>>,
}

impl StageEditLog {
    pub(crate) fn record(&mut self, stage: AssetId<UsdStageAsset>, op: UsdOp) {
        self.ops.entry(stage).or_default().push(op);
    }

    /// Take the ops `stage` received since the last call, and drop the ops of
    /// every other stage: they have no reader.
    pub fn take(&mut self, stage: Option<AssetId<UsdStageAsset>>) -> Vec<UsdOp> {
        let ops = stage
            .and_then(|stage| self.ops.remove(&stage))
            .unwrap_or_default();
        self.ops.clear();
        ops
    }
}
