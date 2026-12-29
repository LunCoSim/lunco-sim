//! Data of the Twin settings panel, and the General and Project settings pages.
//!
//! `assets/ui/twin_settings.html` shows the `lunco.workbench.twin_settings`
//! namespace that [`publish_twin_settings`] fills. Its controls edit the
//! application form of the same name, and the `runtime_ui` action policy turns
//! an edit into [`EditTwinSetting`] or `ResetTwinSetting`.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{CommandOutcome, CommandResults};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_hooks::HookValue;
use lunco_render::camera::ViewportExposureSettings;
use lunco_telemetry::TelemetrySettings;
use lunco_twin::{TwinManifest, TwinSettingValue};
use lunco_ui::RuntimeUiForms;
use lunco_ui::property_panel::{Limits, Rows, change};
use lunco_ui::settings_panel::register_settings_page;
use lunco_workbench_core::PanelCtx;
use lunco_workbench_core::commands::{FocusPanel, ResetTwinViewLayout};
use lunco_workspace::{
    ContinuousCollisionSettings, FINITE_WORLD_ESCAPE_GUARD_KEY, PhysicsEscapeGuardSettings,
    SceneLoadingCli, SceneLoadingSettings, SetProjectPhysicsEscapeGuard, SetProjectSceneLoading,
    SetProjectTelemetryChannelLimit, SetProjectViewStateRestoration, TELEMETRY_MAX_CHANNELS_KEY,
    TwinId, WorkspaceResource, scene_settings::SCENE_LOAD_DEFAULT_KEY,
};

use crate::{PanelId, WorkbenchSnapshot};

/// Panel id, exposure namespace and form id.
const TWIN_SETTINGS: &str = "lunco.workbench.twin_settings";
/// Stable panel id for the Twin-scoped settings editor.
pub(crate) const TWIN_SETTINGS_PANEL_ID: PanelId = PanelId(TWIN_SETTINGS);
/// Settings with a control of their own, above the generic list.
const SHARED_KEYS: [&str; 3] = [
    SCENE_LOAD_DEFAULT_KEY,
    FINITE_WORLD_ESCAPE_GUARD_KEY,
    TELEMETRY_MAX_CHANNELS_KEY,
];

/// Change one setting of the active Twin from the text of a form field. The
/// text is read as the type the setting has; an unusable one is refused and
/// changes nothing.
#[lunco_core::Command(default, window)]
pub struct EditTwinSetting {
    /// The key in `[settings]` of `twin.toml`.
    pub key: String,
    /// The new value as text: `true`, `12`, `0.5` or any text.
    pub value: String,
}

/// The edit in progress and why the last one was refused.
#[derive(Resource, Default)]
struct TwinSettingEdits {
    pending: Vec<u64>,
    error: Option<String>,
    /// The form shows a value the Twin does not have.
    revert: bool,
}

fn active_manifest(workspace: &WorkspaceResource) -> Option<(TwinId, &TwinManifest)> {
    let id = workspace.active_twin.filter(|id| {
        workspace.scope_kind(*id) == Some(lunco_workspace::WorkspaceScopeKind::AuthoredTwin)
    })?;
    Some((id, workspace.twin(id)?.manifest.as_ref()?))
}

/// Read `text` as the type setting `key` has.
fn typed_setting(manifest: &TwinManifest, key: &str, text: &str) -> Result<HookValue, String> {
    let kind = match lunco_twin::declared_twin_setting(key) {
        Some(declaration) => declaration.kind,
        None => manifest
            .setting(key)
            .map(lunco_twin::TwinSettingKind::of)
            .ok_or_else(|| format!("this Twin has no setting `{key}`"))?,
    };
    let unusable = || format!("{key} must be {}, not `{text}`", kind.name());
    match kind {
        lunco_twin::TwinSettingKind::Bool => text.parse().map(HookValue::Bool).ok(),
        lunco_twin::TwinSettingKind::Integer => text.parse().map(HookValue::Int).ok(),
        lunco_twin::TwinSettingKind::Number => text
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite())
            .map(HookValue::Float),
        lunco_twin::TwinSettingKind::Text => Some(HookValue::str(text)),
    }
    .ok_or_else(unusable)
}

#[lunco_core::on_command(EditTwinSetting)]
fn on_edit_twin_setting(
    trigger: On<EditTwinSetting>,
    workspace: Res<WorkspaceResource>,
    mut edits: ResMut<TwinSettingEdits>,
    mut ids: ResMut<lunco_api::executor::ApiIdCounter>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let edit = trigger.event();
    let value = active_manifest(&workspace)
        .ok_or_else(|| "no Twin is open".to_owned())
        .and_then(|(_, manifest)| typed_setting(manifest, &edit.key, &edit.value));
    let value = match value {
        Ok(value) => value,
        Err(error) => {
            edits.error = Some(error.clone());
            edits.revert = true;
            return Err(error);
        }
    };
    let id = ids.next_id();
    edits.pending.push(id);
    commands.trigger(lunco_api::executor::ApiCommandEvent {
        command: "SetTwinSetting".to_owned(),
        params: HookValue::map([("key", HookValue::str(edit.key.clone())), ("value", value)]),
        id,
        correlation_id: None,
        origin: Some(local_user()),
    });
    Ok(Ack::new(OpId::new()))
}

lunco_core::register_commands!(on_edit_twin_setting);

/// Learn what became of the edits. A refused one gives the field its value back.
fn settle_edits(results: Res<CommandResults>, mut edits: ResMut<TwinSettingEdits>) {
    if edits.pending.is_empty() {
        return;
    }
    let edits = &mut *edits;
    edits.pending.retain(|id| {
        match results.get(*id) {
            Some(CommandOutcome::Rejected(reason)) => {
                edits.error = Some(reason.to_string());
                edits.revert = true;
            }
            Some(CommandOutcome::Failed(reason)) => {
                edits.error = Some(reason.to_string());
                edits.revert = true;
            }
            Some(CommandOutcome::Succeeded(_)) => edits.error = None,
            Some(CommandOutcome::Pending) | None => return true,
        }
        false
    });
}

/// The settings the panel was last given, to tell a change of the Twin from an
/// edit still in its form.
#[derive(Default, PartialEq)]
struct ShownSettings {
    twin: Option<TwinId>,
    values: std::collections::BTreeMap<String, TwinSettingValue>,
}

/// The rows of a three-way choice: inherit, on and off.
fn choice_rows(inherited: String, label: impl Fn(bool) -> &'static str) -> ExposureValue {
    let row = |key: &str, label: String| {
        ExposureValue::Map(vec![
            ("key".to_owned(), key.into()),
            ("label".to_owned(), label.into()),
        ])
    };
    ExposureValue::Array(vec![
        row("inherit", inherited),
        row("true", label(true).to_owned()),
        row("false", label(false).to_owned()),
    ])
}

fn due(
    workbench: Option<Res<WorkbenchSnapshot>>,
    workspace: Res<WorkspaceResource>,
    mut shown_twin: Local<Option<TwinId>>,
) -> bool {
    // A hidden panel gives up the settings of a Twin that closed.
    let changed = *shown_twin != workspace.active_twin;
    *shown_twin = workspace.active_twin;
    changed || workbench.is_some_and(|w| w.is_panel_visible(TWIN_SETTINGS_PANEL_ID))
}

#[allow(clippy::too_many_arguments)]
fn publish_twin_settings(
    mut exposures: ResMut<EngineExposures>,
    mut forms: ResMut<RuntimeUiForms>,
    mut edits: ResMut<TwinSettingEdits>,
    workspace: Res<WorkspaceResource>,
    scene: Res<SceneLoadingSettings>,
    physics: Res<PhysicsEscapeGuardSettings>,
    telemetry: Option<Res<lunco_telemetry::TelemetrySettings>>,
    mut shown: Local<ShownSettings>,
) {
    exposures.retain_across_scenes(TWIN_SETTINGS);
    let mut surface = exposures.writer(TWIN_SETTINGS);
    surface.visible(true);
    let Some((id, manifest)) = active_manifest(&workspace) else {
        if shown.twin.is_some() {
            *shown = ShownSettings::default();
            *edits = TwinSettingEdits::default();
            forms.retain_application_fields(TWIN_SETTINGS, |_| false);
        }
        surface.clear_properties();
        surface.property("state", "no_twin");
        return;
    };
    let project_scene = workspace
        .project_scene_settings(id)
        .and_then(|settings| settings.load_default);
    let project_guard = workspace
        .project_physics_escape_settings(id)
        .and_then(|settings| settings.finite_world_escape_guard);
    let system_limit = telemetry.map_or_else(
        || lunco_telemetry::TelemetrySettings::default().max_channels,
        |telemetry| telemetry.max_channels,
    );
    let inherited_limit = lunco_settings::scoped::resolve(
        system_limit,
        workspace
            .project_telemetry_settings(id)
            .and_then(|settings| settings.max_channels),
        None,
    );
    let own_scene = lunco_workspace::scene_settings::twin_scene_loading_setting(Some(manifest));
    let own_guard = lunco_workspace::twin_physics_escape_guard_setting(Some(manifest));
    let own_limit = lunco_workspace::twin_telemetry_max_channels(Some(manifest));

    // Give the form the Twin's values when they change, not while they are
    // edited.
    let current = ShownSettings {
        twin: Some(id),
        values: manifest.settings.clone().into_iter().collect(),
    };
    if *shown != current || edits.revert {
        if shown.twin != current.twin {
            forms.retain_application_fields(TWIN_SETTINGS, |_| false);
            forms.publish_application(TWIN_SETTINGS, [("query", String::new())]);
            *edits = TwinSettingEdits::default();
        }
        edits.revert = false;
        forms.retain_application_fields(TWIN_SETTINGS, |field| {
            field
                .strip_prefix("value:")
                .is_none_or(|key| current.values.contains_key(key))
        });
        let choice = |own: &Result<Option<bool>, String>| match own {
            Ok(Some(value)) => value.to_string(),
            _ => "inherit".to_owned(),
        };
        let limit = match own_limit {
            Ok(Some(limit)) => limit,
            _ => inherited_limit.value,
        };
        let fields: Vec<(String, String)> = current
            .values
            .iter()
            .filter(|(key, _)| !SHARED_KEYS.contains(&key.as_str()))
            .map(|(key, value)| (format!("value:{key}"), setting_text(value)))
            .collect();
        forms.publish_application(
            TWIN_SETTINGS,
            [
                ("default_scene", choice(&own_scene)),
                ("escape_guard", choice(&own_guard)),
                ("channel_limit", limit.to_string()),
            ]
            .into_iter()
            .chain(
                fields
                    .iter()
                    .map(|(field, text)| (field.as_str(), text.clone())),
            ),
        );
        *shown = current;
    }

    let query = forms
        .application_value(TWIN_SETTINGS, "query")
        .unwrap_or_default();
    let (rows, total) = setting_rows(&shown.values, query);
    surface.property("state", "open");
    surface.property(
        "list",
        match (total, rows.len()) {
            (0, _) => "empty",
            (_, 0) => "no_match",
            _ => "shown",
        },
    );
    surface.property("settings", ExposureValue::Array(rows));
    surface.property(
        "twin",
        workspace
            .twin(id)
            .map(|twin| twin.display_name().to_string())
            .unwrap_or_default(),
    );
    surface.property(
        "scene_options",
        choice_rows(
            format!(
                "Use project setting ({})",
                scene_choice_label(project_scene.unwrap_or(scene.load_default))
            ),
            scene_choice_label,
        ),
    );
    surface.property(
        "guard_options",
        choice_rows(
            format!(
                "Use project/system setting ({})",
                physics_escape_choice_label(
                    project_guard.unwrap_or(physics.finite_world_escape_guard)
                )
            ),
            physics_escape_choice_label,
        ),
    );
    surface.property(
        "limit_note",
        match own_limit {
            Ok(Some(limit)) => format!("This Twin retains up to {limit} live channels."),
            _ => format!(
                "Using the {} setting ({}).",
                inherited_limit.source.as_str(),
                inherited_limit.value
            ),
        },
    );
    surface.property("limit_own", !matches!(own_limit, Ok(None)));
    let problems: Vec<String> = [own_scene.err(), own_guard.err(), own_limit.err()]
        .into_iter()
        .flatten()
        .chain(edits.error.clone())
        .collect();
    surface.property("has_problem", !problems.is_empty());
    surface.property("problem", problems.join("\n"));
}

fn setting_text(value: &TwinSettingValue) -> String {
    match value {
        TwinSettingValue::Bool(value) => value.to_string(),
        TwinSettingValue::Integer(value) => value.to_string(),
        TwinSettingValue::Number(value) => value.to_string(),
        TwinSettingValue::Text(value) => value.clone(),
    }
}

/// The list rows that match `query`, each group under its heading, and how many
/// settings the list has without the filter.
fn setting_rows(
    values: &std::collections::BTreeMap<String, TwinSettingValue>,
    query: &str,
) -> (Vec<ExposureValue>, usize) {
    let row = |fields: &[(&str, String)]| {
        ExposureValue::Map(
            fields
                .iter()
                .map(|(name, text)| ((*name).to_owned(), text.clone().into()))
                .collect(),
        )
    };
    let listed = values
        .iter()
        .filter(|(key, _)| !SHARED_KEYS.contains(&key.as_str()));
    let total = listed.clone().count();
    let mut rows = Vec::new();
    let mut group = None;
    for (key, value) in listed.filter(|(key, _)| matches_query(key, query)) {
        let next = key.split_once('.').map_or("General", |(prefix, _)| prefix);
        if group != Some(next) {
            rows.push(row(&[
                ("key", format!("group:{next}")),
                ("kind", "group".to_owned()),
                ("label", next.to_owned()),
            ]));
            group = Some(next);
        }
        let kind = match value {
            TwinSettingValue::Bool(_) => "flag",
            TwinSettingValue::Integer(_) => "whole",
            TwinSettingValue::Number(_) => "number",
            TwinSettingValue::Text(_) => "text",
        };
        rows.push(row(&[
            ("key", format!("setting:{key}")),
            ("kind", kind.to_owned()),
            ("setting", key.clone()),
            ("field", format!("value:{key}")),
            ("label", lunco_core::humanize_identifier(key)),
        ]));
    }
    (rows, total)
}

pub(crate) fn install(app: &mut App) {
    use lunco_core::AppSceneExt;
    lunco_api::ensure_command_core(app);
    register_all_commands(app);
    app.init_scene_resource::<EngineExposures>();
    app.init_resource::<TwinSettingEdits>()
        .init_resource::<RuntimeUiForms>()
        .add_systems(
            Update,
            (
                settle_edits,
                publish_twin_settings
                    .run_if(lunco_exposure_core::publication_due())
                    .run_if(due),
            )
                .chain()
                .after(crate::WorkbenchSnapshotPublishSet),
        );
    register_settings_page(app, "general", "General", general_rows);
    register_settings_page(app, "project", "Project", project_rows);
}

/// The fixed exposure of the 3D view, not the calibration of the scene. The
/// General and Graphics pages both show it.
pub(crate) fn exposure_rows(rows: &mut Rows, ctx: &PanelCtx) {
    let Some(settings) = ctx.resource::<ViewportExposureSettings>() else {
        return;
    };
    let camera = ctx
        .resource::<lunco_viewport_core::SceneViewport>()
        .and_then(|viewport| viewport.active_camera);
    let inherited = f64::from(
        camera
            .and_then(|camera| ctx.get::<bevy::camera::Exposure>(camera))
            .copied()
            .unwrap_or_default()
            .ev100,
    );
    rows.flag(
        "fixed_exposure",
        "Fixed viewport exposure",
        settings.ev100.is_some(),
        change(move |settings: &mut ViewportExposureSettings, on: bool| {
            settings.ev100 = on.then_some(inherited);
        }),
    );
    if let Some(ev100) = settings.ev100 {
        rows.hint("Lower EV100 brightens the image. Higher EV100 darkens it.")
            .number(
                "ev100",
                "Exposure",
                ev100,
                Limits::free(0.1)
                    .within(Some(-100.0), Some(100.0))
                    .unit("EV100"),
                change(|settings: &mut ViewportExposureSettings, ev100| {
                    settings.ev100 = Some(ev100);
                }),
            );
        if ev100 != inherited {
            rows.action(
                "reset_exposure",
                &format!("Reset to the inherited {inherited:.1} EV100"),
                move |ctx| {
                    ctx.set_resource(ViewportExposureSettings {
                        ev100: Some(inherited),
                    })
                },
            );
        }
    }
    if let Some(ev100) = camera
        .and_then(|camera| ctx.get::<lunco_render::camera_image::CameraImageEffects>(camera))
        .and_then(|effects| effects.exposure_ev100)
    {
        rows.note(format!("The active camera has its own fixed exposure ({ev100} EV100). Turn it off in Image controls… to use this setting."));
    }
}

fn general_rows(rows: &mut Rows, ctx: &mut PanelCtx) {
    exposure_rows(rows, ctx);
    if let Some(settings) = ctx.resource::<SceneLoadingSettings>() {
        rows.flag(
            "load_default",
            "Load the default scene when opening a Twin",
            settings.load_default,
            change(|settings: &mut SceneLoadingSettings, on| settings.load_default = on),
        );
    }
    if let Some(settings) = ctx.resource::<PhysicsEscapeGuardSettings>() {
        rows.hint("By default, dynamic bodies may fly beyond bounds inferred from static colliders. Non-finite physics state is always contained.")
            .flag(
                "finite_world_escape_guard",
                "Contain bodies outside finite physics worlds",
                settings.finite_world_escape_guard,
                change(|settings: &mut PhysicsEscapeGuardSettings, on| {
                    settings.finite_world_escape_guard = on;
                }),
            );
    }
    if let Some(settings) = ctx.resource::<ContinuousCollisionSettings>() {
        rows.hint("Applies to bodies and scenes that author no choice. A body's physxRigidBody:enableSpeculativeCCD and its scene's lunco:physics:speculativeByDefault win.")
            .flag(
                "speculative_contacts",
                "Speculative contacts for every moving body",
                settings.speculative_contacts,
                change(|settings: &mut ContinuousCollisionSettings, on| {
                    settings.speculative_contacts = on;
                }),
            );
        rows.hint("Applies to bodies that author no choice. A body's physxRigidBody:enableCCD wins, and a scene's physxScene:enableCCD = false disables every sweep.")
            .flag(
                "swept_ccd",
                "Swept CCD for every moving body",
                settings.swept_ccd,
                change(|settings: &mut ContinuousCollisionSettings, on| settings.swept_ccd = on),
            );
    }
    if let Some(settings) = ctx.resource::<TelemetrySettings>() {
        rows.hint("Maximum number of live telemetry channels retained. A project or Twin may override it.")
            .number(
                "max_channels",
                "Telemetry channel limit",
                settings.max_channels,
                Limits::free(1.0),
                change(|settings: &mut TelemetrySettings, limit| settings.max_channels = limit),
            );
    }
}

/// Say that the shared Twin setting wins, with the way to it.
fn twin_override<T>(
    rows: &mut Rows,
    name: &str,
    shared: Result<Option<T>, String>,
    describe: impl Fn(T) -> String,
) {
    match shared {
        Ok(Some(value)) => {
            let value = describe(value);
            rows.note(format!(
                "The shared Twin setting overrides this project: {value}."
            ));
            rows.action(name, "Edit Twin setting…", |ctx| {
                ctx.trigger(FocusPanel {
                    id: TWIN_SETTINGS.into(),
                });
            });
        }
        Ok(None) => {}
        Err(error) => rows.problem(error),
    }
}

fn project_rows(rows: &mut Rows, ctx: &mut PanelCtx) {
    let Some(workspace) = ctx.resource::<WorkspaceResource>() else {
        return;
    };
    let Some(id) = workspace.active_twin else {
        rows.note("Open a project to change its settings.");
        return;
    };
    let Some(manifest) = workspace.twin(id).and_then(|twin| twin.manifest.as_ref()) else {
        rows.note("No project is open.");
        return;
    };
    rows.note(&manifest.name);
    if workspace.project_settings_pending(id) {
        rows.note("Saving…");
    }
    if let Some(error) = workspace.project_settings_error(id) {
        rows.problem(format!("Could not save project setting: {error}"));
    }
    let twin = id.raw();
    if let (Some(project), Some(app)) = (
        workspace.project_scene_settings(id),
        ctx.resource::<SceneLoadingSettings>(),
    ) {
        rows.pick(
            "load_default",
            "Default scene on open",
            &project.load_default,
            inheritable("Use app setting", app.load_default, scene_choice_label),
            move |ctx, value| {
                ctx.trigger_command(SetProjectSceneLoading { twin, value }, local_user());
            },
        );
        let shared = lunco_workspace::scene_settings::twin_scene_loading_setting(Some(manifest));
        twin_override(rows, "edit_twin_scene", shared, |value| {
            scene_choice_label(value).to_owned()
        });
        if let Some(value) = ctx.resource::<SceneLoadingCli>().and_then(|cli| cli.0) {
            rows.note(format!("A command-line flag controls scene loading for this run: {}. The saved project scene setting applies when higher-priority overrides are absent.", scene_choice_label(value)));
        }
    }
    if let Some(project) = workspace.project_ui_settings(id) {
        rows.pick(
            "restore_view_state",
            "Save and restore View layout",
            &project.restore_view_state,
            [
                (None, "On (default)".to_owned()),
                (Some(true), "On".to_owned()),
                (Some(false), "Off".to_owned()),
            ],
            move |ctx, value| {
                ctx.trigger_command(SetProjectViewStateRestoration { twin, value }, local_user());
            },
        );
        rows.note("View layout is saved in this Twin's .lunco folder. Camera views and telemetry graphs reopen with their saved selection and window layout.");
        rows.hint("Restore the authored View dock and clear camera, graph, and surface positions.")
            .action("reset_view_layout", "Reset saved View layout", move |ctx| {
                ctx.trigger_command(ResetTwinViewLayout { twin }, local_user());
            });
    }
    if let (Some(project), Some(app)) = (
        workspace.project_physics_escape_settings(id),
        ctx.resource::<PhysicsEscapeGuardSettings>(),
    ) {
        rows.pick(
            "escape_guard",
            "Bodies that leave a finite world",
            &project.finite_world_escape_guard,
            inheritable(
                "Use system setting",
                app.finite_world_escape_guard,
                physics_escape_choice_label,
            ),
            move |ctx, value| {
                ctx.trigger_command(SetProjectPhysicsEscapeGuard { twin, value }, local_user());
            },
        );
        let shared = lunco_workspace::twin_physics_escape_guard_setting(Some(manifest));
        twin_override(rows, "edit_twin_physics", shared, |value| {
            physics_escape_choice_label(value).to_owned()
        });
    }
    if let (Some(project), Some(app)) = (
        workspace.project_telemetry_settings(id),
        ctx.resource::<TelemetrySettings>(),
    ) {
        // Twin settings store a signed integer, which bounds every scope.
        rows.number(
            "max_channels",
            "Telemetry channel limit",
            project.max_channels.unwrap_or(app.max_channels),
            Limits::free(1.0).within(Some(1.0), Some(i64::MAX as f64)),
            move |ctx, limit| {
                let value = Some(limit as u64);
                ctx.trigger_command(
                    SetProjectTelemetryChannelLimit { twin, value },
                    local_user(),
                );
            },
        );
        if project.max_channels.is_some() {
            let label = format!("Use system setting ({})", app.max_channels);
            rows.action("inherit_max_channels", &label, move |ctx| {
                let value = None;
                ctx.trigger_command(
                    SetProjectTelemetryChannelLimit { twin, value },
                    local_user(),
                );
            });
        } else {
            rows.note("This is the system setting.");
        }
        let shared = lunco_workspace::twin_telemetry_max_channels(Some(manifest));
        twin_override(rows, "edit_twin_telemetry", shared, |limit| {
            format!("{limit} channels")
        });
    }
}

/// The three choices of a project: the wider setting, on and off.
fn inheritable(
    inherit: &str,
    inherited: bool,
    label: fn(bool) -> &'static str,
) -> [(Option<bool>, String); 3] {
    [
        (None, format!("{inherit} ({})", label(inherited))),
        (Some(true), label(true).to_owned()),
        (Some(false), label(false).to_owned()),
    ]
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

fn local_user() -> lunco_core::CommandOrigin {
    lunco_core::CommandOrigin::LocalUser {
        session_id: lunco_command_contracts::SessionId::LOCAL,
    }
}

fn matches_query(key: &str, query: &str) -> bool {
    let query = query.trim();
    query.is_empty() || key.to_lowercase().contains(&query.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_filter_matches_keys_and_namespaces_case_insensitively() {
        assert!(matches_query("ui.camera_status", "CAMERA"));
        assert!(matches_query("ui.camera_status", "ui."));
        assert!(!matches_query("ui.camera_status", "modelica"));
        assert!(matches_query("ui.camera_status", "  "));
    }

    #[test]
    fn the_list_groups_settings_and_leaves_out_those_with_their_own_control() {
        let values = [
            ("alpha", TwinSettingValue::Integer(3)),
            (SCENE_LOAD_DEFAULT_KEY, TwinSettingValue::Bool(true)),
            ("ui.camera_status", TwinSettingValue::Bool(false)),
        ]
        .map(|(key, value)| (key.to_owned(), value))
        .into();
        let kinds = |query: &str| -> (Vec<String>, usize) {
            let (rows, total) = setting_rows(&values, query);
            let kinds = rows
                .iter()
                .map(|row| match row {
                    ExposureValue::Map(fields) => fields[1].1.render(),
                    other => panic!("{other:?} is not a row"),
                })
                .collect();
            (kinds, total)
        };
        let owned = |kinds: &[&str]| kinds.iter().map(|kind| (*kind).to_owned()).collect();
        assert_eq!(kinds(""), (owned(&["group", "whole", "group", "flag"]), 2));
        assert_eq!(kinds("camera"), (owned(&["group", "flag"]), 2));
        assert_eq!(kinds("nothing"), (Vec::new(), 2));
    }

    #[test]
    fn an_edit_is_read_as_the_type_the_setting_has() {
        let mut manifest = TwinManifest {
            settings: [
                ("count".to_owned(), TwinSettingValue::Integer(1)),
                ("ratio".to_owned(), TwinSettingValue::Number(0.5)),
            ]
            .into(),
            ..TwinManifest::new("test")
        };
        assert_eq!(
            typed_setting(&manifest, "count", "9007199254740993"),
            Ok(HookValue::Int(9_007_199_254_740_993))
        );
        assert!(typed_setting(&manifest, "count", "1.5").is_err());
        assert_eq!(
            typed_setting(&manifest, "ratio", "2"),
            Ok(HookValue::Float(2.0))
        );
        assert!(typed_setting(&manifest, "missing", "2").is_err());
        manifest.settings.clear();
        assert!(typed_setting(&manifest, SCENE_LOAD_DEFAULT_KEY, "yes").is_err());
    }
}
