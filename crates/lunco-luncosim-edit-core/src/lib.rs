//! # LunCoSim Scene Editing Tools
//!
//! Provides a suite of in-scene editing tools for the LunCoSim luncosim:
//!
//! - **Spawn System** — click-to-place rovers, props, and terrain
//! - **Scene tools** — picking, placement, and terrain tools
//! - **Undo** — Ctrl+Z / Ctrl+Shift+Z → `UndoDocument` / `RedoDocument` on the active
//!   document (see `commands::handle_undo_input`). Editor edits are USD ops, so undo is
//!   the *document's* typed-inverse history (journaled, networked) — there is no
//!   editor-side undo stack. USD's half of the verb lives in `lunco-usd-commands`.
//!
//! Selection, transform gizmos, and egui/workbench panels are in the sibling
//! `lunco-luncosim-edit-ui` package. This package owns the editor mechanisms
//! and ECS state that the UI observes.
//!
//! ## Adding New Spawn Types
//!
//! Author a USD asset with `lunco:spawnable = true` and place it under the
//! project asset roots. `lunco-scene-commands` discovers it asynchronously and
//! publishes it through `ListSpawnCatalog`; no Rust catalog entry is required.

// The headless-safe half — spawn/picking tools, typed editor commands and
// scene-facing ECS state — stays here. Document-backed property/shader
// authoring is installed by the scene command host; egui panels, transform
// gizmos and immediate-mode diagnostics live in the sibling UI package.

pub mod spawn;
pub(crate) mod surface_pick;
pub mod terrain_picking;
pub mod terrain_tools;

use bevy::prelude::*;
use lunco_scene_catalog::catalog;
use lunco_scene_commands::commands;

/// Master plugin for all luncosim editing tools.
pub struct SceneEditPlugin;

impl Plugin for SceneEditPlugin {
    fn build(&self, app: &mut App) {
        use lunco_core::AppSceneExt;
        app.init_scene_resource::<SpawnState>()
            .init_resource::<catalog::SpawnCatalog>()
            .init_scene_resource::<spawn::FootprintCache>()
            .init_resource::<spawn::SpawnDiagnostics>()
            .init_resource::<spawn::SpawnProducerIdentity>()
            .init_scene_resource::<lunco_interaction_core::DragModeActive>()
            .init_scene_resource::<lunco_interaction_core::SpawnToolActive>()
            .init_scene_resource::<lunco_interaction_core::TerrainToolActive>()
            .init_scene_resource::<terrain_tools::TerrainToolState>();

        // The editor reads scene cameras and selection; a World that also
        // simulates the scene has installed them with its scene commands.
        // The spawn palette lists the scene catalog.
        if !app.is_plugin_added::<lunco_scene_catalog::SceneCatalogPlugin>() {
            app.add_plugins(lunco_scene_catalog::SceneCatalogPlugin);
        }
        if !app.is_plugin_added::<lunco_scene_camera::SceneCameraCommandPlugin>() {
            app.add_plugins(lunco_scene_camera::SceneCameraCommandPlugin);
        }
        if !app.is_plugin_added::<lunco_scene_selection::SceneSelectionPlugin>() {
            app.add_plugins(lunco_scene_selection::SceneSelectionPlugin);
        }

        // Non-UI systems
        app.add_systems(
            Update,
            spawn::update_spawn_ghost.run_if(lunco_physics::spatial_queries_available),
        );
        app.add_systems(Update, spawn::spawn_tool_state_system);
        // Selection → telemetry focus is NOT here: it moved down to the command
        // in the shared `lunco-scene-selection` plugin, so every host with the
        // scene state gets scoped telemetry instead of only this editor.

        // Terrain-sculpt tools — arm/disarm gate, brush sizing, cursor ghost.
        app.add_systems(
            Update,
            (
                terrain_tools::terrain_tool_state_system,
                terrain_tools::terrain_brush_size_input,
                terrain_tools::update_terrain_brush_ghost
                    .run_if(lunco_physics::spatial_queries_available),
            ),
        );

        // Scene picking is bevy_picking-driven (egui occlusion handled by the
        // framework's egui picking backend). Streamed DEM ground contributes
        // hits through the same backend set using GridSurfaceQuery. Selection,
        // placement and terrain-sculpt observe PointerClick and gate on the
        // active mode resources; this does not arbitrate every viewport gesture.
        app.add_observer(spawn::on_scene_click_spawn);
        app.add_observer(terrain_tools::on_scene_click_terrain);
        // Streamed DEM tiles intentionally keep no CPU vertex copy, so the mesh
        // picking backend cannot hit open terrain. Feed the same PointerClick
        // pipeline from the analytic GridSurfaceQuery instead of adding a second
        // click path to every terrain-aware tool.
        app.init_scene_resource::<terrain_picking::TerrainPickCache>();
        app.add_systems(
            PreUpdate,
            terrain_picking::emit_terrain_hits.in_set(bevy::picking::PickingSystems::Backend),
        );

        spawn::register_all_commands(app);

        // Ctrl+Z / Ctrl+Shift+Z → `UndoDocument` / `RedoDocument` on the active
        // document. The editor keeps NO private history: its edits are document
        // ops (gizmo drag → `TransformEntity` → one USD change set, delete →
        // `UsdOp::RemovePrim`, …), so undo is the Twin journal's undo — one
        // history, shared with the Inspector, the journal and every peer.
        app.add_systems(Update, commands::handle_undo_input);
    }
}

/// Current state of the spawn system.
#[derive(Resource, Default, Clone)]
pub enum SpawnState {
    /// No spawn in progress.
    #[default]
    Idle,
    /// User has selected an entry from the palette, awaiting placement click.
    Selecting {
        /// ID of the catalog entry to spawn.
        entry_id: String,
    },
}

impl lunco_core::SceneResource for SpawnState {}
