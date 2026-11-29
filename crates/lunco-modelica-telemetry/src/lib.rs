//! Runtime projection of Modelica state into the shared signal registry.
//!
//! A Modelica solver exposes its complete current state through
//! [`ModelicaVariables::values`]. Retaining that state is a simulation concern,
//! not a plot concern: an inspector, API client, recorder, or graph may all
//! consume the same history.  This module therefore owns the render-free
//! projection and applies the shared telemetry rate, retention, and
//! channel-limit policy.  Operator deadband is a display/notification concern;
//! it must not remove simulation-time samples from the retained model history.
//! It does not add attributes to USD or require a visualization binding.

use bevy::prelude::*;
use lunco_core::{AppSceneExt, GlobalEntityId, SceneResource};
use lunco_signal::{ScalarRecordingBinding, SignalMeta, SignalRef, SignalRegistry, SignalSource};
use lunco_telemetry::{TelemetryChannelLimit, TelemetrySettings};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use lunco_modelica_runtime::ModelicaScalarMetadata;
#[cfg(test)]
use lunco_modelica_runtime::ModelicaSignalProvenance;
use lunco_modelica_runtime::{
    ModelicaModel, ModelicaSignalLayout, ModelicaValueLayout, ModelicaVariableSlot,
    ModelicaVariables,
};

/// Plugin that retains landed Modelica state in the shared telemetry registry.
///
/// The execution host installs this capability after it has configured the
/// Modelica response set. Keeping the projection here means compiler and
/// document consumers do not carry telemetry implementation code.
pub struct ModelicaTelemetryPlugin;

impl Plugin for ModelicaTelemetryPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_telemetry::TelemetryRetentionPlugin>() {
            app.add_plugins(lunco_telemetry::TelemetryRetentionPlugin);
        }
        app.init_scene_resource::<RuntimeTelemetrySessions>()
            .add_observer(retire_modelica_runtime_session)
            .add_observer(retire_closed_document_signals)
            .add_systems(
                Update,
                retain_modelica_runtime_state
                    .after(lunco_core::RuntimeCycleSet::Lifecycle)
                    .run_if(modelica_telemetry_inputs_changed),
            );
    }
}

/// Source changes and scene-cache retirement wake the projection. A surviving
/// paused solver must publish current state once after retirement without
/// requiring a solver tick or keeping projection active on render-only frames.
fn modelica_telemetry_inputs_changed(
    models: Query<
        (),
        Or<(
            Changed<ModelicaModel>,
            Changed<ModelicaVariables>,
            Changed<ModelicaSignalLayout>,
            Changed<GlobalEntityId>,
        )>,
    >,
    settings: Option<Res<TelemetrySettings>>,
    limit: Option<Res<TelemetryChannelLimit>>,
    signals: Option<Res<SignalRegistry>>,
    sessions: Res<RuntimeTelemetrySessions>,
) -> bool {
    sessions.refresh_pending
        || !models.is_empty()
        || settings.is_some_and(|settings| settings.is_changed())
        || limit.is_some_and(|limit| limit.is_changed())
        || signals.is_some_and(|signals| {
            signals.is_added()
                || signals.recording_revision() != sessions.recording_revision
                || signals.catalog_revision() != sessions.catalog_revision
        })
}

/// Runtime state retained for each Modelica participant.
///
/// The session id is the solver's authoritative lifecycle boundary.  When it
/// changes, previous channels become archives. A channel admitted in the new
/// session starts a fresh history; absent channels retain their archived samples
/// until document or scene teardown. Signal identity remains `(entity, name)`.
#[derive(Resource, Default)]
pub struct RuntimeTelemetrySessions {
    sessions: HashMap<Entity, RuntimeTelemetrySession>,
    documents: HashMap<SignalRef, lunco_doc::DocumentId>,
    refresh_pending: bool,
    recording_revision: u64,
    catalog_revision: u64,
}

impl SceneResource for RuntimeTelemetrySessions {
    fn clear_scene(&mut self) {
        *self = Self {
            refresh_pending: true,
            ..Default::default()
        };
    }
}

fn retire_closed_document_signals(
    event: On<lunco_doc_bevy::DocumentClosed>,
    mut state: ResMut<RuntimeTelemetrySessions>,
    mut signals: ResMut<SignalRegistry>,
) {
    let RuntimeTelemetrySessions {
        sessions,
        documents,
        ..
    } = &mut *state;
    documents.retain(|signal, document| {
        if *document != event.doc {
            return true;
        }
        signals.remove_signal(signal);
        if let Some(session) = sessions.get_mut(&signal.entity) {
            session.signals.retain(|cached| cached.signal != *signal);
            session.recorders.clear();
            session.admission_revision = None;
        }
        false
    });
}

fn retire_modelica_runtime_session(
    event: On<Remove<ModelicaModel>>,
    mut sessions: ResMut<RuntimeTelemetrySessions>,
    mut signals: ResMut<SignalRegistry>,
) {
    if let Some(session) = sessions.sessions.remove(&event.entity) {
        retire_session_signals(&session, &mut signals);
    }
}

fn retire_session_signals(session: &RuntimeTelemetrySession, signals: &mut SignalRegistry) {
    for cached in session.signals.iter() {
        if signals.scalar_history(&cached.signal).is_some() {
            signals.deactivate_signal(&cached.signal);
        } else {
            signals.remove_signal(&cached.signal);
        }
    }
}

#[derive(Default)]
struct RuntimeTelemetrySession {
    session_id: u64,
    signals: Vec<RuntimeSignalCache>,
    recorders: Vec<usize>,
    layout: Option<ModelicaValueLayout>,
    metadata: Option<Arc<BTreeMap<String, ModelicaScalarMetadata>>>,
    last_sample_time: Option<f64>,
    admission_revision: Option<u64>,
    max_channels: Option<usize>,
    global_owner: Option<GlobalEntityId>,
}

struct RuntimeSignalCache {
    signal: SignalRef,
    source: ModelicaVariableSlot,
    recorder: Option<ScalarRecordingBinding>,
    /// One clear per solver session, including delayed capacity admission.
    started: bool,
}

/// Retain the current variables of every live Modelica solver.
///
/// The system runs in `Update`, after worker admission in `First` and the
/// lifecycle cycle, where
/// [`ModelicaModel::current_time`] and [`ModelicaVariables::values`] describe the
/// same landed solver result.  Sampling is paced by model time rather than by
/// render frames, so a fast UI cannot inflate the recorded rate and a headless
/// run follows the same policy.
pub fn retain_modelica_runtime_state(
    mut commands: Commands,
    settings: Option<Res<TelemetrySettings>>,
    limit: Option<Res<TelemetryChannelLimit>>,
    mut signals: Option<ResMut<SignalRegistry>>,
    mut sessions: ResMut<RuntimeTelemetrySessions>,
    models: Query<(
        Entity,
        &ModelicaModel,
        &ModelicaVariables,
        Option<Ref<ModelicaSignalLayout>>,
        Option<&GlobalEntityId>,
        Option<&SignalSource>,
    )>,
) {
    sessions.refresh_pending = false;
    sessions.recording_revision = signals
        .as_ref()
        .map_or(0, |signals| signals.recording_revision());
    let Some(signals) = signals.as_deref_mut() else {
        // The projection is optional for a host that intentionally does not
        // install telemetry.  It must not fabricate a private fallback store.
        return;
    };

    let RuntimeTelemetrySessions {
        sessions,
        documents,
        recording_revision,
        catalog_revision,
        refresh_pending,
        ..
    } = &mut *sessions;

    // Retire every replaced session before admitting any new publishers. Query
    // order must not let a retired session occupy another solver's capacity.
    for (entity, model, ..) in &models {
        let session = sessions.entry(entity).or_default();
        if session.session_id != model.session_id {
            retire_session_signals(session, signals);
            *session = RuntimeTelemetrySession {
                session_id: model.session_id,
                ..Default::default()
            };
        }
    }

    // Publisher lifetime is independent of recording settings.
    *recording_revision = signals.recording_revision();
    *catalog_revision = signals.catalog_revision();
    let (Some(settings), Some(limit)) = (settings, limit) else {
        return;
    };
    let max_channels = limit.max_channels;
    if !settings.enabled {
        return;
    }
    if !settings.default_rate_hz.is_finite() || settings.default_rate_hz <= 0.0 {
        warn_once!(
            "modelica telemetry: invalid default rate {}; runtime state retention is skipped until it is corrected",
            settings.default_rate_hz
        );
        return;
    }

    for (entity, model, variables, layout, global_owner, signal_source) in &models {
        if !model.is_compiled || model.is_compiling || model.last_error.is_some() {
            continue;
        }
        let session = sessions
            .get_mut(&entity)
            .expect("session was registered above");
        let source_layout = variables.layout();
        let layout_dirty = session.layout.as_ref() != Some(&source_layout);
        let metadata_dirty = layout_dirty
            || match (&session.metadata, &model.variable_metadata) {
                (Some(previous), Some(current)) => !Arc::ptr_eq(previous, current),
                (None, None) => false,
                _ => true,
            }
            || layout.as_ref().is_some_and(|layout| layout.is_changed());
        // Another producer's descriptor change does not touch this session's
        // owner association; re-admitted channels associate on admission.
        let owner_dirty = session.global_owner != global_owner.copied();
        let admission_dirty = layout_dirty
            || session.admission_revision != Some(signals.recording_revision())
            || session.max_channels != Some(max_channels);
        let period = 1.0 / settings.default_rate_hz;
        let restarted = session
            .last_sample_time
            .is_some_and(|last| model.current_time < last);
        let sample_due = restarted
            || session
                .last_sample_time
                .is_none_or(|last| model.current_time - last >= period);
        if !sample_due && !metadata_dirty && !owner_dirty && !admission_dirty {
            continue;
        }

        if !model.current_time.is_finite() && !metadata_dirty {
            continue;
        }

        if layout_dirty {
            // Inventory ownership issues all read slots. Preserve the per-session
            // start marker for surviving identities; removed values become archives.
            let mut previous: HashMap<_, _> = std::mem::take(&mut session.signals)
                .into_iter()
                .map(|cached| (cached.signal.path.clone(), cached))
                .collect();
            session.signals = variables
                .values()
                .keys()
                .filter(|name| !name.is_empty())
                .map(|name| {
                    let source = variables
                        .resolve(name)
                        .expect("source inventory issues its slot");
                    if let Some(mut cached) = previous.remove(name) {
                        cached.source = source;
                        cached
                    } else {
                        RuntimeSignalCache {
                            signal: SignalRef::new(entity, name.as_str()),
                            source,
                            recorder: None,
                            started: false,
                        }
                    }
                })
                .collect();
            for cached in previous.into_values() {
                signals.deactivate_signal(&cached.signal);
            }
            session.layout = Some(source_layout);
        }

        if admission_dirty || metadata_dirty || owner_dirty {
            session.recorders.clear();
            for (index, cached) in session.signals.iter_mut().enumerate() {
                let needs_admission = cached
                    .recorder
                    .as_ref()
                    .is_none_or(|binding| !signals.recording_is_current(binding));
                if admission_dirty && needs_admission && model.current_time.is_finite() {
                    cached.recorder = signals.admit_scalar(
                        &cached.signal,
                        settings.default_retention,
                        max_channels,
                    );
                    if cached.recorder.is_none() {
                        warn_once!(
                            "modelica telemetry: max_channels ({max_channels}) reached; additional runtime variables are not retained"
                        );
                        continue;
                    }
                    documents.insert(cached.signal.clone(), model.document);
                }
                if cached.recorder.is_none() && signals.active_scalar_count() >= max_channels {
                    continue;
                }
                if metadata_dirty || needs_admission {
                    signals.update_meta(
                        cached.signal.clone(),
                        model_signal_meta(model, layout.as_deref(), &cached.signal.path),
                    );
                }
                if (owner_dirty || needs_admission)
                    && let Some(owner) = global_owner
                {
                    signals.associate_global_owner(&cached.signal, *owner);
                }
                if cached.recorder.is_some() {
                    session.recorders.push(index);
                }
            }
        }
        let mut retained_any = false;
        for &index in &session.recorders {
            let cached = &mut session.signals[index];
            // A channel admitted between due times records its first sample
            // now; later samples follow the session cadence.
            if (!sample_due && cached.started) || !model.current_time.is_finite() {
                continue;
            }
            let recorder = cached
                .recorder
                .as_ref()
                .expect("prepared recorder membership");
            let Some(value) = variables.read_slot(&cached.source) else {
                error!(
                    "modelica telemetry: prepared source slot is stale for '{}'",
                    cached.signal.path
                );
                continue;
            };
            if !cached.started || restarted {
                if let Err(error) = signals.clear_bound_history(recorder) {
                    error!("modelica telemetry: {error}");
                    continue;
                }
                cached.started = true;
            }
            // The session gate above admitted this time for every channel.
            match signals.append_bound_scalar(
                recorder,
                model.current_time,
                value,
                settings.default_retention,
            ) {
                Ok(retained) => retained_any |= retained,
                Err(error) => error!("modelica telemetry: {error}"),
            }
        }
        session.metadata = model.variable_metadata.clone();
        session.global_owner = global_owner.copied();
        session.admission_revision = model
            .current_time
            .is_finite()
            .then(|| signals.recording_revision());
        session.max_channels = Some(max_channels);
        if retained_any && signal_source.is_none() {
            commands.entity(entity).try_insert(SignalSource);
        }
        if sample_due && model.current_time.is_finite() && !variables.values().is_empty() {
            session.last_sample_time = Some(model.current_time);
        }
    }
    *recording_revision = signals.recording_revision();
    *catalog_revision = signals.catalog_revision();
    // A later participant can release capacity while refreshing its layout.
    // Wake earlier deferred producers once for that actual membership change.
    *refresh_pending = sessions.values().any(|session| {
        session
            .admission_revision
            .is_some_and(|revision| revision != *recording_revision)
    });
}

fn model_signal_meta(
    model: &ModelicaModel,
    layout: Option<&ModelicaSignalLayout>,
    name: &str,
) -> SignalMeta {
    let compiled = model
        .variable_metadata
        .as_ref()
        .and_then(|metadata| metadata.get(name));
    let modelica_provenance = layout.and_then(|layout| layout.provenance(name));
    let model_variable = modelica_provenance
        .as_ref()
        .and_then(|identity| identity.model_variable.clone())
        .or_else(|| (!name.is_empty()).then(|| name.to_string()));

    let model_class = modelica_provenance
        .as_ref()
        .and_then(|identity| identity.model_class.clone())
        .or_else(|| (!model.model_name.is_empty()).then(|| model.model_name.clone()));
    let source_asset = modelica_provenance
        .as_ref()
        .and_then(|identity| identity.source_asset.clone())
        .or_else(|| (!model.source_uri.is_empty()).then(|| model.source_uri.clone()));

    SignalMeta {
        description: compiled.and_then(|entry| entry.description.clone()),
        unit: compiled.and_then(|entry| entry.unit.clone()),
        display_unit: compiled.and_then(|entry| entry.display_unit.clone()),
        provenance: Some("modelica".to_string()),
        group_path: layout
            .and_then(|layout| layout.group_path(name))
            .map(str::to_owned),
        exposure: layout
            .map(|layout| layout.exposure(name))
            .unwrap_or_default(),
        // Generated participants provide authored member provenance through
        // `ModelicaSignalLayout`. Standalone Modelica participants do not
        // have that layout, but their runtime component still owns the
        // authoritative model name, source URI, and solver variable name.
        // Retain those facts here so every Modelica producer has inspectable
        // metadata without a model-specific registration path.
        model_class,
        model_variable,
        source_asset,
        canonical_name: modelica_provenance.and_then(|identity| identity.canonical_name),
        presentation: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::app::Update;

    fn app_with_model(mut model: ModelicaModel, variables: ModelicaVariables) -> (App, Entity) {
        model.is_compiled = true;
        let mut app = App::new();
        app.insert_resource(TelemetrySettings::default());
        app.insert_resource(TelemetryChannelLimit::default());
        app.insert_resource(SignalRegistry::default());
        app.init_resource::<RuntimeTelemetrySessions>();
        app.add_systems(
            Update,
            retain_modelica_runtime_state.run_if(modelica_telemetry_inputs_changed),
        );
        let entity = app
            .world_mut()
            .spawn((model, variables, ModelicaSignalLayout::default()))
            .id();
        (app, entity)
    }

    #[test]
    fn paused_source_wakes_for_registry_installation_and_disabled_projection_sleeps() {
        #[derive(Resource, Default)]
        struct Calls(usize);
        fn count(mut calls: ResMut<Calls>) {
            calls.0 += 1;
        }
        let variables =
            ModelicaVariables::from_values([("value".into(), 3.0)].into_iter().collect()).unwrap();
        let (mut app, entity) = app_with_model(ModelicaModel::default(), variables);
        app.world_mut().remove_resource::<SignalRegistry>();
        app.init_resource::<Calls>().add_systems(
            Update,
            count
                .after(retain_modelica_runtime_state)
                .run_if(modelica_telemetry_inputs_changed),
        );
        app.update();
        app.update();
        let sleeping = app.world().resource::<Calls>().0;
        app.world_mut().insert_resource(SignalRegistry::default());
        app.update();
        let signal = SignalRef::new(entity, "value");
        assert_eq!(
            app.world()
                .resource::<SignalRegistry>()
                .scalar_history(&signal)
                .unwrap()
                .back()
                .unwrap()
                .value,
            3.0
        );
        assert!(app.world().resource::<Calls>().0 > sleeping);
        app.world_mut().resource_mut::<TelemetrySettings>().enabled = false;
        app.world_mut()
            .resource_mut::<SignalRegistry>()
            .update_meta(SignalRef::global("descriptor"), SignalMeta::default());
        app.update();
        let disabled = app.world().resource::<Calls>().0;
        app.update();
        app.update();
        assert_eq!(app.world().resource::<Calls>().0, disabled);
    }

    #[test]
    fn compiling_session_cannot_republish_retained_snapshot() {
        let (mut app, entity) = app_with_model(
            ModelicaModel::default(),
            ModelicaVariables::from_values(
                [("x".into(), 4.0), ("y".into(), 5.0)].into_iter().collect(),
            )
            .expect("finite admitted observation"),
        );
        app.update();
        {
            let mut model = app.world_mut().get_mut::<ModelicaModel>(entity).unwrap();
            model.session_id += 1;
            model.is_compiled = false;
            model.is_compiling = true;
        }
        app.update();
        let y = SignalRef::new(entity, "y");
        assert!(!app.world().resource::<SignalRegistry>().is_active(&y));
        assert_eq!(
            app.world()
                .resource::<SignalRegistry>()
                .active_scalar_count(),
            0
        );
        {
            let world = app.world_mut();
            *world.get_mut::<ModelicaVariables>(entity).unwrap() =
                ModelicaVariables::from_values([("x".into(), 8.0)].into_iter().collect())
                    .expect("finite admitted observation");
            let mut model = world.get_mut::<ModelicaModel>(entity).unwrap();
            model.is_compiled = true;
            model.is_compiling = false;
        }
        app.update();
        let signals = app.world().resource::<SignalRegistry>();
        assert_eq!(signals.active_scalar_count(), 1);
        assert!(!signals.is_active(&y));
    }

    #[test]
    fn runtime_state_is_retained_without_a_plot_binding() {
        let model = ModelicaModel {
            model_name: "LunCo.Test.Sensor".into(),
            source_uri: "lunco://models/LunCo/Test/Sensor.mo".into(),
            current_time: 0.0,
            ..Default::default()
        };
        let mut variables = ModelicaVariables::default();
        variables
            .insert_named("soc".to_string(), 0.95)
            .expect("finite admitted observation");
        let (mut app, entity) = app_with_model(model, variables);

        app.update();

        let signal = SignalRef::new(entity, "soc");
        let history = app
            .world()
            .resource::<SignalRegistry>()
            .scalar_history(&signal)
            .expect("runtime Modelica state must be inspectable");
        let sample = history.back().expect("initial state sample");
        assert_eq!((sample.time, sample.value), (0.0, 0.95));
        assert_eq!(
            app.world()
                .resource::<SignalRegistry>()
                .meta(&signal)
                .unwrap()
                .provenance
                .as_deref(),
            Some("modelica")
        );
        let meta = app
            .world()
            .resource::<SignalRegistry>()
            .meta(&signal)
            .unwrap();
        assert_eq!(meta.model_class.as_deref(), Some("LunCo.Test.Sensor"));
        assert_eq!(meta.model_variable.as_deref(), Some("soc"));
        assert_eq!(
            meta.source_asset.as_deref(),
            Some("lunco://models/LunCo/Test/Sensor.mo")
        );
        assert!(app.world().entity(entity).contains::<SignalSource>());
    }

    #[test]
    fn checked_scalar_metadata_is_used_for_generated_channel_names() {
        let mut model = ModelicaModel::default();
        let mut metadata = BTreeMap::new();
        metadata.insert(
            "member_current".to_string(),
            ModelicaScalarMetadata {
                description: Some("Current delivered by the member".to_string()),
                unit: Some("A".to_string()),
                display_unit: Some("mA".to_string()),
                ..Default::default()
            },
        );

        model.variable_metadata = Some(Arc::new(metadata));
        let meta = model_signal_meta(&model, None, "member_current");
        assert_eq!(meta.unit.as_deref(), Some("A"));
        assert_eq!(meta.display_unit.as_deref(), Some("mA"));
        assert_eq!(
            meta.description.as_deref(),
            Some("Current delivered by the member")
        );
    }

    #[test]
    fn projected_modelica_identity_is_retained_for_solver_names() {
        let model = ModelicaModel::default();
        let mut layout = ModelicaSignalLayout::default();
        layout.provenance_prefixes.push((
            "unit.Camera.".to_string(),
            ModelicaSignalProvenance {
                source_asset: Some("lunco://models/LunCo/Electrical/CameraPayload.mo".into()),
                model_class: Some("LunCo.Electrical.CameraPayload".into()),
                ..default()
            },
        ));

        let meta = model_signal_meta(&model, Some(&layout), "unit.Camera.power_draw_w");
        assert_eq!(
            meta.model_class.as_deref(),
            Some("LunCo.Electrical.CameraPayload")
        );
        assert_eq!(meta.model_variable.as_deref(), Some("power_draw_w"));
        assert_eq!(
            meta.source_asset.as_deref(),
            Some("lunco://models/LunCo/Electrical/CameraPayload.mo")
        );
    }

    #[test]
    fn runtime_state_uses_rate_and_retains_steady_time_samples() {
        let model = ModelicaModel::default();
        let mut variables = ModelicaVariables::default();
        variables
            .insert_named("speed".to_string(), 1.0)
            .expect("finite admitted observation");
        let (mut app, entity) = app_with_model(model, variables);
        let signal = SignalRef::new(entity, "speed");

        app.update();
        {
            let mut model = app.world_mut().entity_mut(entity);
            let mut value = model.get_mut::<ModelicaModel>().unwrap();
            value.current_time = 0.01;
            drop(value);
            model
                .get_mut::<ModelicaVariables>()
                .unwrap()
                .insert_named("speed".to_string(), 2.0)
                .expect("finite admitted observation");
        }
        app.update();
        assert_eq!(
            app.world()
                .resource::<SignalRegistry>()
                .scalar_history(&signal)
                .unwrap()
                .len(),
            1
        );

        {
            let mut model = app.world_mut().entity_mut(entity);
            let mut value = model.get_mut::<ModelicaModel>().unwrap();
            value.current_time = 0.2;
            drop(value);
            model
                .get_mut::<ModelicaVariables>()
                .unwrap()
                .insert_named("speed".to_string(), 2.0)
                .expect("finite admitted observation");
        }
        app.update();
        let history = app
            .world()
            .resource::<SignalRegistry>()
            .scalar_history(&signal)
            .unwrap();
        assert_eq!(
            history.len(),
            2,
            "a meaningful change is retained once the rate is due"
        );

        {
            let mut model = app.world_mut().entity_mut(entity);
            let mut value = model.get_mut::<ModelicaModel>().unwrap();
            value.current_time = 0.4;
            drop(value);
            model
                .get_mut::<ModelicaVariables>()
                .unwrap()
                .insert_named("speed".to_string(), 2.0)
                .expect("finite admitted observation");
        }
        app.update();
        assert_eq!(
            app.world()
                .resource::<SignalRegistry>()
                .scalar_history(&signal)
                .unwrap()
                .len(),
            3,
            "a steady value still needs a simulation-time sample for graphs"
        );

        {
            let mut model = app.world_mut().entity_mut(entity);
            let mut value = model.get_mut::<ModelicaModel>().unwrap();
            value.current_time = 0.61;
            drop(value);
            model
                .get_mut::<ModelicaVariables>()
                .unwrap()
                .insert_named("speed".to_string(), 2.1)
                .expect("finite admitted observation");
        }
        app.update();
        assert_eq!(
            app.world()
                .resource::<SignalRegistry>()
                .scalar_history(&signal)
                .unwrap()
                .len(),
            4
        );
    }

    #[test]
    fn archived_histories_do_not_block_paused_admission_or_bypass_a_full_budget() {
        let mut variables = ModelicaVariables::default();
        variables
            .insert_named("x".into(), 1.0)
            .expect("finite admitted observation");
        let (mut app, entity) = app_with_model(ModelicaModel::default(), variables);
        app.world_mut()
            .resource_mut::<TelemetryChannelLimit>()
            .max_channels = 1;
        let archived = SignalRef::new(Entity::PLACEHOLDER, "archive");
        let live = SignalRef::new(Entity::PLACEHOLDER, "live");
        {
            let mut registry = app.world_mut().resource_mut::<SignalRegistry>();
            registry.push_scalar(archived.clone(), 0.0, 7.0);
            registry.deactivate_signal(&archived);
            registry.push_scalar(live.clone(), 0.0, 8.0);
        }
        app.update();
        let signal = SignalRef::new(entity, "x");
        assert!(
            app.world()
                .resource::<SignalRegistry>()
                .scalar_history(&signal)
                .is_none()
        );

        // No model tick or edit: freeing a live slot wakes deferred admission.
        app.world_mut()
            .resource_mut::<SignalRegistry>()
            .deactivate_signal(&live);
        app.update();
        {
            let registry = app.world().resource::<SignalRegistry>();
            assert!(registry.is_active(&signal));
            assert_eq!(registry.active_scalar_count(), 1);
            assert_eq!(registry.scalar_count(), 3);
            assert_eq!(
                registry
                    .scalar_history(&archived)
                    .unwrap()
                    .back()
                    .unwrap()
                    .value,
                7.0
            );
        }

        // Re-activating an archived identity must pass the same admission check
        // as creating a channel, even when the producer has cached that identity.
        {
            let mut registry = app.world_mut().resource_mut::<SignalRegistry>();
            registry.deactivate_signal(&signal);
            registry.push_scalar(live.clone(), 1.0, 9.0);
        }
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 0.2;
        app.update();
        let registry = app.world().resource::<SignalRegistry>();
        assert!(!registry.is_active(&signal));
        assert_eq!(registry.active_scalar_count(), 1);
        assert_eq!(registry.scalar_history(&signal).unwrap().len(), 1);
    }

    #[test]
    fn owner_publication_tracks_channel_lifecycle_and_source_identity() {
        let mut variables = ModelicaVariables::default();
        variables
            .insert_named("x".into(), 1.0)
            .expect("finite admitted observation");
        let mut model = ModelicaModel::default();
        model.current_time = f64::NAN;
        let (mut app, entity) = app_with_model(model, variables);
        let first_owner = GlobalEntityId::from_raw(42);
        app.world_mut().entity_mut(entity).insert(first_owner);
        app.update();
        let x = SignalRef::new(entity, "x");
        assert_eq!(
            app.world().resource::<SignalRegistry>().global_owner(&x),
            Some(first_owner)
        );

        assert!(
            app.world()
                .resource::<SignalRegistry>()
                .scalar_history(&x)
                .is_none()
        );
        app.world_mut()
            .resource_mut::<SignalRegistry>()
            .remove_signal(&x);
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 0.0;
        app.update();
        assert_eq!(
            app.world().resource::<SignalRegistry>().global_owner(&x),
            Some(first_owner)
        );
        assert!(
            app.world()
                .resource::<SignalRegistry>()
                .scalar_history(&x)
                .is_some()
        );

        app.world_mut()
            .resource_mut::<SignalRegistry>()
            .remove_signal(&x);
        assert_eq!(
            app.world().resource::<SignalRegistry>().global_owner(&x),
            None
        );
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 0.25;
        app.update();
        assert_eq!(
            app.world().resource::<SignalRegistry>().global_owner(&x),
            Some(first_owner)
        );

        app.world_mut()
            .get_mut::<ModelicaVariables>(entity)
            .unwrap()
            .insert_named("y".into(), 2.0)
            .expect("finite admitted observation");
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 0.5;
        app.update();
        let y = SignalRef::new(entity, "y");
        assert_eq!(
            app.world().resource::<SignalRegistry>().global_owner(&y),
            Some(first_owner)
        );

        let next_owner = GlobalEntityId::from_raw(99);
        app.world_mut().entity_mut(entity).insert(next_owner);
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 0.75;
        app.update();
        for signal in [&x, &y] {
            assert_eq!(
                app.world()
                    .resource::<SignalRegistry>()
                    .global_owner(signal),
                Some(next_owner)
            );
        }

        // A skipped timestamp must not acknowledge a batch's owner/catalog change.
        let final_owner = GlobalEntityId::from_raw(123);
        app.world_mut().entity_mut(entity).insert(final_owner);
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = f64::NAN;
        app.update();
        assert_eq!(
            app.world().resource::<SignalRegistry>().global_owner(&x),
            Some(next_owner)
        );
        app.world_mut()
            .get_mut::<ModelicaVariables>(entity)
            .unwrap()
            .insert_named("x".into(), 3.0)
            .expect("finite admitted observation");
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 1.25;
        app.update();
        assert_eq!(
            app.world().resource::<SignalRegistry>().global_owner(&x),
            Some(final_owner)
        );

        app.world_mut()
            .resource_mut::<SignalRegistry>()
            .remove_signal(&x);
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = f64::NAN;
        app.update();
        app.world_mut()
            .get_mut::<ModelicaVariables>(entity)
            .unwrap()
            .insert_named("x".into(), 4.0)
            .expect("finite admitted observation");
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 1.75;
        app.update();
        assert_eq!(
            app.world().resource::<SignalRegistry>().global_owner(&x),
            Some(final_owner)
        );

        app.world_mut()
            .entity_mut(entity)
            .remove::<GlobalEntityId>();
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 2.0;
        app.update();
        for signal in [&x, &y] {
            assert_eq!(
                app.world()
                    .resource::<SignalRegistry>()
                    .global_owner(signal),
                Some(final_owner)
            );
        }
    }

    #[test]
    fn channel_limit_uses_live_registry_admission_after_removal() {
        let model = ModelicaModel::default();
        let mut variables = ModelicaVariables::default();
        variables
            .insert_named("a".into(), 1.0)
            .expect("finite admitted observation");
        variables
            .insert_named("b".into(), 2.0)
            .expect("finite admitted observation");
        let (mut app, entity) = app_with_model(model, variables);
        app.world_mut()
            .resource_mut::<TelemetryChannelLimit>()
            .max_channels = 1;
        app.update();
        let signal = {
            let registry = app.world().resource::<SignalRegistry>();
            assert_eq!(registry.scalar_count(), 1);
            registry.iter_scalar().next().unwrap().0.clone()
        };

        // Lowering the limit stops admissions, not the existing recorder.
        app.world_mut()
            .resource_mut::<TelemetryChannelLimit>()
            .max_channels = 0;
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 0.2;
        app.update();
        assert_eq!(app.world().resource::<SignalRegistry>().scalar_count(), 1);
        assert_eq!(
            app.world()
                .resource::<SignalRegistry>()
                .scalar_history(&signal)
                .unwrap()
                .len(),
            2
        );

        // A cached producer identity must not bypass a removed history's cap.
        app.world_mut()
            .resource_mut::<SignalRegistry>()
            .remove_signal(&signal);
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 0.4;
        app.update();
        assert_eq!(app.world().resource::<SignalRegistry>().scalar_count(), 0);

        app.world_mut()
            .resource_mut::<TelemetryChannelLimit>()
            .max_channels = 1;
        app.world_mut()
            .get_mut::<ModelicaModel>(entity)
            .unwrap()
            .current_time = 0.61;
        app.update();
        let registry = app.world().resource::<SignalRegistry>();
        assert_eq!(registry.scalar_count(), 1);
        let history = registry.iter_scalar().next().unwrap().1;
        assert_eq!(history.len(), 1);
        assert_eq!(history.back().unwrap().time, 0.61);
    }
}
