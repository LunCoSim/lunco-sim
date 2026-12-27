//! Script-owned screen values: typed values a Twin's Rhai sets on its own
//! runtime surfaces.
//!
//! A screen keeps state the simulation never reads: the selected tab, whether
//! a form is open, a chosen date, a caption. `SetRuntimeUiValues` stores such
//! values as text, numbers, booleans or UTC timestamps for one declared
//! surface namespace, and the surface binds them like any exposure property,
//! including CSS custom properties (`"css": true`) and `map`. Nothing reaches
//! Modelica, USD or the simulation clock. `InspectRuntimeUiValues` reads them
//! back typed and `ClearRuntimeUiValues` removes them.
//!
//! Values belong to the Twin that set them. They survive a scene change, are
//! never shown for another Twin and are dropped when their Twin closes. The
//! values of a scene opened without a Twin end with that scene. A
//! namespace that only programs of one scene feed is shown in that scene: in
//! the next one its values can still be read, and the first write of a program
//! there shows all of them again. The publisher holds them through [`HeldProperties`], so
//! a surface policy that replaces the namespace gets them back at once.

use super::*;
use chrono::{DateTime, SecondsFormat, Utc};
use lunco_core::{ActiveCommandId, CommandOrigin, RuntimeScope, SceneTransitionCoordinator};
use lunco_exposure_core::{HeldProperties, HeldValues};

const MAX_VALUES_PER_NAMESPACE: usize = 64;
const MAX_TEXT_BYTES: usize = 2048;

/// One typed screen value.
#[derive(Debug, Clone, PartialEq, Reflect, serde::Serialize, serde::Deserialize)]
pub enum RuntimeUiValue {
    Text(String),
    Number(f64),
    Bool(bool),
    /// An instant in RFC 3339 form (`2026-12-14T09:30:00Z`, any offset). The
    /// surface shows it in UTC through the strftime `format`; an empty format
    /// shows RFC 3339.
    Timestamp {
        utc: String,
        format: String,
    },
}

/// A validated value, with a timestamp as an instant.
#[derive(Debug, Clone, PartialEq)]
enum StoredValue {
    Text(String),
    Number(f64),
    Bool(bool),
    Timestamp { at: DateTime<Utc>, format: String },
}

impl StoredValue {
    fn validate(name: &str, value: &RuntimeUiValue) -> Result<Self, String> {
        Ok(match value {
            RuntimeUiValue::Text(text) => {
                if text.len() > MAX_TEXT_BYTES {
                    return Err(format!("value `{name}` exceeds {MAX_TEXT_BYTES} bytes"));
                }
                Self::Text(text.clone())
            }
            RuntimeUiValue::Number(number) => {
                if !number.is_finite() {
                    return Err(format!("value `{name}` is not a finite number"));
                }
                Self::Number(*number)
            }
            RuntimeUiValue::Bool(flag) => Self::Bool(*flag),
            RuntimeUiValue::Timestamp { utc, format } => {
                let at = DateTime::parse_from_rfc3339(utc)
                    .map_err(|error| {
                        format!("value `{name}`: `{utc}` is not an RFC 3339 time ({error})")
                    })?
                    .with_timezone(&Utc);
                if format.len() > 128 || chrono::format::StrftimeItems::new(format).parse().is_err()
                {
                    return Err(format!(
                        "value `{name}`: `{format}` is not a strftime format"
                    ));
                }
                Self::Timestamp {
                    at,
                    format: format.clone(),
                }
            }
        })
    }

    fn exposure(&self) -> ExposureValue {
        match self {
            Self::Text(text) => ExposureValue::Text(text.clone()),
            Self::Number(number) => ExposureValue::Number(*number),
            Self::Bool(flag) => ExposureValue::Bool(*flag),
            Self::Timestamp { at, format } => ExposureValue::Text(timestamp_text(at, format)),
        }
    }

    fn hook_value(&self) -> HookValue {
        match self {
            Self::Text(text) => HookValue::str(text.clone()),
            Self::Number(number) => HookValue::Float(*number),
            Self::Bool(flag) => HookValue::Bool(*flag),
            Self::Timestamp { at, format } => HookValue::map([
                (
                    "utc",
                    HookValue::str(at.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
                ),
                ("format", HookValue::str(format.clone())),
                ("text", HookValue::str(timestamp_text(at, format))),
            ]),
        }
    }
}

fn timestamp_text(at: &DateTime<Utc>, format: &str) -> String {
    if format.is_empty() {
        at.to_rfc3339_opts(SecondsFormat::AutoSi, true)
    } else {
        at.format(format).to_string()
    }
}

/// The values of one namespace and how long they are shown.
#[derive(Debug, Default)]
struct ScreenValues {
    /// The scene whose programs alone feed this screen, by generation. `None`
    /// when it is shown in every scene.
    scene: Option<u64>,
    values: BTreeMap<String, StoredValue>,
}

/// Screen values of the Twin that set them, by namespace and name.
#[derive(Resource, Default)]
pub struct RuntimeUiValues {
    /// `None` for a scene without a Twin.
    owner: Option<TwinId>,
    namespaces: BTreeMap<String, ScreenValues>,
}

/// Who sets a screen value, as far as it decides how long the screen shows.
#[derive(Clone, Copy, Debug)]
enum Writer {
    /// A program of the scene with this generation.
    Scene(u64),
    /// A program that outlives scenes.
    Twin,
    /// A user or the API: changes a value but does not feed the screen.
    Visitor,
}

impl Writer {
    fn of(origin: Option<CommandOrigin>) -> Self {
        let Some(CommandOrigin::Rhai { context, .. }) = origin else {
            return Self::Visitor;
        };
        match context.route {
            Some(route) if route.scope == RuntimeScope::Twin && route.generation != 0 => {
                Self::Scene(route.generation)
            }
            _ => Self::Twin,
        }
    }

    /// The scene a namespace is shown in after this write; `held` is the one
    /// before it, or `None` when the namespace held no value.
    fn shown_in(self, held: Option<Option<u64>>) -> Option<u64> {
        match (self, held) {
            (Self::Scene(scene), None) => Some(scene),
            // A late write of a retired scene does not take the screen back.
            (Self::Scene(scene), Some(held)) => held.map(|held| held.max(scene)),
            (Self::Visitor, Some(held)) => held,
            (Self::Visitor, None) | (Self::Twin, _) => None,
        }
    }
}

impl RuntimeUiValues {
    fn write(
        &mut self,
        namespace: &str,
        writer: Writer,
        values: BTreeMap<String, StoredValue>,
    ) -> Result<(), String> {
        let held = self.namespaces.get(namespace);
        let added = values
            .keys()
            .filter(|name| held.is_none_or(|held| !held.values.contains_key(*name)))
            .count();
        if held.map_or(0, |held| held.values.len()) + added > MAX_VALUES_PER_NAMESPACE {
            return Err(format!(
                "a namespace holds at most {MAX_VALUES_PER_NAMESPACE} screen values"
            ));
        }
        let scene = writer.shown_in(held.map(|held| held.scene));
        let held = self.namespaces.entry(namespace.to_owned()).or_default();
        held.scene = scene;
        held.values.extend(values);
        Ok(())
    }

    /// The values shown for the active Twin in the scene `scene`.
    fn held_values(&self, active: Option<TwinId>, scene: Option<u64>) -> HeldValues {
        if self.owner != active {
            return HeldValues::new();
        }
        self.namespaces
            .iter()
            .filter(|(_, held)| held.scene.is_none() || held.scene == scene)
            .flat_map(|(namespace, held)| {
                held.values
                    .iter()
                    .map(move |(name, value)| ((namespace.clone(), name.clone()), value.exposure()))
            })
            .collect()
    }
}

/// Set typed screen values on one runtime surface namespace of the active
/// Twin, or of the open scene when it has none. Values are patched: names not given keep their value.
#[lunco_core::Command(default, window)]
pub struct SetRuntimeUiValues {
    pub namespace: String,
    pub values: BTreeMap<String, RuntimeUiValue>,
}

/// Remove screen values from a namespace; empty `names` removes all of them.
#[lunco_core::Command(default, window)]
pub struct ClearRuntimeUiValues {
    pub namespace: String,
    pub names: Vec<String>,
}

/// Read the active Twin's screen values on a namespace, typed.
#[lunco_core::Command(default, window)]
pub struct InspectRuntimeUiValues {
    pub namespace: String,
}

fn active_twin(workspace: Option<&WorkspaceResource>) -> Option<TwinId> {
    workspace.and_then(|workspace| workspace.active_twin)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[lunco_core::on_command(SetRuntimeUiValues)]
fn on_set_runtime_ui_values(
    trigger: On<SetRuntimeUiValues>,
    workspace: Option<Res<WorkspaceResource>>,
    manifest_state: Option<Res<RuntimeUiManifestState>>,
    command: Option<Res<ActiveCommandId>>,
    mut store: ResMut<RuntimeUiValues>,
) -> Result<Ack, String> {
    let event = trigger.event();
    let twin = active_twin(workspace.as_deref());
    let declared = manifest_state
        .as_deref()
        .map(|state| state.declares_namespace(twin, &event.namespace))
        .transpose()?
        .flatten()
        .unwrap_or(false);
    if !declared {
        return Err(format!(
            "`{}` is not a runtime surface namespace of this workspace",
            event.namespace
        ));
    }
    let mut validated = BTreeMap::new();
    for (name, value) in &event.values {
        if !valid_name(name) {
            return Err(format!(
                "`{name}` is not a value name: use 1 to 64 letters, digits, `_` or `-`"
            ));
        }
        validated.insert(name.clone(), StoredValue::validate(name, value)?);
    }
    if store.owner != twin {
        *store = RuntimeUiValues {
            owner: twin,
            ..default()
        };
    }
    let writer = Writer::of(command.as_deref().and_then(ActiveCommandId::origin));
    store.write(&event.namespace, writer, validated)?;
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(ClearRuntimeUiValues)]
fn on_clear_runtime_ui_values(
    trigger: On<ClearRuntimeUiValues>,
    workspace: Option<Res<WorkspaceResource>>,
    mut store: ResMut<RuntimeUiValues>,
) -> Result<Ack, String> {
    let event = trigger.event();
    let twin = active_twin(workspace.as_deref());
    if store.owner == twin {
        if event.names.is_empty() {
            store.namespaces.remove(&event.namespace);
        } else if let Some(held) = store.namespaces.get_mut(&event.namespace) {
            for name in &event.names {
                held.values.remove(name);
            }
            if held.values.is_empty() {
                store.namespaces.remove(&event.namespace);
            }
        }
    }
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(InspectRuntimeUiValues)]
fn on_inspect_runtime_ui_values(
    trigger: On<InspectRuntimeUiValues>,
    workspace: Option<Res<WorkspaceResource>>,
    store: Res<RuntimeUiValues>,
) -> Result<Ack, String> {
    let twin = active_twin(workspace.as_deref());
    let values = (store.owner == twin)
        .then(|| store.namespaces.get(&trigger.event().namespace))
        .flatten()
        .map(|held| {
            held.values
                .iter()
                .map(|(name, value)| (name.clone(), value.hook_value()))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([("values", HookValue::map(values))]),
    ))
}

fn drop_closed_twin_values(trigger: On<TwinClosed>, mut store: ResMut<RuntimeUiValues>) {
    if store.owner == Some(trigger.event().twin) {
        *store = RuntimeUiValues::default();
    }
}

/// The values of a scene without a Twin end with that scene.
fn drop_scene_values(mut store: ResMut<RuntimeUiValues>) {
    if store.owner.is_none() {
        *store = RuntimeUiValues::default();
    }
}

/// Write the active Twin's values into their namespaces; see the module docs.
fn publish_runtime_ui_values(
    store: Res<RuntimeUiValues>,
    workspace: Option<Res<WorkspaceResource>>,
    scenes: Option<Res<SceneTransitionCoordinator>>,
    mut exposures: ResMut<EngineExposures>,
    mut held: Local<HeldProperties>,
) {
    let owner_changed = workspace.as_ref().is_some_and(|w| w.is_changed())
        || scenes.as_ref().is_some_and(|scenes| scenes.is_changed());
    if !store.is_changed() && !owner_changed && !held.disturbed(&exposures) {
        return;
    }
    let active = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin);
    let scene = scenes
        .as_deref()
        .and_then(SceneTransitionCoordinator::lifecycle_generation);
    held.apply(&mut exposures, &store.held_values(active, scene));
}

lunco_core::register_commands!(
    on_set_runtime_ui_values,
    on_clear_runtime_ui_values,
    on_inspect_runtime_ui_values,
);

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    app.init_resource::<RuntimeUiValues>()
        .init_resource::<EngineExposures>()
        .add_observer(drop_closed_twin_values)
        .add_systems(lunco_core::SceneTeardown, drop_scene_values)
        .add_systems(
            Update,
            publish_runtime_ui_values
                .before(apply_runtime_ui_exposures)
                .before(diagnostics::reconcile_runtime_ui_surface_diagnostics),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(utc: &str, format: &str) -> RuntimeUiValue {
        RuntimeUiValue::Timestamp {
            utc: utc.into(),
            format: format.into(),
        }
    }

    #[test]
    fn timestamps_show_in_utc_and_reject_bad_input() {
        let value = StoredValue::validate(
            "sown",
            &stamp("2026-12-14T10:30:00+01:00", "%d %b %Y %H:%M"),
        )
        .unwrap();
        assert_eq!(
            value.exposure(),
            ExposureValue::Text("14 Dec 2026 09:30".into())
        );
        let plain = StoredValue::validate("sown", &stamp("2026-12-14T09:30:00Z", "")).unwrap();
        assert_eq!(
            plain.exposure(),
            ExposureValue::Text("2026-12-14T09:30:00Z".into())
        );
        assert!(StoredValue::validate("sown", &stamp("14/12/2026", "")).is_err());
        assert!(StoredValue::validate("sown", &stamp("2026-12-14T09:30:00Z", "%Q")).is_err());
        assert!(StoredValue::validate("n", &RuntimeUiValue::Number(f64::NAN)).is_err());
    }

    fn tab(name: &str) -> BTreeMap<String, StoredValue> {
        BTreeMap::from([("tab".to_owned(), StoredValue::Text(name.into()))])
    }

    #[test]
    fn values_of_a_scene_program_show_until_its_scene_goes() {
        let twin = Some(TwinId::new(1));
        let mut store = RuntimeUiValues {
            owner: twin,
            ..default()
        };
        store.write("panel", Writer::Scene(1), tab("soil")).unwrap();
        store.write("panel", Writer::Visitor, tab("crops")).unwrap();
        store.write("caption", Writer::Scene(1), tab("a")).unwrap();
        store.write("caption", Writer::Twin, tab("b")).unwrap();
        store.write("caption", Writer::Scene(1), tab("c")).unwrap();
        assert_eq!(store.held_values(twin, Some(1)).len(), 2);

        let next: Vec<_> = store.held_values(twin, Some(2)).into_keys().collect();
        assert_eq!(next, [("caption".to_owned(), "tab".to_owned())]);
        assert_eq!(store.namespaces["panel"].values, tab("crops"));

        let title = BTreeMap::from([("title".to_owned(), StoredValue::Text("Plan".into()))]);
        store.write("panel", Writer::Scene(2), title).unwrap();
        assert_eq!(store.held_values(twin, Some(2)).len(), 3);
        store.write("panel", Writer::Scene(1), tab("late")).unwrap();
        assert_eq!(store.held_values(twin, Some(2)).len(), 3);
    }

    #[test]
    fn values_of_a_scene_without_a_twin_end_with_it() {
        for (owner, kept) in [(None, 0), (Some(TwinId::new(1)), 1)] {
            let mut app = App::new();
            app.add_systems(lunco_core::SceneTeardown, drop_scene_values)
                .insert_resource(RuntimeUiValues {
                    owner,
                    namespaces: BTreeMap::from([(
                        "panel".to_owned(),
                        ScreenValues {
                            scene: None,
                            values: tab("soil"),
                        },
                    )]),
                });
            let shown = |app: &App| {
                let store = app.world().resource::<RuntimeUiValues>();
                store.held_values(owner, None).len()
            };
            assert_eq!(shown(&app), 1);
            app.world_mut().run_schedule(lunco_core::SceneTeardown);
            assert_eq!(shown(&app), kept);
        }
    }

    #[test]
    fn values_show_only_for_their_twin_and_go_when_it_closes() {
        let mut app = App::new();
        app.add_observer(drop_closed_twin_values)
            .init_resource::<RuntimeUiValues>();
        let first = TwinId::new(1);
        let second = TwinId::new(2);
        app.world_mut().insert_resource(RuntimeUiValues {
            owner: Some(first),
            namespaces: BTreeMap::from([(
                "panel".to_owned(),
                ScreenValues {
                    scene: None,
                    values: tab("soil"),
                },
            )]),
        });
        let store = app.world().resource::<RuntimeUiValues>();
        assert_eq!(store.held_values(Some(first), None).len(), 1);
        assert!(store.held_values(Some(second), None).is_empty());

        app.world_mut().trigger(TwinClosed {
            twin: second,
            root: "/b".into(),
            was_active: false,
        });
        assert_eq!(app.world().resource::<RuntimeUiValues>().owner, Some(first));
        app.world_mut().trigger(TwinClosed {
            twin: first,
            root: "/a".into(),
            was_active: true,
        });
        let store = app.world().resource::<RuntimeUiValues>();
        assert!(store.owner.is_none() && store.namespaces.is_empty());
    }
}
