//! USD-backed scene authoring mechanisms.
//!
//! This package owns document-backed property and shader edits, including the
//! shader document registry and the shared entity-to-document ownership
//! resolver. It is a production command surface, not an editor-only helper:
//! the headless scene command host installs it beside the runtime mutation and
//! query packages.

pub mod doc_resolve;
pub mod local_pose;
pub mod properties;
pub mod shader_doc;
pub mod shader_sources;

use bevy::prelude::*;
use lunco_core::register_commands;

/// Installs property/shader commands and the shader journal bridge.
pub struct SceneAuthoringPlugin;

register_commands!(
    properties::on_create_shader,
    properties::on_delete_shader,
    properties::on_import_shader,
    properties::on_reload_shader,
    properties::on_set_object_property,
    properties::on_set_shader_source,
);

impl Plugin for SceneAuthoringPlugin {
    fn build(&self, app: &mut App) {
        use lunco_core::{AppSceneExt, DeferredCommandAppExt};
        register_all_commands(app);
        app.register_deferred_command::<properties::SetObjectProperty>();
        app.init_resource::<shader_doc::ShaderRegistry>();
        app.add_observer(shader_doc::retire_shader_documents);
        app.init_resource::<shader_sources::PendingShaderSources>();
        app.init_scene_resource::<shader_sources::LookShaders>();
        app.add_observer(shader_sources::retire_shader_sources);
        app.add_systems(
            Update,
            (
                shader_sources::publish_shader_sources,
                shader_sources::hold_look_shaders,
            ),
        );
        app.add_systems(
            Update,
            shader_doc::wire_shader_journal_handle
                .run_if(resource_added::<lunco_doc_bevy::JournalResource>),
        );
    }
}
