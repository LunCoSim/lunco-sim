//! Bounded read-only projection of existing binding and port owners.
use super::{UsdCanvasState, workspace::BindingRow};
use bevy::prelude::*;
use lunco_cosim_core::{ConnectionBinding, CosimDiagnostics, PortHolds, SimConnection};
use lunco_port_core::ports::PortRegistry;
use lunco_usd_sim_core::UsdWiredConnection;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Activity {
    sampled_at: Option<f64>,
    fixed_time: Option<f64>,
    pub running: bool,
    pub requested: HashSet<String>,
    pub ports: HashMap<String, Sample>,
    bindings: HashMap<(String, String), Binding>,
}

struct Binding {
    state: ConnectionBinding,
    held: bool,
    failure: Option<String>,
}
pub(super) struct Sample {
    pub value: Option<f64>,
    pub unit: Option<String>,
    pub changed_at: Option<f64>,
}
impl Sample {
    pub(super) fn display(&self) -> String {
        let value = super::super::ports::format_value(self.value);
        self.unit
            .as_ref()
            .map(|unit| format!("{value} {unit}"))
            .unwrap_or(value)
    }
}
impl Activity {
    pub(super) fn clear_samples(&mut self) {
        self.ports.clear();
        self.requested.clear();
    }
    pub(super) fn status(&self, document: bool, row: &BindingRow) -> &str {
        if document {
            return "document";
        }
        if row.kind != super::projection::WireKind::Dataflow {
            return "structural";
        }
        match self.bindings.get(&(row.source.clone(), row.target.clone())) {
            Some(binding) if binding.failure.is_some() => "failed",
            Some(binding) => match binding.state {
                ConnectionBinding::Pending => "pending",
                ConnectionBinding::Failed => "failed",
                ConnectionBinding::Bound if binding.held => "held",
                ConnectionBinding::Bound => "bound",
            },
            None => "not_projected",
        }
    }
    pub(super) fn failure(&self, row: &BindingRow) -> Option<&str> {
        self.bindings
            .get(&(row.source.clone(), row.target.clone()))
            .and_then(|b| b.failure.as_deref())
    }
    pub(super) fn animating(&self, row: &BindingRow, now: f64, enabled: bool) -> bool {
        enabled
            && self.running
            && self.status(false, row) == "bound"
            && self
                .ports
                .get(&row.source)
                .and_then(|p| p.changed_at)
                .is_some_and(|at| now >= at && now - at < 0.6)
    }
}

pub fn sample_due(
    time: Res<Time<Real>>,
    views: Res<UsdCanvasState>,
    layout: Option<Res<lunco_workbench_core::WorkbenchSnapshot>>,
) -> bool {
    layout.is_some_and(|layout| layout.is_panel_visible(super::USD_CANVAS_PANEL_ID))
        && views.show_scene
        && views.scene.built
        && views
            .scene
            .activity
            .sampled_at
            .is_none_or(|at| time.elapsed_secs_f64() - at >= 0.1)
}

/// Registry reads occur outside paint, only for endpoints requested by visible
/// rows or selected wires. A document preview never borrows a live scene's data.
pub fn sample(world: &mut World) {
    let Some(registry) = world.get_resource::<PortRegistry>().cloned() else {
        return;
    };
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    let fixed = world.resource::<Time<Fixed>>().elapsed_secs_f64();
    let clock_running = world
        .get_resource::<Time<Virtual>>()
        .is_some_and(|t| !t.is_paused() && t.relative_speed_f64() > 0.0);
    let specs: Vec<_> = world
        .query::<(&UsdWiredConnection, &SimConnection, &ConnectionBinding)>()
        .iter(world)
        .map(|(authored, spec, binding)| (authored.clone(), spec.clone(), binding.clone()))
        .collect();
    world.resource_scope(|world, mut views: Mut<UsdCanvasState>| {
        let state = &mut views.scene;
        let progressing = clock_running
            && state
                .activity
                .fixed_time
                .is_some_and(|previous| fixed > previous);
        let mut bindings = HashMap::new();
        let requested = std::mem::take(&mut state.activity.requested);
        let mut resolved = HashMap::<String, Option<(Entity, String, bool)>>::new();
        for (authored, spec, binding) in specs {
            let Some((owner, _)) = authored.target.rsplit_once('.') else {
                continue;
            };
            if state.entities.get(owner) != Some(&authored.owner) {
                continue;
            }
            let held = world
                .get_resource::<PortHolds>()
                .is_some_and(|h| h.get(spec.end_element, &spec.end_connector).is_some());
            let failure = world
                .get_resource::<CosimDiagnostics>()
                .and_then(|d| d.faults.get(&spec.end_element))
                .and_then(|ports| ports.get(spec.end_connector.as_str()))
                .and_then(|fault| fault.failure.clone());
            for (key, address) in [
                (
                    &authored.source,
                    (
                        spec.start_element,
                        spec.start_connector,
                        spec.start_is_input,
                    ),
                ),
                (
                    &authored.target,
                    (spec.end_element, spec.end_connector, true),
                ),
            ] {
                if requested.contains(key) {
                    // An authored property used as both a forwarded sink and a source
                    // can have two runtime addresses. In that case sample its own
                    // public port instead of choosing an address by iteration order.
                    resolved
                        .entry(key.clone())
                        .and_modify(|existing| {
                            if existing.as_ref() != Some(&address) {
                                *existing = None;
                            }
                        })
                        .or_insert(Some(address));
                }
            }
            bindings.insert(
                (authored.source, authored.target),
                Binding {
                    state: binding,
                    held,
                    failure,
                },
            );
        }
        state.activity.bindings = bindings;
        state
            .activity
            .ports
            .retain(|key, _| requested.contains(key));
        for key in requested {
            let address = resolved.remove(&key).flatten().or_else(|| {
                let (path, property) = key.rsplit_once('.')?;
                let (namespace, name) = property.split_once(':')?;
                let entity = *state.entities.get(path)?;
                match namespace {
                    "inputs" => Some((entity, name.to_owned(), true)),
                    "outputs" => Some((entity, name.to_owned(), false)),
                    _ => None,
                }
            });
            let Some((entity, name, input)) = address else {
                continue;
            };
            let (value, metadata) = match input {
                true => (
                    registry.read_input_port(world, entity, &name),
                    registry.input_port_metadata(world, entity, &name),
                ),
                false => (
                    registry.read_output_port(world, entity, &name),
                    registry.output_port_metadata(world, entity, &name),
                ),
            };
            let unit = metadata
                .and_then(|m| m.unit)
                .map(|unit| unit.id().to_string());
            let previous = state.activity.ports.get(&key);
            let changed = progressing
                && previous
                    .and_then(|p| p.value)
                    .zip(value)
                    .is_some_and(|(a, b)| {
                        a.is_finite() && b.is_finite() && a.to_bits() != b.to_bits()
                    });
            let changed_at = if changed {
                Some(now)
            } else {
                previous.and_then(|p| p.changed_at)
            };
            state.activity.ports.insert(
                key,
                Sample {
                    value,
                    unit,
                    changed_at,
                },
            );
        }
        state.activity.sampled_at = Some(now);
        state.activity.fixed_time = Some(fixed);
        state.activity.running = progressing;
    });
}
