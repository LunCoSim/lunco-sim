//! Composed OpenUSD reading and immutable projection plans.
//!
//! This package is the stage-side owner of the USD contract: composition,
//! canonical views, schema-aware reads, transform/unit conventions, material
//! resolution, and send-safe plans. It has no ECS projection systems. Runtime
//! binders and live-edit consumers live in [`lunco_usd_bevy_core`], which
//! depends on this package.

mod material_binding;
mod named;
mod purpose;
mod transform;
mod visibility;

pub mod asset;
pub mod authoring;
pub mod canonical;
pub mod compose;
pub mod instance;
pub mod native_paths;
pub mod projection_plan;
pub mod read;
pub mod source;
pub mod units;
pub mod variants;
pub mod view;

pub use asset::{UsdLoader, UsdStageAsset};
pub use authoring::{DefaultPrim, layer_default_prim};
pub use instance::{UsdInstanceMember, UsdInstanceRoot, UsdReferenceSnapshot};
pub use material_binding::{
    BoundShader, MaterialPurpose, MaterialTerminal, is_shading_network_property, parent_prim_path,
};
pub use projection_plan::{UsdPrimProjectionPlan, UsdStageProjectionPlan};
pub use purpose::{is_descendant_or_self, resolve_stage_prim_path, stage_default_prim};
pub use read::{UsdRead, UsdReadObject, UsdReadPrimFacts, UsdReadSource};
pub(crate) use transform::compose_live_xform_order_at;
pub use transform::{
    AnimatedTransformSample, TransformReadError, euler_xyz_deg_to_quat, grid_translation_d_at,
    local_pose_matrix, local_transform_at, local_transform_matrix_d_at, project_transform_matrix_d,
    read_transform_from_usd, read_xform_op_order, transform_in_body_frame, world_transform,
    world_transform_matrix_d_at,
};
pub use units::stage_convention;
pub use view::StageView;
