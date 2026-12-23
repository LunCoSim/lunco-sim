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
//! Values belong to the Twin that set them. They survive a scene reload, are
//! never shown for another Twin and are dropped when their Twin closes. The
//! publisher holds them through [`HeldProperties`], so a surface policy that
//! replaces the namespace gets them back at once.

use super::*;
use chrono::{DateTime, SecondsFormat, Utc};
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

/// Screen values of the Twin that set them, by namespace and name.
#[derive(Resource, Default)]
pub struct RuntimeUiValues {
    owner: Option<TwinId>,
    values: BTreeMap<String, BTreeMap<String, StoredValue>>,
}

impl RuntimeUiValues {
    fn held_values(&self, active: Option<TwinId>) -> HeldValues {
        if self.owner.is_none() || self.owner != active {
            return HeldValues::new();
        }
        self.values
            .iter()
            .flat_map(|(namespace, values)| {
                values
                    .iter()
                    .map(move |(name, value)| ((namespace.clone(), name.clone()), value.exposure()))
            })
            .collect()
    }
}

/// Set typed screen values on one runtime surface namespace of the active
/// Twin. Values are patched: names not given keep their value.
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

fn active_twin(workspace: Option<&WorkspaceResource>, command: &str) -> Result<TwinId, String> {
    workspace
        .and_then(|workspace| workspace.active_twin)
        .ok_or_else(|| format!("{command} requires an active Twin"))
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
    mut store: ResMut<RuntimeUiValues>,
) -> Result<Ack, String> {
    let event = trigger.event();
    let twin = active_twin(workspace.as_deref(), "SetRuntimeUiValues")?;
    let declared = manifest_state
        .as_deref()
        .map(|state| state.declares_namespace(Some(twin), &event.namespace))
        .transpose()?
        .flatten()
        .unwrap_or(false);
    if !declared {
        return Err(format!(
            "`{}` is not a runtime surface namespace of the active Twin",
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
    if store.owner != Some(twin) {
        *store = RuntimeUiValues {
            owner: Some(twin),
            ..default()
        };
    }
    let namespace = store.values.entry(event.namespace.clone()).or_default();
    let added = validated
        .keys()
        .filter(|name| !namespace.contains_key(*name))
        .count();
    if namespace.len() + added > MAX_VALUES_PER_NAMESPACE {
        return Err(format!(
            "a namespace holds at most {MAX_VALUES_PER_NAMESPACE} screen values"
        ));
    }
    namespace.extend(validated);
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(ClearRuntimeUiValues)]
fn on_clear_runtime_ui_values(
    trigger: On<ClearRuntimeUiValues>,
    workspace: Option<Res<WorkspaceResource>>,
    mut store: ResMut<RuntimeUiValues>,
) -> Result<Ack, String> {
    let event = trigger.event();
    let twin = active_twin(workspace.as_deref(), "ClearRuntimeUiValues")?;
    if store.owner == Some(twin) {
        if event.names.is_empty() {
            store.values.remove(&event.namespace);
        } else if let Some(namespace) = store.values.get_mut(&event.namespace) {
            for name in &event.names {
                namespace.remove(name);
            }
            if namespace.is_empty() {
                store.values.remove(&event.namespace);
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
    let twin = active_twin(workspace.as_deref(), "InspectRuntimeUiValues")?;
    let values = (store.owner == Some(twin))
        .then(|| store.values.get(&trigger.event().namespace))
        .flatten()
        .map(|values| {
            values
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

/// Write the active Twin's values into their namespaces; see the module docs.
fn publish_runtime_ui_values(
    store: Res<RuntimeUiValues>,
    workspace: Option<Res<WorkspaceResource>>,
    mut exposures: ResMut<EngineExposures>,
    mut held: Local<HeldProperties>,
) {
    let workspace_changed = workspace.as_ref().is_some_and(|w| w.is_changed());
    if !store.is_changed() && !workspace_changed && !held.disturbed(&exposures) {
        return;
    }
    let active = workspace
        .as_deref()
        .and_then(|workspace| workspace.active_twin);
    held.apply(&mut exposures, &store.held_values(active));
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

    #[test]
    fn values_show_only_for_their_twin_and_go_when_it_closes() {
        let mut app = App::new();
        app.add_observer(drop_closed_twin_values)
            .init_resource::<RuntimeUiValues>();
        let first = TwinId::new(1);
        let second = TwinId::new(2);
        app.world_mut().insert_resource(RuntimeUiValues {
            owner: Some(first),
            values: BTreeMap::from([(
                "panel".to_owned(),
                BTreeMap::from([("tab".to_owned(), StoredValue::Text("soil".into()))]),
            )]),
        });
        let store = app.world().resource::<RuntimeUiValues>();
        assert_eq!(store.held_values(Some(first)).len(), 1);
        assert!(store.held_values(Some(second)).is_empty());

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
        assert!(store.owner.is_none() && store.values.is_empty());
    }
}
