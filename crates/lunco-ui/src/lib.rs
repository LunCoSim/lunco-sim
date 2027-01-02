//! Generic retained exposure boundary for runtime-authored HTML UI.
//!
//! This crate is deliberately domain-free. Engine systems publish named,
//! already-sampled values into [`EngineExposures`]; HUI/Flair consume that
//! snapshot and own the retained tree, layout, and styling. A template does not
//! know whether a value came from a port, telemetry, physics, a script, or a
//! derived engine capability.
//!
//! Twin-authored forms use the same retained HUI tree: put `tag:ui_form` and
//! `tag:ui_field` on an `<input type="text">` or `<input type="number">`.
//! A `<text>` becomes a field with `tag:ui_input="text|number"`.
//! Use `tag:ui_value` for labels projected from the form state,
//! `tag:ui_status="true"` for status text,
//! `tag:ui_show="state=ready"` to show an element only sometimes, and
//! `tag:ui_scroll_area="vertical|horizontal|both"` on a scrollable `<node>`.
//! A button tagged with `ui_form` receives its current form snapshot as
//! `parameters.fields` alongside its authored action tags. Values remain
//! strings here so each Twin can own its validation and domain rules. Set
//! `tag:ui_tab_index` on an input to add it to the surface's keyboard tab order.
//! Use `tag:class` for Flair CSS classes; the runtime maps it to Flair's
//! `ClassList` component. A draggable window moves only when a pointer drag
//! starts on a descendant tagged `tag:ui_drag_handle="true"`. A resizable
//! window changes size only from a descendant tagged
//! `tag:ui_resize_handle="true"`.

mod accessibility;
mod actions;
pub mod busy;
mod capture;
mod chart;
mod chart_control;
mod chart_published;
mod checkbox;
mod choice;
mod code_input;
mod code_language;
mod code_text;
#[cfg(test)]
mod code_text_tests;
mod code_view;
mod collections;
mod color;
mod commands;
mod controls;
mod diagnostics;
mod diagram;
mod diagram_draw;
mod diagram_html;
mod diagram_owner;
mod diagram_text;
mod dock_panels;
mod fallback_font;
mod fit;
mod folds;
mod forms;
mod huds;
mod images;
mod input_regions;
mod layout_gate;
mod lazy_rows;
pub mod log;
mod manifest;
mod manifest_state;
mod menu;
pub mod modal;
mod number;
mod offscreen;
mod placement;
mod popup;
pub mod property_panel;
mod rich_text;
mod rows;
mod scroll;
mod select;
pub mod settings_panel;
mod shortcut;
pub use shortcut::RuntimeUiShortcutRecording;
mod anchors;
mod show_when;
mod slider;
mod style;
mod style_check;
mod surface;
mod surface_instances;
mod system_layer;
pub mod tab_page;
mod table;
mod text_input;
mod tooltip;
mod tree_panel;
mod ui_probe;
mod values;
mod view_sync;
mod visibility;
mod window;
mod workspace_pages;

pub use actions::*;
pub use capture::*;
pub use chart_published::{
    RuntimeUiChartFeeds, RuntimeUiChartPicked, RuntimeUiChartSignalEdit, RuntimeUiCharts,
    RuntimeUiHeldSignal,
};
pub use code_input::{EditRuntimeUiCode, InspectRuntimeUiCode, SelectRuntimeUiCode};
pub use code_language::{CodeColor, CodeLanguage};
pub use code_text::{
    CodeCommand, CodeMark, CodeMarkKind, CodeOptions, CodePosition, RuntimeUiCodeText,
    RuntimeUiCodeTexts,
};
pub use collections::*;
pub use commands::{RuntimeUiCommand, RuntimeUiCommandCatalog};
pub use diagnostics::{RuntimeUiDiagnostic, RuntimeUiDiagnosticKind, RuntimeUiDiagnostics};
pub use diagram_draw::{DiagramOutline, DiagramShape, DiagramStroke};
pub use diagram_owner::{
    RuntimeUiDiagramRequest, RuntimeUiDiagramView, RuntimeUiDiagrams, RuntimeUiPicture,
    RuntimeUiPictureImage, RuntimeUiPictureText, RuntimeUiPictures,
};
pub use folds::{RuntimeUiFolds, ToggleRuntimeUiRow};
pub use forms::*;
pub use huds::*;
pub use images::{
    AssetUiSettings, ResourceAddresses, ResourceResolver, RuntimeUiImageState, RuntimeUiImages,
};
pub use input_regions::*;
use lazy_rows::*;
pub use manifest::*;
pub use manifest_state::*;
pub use menu::{MenuOpening, OpenContextMenu, OpenMenu, OpenMenus, ShowMenu};
pub use placement::*;
pub use rich_text::escape_rich_text;
use rows::*;
use scroll::*;
use style::*;
pub use surface::*;
pub use surface_instances::{RuntimeUiInstances, instance_surface};
pub use system_layer::SystemLayerAction;
use system_layer::emit_action;
pub use table::{RenameRuntimeUiRow, RuntimeUiTableViews};
use text_input::*;
pub use tree_panel::{
    ActOnTreeRow, TreeAct, TreeHandler, TreeMenuItem, TreePanelSet, TreePanels, TreeRow, TreeText,
    add_tree_panel,
};
pub use values::{
    ClearRuntimeUiValues, InspectRuntimeUiValues, RuntimeUiValue, RuntimeUiValues,
    SetRuntimeUiValues,
};
pub use view_sync::ViewSyncPlugin;
pub use visibility::*;
use window::*;
use workspace_pages::*;

use bevy::ecs::entity::EntityHashSet;
use bevy::input::mouse::MouseScrollPixelsPerLine;
use bevy::picking::Pickable;
use bevy::picking::events::{PointerClick, PointerDrag, PointerScroll};
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::render::{ExtractSchedule, MainWorld, Render, RenderApp, RenderSystems};
use bevy::text::{EditableText, EditableTextFilter, EditableTextSystems, RemSize};
use bevy::ui::picking_backend::{UiPickingCamera, UiPickingSettings};
use bevy::window::PrimaryWindow;
use bevy_egui::{PrimaryEguiContext, egui};
use bevy_flair::prelude::{ClassList, InlineStyle, StyleSheet, Styled};
use bevy_hui::prelude::{
    CompileContextEvent, CompileNodeEvent, FunctionBindings, HtmlFunctions, HtmlNode, HtmlStyle,
    HtmlTemplate, OnUiPress, Tags, TemplateProperties, TemplateScope, UiId,
};
use lunco_assets_runtime::JsonAssetScopeChanged;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::AppSceneExt;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_hooks::HookValue;
use lunco_render::SceneCamera;
use lunco_viewport_core::SceneViewport;
use lunco_workbench_core::presentation::WorkbenchOverlayCamera;
use lunco_workbench_core::scene_pick::ScenePickGate;
use lunco_workbench_core::viewport::PanelRects;
use lunco_workbench_core::{PanelId, PanelMenuGroup, PanelSlot, WorkbenchSnapshot};
use lunco_workbench_state::{RuntimeSurfaceLayout, RuntimeSurfaceLayouts};
use lunco_workspace::{TwinClosed, TwinId, WorkspaceResource};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};

lunco_hooks::declare_hook! {
    id: "runtime.ui.recording",
    owner: "lunco-ui",
    description: "Select visible runtime UI surface ids for an active recording.",
    signature: [facts: Map],
    output: ArrayOfString,
    deterministic: false,
    required: false,
    installable: true,
}

/// Generic HUI/Flair runtime-surface presentation plugin.
///
/// Hosts provide exposure values, workbench snapshots, Twin workspace state,
/// named gates, and capture mode; this crate owns manifest loading, retained
/// tree lifecycle, placement, styling, input regions, and render readiness.
pub struct RuntimeUiPlugin;

impl Plugin for RuntimeUiPlugin {
    fn build(&self, app: &mut App) {
        // Bevy UI nodes block scene picks by default, including decorative
        // retained nodes. Require explicit targets so transparent UI layout
        // does not intercept the scene pointer.
        app.init_resource::<UiPickingSettings>();
        app.world_mut()
            .resource_mut::<UiPickingSettings>()
            .require_markers = true;
        // Twins are checked for misspelled settings only after this owner
        // has published the keys their runtime UI manifests read.
        app.init_resource::<lunco_workspace::settings_check::TwinSettingDeclarations>();
        app.world_mut()
            .resource_mut::<lunco_workspace::settings_check::TwinSettingDeclarations>()
            .expect_provider(TWIN_SETTINGS_PROVIDER);
        // The operator's interface scale reaches Bevy UI as `UiScale` before
        // any placement or layout of this frame reads it.
        app.add_systems(PreUpdate, sync_ui_scale_from_interface_scale);
        if !app.is_plugin_added::<bevy_ui_widgets::ScrollbarPlugin>() {
            app.add_plugins(bevy_ui_widgets::ScrollbarPlugin);
        }
        if !app.is_plugin_added::<bevy_ui_widgets::ScrollAreaPlugin>() {
            app.add_plugins(bevy_ui_widgets::ScrollAreaPlugin);
        }
        if !app.is_plugin_added::<bevy_ui_widgets::TextInputPlugin>() {
            app.add_plugins(bevy_ui_widgets::TextInputPlugin);
        }
        if !app.is_plugin_added::<bevy::input_focus::InputFocusPlugin>() {
            app.add_plugins(bevy::input_focus::InputFocusPlugin);
        }
        if !app.is_plugin_added::<bevy::input_focus::tab_navigation::TabNavigationPlugin>() {
            app.add_plugins(bevy::input_focus::tab_navigation::TabNavigationPlugin);
        }
        if !app.is_plugin_added::<bevy::input_focus::InputDispatchPlugin>() {
            app.add_plugins(bevy::input_focus::InputDispatchPlugin);
        }
        if !app.is_plugin_added::<bevy::input_focus::pointer_focus::PointerFocusPlugin>() {
            app.add_plugins(bevy::input_focus::pointer_focus::PointerFocusPlugin);
        }
        app.init_resource::<lunco_control_core::RetainedUiKeyboard>()
            .add_systems(
                PreUpdate,
                (
                    publish_retained_ui_keyboard.after(bevy::input::InputSystems),
                    keep_retained_ui_keys_from_egui
                        .after(bevy::input_focus::InputFocusSystems::Dispatch)
                        .after(bevy_egui::EguiInputSet::WriteEguiEvents)
                        .before(bevy_egui::EguiPreUpdateSet::BeginPass),
                ),
            );
        app.add_plugins((
            bevy_hui::HuiPlugin,
            bevy_flair::FlairPlugin,
            RuntimeUiManifestPlugin,
        ));
        app.add_observer(scroll_runtime_ui_horizontal_area_with_vertical_wheel);
        // HUI treats unsupported HTML tags as custom elements. Bind HTML
        // `<input>` to a UI node; attach `EditableText` separately once the
        // authored form is mounted. Do not add `Text` here: Bevy's static text
        // layout system would compete with the editable text layout and erase
        // the value glyphs from the shared `TextLayoutInfo` during rendering.
        app.world_mut()
            .resource_mut::<bevy_hui::prelude::ComponentBindings>()
            .register("input", |mut entity| {
                entity.insert((
                    Node::default(),
                    // HUI 0.8 stores `<input>` template attributes on the
                    // custom component and does not compile templated tags
                    // there. Keep a style context so the runtime can invoke
                    // HUI's normal dynamic-attribute compiler after the
                    // collection row properties have resolved.
                    HtmlStyle::default(),
                    RuntimeUiHtmlInput,
                ));
            });
        accessibility::install(app);
        choice::install(app);
        controls::install(app);
        ui_probe::install(app);
        values::install(app);
        property_panel::install(app);
        settings_panel::install(app);
        rich_text::install(app);
        images::install(app);
        chart::install(app);
        diagram::install(app);
        code_view::install(app);
        table::install(app);
        tree_panel::install(app);
        app.init_resource::<tab_page::TabPages>();
        app.init_resource::<RemSize>()
            .add_systems(Update, sync_runtime_rem_size);
        app.add_systems(Startup, register_runtime_hud_menu)
            .add_observer(set_runtime_hud_visibility)
            .add_observer(set_all_runtime_hud_visibility)
            .add_observer(dispatch_runtime_ui_press)
            .add_observer(text_input_key)
            .add_observer(leave_text_input)
            .init_resource::<RuntimeSurfaceLayouts>()
            .init_resource::<RuntimeUiRenderState>()
            .init_resource::<RuntimeUiPresentationGeneration>()
            .init_resource::<RuntimeUiForms>()
            .init_resource::<RuntimeUiInstances>()
            .init_resource::<RuntimeUiCapabilities>()
            .init_resource::<lunco_core::PresentationFaults>()
            .init_scene_resource::<EngineExposures>()
            .init_resource::<RuntimeUiRecordingContract>()
            .init_resource::<RuntimeUiCaptureState>()
            .init_resource::<RuntimeUiGates>()
            .init_resource::<lunco_workbench_core::AuthoredPanels>()
            .init_resource::<RuntimeUiCursorMirror>()
            .init_scene_resource::<RuntimeUiDiagnostics>()
            .init_resource::<lunco_exposure_core::PortReadouts>()
            .init_resource::<diagnostics::RuntimeUiPortReadoutOwners>()
            .init_resource::<RuntimeUiCommandCatalog>()
            .init_resource::<RuntimeUiSurfaceRects>()
            .init_resource::<style_check::StyleVariableCheck>()
            .add_systems(
                Update,
                (
                    diagnostics::reconcile_runtime_ui_surface_diagnostics
                        .after(sync_runtime_ui_manifest),
                    diagnostics::report_runtime_ui_asset_failures,
                    style_check::check_style_variables
                        .after(sync_runtime_ui_manifest)
                        .before(diagnostics::publish_runtime_ui_diagnostics),
                    commands::check_command_controls
                        .after(bevy_hui::HuiSystems::Build)
                        .before(diagnostics::publish_runtime_ui_diagnostics),
                    fit::mark_fit_boxes
                        .after(bevy_hui::HuiSystems::Build)
                        .before(diagnostics::publish_runtime_ui_diagnostics),
                    dock_panels::publish_panel_bodies
                        .after(apply_runtime_ui_exposures)
                        .after(diagnostics::reconcile_runtime_ui_surface_diagnostics)
                        .after(diagnostics::report_runtime_ui_asset_failures),
                    diagnostics::sync_runtime_ui_port_readouts.after(sync_runtime_ui_manifest),
                    diagnostics::publish_runtime_ui_diagnostics
                        .after(diagnostics::sync_runtime_ui_port_readouts)
                        .after(diagnostics::reconcile_runtime_ui_surface_diagnostics)
                        .after(diagnostics::report_runtime_ui_asset_failures)
                        .after(apply_runtime_ui_exposures)
                        .after(reconcile_runtime_ui_collections),
                ),
            )
            .add_systems(
                PreUpdate,
                (
                    mirror_runtime_ui_cursor.before(bevy::ui::UiSystems::Focus),
                    restore_runtime_ui_cursor.after(bevy::ui::UiSystems::Focus),
                ),
            )
            // Asset-scope events publish validated source snapshots. Scene teardown
            // clears resolved presentation while open source scopes remain reusable.
            .init_scene_resource::<RuntimeUiManifestState>()
            .add_observer(admit_runtime_ui_manifest)
            .add_observer(admit_scene_runtime_ui_manifest)
            .add_observer(retire_runtime_ui_manifest)
            .add_observer(on_runtime_ui_form_owner_closed)
            .add_systems(lunco_core::SceneTeardown, retire_scene_ui_content)
            .add_systems(
                Update,
                (
                    attach_runtime_ui_text_inputs
                        .after(bevy_hui::HuiSystems::Build)
                        .after(apply_runtime_ui_exposures)
                        .after(resolve_runtime_ui_html_input_attributes),
                    attach_runtime_ui_scroll_areas
                        .after(bevy_hui::HuiSystems::Build)
                        .after(apply_runtime_ui_exposures),
                    apply_runtime_ui_form_values
                        .after(attach_runtime_ui_text_inputs)
                        .before(bevy_hui::HuiSystems::Style),
                    update_runtime_ui_form_text
                        .after(attach_runtime_ui_text_inputs)
                        .before(bevy_hui::HuiSystems::Style),
                    (
                        sync_drag_actions.after(bevy_hui::HuiSystems::Build),
                        show_when::apply_show_when
                            .after(reconcile_runtime_ui_collections)
                            .after(apply_runtime_ui_workspace_page_exposures)
                            .after(bevy_hui::HuiSystems::Build)
                            .before(bevy_hui::HuiSystems::Style),
                    ),
                    sync_runtime_ui_html_classes
                        .after(bevy_hui::HuiSystems::Build)
                        .after(sync_runtime_ui_workspace_tab_states)
                        .before(bevy_hui::HuiSystems::Style),
                ),
            )
            .add_systems(
                PostUpdate,
                store_runtime_ui_form_input_changes.after(EditableTextSystems),
            )
            .add_systems(
                Update,
                (
                    (
                        sync_runtime_ui_manifest,
                        surface_instances::sync_runtime_ui_instances,
                    )
                        .chain(),
                    sync_runtime_ui_workspace_selection
                        .after(surface_instances::sync_runtime_ui_instances),
                    mount_runtime_ui_surfaces
                        .after(sync_runtime_ui_workspace_selection)
                        .before(bevy_hui::HuiSystems::Build),
                    bind_runtime_ui_to_camera.after(apply_runtime_ui_exposures),
                    apply_runtime_ui_exposures
                        .after(sync_runtime_ui_manifest)
                        .after(sync_runtime_ui_workspace_selection)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(bevy_hui::HuiSystems::Style),
                    apply_runtime_ui_surface_interactions
                        .after(apply_runtime_ui_exposures)
                        .before(bevy_hui::HuiSystems::Style),
                    mount_runtime_ui_workspace_page
                        .after(apply_runtime_ui_exposures)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(bevy_hui::HuiSystems::Style),
                    apply_runtime_ui_workspace_page_exposures
                        .after(mount_runtime_ui_workspace_page)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(bevy_hui::HuiSystems::Style),
                    sync_runtime_ui_workspace_tab_states
                        .after(mount_runtime_ui_workspace_page)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(bevy_hui::HuiSystems::Style),
                    reconcile_runtime_ui_collections
                        .after(apply_runtime_ui_exposures)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(bevy_hui::HuiSystems::Style),
                    build_rows_near_view.before(bevy_hui::HuiSystems::Build),
                    resolve_runtime_ui_html_input_attributes
                        .after(apply_runtime_ui_exposures)
                        .after(reconcile_runtime_ui_collections)
                        .after(bevy_hui::HuiSystems::Build)
                        .before(hand_runtime_ui_styling_to_flair)
                        .before(bevy_hui::HuiSystems::Style),
                    register_runtime_ui_input_regions.after(apply_runtime_ui_exposures),
                    sync_runtime_ui_theme_colors,
                    dismiss_runtime_ui,
                )
                    .in_set(lunco_core::RuntimeCycleSet::Ui),
            )
            .add_systems(
                PostUpdate,
                (
                    enable_runtime_ui_scroll_area_overflow
                        .after(bevy_flair::style::StyleSystems::ApplyComputedProperties)
                        .before(bevy::ui::UiSystems::Content),
                    (
                        fit::fit_windows_to_content,
                        apply_runtime_ui_placement_after_style,
                    )
                        .chain()
                        .after(bevy_flair::style::StyleSystems::ApplyComputedProperties)
                        .after(bevy::ui::UiSystems::Propagate)
                        .before(bevy::ui::UiSystems::Content),
                    fit::size_fit_boxes
                        .after(bevy_flair::style::StyleSystems::ApplyComputedProperties)
                        .before(bevy::ui::UiSystems::Content),
                    sync_runtime_ui_collection_scroll_areas
                        .after(bevy_flair::style::StyleSystems::ApplyComputedProperties)
                        .before(bevy::ui::UiSystems::Content),
                    update_runtime_ui_recording_contract
                        .after(apply_runtime_ui_placement_after_style),
                    scroll_runtime_ui_focus_into_view.after(bevy::ui::UiSystems::PostLayout),
                    scroll_runtime_ui_new_collection_rows_into_view
                        .after(bevy::ui::UiSystems::PostLayout)
                        .after(sync_runtime_ui_collection_scroll_areas),
                    report_runtime_ui_readiness
                        .after(update_runtime_ui_recording_contract)
                        .after(apply_runtime_ui_placement_after_style)
                        .after(bevy::ui::UiSystems::PostLayout),
                    report_runtime_ui_mount_readiness
                        .after(apply_runtime_ui_placement_after_style)
                        .after(bevy::ui::UiSystems::PostLayout),
                    publish_runtime_ui_surface_rects
                        .after(apply_runtime_ui_placement_after_style)
                        .after(report_runtime_ui_mount_readiness),
                )
                    .in_set(lunco_core::RuntimeCycleSet::Ui),
            );
        install_runtime_ui_style_handoff(app);
        install_runtime_ui_render_readiness(app);
        fallback_font::install(app);
        layout_gate::install(app);
        system_layer::install(app);
        modal::install(app);
        offscreen::install(app);
        register_runtime_ui_form_commands(app);
    }
}

#[cfg(test)]
mod tests;
