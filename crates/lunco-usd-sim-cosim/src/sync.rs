//! Participant snapshot publication, fixed-step exchange and authored events.
//!
//! This module is the runtime exchange boundary after USD participant
//! discovery has published the generic [`SimComponent`] surface.  It owns the
//! per-tick copies between Modelica, Rhai/Python, and that surface, plus the
//! event edge detector that turns authored `LunCoEvent` declarations into
//! telemetry. USD discovery and connection derivation stay in the parent
//! package; scene admission and mounting belong to the USD runtime package.
//! Changes to this exchange do not need to rebuild those owners.

use bevy::prelude::*;
use lunco_cosim_core::{DeclaredOutputPorts, SimComponent, SimStatus, UsdSourcedCosim};
use lunco_modelica_runtime::{ModelicaModel, ModelicaVariables};
use lunco_scripting::doc::ScriptedModel;
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_bevy_stage::UsdInstanceRoot;
use std::collections::HashMap;

/// The status a `ModelicaModel` projects onto its `SimComponent`.
///
/// A successful checked compile has initialized the solver with admitted
/// inputs and committed its t=0 observation. Idle is ready for its first tick;
/// a pending source or solver remains Compiling, and errors are durable.
pub(crate) fn modelica_status(model: &ModelicaModel) -> SimStatus {
    if let Some(error) = &model.last_error {
        SimStatus::Error(error.clone())
    } else if !model.is_compiled {
        SimStatus::Compiling
    } else if model.paused {
        SimStatus::Paused
    } else if model.current_time == 0.0 {
        SimStatus::Idle
    } else {
        SimStatus::Running
    }
}

/// Copy `f64` port values into a destination map. Stable names and values do
/// not allocate, write, or invalidate the owning ECS component on each
/// `FixedUpdate`; keys are allocated only when first admitted.
#[inline]
fn upsert_value(dst: &mut HashMap<String, f64>, name: &str, value: f64) -> bool {
    match dst.get_mut(name) {
        Some(slot) if slot.to_bits() != value.to_bits() => {
            *slot = value;
            true
        }
        Some(_) => false,
        None => {
            dst.insert(name.to_owned(), value);
            true
        }
    }
}

#[inline]
fn upsert_ports<'a>(
    dst: &mut HashMap<String, f64>,
    src: impl Iterator<Item = (&'a str, &'a f64)>,
) -> bool {
    let mut changed = false;
    for (name, val) in src {
        changed |= upsert_value(dst, name, *val);
    }
    changed
}

/// Publish accepted Modelica snapshots at the completion-admission boundary.
/// Initial outputs and lifecycle status are available while time is held;
/// fixed propagation and presentation read the same committed surface.
pub fn sync_modelica_outputs(
    mut q: Query<
        (
            Entity,
            Ref<ModelicaModel>,
            &mut ModelicaVariables,
            Ref<UsdSourcedCosim>,
            Ref<DeclaredOutputPorts>,
            Has<lunco_core::SimulationObjectPaused>,
            &mut SimComponent,
        ),
        (
            With<UsdSourcedCosim>,
            Or<(
                Changed<ModelicaModel>,
                Changed<ModelicaVariables>,
                Changed<DeclaredOutputPorts>,
                Changed<SimComponent>,
                Added<UsdSourcedCosim>,
            )>,
        ),
    >,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    for (entity, model, mut variables, source, declared, suspended, mut comp) in &mut q {
        let reconcile_outputs = declared.is_changed()
            || comp.is_added()
            || variables.needs_output_binding(&comp.outputs);
        let publish_outputs =
            variables.is_changed() || model.is_added() || source.is_added() || reconcile_outputs;
        let changed = 'publication: {
            let comp = comp.bypass_change_detection();
            // Inspection and telemetry retain the full variable inventory.
            // Public samples follow the checked directional port declaration.
            let mut changed = false;
            if reconcile_outputs {
                let retired = comp
                    .outputs
                    .keys()
                    .filter(|name| !declared.names().contains(*name))
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                changed |= !retired.is_empty();
                for name in retired {
                    comp.outputs.remove(&name);
                }
                let mut names = declared.names().iter().collect::<Vec<_>>();
                names.sort_unstable();
                for name in names {
                    changed |= comp.outputs.declare(name.clone());
                }
            }
            if publish_outputs {
                let _span = bevy::log::info_span!("modelica_outputs_copy_variables").entered();
                match variables
                    .bypass_change_detection()
                    .publish_outputs(&mut comp.outputs)
                {
                    Ok(published) => changed |= published,
                    Err(detail) => {
                        if let Some(faults) = faults.as_deref_mut() {
                            faults.raise(
                                "modelica-output-projection",
                                Some(entity),
                                model.model_name.clone(),
                                detail.clone(),
                            );
                        }
                        comp.status = SimStatus::Error(detail.clone());
                        error!("Modelica output projection rejected: {detail}");
                        break 'publication true;
                    }
                }
            }
            let input_span = bevy::log::info_span!("modelica_outputs_seed_inputs").entered();
            for (k, v) in &model.inputs {
                if comp.inputs.get(k).is_none() {
                    comp.inputs.insert(k.clone(), *v);
                    changed = true;
                }
            }
            drop(input_span);
            let status = if suspended {
                SimStatus::Paused
            } else {
                modelica_status(&model)
            };
            if comp.status != status {
                comp.status = status;
                changed = true;
            }
            changed
        };
        if changed {
            comp.set_changed();
        }
    }
}

/// Copy only values accepted by the Modelica program into its solver input
/// buffer. A USD program prim can also carry physical sink attributes on the
/// same entity (`inputs:force_y` for Avian); those names belong to the shared
/// cosim surface but are not Modelica inputs. Promoting them into
/// `ModelicaModel::inputs` would hide same-named Modelica actuator outputs from
/// the worker's observable set and stop the self-loop from ever binding.
pub(crate) fn copy_modelica_input_values(
    model: &mut ModelicaModel,
    component: &SimComponent,
    command_surface: Option<&lunco_port_core::InputPorts>,
) -> bool {
    use bevy::platform::collections::hash_map::EntryRef;

    let mut changed = false;
    // `InputPorts` is the authored command surface and is registered before the
    // Modelica backend. When a generated domain root carries both components,
    // SetPorts therefore writes the command there; mirror that authoritative
    // value into the solver buffer instead of leaving Modelica on its bind-time
    // default. This is the generic bridge for a shared endpoint, not a vehicle
    // or scenario-specific path.
    for (name, value) in component.inputs.iter().chain(
        command_surface
            .into_iter()
            .flat_map(|surface| surface.values.iter()),
    ) {
        match model.inputs.entry_ref(name) {
            EntryRef::Occupied(mut entry) => {
                if entry.get().to_bits() != value.to_bits() {
                    entry.insert(*value);
                    changed = true;
                }
            }
            EntryRef::Vacant(entry) if model.compiled_variables.inputs().contains(name) => {
                entry.insert(*value);
                changed = true;
            }
            EntryRef::Vacant(_) => {}
        }
    }
    changed
}

/// Per-tick: shared command/wire inputs → ModelicaModel.inputs.
/// Hands wire-propagated values (height, velocity, …) back to the
/// Modelica worker for the next solver step. An authored `InputPorts` command
/// surface wins for names it owns because it is the public control boundary;
/// the `SimComponent` map remains the destination for propagated model inputs.
pub fn sync_modelica_inputs(
    mut q: Query<
        (
            &SimComponent,
            Option<&lunco_port_core::InputPorts>,
            &mut ModelicaModel,
        ),
        With<UsdSourcedCosim>,
    >,
) {
    for (comp, command_surface, mut model) in &mut q {
        let changed =
            copy_modelica_input_values(model.bypass_change_detection(), comp, command_surface);
        if changed {
            model.set_changed();
        }
    }
}

/// Per-tick: ScriptedModel.outputs → SimComponent.outputs.
pub fn sync_script_outputs(
    mut q: Query<(&ScriptedModel, &mut SimComponent), With<UsdSourcedCosim>>,
) {
    for (model, mut comp) in &mut q {
        let changed = comp.bypass_change_detection().outputs.upsert_samples(
            model
                .outputs
                .iter()
                .map(|(name, value)| (name.as_str(), value)),
        );
        if changed {
            comp.set_changed();
        }
    }
}

/// Per-tick: SimComponent.inputs → ScriptedModel.inputs.
pub fn sync_script_inputs(
    mut q: Query<(&SimComponent, &mut ScriptedModel), With<UsdSourcedCosim>>,
) {
    for (comp, mut model) in &mut q {
        let changed = upsert_ports(
            &mut model.bypass_change_detection().inputs,
            comp.inputs.iter(),
        );
        if changed {
            model.set_changed();
        }
    }
}

// ── Connected discrete signal → event bus ───────────────────────────────────

/// Runtime projection of one authored `LunCoEvent`.
#[derive(Component)]
pub struct EventBinding {
    pub(crate) source_path: String,
    pub(crate) output: String,
    pub(crate) name: String,
    pub(crate) severity: lunco_telemetry_core::Severity,
    pub(crate) latched: bool,
    pub(crate) qualification_time_s: f64,
    pub(crate) qualified_for_s: f64,
    pub(crate) armed: bool,
}

pub(crate) fn parse_event_severity(value: &str) -> Option<lunco_telemetry_core::Severity> {
    match value {
        "debug" => Some(lunco_telemetry_core::Severity::Debug),
        "info" => Some(lunco_telemetry_core::Severity::Info),
        "warning" => Some(lunco_telemetry_core::Severity::Warning),
        "error" => Some(lunco_telemetry_core::Severity::Error),
        "critical" => Some(lunco_telemetry_core::Severity::Critical),
        _ => None,
    }
}

pub(crate) fn event_rising_edge(
    armed: &mut bool,
    qualified_for_s: &mut f64,
    qualification_time_s: f64,
    latched: bool,
    value: f64,
    delta_s: f64,
) -> bool {
    let active = value >= 0.5;
    if !active {
        *qualified_for_s = 0.0;
        if !latched {
            *armed = true;
        }
        return false;
    }
    if !*armed {
        return false;
    }
    *qualified_for_s += delta_s.max(0.0);
    if *qualified_for_s >= qualification_time_s.max(0.0) {
        *armed = false;
        true
    } else {
        false
    }
}

/// Project rising edges of connected 0/1 model outputs onto [`TelemetryEvent`].
pub fn fire_connected_events(
    mut bindings: Query<(Entity, &UsdPrimPath, &mut EventBinding)>,
    sources: Query<(
        Entity,
        &UsdPrimPath,
        &SimComponent,
        Option<&lunco_core::GlobalEntityId>,
    )>,
    q_gid: Query<&lunco_core::GlobalEntityId>,
    q_provenance: Query<&lunco_core::Provenance>,
    q_instance_root: Query<(), With<UsdInstanceRoot>>,
    fixed_time: Res<Time<Fixed>>,
    sim_tick: Option<Res<lunco_core_runtime::SimTick>>,
    mission_clock: Option<Res<lunco_time::MissionClock>>,
    timeline: Option<Res<lunco_core_runtime::SimulationTimeline>>,
    mut commands: Commands,
) {
    // Nothing is listening: don't index the scene. This runs on each admitted
    // FixedUpdate tick and the index below is a full scan of every cosim
    // participant plus a fresh allocation — paid on every scene, while
    // `LunCoEvent` prims are rare.
    if bindings.is_empty() {
        return;
    }
    let (Some(sim_tick), Some(mission_clock), Some(timeline)) = (sim_tick, mission_clock, timeline)
    else {
        warn!("[usd-cosim] cannot publish a connected event without SimTick and MissionClock");
        return;
    };
    let instance_of = |entity| {
        lunco_usd_bevy_scene::instance_key(entity, &q_provenance, &q_gid, &q_instance_root)
    };
    let mut by_path = HashMap::new();
    for (entity, path, component, gid) in &sources {
        by_path.insert(
            (instance_of(entity), path.path.as_str()),
            (component, gid.map(|id| id.get()).unwrap_or(0)),
        );
    }
    let mut pending_events = Vec::new();
    for (entity, prim_path, mut binding) in &mut bindings {
        let Some((value, source)) = by_path
            .get(&(instance_of(entity), binding.source_path.as_str()))
            .and_then(|(component, source)| {
                component
                    .outputs
                    .get(&binding.output)
                    .map(|value| (*value, *source))
            })
        else {
            continue;
        };
        let latched = binding.latched;
        let qualification_time_s = binding.qualification_time_s;
        let delta_s = fixed_time.delta_secs_f64();
        let EventBinding {
            armed,
            qualified_for_s,
            ..
        } = &mut *binding;
        if event_rising_edge(
            armed,
            qualified_for_s,
            qualification_time_s,
            latched,
            value,
            delta_s,
        ) {
            let event = lunco_telemetry_core::TelemetryEvent {
                name: binding.name.clone(),
                source,
                severity: binding.severity,
                data: lunco_telemetry_core::TelemetryValue::F64(value),
                timestamp: mission_clock.epoch_jd(sim_tick.0, &timeline),
                sim_secs: mission_clock.sim_secs(sim_tick.0, &timeline),
                sim_tick: sim_tick.0,
            };
            // Events are observed by more than the script inbox. Sort before
            // triggering so status/API observers also see one scene-defined
            // order, independent of ECS query layout.
            let order = (
                instance_of(entity),
                prim_path.path.clone(),
                source,
                event.name.clone(),
            );
            pending_events.push((order, event));
        }
    }
    pending_events.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for (_, event) in pending_events {
        commands.trigger(event);
    }
}
