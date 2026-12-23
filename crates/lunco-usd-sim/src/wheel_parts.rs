//! Which children of a raycast wheel move with its hub.
//!
//! A physical wheel's children turn with its body, and its suspension visuals
//! are moved to the carrier. A raycast wheel has no body, so each child gets
//! the same motion as a [`WheelPart`]. The simulation and a presentation World
//! both mark the children of their own projection.

use bevy::prelude::*;
pub use lunco_mobility::wheel_axle::pose_wheel_parts;
use lunco_mobility::wheel_axle::{WheelPart, WheelPartMotion, WheelPartRig};
use lunco_usd_bevy_scene::{UsdPrimPath, UsdVisualMeshTarget};
use lunco_usd_bevy_stage::{UsdRead, UsdStageAsset, canonical::CanonicalStages};
use openusd::sdf::Path as SdfPath;

/// The motion the wheel child at `path` is authored to have, or `None` for a
/// part that stays fixed to the wheel mount.
fn authored_motion<R: UsdRead>(reader: &R, path: &SdfPath) -> Option<WheelPartMotion> {
    if !reader.has_api_schema(path, "LunCoSuspensionVisualAPI") {
        return Some(WheelPartMotion::Hub);
    }
    match reader.text(path, "lunco:suspensionVisual:role").as_deref() {
        Some("piston") => Some(WheelPartMotion::Piston),
        Some("spring") => Some(WheelPartMotion::Spring),
        // The casing is part of the mount. The prim's own projection reports a
        // missing or unknown role.
        _ => None,
    }
}

/// Mark the children of every raycast wheel whose children changed.
pub fn mark_wheel_parts(
    wheels: Query<
        (&Children, Option<&UsdVisualMeshTarget>),
        (
            With<WheelPartRig>,
            Or<(
                Changed<Children>,
                Added<WheelPartRig>,
                Changed<UsdVisualMeshTarget>,
            )>,
        ),
    >,
    children: Query<Option<&UsdPrimPath>, (With<Transform>, Without<WheelPart>)>,
    stages: Res<Assets<UsdStageAsset>>,
    canonical: NonSend<CanonicalStages>,
    mut commands: Commands,
) {
    for (parts, mesh) in &wheels {
        for part in parts.iter() {
            let Ok(prim) = children.get(part) else {
                continue;
            };
            let motion = match prim {
                // The child that draws the wheel prim's own mesh.
                None => mesh
                    .is_some_and(|mesh| mesh.0 == part)
                    .then_some(WheelPartMotion::Hub),
                Some(prim) => {
                    let stage = prim.stage_handle.id();
                    let (Some(asset), Ok(path)) = (stages.get(stage), SdfPath::new(&prim.path))
                    else {
                        continue;
                    };
                    authored_motion(&canonical.reader_for(stage, asset).0, &path)
                }
            };
            if let Some(motion) = motion {
                commands.entity(part).try_insert(WheelPart::new(motion));
            }
        }
    }
}
