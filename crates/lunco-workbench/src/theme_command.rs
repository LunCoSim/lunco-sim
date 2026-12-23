//! Theme selection: the `ui.theme.select` policy, the `SetTheme` command and
//! the persisted theme name.
//!
//! A theme is the bundled system stylesheet with the layers the policy returns
//! cascaded over it. Which names exist, what each one layers and how a Twin
//! changes colors are policy; this module loads the stylesheets and applies
//! them to [`Theme`].

use std::collections::BTreeMap;

use bevy::prelude::*;
use lunco_assets_runtime::{TextAsset, TwinAssetMounted};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_hooks::HookValue;
use lunco_settings::{AppSettingsExt, SettingsSection};
use lunco_theme::{DiagramPresentationSettings, SYSTEM_STYLESHEET, Theme};
use lunco_workspace::{TwinClosed, TwinId, WorkspaceResource};
use serde::{Deserialize, Serialize};

const SELECT: &str = "ui.theme.select";

lunco_hooks::declare_hook! {
    id: SELECT,
    owner: "lunco-workbench",
    description: "Choose the offered themes and the stylesheets layered over the system theme.",
    signature: [facts: Map], output: Map,
    deterministic: false, required: false, installable: true,
}

/// The user's theme name, stored under the `"theme"` key of `settings.json`.
/// `None` leaves the choice to the policy.
#[derive(Resource, Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct ThemePreference {
    pub name: Option<String>,
}

impl SettingsSection for ThemePreference {
    const KEY: &'static str = "theme";
}

/// One theme the policy offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeChoice {
    pub id: String,
    pub label: String,
}

/// The current policy decision and its stylesheet loads.
#[derive(Resource, Default)]
pub struct ThemeSelection {
    /// A name applied without touching the persisted preference: a film scene
    /// declaring "this take records dark" leaves the operator's setting alone.
    session: Option<String>,
    selected: Option<String>,
    choices: Vec<ThemeChoice>,
    layers: Vec<(String, Handle<TextAsset>)>,
    observed: Option<Revision>,
    /// A decision or a stylesheet change that [`Theme`] does not show yet.
    pending: bool,
    error: Option<String>,
    mounted: BTreeMap<u64, String>,
}

impl ThemeSelection {
    /// The name the policy selected.
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// The names the policy offers, in menu order.
    pub fn choices(&self) -> &[ThemeChoice] {
        &self.choices
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Revision {
    requested: Option<String>,
    policy: u64,
    twin: Option<(u64, String)>,
}

/// Select a theme by one of the names the theme policy offers.
#[Command(default, window)]
pub struct SetTheme {
    pub name: String,
    /// `false` = apply for this session only, leave `settings.json` alone.
    /// Default `true`.
    pub persist: Option<bool>,
}

/// Configure native diagram presentation through the UI settings owner.
/// Omitted fields retain their current preference.
#[Command(default, window)]
pub struct ConfigureDiagramPresentation {
    pub show_controls: Option<bool>,
    pub semantic_zoom: Option<bool>,
    pub use_authored_colors: Option<bool>,
    pub show_hover_values: Option<bool>,
}

#[on_command(ConfigureDiagramPresentation)]
fn on_configure_diagram_presentation(
    trigger: On<ConfigureDiagramPresentation>,
    mut settings: ResMut<DiagramPresentationSettings>,
) {
    let request = trigger.event();
    let mut next = settings.clone();
    if let Some(value) = request.semantic_zoom {
        next.semantic_zoom = value;
    }
    if let Some(value) = request.show_controls {
        next.show_controls = value;
    }
    if let Some(value) = request.use_authored_colors {
        next.use_authored_colors = value;
    }
    if let Some(value) = request.show_hover_values {
        next.show_hover_values = value;
    }
    settings.set_if_neq(next);
}

#[on_command(SetTheme)]
fn on_set_theme(
    trigger: On<SetTheme>,
    mut selection: ResMut<ThemeSelection>,
    mut preference: ResMut<ThemePreference>,
) -> Result<Ack, String> {
    let request = trigger.event();
    if !selection.choices.iter().any(|c| c.id == request.name) {
        let offered: Vec<_> = selection.choices.iter().map(|c| c.id.as_str()).collect();
        let message = format!(
            "unknown theme `{}`; the theme policy offers [{}]",
            request.name,
            offered.join(", ")
        );
        warn!("[theme] {message}");
        return Err(message);
    }
    let name = Some(request.name.clone());
    if request.persist == Some(false) {
        selection.session = name;
    } else {
        selection.session = None;
        preference.set_if_neq(ThemePreference { name });
    }
    Ok(Ack::new(OpId::new()))
}

fn record_twin_mount(trigger: On<TwinAssetMounted>, mut selection: ResMut<ThemeSelection>) {
    let event = trigger.event();
    selection
        .mounted
        .insert(event.twin.raw(), event.authority.clone());
}

/// Retire a closed Twin's theme before anything can draw with them again.
fn retire_twin(
    trigger: On<TwinClosed>,
    mut selection: ResMut<ThemeSelection>,
    mut theme: ResMut<Theme>,
) {
    let twin = trigger.event().twin.raw();
    selection.mounted.remove(&twin);
    if selection
        .observed
        .as_ref()
        .and_then(|r| r.twin.as_ref())
        .is_some_and(|(owner, _)| *owner == twin)
    {
        selection.session = None;
        selection.layers.clear();
        selection.observed = None;
        theme.adopt(Theme::default());
    }
}

fn facts(
    requested: Option<&str>,
    twin: Option<&(u64, String)>,
    workspace: Option<&WorkspaceResource>,
) -> HookValue {
    let twin = twin.map_or(HookValue::Unit, |(id, authority)| {
        let mut stylesheets: Vec<String> = workspace
            .and_then(|workspace| workspace.twin(TwinId::new(*id)))
            .map(|twin| {
                twin.files()
                    .iter()
                    .filter(|file| file.relative_path.extension().is_some_and(|e| e == "css"))
                    .map(|file| file.relative_path.to_string_lossy().replace('\\', "/"))
                    .collect()
            })
            .unwrap_or_default();
        stylesheets.sort();
        HookValue::map([
            (
                "root_uri",
                HookValue::str(lunco_assets_core::twin_uri(authority, "")),
            ),
            (
                "stylesheets",
                HookValue::Array(stylesheets.into_iter().map(HookValue::str).collect()),
            ),
        ])
    });
    HookValue::map([
        (
            "preference",
            requested.map_or(HookValue::Unit, HookValue::str),
        ),
        ("twin", twin),
    ])
}

struct Decision {
    selected: String,
    choices: Vec<ThemeChoice>,
    stylesheets: Vec<String>,
}

fn parse_decision(value: &HookValue) -> Result<Decision, String> {
    let text = |value: Option<&HookValue>, what: &str| {
        value
            .and_then(HookValue::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("theme policy {what} must be a nonempty string"))
    };
    let array = |name: &str| match value.get(name) {
        Some(HookValue::Array(items)) if items.len() <= 32 => Ok(items),
        _ => Err(format!(
            "theme policy `{name}` must be an array of at most 32 entries"
        )),
    };
    let choices = array("choices")?
        .iter()
        .map(|choice| {
            Ok(ThemeChoice {
                id: text(choice.get("id"), "choice id")?,
                label: text(choice.get("label"), "choice label")?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let selected = text(value.get("selected"), "`selected`")?;
    if !choices.iter().any(|choice| choice.id == selected) {
        return Err(format!(
            "theme policy selected `{selected}`, which it does not offer"
        ));
    }
    let stylesheets = array("stylesheets")?
        .iter()
        .map(|item| text(Some(item), "stylesheet"))
        .collect::<Result<_, _>>()?;
    Ok(Decision {
        selected,
        choices,
        stylesheets,
    })
}

fn report(selection: &mut ThemeSelection, commands: &mut Commands, message: String) {
    warn!("[theme] {message}");
    commands.trigger(lunco_core::RuntimeError {
        name: "ui-theme-invalid".into(),
        message: message.clone(),
    });
    selection.error = Some(message);
    selection.pending = false;
}

/// Ask the policy again when the requested name, the installed policies or the
/// mounted Twin change, and start the stylesheet loads it names.
fn select_theme(
    mut selection: ResMut<ThemeSelection>,
    preference: Res<ThemePreference>,
    workspace: Option<Res<WorkspaceResource>>,
    assets: Option<Res<AssetServer>>,
    hooks: Res<lunco_hooks::HookRegistry>,
    twin_hooks: Option<Res<lunco_hooks::TwinHookRegistry>>,
    default_interface: Res<lunco_workbench_core::DefaultInterface>,
    mut commands: Commands,
) {
    let set_aside = default_interface.covers(
        workspace
            .as_ref()
            .and_then(|w| w.active_twin)
            .map(|id| id.raw()),
    );
    // The Twin's policies decide; a window that presents another World's Twin
    // holds that World's registry. Without one, the application's own policy.
    let hooks = twin_hooks
        .as_deref()
        .filter(|_| !set_aside)
        .map_or(&*hooks, |twin| &twin.0);
    let twin = workspace
        .as_ref()
        .and_then(|w| w.active_twin)
        .filter(|_| !set_aside)
        .and_then(|id| {
            let authority = selection.mounted.get(&id.raw())?;
            Some((id.raw(), authority.clone()))
        });
    let revision = Revision {
        requested: selection
            .session
            .clone()
            .or_else(|| preference.name.clone()),
        policy: hooks.generation(),
        twin,
    };
    if selection.observed.as_ref() == Some(&revision) {
        return;
    }
    let facts = facts(
        revision.requested.as_deref(),
        revision.twin.as_ref(),
        workspace.as_deref(),
    );
    selection.observed = Some(revision);
    let decision = match hooks.invoke_unclassified(SELECT, &[facts]) {
        // No theme policy in this application: the system theme, no choices.
        None => {
            selection.selected = None;
            selection.choices.clear();
            selection.layers.clear();
            selection.error = None;
            selection.pending = true;
            return;
        }
        Some(result) => result
            .map_err(|error| error.to_string())
            .and_then(|value| parse_decision(&value)),
    };
    let decision = match decision {
        Ok(decision) => decision,
        Err(error) => return report(&mut selection, &mut commands, error),
    };
    selection.selected = Some(decision.selected);
    selection.choices = decision.choices;
    let mut layers = Vec::with_capacity(decision.stylesheets.len());
    for uri in decision.stylesheets {
        let Some(assets) = assets.as_deref() else {
            return report(
                &mut selection,
                &mut commands,
                format!("no asset server to load `{uri}`"),
            );
        };
        match lunco_assets_core::asset_path::load_asset_path(&uri, None, None, None) {
            Ok(path) => layers.push((uri, assets.load::<TextAsset>(path))),
            Err(error) => {
                return report(&mut selection, &mut commands, format!("`{uri}`: {error}"));
            }
        }
    }
    selection.layers = layers;
    selection.error = None;
    selection.pending = true;
}

/// Apply the selected layers once all of them have loaded, and again when one
/// of them is edited.
fn apply_theme(
    mut selection: ResMut<ThemeSelection>,
    mut theme: ResMut<Theme>,
    assets: Option<Res<AssetServer>>,
    texts: Option<Res<Assets<TextAsset>>>,
    changes: Option<MessageReader<AssetEvent<TextAsset>>>,
    mut commands: Commands,
) {
    if let Some(mut changes) = changes {
        for change in changes.read() {
            if let AssetEvent::Modified { id } = change
                && selection.layers.iter().any(|(_, h)| h.id() == *id)
            {
                selection.pending = true;
            }
        }
    }
    if !selection.pending {
        return;
    }
    let mut sheets = vec![SYSTEM_STYLESHEET];
    for (uri, handle) in &selection.layers {
        if let Some(text) = texts.as_ref().and_then(|texts| texts.get(handle)) {
            sheets.push(&text.text);
        } else if assets
            .as_ref()
            .and_then(|assets| assets.get_load_state(handle.id()))
            .is_some_and(|state| state.is_failed())
        {
            let message = format!("stylesheet `{uri}` failed to load");
            return report(&mut selection, &mut commands, message);
        } else {
            return;
        }
    }
    match Theme::from_stylesheets(&sheets) {
        Ok((next, unread)) => {
            if !unread.is_empty() {
                warn!("[theme] unknown theme tokens: {}", unread.join(", "));
            }
            theme.adopt(next);
            selection.pending = false;
            selection.error = None;
        }
        Err(error) => {
            let layers: Vec<_> = selection
                .layers
                .iter()
                .map(|(uri, _)| uri.as_str())
                .collect();
            let message = format!("{error} (layers: {})", layers.join(", "));
            report(&mut selection, &mut commands, message);
        }
    }
}

#[cfg(feature = "api")]
struct InspectTheme;
#[cfg(feature = "api")]
impl lunco_api::ApiQueryProvider for InspectTheme {
    fn name(&self) -> &'static str {
        "InspectTheme"
    }
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }
    fn execute(&self, world: &World, _params: &HookValue) -> lunco_api::ApiQueryResult {
        let (Some(selection), Some(theme)) = (
            world.get_resource::<ThemeSelection>(),
            world.get_resource::<Theme>(),
        ) else {
            return Err(lunco_api::ApiQueryError::new(
                lunco_api_core::ApiErrorCode::InternalError,
                "Theme selection is unavailable",
            ));
        };
        let text = |value: Option<&str>| value.map_or(HookValue::Unit, HookValue::str);
        let color = |c: bevy_egui::egui::Color32| {
            let [r, g, b, a] = c.to_srgba_unmultiplied();
            HookValue::str(format!("#{r:02x}{g:02x}{b:02x}{a:02x}"))
        };
        Ok(Some(HookValue::map([
            ("selected", text(selection.selected())),
            (
                "choices",
                HookValue::Array(
                    selection
                        .choices
                        .iter()
                        .map(|c| HookValue::str(&c.id))
                        .collect(),
                ),
            ),
            (
                "stylesheets",
                HookValue::Array(
                    selection
                        .layers
                        .iter()
                        .map(|(uri, _)| HookValue::str(uri))
                        .collect(),
                ),
            ),
            ("pending", HookValue::Bool(selection.pending)),
            ("error", text(selection.error.as_deref())),
            (
                "tokens",
                HookValue::map([
                    ("accent", color(theme.tokens.accent)),
                    ("text", color(theme.tokens.text)),
                    ("panel", color(theme.colors.mantle)),
                    ("overlay_backdrop", color(theme.tokens.overlay_backdrop)),
                ]),
            ),
            ("font_body", HookValue::Float(theme.typography.body.into())),
        ])))
    }
}

register_commands!(on_set_theme, on_configure_diagram_presentation,);

/// Plugin owning theme selection and the [`SetTheme`] command.
pub struct ThemeCommandPlugin;

impl Plugin for ThemeCommandPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ThemeSelection>();
        app.register_settings_section::<ThemePreference>();
        app.add_systems(Update, (select_theme, apply_theme).chain());
        app.add_observer(record_twin_mount);
        app.add_observer(retire_twin);
        #[cfg(feature = "api")]
        app.world_mut()
            .get_resource_or_init::<lunco_api::ApiQueryRegistry>()
            .register(InspectTheme);
        register_all_commands(app);
    }
}
