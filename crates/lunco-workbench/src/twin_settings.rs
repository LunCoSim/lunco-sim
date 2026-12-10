//! Project and Twin settings editor.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_twin::TwinSettingValue;
use lunco_workbench_core::commands::ResetTwinViewLayout;
use lunco_workbench_widgets::{UiIcon, icon_button, text_editor};
use lunco_workspace::{
    PhysicsEscapeGuardSettings, ResetTwinSetting, SceneLoadingCli, SceneLoadingSettings,
    SetProjectPhysicsEscapeGuard, SetProjectSceneLoading, SetProjectTelemetryChannelLimit,
    SetProjectViewStateRestoration, SetTwinSetting, TwinClosed, TwinId, TwinSettingInput,
    WorkspaceResource,
};

use crate::{MenuCtx, Panel, PanelCtx, PanelId, PanelMenuGroup, PanelSlot, WorkbenchMenuRegistry};

/// Stable panel id for the Twin-scoped settings editor.
pub(crate) const TWIN_SETTINGS_PANEL_ID: PanelId = PanelId("lunco.workbench.twin_settings");

#[derive(Clone, Debug, PartialEq)]
struct TwinSettingRow {
    key: String,
    value: TwinSettingValue,
}

/// Change-driven view of the active Twin's generic `[settings]` map.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub(crate) struct TwinSettingsView {
    active_twin: Option<TwinId>,
    rows: Vec<TwinSettingRow>,
}

/// Rebuild the small settings snapshot after workspace/Twin changes.
pub(crate) fn refresh_view(workspace: Res<WorkspaceResource>, mut view: ResMut<TwinSettingsView>) {
    let active_twin = workspace.active_twin.filter(|id| {
        workspace.scope_kind(*id) == Some(lunco_workspace::WorkspaceScopeKind::AuthoredTwin)
    });
    let rows = active_twin
        .and_then(|id| workspace.twin(id))
        .and_then(|twin| twin.manifest.as_ref())
        .map(|manifest| {
            manifest
                .settings
                .iter()
                .filter(|(key, _)| {
                    key.as_str() != lunco_workspace::scene_settings::SCENE_LOAD_DEFAULT_KEY
                        && key.as_str() != lunco_workspace::FINITE_WORLD_ESCAPE_GUARD_KEY
                        && key.as_str() != lunco_workspace::TELEMETRY_MAX_CHANNELS_KEY
                })
                .map(|(key, value)| TwinSettingRow {
                    key: key.clone(),
                    value: value.clone(),
                })
                .collect()
        })
        .unwrap_or_default();
    let next = TwinSettingsView { active_twin, rows };
    if *view != next {
        *view = next;
    }
}

/// Clear settings immediately when their active Twin is closed.
pub(crate) fn clear_on_twin_closed(trigger: On<TwinClosed>, mut view: ResMut<TwinSettingsView>) {
    if view.active_twin == Some(trigger.event().twin) {
        *view = TwinSettingsView::default();
    }
}

/// Workbench panel for inspecting and editing all generic settings authored by
/// the active Twin.
#[derive(Default)]
pub(crate) struct TwinSettingsPanel {
    active_twin: Option<TwinId>,
    query: String,
}

impl Panel for TwinSettingsPanel {
    fn id(&self) -> PanelId {
        TWIN_SETTINGS_PANEL_ID
    }

    fn title(&self) -> String {
        "Twin settings".into()
    }

    fn default_slot(&self) -> PanelSlot {
        PanelSlot::RightInspector
    }

    fn menu_group(&self) -> PanelMenuGroup {
        PanelMenuGroup::Lunica
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx) {
        let view = ctx.resource_expect::<TwinSettingsView>().clone();
        if self.active_twin != view.active_twin {
            self.active_twin = view.active_twin;
            self.query.clear();
        }
        ctx.panel_content_frame().show(ui, |ui| {
            ui.heading("Twin settings");
            ui.label(
                egui::RichText::new("Twin scope · twin.toml [settings]")
                    .weak()
                    .small(),
            );

            let Some(active_twin) = view.active_twin else {
                ui.separator();
                ui.label("No Twin is open.");
                return;
            };
            if let Some(twin) = ctx
                .resource::<WorkspaceResource>()
                .and_then(|workspace| workspace.twin(active_twin))
            {
                ui.label(egui::RichText::new(twin.display_name()).weak().small())
                    .on_hover_text(format!("Twin {}", active_twin.raw()));
            }
            render_shared_scene_setting(ui, ctx, active_twin);
            render_shared_physics_escape_setting(ui, ctx, active_twin);
            render_shared_telemetry_channel_limit(ui, ctx, active_twin);
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Find").strong());
                ui.add(
                    text_editor::singleline(&mut self.query)
                        .hint_text("key or namespace")
                        .desired_width(150.0),
                );
                if !self.query.trim().is_empty()
                    && icon_button(ui, UiIcon::Close, "Clear settings filter").clicked()
                {
                    self.query.clear();
                }
            });
            ui.separator();

            if view.rows.is_empty() {
                ui.label("This Twin has no generic settings.");
                return;
            }

            let query = self.query.clone();
            let mut group = None;
            let mut shown = false;
            for row in &view.rows {
                if !matches_query(&row.key, &query) {
                    continue;
                }
                let next_group = row
                    .key
                    .split_once('.')
                    .map_or("General", |(prefix, _)| prefix);
                if group != Some(next_group) {
                    if group.is_some() {
                        ui.add_space(6.0);
                    }
                    ui.label(egui::RichText::new(next_group).strong());
                    group = Some(next_group);
                }
                render_setting_row(ui, ctx, row);
                shown = true;
            }
            if !shown {
                ui.label("No settings match the current filter.");
            }
        });
    }
}

/// Register system-wide and project settings under their settings submenus.
pub(crate) fn register_workspace_settings_menu(world: &mut World) {
    if let Some(mut menus) = world.get_resource_mut::<WorkbenchMenuRegistry>() {
        menus.register_settings_submenu("General", render_global_settings);
        menus.register_settings_submenu("Project", render_project_settings);
    }
}

/// Both Settings menus edit the same live viewport override, not the scene calibration.
pub(crate) fn render_viewport_exposure(ui: &mut egui::Ui, ctx: &mut MenuCtx) {
    if let Some(mut exposure) = ctx
        .resource::<lunco_render::camera::ViewportExposureSettings>()
        .copied()
    {
        let active_camera = ctx
            .resource::<lunco_viewport_core::SceneViewport>()
            .and_then(|viewport| viewport.active_camera);
        let inherited = active_camera
            .and_then(|camera| ctx.get::<bevy::camera::Exposure>(camera))
            .map_or_else(
                || bevy::camera::Exposure::default().ev100,
                |exposure| exposure.ev100,
            );
        if lunco_workbench_widgets::fixed_exposure_ev100(
            ui,
            "Fixed viewport exposure",
            &mut exposure.ev100,
            f64::from(inherited),
        ) {
            match lunco_render::camera::exposure_multiplier(exposure.ev100) {
                Ok(_) => ctx.set_resource(exposure),
                Err(reason) => {
                    ui.colored_label(ui.visuals().error_fg_color, reason);
                }
            }
        }
        if let Some(ev100) = active_camera
            .and_then(|camera| ctx.get::<lunco_render::camera_image::CameraImageEffects>(camera))
            .and_then(|effects| effects.exposure_ev100)
        {
            ui.weak(format!("The active camera has its own fixed exposure ({ev100} EV100). Turn it off in Image controls… to use this setting."));
        }
    }
}

fn render_global_settings(ui: &mut egui::Ui, ctx: &mut MenuCtx) {
    render_viewport_exposure(ui, ctx);
    let Some(mut settings) = ctx.resource::<SceneLoadingSettings>().cloned() else {
        return;
    };
    if ui
        .checkbox(
            &mut settings.load_default,
            "Load the default scene when opening a Twin",
        )
        .changed()
    {
        ctx.set_resource(settings);
    }
    let Some(mut physics) = ctx.resource::<PhysicsEscapeGuardSettings>().cloned() else {
        return;
    };
    if ui
        .checkbox(
            &mut physics.finite_world_escape_guard,
            "Contain bodies outside finite physics worlds",
        )
        .on_hover_text(
            "By default, dynamic bodies may fly beyond bounds inferred from static colliders. Non-finite physics state is always contained.",
        )
        .changed()
    {
        ctx.set_resource(physics);
    }
    let Some(mut collision) = ctx
        .resource::<lunco_workspace::ContinuousCollisionSettings>()
        .copied()
    else {
        return;
    };
    let speculative = ui
        .checkbox(
            &mut collision.speculative_contacts,
            "Speculative contacts for every moving body",
        )
        .on_hover_text(
            "Applies to bodies and scenes that author no choice. A body's physxRigidBody:enableSpeculativeCCD and its scene's lunco:physics:speculativeByDefault win.",
        )
        .changed();
    let swept = ui
        .checkbox(&mut collision.swept_ccd, "Swept CCD for every moving body")
        .on_hover_text(
            "Applies to bodies that author no choice. A body's physxRigidBody:enableCCD wins, and a scene's physxScene:enableCCD = false disables every sweep.",
        )
        .changed();
    if speculative || swept {
        ctx.set_resource(collision);
    }
    let Some(mut telemetry) = ctx
        .resource::<lunco_telemetry::TelemetrySettings>()
        .copied()
    else {
        return;
    };
    ui.horizontal(|ui| {
        ui.label("Telemetry channel limit");
        if ui
            .add(egui::DragValue::new(&mut telemetry.max_channels).range(0..=usize::MAX))
            .on_hover_text(
                "Maximum number of live telemetry channels retained. A project or Twin may override it.",
            )
            .changed()
        {
            ctx.set_resource(telemetry);
        }
    });
}

/// Edit an optional channel-limit override. Returns the value to commit when
/// the user applies a new limit (`Some(Some(n))`) or restores inheritance
/// (`Some(None)`).
fn channel_limit_override(
    ui: &mut egui::Ui,
    salt: &str,
    current: Option<usize>,
    inherited: usize,
    inherit_label: &str,
    enabled: bool,
) -> Option<Option<usize>> {
    let id = ui.id().with(salt);
    let stored: Option<(Option<usize>, usize)> = ui.data(|data| data.get_temp(id));
    let mut draft = match stored {
        Some((seen, draft)) if seen == current => draft,
        _ => current.unwrap_or(inherited),
    };
    let mut commit = None;
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            // Twin settings store a signed integer, which bounds every scope.
            ui.add(egui::DragValue::new(&mut draft).range(1..=i64::MAX as usize));
            if ui
                .add_enabled(Some(draft) != current, egui::Button::new("Apply"))
                .on_disabled_hover_text("This value is already applied")
                .clicked()
            {
                commit = Some(Some(draft));
            }
            if current.is_some() && ui.button(inherit_label).clicked() {
                commit = Some(None);
            }
        });
    });
    ui.data_mut(|data| data.insert_temp(id, (current, draft)));
    commit
}

fn render_project_settings(ui: &mut egui::Ui, ctx: &mut MenuCtx) {
    let Some(workspace) = ctx.resource::<WorkspaceResource>() else {
        return;
    };
    let Some(id) = workspace.active_twin else {
        ui.label("Open a project to change its settings.");
        return;
    };
    let Some(twin) = workspace.twin(id) else {
        return;
    };
    if twin.manifest.is_none() {
        ui.label("No project is open.");
        return;
    }
    let name = twin
        .manifest
        .as_ref()
        .map(|manifest| manifest.name.as_str())
        .or_else(|| twin.root.file_name().and_then(|name| name.to_str()))
        .unwrap_or("Project")
        .to_owned();
    let shared =
        lunco_workspace::scene_settings::twin_scene_loading_setting(twin.manifest.as_ref());
    let Some(project) = workspace.project_scene_settings(id).cloned() else {
        ui.label("Project settings are unavailable.");
        return;
    };
    let Some(project_physics) = workspace.project_physics_escape_settings(id).cloned() else {
        ui.label("Project physics settings are unavailable.");
        return;
    };
    let Some(project_ui) = workspace.project_ui_settings(id).cloned() else {
        ui.label("Project UI settings are unavailable.");
        return;
    };
    let twin_physics = lunco_workspace::twin_physics_escape_guard_setting(twin.manifest.as_ref());
    let Some(project_telemetry) = workspace.project_telemetry_settings(id).cloned() else {
        ui.label("Project telemetry settings are unavailable.");
        return;
    };
    let twin_telemetry = lunco_workspace::twin_telemetry_max_channels(twin.manifest.as_ref());
    let pending = workspace.project_settings_pending(id);
    let error = workspace.project_settings_error(id).map(str::to_owned);
    let Some(global) = ctx.resource::<SceneLoadingSettings>().cloned() else {
        return;
    };
    let Some(cli) = ctx.resource::<SceneLoadingCli>().copied() else {
        return;
    };
    ui.label(egui::RichText::new(name).weak());
    let inherited = format!(
        "Use app setting ({})",
        scene_choice_label(global.load_default)
    );
    let selected = match project.load_default {
        None => inherited.as_str(),
        Some(value) => scene_choice_label(value),
    };
    let mut value = project.load_default;
    let changed = ui
        .add_enabled_ui(!pending, |ui| {
            crate::render::settings_choice_menu(
                ui,
                format!("Default scene on open: {selected}"),
                &mut value,
                [
                    (None, inherited.clone()),
                    (Some(true), "Load default scene".into()),
                    (Some(false), "Start empty".into()),
                ],
            )
        })
        .inner;
    if changed {
        ctx.trigger_command(
            SetProjectSceneLoading {
                twin: id.raw(),
                value,
            },
            local_user(),
        );
    }
    match shared {
        Ok(Some(value)) => {
            ui.label(format!(
                "The shared Twin setting overrides this project: {}.",
                scene_choice_label(value)
            ));
            if ui.button("Edit Twin setting…").clicked() {
                ctx.trigger(lunco_workbench_core::commands::FocusPanel {
                    id: TWIN_SETTINGS_PANEL_ID.as_str().into(),
                });
                ui.close();
            }
        }
        Ok(None) => {}
        Err(error) => {
            ui.label(error);
        }
    }
    if let Some(value) = cli.0 {
        ui.label(format!("A command-line flag controls scene loading for this run: {}. The saved project scene setting applies when higher-priority overrides are absent.", scene_choice_label(value)));
    }
    if pending {
        ui.label("Saving…");
    }
    if let Some(error) = error.as_deref() {
        ui.label(format!("Could not save project setting: {error}"));
    }
    ui.separator();
    let save_view_layout_selected = match project_ui.restore_view_state {
        None => "On (default)",
        Some(true) => "On",
        Some(false) => "Off",
    };
    let mut save_view_layout = project_ui.restore_view_state;
    let save_view_layout_changed = ui
        .add_enabled_ui(!pending, |ui| {
            crate::render::settings_choice_menu(
                ui,
                format!("Save and restore View layout: {save_view_layout_selected}"),
                &mut save_view_layout,
                [
                    (None, "On (default)".into()),
                    (Some(true), "On".into()),
                    (Some(false), "Off".into()),
                ],
            )
        })
        .inner;
    if save_view_layout_changed {
        ctx.trigger_command(
            SetProjectViewStateRestoration {
                twin: id.raw(),
                value: save_view_layout,
            },
            local_user(),
        );
    }
    ui.label("View layout is saved in this Twin's .lunco folder. Camera views and telemetry graphs reopen with their saved selection and window layout.");
    if ui
        .add_enabled(!pending, egui::Button::new("Reset saved View layout"))
        .on_hover_text(
            "Restore the authored View dock and clear camera, graph, and surface positions.",
        )
        .on_disabled_hover_text("Wait for the pending settings save to finish")
        .clicked()
    {
        ctx.trigger_command(ResetTwinViewLayout { twin: id.raw() }, local_user());
    }
    ui.separator();
    ui.label("Finite world escape containment");
    let Some(system_physics) = ctx.resource::<PhysicsEscapeGuardSettings>() else {
        return;
    };
    let inherited_physics = format!(
        "Use system setting ({})",
        physics_escape_choice_label(system_physics.finite_world_escape_guard)
    );
    let selected_physics = match project_physics.finite_world_escape_guard {
        None => inherited_physics.as_str(),
        Some(value) => physics_escape_choice_label(value),
    };
    let mut physics_value = project_physics.finite_world_escape_guard;
    let physics_changed = ui
        .add_enabled_ui(!pending, |ui| {
            crate::render::settings_choice_menu(
                ui,
                format!("Contain escaped bodies: {selected_physics}"),
                &mut physics_value,
                [
                    (None, inherited_physics.clone()),
                    (Some(true), "Pause escaped objects".into()),
                    (Some(false), "Allow flight beyond finite bounds".into()),
                ],
            )
        })
        .inner;
    if physics_changed {
        ctx.trigger_command(
            SetProjectPhysicsEscapeGuard {
                twin: id.raw(),
                value: physics_value,
            },
            local_user(),
        );
    }
    match twin_physics {
        Ok(Some(value)) => {
            ui.label(format!(
                "The shared Twin setting overrides this project: {}.",
                physics_escape_choice_label(value)
            ));
            if ui.button("Edit Twin physics setting...").clicked() {
                ctx.trigger(lunco_workbench_core::commands::FocusPanel {
                    id: TWIN_SETTINGS_PANEL_ID.as_str().into(),
                });
                ui.close();
            }
        }
        Ok(None) => {}
        Err(error) => {
            ui.label(error);
        }
    }
    ui.separator();
    ui.label("Telemetry channel limit");
    let Some(system_telemetry) = ctx
        .resource::<lunco_telemetry::TelemetrySettings>()
        .copied()
    else {
        return;
    };
    let project_limit = project_telemetry.max_channels;
    match project_limit {
        Some(limit) => ui.weak(format!("This project retains up to {limit} live channels.")),
        None => ui.weak(format!(
            "Using the system setting ({}).",
            system_telemetry.max_channels
        )),
    };
    if let Some(value) = channel_limit_override(
        ui,
        "project_telemetry_channel_limit",
        project_limit,
        system_telemetry.max_channels,
        "Use system setting",
        !pending,
    ) {
        ctx.trigger_command(
            SetProjectTelemetryChannelLimit {
                twin: id.raw(),
                value: value.map(|limit| limit as u64),
            },
            local_user(),
        );
    }
    match twin_telemetry {
        Ok(Some(limit)) => {
            ui.label(format!(
                "The shared Twin setting overrides this project: {limit} channels."
            ));
            if ui.button("Edit Twin telemetry setting...").clicked() {
                ctx.trigger(lunco_workbench_core::commands::FocusPanel {
                    id: TWIN_SETTINGS_PANEL_ID.as_str().into(),
                });
                ui.close();
            }
        }
        Ok(None) => {}
        Err(error) => {
            ui.label(error);
        }
    }
}

fn scene_choice_label(value: bool) -> &'static str {
    if value {
        "Load default scene"
    } else {
        "Start empty"
    }
}

fn physics_escape_choice_label(value: bool) -> &'static str {
    if value {
        "Pause escaped objects"
    } else {
        "Allow flight beyond finite bounds"
    }
}

fn scene_choice(ui: &mut egui::Ui, id: &str, value: &mut Option<bool>, inherited: String) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(match value {
            None => inherited.as_str(),
            Some(value) => scene_choice_label(*value),
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(value, None, inherited);
            ui.selectable_value(value, Some(true), "Load default scene");
            ui.selectable_value(value, Some(false), "Start empty");
        });
}

fn local_user() -> lunco_core::CommandOrigin {
    lunco_core::CommandOrigin::LocalUser {
        session_id: lunco_command_contracts::SessionId::LOCAL,
    }
}

fn render_shared_scene_setting(ui: &mut egui::Ui, ctx: &mut PanelCtx, id: TwinId) {
    let Some(workspace) = ctx.resource::<WorkspaceResource>() else {
        return;
    };
    let Some(twin) = workspace.twin(id) else {
        return;
    };
    let Some(manifest) = twin.manifest.as_ref() else {
        ui.label("No Twin is open.");
        return;
    };
    let current = match lunco_workspace::scene_settings::twin_scene_loading_setting(Some(manifest))
    {
        Ok(value) => value,
        Err(error) => {
            ui.label(error);
            return;
        }
    };
    let project = workspace
        .project_scene_settings(id)
        .and_then(|settings| settings.load_default);
    let Some(global) = ctx.resource::<SceneLoadingSettings>() else {
        return;
    };
    let inherited = project.unwrap_or(global.load_default);
    ui.label(egui::RichText::new("Shared with this Twin").strong());
    ui.label("Default scene on open");
    let mut selected = current;
    scene_choice(
        ui,
        "twin_scene_loading",
        &mut selected,
        format!("Use project setting ({})", scene_choice_label(inherited)),
    );
    if selected != current {
        match selected {
            Some(value) => ctx.trigger_command(
                SetTwinSetting {
                    key: lunco_workspace::scene_settings::SCENE_LOAD_DEFAULT_KEY.into(),
                    value: TwinSettingInput::Bool(value),
                },
                local_user(),
            ),
            None => ctx.trigger_command(
                ResetTwinSetting {
                    key: lunco_workspace::scene_settings::SCENE_LOAD_DEFAULT_KEY.into(),
                },
                local_user(),
            ),
        }
    }
    ui.label("This setting is saved with the Twin and takes precedence over project settings.");
}

fn render_shared_physics_escape_setting(ui: &mut egui::Ui, ctx: &mut PanelCtx, id: TwinId) {
    let Some(workspace) = ctx.resource::<WorkspaceResource>() else {
        return;
    };
    let Some(twin) = workspace.twin(id) else {
        return;
    };
    let Some(manifest) = twin.manifest.as_ref() else {
        ui.label("No Twin is open.");
        return;
    };
    let current = match lunco_workspace::twin_physics_escape_guard_setting(Some(manifest)) {
        Ok(value) => value,
        Err(error) => {
            ui.label(error);
            return;
        }
    };
    let project = workspace
        .project_physics_escape_settings(id)
        .and_then(|settings| settings.finite_world_escape_guard);
    let Some(system) = ctx.resource::<PhysicsEscapeGuardSettings>() else {
        return;
    };
    let inherited = project.unwrap_or(system.finite_world_escape_guard);
    ui.separator();
    ui.label(egui::RichText::new("Shared with this Twin").strong());
    ui.label("Finite world escape containment");
    let mut selected = current;
    scene_choice(
        ui,
        "twin_physics_escape_guard",
        &mut selected,
        format!(
            "Use project/system setting ({})",
            physics_escape_choice_label(inherited)
        ),
    );
    if selected != current {
        match selected {
            Some(value) => ctx.trigger_command(
                SetTwinSetting {
                    key: lunco_workspace::FINITE_WORLD_ESCAPE_GUARD_KEY.into(),
                    value: TwinSettingInput::Bool(value),
                },
                local_user(),
            ),
            None => ctx.trigger_command(
                ResetTwinSetting {
                    key: lunco_workspace::FINITE_WORLD_ESCAPE_GUARD_KEY.into(),
                },
                local_user(),
            ),
        }
    }
    ui.label(
        "Off by default. When enabled, dynamic objects that leave finite static-world bounds are paused; non-finite physics state is always contained.",
    );
}

fn render_shared_telemetry_channel_limit(ui: &mut egui::Ui, ctx: &mut PanelCtx, id: TwinId) {
    let Some(workspace) = ctx.resource::<WorkspaceResource>() else {
        return;
    };
    let Some(manifest) = workspace.twin(id).and_then(|twin| twin.manifest.as_ref()) else {
        return;
    };
    let current = match lunco_workspace::twin_telemetry_max_channels(Some(manifest)) {
        Ok(value) => value,
        Err(error) => {
            ui.label(error);
            return;
        }
    };
    let project = workspace
        .project_telemetry_settings(id)
        .and_then(|settings| settings.max_channels);
    let Some(system) = ctx.resource::<lunco_telemetry::TelemetrySettings>() else {
        return;
    };
    let inherited = lunco_settings::scoped::resolve(system.max_channels, project, None);
    ui.separator();
    ui.label("Telemetry channel limit");
    ui.weak(match current {
        Some(limit) => format!("This Twin retains up to {limit} live channels."),
        None => format!(
            "Using the {} setting ({}).",
            inherited.source.as_str(),
            inherited.value
        ),
    });
    if let Some(value) = channel_limit_override(
        ui,
        "twin_telemetry_channel_limit",
        current,
        inherited.value,
        "Use project/system setting",
        true,
    ) {
        match value {
            Some(limit) => ctx.trigger_command(
                SetTwinSetting {
                    key: lunco_workspace::TELEMETRY_MAX_CHANNELS_KEY.into(),
                    value: TwinSettingInput::Integer(limit as i64),
                },
                local_user(),
            ),
            None => ctx.trigger_command(
                ResetTwinSetting {
                    key: lunco_workspace::TELEMETRY_MAX_CHANNELS_KEY.into(),
                },
                local_user(),
            ),
        }
    }
}

fn matches_query(key: &str, query: &str) -> bool {
    let query = query.trim();
    query.is_empty() || key.to_lowercase().contains(&query.to_lowercase())
}

fn render_setting_row(ui: &mut egui::Ui, ctx: &mut PanelCtx, row: &TwinSettingRow) {
    ui.horizontal(|ui| {
        let label = ui.label(lunco_core::humanize_identifier(&row.key));
        label.on_hover_text(format!("{} · saved with this Twin", row.key));
        let mut changed = None;
        match &row.value {
            TwinSettingValue::Bool(current) => {
                let mut value = *current;
                if ui.checkbox(&mut value, "enabled").changed() {
                    changed = Some(TwinSettingInput::Bool(value));
                }
            }
            TwinSettingValue::Integer(current) => {
                let mut value = *current;
                if ui.add(egui::DragValue::new(&mut value)).changed() {
                    changed = Some(TwinSettingInput::Integer(value));
                }
            }
            TwinSettingValue::Number(current) => {
                let mut value = *current;
                if ui.add(egui::DragValue::new(&mut value)).changed() {
                    changed = Some(TwinSettingInput::Number(value));
                }
            }
            TwinSettingValue::Text(current) => {
                let mut value = current.clone();
                if ui
                    .add(text_editor::singleline(&mut value).desired_width(150.0))
                    .changed()
                {
                    changed = Some(TwinSettingInput::Text(value));
                }
            }
        }
        if ui
            .small_button("Reset")
            .on_hover_text("Remove this value and use the setting's authored default")
            .clicked()
        {
            ctx.trigger(ResetTwinSetting {
                key: row.key.clone(),
            });
        } else if let Some(value) = changed {
            ctx.trigger(SetTwinSetting {
                key: row.key.clone(),
                value,
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::matches_query;

    #[test]
    fn settings_filter_matches_keys_and_namespaces_case_insensitively() {
        assert!(matches_query("ui.camera_status", "CAMERA"));
        assert!(matches_query("ui.camera_status", "ui."));
        assert!(!matches_query("ui.camera_status", "modelica"));
        assert!(matches_query("ui.camera_status", "  "));
    }
}
