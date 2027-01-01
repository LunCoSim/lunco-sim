//! World-bound rhai execution — the bridge that lets scripts read ECS state and
//! drive the simulation.
//!
//! # The world channels
//!
//! A script gets two mutation/read channels to touch the world, mirroring the
//! engine-wide channel model:
//!
//! - **`cmd(name, #{params})`** — *operation*. Triggers an [`ApiCommandEvent`], the
//!   SAME entry point the HTTP API / MCP use. It dispatches by name over the
//!   reflection registry that the `#[Command]` macro auto-populates, so EVERY
//!   command (twin / usd / modelica / cosim / rover / future) is reachable with
//!   **zero per-command binding** — add a `#[Command]`, scripts see it for free.
//!   Commands go through the same dispatch and authority path as any other
//!   command; client-targeted scripts are restricted to the explicitly local or
//!   predictive command policy.
//! - **`query(name, #{params})`** — *read*. Calls a registered read-only
//!   `ApiQueryProvider`; the same registry is exposed through schema/catalog
//!   discovery so a client does not need a hardcoded list.
//! - **`world_pos(id)` / `get(id, "Comp.field")`** — synchronous reflected reads.
//!   reflection-based reads of live ECS state. `world_pos` is the one
//!   float-origin-correct (big_space) position read; `get` is the generic
//!   component-field reader (the finished `EntityProxy`).
//! - **`emit` / `on_event`** — discrete event production and consumption using
//!   `TelemetryEvent`; delivery occurs on the next scenario pass.
//!
//! # Execution context
//!
//! Reads must be synchronous, so rhai runs inside a `&mut World` (an exclusive
//! system or `World`-queue closure). The registered functions reach that World
//! through a scoped thread-local pointer ([`WorldScope`]). This is the standard
//! ECS-scripting pattern: the pointer is valid only for the duration of one
//! `eval_with_world` call, our functions never hold the `&mut` across a nested
//! rhai callback, and execution is single-threaded (FixedUpdate / wasm), so no
//! aliasing occurs.

use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use lunco_core::DTransform;
use lunco_hash::Fnv1a;
use lunco_telemetry_core::{TelemetryEvent, TelemetryValue};

fn unsigned_id(value: &Dynamic, operation: &str) -> Result<u64, Box<rhai::EvalAltResult>> {
    let value = dynamic_to_hook_value(value).map_err(value_boundary_error)?;
    <u64 as serde::Deserialize>::deserialize(lunco_api_core::ApiValueDeserializer::new(value))
        .map_err(|error| value_boundary_error(format!("{operation}: {error}")))
}

/// True the FIRST time this (entity, path) `set` failure is seen; false after.
///
/// Scenario `on_tick` bodies retry the same write every frame, so an
/// unrecoverable failure (bad path, no such port) would otherwise print at
/// frame rate. Keyed by the pair so a DIFFERENT bad write still reports.
fn first_set_failure(id: u64, path: &str) -> bool {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static SEEN: Mutex<Option<HashSet<(u64, String)>>> = Mutex::new(None);
    let mut guard = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get_or_insert_with(HashSet::new)
        .insert((id, path.to_string()))
}

fn script_runtime_error(message: String) -> Box<EvalAltResult> {
    EvalAltResult::ErrorRuntime(message.into(), rhai::Position::NONE).into()
}

use rhai::{AST, Dynamic, Engine, EvalAltResult, FnPtr, ImmutableString, Map, NativeCallContext};

use lunco_doc::Diagnostic;
use lunco_hooks::HookValue;
use lunco_scripting::doc::ScriptLanguage;
use lunco_scripting::scenario::ScenarioRuntime;
use lunco_scripting_bridge_core as bridge_core;
use lunco_scripting_bridge_core::ValueBuilder;
use lunco_scripting_bridge_spatial as spatial_bridge;
use lunco_scripting_bridge_time as time_bridge;
use lunco_scripting_bridge_usd as usd_bridge;
use lunco_scripting_rhai_core::compile_with_script_consts;
use lunco_scripting_rhai_core::values::{
    apply_dynamic, apply_dynamic_fields, dynamic_to_hook_value, value_boundary_error,
};

// ── Native value builder (rhai) ────────────────────────────────────────────
//
// The world-access logic lives in [`lunco_scripting_bridge_core`], language-neutral. This
// is the rhai binding: `RhaiBuilder` constructs native `Dynamic` values so the
// core's generic readers build `reflect → Dynamic` in one hop (no JSON on the
// read path). `WorldScope` / `with_world` also live in `bridge_core` now.

/// Builds native rhai `Dynamic` values for the bridge core's generic readers —
/// the rhai impl of [`ValueBuilder`]. Unit struct, zero cost.
pub struct RhaiBuilder;

impl ValueBuilder for RhaiBuilder {
    type Value = Dynamic;
    fn unit(&self) -> Dynamic {
        Dynamic::UNIT
    }
    fn float(&self, f: f64) -> Dynamic {
        Dynamic::from_float(f)
    }
    fn int(&self, i: i64) -> Dynamic {
        Dynamic::from_int(i)
    }
    fn uint(&self, value: u64) -> Dynamic {
        Dynamic::from(value)
    }
    fn bool(&self, b: bool) -> Dynamic {
        Dynamic::from_bool(b)
    }
    fn string(&self, s: &str) -> Dynamic {
        Dynamic::from(s.to_string())
    }
    fn array(&self, items: Vec<Dynamic>) -> Dynamic {
        Dynamic::from_array(items)
    }
    fn map(&self, entries: Vec<(String, Dynamic)>) -> Dynamic {
        let mut m = Map::new();
        for (k, v) in entries {
            m.insert(k.into(), v);
        }
        Dynamic::from_map(m)
    }
    fn vec2(&self, x: f64, y: f64) -> Dynamic {
        Dynamic::from(bevy::math::DVec2::new(x, y))
    }
    fn vec3(&self, x: f64, y: f64, z: f64) -> Dynamic {
        Dynamic::from(DVec3::new(x, y, z))
    }

    fn quat(&self, x: f64, y: f64, z: f64, w: f64) -> Dynamic {
        Dynamic::from(DQuat::from_xyzw(x, y, z, w).normalize())
    }

    fn transform(&self, transform: DTransform) -> Dynamic {
        Dynamic::from(transform)
    }

    fn bytes(&self, bytes: &[u8]) -> Dynamic {
        Dynamic::from_blob(bytes.to_vec())
    }
}

fn dynamic_to_value<B: ValueBuilder>(b: &B, d: &Dynamic) -> Result<B::Value, String> {
    if d.is_unit() {
        Ok(b.unit())
    } else if let Ok(x) = d.as_bool() {
        Ok(b.bool(x))
    } else if let Ok(i) = d.as_int() {
        Ok(b.int(i))
    } else if let Ok(f) = d.as_float() {
        Ok(b.float(f))
    } else if let Some(value) = d.clone().try_cast::<u64>() {
        Ok(b.uint(value))
    } else if let Some(function) = d.clone().try_cast::<FnPtr>() {
        let name = if function.is_anonymous() {
            "<anonymous>"
        } else {
            function.fn_name()
        };
        Ok(b.map(vec![
            ("kind".into(), b.string("function")),
            ("name".into(), b.string(name)),
            ("anonymous".into(), b.bool(function.is_anonymous())),
            (
                "curried_argument_count".into(),
                b.uint(function.curry().len() as u64),
            ),
        ]))
    } else if d.is_string() {
        d.clone()
            .into_string()
            .map(|value| b.string(&value))
            .map_err(|error| format!("could not read Rhai string from scenario state: {error}"))
    } else if let Some(bytes) = d.clone().try_cast::<rhai::Blob>() {
        Ok(b.bytes(&bytes))
    } else if let Some(transform) = d.clone().try_cast::<DTransform>() {
        Ok(b.transform(transform))
    } else if let Some(vector) = d.clone().try_cast::<DVec3>() {
        Ok(b.vec3(vector.x, vector.y, vector.z))
    } else if let Some(quaternion) = d.clone().try_cast::<DQuat>() {
        Ok(b.quat(quaternion.x, quaternion.y, quaternion.z, quaternion.w))
    } else if let Some(arr) = d.clone().try_cast::<rhai::Array>() {
        arr.iter()
            .map(|value| dynamic_to_value(b, value))
            .collect::<Result<Vec<_>, _>>()
            .map(|values| b.array(values))
    } else if let Some(m) = d.clone().try_cast::<Map>() {
        m.into_iter()
            .map(|(key, value)| dynamic_to_value(b, &value).map(|value| (key.to_string(), value)))
            .collect::<Result<Vec<_>, _>>()
            .map(|entries| b.map(entries))
    } else {
        Err(format!(
            "scenario state contains unsupported Rhai value type `{}`",
            d.type_name()
        ))
    }
}

/// The calling World's hook registry. Hook functions run inside that World's
/// script scope; the handle is cloned out so a policy that re-enters the World
/// is invoked after the World borrow ends.
fn world_hook_registry() -> Result<lunco_hooks::HookRegistry, String> {
    bridge_core::with_world(|world| world.get_resource::<lunco_hooks::HookRegistry>().cloned())
        .ok_or_else(|| "hook access requires a live World".to_owned())?
        .ok_or_else(|| "the World has no hook registry".to_owned())
}

fn hook_installed(id: &str) -> bool {
    world_hook_registry().is_ok_and(|hooks| hooks.get(id).is_some())
}

fn hook_operation_result(
    id: &str,
    ok: bool,
    status: &str,
    installed: bool,
    value: Dynamic,
    error: Option<&str>,
) -> Dynamic {
    let mut map = Map::new();
    map.insert("id".into(), Dynamic::from(id.to_owned()));
    map.insert("ok".into(), Dynamic::from_bool(ok));
    map.insert("status".into(), Dynamic::from(status.to_owned()));
    map.insert("installed".into(), Dynamic::from_bool(installed));
    map.insert("value".into(), value);
    map.insert(
        "error".into(),
        error
            .map(|error| Dynamic::from(bridge_core::project_script_text(error.to_owned())))
            .unwrap_or(Dynamic::UNIT),
    );
    Dynamic::from_map(map)
}

fn lifecycle_status_value(status: &crate::policy::LifecyclePolicyReport) -> HookValue {
    HookValue::map([
        ("event", HookValue::Str(status.event.clone())),
        ("status", HookValue::Str(status.status.clone())),
        (
            "runtime_context",
            status
                .runtime_context
                .map(lunco_hooks::runtime_context_hook_value)
                .unwrap_or(HookValue::Unit),
        ),
        ("result", status.result.clone().unwrap_or(HookValue::Unit)),
        (
            "error",
            status
                .error
                .clone()
                .map(HookValue::Str)
                .unwrap_or(HookValue::Unit),
        ),
    ])
}

fn native_plugins_status_value(world: &World) -> HookValue {
    #[cfg(feature = "native-plugins")]
    {
        let Some(plugins) = world.get_resource::<crate::native_plugins::NativeTwinPlugins>() else {
            return HookValue::map([
                ("loaded", HookValue::Array(Vec::new())),
                ("failed", HookValue::Array(Vec::new())),
            ]);
        };
        return HookValue::map([
            (
                "loaded",
                HookValue::Array(
                    plugins
                        .loaded
                        .iter()
                        .map(|plugin| HookValue::Str(plugin.id().to_owned()))
                        .collect(),
                ),
            ),
            (
                "failed",
                HookValue::Array(plugins.failed.iter().cloned().map(HookValue::Str).collect()),
            ),
        ]);
    }

    #[cfg(not(feature = "native-plugins"))]
    {
        let _ = world;
        HookValue::map([
            ("loaded", HookValue::Array(Vec::new())),
            ("failed", HookValue::Array(Vec::new())),
        ])
    }
}

/// Native discovery view of the last authored application/Twin policy load.
///
/// The API catalog owns serialization for external clients. The world bridge
/// keeps this report in the same typed value ABI used by hooks and queries.
pub fn policy_status_value(world: &World) -> HookValue {
    let Some(registry) = world.get_resource::<crate::policy::ScriptedPolicyRegistry>() else {
        return HookValue::map([
            ("scope", HookValue::Str(String::new())),
            ("installed", HookValue::Array(Vec::new())),
            ("failed", HookValue::Array(Vec::new())),
            ("unavailable", HookValue::Array(Vec::new())),
            ("required_failures", HookValue::Array(Vec::new())),
            ("error", HookValue::Unit),
            ("lifecycle", lifecycle_status_value(&Default::default())),
            ("native_plugins", native_plugins_status_value(world)),
        ]);
    };
    let status = &registry.status;
    HookValue::map([
        ("scope", HookValue::Str(status.scope.clone())),
        (
            "installed",
            HookValue::Array(
                status
                    .installed
                    .iter()
                    .cloned()
                    .map(HookValue::Str)
                    .collect(),
            ),
        ),
        (
            "failed",
            HookValue::Array(status.failed.iter().cloned().map(HookValue::Str).collect()),
        ),
        (
            "unavailable",
            HookValue::Array(
                status
                    .unavailable
                    .iter()
                    .cloned()
                    .map(HookValue::Str)
                    .collect(),
            ),
        ),
        (
            "required_failures",
            HookValue::Array(
                status
                    .required_failures
                    .iter()
                    .cloned()
                    .map(HookValue::Str)
                    .collect(),
            ),
        ),
        (
            "error",
            status
                .error
                .clone()
                .map(HookValue::Str)
                .unwrap_or(HookValue::Unit),
        ),
        ("lifecycle", lifecycle_status_value(&registry.lifecycle)),
        ("native_plugins", native_plugins_status_value(world)),
    ])
}

/// Language-neutral SysML query retained for API consumers. Rhai callers that
/// need a subset select tables and identities through the generic `query`
/// surface, keeping report policy out of this Rust adapter.
fn sysml_report_value(path: &str) -> Dynamic {
    #[cfg(feature = "sysml")]
    let report = bridge_core::with_world(|world| {
        let report = lunco_scene_validation::validate::analyze_sysml_reference(world, path);
        lunco_hooks_rhai::hook_to_dynamic(
            &lunco_scene_validation::sysml_analysis::sysml_report_facts(
                &report,
                &Default::default(),
            ),
        )
    })
    .unwrap_or_else(|| {
        sysml_value_error(
            path,
            "",
            "SysML source reports require an active world scope",
        )
    });
    #[cfg(not(feature = "sysml"))]
    let report = bridge_core::query(
        &RhaiBuilder,
        "AnalyzeSysml",
        HookValue::map([("path", HookValue::Str(path.to_owned()))]),
    )
    .unwrap_or_else(|message| sysml_value_error(path, "", &message));
    let issue = sysml_report_issue(&report, "AnalyzeSysml");
    publish_sysml_warning(path, None, issue.as_deref());
    report
}

#[cfg(feature = "sysml")]
fn sysml_analysis_value(path: &str) -> Dynamic {
    let Some(report) = bridge_core::with_world(|world| {
        lunco_scene_validation::validate::analyze_sysml_reference(world, path)
    }) else {
        return sysml_value_error(path, "", "SysML analysis requires an active world scope");
    };
    let issue = (!report.ok).then(|| report.errors.join("; "));
    publish_sysml_warning(path, None, issue.as_deref());
    let mut result = Map::new();
    result.insert("path".into(), Dynamic::from(report.path));
    result.insert("kind".into(), Dynamic::from(report.kind));
    result.insert("ok".into(), Dynamic::from_bool(report.ok));
    result.insert(
        "errors".into(),
        Dynamic::from_array(report.errors.into_iter().map(Dynamic::from).collect()),
    );
    result.insert(
        "warnings".into(),
        Dynamic::from_array(report.warnings.into_iter().map(Dynamic::from).collect()),
    );
    if let Some(analysis) = report.sysml_analysis {
        result.insert(
            "analysis".into(),
            lunco_sysml_rhai::semantic_snapshot_dynamic(&analysis),
        );
    }
    Dynamic::from_map(result)
}

/// Open one revision-pinned SysML source session for Rhai.
///
/// The validated analysis is already cached by the SysML resolver. Returning
/// the native model handle keeps repeated typed lookups on one immutable
/// snapshot instead of rebuilding a dynamic report for every attribute.
#[cfg(feature = "sysml")]
fn sysml_model_from_world(path: &str) -> Result<lunco_sysml_rhai::SysmlModelValue, Dynamic> {
    let anchored = script_twin_address(path).map_err(|error| sysml_value_error(path, "", error))?;
    let path = anchored.as_str();
    let Some(analysis) = bridge_core::with_world(|world| {
        lunco_scene_validation::validate::sysml_model_analysis(world, path)
    }) else {
        return Err(sysml_value_error(
            path,
            "",
            "SysML analysis requires an active world scope",
        ));
    };
    let analysis = analysis.map_err(|errors| sysml_value_error(path, "", errors.join("; ")))?;
    publish_sysml_warning(path, None, None);
    Ok(lunco_sysml_rhai::SysmlModelValue::new(path, analysis))
}

/// Bind a Twin-root path (`twin:/rel`) or a dependency address
/// (`twin://<name>/rel`) to the calling script's own Twin and return the Twin source address commands accept. Other addresses pass
/// through unchanged. Scripts never name their Twin or its mount authority;
/// binding uses the shared path algebra with the script's Twin as anchor.
fn script_twin_address(path: &str) -> Result<String, String> {
    let own = lunco_assets_path::twin_root_relative(path).is_some();
    if !own && lunco_assets_core::parse_twin_uri(path).is_none() {
        return Ok(path.to_owned());
    }
    let identity = bridge_core::twin_source_identity();
    if identity.is_empty() {
        return if own {
            Err("a `twin:/` path needs a script that belongs to a Twin".to_owned())
        } else {
            Ok(path.to_owned())
        };
    }
    Ok(lunco_assets_path::canonicalize(
        path,
        &lunco_assets_core::twin_uri(&identity, ""),
    ))
}

#[cfg(feature = "sysml")]
fn sysml_model_value(path: &str) -> Dynamic {
    match sysml_model_from_world(path) {
        Ok(model) => Dynamic::from(model),
        Err(error) => error,
    }
}

/// Path-based SysML constraint result for API/MCP and other dynamic clients.
///
/// This deliberately returns the same structured result as the native model
/// method, without requiring a caller to retain a Rust-backed Rhai handle.
#[cfg(feature = "sysml")]
fn sysml_constraint_ir_value(path: &str, name: &str) -> Dynamic {
    match sysml_model_from_world(path) {
        Ok(mut model) => lunco_sysml_rhai::constraint_ir_value(&mut model, name),
        Err(error) => error,
    }
}

/// Path-based Rumoca lowering result for API/MCP and other dynamic clients.
#[cfg(feature = "sysml")]
fn sysml_modelica_constraint_value(path: &str, name: &str) -> Dynamic {
    match sysml_model_from_world(path) {
        Ok(mut model) => lunco_sysml_rhai::modelica_constraint_value(&mut model, name),
        Err(error) => error,
    }
}

/// Path-based neutral-IR evaluator for API/MCP and other dynamic clients.
#[cfg(feature = "sysml")]
fn sysml_evaluate_constraint_value(
    path: &str,
    name: &str,
    observations: rhai::Array,
    absolute_tolerance: f64,
    relative_tolerance: f64,
) -> Dynamic {
    match sysml_model_from_world(path) {
        Ok(mut model) => lunco_sysml_rhai::evaluate_constraint_value(
            &mut model,
            name,
            observations,
            absolute_tolerance,
            relative_tolerance,
        ),
        Err(error) => error,
    }
}

#[cfg(feature = "sysml")]
fn sysml_attribute_value(path: &str, qualified_name: &str) -> Dynamic {
    let Some(report) = bridge_core::with_world(|world| {
        lunco_scene_validation::validate::analyze_sysml_reference(world, path)
    }) else {
        return sysml_value_error(
            path,
            qualified_name,
            "SysML analysis requires an active world scope",
        );
    };
    if !report.ok {
        return sysml_value_error(path, qualified_name, report.errors.join("; "));
    }
    let Some(analysis) = report.sysml_analysis else {
        return sysml_value_error(path, qualified_name, "SysML source analysis is unavailable");
    };
    let Some(attribute) = analysis
        .attributes()
        .iter()
        .find(|attribute| attribute.qualified_name == qualified_name)
    else {
        return sysml_value_error(
            path,
            qualified_name,
            format!("SysML attribute is missing: {qualified_name}"),
        );
    };
    publish_sysml_warning(path, Some(qualified_name), None);
    let mut result = Map::new();
    result.insert("ok".into(), Dynamic::from_bool(true));
    result.insert("found".into(), Dynamic::from_bool(true));
    result.insert(
        "source_revision".into(),
        Dynamic::from(analysis.source_revision()),
    );
    result.insert("attribute".into(), Dynamic::from(attribute.clone()));
    Dynamic::from_map(result)
}

#[cfg(feature = "sysml")]
fn sysml_typed_value(path: &str, qualified_name: &str) -> Dynamic {
    let selected = sysml_attribute_value(path, qualified_name);
    if let Some(issue) = sysml_map_issue(
        &selected.clone().try_cast::<Map>().unwrap_or_default(),
        "SysML attribute lookup",
    ) {
        return sysml_value_error(path, qualified_name, issue);
    }
    let Some(attribute) = selected
        .clone()
        .try_cast::<Map>()
        .and_then(|selected| selected.get("attribute").cloned())
    else {
        return sysml_value_error(
            path,
            qualified_name,
            "SysML lookup omitted its native attribute",
        );
    };
    let Some(value) = lunco_sysml_rhai::typed_dynamic_attribute_value(attribute) else {
        return sysml_value_error(
            path,
            qualified_name,
            format!("SysML attribute has no supported native literal: {qualified_name}"),
        );
    };
    sysml_value_success(path, qualified_name, value)
}

#[cfg(feature = "sysml")]
fn sysml_typed_value_from_report(report: &Map, qualified_name: &str) -> Dynamic {
    let path = report
        .get("path")
        .and_then(|value| value.clone().into_string().ok())
        .unwrap_or_else(|| "<report>".into());
    if let Some(issue) = sysml_map_issue(report, "AnalyzeSysml") {
        return sysml_value_error(&path, qualified_name, issue);
    }
    let Some(analysis) = report
        .get("analysis")
        .and_then(|value| value.clone().try_cast::<Map>())
    else {
        return sysml_value_error(
            &path,
            qualified_name,
            "AnalyzeSysml report omitted its analysis snapshot",
        );
    };
    let Some(attributes) = analysis
        .get("attributes")
        .and_then(|value| value.clone().try_cast::<rhai::Array>())
    else {
        return sysml_value_not_projected(&path, qualified_name);
    };
    let selected_attribute = attributes.into_iter().find_map(|attribute| {
        let attribute = attribute.try_cast::<Map>()?;
        let name = attribute
            .get("qualified_name")
            .cloned()?
            .into_string()
            .ok()?;
        (name == qualified_name).then_some(attribute)
    });
    let Some(attribute) = selected_attribute else {
        return sysml_value_error(
            &path,
            qualified_name,
            format!("SysML attribute is missing: {qualified_name}"),
        );
    };
    if let Some(value) = attribute
        .get("typed_value")
        .filter(|value| !value.is_unit())
    {
        return sysml_value_success(&path, qualified_name, value.clone());
    }
    sysml_typed_value(&path, qualified_name)
}

fn sysml_report_issue(report: &Dynamic, operation: &str) -> Option<String> {
    let Some(report) = report.clone().try_cast::<Map>() else {
        return Some(format!("{operation} did not return a structured report"));
    };
    sysml_map_issue(&report, operation)
}

fn sysml_map_issue(report: &Map, operation: &str) -> Option<String> {
    match report.get("ok").and_then(|value| value.as_bool().ok()) {
        Some(true) => None,
        Some(false) => {
            if let Some(message) = report
                .get("error")
                .and_then(|value| value.clone().into_string().ok())
            {
                return Some(message);
            }
            let errors = report
                .get("errors")
                .and_then(|value| value.clone().try_cast::<rhai::Array>())
                .map(|errors| {
                    errors
                        .into_iter()
                        .filter_map(|value| value.into_string().ok())
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .filter(|errors| !errors.is_empty());
            Some(errors.unwrap_or_else(|| format!("{operation} rejected the SysML source")))
        }
        None => Some(format!("{operation} report omitted its `ok` status")),
    }
}

#[cfg(feature = "sysml")]
fn sysml_value_error(path: &str, qualified_name: &str, message: impl Into<String>) -> Dynamic {
    let message = message.into();
    publish_sysml_warning(path, Some(qualified_name), Some(&message));
    let mut result = Map::new();
    result.insert("ok".into(), Dynamic::from_bool(false));
    result.insert("found".into(), Dynamic::from_bool(false));
    result.insert("error".into(), Dynamic::from(message));
    Dynamic::from_map(result)
}

#[cfg(feature = "sysml")]
fn sysml_value_success(path: &str, qualified_name: &str, value: Dynamic) -> Dynamic {
    publish_sysml_warning(path, Some(qualified_name), None);
    let mut result = Map::new();
    result.insert("ok".into(), Dynamic::from_bool(true));
    result.insert("found".into(), Dynamic::from_bool(true));
    result.insert("value".into(), value);
    Dynamic::from_map(result)
}

#[cfg(feature = "sysml")]
fn sysml_value_not_projected(path: &str, qualified_name: &str) -> Dynamic {
    publish_sysml_warning(path, Some(qualified_name), None);
    let mut result = Map::new();
    result.insert("ok".into(), Dynamic::from_bool(true));
    result.insert("found".into(), Dynamic::from_bool(false));
    Dynamic::from_map(result)
}

fn publish_sysml_warning(path: &str, qualified_name: Option<&str>, issue: Option<&str>) {
    let subject = path.to_owned();
    let _ = bridge_core::with_world(|world| {
        let Some(mut diagnostics) = world.get_resource_mut::<lunco_core::RuntimeDiagnostics>()
        else {
            return;
        };
        diagnostics.findings.retain(|finding| {
            finding.producer != "rhai-sysml"
                || finding.code != "sysml-query"
                || finding.subject != subject
        });
        if let Some(message) = issue {
            let message = match qualified_name {
                Some(name) => format!("{message} (attribute `{name}`)"),
                None => message.to_owned(),
            };
            diagnostics.findings.push(lunco_core::RuntimeDiagnostic {
                code: "sysml-query".into(),
                severity: lunco_core::DiagnosticSeverity::Warning,
                producer: "rhai-sysml".into(),
                subject,
                message,
            });
        }
    });
}

/// Convert a Rhai value to the engine-wide telemetry ABI without stringifying
/// unsupported native values. Scalars, arrays, maps, vectors, and quaternions
/// retain their typed structure; a unit value is a bare pulse.
fn rhai_to_telemetry(value: &Dynamic) -> Result<TelemetryValue, String> {
    if value.is_unit() {
        Ok(TelemetryValue::Bool(true))
    } else if value.is::<u64>() {
        Ok(TelemetryValue::U64(value.clone().cast::<u64>()))
    } else if let Ok(f) = value.as_float() {
        Ok(TelemetryValue::F64(f))
    } else if let Ok(i) = value.as_int() {
        Ok(TelemetryValue::I64(i))
    } else if let Ok(b) = value.as_bool() {
        Ok(TelemetryValue::Bool(b))
    } else if value.is_string() {
        Ok(TelemetryValue::String(
            value
                .clone()
                .into_string()
                .map_err(|error| error.to_string())?,
        ))
    } else if let Some(vector) = value.clone().try_cast::<DVec3>() {
        Ok(TelemetryValue::Array(vec![
            TelemetryValue::F64(vector.x),
            TelemetryValue::F64(vector.y),
            TelemetryValue::F64(vector.z),
        ]))
    } else if let Some(quaternion) = value.clone().try_cast::<DQuat>() {
        Ok(TelemetryValue::Array(vec![
            TelemetryValue::F64(quaternion.x),
            TelemetryValue::F64(quaternion.y),
            TelemetryValue::F64(quaternion.z),
            TelemetryValue::F64(quaternion.w),
        ]))
    } else if let Some(items) = value.clone().try_cast::<rhai::Array>() {
        items
            .iter()
            .map(rhai_to_telemetry)
            .collect::<Result<Vec<_>, _>>()
            .map(TelemetryValue::Array)
    } else if let Some(entries) = value.clone().try_cast::<Map>() {
        entries
            .into_iter()
            .map(|(key, value)| Ok((key.to_string(), rhai_to_telemetry(&value)?)))
            .collect::<Result<BTreeMap<_, _>, String>>()
            .map(TelemetryValue::Map)
    } else {
        #[cfg(feature = "sysml")]
        if let Some(identity) = lunco_sysml_rhai::native_identity_to_dynamic(value) {
            return rhai_to_telemetry(&identity);
        }

        Err(format!(
            "emit does not accept Rhai value type `{}`; convert it to a scalar, vector, quaternion, array, or map",
            value.type_name()
        ))
    }
}

fn screen_position_array(value: &Dynamic) -> Option<[f32; 2]> {
    let values = value.clone().try_cast::<rhai::Array>()?;
    (values.len() == 2).then_some([
        values[0].as_float().ok()? as f32,
        values[1].as_float().ok()? as f32,
    ])
}

fn context_menu_items(
    value: &Dynamic,
) -> Result<Vec<lunco_scripting_rhai_core::ui_bridge::ScriptMenuItem>, String> {
    let values = value.clone().try_cast::<rhai::Array>().ok_or_else(|| {
        format!(
            "context-menu items must be an array, got {}",
            value.type_name()
        )
    })?;
    values
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let item_type = item.type_name().to_owned();
            let map = item.try_cast::<Map>().ok_or_else(|| {
                format!("context-menu item {index} must be an action map, got {item_type}")
            })?;
            let string_field = |name: &str| -> Result<String, String> {
                let value = map
                    .get(name)
                    .ok_or_else(|| format!("context-menu item {index} is missing `{name}`"))?;
                value
                    .clone()
                    .into_string()
                    .map_err(|_| format!("context-menu item {index} `{name}` must be a string"))
            };
            let label = string_field("label")?;
            let tool = string_field("tool")?;
            let hook = string_field("hook")?;
            if label.trim().is_empty() || tool.trim().is_empty() || hook.trim().is_empty() {
                return Err(format!(
                    "context-menu item {index} label, tool, and hook must not be empty"
                ));
            }
            let args = match map.get("args") {
                Some(value) => match rhai_to_telemetry(value)? {
                    TelemetryValue::Map(args) => TelemetryValue::Map(args),
                    _ => {
                        return Err(format!("context-menu item {index} `args` must be a map"));
                    }
                },
                None => TelemetryValue::Map(BTreeMap::new()),
            };
            Ok(lunco_scripting_rhai_core::ui_bridge::ScriptMenuItem {
                label,
                tool,
                hook,
                args,
            })
        })
        .collect()
}

// ── Native write: Dynamic → reflect ────────────────────────────────────────

// ── Engine construction ────────────────────────────────────────────────────

/// Compile the split prelude into one AST (per-file compile + `AST::merge`).
///
/// The prelude is the ergonomic policy layer (drive/distance/arrived/nav/HUD/…)
/// authored in Rhai. Its topic files are selected by the source-classification
/// policy and supplied by the runtime asset pipeline — sorted by path for a deterministic
/// merge, the files being pure `fn` definitions so order is semantically
/// irrelevant. Flat namespace, identical to compiling one concatenated string, but a
/// syntax error is logged with the offending file's name and a position relative
/// to that file (error locality). Both prelude uses — the global module and the
/// per-scenario `prelude_ast` merge — go through here.
pub fn compile_prelude_set_for_runtime(
    engine: &Engine,
    files: Vec<(String, String)>,
) -> Result<AST, String> {
    compile_prelude_set(engine, files)
}

/// Compile a script so its own top-level `const`s are visible inside its `fn`s.
///
/// # Scope: this folds bare `X`, NOT `global::X`
///
/// Constant propagation rewrites *identifier* uses inside function bodies. A
/// script that reads its constant as `global::X` is doing a namespaced lookup,
/// which the optimizer does not touch and which resolves at runtime against the
/// `GlobalRuntimeState` — see [`lunco_scripting_rhai_core::module_resolver::top_level_hoist_source`] for the half that makes
/// `global::X` work. The two mechanisms are complementary and every script gets
/// both; there is no per-caller variation.
///
/// Rhai functions are **pure**: a function body cannot see script-level variables
/// at runtime, so a top-level `const HOVER = 0.327;` referenced inside
/// `fn descent_throttle()` is not merely absent — it throws mid-tick, which in a
/// scenario means the shot stalls and the recorder spools frames. Authors hit this
/// constantly, because every other language they know closes over module scope.
///
/// Rhai's supported answer is **constant propagation**: the optimizer folds
/// constants into function bodies, but only ones supplied in the [`Scope`] handed
/// to [`Engine::compile_with_scope`] — the script's own `const` statements are not
/// in that scope, which is why a plain `Engine::compile` (an empty scope, see
/// rhai's `api/compile.rs`) leaves them unresolved.
///
/// So we do the documented two-pass: parse once to read the top-level literal
/// constants back out with [`AST::iter_literal_variables`], seed them into a scope
/// as constants, then re-compile against it. The second pass is what folds them
/// into the function bodies. This keeps authored scripts idiomatic — a `const` at
/// the top of the file means what it looks like it means — instead of forcing the
/// inline-the-magic-number workaround.
///
/// Only *literal* constants fold (rhai's `get_literal_value`); a `const X = f();`
/// is not a literal and is silently skipped, retaining today's behaviour. Folding
/// clones the value into every use site, which is why this is right for scalars
/// and why authors should keep large arrays/maps out of `const`.
/// Extract the script's TOP-LEVEL `import` statements as compilable source, or
/// `None` if it has none.
///
/// # Why this exists
///
/// MEASURED: a scenario with `import "twin://ep1/shot_camera" as cam;` at the top
/// compiles fine, then throws `Module not found: cam` on every tick as soon as a
/// `fn` body calls `cam::foo()`.
///
/// The cause is not rhai's function purity rule (that governs *variables*).
/// Imports live in the `GlobalRuntimeState`'s import stack, and rhai does NOT
/// clear it when entering a script function — `func/script.rs` records
/// `orig_imports_len` on entry and only `truncate_imports(orig_imports_len)` on
/// exit, and `eval/expr.rs::search_imports` resolves a qualified call's root
/// against exactly that stack. So a function CAN see a top-level import — but only
/// within the same evaluation run, because `GlobalRuntimeState` is created per
/// `Engine::call_fn`/`eval` call and dropped with it.
///
/// Rhai's own answer is [`rhai::CallFnOptions::eval_ast`], documented in
/// `api/call_fn.rs` as *"Evaluate the AST to load necessary modules before calling
/// the function? Default `true`"* — i.e. re-run the top level so the imports are
/// on the stack when the function runs. We cannot use it directly: this runtime
/// deliberately sets `eval_ast(false)` because a scenario's top level touches the
/// World and seeds `const` globals, and re-running it every tick would re-fire
/// those side effects.
///
/// So we take rhai's mechanism and narrow its input: build a second AST whose
/// STATEMENTS are only the `import`s and whose functions are the whole program
/// (see [`CompiledProgram::hook_target`]), and call hooks against that with
/// `eval_ast(true)`. Each hook call then re-executes the imports and nothing else.
/// That is cheap — [`lunco_scripting_rhai_core::module_resolver::AssetModuleResolver`] memoizes
/// compiled modules, so a re-import is a hash lookup plus an `Arc` clone.
///
/// # Why not `Engine::register_static_module`
///
/// That is the other way `search_imports` can find a root (`eval/expr.rs` falls
/// back to `self.global_sub_modules`), and it is wrong here: the `Engine` is an
/// `Arc` SHARED by every scenario, so registering one scenario's `cam` alias would
/// make it resolve inside every other scenario too — and two scenarios using the
/// same alias for different modules would silently shadow each other. Per-scenario
/// state must not be stored on a shared engine.
///
/// # Extraction
///
/// `AST::statements()` is behind rhai's `internals` feature, which this workspace
/// does not enable, so the statements are recovered from the source text with a
/// small scanner that tracks string/comment state and brace depth. Only depth-0
/// statements whose first token is `import` are taken — an `import` inside a `fn`
/// is already visible to that `fn` and must not be hoisted. Anything the scanner
/// mis-reads shows up as a parse failure of the extracted snippet. The compile
/// path reports that failure at authoring time; it never falls back to a second,
/// semantically different execution path.
///
/// # Why `const` is hoisted alongside `import`
///
/// Identical mechanism, identical cause. A top-level `const HOVER = 0.327;` read
/// inside a `fn` as `global::HOVER` is a namespaced lookup resolved against the
/// `GlobalRuntimeState`'s constants, which rhai populates by EVALUATING the AST's
/// top level. This runtime sets `eval_ast(false)` (see above), so that never
/// happened and every such read threw `Variable not found: global::HOVER` mid-tick
/// — the exact shape of the `Module not found` bug this function already fixes for
/// imports. Hoisting the `const`s into the same statements-only AST means the hook
/// call re-runs them and the global namespace is seeded.
///
/// [`compile_with_script_consts`] is the other half: it folds bare `X`. Neither
/// subsumes the other, and both apply to EVERY script — scenario, inline
/// `info:sourceCode` — because they sit on the single compile path in
/// [`ScriptRuntime::compile`]. Authored scenarios are not special: the application
/// menu submits `RunScenarioAsset`, which lands here like any other scenario.
///
/// ⚠ COST: a hoisted `const` re-evaluates on every hook call. That is free for the
/// literals this is meant for and wrong for `const X = expensive();` — but such a
/// const is not literal, so it never folded either, and re-running it is strictly
/// more correct than the previous "throws at runtime".
/// Build the "hoisted statements only" AST described on
/// [`lunco_scripting_rhai_core::module_resolver::top_level_hoist_source`]:
/// the script's top-level `import` and `const` statements as the BODY, the full
/// prelude-merged program's functions as the LIBRARY.
///
/// `full` is the already prelude-merged program; [`AST::clone_functions_only`]
/// takes its functions without its statements, so merging gives exactly
/// `imports + every callable`, which is what a hook call needs.
///
/// Returns `Ok(None)` when the script has no top-level imports or consts. If the
/// extracted snippet does not parse, compilation fails: silently returning the
/// old AST would make the authored script fail later, inside a hook, with a
/// misleading missing-module/global error.
fn build_hoisted_ast(
    engine: &Engine,
    source: &str,
    full: &AST,
    asset_id: Option<&str>,
) -> Result<Option<AST>, rhai::ParseError> {
    let Some(hoisted) = lunco_scripting_rhai_core::module_resolver::top_level_hoist_source(source)
    else {
        return Ok(None);
    };
    let head = engine.compile(&hoisted)?;
    let mut merged = head.merge(&full.clone_functions_only());
    // `AST::merge` adopts the RIGHT operand's source and drops both if it has
    // none, so set the id on the RESULT rather than relying on either input —
    // this AST is the one hook calls run against, so it is the one whose
    // `source()` rhai will hand the module resolver.
    if let Some(id) = asset_id {
        merged.set_source(id);
    }
    Ok(Some(merged))
}

/// Native task leaves call their callback through the current Rhai evaluation so
/// imports and the scenario's compiled function set remain available. Anonymous
/// closures and named callbacks borrow the persistent lifecycle map as `this`.
/// Named pointers are resolved against the task AST before invocation.
const TASK_INVOKER_FN: &str = "__luncosim_invoke_task";

fn invoke_task(
    context: NativeCallContext,
    this: &mut Dynamic,
    f: FnPtr,
    me: i64,
) -> Result<Dynamic, Box<rhai::EvalAltResult>> {
    // Anonymous closures and named `Fn("name")` callbacks both use `(me)` and
    // read/write the persistent state through the bound `this` pointer.
    f.call_as_method_within_context::<Dynamic>(&context, this, (me,))
}

/// Build the AST used by native task leaves. It contains the same callable
/// functions as the scenario, the authored imports/consts when there are any,
/// It has no world-touching top-level statements other than the imports/consts
/// intentionally hoisted for this call. The task invoker is a native engine
/// function so it can call the closure with a bound `this` pointer.
fn build_task_ast(full: &AST, imports: Option<&AST>, asset_id: Option<&str>) -> AST {
    let mut base = imports
        .cloned()
        .unwrap_or_else(|| full.clone_functions_only());
    if let Some(id) = asset_id {
        base.set_source(id);
    }
    base
}

fn scenario_compile_key(source: &str, asset_id: Option<&str>) -> u64 {
    Fnv1a::default()
        .write_bytes(source.as_bytes())
        .write_u64(source.len() as u64)
        .write_bytes(asset_id.unwrap_or("").as_bytes())
        .finish()
}

/// Role of one exact source body incorporated into a compiled Rhai scenario.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RhaiSourceRole {
    /// The scenario source passed to the runtime, either inline or asset-backed.
    ScenarioRoot,
    /// A transitive source-backed literal import.
    ImportedModule,
    /// An authored source installed into the scenario prelude.
    Prelude,
}

/// Strong content identity for one exact Rhai source body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RhaiSourceContent {
    /// The source's role in the compiled scenario.
    pub role: RhaiSourceRole,
    /// Stable asset identity, or a content-derived identity for an inline root.
    pub source_id: String,
    /// CIDv1 raw/SHA-256 address of the exact UTF-8 source bytes.
    pub cid: lunco_hash::content::Cid,
}

/// Exact root, source-backed import, and prelude inputs represented by a
/// successfully prepared Rhai scenario.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RhaiContentClosure {
    /// Sources sorted by role and stable source identity.
    pub sources: Vec<RhaiSourceContent>,
}

/// Why a prepared scenario cannot provide a complete, unambiguous source set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RhaiContentClosureError {
    /// A source role has no stable identity.
    EmptySourceId { role: RhaiSourceRole },
    /// Two sources of the same role use one stable identity.
    DuplicateSourceId {
        role: RhaiSourceRole,
        source_id: String,
    },
    /// A prelude's literal import graph could not be resolved unambiguously.
    ImportDiscoveryFailed { source_id: String, message: String },
    /// An import was resolved outside the retained source registry or is absent.
    MissingDependencySource { source_id: String },
}

impl std::fmt::Display for RhaiContentClosureError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptySourceId { role } => {
                write!(formatter, "Rhai {role:?} source has an empty identity")
            }
            Self::DuplicateSourceId { role, source_id } => write!(
                formatter,
                "Rhai {role:?} sources duplicate identity `{source_id}`"
            ),
            Self::ImportDiscoveryFailed { source_id, message } => write!(
                formatter,
                "Rhai prelude `{source_id}` import discovery failed: {message}"
            ),
            Self::MissingDependencySource { source_id } => write!(
                formatter,
                "Rhai import `{source_id}` has no retained source text"
            ),
        }
    }
}

impl std::error::Error for RhaiContentClosureError {}

fn collect_rhai_source_dependencies(
    root_dependencies: &[lunco_scripting_rhai_core::module_resolver::AssetModuleDependency],
    prelude_files: &[(String, String)],
    sources: &std::collections::BTreeMap<String, String>,
) -> (
    Vec<lunco_scripting_rhai_core::module_resolver::AssetModuleDependency>,
    Option<RhaiContentClosureError>,
) {
    use lunco_scripting_rhai_core::module_resolver::AssetModuleDependency;

    fn insert_dependency(
        dependencies: &mut std::collections::BTreeMap<String, Option<String>>,
        dependency: &AssetModuleDependency,
    ) -> Option<RhaiContentClosureError> {
        if let Some(source) = dependencies.get(&dependency.id) {
            if source != &dependency.source {
                return Some(RhaiContentClosureError::DuplicateSourceId {
                    role: RhaiSourceRole::ImportedModule,
                    source_id: dependency.id.clone(),
                });
            }
        } else {
            dependencies.insert(dependency.id.clone(), dependency.source.clone());
        }
        None
    }

    let mut dependencies = std::collections::BTreeMap::new();
    let mut error = None;
    for dependency in root_dependencies {
        let dependency_error = insert_dependency(&mut dependencies, dependency);
        if error.is_none() {
            error = dependency_error;
        }
    }
    for (source_id, source) in prelude_files {
        match lunco_scripting_rhai_core::module_resolver::asset_import_closure(
            source,
            Some(source_id),
            sources,
        ) {
            Ok(closure) => {
                for dependency in closure.dependencies {
                    let dependency_error = insert_dependency(&mut dependencies, &dependency);
                    if error.is_none() {
                        error = dependency_error;
                    }
                }
            }
            Err(import_error) => {
                if error.is_none() {
                    error = Some(RhaiContentClosureError::ImportDiscoveryFailed {
                        source_id: source_id.clone(),
                        message: import_error.message,
                    });
                }
                for dependency in import_error.dependencies {
                    let dependency_error = insert_dependency(&mut dependencies, &dependency);
                    if error.is_none() {
                        error = dependency_error;
                    }
                }
            }
        }
    }
    (
        dependencies
            .into_iter()
            .map(|(id, source)| AssetModuleDependency { id, source })
            .collect(),
        error,
    )
}

fn build_rhai_content_closure(
    root_source: &str,
    root_asset_id: Option<&str>,
    dependencies: &[lunco_scripting_rhai_core::module_resolver::AssetModuleDependency],
    prelude_files: &[(String, String)],
) -> Result<RhaiContentClosure, RhaiContentClosureError> {
    let root_cid = lunco_hash::content::cid(root_source.as_bytes());
    let root_id = root_asset_id
        .map(str::to_owned)
        .unwrap_or_else(|| format!("inline:{root_cid}"));
    let mut sources = Vec::with_capacity(1 + dependencies.len() + prelude_files.len());
    let mut add_source = |role, source_id: String, source: &str| {
        if source_id.is_empty() {
            return Err(RhaiContentClosureError::EmptySourceId { role });
        }
        sources.push(RhaiSourceContent {
            role,
            source_id,
            cid: lunco_hash::content::cid(source.as_bytes()),
        });
        Ok(())
    };

    add_source(RhaiSourceRole::ScenarioRoot, root_id, root_source)?;
    for dependency in dependencies {
        let source = dependency.source.as_deref().ok_or_else(|| {
            RhaiContentClosureError::MissingDependencySource {
                source_id: dependency.id.clone(),
            }
        })?;
        add_source(
            RhaiSourceRole::ImportedModule,
            dependency.id.clone(),
            source,
        )?;
    }
    for (source_id, source) in prelude_files {
        add_source(RhaiSourceRole::Prelude, source_id.clone(), source)?;
    }

    sources
        .sort_by(|left, right| (&left.role, &left.source_id).cmp(&(&right.role, &right.source_id)));
    for pair in sources.windows(2) {
        if pair[0].role == pair[1].role && pair[0].source_id == pair[1].source_id {
            return Err(RhaiContentClosureError::DuplicateSourceId {
                role: pair[0].role,
                source_id: pair[0].source_id.clone(),
            });
        }
    }
    Ok(RhaiContentClosure { sources })
}

fn prepare_compiled_program(
    engine: &Engine,
    prelude_ast: &AST,
    source: &str,
    asset_id: Option<&str>,
    prepared_ast: Option<AST>,
) -> Result<Arc<CompiledProgram>, Diagnostic> {
    let mut ast = match prepared_ast {
        Some(ast) => ast,
        None => compile_with_script_consts(engine, source)
            .map_err(|error| rhai_diagnostic(error.to_string(), error.position()))?,
    };
    if let Some(id) = asset_id {
        ast.set_source(id);
    }
    let own_functions = ast
        .iter_functions()
        .map(|function| function.name.to_owned())
        .collect();
    let self_called = crate::library_clash::self_called(&ast);
    let ast = prelude_ast.merge(&ast);
    let mask = ProgramMask::from_ast(&ast);
    let imports_ast = build_hoisted_ast(engine, source, &ast, asset_id)
        .map_err(|error| rhai_diagnostic(error.to_string(), error.position()))?;
    let task_ast = build_task_ast(&ast, imports_ast.as_ref(), asset_id);
    Ok(Arc::new(CompiledProgram {
        ast,
        imports_ast,
        task_ast,
        mask,
        own_functions,
        self_called,
    }))
}

fn prepare_rhai_artifact(
    engine: &Engine,
    prelude_ast: &AST,
    source: &str,
    asset_id: Option<&str>,
    prelude_files: &[(String, String)],
    cached_program: Option<Arc<CompiledProgram>>,
    sources: &lunco_assets_runtime::script_source::ScriptSources,
    prepared_modules: &lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts,
    tools: &lunco_tools::ToolRegistry,
) -> PreparedRhaiWorkerResult {
    let (source_revision, snapshot) = sources.snapshot();
    let source_map = snapshot
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    let closure = match lunco_scripting_rhai_core::module_resolver::asset_import_closure(
        source,
        asset_id,
        &source_map,
    ) {
        Ok(closure) => closure,
        Err(error) => {
            return PreparedRhaiWorkerResult {
                source_revision,
                dependencies: error.dependencies,
                result: Err(Diagnostic::error(error.message, None, None)),
                cache_error: false,
            };
        }
    };
    let (dependencies, dependency_error) =
        collect_rhai_source_dependencies(&closure.dependencies, prelude_files, &source_map);
    let content_closure = dependency_error.map_or_else(
        || build_rhai_content_closure(source, asset_id, &dependencies, prelude_files),
        Err,
    );
    let prepared_root = asset_id.and_then(|id| prepared_modules.get(id, source));
    let first_load = cached_program.is_none();
    let program = match cached_program {
        Some(program) => Ok(program),
        None => prepare_compiled_program(engine, prelude_ast, source, asset_id, prepared_root),
    };
    let program = match program {
        Ok(program) => program,
        Err(diagnostic) => {
            return PreparedRhaiWorkerResult {
                source_revision,
                dependencies,
                result: Err(diagnostic),
                cache_error: true,
            };
        }
    };

    let modules = closure
        .modules
        .into_iter()
        .map(|(id, text)| {
            let mut ast = match prepared_modules.get(&id, &text) {
                Some(ast) => ast,
                None => compile_with_script_consts(engine, &text).map_err(|error| {
                    Diagnostic::error(
                        format!("imported Rhai module {id} failed to compile: {error}"),
                        None,
                        None,
                    )
                })?,
            };
            ast.set_source(&id);
            Ok((id, text, ast))
        })
        .collect::<Result<Vec<_>, Diagnostic>>();
    if let (true, Ok(modules)) = (first_load, &modules) {
        for clash in crate::library_clash::clashes(
            asset_id.unwrap_or("a program without a file"),
            &program.self_called,
            source,
            prelude_ast,
            modules.iter().map(|(id, _, ast)| (id.as_str(), ast)),
            tools,
            |text| compile_with_script_consts(engine, text).ok(),
        ) {
            warn!("[rhai] {clash}");
        }
    }
    PreparedRhaiWorkerResult {
        source_revision,
        dependencies,
        result: modules.map(|modules| {
            Arc::new(PreparedRhaiArtifact {
                program,
                modules,
                content_closure,
            })
        }),
        cache_error: false,
    }
}

fn compile_prelude_set(engine: &Engine, files: Vec<(String, String)>) -> Result<AST, String> {
    let mut acc: Option<AST> = None;
    for (name, src) in files {
        match compile_with_script_consts(engine, &src) {
            Ok(part) => {
                acc = Some(match acc {
                    Some(a) => a.merge(&part),
                    None => part,
                })
            }
            Err(e) => {
                error!("[rhai] prelude/{name}.rhai failed to parse: {e}");
                return Err(e.to_string());
            }
        }
    }
    acc.ok_or_else(|| "active Rhai prelude is empty".to_string())
}

/// Build the base rhai [`Engine`] with the World-bridge verbs and shared sandbox
/// caps. The prepared one-shot engine applies its lower operation ceiling after
/// authored prelude installation.
///
/// `sources` backs `import`, so a script reads other scripts through the scoped
/// asset sources only.
///
fn build_world_engine_base(
    tools: &lunco_tools::ToolRegistry,
    sources: lunco_assets_runtime::script_source::ScriptSources,
    prepared_modules: lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts,
) -> Engine {
    let mut engine = lunco_hooks_rhai::new_engine();
    engine.on_print(route_world_rhai_print);
    crate::http::register(&mut engine);
    crate::twin_files::register(&mut engine);
    crate::period_totals::register(&mut engine);
    #[cfg(not(target_arch = "wasm32"))]
    crate::datasets::register(&mut engine);

    lunco_hooks_rhai::register_json(&mut engine);
    lunco_hooks_rhai::register_value_functions(&mut engine);

    engine.register_fn(TASK_INVOKER_FN, invoke_task);

    // Keep normal asset imports and add registry-backed tool imports as two
    // regular Rhai resolvers. Tool imports come first so a successful registry
    // import is not logged as a missing asset before the second resolver sees it.
    // Dependencies are loaded only when a tool executes an `import`, rather than
    // precomputed in a second dependency graph.
    let mut resolvers = rhai::module_resolvers::ModuleResolversCollection::new();
    resolvers.push(lunco_tools_rhai::ToolModuleResolver::new(tools.clone()));
    resolvers.push(
        lunco_scripting_rhai_core::module_resolver::AssetModuleResolver::with_prepared_modules(
            sources,
            prepared_modules,
        ),
    );
    engine.set_module_resolver(resolvers);

    lunco_hooks_rhai::rhai_limits::apply(&mut engine);

    engine.register_fn(
        "command_available",
        |name: ImmutableString| -> Result<bool, Box<rhai::EvalAltResult>> {
            bridge_core::command_available(name.as_str()).map_err(script_runtime_error)
        },
    );

    // cmd(name, #{params}) -> #{ id, ok, status, data, error }. Routes through
    // ApiCommandEvent so it inherits macro-reflected dispatch, GlobalEntityId
    // resolution, and result recording. Terminal results carry status
    // applied/rejected/failed; genuinely deferred work remains pending until
    // command_result(id) observes the owner's result.
    engine.register_fn(
        "cmd",
        |ctx: NativeCallContext,
         name: ImmutableString,
         params: Map|
         -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            bridge_core::ensure_script_command_allowed(name.as_str())
                .map_err(script_runtime_error)?;
            let params =
                dynamic_to_hook_value(&Dynamic::from_map(params)).map_err(value_boundary_error)?;
            within_script_data_limits(
                &ctx,
                "cmd",
                &name,
                bridge_core::cmd(&RhaiBuilder, name.as_str(), params),
            )
        },
    );
    // cmd(name) -> #{...} — convenience for unit/all-defaulted commands.
    engine.register_fn(
        "cmd",
        |ctx: NativeCallContext,
         name: ImmutableString|
         -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            bridge_core::ensure_script_command_allowed(name.as_str())
                .map_err(script_runtime_error)?;
            let result = bridge_core::cmd(&RhaiBuilder, name.as_str(), HookValue::Map(Vec::new()));
            within_script_data_limits(&ctx, "cmd", &name, result)
        },
    );

    // command_result(id) -> #{ id, ok, status, data, error }. A deferred
    // command is not successful merely because it was accepted; scripts can
    // check this shared result surface on a later pass.
    engine.register_fn(
        "command_result",
        |id: Dynamic| -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            let id = unsigned_id(&id, "command_result")?;
            Ok(bridge_core::command_result(&RhaiBuilder, id))
        },
    );

    // open_context_menu(screen_position, items) is a typed script-to-UI bridge.
    // The payload is lowered directly to TelemetryValue and delivered as an
    // ECS event; it does not travel through the reflected JSON command seam.
    engine.register_fn(
        "open_context_menu",
        |screen_position: Dynamic, items: Dynamic| -> bool {
            if bridge_core::execution_context().phase == lunco_core::RuntimePhase::Stop {
                warn!("[rhai-ui] context menu rejected during scenario teardown");
                return false;
            }
            if let Err(error) = bridge_core::ensure_script_mutation_allowed() {
                warn!("[rhai-ui] context menu rejected: {error}");
                return false;
            }
            let Some(screen_position) = screen_position_array(&screen_position) else {
                warn!("[rhai-ui] context menu rejected: screen position must be [x, y]");
                return false;
            };
            let items = match context_menu_items(&items) {
                Ok(items) => items,
                Err(error) => {
                    warn!("[rhai-ui] context menu rejected: {error}");
                    return false;
                }
            };
            bridge_core::with_world(|world| {
                world.trigger(
                    lunco_scripting_rhai_core::ui_bridge::ScriptUiRequest::ContextMenu {
                        screen_position,
                        items,
                    },
                );
                true
            })
            .unwrap_or(false)
        },
    );

    // Vector + angle math, in Rust. Scripts pass the same `[x, y, z]` arrays
    // `world_pos`/`world_forward` return; see `lunco_scripting_rhai_core::rhai_math` for why this is
    // not the prelude's job.
    lunco_scripting_rhai_core::rhai_math::register(&mut engine);

    // SysML semantic wrappers share the existing f64 DVec3/DQuat registrations
    // instead of creating a second spatial type family. The feature is enabled
    // by the production SysML application profile.
    #[cfg(feature = "sysml")]
    lunco_sysml_rhai::register_sysml_types(&mut engine);

    // world_pos(id) -> [x, y, z] in the active simulation frame, or () on miss.
    engine.register_fn("world_pos", |id: i64| -> Dynamic {
        match spatial_bridge::world_pos(id as u64) {
            Some(v) => RhaiBuilder.array(vec![
                Dynamic::from_float(v.x),
                Dynamic::from_float(v.y),
                Dynamic::from_float(v.z),
            ]),
            None => Dynamic::UNIT,
        }
    });

    // Native counterpart for hot-loop geometry/control code.  Keep
    // `world_pos`'s array contract stable for existing authored scenarios; new
    // code opts in explicitly and lowers with `vec3_array` only at a report or
    // command boundary.
    engine.register_fn("world_pose", |id: i64| -> Dynamic {
        let Some((position, rotation)) = spatial_bridge::world_pose(id as u64) else {
            return Dynamic::UNIT;
        };
        let mut pose = rhai::Map::new();
        pose.insert(
            "pos".into(),
            lunco_scripting_rhai_core::rhai_math::to_native(position),
        );
        pose.insert("rot".into(), Dynamic::from(rotation));
        Dynamic::from_map(pose)
    });
    engine.register_fn("world_pos3", |id: i64| -> Dynamic {
        spatial_bridge::world_pos(id as u64)
            .map(lunco_scripting_rhai_core::rhai_math::to_native)
            .unwrap_or(Dynamic::UNIT)
    });

    // geolocation(id) -> #{ lat, lon, height } — where on the BODY the entity
    // is. Works for anything with a position (route point, mast, marker).
    // `()` when the scene has no `SiteAnchor` (an un-georeferenced sandbox) or
    // the anchor's body is absent.
    //
    // A MAP, not an [x,y,z] array: lat/lon/height are not interchangeable the
    // way an XYZ triple's components are, and a script that silently swapped
    // two of them would report a plausible WRONG place — the same class of
    // mistake `DZZ_HANDOFF.md` §5 warns about for the Y↔Z flip.
    engine.register_fn("geolocation", |id: i64| -> Dynamic {
        match spatial_bridge::geolocation(id as u64) {
            Some(g) => {
                let mut m = rhai::Map::new();
                m.insert("lat".into(), Dynamic::from_float(g.lat_deg));
                m.insert("lon".into(), Dynamic::from_float(g.lon_deg));
                m.insert("height".into(), Dynamic::from_float(g.height_m));
                Dynamic::from_map(m)
            }
            None => Dynamic::UNIT,
        }
    });

    crate::celestial::register(&mut engine);

    // world_forward(id) -> [x, y, z] unit heading in the active frame, or ().
    // The ONE read rhai can't derive itself (orientation needs the ECS
    // BigSpace hierarchy). Navigation policy is exposed separately by the
    // language-neutral `nav_command`; this just exposes the heading vector,
    // like world_pos exposes position.
    engine.register_fn("world_forward", |id: i64| -> Dynamic {
        match spatial_bridge::world_forward(id as u64) {
            Some(v) => RhaiBuilder.array(vec![
                Dynamic::from_float(v.x),
                Dynamic::from_float(v.y),
                Dynamic::from_float(v.z),
            ]),
            None => Dynamic::UNIT,
        }
    });

    engine.register_fn("world_forward3", |id: i64| -> Dynamic {
        spatial_bridge::world_forward(id as u64)
            .map(lunco_scripting_rhai_core::rhai_math::to_native)
            .unwrap_or(Dynamic::UNIT)
    });

    // nav_command(id, target, speed, radius) ->
    // #{ throttle, steer, brake, arrived } or () when the authored vehicle
    // capability/authoritative pose cannot produce a command. The navigation
    // law and its Ackermann leg state live in the language-neutral bridge/core;
    // Rhai only adapts the native vector/map representation.
    engine.register_fn(
        "nav_command",
        |id: i64, target: Dynamic, speed: f64, radius: f64| -> Dynamic {
            let Some(target) = lunco_scripting_rhai_core::rhai_math::to_vec3(&target) else {
                return Dynamic::UNIT;
            };
            let Some(command) =
                spatial_bridge::navigation_command(id as u64, target, speed, radius)
            else {
                return Dynamic::UNIT;
            };
            let mut map = Map::new();
            map.insert("throttle".into(), Dynamic::from_float(command.throttle));
            map.insert("steer".into(), Dynamic::from_float(command.steer));
            map.insert("brake".into(), Dynamic::from_float(command.brake));
            map.insert("arrived".into(), Dynamic::from_bool(command.arrived));
            Dynamic::from_map(map)
        },
    );

    // world_rotation(id) -> [x, y, z, w] active-frame orientation, or ().
    // The general orientation accessor: up/forward/right are `quat * axis`,
    // derived in the rhai prelude (see `world_up`/`world_right` helpers), so this
    // one host fn covers every axis and feeds tilt/tip-over checks — no per-axis
    // Rust. Same typed active-frame pose source as world_forward.
    engine.register_fn("world_rotation", |id: i64| -> Dynamic {
        match spatial_bridge::world_rotation(id as u64) {
            Some(q) => RhaiBuilder.array(vec![
                Dynamic::from_float(q[0]),
                Dynamic::from_float(q[1]),
                Dynamic::from_float(q[2]),
                Dynamic::from_float(q[3]),
            ]),
            None => Dynamic::UNIT,
        }
    });

    engine.register_fn("world_rotation_quat", |id: i64| -> Dynamic {
        spatial_bridge::world_rotation_quat(id as u64)
            .map(Dynamic::from)
            .unwrap_or(Dynamic::UNIT)
    });

    // viewport_position(id) -> [x, y] in the visible scene viewport, or ()
    // while hidden or on a projection miss. In a host whose window is another
    // World the call asks the window, so it is () until the window has drawn
    // a frame for the request; poll it, or wait for it, before using it. This
    // is the generic presentation counterpart to world_pos: authored tools can
    // address a rendered target with the same coordinates accepted by the
    // typed pointer-event bridge without knowing about cameras,
    // floating-origin grids, or Bevy internals.
    engine.register_fn("viewport_position", |id: i64| -> Dynamic {
        spatial_bridge::viewport_position(id as u64)
            .map(|position| {
                RhaiBuilder.array(vec![
                    Dynamic::from_float(position.x as f64),
                    Dynamic::from_float(position.y as f64),
                ])
            })
            .unwrap_or(Dynamic::UNIT)
    });

    // viewport_ray([x, y]) -> #{origin:[x,y,z], direction:[x,y,z]} in the
    // active simulation frame, or () while no scene camera is shown. Uses the
    // viewport coordinates of viewport_position and the pointer/drag contexts;
    // the script intersects the ray with its own geometry (a floor plane).
    engine.register_fn("viewport_ray", |position: rhai::Array| -> Dynamic {
        let coordinate = |index: usize| {
            position.get(index).and_then(|value| {
                value
                    .as_float()
                    .ok()
                    .or_else(|| value.as_int().ok().map(|v| v as f64))
            })
        };
        let (Some(x), Some(y)) = (coordinate(0), coordinate(1)) else {
            return Dynamic::UNIT;
        };
        let triple = |v: bevy::math::DVec3| {
            RhaiBuilder.array(vec![
                Dynamic::from_float(v.x),
                Dynamic::from_float(v.y),
                Dynamic::from_float(v.z),
            ])
        };
        match spatial_bridge::viewport_ray(bevy::math::Vec2::new(x as f32, y as f32)) {
            Some((origin, direction)) => RhaiBuilder.map(vec![
                ("origin".to_string(), triple(origin)),
                ("direction".to_string(), triple(direction)),
            ]),
            None => Dynamic::UNIT,
        }
    });

    // pivot_camera() -> #{pivot, yaw_deg, pitch_deg, distance, goal:#{...},
    // flying} for the local pivot camera, or () outside the pivot mode.
    engine.register_fn("pivot_camera", || -> Dynamic {
        let view = |v: lunco_camera_core::PivotView| {
            RhaiBuilder.map(vec![
                (
                    "pivot".to_string(),
                    RhaiBuilder.array(vec![
                        Dynamic::from_float(v.pivot.x),
                        Dynamic::from_float(v.pivot.y),
                        Dynamic::from_float(v.pivot.z),
                    ]),
                ),
                (
                    "yaw_deg".to_string(),
                    Dynamic::from_float(v.yaw.to_degrees()),
                ),
                (
                    "pitch_deg".to_string(),
                    Dynamic::from_float(v.pitch.to_degrees()),
                ),
                ("distance".to_string(), Dynamic::from_float(v.distance)),
            ])
        };
        match spatial_bridge::pivot_camera() {
            Some((current, goal, flying)) => {
                let mut map = view(current).cast::<rhai::Map>();
                map.insert("goal".into(), view(goal));
                map.insert("flying".into(), Dynamic::from_bool(flying));
                Dynamic::from_map(map)
            }
            None => Dynamic::UNIT,
        }
    });

    // bind_policy(id, entry, src) -> #{ok, status, id, error} — install a Rhai
    // implementation through the caller's application/Twin policy layer. The
    // policy owner validates its route, seam ownership and reflected contract.
    // Replacing or removing a hook is a policy mutation and uses the same
    // Operator-floor gate as other global script settings. A failed replacement
    // removes the previous implementation, so an invalid policy cannot keep
    // executing stale behavior.
    engine.register_fn(
        "bind_policy",
        |id: ImmutableString, entry: ImmutableString, src: ImmutableString| -> Dynamic {
            let authorized = bridge_core::with_world(|world| {
                bridge_core::enforce_script_mutation(
                    world,
                    bridge_core::capability::POLICY_MUTATE,
                    None,
                )
                .is_ok()
            })
            .unwrap_or(false);
            if !authorized {
                bevy::log::warn!("[rhai] bind_policy denied by script authority");
                return hook_operation_result(
                    id.as_str(),
                    false,
                    "denied",
                    hook_installed(id.as_str()),
                    Dynamic::UNIT,
                    Some("policy mutation denied by script authority"),
                );
            }
            let outcome = bridge_core::with_world(|world| {
                crate::policy::bind_runtime_policy(
                    world,
                    crate::policy::PolicyDef {
                        seam: id.to_string(),
                        entry: entry.to_string(),
                        source: src.to_string(),
                        deterministic: false,
                    },
                )
            })
            .unwrap_or_else(|| Err("runtime policy mutation requires a live World".into()));
            match outcome {
                Ok(()) => {
                    bevy::log::info!("[rhai] bind_policy: '{id}' → {entry}()");
                    hook_operation_result(id.as_str(), true, "installed", true, Dynamic::UNIT, None)
                }
                Err(e) => {
                    bevy::log::warn!("[rhai] bind_policy '{id}' rejected: {e}");
                    hook_operation_result(
                        id.as_str(),
                        false,
                        "rejected",
                        hook_installed(id.as_str()),
                        Dynamic::UNIT,
                        Some(e.as_str()),
                    )
                }
            }
        },
    );

    // unbind_policy(id) -> #{ok, status, id, error} — remove exactly the
    // calling layer's implementation. It never fabricates or restores another
    // implementation; a subsequent policy reload is the explicit way to apply
    // the authored application/Twin manifest again.
    engine.register_fn("unbind_policy", |id: ImmutableString| -> Dynamic {
        let authorized = bridge_core::with_world(|world| {
            bridge_core::enforce_script_mutation(
                world,
                bridge_core::capability::POLICY_MUTATE,
                None,
            )
            .is_ok()
        })
        .unwrap_or(false);
        if !authorized {
            bevy::log::warn!("[rhai] unbind_policy denied by script authority");
            return hook_operation_result(
                id.as_str(),
                false,
                "denied",
                hook_installed(id.as_str()),
                Dynamic::UNIT,
                Some("policy mutation denied by script authority"),
            );
        }
        let outcome = bridge_core::with_world(|world| {
            crate::policy::unbind_runtime_policy(world, id.as_str())
        })
        .unwrap_or_else(|| Err("runtime policy mutation requires a live World".into()));
        let existed = match outcome {
            Ok(existed) => existed,
            Err(error) => {
                return hook_operation_result(
                    id.as_str(),
                    false,
                    "rejected",
                    hook_installed(id.as_str()),
                    Dynamic::UNIT,
                    Some(&error),
                );
            }
        };
        let status = if existed { "removed" } else { "missing" };
        let error = (!existed).then_some("hook implementation is not installed");
        bevy::log::info!("[rhai] unbind_policy: '{id}' (was installed: {existed})");
        hook_operation_result(id.as_str(), existed, status, false, Dynamic::UNIT, error)
    });

    // invoke_hook(id, [args]) -> #{ok, installed, value, error}. The result is
    // deliberately structured: `installed=false` is distinct from a policy
    // that is installed but faulted during invocation.
    engine.register_fn(
        "invoke_hook",
        |id: ImmutableString, args: rhai::Array| -> Dynamic {
            let hooks = match world_hook_registry() {
                Ok(hooks) => hooks,
                Err(error) => {
                    return hook_operation_result(
                        id.as_str(),
                        false,
                        "unavailable",
                        false,
                        Dynamic::UNIT,
                        Some(error.as_str()),
                    );
                }
            };
            match lunco_hooks_rhai::invoke_rhai_hook(
                &hooks,
                id.as_str(),
                args,
                bridge_core::execution_context(),
            ) {
                Ok(Some(value)) => {
                    let value = match dynamic_to_hook_value(&value) {
                        Ok(value) => bridge_core::build_from_value(
                            &RhaiBuilder,
                            bridge_core::project_script_value(value),
                        ),
                        Err(error) => {
                            return hook_operation_result(
                                id.as_str(),
                                false,
                                "fault",
                                true,
                                Dynamic::UNIT,
                                Some(&error),
                            );
                        }
                    };
                    hook_operation_result(id.as_str(), true, "ok", true, value, None)
                }
                Ok(None) => hook_operation_result(
                    id.as_str(),
                    false,
                    "unavailable",
                    false,
                    Dynamic::UNIT,
                    Some("hook implementation is not installed"),
                ),
                Err(error) => hook_operation_result(
                    id.as_str(),
                    false,
                    "fault",
                    true,
                    Dynamic::UNIT,
                    Some(error.as_str()),
                ),
            }
        },
    );

    // list_hooks() -> complete reflected hook contracts, policy bindings, and
    // implementation state. This includes declared-but-unimplemented seams so
    // an author can discover an available extension point before binding it.
    engine.register_fn("list_hooks", || -> Dynamic {
        let hooks = match world_hook_registry() {
            Ok(hooks) => hooks,
            Err(error) => {
                bevy::log::error!("[rhai] list_hooks: {error}");
                return Dynamic::UNIT;
            }
        };
        let rows: Vec<Dynamic> = hooks
            .catalog()
            .into_iter()
            .map(|h| {
                let mut m = rhai::Map::new();
                m.insert("id".into(), Dynamic::from(h.id));
                m.insert("owner".into(), Dynamic::from(h.owner));
                m.insert("description".into(), Dynamic::from(h.description));
                let parameters = h
                    .parameters
                    .into_iter()
                    .map(|parameter| {
                        let mut parameter_map = rhai::Map::new();
                        parameter_map.insert("name".into(), Dynamic::from(parameter.name));
                        parameter_map
                            .insert("type".into(), Dynamic::from(parameter.value_type.as_str()));
                        Dynamic::from_map(parameter_map)
                    })
                    .collect::<rhai::Array>();
                m.insert("parameters".into(), Dynamic::from_array(parameters));
                m.insert("output".into(), Dynamic::from(h.output.as_str()));
                m.insert(
                    "policy_file".into(),
                    h.policy_file.map(Dynamic::from).unwrap_or(Dynamic::UNIT),
                );
                m.insert(
                    "policy_entry".into(),
                    h.policy_entry.map(Dynamic::from).unwrap_or(Dynamic::UNIT),
                );
                m.insert("deterministic".into(), Dynamic::from_bool(h.deterministic));
                m.insert("required".into(), Dynamic::from_bool(h.required));
                m.insert("installable".into(), Dynamic::from_bool(h.installable));
                m.insert("declared".into(), Dynamic::from_bool(h.declared));
                m.insert("installed".into(), Dynamic::from_bool(h.installed));
                m.insert(
                    "backend".into(),
                    h.backend.map(Dynamic::from).unwrap_or(Dynamic::UNIT),
                );
                Dynamic::from_map(m)
            })
            .collect();
        RhaiBuilder.array(rows)
    });

    // policy_status() -> #{scope, installed, failed, unavailable, required_failures, error,
    // lifecycle, native_plugins}.
    // Loading errors belong to the policy loader, not to an individual hook
    // row, so expose the last startup/Twin transition report separately.
    engine.register_fn("policy_status", || -> Dynamic {
        bridge_core::with_world(|world| policy_status_value(world))
            .map(bridge_core::project_script_value)
            .map(|status| bridge_core::build_from_value(&RhaiBuilder, status))
            .unwrap_or(Dynamic::UNIT)
    });

    // get(id, "Component.field") -> Dynamic (f64/i64/bool/string/array/map) or ().
    // The generic reflection read — built native (reflect → Dynamic, one hop).
    engine.register_fn(
        "track_entity_read",
        |id: i64| -> Result<bool, Box<EvalAltResult>> {
            bridge_core::track_simulation_entity_read(id)
                .map(|()| true)
                .map_err(script_runtime_error)
        },
    );
    engine.register_fn(
        "track_entity_write",
        |id: i64| -> Result<bool, Box<EvalAltResult>> {
            bridge_core::track_simulation_entity_write(id)
                .map(|()| true)
                .map_err(script_runtime_error)
        },
    );

    engine.register_fn(
        "get",
        |id: i64, path: ImmutableString| -> Result<Dynamic, Box<EvalAltResult>> {
            if let Some(Err(error)) = bridge_core::with_world(|world| {
                bridge_core::validate_simulation_entity_access(
                    world,
                    Some(id as u64),
                    path.as_str(),
                    bridge_core::ScriptEntityAccess::Read,
                )
            }) {
                return Err(script_runtime_error(error));
            }
            // An unqualified name is the canonical co-simulation port spelling.
            // Resolve it before reflection: otherwise a port name that happens to
            // match a registered reflected type can be captured by the component
            // namespace and return that type's default scalar instead of the live
            // producer value. Reflected component fields stay explicitly qualified
            // as `Component.field`, so the two namespaces remain unambiguous.
            if !path.contains('.') {
                if let Some(p) = bridge_core::read_port(id as u64, path.as_str()) {
                    return Ok(Dynamic::from_float(p));
                }
            }
            if let Some(v) = bridge_core::get_field(&RhaiBuilder, id as u64, path.as_str()) {
                return Ok(v);
            }
            // Reflection missed — use the co-sim port registry (Modelica vars,
            // avian state, joint angles, hardware ports). Same surface the
            // wire engine and the API read, so a script sees what the sim exchanges.
            match bridge_core::read_port(id as u64, path.as_str()) {
                Some(p) => Ok(Dynamic::from_float(p)),
                None => Ok(Dynamic::UNIT),
            }
        },
    );

    // set(id, "Component.field", value) -> bool — a host-side tuning write, not
    // the authoritative command bus. Applies `value` straight onto a supported
    // reflected field (native → reflect, no JSON) and is authority-gated. Use
    // write_ports() for declared scalar ports and cmd() for changes
    // that must be replicated, undoable, or owned by a domain command. A failed
    // reflected-field write stays a failure; it never falls through to ports.
    engine.register_fn(
        "set",
        |id: i64, path: ImmutableString, value: Dynamic| -> Result<bool, Box<EvalAltResult>> {
        bridge_core::ensure_script_mutation_allowed().map_err(script_runtime_error)?;
        match bridge_core::set_component_field(id as u64, path.as_str(), |f| apply_dynamic(f, &value)) {
            Ok(()) => Ok(true),
            Err(e) => {
                // ONCE per (entity, path). A failing `set` in a scenario's
                // `on_tick` repeats at frame rate — the same line 60×/s buries
                // every other log line and tells you nothing the first one
                // didn't. The condition is static (a bad path stays bad), so
                // one line is the whole story.
                if first_set_failure(id as u64, path.as_str()) {
                    warn!("[rhai] set({id}, \"{path}\") failed: {e} (further identical failures silenced)");
                }
                Ok(false)
            }
        }
    });

    // port(id, "name") -> f64 | (). Reads use the same PortRegistry as wires
    // and the API; writes use the typed SetPorts command and its shared session,
    // ownership, metadata, and transaction contract.
    engine.register_fn(
        "port",
        |id: i64, name: ImmutableString| -> Result<Dynamic, Box<EvalAltResult>> {
            bridge_core::validate_simulation_port_read_access(id as u64, name.as_str())
                .map_err(script_runtime_error)?;
            Ok(bridge_core::read_port(id as u64, name.as_str())
                .map(Dynamic::from_float)
                .unwrap_or(Dynamic::UNIT))
        },
    );

    // input_port(id, "name") -> f64 | (). The input of a name that is also an
    // output, such as a joint's commanded `angle`.
    engine.register_fn(
        "input_port",
        |id: i64, name: ImmutableString| -> Result<Dynamic, Box<EvalAltResult>> {
            bridge_core::validate_simulation_port_read_access(id as u64, name.as_str())
                .map_err(script_runtime_error)?;
            Ok(bridge_core::read_input_port(id as u64, name.as_str())
                .map(Dynamic::from_float)
                .unwrap_or(Dynamic::UNIT))
        },
    );

    // port_map(id, names) -> #{ name: value }: `port` for several names of one
    // entity. The map is empty when `id` is (), names no entity, may not be read
    // by this scenario, or lacks one of the names; a port without a sample is ().
    engine.register_fn(
        "port_map",
        |id: Dynamic, names: rhai::Array| -> Result<Map, Box<EvalAltResult>> {
            if id.is_unit() {
                return Ok(Map::new());
            }
            let id = id
                .as_int()
                .map_err(|kind| script_runtime_error(format!("port_map: entity id is {kind}")))?;
            let names = names
                .into_iter()
                .map(Dynamic::into_immutable_string)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|kind| script_runtime_error(format!("port_map: port name is {kind}")))?;
            let Some(values) =
                bridge_core::read_port_values(id as u64, names.iter().map(|name| name.as_str()))
            else {
                return Ok(Map::new());
            };
            Ok(names
                .iter()
                .zip(values)
                .map(|(name, value)| {
                    (
                        name.as_str().into(),
                        value.map_or(Dynamic::UNIT, Dynamic::from_float),
                    )
                })
                .collect())
        },
    );

    // physics_substeps() / set_physics_substeps(n) — live diagnostic access to
    // Avian's actual solver resource. This is intentionally not a persisted
    // setting or a hidden production fallback: a script must opt into the
    // change, the owner validates the range, and the caller can restore the
    // production value explicitly after an A/B run.
    engine.register_fn("physics_substeps", || -> i64 {
        match bridge_core::with_world(|world| lunco_physics::solver_substeps(world)).flatten() {
            Some(value) => value as i64,
            None => {
                warn!("[rhai] physics_substeps failed: no Avian SubstepCount in scope");
                -1
            }
        }
    });
    engine.register_fn("solver_configuration_fingerprint", || -> Dynamic {
        bridge_core::with_world(|world| lunco_physics::solver_configuration_fingerprint(world))
            .flatten()
            .map(Dynamic::from)
            .unwrap_or(Dynamic::UNIT)
    });
    engine.register_fn(
        "set_physics_substeps",
        |value: i64| -> Result<bool, Box<EvalAltResult>> {
            bridge_core::ensure_script_mutation_allowed().map_err(script_runtime_error)?;
            if value < 0 || value > u32::MAX as i64 {
                warn!("[rhai] set_physics_substeps rejected out-of-range integer {value}");
                return Ok(false);
            }
            let result = bridge_core::with_world(|world| {
                bridge_core::enforce_script_mutation(
                    world,
                    bridge_core::capability::SETTING_MUTATE,
                    None,
                )?;
                lunco_physics::set_solver_substeps(world, value as u32)
            });
            Ok(match result {
                Some(Ok(())) => true,
                Some(Err(error)) => {
                    warn!("[rhai] set_physics_substeps failed: {error}");
                    false
                }
                None => {
                    warn!("[rhai] set_physics_substeps failed: no world in scope");
                    false
                }
            })
        },
    );

    engine.register_fn("physics_joint_velocity_iterations", || -> Dynamic {
        bridge_core::with_world(|world| lunco_physics::joint_velocity_iterations(world))
            .flatten()
            .map(|count| Dynamic::from_int(i64::from(count)))
            .unwrap_or(Dynamic::UNIT)
    });
    engine.register_fn(
        "set_physics_joint_velocity_iterations",
        |value: i64| -> Result<bool, Box<EvalAltResult>> {
            bridge_core::ensure_script_mutation_allowed().map_err(script_runtime_error)?;
            let count = u32::try_from(value).map_err(|_| {
                script_runtime_error("joint velocity iterations must be in 1..=255".to_string())
            })?;
            bridge_core::with_world(|world| {
                bridge_core::enforce_script_mutation(
                    world,
                    bridge_core::capability::SETTING_MUTATE,
                    None,
                )?;
                lunco_physics::set_joint_velocity_iterations(world, count)
            })
            .ok_or_else(|| script_runtime_error("no world in scope".to_string()))?
            .map(|()| true)
            .map_err(script_runtime_error)
        },
    );

    // contact_friction(id) / set_contact_friction(id, dynamic, static) — live
    // material diagnostics. These mutate the projected Avian component in
    // place, so a script can test the contact law without adding a second
    // material registry or rewriting the authored USD.
    engine.register_fn("contact_friction", |id: i64| -> Dynamic {
        if id < 0 {
            return Dynamic::UNIT;
        }
        bridge_core::with_world(|world| {
            let entity = bridge_core::resolve_entity(world, id as u64)?;
            let friction = lunco_physics::contact_friction_snapshot(world, entity)?;
            let mut map = Map::new();
            map.insert("dynamic".into(), Dynamic::from_float(friction.dynamic));
            map.insert(
                "static".into(),
                Dynamic::from_float(friction.static_coefficient),
            );
            Some(Dynamic::from_map(map))
        })
        .flatten()
        .unwrap_or(Dynamic::UNIT)
    });
    engine.register_fn(
        "set_contact_friction",
        |id: i64, dynamic: f64, static_coefficient: f64| -> Result<bool, Box<EvalAltResult>> {
            bridge_core::ensure_script_mutation_allowed().map_err(script_runtime_error)?;
            if id < 0 {
                warn!("[rhai] set_contact_friction rejected negative entity id {id}");
                return Ok(false);
            }
            let result = bridge_core::with_world(|world| {
                bridge_core::enforce_script_mutation(
                    world,
                    bridge_core::capability::FIELD_MUTATE,
                    Some(id as u64),
                )?;
                let entity = bridge_core::resolve_entity(world, id as u64)
                    .ok_or_else(|| format!("unknown entity {id}"))?;
                lunco_physics::set_contact_friction(
                    world,
                    entity,
                    lunco_physics::ContactFrictionParameters {
                        dynamic,
                        static_coefficient,
                    },
                )
            });
            Ok(match result {
                Some(Ok(())) => true,
                Some(Err(error)) => {
                    warn!("[rhai] set_contact_friction({id}) failed: {error}");
                    false
                }
                None => {
                    warn!("[rhai] set_contact_friction({id}) failed: no world in scope");
                    false
                }
            })
        },
    );

    // joint_damping(id) / set_joint_damping(id, linear, angular) — live access
    // to Avian's native relative-rate damping. This adds or updates only the
    // damping component on an existing joint; it never creates a second
    // constraint or persists a script experiment into USD.
    engine.register_fn("joint_damping", |id: i64| -> Dynamic {
        if id < 0 {
            return Dynamic::UNIT;
        }
        bridge_core::with_world(|world| {
            let entity = bridge_core::resolve_entity(world, id as u64)?;
            let damping = lunco_physics::joint_damping_snapshot(world, entity)?;
            let mut map = Map::new();
            map.insert("linear".into(), Dynamic::from_float(damping.linear));
            map.insert("angular".into(), Dynamic::from_float(damping.angular));
            Some(Dynamic::from_map(map))
        })
        .flatten()
        .unwrap_or(Dynamic::UNIT)
    });
    engine.register_fn(
        "set_joint_damping",
        |id: i64, linear: f64, angular: f64| -> Result<bool, Box<EvalAltResult>> {
            bridge_core::ensure_script_mutation_allowed().map_err(script_runtime_error)?;
            if id < 0 {
                warn!("[rhai] set_joint_damping rejected negative entity id {id}");
                return Ok(false);
            }
            let result = bridge_core::with_world(|world| {
                bridge_core::enforce_script_mutation(
                    world,
                    bridge_core::capability::FIELD_MUTATE,
                    Some(id as u64),
                )?;
                let entity = bridge_core::resolve_entity(world, id as u64)
                    .ok_or_else(|| format!("unknown entity {id}"))?;
                lunco_physics::set_joint_damping(
                    world,
                    entity,
                    lunco_physics::JointDampingParameters { linear, angular },
                )
            });
            Ok(match result {
                Some(Ok(())) => true,
                Some(Err(error)) => {
                    warn!("[rhai] set_joint_damping({id}) failed: {error}");
                    false
                }
                None => {
                    warn!("[rhai] set_joint_damping({id}) failed: no world in scope");
                    false
                }
            })
        },
    );

    // contact_debug(id) — read-only solver evidence for a live A/B run. The
    // pair count includes broad-phase overlaps; touching and impulse fields are
    // narrow-phase contacts only. No script-side contact state is retained.
    engine.register_fn("contact_debug", |id: i64| -> Dynamic {
        if id < 0 {
            return Dynamic::UNIT;
        }
        bridge_core::with_world(|world| {
            let entity = bridge_core::resolve_entity(world, id as u64)?;
            let snapshot = lunco_physics::contact_debug_snapshot(world, entity)?;
            Some(contact_debug_value(world, snapshot))
        })
        .flatten()
        .unwrap_or(Dynamic::UNIT)
    });

    engine.register_fn("contact_debug", |id: i64, other: i64| -> Dynamic {
        if id < 0 || other < 0 {
            return Dynamic::UNIT;
        }
        bridge_core::with_world(|world| {
            let entity = bridge_core::resolve_entity(world, id as u64)?;
            let other = bridge_core::resolve_entity(world, other as u64)?;
            Some(contact_debug_value(
                world,
                lunco_physics::contact_debug_between(world, entity, other)?,
            ))
        })
        .flatten()
        .unwrap_or(Dynamic::UNIT)
    });

    // joint_drive(id) / set_joint_drive(id, k, c, max_effort) — the live
    // dimensional drive surface (linear SI or angular SI/radians). Targets stay
    // on `displacement`/`angle`; tuning preserves targets, frames and joint identity.
    engine.register_fn("joint_drive", |id: i64| -> Dynamic {
        if id < 0 {
            return Dynamic::UNIT;
        }
        bridge_core::with_world(|world| {
            let entity = bridge_core::resolve_entity(world, id as u64)?;
            let drive = lunco_physics::joint_drive_snapshot(world, entity)?;
            let mut map = Map::new();
            map.insert("enabled".into(), Dynamic::from_bool(drive.enabled));
            map.insert("angular".into(), Dynamic::from_bool(drive.angular));
            map.insert("model".into(), Dynamic::from(drive.model));
            map.insert(
                "target_position".into(),
                Dynamic::from_float(drive.target_position),
            );
            map.insert(
                "target_velocity".into(),
                Dynamic::from_float(drive.target_velocity),
            );
            map.insert("stiffness".into(), Dynamic::from_float(drive.stiffness));
            map.insert("damping".into(), Dynamic::from_float(drive.damping));
            map.insert("max_effort".into(), Dynamic::from_float(drive.max_effort));
            Some(Dynamic::from_map(map))
        })
        .flatten()
        .unwrap_or(Dynamic::UNIT)
    });
    engine.register_fn(
        "set_joint_drive",
        |id: i64,
         stiffness: f64,
         damping: f64,
         max_effort: f64|
         -> Result<bool, Box<EvalAltResult>> {
            bridge_core::ensure_script_mutation_allowed().map_err(script_runtime_error)?;
            if id < 0 {
                warn!("[rhai] set_joint_drive rejected negative entity id {id}");
                return Ok(false);
            }
            let result = bridge_core::with_world(|world| {
                bridge_core::enforce_script_mutation(
                    world,
                    bridge_core::capability::FIELD_MUTATE,
                    Some(id as u64),
                )?;
                let entity = bridge_core::resolve_entity(world, id as u64)
                    .ok_or_else(|| format!("unknown entity {id}"))?;
                lunco_physics::set_joint_drive(
                    world,
                    entity,
                    lunco_physics::JointDriveParameters {
                        stiffness,
                        damping,
                        max_effort,
                    },
                )
            });
            Ok(match result {
                Some(Ok(())) => true,
                Some(Err(error)) => {
                    warn!("[rhai] set_joint_drive({id}) failed: {error}");
                    false
                }
                None => {
                    warn!("[rhai] set_joint_drive({id}) failed: no world in scope");
                    false
                }
            })
        },
    );

    // param(id, "key", default) -> f64 — read a per-prim numeric script param
    // (USD `lunco:param:<key>`) via ScriptParams. The typed, fast per-instance-config
    // read; falls back to `default` when absent. Use this, NOT name(me) scanning.
    engine.register_fn(
        "param",
        |id: i64, key: ImmutableString, default: f64| -> f64 {
            bridge_core::script_param(id as u64, key.as_str()).unwrap_or(default)
        },
    );
    // param(id, "key") -> f64 | () — same, but () when the param is absent.
    engine.register_fn("param", |id: i64, key: ImmutableString| -> Dynamic {
        match bridge_core::script_param(id as u64, key.as_str()) {
            Some(v) => Dynamic::from_float(v),
            None => Dynamic::UNIT,
        }
    });

    // get_setting("Resource.field") -> Dynamic — read a GLOBAL setting (the
    // resource twin of get()). Settings/config live in resources, not components;
    // this reaches any reflect-registered `Resource`. () if missing.
    engine.register_fn("get_setting", |path: ImmutableString| -> Dynamic {
        bridge_core::get_resource_field(&RhaiBuilder, path.as_str()).unwrap_or(Dynamic::UNIT)
    });

    // get_twin_setting("ui.camera_status") -> Dynamic — read a scalar from
    // the active Twin manifest. Missing keys intentionally read as (), so an
    // authored surface can keep its documented default without a Rust field.
    engine.register_fn("get_twin_setting", |key: ImmutableString| -> Dynamic {
        bridge_core::get_twin_setting(&RhaiBuilder, key.as_str()).unwrap_or(Dynamic::UNIT)
    });

    // get_exposure("camera-status", "active_name") -> Dynamic — read one
    // raw engine fact from the generic presentation snapshot. Rhai owns how
    // that fact is selected, formatted, or turned into a HUD policy.
    engine.register_fn(
        "get_exposure",
        |namespace: ImmutableString, property: ImmutableString| -> Dynamic {
            bridge_core::get_exposure(&RhaiBuilder, namespace.as_str(), property.as_str())
                .unwrap_or(Dynamic::UNIT)
        },
    );

    // input_binding("forward") -> "W" (or () when the intent is unbound).
    // Authored scenarios read the shared resolved settings resource directly,
    // so copy and action policy follow user rebinding without another key table.
    engine.register_fn("input_binding", |binding: ImmutableString| -> Dynamic {
        bridge_core::with_world(|world| {
            world
                .get_resource::<lunco_input_core::ActiveInputBindings>()
                .and_then(|settings| settings.label(binding.as_str()))
                .map(Dynamic::from)
        })
        .flatten()
        .unwrap_or(Dynamic::UNIT)
    });

    // set_setting("Resource.field", value) -> bool — write a GLOBAL setting (the
    // resource twin of set()). Makes every reflect-registered resource field
    // tunable from a host-side scenario with no per-setting command.
    engine.register_fn(
        "set_setting",
        |path: ImmutableString, value: Dynamic| -> bool {
            match bridge_core::set_resource_field(path.as_str(), |f| apply_dynamic(f, &value)) {
                Ok(()) => true,
                Err(e) => {
                    warn!("[rhai] set_setting(\"{path}\") failed: {e}");
                    false
                }
            }
        },
    );

    // set_twin_setting("ui.camera_status", value) -> bool — use the generic
    // command bus so persistence, authority, and all other command callers
    // converge on one owner. The value is scalar by the command contract.
    engine.register_fn(
        "set_twin_setting",
        |key: ImmutableString, value: Dynamic| -> Result<bool, Box<rhai::EvalAltResult>> {
            let mut params = Map::new();
            params.insert("key".into(), key.into());
            params.insert("value".into(), value);
            let params =
                dynamic_to_hook_value(&Dynamic::from_map(params)).map_err(value_boundary_error)?;
            let result = bridge_core::cmd(&RhaiBuilder, "SetTwinSetting", params);
            Ok(result
                .try_cast::<Map>()
                .and_then(|map| map.get("ok").and_then(|value| value.as_bool().ok()))
                .unwrap_or(false))
        },
    );

    // list_entities() -> [#{ id, name, type, pos, catalog_id, input_surface,
    // control_bound, celestial_body }] for every registered entity.
    // `catalog_id` is authored identity, never a name guess; `input_surface`
    // is the authoritative InputPorts readiness bit.
    engine.register_fn("list_entities", || -> Dynamic {
        spatial_bridge::list_entities(&RhaiBuilder)
    });

    // ── Structural mutation: the C/D twin of get/set's R/U ───────────────────
    // add(id, "Comp", #{fields}) -> bool — insert/replace a reflected component
    // built from its default + the field map (native → reflect). false on bad
    // entity/type/field, or if the type has no ReflectDefault.
    engine.register_fn(
        "add",
        |id: i64, comp: ImmutableString, fields: Map| -> bool {
            match bridge_core::add_component(id as u64, comp.as_str(), |c| {
                apply_dynamic_fields(c, &fields)
            }) {
                Ok(()) => true,
                Err(e) => {
                    warn!("[rhai] add({id}, \"{comp}\") failed: {e}");
                    false
                }
            }
        },
    );
    // add(id, "Comp") -> bool — insert the default component (no field overrides).
    engine.register_fn("add", |id: i64, comp: ImmutableString| -> bool {
        match bridge_core::add_component(id as u64, comp.as_str(), |_| Ok(())) {
            Ok(()) => true,
            Err(e) => {
                warn!("[rhai] add({id}, \"{comp}\") failed: {e}");
                false
            }
        }
    });
    // remove(id, "Comp") -> bool — strip a reflected component. false if absent.
    engine.register_fn("remove", |id: i64, comp: ImmutableString| -> bool {
        match bridge_core::remove_component(id as u64, comp.as_str()) {
            Ok(()) => true,
            Err(e) => {
                warn!("[rhai] remove({id}, \"{comp}\") failed: {e}");
                false
            }
        }
    });
    // despawn(id) -> bool — despawn an entity (+ children); replicates on a host.
    // Runtime SPAWN has no generic verb (clients reconstruct from a catalog
    // entry_id, not a component bag) — use cmd("SpawnEntity", #{entry_id, position}).
    engine.register_fn("despawn", |id: i64| -> bool {
        match bridge_core::despawn_entity(id as u64) {
            Ok(()) => true,
            Err(e) => {
                warn!("[rhai] despawn({id}) failed: {e}");
                false
            }
        }
    });

    // query(name, #{params}) -> Dynamic — the READ twin of cmd(): invoke any
    // registered `ApiQueryProvider` by name (Raycast, Nearest, GroundHeight,
    // CosimStatus, …) and get its data back as rhai values. Spatial/physics
    // providers live in their owning crates (e.g. avian-backed Raycast in
    // lunco-mobility); scripting reaches them generically here without taking a
    // physics dependency. Successful no-data is (); failures return an explicit
    // `#{ok:false,status,code,error}` value. A read that the program does not
    // declare in `simulation_dependencies` is an error.
    engine.register_fn(
        "query",
        |ctx: NativeCallContext,
         name: ImmutableString,
         params: Map|
         -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            let params =
                dynamic_to_hook_value(&Dynamic::from_map(params)).map_err(value_boundary_error)?;
            within_script_data_limits(
                &ctx,
                "query",
                &name,
                bridge_core::query(&RhaiBuilder, name.as_str(), params)
                    .map_err(script_runtime_error)?,
            )
        },
    );
    engine.register_fn(
        "query",
        |ctx: NativeCallContext,
         name: ImmutableString|
         -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            let result =
                bridge_core::query(&RhaiBuilder, name.as_str(), HookValue::Map(Vec::new()))
                    .map_err(script_runtime_error)?;
            within_script_data_limits(&ctx, "query", &name, result)
        },
    );
    // request_query(name, #{params}) -> id and query_answer(id) — the form of
    // query() that also reaches a query the other World serves: the answer is
    // read on a later update instead of blocking this World.
    engine.register_fn(
        "request_query",
        |name: ImmutableString, params: Map| -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            let params =
                dynamic_to_hook_value(&Dynamic::from_map(params)).map_err(value_boundary_error)?;
            bridge_core::request_query_id(name.as_str(), params)
                .map(|id| RhaiBuilder.uint(id))
                .map_err(script_runtime_error)
        },
    );
    engine.register_fn(
        "request_query",
        |name: ImmutableString| -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            bridge_core::request_query_id(name.as_str(), HookValue::Map(Vec::new()))
                .map(|id| RhaiBuilder.uint(id))
                .map_err(script_runtime_error)
        },
    );
    engine.register_fn(
        "query_answer",
        |ctx: NativeCallContext, id: Dynamic| -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            let id = unsigned_id(&id, "query_answer")?;
            within_script_data_limits(
                &ctx,
                "query_answer",
                "",
                bridge_core::query_answer(&RhaiBuilder, id),
            )
        },
    );

    crate::mission_progress::register(&mut engine);
    engine.register_fn(
        "publish_scenario_state",
        |key: ImmutableString, value: Dynamic| -> Result<(), Box<EvalAltResult>> {
            let value = dynamic_to_hook_value(&value).map_err(value_boundary_error)?;
            crate::public_state::publish(key.as_str(), value).map_err(script_runtime_error)
        },
    );
    engine.register_fn(
        "scenario_public_state",
        |target: Dynamic, key: ImmutableString| -> Result<Dynamic, Box<EvalAltResult>> {
            let target = unsigned_id(&target, "scenario_public_state")?;
            let value =
                crate::public_state::read(target, key.as_str()).map_err(script_runtime_error)?;
            Ok(lunco_hooks_rhai::hook_to_dynamic(
                &bridge_core::project_script_value(value),
            ))
        },
    );
    engine.register_fn(
        "usd_types_agree",
        |source: ImmutableString, sink: ImmutableString| {
            usd_bridge::usd_types_agree(source.as_str(), sink.as_str())
        },
    );

    // Read the authoritative USD document generation directly. Structural
    // scenario policy uses it as an invalidation clock; it must not pay for
    // the full InspectUsdDocument JSON snapshot on every fixed tick.
    engine.register_fn(
        "usd_document_generation",
        |doc_id: Dynamic| -> Result<Dynamic, Box<rhai::EvalAltResult>> {
            Ok(usd_bridge::usd_document_generation(unsigned_id(
                &doc_id,
                "usd_document_generation",
            )?)
            .map(Dynamic::from)
            .unwrap_or(Dynamic::UNIT))
        },
    );

    // SysML has both a language-neutral query surface and a typed in-process
    // snapshot. Rust owns source parsing/resolution; Rhai owns fact selection,
    // project checks, and verdicts.
    engine.register_fn("sysml_report", |path: ImmutableString| -> Dynamic {
        sysml_report_value(path.as_str())
    });
    #[cfg(feature = "sysml")]
    engine.register_fn("sysml_analysis", |path: ImmutableString| -> Dynamic {
        sysml_analysis_value(path.as_str())
    });
    #[cfg(feature = "sysml")]
    engine.register_fn("sysml_model", |path: ImmutableString| -> Dynamic {
        sysml_model_value(path.as_str())
    });
    #[cfg(feature = "sysml")]
    engine.register_fn(
        "sysml_constraint_ir",
        |path: ImmutableString, name: ImmutableString| -> Dynamic {
            sysml_constraint_ir_value(path.as_str(), name.as_str())
        },
    );
    #[cfg(feature = "sysml")]
    engine.register_fn(
        "sysml_modelica_constraint",
        |path: ImmutableString, name: ImmutableString| -> Dynamic {
            sysml_modelica_constraint_value(path.as_str(), name.as_str())
        },
    );
    #[cfg(feature = "sysml")]
    engine.register_fn(
        "sysml_evaluate_constraint",
        |path: ImmutableString,
         name: ImmutableString,
         observations: rhai::Array,
         absolute_tolerance: f64,
         relative_tolerance: f64|
         -> Dynamic {
            sysml_evaluate_constraint_value(
                path.as_str(),
                name.as_str(),
                observations,
                absolute_tolerance,
                relative_tolerance,
            )
        },
    );
    #[cfg(feature = "sysml")]
    engine.register_fn(
        "sysml_attribute",
        |path: ImmutableString, qualified_name: ImmutableString| -> Dynamic {
            sysml_attribute_value(path.as_str(), qualified_name.as_str())
        },
    );
    #[cfg(feature = "sysml")]
    engine.register_fn(
        "sysml_value",
        |path: ImmutableString, qualified_name: ImmutableString| -> Dynamic {
            sysml_typed_value(path.as_str(), qualified_name.as_str())
        },
    );
    #[cfg(feature = "sysml")]
    engine.register_fn(
        "sysml_value_from_report",
        |report: Map, qualified_name: ImmutableString| -> Dynamic {
            sysml_typed_value_from_report(&report, qualified_name.as_str())
        },
    );

    // find(name) -> id (i64), or -1 if no entity has that canonical Name.
    engine.register_fn("find", |name: ImmutableString| -> i64 {
        bridge_core::find(name.as_str())
    });
    // find_path(path) -> id (i64), or -1. This path-only form is for lookups
    // whose mounted stage is unambiguous; document-backed scene policy uses
    // find_path_in_document because paths are stage-local identities.
    engine.register_fn("find_path", |path: ImmutableString| -> i64 {
        usd_bridge::find_path(path.as_str())
    });
    // Resolve a path within the exact stage that owns a source entity. Stage
    // identity is available before a document association is attached.
    engine.register_fn(
        "find_path_in_stage",
        |source_gid: i64, path: ImmutableString| -> i64 {
            if source_gid <= 0 {
                return -1;
            }
            usd_bridge::find_path_in_stage(source_gid as u64, path.as_str())
        },
    );
    // Resolve a USD path within its owning document's live stage. USD paths
    // are not globally unique across concurrently mounted documents.
    engine.register_fn(
        "find_path_in_document",
        |doc_id: Dynamic, path: ImmutableString| -> Result<i64, Box<rhai::EvalAltResult>> {
            Ok(usd_bridge::find_path_in_document(
                unsigned_id(&doc_id, "find_path_in_document")?,
                path.as_str(),
            ))
        },
    );
    // usd_path(id) -> exact composed USD path, or (). This is the generic
    // identity inverse used by scene-level programs; no domain name is encoded
    // in the lookup.
    engine.register_fn("usd_path", |id: u64| -> Dynamic {
        usd_bridge::usd_path_of(id)
            .map(Dynamic::from)
            .unwrap_or(Dynamic::UNIT)
    });
    engine.register_fn("usd_path", |id: i64| -> Dynamic {
        usd_bridge::usd_path_of(id as u64)
            .map(Dynamic::from)
            .unwrap_or(Dynamic::UNIT)
    });

    // name(id) -> the entity's human-readable label, or () if unknown. Turn an
    // id (from list_entities/nearest/children/…) into a human label for logging/UI;
    // it is intentionally not a reverse lookup for canonical find(name).
    engine.register_fn("name", |id: i64| -> Dynamic {
        bridge_core::name_of(id as u64)
            .map(Dynamic::from)
            .unwrap_or(Dynamic::UNIT)
    });
    engine.register_fn("name", |id: u64| -> Dynamic {
        bridge_core::name_of(id)
            .map(Dynamic::from)
            .unwrap_or(Dynamic::UNIT)
    });

    // parent(id) -> parent entity id (i64), or () if it has no parent or the
    // parent isn't a registered (script-visible) entity. Hierarchy traversal up.
    engine.register_fn("parent", |id: i64| -> Dynamic {
        bridge_core::parent_of(id as u64)
            .map(Dynamic::from_int)
            .unwrap_or(Dynamic::UNIT)
    });

    // children(id) -> [id, ...] of the entity's DIRECT children that are
    // registered entities (skips un-registered internal children). Empty if none.
    // Hierarchy traversal down; compose with parent()/name() for tree walks.
    engine.register_fn("children", |id: i64| -> Dynamic {
        RhaiBuilder.array(
            bridge_core::children_of(id as u64)
                .into_iter()
                .map(Dynamic::from_int)
                .collect(),
        )
    });

    // ── Control ownership (which session currently owns the entity) ──────────
    // owner_of(id) -> session id (i64) currently controlling the entity, or ()
    // if nobody owns it. Reads the authority arbiter's ownership so a scenario
    // can branch on the generic control state without knowing the policy source.
    engine.register_fn("owner_of", |id: i64| -> Dynamic {
        bridge_core::owner_of(id as u64)
            .map(|s| Dynamic::from_int(s as i64))
            .unwrap_or(Dynamic::UNIT)
    });
    // local_session_id() -> the current peer's generic authority identity.
    // Scripts compare this with owner_of() without knowing how sessions are
    // allocated or whether networking is active.
    engine.register_fn("local_session_id", || -> Dynamic {
        bridge_core::local_session_id()
            .map(|session| Dynamic::from_int(session as i64))
            .unwrap_or(Dynamic::UNIT)
    });
    // controller(id) -> role string of the controlling session, or () if unowned.
    engine.register_fn("controller", |id: i64| -> Dynamic {
        bridge_core::controller_role(id as u64)
            .map(Dynamic::from)
            .unwrap_or(Dynamic::UNIT)
    });
    // is_controlled(id) -> bool — true if any session currently owns it.
    engine.register_fn("is_controlled", |id: i64| -> bool {
        bridge_core::owner_of(id as u64).is_some()
    });

    // emit(name, value) -> bool — fire a TelemetryEvent on the shared bus
    // (reused, not reinvented): existing API-subscription + log observers see
    // it immediately, and scripts receive it on the next scenario pass via
    // on_event. `value`
    // may be float / int / bool / string.
    engine.register_fn(
        "emit",
        |name: ImmutableString, value: Dynamic| -> Result<bool, Box<EvalAltResult>> {
            bridge_core::ensure_script_effect_allowed().map_err(script_runtime_error)?;
            let value = rhai_to_telemetry(&value).map_err(script_runtime_error)?;
            Ok(bridge_core::emit(name.as_str(), value))
        },
    );
    // emit(name) — a bare pulse (no payload).
    engine.register_fn(
        "emit",
        |name: ImmutableString| -> Result<bool, Box<EvalAltResult>> {
            bridge_core::ensure_script_effect_allowed().map_err(script_runtime_error)?;
            Ok(bridge_core::emit(name.as_str(), TelemetryValue::Bool(true)))
        },
    );

    // subscribe(name) — call in on_start to receive ONLY the named events in
    // on_event (default with no subscribe = all events). An optimisation: skips
    // the per-event VM entry for events you don't name. Footgun — a name you
    // forget won't reach on_event; when unsure, don't subscribe (you get all).
    engine.register_fn("subscribe", |name: ImmutableString| {
        SUBS_ACCUM.with(|s| {
            if let Some(a) = s.borrow_mut().as_mut() {
                a.exact.push(name.into());
            }
        });
    });
    // subscribe_from(name, source) — source-scoped form for event-heavy
    // scenes. It lets a mission receive a high-rate command only from the
    // vehicle it owns. A negative source is a hard script error; callers must
    // resolve an authored entity with find() and fail loudly if it is absent.
    engine.register_fn(
        "subscribe_from",
        |name: ImmutableString, source: i64| -> Result<(), Box<rhai::EvalAltResult>> {
            if source < 0 {
                return Err(value_boundary_error(
                    "subscribe_from requires a non-negative source gid".to_string(),
                ));
            }
            SUBS_ACCUM.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    a.exact_sources.push((name.into(), source as u64));
                }
            });
            Ok(())
        },
    );
    // subscribe_prefix(pfx) — receive every event whose name starts with `pfx`
    // (e.g. "enter:" for all zone-enters). Same on_start-only semantics.
    engine.register_fn("subscribe_prefix", |pfx: ImmutableString| {
        SUBS_ACCUM.with(|s| {
            if let Some(a) = s.borrow_mut().as_mut() {
                a.prefixes.push(pfx.into());
            }
        });
    });

    // Simulation clocks are exposed only in a simulation-cycle invocation.
    // Returning a Rhai error aborts this callback and publishes its ordinary
    // document diagnostic without faulting unrelated runtime cycles.
    engine.register_fn("sim_tick", || -> Result<i64, Box<EvalAltResult>> {
        time_bridge::sim_tick().map_err(value_boundary_error)
    });

    // dt() -> f64 — the current simulation step in seconds (one tick at the live rate).
    // The per-tick `dt` an on_tick hook should multiply rates by for
    // frame-rate-independent integration. The fixed clock is mandatory in a
    // running simulation; a missing or invalid clock raises RuntimeFaults.
    engine.register_fn("dt", || -> Result<f64, Box<EvalAltResult>> {
        time_bridge::dt().map_err(value_boundary_error)
    });
    // elapsed_seconds() -> f64 — admitted simulation seconds derived from the
    // deterministic SimTick, for second-based timeouts / rate limits
    // (`this.t0`-relative dwell, etc.). Scheduler overstep accumulated while a
    // causal barrier is held is excluded.
    engine.register_fn("elapsed_seconds", || -> Result<f64, Box<EvalAltResult>> {
        time_bridge::elapsed_seconds().map_err(value_boundary_error)
    });
    // utc() -> String — the admitted tick as ISO 8601 UTC. Derived from the
    // mission clock and timeline, so a replay with the same start time reads the
    // same sequence; leap seconds stay owned by lunco-time.
    engine.register_fn("utc", || -> Result<ImmutableString, Box<EvalAltResult>> {
        time_bridge::utc()
            .map(ImmutableString::from)
            .map_err(value_boundary_error)
    });
    // clock_snapshot() -> #{...} — read every installed clock domain and the
    // synchronization barrier.  `sim_tick`/`world_sim_s` are deterministic;
    // `wall_*` values are diagnostics/interaction only and are marked
    // `wall_time_deterministic: false` in the returned map.
    // `admitted_sim_elapsed_s` is the time of `sim_tick`, which physics poses
    // belong to. `world_sim_s` and the epochs are per-frame samples that a
    // frame's ticks have not reached yet.
    engine.register_fn("clock_snapshot", || -> Dynamic {
        time_bridge::clock_snapshot(&RhaiBuilder)
    });
    // execution_context() -> read-only owner context for the current callback.
    // Twin-scoped scripts do not receive workspace Twin identity fields;
    // command dispatch binds typed target fields from the internal owner.
    engine.register_fn("execution_context", || -> Dynamic {
        time_bridge::execution_context_value(&RhaiBuilder)
    });

    // twin_root() -> String — the active Twin's filesystem root, or empty.
    engine.register_fn("twin_root", || -> String { bridge_core::twin_root() });
    // twin_source_identity() -> String — stable logical identity of the active
    // Twin ("" if none). The asset owner resolves it to a mount internally.
    engine.register_fn("twin_source_identity", || -> String {
        bridge_core::twin_source_identity()
    });
    // twin_address("twin:/rel") -> the calling script's Twin address for `rel`,
    // for commands that take a source address outside an authored layer.
    engine.register_fn(
        "twin_address",
        |path: ImmutableString| -> Result<ImmutableString, Box<rhai::EvalAltResult>> {
            script_twin_address(path.as_str())
                .map(ImmutableString::from)
                .map_err(|error| {
                    Box::<rhai::EvalAltResult>::from(bridge_core::project_script_text(error))
                })
        },
    );
    // twin_display_name() -> String — human-readable label for UI and messages.
    engine.register_fn("twin_display_name", || -> String {
        bridge_core::twin_display_name()
    });

    // asset_source_relative_uri(document, relative) -> a stable addressable URI.
    // It preserves the document's logical source identity while keeping the
    // current Twin mount lease inside the asset owner.
    engine.register_fn(
        "asset_source_relative_uri",
        |document: ImmutableString,
         relative: ImmutableString|
         -> Result<ImmutableString, Box<rhai::EvalAltResult>> {
            let path = lunco_assets_core::asset_path::load_asset_path(document.as_str(), None, None, None)
                .map_err(|error| {
                    Box::<rhai::EvalAltResult>::from(bridge_core::project_script_text(
                        format!("invalid source address `{document}`: {error}"),
                    ))
                })?;
            let address = lunco_assets_core::asset_path::source_relative_uri(&path, relative.as_str())
                .ok_or_else(|| {
                    bridge_core::project_script_text(format!(
                        "asset_source_relative_uri rejected relative asset `{relative}` for `{document}`"
                    ))
                })?;
            let stable = bridge_core::with_world(|world| {
                lunco_assets_core::asset_path::source_uri_for_address(
                    &address,
                    world.get_resource::<lunco_assets_core::TwinRoots>(),
                )
            })
            .ok_or_else(|| "asset_source_relative_uri requires an active world scope".to_owned())?
            .map_err(|error| {
                bridge_core::project_script_text(format!(
                    "cannot resolve stable source URI: {error}"
                ))
            })?;
            Ok::<ImmutableString, Box<EvalAltResult>>(stable.into())
                .map_err(Into::into)
        },
    );

    // is_unattended() -> bool — is there NOBODY at the controls? A scenario
    // branches on it to decide whether to drive ITSELF:
    // `if !is_unattended() { return; }` at the top of an authored driver leaves the
    // scenario to the user and runs it automatically in CI.
    //
    // The fact behind it is a window (see `ScenarioAudience`), NOT the build
    // profile. It used to be `is_debug()`/`cfg!(debug_assertions)`, which is a
    // different question: every `cargo run` is a debug build, so every scenario
    // auto-played itself and chained to its successor while the student watched.
    // Callable from any function; verbs are global, while launch parameters are
    // passed explicitly as the `ctx` hook argument.
    engine.register_fn("is_unattended", || -> bool { bridge_core::is_unattended() });

    // rand() -> f64 in [0,1) — DETERMINISTIC: seeded per hook from (entity, tick,
    // hook), so it's identical on every networked peer and every re-run/replay.
    // Use this, never a wall-clock/OS source, or scenarios desync.
    engine.register_fn("rand", || -> f64 { bridge_core::rng_next_f64() });
    // rand_range(lo, hi) -> f64 in [lo, hi).
    engine.register_fn("rand_range", |lo: f64, hi: f64| -> f64 {
        lo + (hi - lo) * bridge_core::rng_next_f64()
    });
    // rand_int(lo, hi) -> i64 in [lo, hi) (half-open). Returns lo if hi <= lo.
    engine.register_fn("rand_int", |lo: i64, hi: i64| -> i64 {
        if hi <= lo {
            lo
        } else {
            lo + (bridge_core::rng_next_f64() * (hi - lo) as f64) as i64
        }
    });

    // Register the importable tool libraries as static modules (callable as
    // `libname::fn`). The source-defined tools are populated by the runtime
    // asset pipeline; a later generation rebuilds this engine.
    crate::tool_libs::bind_registered_tools(tools, &mut engine);

    engine
}

/// Return callable native world-bridge signatures from the engine's actual
/// registrations. The authoring catalog consumes this output so its callable
/// surface cannot drift from the functions installed at runtime.
pub fn world_native_function_signatures() -> &'static [String] {
    static SIGNATURES: OnceLock<Vec<String>> = OnceLock::new();
    SIGNATURES.get_or_init(|| {
        let engine = build_world_engine_base(
            &lunco_tools::ToolRegistry::default(),
            lunco_assets_runtime::script_source::ScriptSources::default(),
            lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts::default(),
        );
        let mut signatures = engine.gen_fn_signatures(false);
        signatures.sort_unstable();
        signatures.dedup();
        signatures
    })
}

pub fn prelude_files_from_sources(
    hooks: &lunco_hooks::HookRegistry,
    sources: &lunco_assets_runtime::script_source::ScriptSources,
) -> Result<Vec<(String, String)>, String> {
    let mut files = Vec::new();
    for id in sources.ids() {
        if !id.ends_with(".rhai") {
            continue;
        }
        if !matches!(
            crate::tool_libs::classify_source(hooks, &id)?,
            Some(crate::tool_libs::ScriptSourceRole::Prelude)
        ) {
            continue;
        }
        if let Some(source) = sources.get(&id) {
            files.push((id, source));
        }
    }
    if files.is_empty() {
        return Err("Rhai prelude assets are not loaded".to_string());
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(files)
}

fn install_prelude_on_engine(
    engine: &mut Engine,
    files: Vec<(String, String)>,
) -> Result<AST, String> {
    let prelude = compile_prelude_set(engine, files)?;
    install_prepared_prelude_on_engine(engine, prelude)
}

fn install_prepared_prelude_on_engine(engine: &mut Engine, prelude: AST) -> Result<AST, String> {
    let module = rhai::Module::eval_ast_as_new(rhai::Scope::new(), &prelude, engine)
        .map_err(|error| format!("Rhai prelude module failed to build: {error}"))?;
    engine.register_global_module(module.into());
    Ok(prelude)
}

/// Build a complete world engine from the external runtime asset tree.
///
/// The sources are the same files Bevy serves, read through storage.
pub fn build_world_engine(
    hooks: &lunco_hooks::HookRegistry,
    tools: &lunco_tools::ToolRegistry,
    sources: lunco_assets_runtime::script_source::ScriptSources,
) -> Result<Engine, String> {
    for (id, source) in lunco_assets_runtime::scripting::rhai_sources()? {
        sources.insert(id, source);
    }
    let files = prelude_files_from_sources(hooks, &sources)?;
    let mut engine = build_world_engine_base(
        tools,
        sources,
        lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts::default(),
    );
    install_prelude_on_engine(&mut engine, files)?;
    Ok(engine)
}

/// Validate a candidate tool against a production world engine without
/// registering it. This keeps registration preflight on the same Rhai
/// prelude, host verbs, asset imports, and current tool registry as runtime
/// execution.
pub fn validate_tool_library(
    hooks: &lunco_hooks::HookRegistry,
    tools: &lunco_tools::ToolRegistry,
    name: &str,
    source: &str,
    sources: lunco_assets_runtime::script_source::ScriptSources,
) -> Result<Vec<String>, String> {
    let engine = build_world_engine(hooks, tools, sources)?;
    lunco_tools_rhai::validate_rhai_tool_with_engine(name, source, &engine)
}

// ── Persistent per-entity scenario runtime (rhai backend) ──────────────────
//
// A `ScriptedModel { language: Rhai }` runs its `ScriptDocument` as a persistent
// program with a native `task(me, ctx)`/`mission(me, ctx)` policy plus lifecycle hooks,
// not a one-shot snippet. The lifecycle POLICY (scheduling, hot-reload, pause,
// teardown, diagnostics) is language-neutral and lives in
// [`lunco_scripting::scenario::ScenarioDriver`]. This is the rhai BACKEND: it implements
// [`lunco_scripting::scenario::ScenarioRuntime`], supplying only the mechanics — compile
// source → `AST`, resolve its dependency hook, run top-level initialization after
// admission, and call hooks via `call_fn_raw`. Per-entity tick-to-tick state lives in a `this`
// object-map (rhai functions are pure — they can't see top-level `let`s). One
// shared `Engine` carries the world-bridge verbs, so a hook can `cmd()`/`get()`.

/// Which lifecycle hooks a program defines — **structure**, derived from the AST
/// once at compile and cached with it. Replaces the per-call
/// `ast.iter_functions().any(...)` scan: the driver consults these bits before
/// entering the VM, so an absent hook (esp. `on_event`, checked per *event*) is a
/// cheap bool test, not an AST walk + a wasted `call_fn`.
#[derive(Clone, Copy, Debug, Default)]
struct ProgramMask {
    task: bool,
    mission: bool,
    visualization: bool,
    start: bool,
    tick: bool,
    stop: bool,
    event: bool,
    simulation_dependencies: bool,
}

impl ProgramMask {
    fn from_ast(ast: &AST) -> Self {
        let mut m = ProgramMask::default();
        for f in ast.iter_functions() {
            match (f.name, f.params.len()) {
                ("task", 2) => m.task = true,
                ("mission", 2) => m.mission = true,
                ("on_visualization", 2) => m.visualization = true,
                ("on_start", 2) => m.start = true,
                ("on_tick", 2) => m.tick = true,
                ("on_stop", 2) => m.stop = true,
                ("on_event", 3) => m.event = true,
                ("simulation_dependencies", 2) => m.simulation_dependencies = true,
                _ => {}
            }
        }
        m
    }

    /// Whether the two-arg lifecycle hook for `hook` is defined.
    fn has(&self, hook: lunco_scripting::scenario::ScenarioHook) -> bool {
        match hook {
            lunco_scripting::scenario::ScenarioHook::Start => self.start,
            lunco_scripting::scenario::ScenarioHook::Tick => self.tick,
            lunco_scripting::scenario::ScenarioHook::Stop => self.stop,
        }
    }

    /// The policy/lifecycle entrypoints present, in the driver's dispatch order
    /// — for `ScriptInspect`.
    fn hook_names(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.task {
            v.push("task".into());
        }
        if self.mission {
            v.push("mission".into());
        }
        if self.visualization {
            v.push("on_visualization".into());
        }
        if self.start {
            v.push("on_start".into());
        }
        if self.tick {
            v.push("on_tick".into());
        }
        if self.stop {
            v.push("on_stop".into());
        }
        if self.event {
            v.push("on_event".into());
        }
        if self.simulation_dependencies {
            v.push("simulation_dependencies".into());
        }
        v
    }
}

/// A compiled scenario program: the prelude-merged `AST` + its derived hook mask.
/// **Pure structure** — a function of source, asset identity, and the installed
/// prelude, so identical inputs share one `Arc` across entities and relaunches
/// (content-addressed by [`scenario_compile_key`] in
/// [`RhaiScenarioRuntime::compiled`]). Carries **no**
/// per-instance state: the `scope` (const globals, seeded by a world-touching
/// top-level run) and `this` map live in [`RhaiScenarioState`] and are never
/// shared or cached — that firewall is what keeps the memo determinism-safe.
struct CompiledProgram {
    ast: AST,
    /// Same functions, but with ONLY the script's top-level `import` statements as
    /// its body — so a hook call can re-run those imports (and nothing else)
    /// before the function executes, making `cam::foo()` resolve inside a `fn`.
    /// `None` when the script imports nothing. See
    /// [`lunco_scripting_rhai_core::module_resolver::top_level_hoist_source`] for
    /// why this is the shape of the fix.
    imports_ast: Option<AST>,
    /// Callable task invoker plus the same import/const body as `imports_ast`.
    /// This is separate from the lifecycle target because native task leaves
    /// need a Rhai call context while lifecycle hooks need a named function.
    task_ast: AST,
    mask: ProgramMask,
    /// Names of the functions and closures of the source itself. The merged
    /// `ast` does not tell them from those of the prelude, whose lines are lines
    /// of another file.
    own_functions: OwnFunctions,
    /// The functions of the source that it also calls itself.
    self_called: crate::library_clash::Signatures,
}

type OwnFunctions = std::collections::BTreeSet<String>;

impl CompiledProgram {
    /// The `AST` a hook call runs against, and whether rhai must evaluate that
    /// AST's top-level statements first (`CallFnOptions::eval_ast`).
    ///
    /// The two travel together and must never be mixed: `eval_ast(true)` on the
    /// FULL `ast` would re-run the world-touching top level on every tick, and
    /// `eval_ast(false)` on `imports_ast` would skip the imports it exists for.
    fn hook_target(&self) -> (&AST, bool) {
        match &self.imports_ast {
            Some(a) => (a, true),
            None => (&self.ast, false),
        }
    }

    fn task_target(&self) -> (&AST, bool) {
        (&self.task_ast, self.imports_ast.is_some())
    }
}

/// A memoized compile outcome: a shared program, or the diagnostic a bad source
/// produced (cached so a fleet sharing one broken source parses + logs once).
#[derive(Clone)]
enum CacheEntry {
    Ok(Arc<CompiledProgram>),
    Err(Diagnostic),
}

struct PreparedRhaiArtifact {
    program: Arc<CompiledProgram>,
    modules: Vec<(String, String, AST)>,
    content_closure: Result<RhaiContentClosure, RhaiContentClosureError>,
}

#[derive(Clone)]
struct PreparedRhaiWorkerResult {
    source_revision: u64,
    dependencies: Vec<lunco_scripting_rhai_core::module_resolver::AssetModuleDependency>,
    result: Result<Arc<PreparedRhaiArtifact>, Diagnostic>,
    cache_error: bool,
}

type SharedProgramPreparation = Arc<OnceLock<PreparedRhaiWorkerResult>>;

/// Worker-owned compilation output awaiting deterministic scenario-boundary
/// adoption into the shared cache and per-entity runtime state.
pub struct PreparedRhaiCompile {
    key: u64,
    runtime_revision: u64,
    request_source_revision: u64,
    prepared: PreparedRhaiWorkerResult,
}

/// Soft cap on the compile memo (see [`RhaiScenarioRuntime::compiled`]). At the
/// limit the map is cleared; the working set of distinct scenario sources is far
/// below this, so a clear is rare and only costs a cold re-parse next compile.
const COMPILED_CACHE_CAP: usize = 512;

/// Maximum number of event identities retained between fixed scenario passes.
/// Task and mission consumers only need existence/name/source, so this is a
/// bounded transient queue rather than persistent script state. User event
/// hooks still receive every event and its complete typed payload.
const SCRIPT_EVENT_BUFFER_CAPACITY: usize = lunco_scripting::scenario::SCRIPT_EVENT_INBOX_CAPACITY;

/// Which events a scenario wants delivered to its `on_event` — **per-entity
/// state** (set at runtime in `on_start` via `subscribe`, `subscribe_prefix`,
/// or `subscribe_from`), so
/// it is NOT part of the shared [`CompiledProgram`]. Default [`All`] = every
/// event (behaviour-identical to no filter). A scenario that subscribes trades a
/// tiny footgun (forget a name ⇒ that event skips its `on_event`) for skipping
/// the VM entry on every event it doesn't care about — the P2 optimisation, opt-in.
#[derive(Clone, Debug, Default)]
enum EventFilter {
    /// No filter (the default): every event except those of Modelica models the
    /// scenario does not declare in `simulation_dependencies`.
    #[default]
    All,
    /// Only events whose name is in `exact`, starts with a `prefixes` entry
    /// (e.g. `subscribe_prefix("enter:")` for every zone-enter), or matches an
    /// exact `(name, source_gid)` subscription.
    Named {
        exact: std::collections::HashSet<String>,
        prefixes: Vec<String>,
        /// Exact event names paired with an emitter gid. Ordinary `exact`
        /// names remain source-agnostic.
        exact_sources: std::collections::HashMap<String, std::collections::HashSet<u64>>,
    },
}

impl EventFilter {
    fn matches(&self, name: &str, source: u64) -> bool {
        match self {
            EventFilter::All => true,
            EventFilter::Named {
                exact,
                prefixes,
                exact_sources,
            } => {
                exact.contains(name)
                    || prefixes.iter().any(|p| name.starts_with(p.as_str()))
                    || exact_sources
                        .get(name)
                        .is_some_and(|sources| sources.contains(&source))
            }
        }
    }
}

/// Accumulates `subscribe()` calls made during the CURRENT `on_start` (see
/// [`SUBS_ACCUM`]); harvested into the entity's [`EventFilter`] right after.
/// Source-scoped entries are kept as `(name, gid)` pairs until harvest so the
/// hot event path can use a borrowed name lookup without allocating.
#[derive(Default)]
struct SubsAccum {
    exact: Vec<String>,
    prefixes: Vec<String>,
    exact_sources: Vec<(String, u64)>,
}

impl SubsAccum {
    fn into_filter(self) -> EventFilter {
        if self.exact.is_empty() && self.prefixes.is_empty() && self.exact_sources.is_empty() {
            EventFilter::All
        } else {
            EventFilter::Named {
                exact: self.exact.into_iter().collect(),
                prefixes: self.prefixes,
                exact_sources: self.exact_sources.into_iter().fold(
                    std::collections::HashMap::new(),
                    |mut sources, (name, gid)| {
                        sources.entry(name).or_default().insert(gid);
                        sources
                    },
                ),
            }
        }
    }
}

thread_local! {
    /// Subscription accumulator for the `on_start` currently executing. The
    /// driver arms it (`Some(default)`) before `on_start` and harvests it after;
    /// `subscribe`/`subscribe_prefix` verbs push into it. `None` outside an
    /// `on_start` window, so a stray `subscribe()` in `on_tick` is a harmless
    /// no-op (documented: subscribe in `on_start`). Single-threaded — the
    /// scenario driver is an exclusive system.
    static SUBS_ACCUM: std::cell::RefCell<Option<SubsAccum>> =
        const { std::cell::RefCell::new(None) };
}

/// Per-entity live state + a handle to the shared compiled program.
struct RhaiScenarioState {
    /// Shared, content-addressed compiled program (AST + hook mask).
    program: Arc<CompiledProgram>,
    /// Exact source identity for this committed program, or why it is incomplete.
    content_closure: Result<RhaiContentClosure, RhaiContentClosureError>,
    /// Top-level `const` globals, populated by running the body once at compile.
    scope: rhai::Scope<'static>,
    /// Per-entity mutable state bound as `this` in every hook.
    this: Dynamic,
    /// Immutable-by-convention launch context passed explicitly to every user
    /// hook. It is cloned at the call boundary, so a script cannot mutate the
    /// stored launch parameters or affect another program instance.
    params: Dynamic,
    /// Which events reach this entity's `on_event` (default: all). Set from
    /// `subscribe()` calls harvested after `on_start`.
    filter: EventFilter,
    /// The `this.task` map compiled onto the [`lunco_behavior`] kernel. Runtime
    /// tick state (cursors, dwell stamps) lives HERE, not in the map — the map
    /// stays the pristine spec.
    task: Option<lunco_scripting_rhai_core::task_tree::CompiledTask>,
    /// Event identities buffered since the last fixed tick
    /// (`(name, emitter-gid)`). The native task kernel and the declarative
    /// mission driver consume this same bounded projection; full telemetry
    /// payloads stay on the user `on_event` path only.
    pending_events: Vec<(ImmutableString, i64)>,
    event_buffer_faulted: bool,
}

impl RhaiScenarioState {
    fn native_event_interest(&self, event: &TelemetryEvent) -> bool {
        let Some(state) = self.this.read_lock::<Map>() else {
            return false;
        };
        // Mission objectives retain their authored event names even before
        // prerequisites unlock; admission must preserve a same-batch unlock.
        if state
            .get("mission")
            .and_then(|value| value.read_lock::<rhai::Array>())
            .is_some_and(|mission| {
                mission.iter().any(|objective| {
                    objective.read_lock::<Map>().is_some_and(|objective| {
                        objective
                            .get("requires_event")
                            .and_then(|name| name.clone().into_immutable_string().ok())
                            .is_some_and(|name| name.as_str() == event.name)
                    })
                })
            })
        {
            return true;
        }
        let Some(spec) = state.get("task").filter(|value| !value.is_unit()) else {
            return false;
        };
        let marked = spec
            .read_lock::<Map>()
            .and_then(|map| map.get("__bt").and_then(|id| id.as_int().ok()));
        match (marked, self.task.as_ref()) {
            (Some(id), Some(task)) if task.id == id => {
                task.accepts_event(&event.name, event.source as i64)
            }
            _ => true, // A newly assigned task must be compiled before its event interests are known.
        }
    }
}

/// The rhai [`ScenarioRuntime`](lunco_scripting::scenario::ScenarioRuntime): one
/// bridge-enabled engine + a per-entity program cache. Wrapped by
/// `ScenarioDriver<RhaiScenarioRuntime>` (which owns the neutral lifecycle FSM).
pub struct RhaiScenarioRuntime {
    /// `Arc` so the native task-tree ctx (which must be `'static` — see
    /// `task_tree::TaskCtx`) can own a handle for closure calls. Tool hot-reload
    /// normally mutates this uniquely-owned engine; if a task context still
    /// holds a clone, maintenance defers the rebuild until the next tick.
    engine: std::sync::Arc<Engine>,
    /// One-shot applications share the runtime's prepared modules and authored
    /// prelude, with an execution ceiling tuned for bounded application Updates.
    one_shot_engine: std::sync::Arc<Engine>,
    one_shot_max_operations: u64,
    /// Changes whenever the engine, prelude, or tool binding snapshot changes.
    preparation_revision: u64,
    states: std::collections::HashMap<Entity, RhaiScenarioState>,
    /// Content-addressed memo of compile outcomes, keyed by source and asset
    /// identity. The compile step (parse + prelude-merge + mask derive) is pure structure,
    /// so identical sources — every rover with the same controller, every replay
    /// of a scenario — reuse one `Arc` instead of re-parsing. Failures are cached
    /// too, so a fleet sharing a broken source parses + logs once, not per entity.
    /// A source edit bumps the doc generation → new source → new key → a fresh
    /// entry. Tool-library changes affect runtime module resolution, not the AST;
    /// prelude changes invalidate this memo because the prelude is merged into
    /// each compiled AST.
    ///
    /// Bounded, not GC'd: entries are retained for cross-entity/replay reuse (even
    /// after an entity despawns), so an authoring session that edits a script many
    /// times would grow this unboundedly. [`COMPILED_CACHE_CAP`] caps it — at the
    /// limit the whole map is cleared (a cold rebuild on the next compile, cheap
    /// since the working set is small). A finer LRU is deferred until measured.
    compiled: std::collections::HashMap<u64, CacheEntry>,
    /// Coalesces concurrent worker misses for the same source identity and
    /// runtime revision. Every waiting scenario receives the same immutable
    /// artifact, so a fleet attaching one controller does not parse it once per
    /// entity. Entries are retired on commit/invalidation and bounded like the
    /// owner cache if all consumers disappear before a result is committed.
    preparing: Mutex<std::collections::HashMap<(u64, u64, u64), SharedProgramPreparation>>,
    /// The prelude compiled to an `AST`, merged into every scenario's AST so its
    /// helpers — including the engine-driven `__init_task` / `__run_mission`
    /// drivers — are resolvable by `call_fn` (which searches the AST, NOT the
    /// engine's registered global modules). The prelude stays registered as a
    /// global module too, for the runtime-resolution path used while a script's
    /// own body executes.
    prelude_ast: AST,
    /// The external prelude sources used to build `prelude_ast`, retained for
    /// a later engine rebuild when a tool library changes.
    prelude_files: Vec<(String, String)>,
    /// Whether the authored prelude has been installed into this runtime.
    prelude_ready: bool,
    /// Tool-library generation the engine's static modules were built from; a
    /// mismatch rebuilds the engine so removed modules stop being callable too.
    tool_gen: u64,
    /// The owning App's tool registry. Engines bind its visible tools and
    /// its generation drives the rebuild above.
    tools: lunco_tools::ToolRegistry,
    /// The script registry backing `import`. Shared (`Arc`) with the engine's
    /// module resolver and with the Bevy resource the asset side fills.
    sources: lunco_assets_runtime::script_source::ScriptSources,
    /// Source-matched module ASTs prepared by scenario workers and consumed by
    /// the asset resolver when it evaluates imported modules.
    prepared_modules: lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts,
    /// Literal source dependencies captured for each entity's latest compile.
    /// These provide targeted invalidation when a transitive import changes.
    dependency_inputs: std::collections::HashMap<
        Entity,
        Vec<lunco_scripting_rhai_core::module_resolver::AssetModuleDependency>,
    >,
}

impl RhaiScenarioRuntime {
    /// Build the runtime around its App's tool registry.
    pub fn new(tools: lunco_tools::ToolRegistry) -> Self {
        // The runtime OWNS the script registry and hands out clones. `ScriptSources`
        // is an `Arc` handle, so the copy inserted as a Bevy resource (which the
        // asset-loading side fills) and the copy captured by the engine's module
        // resolver are the same map — a script loaded later is importable without
        // rebuilding the engine.
        let sources = lunco_assets_runtime::script_source::ScriptSources::default();
        let prepared_modules =
            lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts::required();
        let engine = build_world_engine_base(&tools, sources.clone(), prepared_modules.clone());
        let one_shot_max_operations = WorldScriptExecutionLimits::default().max_operations();
        let mut one_shot_engine =
            build_world_engine_base(&tools, sources.clone(), prepared_modules.clone());
        one_shot_engine.set_max_operations(one_shot_max_operations);
        Self {
            engine: std::sync::Arc::new(engine),
            one_shot_engine: std::sync::Arc::new(one_shot_engine),
            one_shot_max_operations,
            preparation_revision: 0,
            states: std::collections::HashMap::new(),
            compiled: std::collections::HashMap::new(),
            preparing: Mutex::new(std::collections::HashMap::new()),
            prelude_ast: AST::empty(),
            prelude_files: Vec::new(),
            prelude_ready: false,
            // The base engine is built before authored tools arrive. The first
            // asset generation refresh binds them into the complete engine.
            tool_gen: tools.generation(),
            tools,
            sources,
            prepared_modules,
            dependency_inputs: std::collections::HashMap::new(),
        }
    }
}

impl RhaiScenarioRuntime {
    /// The owning App's tool registry.
    pub fn tools(&self) -> &lunco_tools::ToolRegistry {
        &self.tools
    }

    /// A handle to the registry backing `import`.
    ///
    /// Insert this as a Bevy resource so the asset side and the engine's module
    /// resolver share ONE map — they are `Arc` clones of the same storage, which is
    /// what lets a script loaded after engine construction still be importable.
    pub fn script_sources(&self) -> lunco_assets_runtime::script_source::ScriptSources {
        self.sources.clone()
    }

    /// Source closure captured from the compiled inputs of this entity's last
    /// committed scenario program. `None` means no compiled scenario is active;
    /// an error means an import did not expose source text or source identity
    /// was ambiguous, so the runtime cannot claim complete replay provenance.
    pub fn active_content_closure(
        &self,
        entity: Entity,
    ) -> Option<Result<&RhaiContentClosure, &RhaiContentClosureError>> {
        self.states
            .get(&entity)
            .map(|state| state.content_closure.as_ref())
    }

    pub(crate) fn commit_source_asset(
        &mut self,
        id: &str,
        source: &crate::source_asset::RhaiSource,
    ) {
        self.prepared_modules
            .insert_if_changed(id, &source.text, &source.ast);
    }

    pub(crate) fn retire_source_asset(&mut self, id: &str) {
        self.prepared_modules.remove(id);
    }

    /// Commit a complete, published literal import graph before activation.
    /// Returns false while native loading or main-world publication is pending.
    /// Pending and invalid graphs leave both runtime registries unchanged.
    pub fn try_commit_asset_dependency_closure(
        &mut self,
        root: &Handle<crate::source_asset::RhaiSource>,
        assets: &Assets<crate::source_asset::RhaiSource>,
        asset_server: &AssetServer,
    ) -> Result<bool, String> {
        fn collect<'a>(
            handle: &Handle<crate::source_asset::RhaiSource>,
            assets: &'a Assets<crate::source_asset::RhaiSource>,
            asset_server: &AssetServer,
            visiting: &mut std::collections::BTreeSet<String>,
            visited: &mut std::collections::BTreeSet<String>,
            sources: &mut Vec<(String, &'a crate::source_asset::RhaiSource)>,
        ) -> Result<bool, String> {
            // Each source handle owns its current load attempt. The recursive
            // Bevy state retains failed dependencies across child reloads;
            // traverse this explicit import graph using current source states.
            match asset_server.load_state(handle) {
                bevy::asset::LoadState::Failed(error) => {
                    // An import fails its importer, so name the source itself.
                    return Err(match asset_server.get_path(handle.id()) {
                        Some(path) => format!("cannot load Rhai source `{path}`: {error}"),
                        None => error.to_string(),
                    });
                }
                bevy::asset::LoadState::Loaded => {}
                _ => return Ok(false),
            }
            let path = asset_server.get_path(handle.id()).ok_or_else(|| {
                format!(
                    "loaded Rhai source {:?} has no resolved AssetPath",
                    handle.id()
                )
            })?;
            let id = crate::source_asset::canonical_asset_id(&path);
            if visited.contains(&id) {
                return Ok(true);
            }
            if !visiting.insert(id.clone()) {
                return Err(format!("Rhai import dependency cycle detected at {id}"));
            }
            let Some(source) = assets.get(handle.id()) else {
                return Ok(false);
            };
            let mut dependencies = source
                .dependencies
                .iter()
                .map(|dependency| {
                    let path = asset_server.get_path(dependency.id()).ok_or_else(|| {
                        format!(
                            "loaded Rhai dependency {:?} has no resolved AssetPath",
                            dependency.id()
                        )
                    })?;
                    Ok((crate::source_asset::canonical_asset_id(&path), dependency))
                })
                .collect::<Result<Vec<_>, String>>()?;
            dependencies.sort_by(|left, right| left.0.cmp(&right.0));
            for (_, dependency) in dependencies {
                if !collect(dependency, assets, asset_server, visiting, visited, sources)? {
                    return Ok(false);
                }
            }
            sources.push((id.clone(), source));
            visiting.remove(&id);
            visited.insert(id);
            Ok(true)
        }

        let mut sources = Vec::new();
        if !collect(
            root,
            assets,
            asset_server,
            &mut std::collections::BTreeSet::new(),
            &mut std::collections::BTreeSet::new(),
            &mut sources,
        )? {
            return Ok(false);
        }
        for (id, source) in sources {
            self.sources.insert_if_changed(&id, &source.text);
            self.commit_source_asset(&id, source);
        }
        Ok(true)
    }

    pub(crate) fn validate_prepared_tool_library(
        &self,
        name: &str,
        source: &str,
        ast: AST,
    ) -> Result<Vec<String>, String> {
        lunco_tools_rhai::validate_prepared_rhai_tool_with_engine(name, source, ast, &self.engine)
    }

    /// Whether the installed prelude is byte-for-byte the candidate assembled
    /// from the current asset generation.
    pub(crate) fn prelude_matches(&self, files: &[(String, String)]) -> bool {
        self.prelude_ready && self.prelude_files == files
    }

    /// Install source-matched ASTs as the global module and merge them into
    /// future scenario ASTs.
    pub(crate) fn install_prepared_prelude(
        &mut self,
        files: Vec<(String, String)>,
        asts: Vec<AST>,
    ) -> Result<(), String> {
        let mut asts = asts.into_iter();
        let Some(mut prelude_ast) = asts.next() else {
            return Err("authored Rhai prelude has no prepared source ASTs".to_owned());
        };
        for ast in asts {
            prelude_ast = prelude_ast.merge(&ast);
        }
        let mut rebuilt = build_world_engine_base(
            &self.tools,
            self.sources.clone(),
            self.prepared_modules.clone(),
        );
        let prelude_ast = install_prepared_prelude_on_engine(&mut rebuilt, prelude_ast)?;
        let mut one_shot_rebuilt = build_world_engine_base(
            &self.tools,
            self.sources.clone(),
            self.prepared_modules.clone(),
        );
        install_prepared_prelude_on_engine(&mut one_shot_rebuilt, prelude_ast.clone())?;
        one_shot_rebuilt.set_max_operations(self.one_shot_max_operations);
        self.commit_prelude_engine(rebuilt, one_shot_rebuilt, prelude_ast, files);
        Ok(())
    }

    fn commit_prelude_engine(
        &mut self,
        rebuilt: Engine,
        one_shot_rebuilt: Engine,
        prelude_ast: AST,
        files: Vec<(String, String)>,
    ) {
        self.engine = std::sync::Arc::new(rebuilt);
        self.one_shot_engine = std::sync::Arc::new(one_shot_rebuilt);
        self.preparation_revision = self.preparation_revision.wrapping_add(1);
        self.prelude_ast = prelude_ast;
        self.prelude_files = files;
        self.prelude_ready = true;
        self.tool_gen = self.tools.generation();
    }

    fn set_one_shot_operation_limit(&mut self, max_operations: u64) -> Result<(), String> {
        if self.one_shot_max_operations == max_operations {
            return Ok(());
        }

        let mut rebuilt = build_world_engine_base(
            &self.tools,
            self.sources.clone(),
            self.prepared_modules.clone(),
        );
        if self.prelude_ready {
            install_prepared_prelude_on_engine(&mut rebuilt, self.prelude_ast.clone())?;
        }
        rebuilt.set_max_operations(max_operations);
        self.one_shot_engine = std::sync::Arc::new(rebuilt);
        self.one_shot_max_operations = max_operations;
        Ok(())
    }
}

/// Readiness and failure state for the externally loaded application Rhai
/// prelude. Scenario execution stays closed until the complete prelude is
/// available, while tool sources are admitted independently.
#[derive(Resource, Default)]
pub struct RhaiRuntimeStatus {
    ready: bool,
    error: Option<String>,
}

/// Gate scenario execution on the authored prelude being installed.
pub fn rhai_runtime_ready(status: Option<Res<RhaiRuntimeStatus>>) -> bool {
    status.is_some_and(|status| status.ready)
}

/// Install authored Rhai source files after the asset pipeline has loaded them.
///
/// This is deliberately event-adjacent startup work, not a per-tick directory
/// walk. The asset handles are retained by [`source_asset::BuiltinRhaiAssets`];
/// edits arrive through Bevy's normal asset events and are visible to the next
/// engine generation.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RhaiBuiltinPreparationSet;

pub fn prepare_builtin_rhai_assets(
    manifest: Option<Res<lunco_assets_runtime::discovery::AssetManifest>>,
    builtins: Option<ResMut<crate::source_asset::BuiltinRhaiAssets>>,
    assets: Option<Res<Assets<crate::source_asset::RhaiSource>>>,
    asset_server: Option<Res<AssetServer>>,
    sources: Option<Res<lunco_assets_runtime::script_source::ScriptSources>>,
    driver: Option<ResMut<lunco_scripting::scenario::ScenarioDriver<RhaiScenarioRuntime>>>,
    admission: ResMut<lunco_core_runtime::AsyncWorkAdmission>,
    progress: ResMut<lunco_core_runtime::SimulationProgress>,
    barrier_participants: Option<ResMut<lunco_core_runtime::SimulationBarrierParticipants>>,
    asset_revision: Option<Res<crate::source_asset::RhaiSourceAssetRevision>>,
    mut status: ResMut<RhaiRuntimeStatus>,
    hooks: Res<lunco_hooks::HookRegistry>,
) {
    let (
        Some(manifest),
        Some(mut builtins),
        Some(assets),
        Some(asset_server),
        Some(sources),
        Some(mut driver),
        mut admission,
        mut progress,
        barrier_participants,
        Some(asset_revision),
    ) = (
        manifest,
        builtins,
        assets,
        asset_server,
        sources,
        driver,
        admission,
        progress,
        barrier_participants,
        asset_revision,
    )
    else {
        return;
    };
    if !manifest.ready() {
        return;
    }
    let tools = driver.runtime.tools.clone();
    if hooks.get(crate::tool_libs::SOURCE_CLASSIFY_HOOK).is_none() {
        let message = "required authored Rhai source-classification policy is unavailable";
        if status.ready || status.error.as_deref() != Some(message) {
            error!("[rhai] {message}");
            status.ready = false;
            status.error = Some(message.to_owned());
        }
        return;
    }

    if asset_revision.0 == builtins.prepared_asset_revision
        && builtins.prepared_revision == builtins.admission_revision
    {
        return;
    }

    let mut roles = HashMap::new();
    let mut classification_error = None;
    for rel in builtins.handles.keys() {
        let role = match builtins.classified_roles.get(rel) {
            Some(Ok(role)) => Some(role.clone()),
            Some(Err(error)) => {
                let message = format!("Rhai source classification rejected {rel}: {error}");
                if status.error.as_deref() != Some(&message) {
                    error!("[rhai] {message}");
                }
                classification_error = Some(message);
                None
            }
            None => {
                let message = format!(
                    "Rhai source {rel} has no classification result for the current admission revision"
                );
                if status.error.as_deref() != Some(&message) {
                    error!("[rhai] {message}");
                }
                classification_error = Some(message);
                None
            }
        };
        roles.insert(rel.clone(), role);
    }
    let desired_tool_names = roles
        .values()
        .filter_map(|role| match role {
            Some(crate::tool_libs::ScriptSourceRole::Tool(name)) => Some(name.clone()),
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    for (rel, processed) in &builtins.processed {
        let next_role = roles.get(rel).cloned().unwrap_or(None);
        if let Some(crate::tool_libs::ScriptSourceRole::Tool(name)) = processed.role.as_ref() {
            if !matches!(
                next_role,
                Some(crate::tool_libs::ScriptSourceRole::Tool(ref next)) if next == name
            ) && !desired_tool_names.contains(name)
            {
                crate::tool_libs::unregister_standard_tool_library(&tools, name);
            }
        }
    }
    let builtins = &mut *builtins;
    let handles = &builtins.handles;
    builtins
        .processed
        .retain(|rel, _| handles.contains_key(rel));
    builtins.prepared_revision = builtins.admission_revision;
    builtins.prepared_asset_revision = asset_revision.0;
    if let Some(message) = classification_error {
        status.ready = false;
        status.error = Some(message);
        return;
    }

    let mut prelude_handles = Vec::new();
    for (rel, handle) in builtins.handles.clone() {
        let role = roles.get(&rel).cloned().unwrap_or(None);
        if matches!(role, Some(crate::tool_libs::ScriptSourceRole::Prelude)) {
            prelude_handles.push((lunco_assets_core::engine_asset_uri(&rel), handle.clone()));
        }
        let Some(source) = assets.get(handle.id()) else {
            if asset_server
                .recursive_dependency_load_state(handle.id())
                .is_failed()
            {
                error!("[rhai] failed to load built-in source {rel}");
            }
            continue;
        };
        let dependencies_ready = asset_server.is_loaded_with_dependencies(&handle);
        let needs_imports = matches!(
            &role,
            Some(
                crate::tool_libs::ScriptSourceRole::Tool(_)
                    | crate::tool_libs::ScriptSourceRole::Prelude
            )
        );
        if needs_imports && !dependencies_ready {
            if asset_server
                .recursive_dependency_load_state(handle.id())
                .is_failed()
            {
                error!("[rhai] failed to load dependencies for built-in source {rel}");
            }
            continue;
        }
        if needs_imports && dependencies_ready {
            match driver.runtime.try_commit_asset_dependency_closure(
                &handle,
                &assets,
                &asset_server,
            ) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    error!("[rhai] cannot prepare imports for built-in source {rel}: {error}");
                    continue;
                }
            }
        } else if !needs_imports {
            sources.insert_if_changed(&lunco_assets_core::engine_asset_uri(&rel), &source.text);
        }
        if builtins
            .processed
            .get(&rel)
            .is_some_and(|processed| processed.text == source.text && processed.role == role)
        {
            continue;
        }
        match &role {
            Some(crate::tool_libs::ScriptSourceRole::Tool(name)) => {
                crate::tool_libs::register_standard_tool_library(
                    &tools,
                    &name,
                    &source.text,
                    source.ast.clone(),
                );
                info!("[rhai] activated tool library '{name}' from {rel}");
            }
            Some(crate::tool_libs::ScriptSourceRole::Prelude) | None => {}
        }
        builtins.processed.insert(
            rel.clone(),
            crate::source_asset::ProcessedRhaiSource {
                text: source.text.clone(),
                role,
            },
        );
    }

    // Tool assets can finish loading in a later Update than the prelude.  The
    // scenario driver may therefore already own a base engine whose static
    // modules predate the newly admitted standard tools.  Rebind that engine at
    // the same asset boundary so the next lifecycle hook sees one complete
    // application library.  `maintain` is revision-gated and is a no-op when
    // the visible tool registry did not change.
    driver.runtime.maintain();

    if prelude_handles.is_empty() {
        let message = "asset classification produced no Rhai prelude sources".to_string();
        if status.error.as_deref() != Some(&message) {
            error!("[rhai] {message}");
        }
        status.ready = false;
        status.error = Some(message);
        return;
    }

    let mut prelude = Vec::with_capacity(prelude_handles.len());
    let mut prelude_asts = Vec::with_capacity(prelude_handles.len());
    for (rel, handle) in prelude_handles {
        if asset_server
            .recursive_dependency_load_state(handle.id())
            .is_failed()
        {
            let message = format!("failed to load Rhai prelude asset {rel}");
            if status.error.as_deref() != Some(&message) {
                error!("[rhai] {message}");
            }
            status.ready = false;
            status.error = Some(message);
            return;
        }
        if !asset_server.is_loaded_with_dependencies(&handle) {
            // Keep execution closed until every policy-selected prelude source
            // and its imports are present. A partial prelude is executable Rhai
            // but an invalid runtime contract: scenes could compile against one
            // subset and never see helpers arriving later.
            status.ready = false;
            status.error = None;
            return;
        }
        let Some(source) = assets.get(handle.id()) else {
            let message = format!("loaded Rhai prelude asset {rel} has no text asset");
            if status.error.as_deref() != Some(&message) {
                error!("[rhai] {message}");
            }
            status.ready = false;
            status.error = Some(message);
            return;
        };
        prelude.push((rel.clone(), source.text.clone()));
        prelude_asts.push((rel, source.ast.clone()));
    }

    prelude.sort_by(|left, right| left.0.cmp(&right.0));
    prelude_asts.sort_by(|left, right| left.0.cmp(&right.0));
    if driver.runtime.prelude_matches(&prelude) {
        status.ready = true;
        status.error = None;
        return;
    }

    status.ready = false;
    match driver.runtime.install_prepared_prelude(
        prelude,
        prelude_asts.into_iter().map(|(_, ast)| ast).collect(),
    ) {
        Ok(()) => {
            let invalidated = driver.invalidate(&mut admission, &mut progress);
            if let Some(mut participants) = barrier_participants {
                for entity in invalidated {
                    participants.remove_scenario_dependencies(entity);
                }
            }
            status.ready = true;
            status.error = None;
            info!("[rhai] authored prelude is ready");
        }
        Err(error) => {
            let message = format!("Rhai prelude rejected: {error}");
            if status.error.as_deref() != Some(&message) {
                error!("[rhai] {message}");
                status.error = Some(message);
            }
        }
    }
}

impl lunco_scripting::scenario::ScenarioRuntime for RhaiScenarioRuntime {
    type PreparedCompile = PreparedRhaiCompile;

    fn async_work_kind(&self) -> lunco_core_runtime::AsyncWorkKind {
        lunco_core_runtime::AsyncWorkKind::RhaiCompilation
    }

    fn invalidate(&mut self) {
        self.states.clear();
        self.compiled.clear();
        self.dependency_inputs.clear();
        self.preparing
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    fn prepare_compile(
        &self,
        source: String,
        asset_id: Option<String>,
    ) -> lunco_scripting::scenario::CompilePreparation<Self::PreparedCompile> {
        use lunco_scripting::scenario::CompilePreparation;

        let key = scenario_compile_key(&source, asset_id.as_deref());
        let runtime_revision = self.preparation_revision;
        let request_source_revision = self.sources.revision();
        let cached = self.compiled.get(&key).cloned();
        if let Some(CacheEntry::Err(diagnostic)) = &cached {
            return CompilePreparation::Ready(PreparedRhaiCompile {
                key,
                runtime_revision,
                request_source_revision,
                prepared: PreparedRhaiWorkerResult {
                    source_revision: request_source_revision,
                    dependencies: Vec::new(),
                    result: Err(diagnostic.clone()),
                    cache_error: true,
                },
            });
        }
        if let Some(CacheEntry::Ok(program)) = &cached {
            if matches!(
                lunco_scripting_rhai_core::module_resolver::imported_paths(&source),
                Ok(paths) if paths.is_empty()
            ) && self.prelude_files.iter().all(|(_, prelude)| {
                matches!(
                    lunco_scripting_rhai_core::module_resolver::imported_paths(prelude),
                    Ok(paths) if paths.is_empty()
                )
            }) {
                return CompilePreparation::Ready(PreparedRhaiCompile {
                    key,
                    runtime_revision,
                    request_source_revision,
                    prepared: PreparedRhaiWorkerResult {
                        source_revision: request_source_revision,
                        dependencies: Vec::new(),
                        result: Ok(Arc::new(PreparedRhaiArtifact {
                            program: program.clone(),
                            modules: Vec::new(),
                            content_closure: build_rhai_content_closure(
                                &source,
                                asset_id.as_deref(),
                                &[],
                                &self.prelude_files,
                            ),
                        })),
                        cache_error: false,
                    },
                });
            }
        }

        let engine = self.engine.clone();
        let prelude_ast = self.prelude_ast.clone();
        let prelude_files = self.prelude_files.clone();
        let sources = self.sources.clone();
        let prepared_modules = self.prepared_modules.clone();
        let tools = self.tools.clone();
        let cached_program = match cached {
            Some(CacheEntry::Ok(program)) => Some(program),
            Some(CacheEntry::Err(_)) | None => None,
        };
        let preparation = {
            let mut preparing = self
                .preparing
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if preparing.len() >= COMPILED_CACHE_CAP {
                preparing.clear();
            }
            preparing
                .entry((runtime_revision, key, request_source_revision))
                .or_insert_with(|| Arc::new(OnceLock::new()))
                .clone()
        };
        CompilePreparation::Worker(Box::new(move || {
            let prepared = preparation
                .get_or_init(|| {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        prepare_rhai_artifact(
                            &engine,
                            &prelude_ast,
                            &source,
                            asset_id.as_deref(),
                            &prelude_files,
                            cached_program,
                            &sources,
                            &prepared_modules,
                            &tools,
                        )
                    }))
                    .unwrap_or_else(|_| PreparedRhaiWorkerResult {
                        source_revision: request_source_revision,
                        dependencies: Vec::new(),
                        result: Err(Diagnostic::error(
                            "scenario compilation preparation panicked",
                            None,
                            None,
                        )),
                        cache_error: true,
                    })
                })
                .clone();
            Ok(PreparedRhaiCompile {
                key,
                runtime_revision,
                request_source_revision,
                prepared,
            })
        }))
    }

    fn commit_compile(
        &mut self,
        entity: Entity,
        prepared: Self::PreparedCompile,
        params: &lunco_scripting::doc::ScenarioParameters,
    ) -> lunco_scripting::scenario::CompileOutcome {
        use lunco_scripting::scenario::CompileOutcome;
        let preparation_key = (
            prepared.runtime_revision,
            prepared.key,
            prepared.request_source_revision,
        );
        if prepared.runtime_revision != self.preparation_revision {
            self.preparing
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&preparation_key);
            return CompileOutcome::Stale;
        }
        let dependencies_are_current = prepared
            .prepared
            .dependencies
            .iter()
            .all(|dependency| self.sources.get(&dependency.id) == dependency.source);
        if !dependencies_are_current {
            self.preparing
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&preparation_key);
            return CompileOutcome::Stale;
        }
        if prepared.prepared.source_revision != prepared.request_source_revision {
            debug!(
                "[rhai] source registry changed during compile preparation; committed only the validated import snapshot"
            );
        }
        self.preparing
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&preparation_key);
        self.dependency_inputs
            .insert(entity, prepared.prepared.dependencies.clone());
        let artifact = match prepared.prepared.result {
            Ok(artifact) => artifact,
            Err(diagnostic) => {
                error!(
                    "[rhai] entity {entity:?} compile error: {}",
                    diagnostic.message
                );
                if prepared.prepared.cache_error {
                    if self.compiled.len() >= COMPILED_CACHE_CAP {
                        self.compiled.clear();
                    }
                    self.compiled
                        .insert(prepared.key, CacheEntry::Err(diagnostic.clone()));
                }
                return CompileOutcome::Failed(diagnostic);
            }
        };
        for (id, source, ast) in &artifact.modules {
            self.prepared_modules
                .insert(id.clone(), source.clone(), ast.clone());
        }
        let program = artifact.program.clone();
        let content_closure = artifact.content_closure.clone();
        if self.compiled.len() >= COMPILED_CACHE_CAP {
            self.compiled.clear();
        }
        self.compiled
            .insert(prepared.key, CacheEntry::Ok(program.clone()));

        // ── State: seed a FRESH scope + `this` for THIS entity — never shared.
        // Parameters are instance state, so they stay out of the shared AST and
        // are passed explicitly to every lifecycle/program hook.
        let scope = rhai::Scope::new();
        let params_value = bridge_core::telemetry_value(&RhaiBuilder, &params.as_telemetry_value());
        self.states.insert(
            entity,
            RhaiScenarioState {
                program,
                content_closure,
                scope,
                this: Dynamic::from_map(Map::new()),
                params: params_value,
                filter: EventFilter::default(),
                task: None,
                pending_events: Vec::new(),
                event_buffer_faulted: false,
            },
        );
        CompileOutcome::Ready
    }

    fn preparation_revision(&self) -> u64 {
        self.preparation_revision
    }

    fn source_dependency_revision(&self, entity: Entity) -> u64 {
        let Some(dependencies) = self.dependency_inputs.get(&entity) else {
            return 0;
        };
        if dependencies.is_empty() {
            return 0;
        }
        let mut revision = Fnv1a::default();
        for dependency in dependencies {
            revision
                .write_u64(dependency.id.len() as u64)
                .write_bytes(dependency.id.as_bytes())
                .write_u64(self.sources.source_revision(&dependency.id));
        }
        revision.finish()
    }

    fn initialize(&mut self, entity: Entity, self_gid: i64) -> Option<Diagnostic> {
        let st = self.states.get_mut(&entity)?;
        bridge_core::rng_begin(
            self_gid as u64,
            None,
            bridge_core::hash_str("initialization"),
        );
        match self
            .engine
            .run_ast_with_scope(&mut st.scope, &st.program.ast)
        {
            Ok(()) => None,
            Err(error) => {
                let (message, position) = script_failure(
                    &self.engine,
                    "the top level of the program",
                    &st.program.own_functions,
                    true,
                    &error,
                    &st.this,
                );
                error!("[rhai] entity {entity:?}: {message}");
                Some(rhai_diagnostic(message, position))
            }
        }
    }

    fn call_visualization(&mut self, entity: Entity, self_gid: i64) -> Option<Diagnostic> {
        let st = self.states.get_mut(&entity)?;
        if !st.program.mask.visualization {
            return None;
        }
        bridge_core::rng_begin(self_gid as u64, time_bridge::logical_sequence(), 5);
        let (hook_ast, eval_ast) = st.program.hook_target();
        let span = bevy::log::info_span!(
            "rhai_user_visualization_hook",
            entity = ?entity,
            gid = self_gid
        );
        span.in_scope(|| {
            call_hook(
                &self.engine,
                &mut st.scope,
                hook_ast,
                eval_ast,
                "on_visualization",
                self_gid,
                &mut st.this,
                &st.params,
                &st.program.own_functions,
            )
        })
        .map(|(message, position)| rhai_diagnostic(message, position))
    }

    fn call_hook(
        &mut self,
        entity: Entity,
        hook: lunco_scripting::scenario::ScenarioHook,
        self_gid: i64,
    ) -> Option<Diagnostic> {
        use lunco_scripting::scenario::ScenarioHook;
        let st = self.states.get_mut(&entity)?;
        if matches!(hook, ScenarioHook::Tick) && st.event_buffer_faulted {
            return None;
        }
        let (name, salt) = match hook {
            ScenarioHook::Start => ("on_start", 1),
            ScenarioHook::Tick => ("on_tick", 2),
            ScenarioHook::Stop => ("on_stop", 3),
        };
        // Arm the subscription accumulator for `on_start`, so `subscribe()` calls
        // made during it are captured (harvested into `st.filter` below). Left
        // `None` for other hooks → a stray `subscribe()` outside `on_start` is a
        // harmless no-op.
        if matches!(hook, ScenarioHook::Start) {
            SUBS_ACCUM.with(|s| *s.borrow_mut() = Some(SubsAccum::default()));
        }
        // Seed from the owner-supplied sequence. Startup and event hooks may
        // run at a discrete boundary, so they must not read a fixed clock.
        bridge_core::rng_begin(self_gid as u64, time_bridge::logical_sequence(), salt);
        // Only enter the VM if the program defines this lifecycle hook (cached
        // mask bit — no AST scan). The built-in drivers below run regardless.
        let (hook_ast, eval_ast) = st.program.hook_target();
        let user = if st.program.mask.has(hook) {
            let span = bevy::log::info_span!(
                "rhai_user_scenario_hook",
                hook = name,
                entity = ?entity,
                gid = self_gid
            );
            span.in_scope(|| {
                call_hook(
                    &self.engine,
                    &mut st.scope,
                    hook_ast,
                    eval_ast,
                    name,
                    self_gid,
                    &mut st.this,
                    &st.params,
                    &st.program.own_functions,
                )
            })
        } else {
            None
        };
        // Built-in drivers (prelude fns, called regardless of what the user AST
        // defines): after on_start, seed `this.task`/`this.mission` from
        // `task(me, ctx)` / `mission(me, ctx)` fns if present; after on_tick, advance the declared task
        // and evaluate the mission. Mission event identities are passed as a
        // transient argument from the native bounded buffer, never stored in
        // `this`. Each driver no-ops when the script declared neither, so a plain
        // scenario pays only a couple of cheap calls.
        let drivers: &[&str] = match hook {
            ScenarioHook::Start => &["__init_task", "__init_mission"],
            // `this.task` advances on the lunco-behavior kernel before the
            // mission evaluates.
            ScenarioHook::Tick => &["__run_mission"],
            ScenarioHook::Stop => &[],
        };
        let mut driver_err = None;
        // Reuse the per-scenario event buffer across ticks.  The old
        // `mem::take` path dropped the Vec after every projection, so a
        // long-running mission repeatedly allocated capacity even when its
        // bounded queue stayed empty.  Keep ownership local while the native
        // drivers consume the snapshot, then return the allocation below.
        let mut pending_events = if matches!(hook, ScenarioHook::Tick) {
            std::mem::take(&mut st.pending_events)
        } else {
            Vec::new()
        };
        if matches!(hook, ScenarioHook::Tick) {
            let span = bevy::log::info_span!(
                "rhai_native_task_tick",
                entity = ?entity,
                gid = self_gid,
                event_count = pending_events.len()
            );
            driver_err =
                span.in_scope(|| tick_native_task(&self.engine, st, self_gid, &pending_events));
        }
        for name in drivers {
            let args = if *name == "__run_mission" {
                let event_projection_span = bevy::log::info_span!(
                    "rhai_mission_event_projection",
                    entity = ?entity,
                    gid = self_gid,
                    event_count = pending_events.len()
                );
                vec![
                    Dynamic::from_int(self_gid),
                    event_projection_span.in_scope(|| build_event_identities(&pending_events)),
                    st.params.clone(),
                ]
            } else {
                vec![Dynamic::from_int(self_gid), st.params.clone()]
            };
            let span = bevy::log::info_span!(
                "rhai_prelude_scenario_driver",
                driver = name,
                entity = ?entity,
                gid = self_gid,
                event_count = pending_events.len()
            );
            let e = span.in_scope(|| {
                call_prelude_driver(
                    &self.engine,
                    &mut st.scope,
                    &st.program.ast,
                    name,
                    &mut st.this,
                    args,
                    &st.program.own_functions,
                )
            });
            driver_err = driver_err.or(e);
        }
        if matches!(hook, ScenarioHook::Start | ScenarioHook::Tick) {
            driver_err = driver_err.or_else(|| refresh_native_task(st));
        }
        // Harvest subscriptions declared during `on_start` into the entity's
        // event filter (no calls → stays `EventFilter::All`). Always take() to
        // clear the accumulator, but only APPLY it when `on_start` ran clean:
        // a hook that errored partway may have registered only some of its
        // `subscribe()` calls, and a partial `Named` filter would silently drop
        // every unnamed event for the entity's life. On error, leave filter = All.
        if matches!(hook, ScenarioHook::Start) {
            let accum = SUBS_ACCUM.with(|s| s.borrow_mut().take());
            if user.is_none() {
                if let Some(accum) = accum {
                    st.filter = accum.into_filter();
                }
            }
        }
        let diagnostic = user
            .or(driver_err)
            .map(|(msg, pos)| rhai_diagnostic(msg, pos));
        if matches!(hook, ScenarioHook::Tick) {
            pending_events.clear();
            st.pending_events = pending_events;
        }
        diagnostic
    }

    fn simulation_dependencies(
        &mut self,
        entity: Entity,
        self_gid: i64,
    ) -> Result<lunco_scripting::scenario::ScenarioDependencyPlan, Diagnostic> {
        let st = self.states.get_mut(&entity).ok_or_else(|| {
            Diagnostic::error(
                "scenario dependency plan requested without a compiled program",
                None,
                None,
            )
        })?;
        if !st.program.mask.simulation_dependencies {
            return Ok(lunco_scripting::scenario::ScenarioDependencyPlan::default());
        }
        bridge_core::rng_begin(self_gid as u64, time_bridge::logical_sequence(), 4);
        let (hook_ast, eval_ast) = st.program.hook_target();
        let args = [Dynamic::from_int(self_gid), st.params.clone()];
        let options = rhai::CallFnOptions::new()
            .eval_ast(eval_ast)
            .rewind_scope(true)
            .bind_this_ptr(&mut st.this);
        let value = self
            .engine
            .call_fn_with_options::<Dynamic>(
                options,
                &mut st.scope,
                hook_ast,
                "simulation_dependencies",
                args,
            )
            .map_err(|error| {
                let (message, position) = script_failure(
                    &self.engine,
                    "simulation_dependencies()",
                    &st.program.own_functions,
                    true,
                    &error,
                    &st.this,
                );
                error!("[rhai] {message}");
                rhai_diagnostic(message, position)
            })?;
        let mut plan = value.try_cast::<rhai::Map>().ok_or_else(|| {
            Diagnostic::error(
                "simulation_dependencies must return a dependency plan map",
                None,
                None,
            )
        })?;
        let modelica_values = plan.remove("modelica_entities").ok_or_else(|| {
            Diagnostic::error(
                "simulation_dependencies must include `modelica_entities`",
                None,
                None,
            )
        })?;
        let required_values = plan.remove("required_inputs").ok_or_else(|| {
            Diagnostic::error(
                "simulation_dependencies must include `required_inputs`",
                None,
                None,
            )
        })?;
        let entity_read_values = plan.remove("entity_reads").ok_or_else(|| {
            Diagnostic::error(
                "simulation_dependencies must include `entity_reads`",
                None,
                None,
            )
        })?;
        let entity_write_values = plan.remove("entity_writes").ok_or_else(|| {
            Diagnostic::error(
                "simulation_dependencies must include `entity_writes`",
                None,
                None,
            )
        })?;
        let query_read_values = plan.remove("query_reads").ok_or_else(|| {
            Diagnostic::error(
                "simulation_dependencies must include `query_reads`",
                None,
                None,
            )
        })?;
        if !plan.is_empty() {
            return Err(Diagnostic::error(
                format!(
                    "simulation_dependencies returned unknown plan fields: {}",
                    plan.keys()
                        .map(|key| key.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                None,
                None,
            ));
        }
        let modelica_values = modelica_values.into_array().map_err(|error| {
            Diagnostic::error(
                format!("simulation_dependencies `modelica_entities` must be an array: {error}"),
                None,
                None,
            )
        })?;
        let modelica_entities = modelica_values
            .into_iter()
            .map(|value| {
                value.as_int().map_err(|error| {
                    Diagnostic::error(
                        format!(
                            "simulation_dependencies `modelica_entities` entries must be integer entity ids: {error}"
                        ),
                        None,
                        None,
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let parse_entity_ids = |field: &str, values: Dynamic| {
            let values = values.into_array().map_err(|error| {
                Diagnostic::error(
                    format!("simulation_dependencies {field} must be an array: {error}"),
                    None,
                    None,
                )
            })?;
            values
                .into_iter()
                .map(|value| {
                    value.as_int().map_err(|error| {
                        Diagnostic::error(
                            format!(
                                "simulation_dependencies {field} entries must be integer entity ids: {error}"
                            ),
                            None,
                            None,
                        )
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        };
        let entity_reads = parse_entity_ids("entity_reads", entity_read_values)?;
        let entity_writes = parse_entity_ids("entity_writes", entity_write_values)?;
        let query_read_values = query_read_values.into_array().map_err(|error| {
            Diagnostic::error(
                format!("simulation_dependencies `query_reads` must be an array: {error}"),
                None,
                None,
            )
        })?;
        let mut query_reads = query_read_values
            .into_iter()
            .enumerate()
            .map(|(index, value)| {
                let name = value.into_immutable_string().map_err(|error| {
                    Diagnostic::error(
                        format!("simulation_dependencies `query_reads[{index}]` must be a string: {error}"),
                        None,
                        None,
                    )
                })?;
                let name = name.trim().to_owned();
                if name.is_empty() {
                    return Err(Diagnostic::error(
                        format!("simulation_dependencies `query_reads[{index}]` must not be empty"),
                        None,
                        None,
                    ));
                }
                Ok(name)
            })
            .collect::<Result<Vec<_>, _>>()?;
        query_reads.sort_unstable();
        query_reads.dedup();
        let required_values = required_values.into_array().map_err(|error| {
            Diagnostic::error(
                format!("simulation_dependencies `required_inputs` must be an array: {error}"),
                None,
                None,
            )
        })?;
        let mut required_inputs = Vec::with_capacity(required_values.len());
        for (index, value) in required_values.into_iter().enumerate() {
            let mut dependency = value.try_cast::<rhai::Map>().ok_or_else(|| {
                Diagnostic::error(
                    format!("simulation_dependencies `required_inputs[{index}]` must be a map"),
                    None,
                    None,
                )
            })?;
            let owner = dependency
                .remove("owner")
                .ok_or_else(|| {
                    Diagnostic::error(
                        format!("simulation_dependencies `required_inputs[{index}]` needs `owner`"),
                        None,
                        None,
                    )
                })?
                .into_immutable_string()
                .map_err(|error| {
                    Diagnostic::error(
                        format!("simulation_dependencies `required_inputs[{index}].owner` must be a string: {error}"),
                        None,
                        None,
                    )
                })?;
            let identity = dependency
                .remove("identity")
                .ok_or_else(|| {
                    Diagnostic::error(
                        format!("simulation_dependencies `required_inputs[{index}]` needs `identity`"),
                        None,
                        None,
                    )
                })?
                .into_immutable_string()
                .map_err(|error| {
                    Diagnostic::error(
                        format!("simulation_dependencies `required_inputs[{index}].identity` must be a string: {error}"),
                        None,
                        None,
                    )
                })?;
            if !dependency.is_empty() {
                return Err(Diagnostic::error(
                    format!(
                        "simulation_dependencies `required_inputs[{index}]` has unknown fields: {}",
                        dependency
                            .keys()
                            .map(|key| key.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    None,
                    None,
                ));
            }
            let key = lunco_core_runtime::SimulationDependencyKey::new(
                owner.to_string(),
                identity.to_string(),
            )
            .map_err(|message| Diagnostic::error(message, None, None))?;
            required_inputs.push(key);
        }
        required_inputs.sort_unstable();
        required_inputs.dedup();
        Ok(lunco_scripting::scenario::ScenarioDependencyPlan {
            modelica_entities,
            entity_reads,
            entity_writes,
            query_reads,
            required_inputs,
        })
    }

    fn accepts_event(&self, entity: Entity, event: &TelemetryEvent) -> bool {
        self.states.get(&entity).is_some_and(|st| {
            !st.event_buffer_faulted
                && ((st.program.mask.event && st.filter.matches(&event.name, event.source))
                    || st.native_event_interest(event))
        })
    }

    fn requests_event(&self, entity: Entity, event: &TelemetryEvent) -> bool {
        self.states.get(&entity).is_some_and(|st| {
            matches!(st.filter, EventFilter::Named { .. })
                && st.filter.matches(&event.name, event.source)
                || st.native_event_interest(event)
        })
    }

    fn deliver_event(
        &mut self,
        entity: Entity,
        self_gid: i64,
        event: &TelemetryEvent,
        event_ordinal: u64,
    ) -> Option<Diagnostic> {
        let st = self.states.get_mut(&entity)?;
        if let Some((message, position)) = refresh_native_task(st) {
            return Some(rhai_diagnostic(message, position));
        }
        // The native drivers consume event identities only when they exist.
        let native_consumer = st.native_event_interest(event);
        if st.event_buffer_faulted {
            return None;
        }
        if native_consumer && !queue_event_identity(&mut st.pending_events, event) {
            st.event_buffer_faulted = true;
            return Some(Diagnostic::error(
                "scenario event identity inbox overflow; task and mission progression held until scenario restart",
                None,
                None,
            ));
        }
        // Per-EVENT hot path: only enter the VM for the user hook if the program
        // defines `on_event` (cached mask bit — no AST scan) AND this event passes
        // the entity's subscription filter (default: all). Either fails → skip the
        // call entirely. Task and mission drivers consume the already-buffered
        // bounded identity projection on the next fixed pass.
        let (hook_ast, eval_ast) = st.program.hook_target();
        let user = if st.program.mask.event && st.filter.matches(&event.name, event.source) {
            // Canonical batch ordinal distinguishes same-name events in one tick.
            bridge_core::rng_begin(
                self_gid as u64,
                time_bridge::logical_sequence(),
                bridge_core::hash_str(&event.name)
                    ^ event_ordinal.wrapping_mul(0x9E37_79B9_7F4A_7C15),
            );
            let evt = bridge_core::build_event(&RhaiBuilder, event);
            let span = bevy::log::info_span!(
                "rhai_user_event_hook",
                event = %event.name,
                entity = ?entity,
                gid = self_gid
            );
            span.in_scope(|| {
                call_event_hook(
                    &self.engine,
                    &mut st.scope,
                    hook_ast,
                    eval_ast,
                    self_gid,
                    &mut st.this,
                    &st.params,
                    evt,
                    &st.program.own_functions,
                )
            })
        } else {
            None
        };
        if let Some((message, position)) = refresh_native_task(st) {
            return Some(rhai_diagnostic(message, position));
        }
        // A user event hook can install a task or mission that consumes this event.
        if !native_consumer
            && st.native_event_interest(event)
            && !queue_event_identity(&mut st.pending_events, event)
        {
            st.event_buffer_faulted = true;
            return Some(Diagnostic::error(
                "scenario event identity inbox overflow; task and mission progression held until scenario restart",
                None,
                None,
            ));
        }
        user.map(|(msg, pos)| rhai_diagnostic(msg, pos))
    }

    fn forget(&mut self, entity: Entity) {
        self.states.remove(&entity);
        self.dependency_inputs.remove(&entity);
    }

    fn forget_program(&mut self, entity: Entity) {
        self.states.remove(&entity);
    }

    fn snapshot<B: ValueBuilder>(
        &self,
        entity: Entity,
        b: &B,
    ) -> Result<Option<lunco_scripting::scenario::ScenarioSnapshot<B::Value>>, Diagnostic> {
        let Some(st) = self.states.get(&entity) else {
            return Ok(None);
        };
        // Walk the persistent `this` map straight into the caller's native value
        // type. The API query uses its typed value builder and serializes only
        // when it creates the external response; a script-facing caller can use
        // RhaiBuilder and get a Dynamic back with zero conversion.
        let state = dynamic_to_value(b, &st.this).map_err(|error| {
            Diagnostic::error(
                format!("cannot inspect Rhai scenario state: {error}"),
                None,
                None,
            )
        })?;
        // Report only the lifecycle hooks the program defines — straight from the
        // cached mask (derived at compile), no AST re-scan.
        let hooks = st.program.mask.hook_names();
        Ok(Some(lunco_scripting::scenario::ScenarioSnapshot {
            state,
            hooks,
        }))
    }

    fn maintain(&mut self) {
        // Rebuild the static tool-module set if any libraries were
        // (re)registered since the last pass. Rhai has no unregister operation
        // for static modules, so refreshing the existing Engine would leave a
        // removed library callable indefinitely. Tool bindings resolve when an
        // AST runs; changing this module set does not invalidate compiled
        // scenario programs or their per-entity state.
        let cur = self.tools.generation();
        if self.tool_gen == cur {
            return;
        }
        // Reentrant task calls can retain either engine. Defer the paired rebuild
        // until both immutable handles are released so both execution profiles
        // observe one tool-library generation.
        if std::sync::Arc::strong_count(&self.engine) != 1
            || std::sync::Arc::strong_count(&self.one_shot_engine) != 1
        {
            bevy::log::warn_once!(
                "[rhai] tool-library rebuild deferred: a runtime engine is still in use. \
                 Retrying next tick."
            );
            return;
        }

        let mut rebuilt = build_world_engine_base(
            &self.tools,
            self.sources.clone(),
            self.prepared_modules.clone(),
        );
        let mut one_shot_rebuilt = build_world_engine_base(
            &self.tools,
            self.sources.clone(),
            self.prepared_modules.clone(),
        );
        // A runtime may receive tool changes before its asynchronous prelude
        // asset arrives. Keep both base engines gated until the real prelude is
        // installed.
        let prelude = if self.prelude_files.is_empty() {
            Ok(AST::empty())
        } else {
            install_prepared_prelude_on_engine(&mut rebuilt, self.prelude_ast.clone()).and_then(
                |prelude_ast| {
                    install_prepared_prelude_on_engine(&mut one_shot_rebuilt, prelude_ast.clone())?;
                    Ok(prelude_ast)
                },
            )
        };
        match prelude {
            Ok(prelude_ast) => {
                one_shot_rebuilt.set_max_operations(self.one_shot_max_operations);
                let Some(engine) = std::sync::Arc::get_mut(&mut self.engine) else {
                    return;
                };
                let Some(one_shot_engine) = std::sync::Arc::get_mut(&mut self.one_shot_engine)
                else {
                    return;
                };
                *engine = rebuilt;
                *one_shot_engine = one_shot_rebuilt;
                self.prelude_ast = prelude_ast;
                self.tool_gen = cur;
            }
            Err(error) => {
                bevy::log::error!("[rhai] prelude rebuild failed: {error}");
            }
        }
    }
}

/// Exclusive system (FixedUpdate): drive every `ScriptedModel { Rhai }` through
/// its lifecycle via the neutral [`lunco_scripting::scenario::ScenarioDriver`].
pub fn tick_rhai_scenarios(world: &mut World) {
    lunco_scripting::scenario::ScenarioDriver::<RhaiScenarioRuntime>::run(
        world,
        ScriptLanguage::Rhai,
    );
}

/// Exclusive system (PreUpdate): admit scenario startup before the time spine
/// releases the first fixed tick.
pub fn start_ready_rhai_scenarios(world: &mut World) {
    lunco_scripting::scenario::ScenarioDriver::<RhaiScenarioRuntime>::run_startup(
        world,
        ScriptLanguage::Rhai,
    );
}

/// Exclusive system (Update while simulation time is paused): deliver queued
/// discrete events without running fixed-step behavior.
pub fn tick_rhai_scenarios_while_paused(world: &mut World) {
    lunco_scripting::scenario::ScenarioDriver::<RhaiScenarioRuntime>::run_without_simulation_tick(
        world,
        ScriptLanguage::Rhai,
    );
}

/// Advance explicitly authored presentation programs on their frame clock.
pub fn tick_rhai_presentation_scenarios(world: &mut World) {
    lunco_scripting::scenario::ScenarioDriver::<RhaiScenarioRuntime>::run_presentation(
        world,
        ScriptLanguage::Rhai,
    );
}

/// Run one-shot authored visualization hooks after scene, document, and terrain
/// preparation. Modelica holds do not block presentation-only work.
pub fn tick_rhai_scenario_visualization(world: &mut World) {
    lunco_scripting::scenario::ScenarioDriver::<RhaiScenarioRuntime>::run_visualization(
        world,
        ScriptLanguage::Rhai,
    );
}

/// Admit authored Rhai compilation before the time spine can release the next
/// simulation tick. A runtime or execution gate that is not ready retires its
/// exact pending holds so disabled script execution cannot stall physics.
pub fn prepare_rhai_scenario_compiles(world: &mut World) {
    let runtime_ready = world
        .get_resource::<RhaiRuntimeStatus>()
        .is_some_and(|status| status.ready);
    if !runtime_ready {
        lunco_scripting::scenario::ScenarioDriver::<RhaiScenarioRuntime>::cancel_pending_compiles(
            world,
        );
        return;
    }
    lunco_scripting::scenario::ScenarioDriver::<RhaiScenarioRuntime>::prepare_compiles(
        world,
        ScriptLanguage::Rhai,
    );
}

/// Call a two-arg hook (`fn name(self, ctx)`), binding `this` to the entity's
/// persistent state map. The caller guarantees the hook exists (via the cached
/// `ProgramMask`), so this does no presence check. Invocation constants and
/// locals are released on return; the initialized scope and bound state remain.
/// Logs any error.
///
/// `ast`/`eval_ast` come as a pair from [`CompiledProgram::hook_target`]: either
/// the full program with `eval_ast=false` (the top level already ran at compile
/// and must not re-fire its world effects), or the imports-only AST with
/// `eval_ast=true` so the script's top-level `import`s are on rhai's import stack
/// while the function body runs. Never mix the two — see
/// [`lunco_scripting_rhai_core::module_resolver::top_level_hoist_source`].
fn call_hook(
    engine: &Engine,
    scope: &mut rhai::Scope,
    ast: &AST,
    eval_ast: bool,
    name: &str,
    self_id: i64,
    this: &mut Dynamic,
    params: &Dynamic,
    own: &OwnFunctions,
) -> Option<(String, rhai::Position)> {
    // Presence is the caller's responsibility — the driver gates on the cached
    // `ProgramMask`, so there's no per-call AST scan here.
    let args = [Dynamic::from_int(self_id), params.clone()];
    let options = rhai::CallFnOptions::new()
        .eval_ast(eval_ast)
        .rewind_scope(true)
        .bind_this_ptr(this);
    match engine.call_fn_with_options::<Dynamic>(options, scope, ast, name, args) {
        Ok(_) => None,
        Err(e) => {
            let failure = script_failure(engine, &format!("{name}()"), own, true, &e, this);
            error!("[rhai] {}", failure.0);
            Some(failure)
        }
    }
}

/// Call the three-arg event hook (`fn on_event(self, evt, ctx)`) if defined,
/// binding `this`. `evt` is the `#{name,value,...}` map.
fn call_event_hook(
    engine: &Engine,
    scope: &mut rhai::Scope,
    ast: &AST,
    eval_ast: bool,
    self_id: i64,
    this: &mut Dynamic,
    params: &Dynamic,
    evt: Dynamic,
    own: &OwnFunctions,
) -> Option<(String, rhai::Position)> {
    // Presence is the caller's responsibility now — `deliver_event` gates this on
    // the cached `ProgramMask::event` bit, so no per-event AST scan here.
    // `ast`/`eval_ast` are a pair — see [`call_hook`].
    let args = [Dynamic::from_int(self_id), evt, params.clone()];
    let options = rhai::CallFnOptions::new()
        .eval_ast(eval_ast)
        .rewind_scope(true)
        .bind_this_ptr(this);
    match engine.call_fn_with_options::<Dynamic>(options, scope, ast, "on_event", args) {
        Ok(_) => None,
        Err(e) => {
            let failure = script_failure(engine, "on_event()", own, true, &e, this);
            error!("[rhai] {}", failure.0);
            Some(failure)
        }
    }
}

/// Return a host result to the script, or name the command whose result is
/// over the script engine's data limits. Rhai sums every string inside a value,
/// so a large map fails later without naming its source; checking here makes
/// the failure point at the producing command.
fn within_script_data_limits(
    ctx: &NativeCallContext,
    verb: &str,
    name: &str,
    value: Dynamic,
) -> Result<Dynamic, Box<EvalAltResult>> {
    if let Err(error) = ctx.engine().ensure_data_size_within_limits(&value) {
        let mut members = Vec::new();
        let total = collect_data_size("result", &value, 0, DataMeasure::StringBytes, &mut members);
        members.sort_by(|a, b| b.1.cmp(&a.1));
        members.truncate(4);
        let listed: Vec<String> = members.iter().map(|(p, b)| format!("{p}={b}B")).collect();
        return Err(script_runtime_error(format!(
            "{verb}(\"{name}\") result is over the script data limit ({error}; one value may hold {} bytes of strings and {} items of arrays; this one holds {total} bytes of strings; largest: {})",
            ctx.engine().max_string_size(),
            ctx.engine().max_array_size(),
            listed.join(", ")
        )));
    }
    Ok(value)
}

/// The message and the place in the program of a failed call. `called` names
/// what the host called, and `in_program` tells whether that is a function of
/// the program itself.
fn script_failure(
    engine: &Engine,
    called: &str,
    own: &OwnFunctions,
    in_program: bool,
    error: &EvalAltResult,
    this: &Dynamic,
) -> (String, rhai::Position) {
    (
        format!(
            "{called} failed: {error}{}",
            limit_detail(engine, error, this)
        ),
        program_position(own, in_program, error),
    )
}

/// The deepest place of `error` inside a function of the program.
///
/// A call from the host has no position, and a position inside a library or the
/// prelude is a line of another file.
fn program_position(
    own: &OwnFunctions,
    mut in_program: bool,
    mut error: &EvalAltResult,
) -> rhai::Position {
    let mut position = rhai::Position::NONE;
    loop {
        if in_program && !error.position().is_none() {
            position = error.position();
        }
        let EvalAltResult::ErrorInFunctionCall(name, _, inner, _) = error else {
            return position;
        };
        in_program = own.contains(name);
        error = inner;
    }
}

/// Name the limit that an error is about. Rhai reports neither the limit nor the
/// place, and it measures a value over everything inside it: a script state can
/// fail with no single large text. The heaviest members of `this` point at the
/// producer. Other errors get no detail.
fn limit_detail(engine: &Engine, error: &EvalAltResult, this: &Dynamic) -> String {
    let (limit, unit, measure): (usize, &str, DataMeasure) = match error {
        EvalAltResult::ErrorDataTooLarge(what, _) if what.contains("string") => {
            (engine.max_string_size(), "B", DataMeasure::StringBytes)
        }
        EvalAltResult::ErrorDataTooLarge(what, _) if what.contains("array") => {
            (engine.max_array_size(), " items", DataMeasure::ArrayItems)
        }
        EvalAltResult::ErrorTooManyOperations(_) => {
            return format!(
                " (one call may take {} operations)",
                engine.max_operations()
            );
        }
        EvalAltResult::ErrorStackOverflow(_) => {
            return format!(
                " (functions may call each other {} levels deep)",
                engine.max_call_levels()
            );
        }
        _ => return String::new(),
    };
    let mut members = Vec::new();
    let total = collect_data_size("this", this, 0, measure, &mut members);
    members.sort_by(|a, b| b.1.cmp(&a.1));
    members.truncate(8);
    let listed: Vec<String> = members
        .iter()
        .map(|(path, size)| format!("{path}={size}{unit}"))
        .collect();
    let mut detail = format!(
        " (one value may hold {limit}{unit}, counted over everything inside it; `this` holds {total}{unit}"
    );
    if total <= limit {
        detail.push_str(", so the value over the limit is another variable of this call");
    }
    if !listed.is_empty() {
        detail.push_str("; largest: ");
        detail.push_str(&listed.join(", "));
    }
    detail.push(')');
    detail
}

/// What [`collect_data_size`] counts, as Rhai's own limits do.
#[derive(Clone, Copy)]
enum DataMeasure {
    StringBytes,
    ArrayItems,
}

/// Record the total size of every map member up to three levels deep.
fn collect_data_size(
    path: &str,
    value: &Dynamic,
    depth: usize,
    measure: DataMeasure,
    out: &mut Vec<(String, usize)>,
) -> usize {
    let value = if value.is_shared() {
        value.flatten_clone()
    } else {
        value.clone()
    };
    if let Some(text) = value.read_lock::<rhai::ImmutableString>() {
        return match measure {
            DataMeasure::StringBytes => text.len(),
            DataMeasure::ArrayItems => 0,
        };
    }
    if let Some(array) = value.read_lock::<rhai::Array>() {
        let own = match measure {
            DataMeasure::StringBytes => 0,
            DataMeasure::ArrayItems => array.len(),
        };
        return own
            + array
                .iter()
                .map(|item| collect_data_size(path, item, depth + 1, measure, &mut Vec::new()))
                .sum::<usize>();
    }
    if let Some(map) = value.read_lock::<Map>() {
        let mut total = 0;
        for (key, member) in map.iter() {
            let member_path = format!("{path}.{key}");
            let mut nested = Vec::new();
            let size = collect_data_size(&member_path, member, depth + 1, measure, &mut nested);
            if depth < 3 && size > 0 {
                out.push((member_path, size));
                out.extend(nested);
            }
            total += size;
        }
        return total;
    }
    0
}

/// Build the transient event projection consumed by the Rhai mission driver.
/// Mission objectives match only `name` and `source`; carrying `value` or other
/// telemetry fields here would duplicate the full event payload in persistent
/// script state and can exceed Rhai's data-size limit during event storms.
fn build_event_identities(events: &[(ImmutableString, i64)]) -> Dynamic {
    Dynamic::from_array(
        events
            .iter()
            .map(|(name, source)| {
                let mut identity = Map::new();
                identity.insert("name".into(), Dynamic::from(name.to_string()));
                identity.insert("source".into(), Dynamic::from_int(*source));
                Dynamic::from_map(identity)
            })
            .collect(),
    )
}

/// Record one event for task/mission progression without retaining its payload.
/// This queue is deliberately shared: two independent buffers would let one
/// consumer grow or observe a different event stream than the other.
fn queue_event_identity(pending: &mut Vec<(ImmutableString, i64)>, event: &TelemetryEvent) -> bool {
    if pending.len() == SCRIPT_EVENT_BUFFER_CAPACITY {
        return false;
    }
    pending.push((event.name.as_str().into(), event.source as i64));
    true
}

/// Call a built-in PRELUDE driver function `name` (a global-module fn, NOT in the
/// user's AST) with `this` bound — for engine-driven hooks like task auto-advance
/// that live in the prelude, so the AST-presence gate in [`call_hook`] would skip
/// them. A missing function (a custom prelude without the driver) is benign.
/// One tick's world access for the native task tree: leaves call script
/// closures through a tiny invoker in the entity's task AST. Closures carry
/// their captures by currying, while the invoker keeps top-level imports and
/// constants in the same Rhai evaluation as the closure body.
struct RhaiTaskCtx {
    engine: std::sync::Arc<Engine>,
    program: Arc<CompiledProgram>,
    /// Persistent per-entity scope moved into the task context for the tick.
    /// It is returned to `RhaiScenarioState` after the kernel advances, so task
    /// closures observe the same top-level globals as lifecycle hooks without
    /// borrowing the state through the `'static` task-tree context.
    scope: rhai::Scope<'static>,
    /// Persistent lifecycle `this` map for the scenario entity. Task leaves
    /// are invoked with this binding so state mutations survive each tick.
    this: Dynamic,
    /// Host gid, passed to every task callback (the `|m| …` argument).
    me: i64,
    now: f64,
    events: Vec<(ImmutableString, i64)>,
    /// First closure error. The owner latches task failure and publishes the
    /// diagnostic after restoring the scenario's scope and state.
    error: Option<(String, rhai::Position)>,
}

impl RhaiTaskCtx {
    fn note(&mut self, e: Box<rhai::EvalAltResult>) {
        let own = &self.program.own_functions;
        let failure = script_failure(&self.engine, "task leaf", own, true, &e, &self.this);
        error!("[rhai] {}", failure.0);
        if self.error.is_none() {
            self.error = Some(failure);
        }
    }

    fn call_fn(&mut self, f: &FnPtr) -> Result<Dynamic, Box<rhai::EvalAltResult>> {
        let (ast, eval_ast) = self.program.task_target();
        if f.is_anonymous() {
            let options = rhai::CallFnOptions::new()
                .eval_ast(eval_ast)
                .rewind_scope(true)
                .in_all_namespaces(true)
                .bind_this_ptr(&mut self.this);
            return self.engine.call_fn_with_options(
                options,
                &mut self.scope,
                ast,
                TASK_INVOKER_FN,
                [Dynamic::from(f.clone()), Dynamic::from_int(self.me)],
            );
        }

        // A named `Fn("name")` pointer is intentionally resolved against the
        // task AST here. Calling it through `NativeCallContext` would only see
        // the native registry after the callback crossed the Rust boundary;
        // this direct call preserves the scenario's functions, imports, and
        // bound state without requiring a generated wrapper.
        self.engine.call_fn_with_options(
            rhai::CallFnOptions::new()
                .eval_ast(eval_ast)
                .rewind_scope(true)
                .in_all_namespaces(true)
                .bind_this_ptr(&mut self.this),
            &mut self.scope,
            ast,
            f.fn_name(),
            [Dynamic::from_int(self.me)],
        )
    }
}

impl lunco_scripting_rhai_core::task_tree::TaskCtx for RhaiTaskCtx {
    fn now(&self) -> f64 {
        self.now
    }
    fn events(&self) -> &[(ImmutableString, i64)] {
        &self.events
    }
    fn resolve(&mut self, path: &str) -> i64 {
        usd_bridge::find_path_in_stage(self.me as u64, path)
    }
    fn call_action(
        &mut self,
        f: &FnPtr,
    ) -> Result<(), lunco_scripting_rhai_core::task_tree::TaskCallbackError> {
        if self.error.is_some() {
            return Err(lunco_scripting_rhai_core::task_tree::TaskCallbackError);
        }
        match self.call_fn(f) {
            Ok(_) => Ok(()),
            Err(e) => {
                self.note(e);
                Err(lunco_scripting_rhai_core::task_tree::TaskCallbackError)
            }
        }
    }
    fn call_pred(
        &mut self,
        f: &FnPtr,
    ) -> Result<bool, lunco_scripting_rhai_core::task_tree::TaskCallbackError> {
        if self.error.is_some() {
            return Err(lunco_scripting_rhai_core::task_tree::TaskCallbackError);
        }
        match self.call_fn(f) {
            Ok(d) => d.as_bool().map_err(|t| {
                error!("[rhai] task predicate returned `{t}`, expected bool");
                if self.error.is_none() {
                    self.error = Some((
                        format!("task predicate must return a bool, got `{t}`"),
                        rhai::Position::NONE,
                    ));
                }
                lunco_scripting_rhai_core::task_tree::TaskCallbackError
            }),
            Err(e) => {
                self.note(e);
                Err(lunco_scripting_rhai_core::task_tree::TaskCallbackError)
            }
        }
    }
}

/// What `tick_native_task`'s spec inspection decided under the `this` borrow.
enum TaskPlan {
    /// No `this.task` declared (or it was cleared) — drop any compiled tree.
    None,
    /// The compiled tree matches the current spec — just tick it.
    Have,
    /// A new/re-assigned spec (no `__bt` marker matching): compile this clone
    /// under the given identity.
    Compile(Dynamic, i64),
}

/// Compile a newly assigned task at its lifecycle boundary, exposing its event
/// interests before the next event batch is admitted.
fn refresh_native_task(st: &mut RhaiScenarioState) -> Option<(String, rhai::Position)> {
    static NEXT_TASK_ID: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);

    // Inspect the spec (and stamp a new marker) inside one `this` borrow.
    let plan = {
        let mut this_map = st.this.write_lock::<Map>()?;
        match this_map.get_mut("task") {
            None => TaskPlan::None,
            Some(v) if v.is_unit() => TaskPlan::None,
            Some(v) => {
                let marked = v
                    .read_lock::<Map>()
                    .and_then(|m| m.get("__bt").and_then(|d| d.as_int().ok()));
                match (marked, st.task.as_ref()) {
                    (Some(id), Some(ct)) if ct.id == id => TaskPlan::Have,
                    _ => {
                        let id = NEXT_TASK_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let spec = v.clone();
                        if let Some(mut m) = v.write_lock::<Map>() {
                            m.insert("__bt".into(), Dynamic::from_int(id));
                        }
                        TaskPlan::Compile(spec, id)
                    }
                }
            }
        }
    };

    match plan {
        TaskPlan::None => {
            st.task = None;
            return None;
        }
        TaskPlan::Have => {}
        TaskPlan::Compile(spec, id) => {
            match lunco_scripting_rhai_core::task_tree::compile_node(&spec) {
                Ok(tree) => {
                    st.task = Some(lunco_scripting_rhai_core::task_tree::CompiledTask::new(
                        id, tree,
                    ))
                }
                Err(msg) => {
                    error!("[rhai] this.task does not compile: {msg}");
                    // Poisoned (latched done) so the error reports once, not every tick.
                    st.task =
                        Some(lunco_scripting_rhai_core::task_tree::CompiledTask::poisoned(id));
                    return Some((format!("task tree invalid: {msg}"), rhai::Position::NONE));
                }
            }
        }
    }

    None
}

/// Advance `this.task` one tick on the [`lunco_behavior`] kernel. The map in
/// `this.task` is the pristine spec (constructors build pure data); runtime
/// state lives in the compiled tree on [`RhaiScenarioState`]. A fresh
/// assignment is detected by the `__bt` identity marker this function stamps
/// into the map after compiling (a Rhai re-assignment always produces an
/// unmarked map). Emits `TASK_COMPLETE` once on root success and `TASK_FAILED`
/// on root failure.
fn tick_native_task(
    engine: &std::sync::Arc<Engine>,
    st: &mut RhaiScenarioState,
    self_gid: i64,
    events: &[(ImmutableString, i64)],
) -> Option<(String, rhai::Position)> {
    if let Some(error) = refresh_native_task(st) {
        return Some(error);
    }
    let program = st.program.clone();
    let ct = st.task.as_mut()?;
    if ct.done {
        return None;
    }
    let now = match time_bridge::execution_time_seconds() {
        Ok(now) => now,
        Err(error) => return Some((error, rhai::Position::NONE)),
    };
    let scope = std::mem::take(&mut st.scope);
    let this = std::mem::take(&mut st.this);
    let mut ctx = RhaiTaskCtx {
        engine: engine.clone(),
        program,
        scope,
        this,
        me: self_gid,
        now,
        events: events.to_vec(),
        error: None,
    };
    let status = ct.tree.tick(&mut ctx);
    let task_error = ctx.error;
    st.scope = ctx.scope;
    st.this = ctx.this;
    // A callback exception cannot be consumed by a selector or retry decorator.
    // Reassigning the authored task is the explicit boundary for another attempt.
    let status = if task_error.is_some() {
        lunco_scripting_rhai_core::task_tree::Status::Failure
    } else {
        status
    };
    match status {
        lunco_scripting_rhai_core::task_tree::Status::Running => {}
        lunco_scripting_rhai_core::task_tree::Status::Success => {
            ct.done = true;
            bridge_core::emit("TASK_COMPLETE", TelemetryValue::I64(0));
        }
        lunco_scripting_rhai_core::task_tree::Status::Failure => {
            ct.done = true;
            warn!("[rhai] task tree ended in Failure for gid {self_gid}");
            bridge_core::emit(
                "TASK_FAILED",
                task_error
                    .as_ref()
                    .map_or(TelemetryValue::I64(0), |(message, _)| {
                        TelemetryValue::String(message.clone())
                    }),
            );
        }
    }
    task_error
}

fn call_prelude_driver(
    engine: &Engine,
    scope: &mut rhai::Scope,
    ast: &AST,
    name: &str,
    this: &mut Dynamic,
    args: Vec<Dynamic>,
    own: &OwnFunctions,
) -> Option<(String, rhai::Position)> {
    let options = rhai::CallFnOptions::new()
        .eval_ast(false)
        .rewind_scope(true)
        .bind_this_ptr(this);
    match engine.call_fn_with_options::<Dynamic>(options, scope, ast, name, args) {
        Ok(_) => None,
        Err(e) if matches!(*e, rhai::EvalAltResult::ErrorFunctionNotFound(..)) => None,
        Err(e) => {
            let failure = script_failure(engine, &format!("{name}()"), own, false, &e, this);
            error!("[rhai] {}", failure.0);
            Some(failure)
        }
    }
}

/// Build an error [`Diagnostic`] from a rhai error message + [`rhai::Position`]
/// (line/col map straight across — no source needed).
fn rhai_diagnostic(message: String, pos: rhai::Position) -> Diagnostic {
    Diagnostic::error(
        message,
        pos.line().map(|l| l as u32),
        pos.position().map(|c| c as u32),
    )
}

// ── Public entry point ─────────────────────────────────────────────────────

// ── One-shot drain (RunRhai) ───────────────────────────────────────────────

/// Bounded execution policy for one-shot scripts that need live World access.
///
/// REPL snippets and UI tool calls use separate queues and remain serial
/// because bridge functions can read and mutate the live World. Per-queue
/// capacity, a small per-frame FIFO batch, and a per-invocation operation
/// ceiling keep that work bounded.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldScriptExecutionLimits {
    max_pending: usize,
    max_per_update: usize,
    max_operations: u64,
}

const MAX_PENDING_WORLD_SCRIPTS: usize = 256;
const MAX_WORLD_SCRIPTS_PER_UPDATE: usize = 16;

impl WorldScriptExecutionLimits {
    /// Create validated per-queue limits for live-world script work.
    pub fn new(
        max_pending: usize,
        max_per_update: usize,
        max_operations: u64,
    ) -> Result<Self, String> {
        if max_pending == 0 || max_per_update == 0 || max_operations == 0 {
            return Err("world script execution limits must all be greater than zero".to_owned());
        }
        if max_pending > MAX_PENDING_WORLD_SCRIPTS {
            return Err(format!(
                "world script queue capacity cannot exceed {MAX_PENDING_WORLD_SCRIPTS}"
            ));
        }
        if max_per_update > MAX_WORLD_SCRIPTS_PER_UPDATE {
            return Err(format!(
                "world scripts per update cannot exceed {MAX_WORLD_SCRIPTS_PER_UPDATE}"
            ));
        }
        if max_per_update > max_pending {
            return Err(
                "world scripts per update cannot exceed the pending queue capacity".to_owned(),
            );
        }
        if max_operations > lunco_hooks_rhai::rhai_limits::MAX_OPERATIONS {
            return Err(format!(
                "world script operation limit cannot exceed the shared Rhai ceiling ({})",
                lunco_hooks_rhai::rhai_limits::MAX_OPERATIONS
            ));
        }
        Ok(Self {
            max_pending,
            max_per_update,
            max_operations,
        })
    }

    /// Bounded capacity of each world-script queue.
    pub const fn max_pending(self) -> usize {
        self.max_pending
    }

    /// Maximum requests evaluated from each queue during one application update.
    pub const fn max_per_update(self) -> usize {
        self.max_per_update
    }

    /// Maximum Rhai VM operations allowed in one world-bound invocation.
    pub const fn max_operations(self) -> u64 {
        self.max_operations
    }
}

impl Default for WorldScriptExecutionLimits {
    fn default() -> Self {
        Self {
            max_pending: 64,
            max_per_update: 1,
            max_operations: 100_000,
        }
    }
}

/// World-bound script requests waiting to run inside an exclusive drain where
/// `&mut World` is available. General `RunRhai` work stays in the REPL queue;
/// typed UI-tool requests use `ui_queue` so pointer and menu input runs in the
/// pre-simulation UI pass. A tool request keeps its [`TelemetryValue`] payload
/// typed until the Rhai backend constructs its native `Dynamic`.
/// `correlation_id` is present only for a transport request waiting for the
/// completed response. `execution` retains the caller context and capability
/// restrictions for the entire deferred invocation.
#[derive(Resource, Default)]
pub struct PendingWorldScripts {
    queue: Vec<PendingWorldScript>,
    ui_queue: Vec<PendingWorldScript>,
    awaited: Vec<AwaitedCommand>,
}

/// A tool call that answered with the pending result of a command it issued.
/// The call is finished with that command's own outcome.
struct AwaitedCommand {
    command: u64,
    id: u64,
    correlation_id: Option<u64>,
    /// What the hook printed before it returned.
    stdout: String,
}

impl PendingWorldScripts {
    fn ensure_capacity(queue_len: usize, limits: WorldScriptExecutionLimits) -> Result<(), String> {
        if queue_len >= limits.max_pending() {
            return Err(format!(
                "world script queue is full ({} pending requests)",
                limits.max_pending()
            ));
        }
        Ok(())
    }

    /// Append one request in command-admission order, rejecting overload at
    /// the command boundary instead of allowing the queue to grow without a
    /// bound.
    pub fn enqueue(
        &mut self,
        request: PendingWorldScript,
        limits: WorldScriptExecutionLimits,
    ) -> Result<(), String> {
        Self::ensure_capacity(self.queue.len(), limits)?;
        self.queue.push(request);
        Ok(())
    }

    /// Append a typed UI-tool invocation for the pre-simulation UI cycle.
    /// Keeping it in its own bounded queue prevents general REPL work from
    /// delaying pointer and menu input.
    pub fn enqueue_ui(
        &mut self,
        request: PendingWorldScript,
        limits: WorldScriptExecutionLimits,
    ) -> Result<(), String> {
        if !matches!(&request, PendingWorldScript::Tool { .. }) {
            return Err("UI interaction queue accepts typed tool calls only".to_owned());
        }
        Self::ensure_capacity(self.ui_queue.len(), limits)?;
        self.ui_queue.push(request);
        Ok(())
    }

    /// Whether the owner has work ready for a later application update.
    pub fn has_pending(&self) -> bool {
        !self.queue.is_empty()
    }

    /// Whether UI-tool work is waiting for the next pre-simulation input pass.
    pub fn has_ui_pending(&self) -> bool {
        !self.ui_queue.is_empty()
    }

    /// Whether a finished tool call still waits for the command it issued.
    pub fn has_awaited(&self) -> bool {
        !self.awaited.is_empty()
    }

    fn take_batch(&mut self, maximum: usize) -> Vec<PendingWorldScript> {
        let count = maximum.min(self.queue.len());
        self.queue.drain(..count).collect()
    }

    fn take_ui_batch(&mut self, maximum: usize) -> Vec<PendingWorldScript> {
        let count = maximum.min(self.ui_queue.len());
        self.ui_queue.drain(..count).collect()
    }

    fn take_matching(
        &mut self,
        mut matches: impl FnMut(&PendingWorldScript) -> bool,
    ) -> Vec<PendingWorldScript> {
        let mut retired = Vec::new();
        for queue in [&mut self.queue, &mut self.ui_queue] {
            for request in std::mem::take(queue) {
                if matches(&request) {
                    retired.push(request);
                } else {
                    queue.push(request);
                }
            }
        }
        retired
    }
}

/// Workspace admitted by a queued live-world snippet. The snapshot prevents
/// deferred code from acting on a replacement Twin or on a Twin opened after
/// an empty workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldScriptWorkspace {
    /// A host without workspace lifecycle ownership.
    Detached,
    /// The active Twin at admission, or the explicitly empty workspace.
    Mounted(Option<lunco_workspace::TwinId>),
}

impl WorldScriptWorkspace {
    pub fn capture(
        workspace: Option<&lunco_workspace::WorkspaceResource>,
        execution: WorldScriptExecution,
    ) -> Result<Self, String> {
        execution.validate_workspace(workspace)?;
        let admitted = match workspace {
            Some(workspace) => Self::Mounted(workspace.active_twin),
            None => Self::Detached,
        };
        admitted.validate(workspace)?;
        Ok(admitted)
    }

    fn validate(
        self,
        workspace: Option<&lunco_workspace::WorkspaceResource>,
    ) -> Result<(), String> {
        match self {
            Self::Detached => Ok(()),
            Self::Mounted(twin)
                if workspace.is_some_and(|workspace| {
                    workspace.active_twin == twin
                        && twin.is_none_or(|twin| workspace.twin(twin).is_some())
                }) =>
            {
                Ok(())
            }
            Self::Mounted(_) => {
                Err("queued Rhai snippet belongs to a replaced workspace Twin".to_owned())
            }
        }
    }
}

/// The registration scope and optional Twin flow admitted for one tool call.
/// An application tool gains a Twin target lifetime when its caller retains
/// that target or explicitly names a Twin-owned flow. A Twin registration always
/// supplies its own owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldToolOwner {
    scope: lunco_tools::ToolScope,
    twin: Option<lunco_workspace::TwinId>,
    lifetime: lunco_core::InteractionLifetime,
}

impl WorldToolOwner {
    pub fn capture(
        tools: &lunco_tools::ToolRegistry,
        tool: &str,
        hook: &str,
        requested_twin: Option<u64>,
        workspace: Option<&lunco_workspace::WorkspaceResource>,
        scene: Option<&lunco_core::SceneTransitionCoordinator>,
        binding: Option<&bridge_core::ToolHookBinding>,
    ) -> Result<Self, String> {
        let scope = tools.resolve_hook(tool, hook)?;
        let mut owner = Self::from_scope(scope, requested_twin, workspace)?;
        if let Some(binding) = binding {
            owner.bind_callback(binding, tool, hook, scene)?;
        }
        owner.validate_lifetime(scene)?;
        Ok(owner)
    }

    fn from_scope(
        scope: lunco_tools::ToolScope,
        requested_twin: Option<u64>,
        workspace: Option<&lunco_workspace::WorkspaceResource>,
    ) -> Result<Self, String> {
        let registered_twin = match &scope {
            lunco_tools::ToolScope::Twin(identity) => Some(
                identity
                    .parse::<u64>()
                    .ok()
                    .filter(|id| *id != 0)
                    .ok_or_else(|| format!("Rhai tool has invalid Twin owner '{identity}'"))?,
            ),
            _ => None,
        };
        if let (Some(registered), Some(requested)) = (registered_twin, requested_twin) {
            if registered != requested {
                return Err(format!(
                    "Rhai tool belongs to Twin {registered}, not requested Twin {requested}"
                ));
            }
        }
        let owner = Self {
            scope,
            lifetime: lunco_core::InteractionLifetime::Owner,
            twin: registered_twin
                .or(requested_twin)
                .map(lunco_workspace::TwinId::new),
        };
        owner.validate_twin(workspace)?;
        Ok(owner)
    }

    fn validate_twin(
        &self,
        workspace: Option<&lunco_workspace::WorkspaceResource>,
    ) -> Result<(), String> {
        if let Some(twin) = self.twin {
            validate_active_script_twin(twin, workspace)?;
        }
        Ok(())
    }

    fn validate(&self, tool: &str, world: &World) -> Result<(), String> {
        self.validate_twin(world.get_resource::<lunco_workspace::WorkspaceResource>())?;
        self.validate_scope(
            tool,
            world
                .get_resource::<lunco_tools::ToolRegistry>()
                .and_then(|tools| tools.active_scope(tool))
                .as_ref(),
        )?;
        self.validate_lifetime(world.get_resource::<lunco_core::SceneTransitionCoordinator>())
    }

    fn validate_lifetime(
        &self,
        scene: Option<&lunco_core::SceneTransitionCoordinator>,
    ) -> Result<(), String> {
        self.lifetime.validate(scene)
    }

    /// Pin the exact callback lease before placing work on the interaction
    /// queue. Its lifetime becomes the queued work's lifetime.
    pub fn bind_callback(
        &mut self,
        binding: &bridge_core::ToolHookBinding,
        tool: &str,
        hook: &str,
        scene: Option<&lunco_core::SceneTransitionCoordinator>,
    ) -> Result<(), String> {
        if binding.tool != tool
            || binding.hook != hook
            || binding.owner_twin_id != self.twin.map(|id| id.raw())
            || binding.tool_scope != self.scope
        {
            return Err("UI callback endpoint does not match its explicit binding".into());
        }
        binding.validate_lifetime(scene)?;
        self.lifetime = binding.lifetime;
        Ok(())
    }

    fn validate_scope(
        &self,
        tool: &str,
        current: Option<&lunco_tools::ToolScope>,
    ) -> Result<(), String> {
        if current != Some(&self.scope) {
            return Err(format!(
                "queued Rhai tool '{tool}' no longer belongs to {}",
                self.scope.identity()
            ));
        }
        Ok(())
    }
}

fn execution_flow_twin(
    context: lunco_core::RuntimeExecutionContext,
    requested: Option<u64>,
) -> Result<Option<u64>, String> {
    let caller = context.target_twin().map_err(|error| error.to_string())?;
    if context
        .route
        .is_some_and(|route| route.scope == lunco_core::RuntimeScope::Twin)
        && caller.is_none()
    {
        return Err("Twin Rhai call has no assigned owner identity".to_owned());
    }
    if let (Some(caller), Some(requested)) = (caller, requested) {
        if caller != requested {
            return Err(format!(
                "Twin Rhai caller {caller} cannot dispatch a flow owned by Twin {requested}"
            ));
        }
    }
    Ok(caller.or(requested))
}

fn validate_active_script_twin(
    twin: lunco_workspace::TwinId,
    workspace: Option<&lunco_workspace::WorkspaceResource>,
) -> Result<(), String> {
    if twin.raw() == 0
        || workspace.is_none_or(|workspace| {
            workspace.active_twin != Some(twin) || workspace.twin(twin).is_none()
        })
    {
        return Err(format!(
            "Rhai call Twin owner {} is no longer active",
            twin.raw()
        ));
    }
    Ok(())
}

/// Logical caller retained across deferred evaluation. Queue placement changes
/// scheduling, never the caller's phase, route, clock, actor or capabilities.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldScriptExecution {
    context: Option<lunco_core::RuntimeExecutionContext>,
    actor: u64,
    client_local: bool,
    authority: Option<lunco_command_contracts::SessionId>,
}

impl WorldScriptExecution {
    pub fn capture() -> Self {
        let context = bridge_core::execution_context();
        Self {
            context: context.route.map(|_| context),
            actor: bridge_core::current_self(),
            client_local: bridge_core::script_is_client_local(),
            authority: bridge_core::script_authority(),
        }
    }

    /// Command origin survives reflected dispatch even when no originating
    /// Rhai stack is live at admission. External work starts a host-owned cycle.
    pub fn for_command(
        origin: Option<lunco_core::CommandOrigin>,
        submitter: Option<lunco_command_contracts::SessionId>,
    ) -> Self {
        match origin {
            Some(lunco_core::CommandOrigin::Rhai {
                context,
                actor,
                authority,
                client_local,
            }) => Self {
                context: Some(context),
                actor: actor.map_or(0, |actor| actor.get()),
                authority,
                client_local,
            },
            _ => Self {
                authority: submitter,
                ..Self::default()
            },
        }
    }

    pub fn twin_owner(self, requested: Option<u64>) -> Result<Option<u64>, String> {
        self.context.map_or(Ok(requested), |context| {
            execution_flow_twin(context, requested)
        })
    }

    pub fn validate_workspace(
        self,
        workspace: Option<&lunco_workspace::WorkspaceResource>,
    ) -> Result<(), String> {
        if let Some(twin) = self.twin_owner(None)? {
            validate_active_script_twin(lunco_workspace::TwinId::new(twin), workspace)?;
        }
        Ok(())
    }

    fn scene_route(self) -> Option<lunco_core::RuntimeRoute> {
        self.context.and_then(|context| {
            context.route.filter(|route| {
                route.scope.owns_scene()
                    && (route.generation != 0
                        || route.cycle == lunco_core::RuntimeCycle::Simulation
                        || context.clock == lunco_core::RuntimeClock::Simulation)
            })
        })
    }

    pub fn validate_target(
        self,
        scene: Option<&lunco_core::SceneTransitionCoordinator>,
    ) -> Result<(), String> {
        if let Some(route) = self.scene_route() {
            let generation = (route.generation != 0).then_some(route.generation);
            if route.cycle == lunco_core::RuntimeCycle::Simulation
                || self
                    .context
                    .is_some_and(|context| context.clock == lunco_core::RuntimeClock::Simulation)
            {
                lunco_core::scene::validate_simulation_scene(generation, scene)?;
            } else {
                lunco_core::InteractionLifetime::Scene(generation).validate(scene)?;
            }
        }
        Ok(())
    }

    fn with_host_authority(authority: Option<lunco_command_contracts::SessionId>) -> Self {
        let mut execution = Self::capture();
        if execution.context.is_none() {
            execution.authority = authority;
        }
        execution
    }

    fn enter(
        self,
        world: &mut World,
        fallback: lunco_core::RuntimeExecutionContext,
    ) -> (bridge_core::WorldScope, bridge_core::ScriptEntityScope) {
        let mut context = self.context.unwrap_or(fallback);
        context.target_twin_id = context.target_twin_id.or(fallback.target_twin_id);
        let scope = bridge_core::WorldScope::enter(world, context);
        bridge_core::set_script_authority(self.authority);
        bridge_core::set_script_client_local(self.client_local);
        let actor = bridge_core::ScriptEntityScope::enter_caller(self.actor);
        (scope, actor)
    }
}

/// A queued world-bound script operation. Tool arguments remain native to the
/// shared telemetry value model until the Rhai adapter constructs its Dynamic.
pub enum PendingWorldScript {
    Code {
        id: u64,
        code: String,
        execution: WorldScriptExecution,
        correlation_id: Option<u64>,
        workspace: WorldScriptWorkspace,
    },
    Tool {
        id: u64,
        tool: String,
        hook: String,
        args: TelemetryValue,
        execution: WorldScriptExecution,
        correlation_id: Option<u64>,
        owner: WorldToolOwner,
    },
}

impl PendingWorldScript {
    fn request_ids(&self) -> (u64, Option<u64>) {
        match self {
            Self::Code {
                id, correlation_id, ..
            }
            | Self::Tool {
                id, correlation_id, ..
            } => (*id, *correlation_id),
        }
    }

    fn twin_owner(&self) -> Option<lunco_workspace::TwinId> {
        match self {
            Self::Code {
                workspace: WorldScriptWorkspace::Mounted(twin),
                ..
            } => *twin,
            Self::Code {
                workspace: WorldScriptWorkspace::Detached,
                ..
            } => None,
            Self::Tool { owner, .. } => owner.twin,
        }
    }
}

/// Complete deferred requests from a closed Twin without waiting for Rhai
/// readiness. Application-owned work remains queued under its own lifetime.
pub fn retire_twin_world_scripts(world: &mut World, twin: lunco_workspace::TwinId) {
    let retired = world
        .resource_mut::<PendingWorldScripts>()
        .take_matching(|request| request.twin_owner() == Some(twin));
    finish_retired_world_scripts(world, retired, format!("Twin {} closed", twin.raw()));
}

/// Retire tool work and nested Twin-route snippets at the scene boundary,
/// even while interpreter preparation prevents either queue from draining.
pub fn retire_scene_world_scripts(world: &mut World) {
    let retired =
        world
            .resource_mut::<PendingWorldScripts>()
            .take_matching(|request| match request {
                PendingWorldScript::Tool {
                    owner, execution, ..
                } => {
                    matches!(owner.lifetime, lunco_core::InteractionLifetime::Scene(_))
                        || execution.scene_route().is_some()
                }
                PendingWorldScript::Code { execution, .. } => execution.scene_route().is_some(),
            });
    finish_retired_world_scripts(world, retired, "scene transition started".into());
}

fn finish_retired_world_scripts(
    world: &mut World,
    retired: Vec<PendingWorldScript>,
    reason: String,
) {
    if !retired.is_empty() {
        warn!(
            "[rhai] retiring {} queued requests: {reason}",
            retired.len()
        );
    }
    for request in retired {
        let (id, correlation_id) = request.request_ids();
        lunco_api::executor::finish_command_result(
            world,
            (id != 0).then_some(id),
            correlation_id,
            Err(format!("queued Rhai request was retired because {reason}")),
            lunco_api_core::ApiErrorCode::CommandRejected,
        );
    }
}

std::thread_local! {
    static WORLD_RHAI_PRINT_CAPTURE: std::cell::RefCell<Option<std::sync::Arc<std::sync::Mutex<String>>>> = const {
        std::cell::RefCell::new(None)
    };
}

/// Restore the thread's previous one-shot stdout destination after evaluation.
struct OneShotRhaiPrintCapture {
    previous: Option<std::sync::Arc<std::sync::Mutex<String>>>,
}

impl OneShotRhaiPrintCapture {
    /// Route `print(...)` from the shared runtime engine into one command result.
    fn enter(output: std::sync::Arc<std::sync::Mutex<String>>) -> Self {
        let previous = WORLD_RHAI_PRINT_CAPTURE.with(|capture| capture.replace(Some(output)));
        Self { previous }
    }
}

impl Drop for OneShotRhaiPrintCapture {
    fn drop(&mut self) {
        let previous = self.previous.take();
        WORLD_RHAI_PRINT_CAPTURE.with(|capture| {
            capture.replace(previous);
        });
    }
}

/// Keep scenario prints on the normal log path and scope REPL output per thread.
fn route_world_rhai_print(message: &str) {
    let output = WORLD_RHAI_PRINT_CAPTURE.with(|capture| capture.borrow().clone());
    if let Some(output) = output {
        if let Ok(mut output) = output.lock() {
            output.push_str(message);
            output.push('\n');
        }
    } else {
        info!("[rhai] {message}");
    }
}

/// Obtain the prepared application engine, refreshing its tool modules once
/// when their registry generation changes. `None` means authored startup
/// preparation is still in flight, so queued work must remain pending.
fn world_script_engine(world: &mut World) -> Result<Option<std::sync::Arc<Engine>>, String> {
    let Some((ready, error)) = world
        .get_resource::<RhaiRuntimeStatus>()
        .map(|status| (status.ready, status.error.clone()))
    else {
        return Err("Rhai runtime status is not installed".to_owned());
    };
    if !ready {
        return match error {
            Some(error) => Err(format!("Rhai runtime preparation failed: {error}")),
            None => Ok(None),
        };
    }

    let limits = world
        .get_resource::<WorldScriptExecutionLimits>()
        .copied()
        .ok_or_else(|| "world-bound Rhai execution limits are unavailable".to_owned())?;
    let Some(mut driver) =
        world.get_resource_mut::<lunco_scripting::scenario::ScenarioDriver<RhaiScenarioRuntime>>()
    else {
        return Err("Rhai scenario runtime is not installed".to_owned());
    };
    driver.runtime.maintain();
    if !driver.runtime.prelude_ready {
        return Err("Rhai runtime is ready without an installed prelude".to_owned());
    }
    if driver.runtime.tool_gen != driver.runtime.tools.generation() {
        return Ok(None);
    }
    driver
        .runtime
        .set_one_shot_operation_limit(limits.max_operations())?;
    Ok(Some(driver.runtime.one_shot_engine.clone()))
}

/// Exclusive system: run one bounded FIFO batch against the live World, record
/// each result, and leave later requests queued for the next REPL update.
pub fn drain_world_scripts(world: &mut World) {
    drain_world_script_queue(world, false);
}

/// Exclusive system: run one bounded FIFO batch of UI tools before fixed
/// simulation work, so pointer and menu input is handled on the UI thread
/// without waiting behind physics or general REPL requests.
pub fn drain_ui_world_scripts(world: &mut World) {
    settle_awaited_commands(world);
    drain_world_script_queue(world, true);
}

/// Finish the tool calls whose issued command has reached its outcome.
fn settle_awaited_commands(world: &mut World) {
    let mut awaited = std::mem::take(&mut world.resource_mut::<PendingWorldScripts>().awaited);
    awaited.retain(|call| {
        let outcome = world
            .resource::<lunco_core::CommandResults>()
            .get(call.command);
        if matches!(outcome, Some(lunco_core::CommandOutcome::Pending)) {
            return true;
        }
        let answer = lunco_api::executor::command_result_value(call.command, outcome);
        let answer = bridge_core::build_from_value(&RhaiBuilder, answer);
        let result = match ToolAnswer::of(&answer) {
            ToolAnswer::Refused(error) => Err(error),
            ToolAnswer::Done | ToolAnswer::Awaits(_) => Ok(format!("{}{answer}", call.stdout)),
        };
        finish_world_script(world, call.id, call.correlation_id, result);
        false
    });
    let newer = &mut world.resource_mut::<PendingWorldScripts>().awaited;
    awaited.append(newer);
    *newer = awaited;
}

/// Record the terminal result of one queued request.
/// `id == 0` means an in-process trigger with no internal result key.
fn finish_world_script(
    world: &mut World,
    id: u64,
    correlation_id: Option<u64>,
    result: Result<String, String>,
) {
    let result = result.map(|stdout| {
        lunco_api::executor::ack_with_string_field(
            lunco_command_contracts::OpId::new(),
            "stdout",
            stdout,
        )
    });
    lunco_api::executor::finish_command_result(
        world,
        (id != 0).then_some(id),
        correlation_id,
        result,
        lunco_api_core::ApiErrorCode::InternalError,
    );
}

/// What a tool hook's return value says about the work it started. A hook that
/// returns a `cmd()` result, or a map of that shape, answers with it.
enum ToolAnswer {
    Done,
    /// `ok: false`: the reason.
    Refused(String),
    /// `status: "pending"`: the command that decides the answer.
    Awaits(u64),
}

impl ToolAnswer {
    fn of(value: &Dynamic) -> Self {
        let Some(map) = value.read_lock::<Map>() else {
            return Self::Done;
        };
        let field = |name: &str| map.get(name);
        if field("ok").and_then(|ok| ok.as_bool().ok()) == Some(false) {
            let reason = field("error").filter(|error| !error.is_unit());
            return Self::Refused(match reason {
                Some(reason) => reason.to_string(),
                None => format!("the tool refused the request: {value}"),
            });
        }
        let pending = field("status").is_some_and(|status| status.to_string() == "pending");
        match field("id").and_then(|id| unsigned_id(id, "tool result").ok()) {
            Some(command) if pending => Self::Awaits(command),
            _ => Self::Done,
        }
    }
}

fn drain_world_script_queue(world: &mut World, ui: bool) {
    let engine = match world_script_engine(world) {
        Ok(Some(engine)) => Ok(engine),
        Ok(None) => return,
        Err(error) => Err(error),
    };
    let limits = *world.resource::<WorldScriptExecutionLimits>();
    let pending = if ui {
        world
            .resource_mut::<PendingWorldScripts>()
            .take_ui_batch(limits.max_per_update())
    } else {
        world
            .resource_mut::<PendingWorldScripts>()
            .take_batch(limits.max_per_update())
    };
    if pending.is_empty() {
        return;
    }
    let wall_secs = world
        .get_resource::<Time<Real>>()
        .map(|time| time.elapsed_secs_f64());
    for request in pending {
        let workspace = world.get_resource::<lunco_workspace::WorkspaceResource>();
        let ownership = match &request {
            PendingWorldScript::Code {
                workspace: admitted,
                execution,
                ..
            } => admitted.validate(workspace).and_then(|_| {
                execution
                    .validate_target(world.get_resource::<lunco_core::SceneTransitionCoordinator>())
            }),
            PendingWorldScript::Tool { tool, owner, .. } => owner.validate(tool, world),
        };
        if let Err(error) = ownership {
            warn!("[rhai] {error}");
            let (id, correlation_id) = request.request_ids();
            lunco_api::executor::finish_command_result(
                world,
                (id != 0).then_some(id),
                correlation_id,
                Err(error),
                lunco_api_core::ApiErrorCode::CommandRejected,
            );
            continue;
        }
        if !ui && let Some(wall_secs) = wall_secs {
            if let Some(mut cadence) =
                world.get_resource_mut::<lunco_core_runtime::ApplicationCadence>()
            {
                cadence.observe_repl_at(wall_secs);
            }
        }
        let (id, correlation_id, result) = match request {
            PendingWorldScript::Code {
                id,
                code,
                correlation_id,
                workspace: _,
                execution,
            } => {
                let result = match &engine {
                    Ok(engine) => eval_with_engine(world, engine, &code, execution),
                    Err(error) => Err(error.clone()),
                };
                (id, correlation_id, result)
            }
            PendingWorldScript::Tool {
                id,
                tool,
                hook,
                args,
                correlation_id,
                owner,
                execution,
            } => {
                let result = match &engine {
                    Ok(engine) => {
                        let _span = bevy::log::info_span!(
                            "world_script_tool_eval",
                            ui,
                            tool = %tool,
                            hook = %hook,
                        )
                        .entered();
                        eval_tool_with_engine(
                            world,
                            engine,
                            &tool,
                            &hook,
                            &args,
                            execution,
                            if ui {
                                lunco_core::RuntimeCycle::Ui
                            } else {
                                lunco_core::RuntimeCycle::Repl
                            },
                            &owner,
                        )
                    }
                    Err(error) => Err(error.clone()),
                };
                let result = match result {
                    Ok((stdout, answer)) => match ToolAnswer::of(&answer) {
                        ToolAnswer::Done => Ok(with_answer(stdout, &answer)),
                        ToolAnswer::Refused(error) => Err(error),
                        ToolAnswer::Awaits(command) => {
                            let awaited = &mut world.resource_mut::<PendingWorldScripts>().awaited;
                            awaited.push(AwaitedCommand {
                                command,
                                id,
                                correlation_id,
                                stdout,
                            });
                            continue;
                        }
                    },
                    Err(error) => Err(error),
                };
                (id, correlation_id, result)
            }
        };
        finish_world_script(world, id, correlation_id, result);
    }
}

/// Printed output followed by the value an evaluation returned, if any.
fn with_answer(mut stdout: String, answer: &Dynamic) -> String {
    if !answer.is_unit() {
        stdout.push_str(&answer.to_string());
    }
    stdout
}

/// Evaluate `code` against `world`, capturing `print(...)` as stdout. The
/// World is in scope (via [`WorldScope`]) for the whole evaluation, so the
/// bridge verbs work. Returns captured output (plus the final expression's
/// value if non-unit), or the error message. Runs host-trusted (no `cmd()`
/// authority gate) — see [`eval_with_world_as`] to bind a submitting session.
pub fn eval_with_world(world: &mut World, code: &str) -> Result<String, String> {
    eval_with_world_as(world, code, None)
}

/// As [`eval_with_world`], but the snippet's `cmd()` calls are authorized against
/// `authority` (the submitting session) per design §3.4. `None` = host-trusted
/// (ungated), matching the open-by-default substrate.
pub fn eval_with_world_as(
    world: &mut World,
    code: &str,
    authority: Option<lunco_command_contracts::SessionId>,
) -> Result<String, String> {
    let engine = world_script_engine(world)?
        .ok_or_else(|| "Rhai runtime preparation is still in progress".to_owned())?;
    eval_with_engine(
        world,
        &engine,
        code,
        WorldScriptExecution::with_host_authority(authority),
    )
}

/// Evaluate against the prepared bounded engine without rebuilding its
/// resolver, modules, or authored prelude for each one-shot request.
fn eval_with_engine(
    world: &mut World,
    engine: &Engine,
    code: &str,
    execution: WorldScriptExecution,
) -> Result<String, String> {
    use std::sync::{Arc, Mutex};

    let out = Arc::new(Mutex::new(String::new()));
    let _print_capture = OneShotRhaiPrintCapture::enter(out.clone());

    let context = application_execution_context(
        world,
        lunco_core::RuntimeCycle::Repl,
        lunco_core::RuntimePhase::Evaluation,
    );
    let (_scope, _actor) = execution.enter(world, context);
    let result = engine.eval::<Dynamic>(code).map_err(|e| e.to_string())?;

    let captured = out
        .lock()
        .map_err(|_| "print buffer poisoned".to_string())?
        .clone();
    Ok(with_answer(captured, &result))
}

/// Invoke a registered one-argument tool hook with a native Rhai value.
///
/// The namespace is the only part interpolated into a tiny dispatch expression;
/// the context is bound in the Rhai scope as a [`Dynamic`]. This keeps authored
/// interaction data out of source strings and avoids a Rust → JSON → Rhai
/// round-trip. `TelemetryValue` is the language-neutral value contract shared
/// with the rest of the scripting bridge.
pub fn eval_tool_with_world_as(
    world: &mut World,
    tool: &str,
    hook: &str,
    args: &TelemetryValue,
    authority: Option<lunco_command_contracts::SessionId>,
) -> Result<String, String> {
    let execution = WorldScriptExecution::with_host_authority(authority);
    let owner = WorldToolOwner::capture(
        world
            .get_resource::<lunco_tools::ToolRegistry>()
            .ok_or("tool registry is unavailable")?,
        tool,
        hook,
        execution.twin_owner(None)?,
        world.get_resource::<lunco_workspace::WorkspaceResource>(),
        world.get_resource::<lunco_core::SceneTransitionCoordinator>(),
        None,
    )?;
    let engine = world_script_engine(world)?
        .ok_or_else(|| "Rhai runtime preparation is still in progress".to_owned())?;
    eval_tool_with_engine(
        world,
        &engine,
        tool,
        hook,
        args,
        execution,
        lunco_core::RuntimeCycle::Repl,
        &owner,
    )
    .map(|(stdout, answer)| with_answer(stdout, &answer))
}

/// Invoke a typed tool hook against the warmed engine used by scenario scripts.
/// Returns what the hook printed and its return value.
fn eval_tool_with_engine(
    world: &mut World,
    engine: &Engine,
    tool: &str,
    hook: &str,
    args: &TelemetryValue,
    execution: WorldScriptExecution,
    cycle: lunco_core::RuntimeCycle,
    owner: &WorldToolOwner,
) -> Result<(String, Dynamic), String> {
    world
        .get_resource::<lunco_tools::ToolRegistry>()
        .ok_or("tool registry is unavailable")?
        .resolve_hook(tool, hook)?;
    owner.validate(tool, world)?;
    execution.validate_target(world.get_resource::<lunco_core::SceneTransitionCoordinator>())?;

    use std::sync::{Arc, Mutex};
    let out = Arc::new(Mutex::new(String::new()));
    let _print_capture = OneShotRhaiPrintCapture::enter(out.clone());

    let mut context =
        application_execution_context(world, cycle, lunco_core::RuntimePhase::Evaluation);
    context.target_twin_id = owner.twin.map(|twin| twin.raw());
    if let lunco_tools::ToolScope::Twin(_) = &owner.scope {
        let twin = owner.twin.ok_or("Twin tool has no admitted owner")?;
        let generation = match owner.lifetime {
            lunco_core::InteractionLifetime::Scene(generation) => generation.unwrap_or(0),
            lunco_core::InteractionLifetime::Owner => 0,
        };
        context.route = Some(lunco_core::RuntimeRoute::twin_owned(
            cycle,
            generation,
            twin.raw(),
        ));
    }
    let (_scope, _actor) = execution.enter(world, context);
    let mut scope = rhai::Scope::new();
    scope.push_dynamic(
        "__scene_tool_context",
        bridge_core::telemetry_value(&RhaiBuilder, args),
    );
    let dispatch = format!("{tool}::{hook}(__scene_tool_context)");
    let result = engine
        .eval_with_scope::<Dynamic>(&mut scope, &dispatch)
        .map_err(|error| error.to_string())?;

    let captured = out
        .lock()
        .map_err(|_| "print buffer poisoned".to_string())?
        .clone();
    Ok((captured, result))
}

fn application_execution_context(
    world: &World,
    cycle: lunco_core::RuntimeCycle,
    phase: lunco_core::RuntimePhase,
) -> lunco_core::RuntimeExecutionContext {
    if cycle == lunco_core::RuntimeCycle::Ui {
        let time = world.get_resource::<Time<Real>>();
        return lunco_core::RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(lunco_core::RuntimeRoute::application(cycle)),
            phase,
            clock: if time.is_some() {
                lunco_core::RuntimeClock::Application
            } else {
                lunco_core::RuntimeClock::None
            },
            time_seconds: time.map(|time| time.elapsed_secs_f64()),
            delta_seconds: time.map(|time| time.delta_secs_f64()),
            sequence: None,
            producer: None,
        };
    }

    let clock = world
        .get_resource::<lunco_core_runtime::ApplicationCadence>()
        .map(|cadence| match cycle {
            lunco_core::RuntimeCycle::Command => cadence.command,
            _ => cadence.repl,
        });
    lunco_core::RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(lunco_core::RuntimeRoute::application(cycle)),
        phase,
        clock: lunco_core::RuntimeClock::Application,
        time_seconds: clock.map(|value| value.elapsed_secs),
        delta_seconds: clock.and_then(|value| value.interval_secs),
        sequence: clock.map(|value| value.sequence),
        producer: None,
    }
}

#[cfg(test)]
mod tests {
    //! Test the generic Rhai bridge and compiler mechanics. Authored scripts are
    //! validated by the production `scripting_asset_contracts` scene so adding
    //! or editing a `.rhai` file does not require rebuilding this crate.

    use super::{
        PendingWorldScript, PendingWorldScripts, RhaiContentClosureError, RhaiSourceRole,
        WorldScriptExecutionLimits, build_rhai_content_closure,
    };
    use bevy::math::DVec3;
    use lunco_core::{
        RuntimeClock, RuntimeCycle, RuntimeExecutionContext, RuntimePhase, RuntimeRoute,
    };
    use lunco_scripting::scenario::{CompileOutcome, CompilePreparation, ScenarioRuntime};
    use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

    #[test]
    fn source_closure_commit_waits_for_publication_and_rejects_cycles_atomically() {
        use crate::source_asset::{RhaiSource, RhaiSourceLoader};
        use bevy::asset::{
            AssetApp, AssetPlugin, AssetServer, Assets,
            io::{
                AssetSourceBuilder, AssetSourceId,
                memory::{Dir, MemoryAssetReader},
            },
        };
        use bevy::prelude::{App, MinimalPlugins};
        use std::{
            path::Path,
            time::{Duration, Instant},
        };

        let files = Dir::default();
        files.insert_asset_text(
            Path::new("root.rhai"),
            "import \"a.rhai\" as a; import \"z.rhai\" as z;",
        );
        files.insert_asset_text(Path::new("a.rhai"), "fn value() { 1 }");
        files.insert_asset_text(Path::new("z.rhai"), "fn value() { 2 }");
        files.insert_asset_text(
            Path::new("broken.rhai"),
            "import \"lunco://gone.rhai\" as gone;",
        );
        let mut app = App::new();
        app.register_asset_source(
            AssetSourceId::Name(lunco_assets_core::LUNCO_SCHEME.into()),
            AssetSourceBuilder::new(move || {
                Box::new(MemoryAssetReader {
                    root: files.clone(),
                })
            }),
        );
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<RhaiSource>()
            .init_asset_loader::<RhaiSourceLoader>();
        app.finish();
        app.cleanup();
        let server = app.world().resource::<AssetServer>().clone();
        let root = server.load::<RhaiSource>("lunco://root.rhai");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            app.update();
            let assets = app.world().resource::<Assets<RhaiSource>>();
            if server.is_loaded_with_dependencies(&root) && assets.len() == 3 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "native in-memory source loading timed out: {:?}; assets {}",
                server.get_load_states(root.id()),
                assets.len()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut runtime = super::RhaiScenarioRuntime::new(lunco_tools::ToolRegistry::default());
        let mut assets = app.world_mut().resource_mut::<Assets<RhaiSource>>();
        // Native load state can lead main-world publication. Remove values
        // without advancing the asset schedule to reproduce that boundary.
        let root_source = assets.remove(root.id()).unwrap();
        assert!(
            !runtime
                .try_commit_asset_dependency_closure(&root, &assets, &server)
                .unwrap()
        );
        assets.insert(root.id(), root_source.clone()).unwrap();
        let missing = root_source
            .dependencies
            .iter()
            .find(|handle| server.get_path(handle.id()).unwrap().path() == Path::new("z.rhai"))
            .unwrap();
        let missing_source = assets.remove(missing.id()).unwrap();
        assert!(server.is_loaded_with_dependencies(&root));
        assert!(
            !runtime
                .try_commit_asset_dependency_closure(&root, &assets, &server)
                .unwrap()
        );
        assert!(
            runtime.sources.is_empty(),
            "an earlier sibling must not publish a partial closure"
        );
        assert!(
            runtime
                .prepared_modules
                .get("lunco://a.rhai", "fn value() { 1 }")
                .is_none()
        );
        assets.insert(missing.id(), missing_source).unwrap();
        // A malformed graph is terminal, and must also leave registries intact.
        assets
            .get_mut(missing.id())
            .unwrap()
            .dependencies
            .push(root.clone());
        let error = runtime
            .try_commit_asset_dependency_closure(&root, &assets, &server)
            .unwrap_err();
        assert!(error.contains("dependency cycle"), "{error}");
        assert!(runtime.sources.is_empty());
        assets.get_mut(missing.id()).unwrap().dependencies.clear();
        assert!(
            runtime
                .try_commit_asset_dependency_closure(&root, &assets, &server)
                .unwrap()
        );
        assert_eq!(runtime.sources.len(), 3);
        assert!(
            runtime
                .prepared_modules
                .get("lunco://a.rhai", "fn value() { 1 }")
                .is_some()
        );
        assert!(
            runtime
                .prepared_modules
                .get("lunco://z.rhai", "fn value() { 2 }")
                .is_some()
        );

        // A missing import fails the program that needs it, by name.
        let broken = server.load::<RhaiSource>("lunco://broken.rhai");
        let error = loop {
            app.update();
            let assets = app.world().resource::<Assets<RhaiSource>>();
            match runtime.try_commit_asset_dependency_closure(&broken, assets, &server) {
                Ok(committed) => assert!(!committed),
                Err(error) => break error,
            }
            assert!(Instant::now() < deadline, "the missing import never failed");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(error.contains("`lunco://gone.rhai`"), "{error}");
    }

    #[test]
    fn scenario_state_introspection_preserves_unsigned_api_ids() {
        let id = u64::MAX;
        let state = rhai::Dynamic::from(id);
        let value = super::dynamic_to_value(&lunco_scripting_bridge_core::ApiValueBuilder, &state)
            .expect("unsigned scenario ids are part of the typed introspection value");
        assert_eq!(value, lunco_api_core::api_value_from_u64(id));
    }

    #[test]
    fn scenario_state_introspection_describes_callable_tree_leaves() {
        let function = rhai::FnPtr::new("route_fixture_ready").expect("valid Rhai function name");
        let state = rhai::Dynamic::from(function);
        let value = super::dynamic_to_value(&lunco_scripting_bridge_core::ApiValueBuilder, &state)
            .expect("callable task leaves are inspectable through the typed value contract");
        assert_eq!(
            value,
            lunco_hooks::HookValue::map([
                ("kind", lunco_hooks::HookValue::str("function")),
                ("name", lunco_hooks::HookValue::str("route_fixture_ready")),
                ("anonymous", lunco_hooks::HookValue::Bool(false)),
                ("curried_argument_count", lunco_hooks::HookValue::UInt(0)),
            ])
        );
    }

    #[test]
    fn rhai_content_closure_addresses_exact_root_imports_and_prelude_in_stable_order() {
        use lunco_scripting_rhai_core::module_resolver::AssetModuleDependency;

        let dependencies = vec![
            AssetModuleDependency {
                id: "asset://z-module".to_owned(),
                source: Some("fn z() { 1 }".to_owned()),
            },
            AssetModuleDependency {
                id: "asset://a-module".to_owned(),
                source: Some("fn a() { 2 }".to_owned()),
            },
        ];
        let prelude = vec![(
            "twin://mission/prelude.rhai".to_owned(),
            "import \"shared\" as shared; fn answer() { shared::value() }".to_owned(),
        )];
        let source_map = std::collections::BTreeMap::from([
            (
                "twin://mission/nested.rhai".to_owned(),
                "fn value() { 3 }".to_owned(),
            ),
            (
                "twin://mission/shared.rhai".to_owned(),
                "import \"nested\" as nested; fn value() { nested::value() }".to_owned(),
            ),
        ]);
        let (dependencies, dependency_error) =
            super::collect_rhai_source_dependencies(&dependencies, &prelude, &source_map);
        assert!(dependency_error.is_none());

        let closure = build_rhai_content_closure(
            "fn on_start() {}",
            Some("asset://scenario"),
            &dependencies,
            &prelude,
        )
        .expect("complete scenario inputs must have a content closure");

        assert_eq!(
            closure
                .sources
                .iter()
                .map(|source| (source.role, source.source_id.as_str()))
                .collect::<Vec<_>>(),
            [
                (RhaiSourceRole::ScenarioRoot, "asset://scenario"),
                (RhaiSourceRole::ImportedModule, "asset://a-module"),
                (RhaiSourceRole::ImportedModule, "asset://z-module"),
                (RhaiSourceRole::ImportedModule, "twin://mission/nested.rhai"),
                (RhaiSourceRole::ImportedModule, "twin://mission/shared.rhai"),
                (RhaiSourceRole::Prelude, "twin://mission/prelude.rhai"),
            ]
        );
        assert_eq!(
            closure.sources[0].cid,
            lunco_hash::content::cid(b"fn on_start() {}")
        );
        assert_eq!(
            closure.sources[1].cid,
            lunco_hash::content::cid(b"fn a() { 2 }")
        );
        assert_eq!(
            closure.sources[3].cid,
            lunco_hash::content::cid(b"fn value() { 3 }")
        );
        assert_eq!(
            closure.sources[4].cid,
            lunco_hash::content::cid(
                b"import \"nested\" as nested; fn value() { nested::value() }"
            )
        );

        let changed = build_rhai_content_closure(
            "fn on_start() { 1 }",
            Some("asset://scenario"),
            &dependencies,
            &prelude,
        )
        .expect("changed source remains addressable");
        assert_ne!(closure.sources[0].cid, changed.sources[0].cid);
    }

    #[test]
    fn rhai_content_closure_rejects_incomplete_or_ambiguous_inputs() {
        use lunco_scripting_rhai_core::module_resolver::AssetModuleDependency;

        let missing_source = [AssetModuleDependency {
            id: "tool://dynamic".to_owned(),
            source: None,
        }];
        assert_eq!(
            build_rhai_content_closure("1", None, &missing_source, &[]),
            Err(RhaiContentClosureError::MissingDependencySource {
                source_id: "tool://dynamic".to_owned(),
            })
        );

        let duplicate_prelude = vec![
            ("asset://same".to_owned(), "fn a() {}".to_owned()),
            ("asset://same".to_owned(), "fn b() {}".to_owned()),
        ];
        assert_eq!(
            build_rhai_content_closure("1", None, &[], &duplicate_prelude),
            Err(RhaiContentClosureError::DuplicateSourceId {
                role: RhaiSourceRole::Prelude,
                source_id: "asset://same".to_owned(),
            })
        );
        assert_eq!(
            build_rhai_content_closure("1", Some(""), &[], &[]),
            Err(RhaiContentClosureError::EmptySourceId {
                role: RhaiSourceRole::ScenarioRoot,
            })
        );

        let malformed_prelude = [(
            "twin://mission/prelude.rhai".to_owned(),
            "import".to_owned(),
        )];
        let (_, error) = super::collect_rhai_source_dependencies(
            &[],
            &malformed_prelude,
            &std::collections::BTreeMap::new(),
        );
        assert!(matches!(
            error,
            Some(RhaiContentClosureError::ImportDiscoveryFailed { .. })
        ));
    }

    #[test]
    fn one_shot_eval_reuses_prepared_runtime_engine_and_captures_print() {
        let tools = lunco_tools::ToolRegistry::default();
        let tool_name = "one_shot_cached_runtime_probe";
        crate::tool_libs::register_tool_library(
            &tools,
            tool_name,
            "fn on_test(context) { print(context); context + \"!\" }",
        );
        let mut runtime = super::RhaiScenarioRuntime::new(tools.clone());
        let prelude_ast = runtime
            .engine
            .compile("fn cached_answer() { 40 + 2 }")
            .expect("inline prelude must compile");
        runtime
            .install_prepared_prelude(
                vec![(
                    "inline-test-prelude.rhai".to_owned(),
                    "fn cached_answer() { 40 + 2 }".to_owned(),
                )],
                vec![prelude_ast],
            )
            .expect("inline prelude must install");
        let prepared_engine = runtime.one_shot_engine.clone();

        let mut world = bevy::prelude::World::new();
        world.insert_resource(tools.clone());
        world.insert_resource(lunco_scripting::scenario::ScenarioDriver::with_runtime(
            runtime,
        ));
        world.insert_resource(super::RhaiRuntimeStatus {
            ready: true,
            error: None,
        });
        world.insert_resource(WorldScriptExecutionLimits::default());

        let stdout =
            super::eval_with_world_as(&mut world, "print(\"cached\"); cached_answer()", None)
                .expect("one-shot evaluation must use the prepared runtime engine");
        let tool_stdout = super::eval_tool_with_world_as(
            &mut world,
            tool_name,
            "on_test",
            &TelemetryValue::String("world".to_owned()),
            None,
        )
        .expect("tool hooks must use the same prepared runtime engine");

        assert_eq!(stdout, "cached\n42");
        assert_eq!(tool_stdout, "world\nworld!");
        let driver = world
            .resource::<lunco_scripting::scenario::ScenarioDriver<super::RhaiScenarioRuntime>>();
        assert!(std::sync::Arc::ptr_eq(
            &prepared_engine,
            &driver.runtime.one_shot_engine,
        ));
        assert_eq!(prepared_engine.max_operations(), 100_000);
    }

    #[test]
    fn deferred_execution_preserves_logical_context_and_capabilities() {
        use super::{World, WorldScriptExecution, bridge_core};
        let mut world = World::new();
        let context = lunco_core::RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(lunco_core::RuntimeRoute::twin_owned(
                lunco_core::RuntimeCycle::Lifecycle,
                4,
                7,
            )),
            phase: lunco_core::RuntimePhase::Stop,
            clock: lunco_core::RuntimeClock::None,
            time_seconds: None,
            delta_seconds: None,
            sequence: Some(23),
            producer: None,
        };
        let execution = {
            let _scope = bridge_core::WorldScope::enter(&mut world, context);
            let _actor = bridge_core::ScriptEntityScope::enter(91);
            bridge_core::set_script_client_local(true);
            bridge_core::set_script_authority(Some(lunco_command_contracts::SessionId(8)));
            assert_eq!(
                WorldScriptExecution::capture().authority,
                Some(lunco_command_contracts::SessionId(8))
            );
            let captured = WorldScriptExecution::capture();
            (
                captured,
                lunco_core::CommandOrigin::Rhai {
                    context,
                    actor: Some(lunco_core::GlobalEntityId::from_raw(91)),
                    authority: captured.authority,
                    client_local: captured.client_local,
                },
            )
        };
        let (captured, origin) = execution;
        let execution = WorldScriptExecution::for_command(Some(origin), None);
        assert_eq!(execution, captured);
        assert_eq!(execution.twin_owner(None).unwrap(), Some(7));
        assert!(execution.twin_owner(Some(8)).is_err());
        assert!(
            execution.validate_target(None).is_err(),
            "nested scene work cannot acquire a replacement scene"
        );
        let fallback = super::application_execution_context(
            &world,
            lunco_core::RuntimeCycle::Ui,
            lunco_core::RuntimePhase::Evaluation,
        );
        {
            let (_scope, _actor) = execution.enter(&mut world, fallback);
            assert_eq!(bridge_core::execution_context(), context);
            assert_eq!(bridge_core::current_self(), 91);
            assert!(bridge_core::script_is_client_local());
            assert_eq!(
                bridge_core::script_authority(),
                Some(lunco_command_contracts::SessionId(8))
            );
            {
                let _nested = bridge_core::WorldScope::enter(&mut world, fallback);
                assert_eq!(bridge_core::current_self(), 0);
            }
            assert_eq!(bridge_core::execution_context(), context);
            assert_eq!(bridge_core::current_self(), 91);
            assert!(bridge_core::script_is_client_local());
        }
        assert_eq!(
            bridge_core::execution_context(),
            lunco_core::RuntimeExecutionContext::unclassified()
        );
        assert_eq!(bridge_core::current_self(), 0);
        assert!(!bridge_core::script_is_client_local());
    }

    #[test]
    fn one_shot_queue_waits_for_authored_runtime_preparation() {
        let mut world = bevy::prelude::World::new();
        world.insert_resource(super::RhaiRuntimeStatus::default());
        world.insert_resource(super::PendingWorldScripts {
            queue: vec![super::PendingWorldScript::Code {
                id: 0,
                code: "1 + 1".to_owned(),
                execution: super::WorldScriptExecution::default(),
                correlation_id: None,
                workspace: super::WorldScriptWorkspace::Detached,
            }],
            ..Default::default()
        });
        world.insert_resource(WorldScriptExecutionLimits::default());

        super::drain_world_scripts(&mut world);

        assert_eq!(
            world.resource::<super::PendingWorldScripts>().queue.len(),
            1,
            "requests must remain queued until the authored prelude is ready"
        );
    }

    #[test]
    fn world_script_queue_is_bounded_and_drains_in_fifo_batches() {
        let limits = WorldScriptExecutionLimits::new(2, 1, 7).expect("valid limits");
        let mut pending = PendingWorldScripts::default();
        let enqueue = |pending: &mut PendingWorldScripts, id| {
            pending.enqueue(
                PendingWorldScript::Code {
                    id,
                    code: format!("print({id});"),
                    execution: super::WorldScriptExecution::default(),
                    correlation_id: None,
                    workspace: super::WorldScriptWorkspace::Detached,
                },
                limits,
            )
        };

        enqueue(&mut pending, 1).expect("first request admitted");
        enqueue(&mut pending, 2).expect("second request admitted");
        let overflow = enqueue(&mut pending, 3).expect_err("full queue rejects new work");
        assert!(overflow.contains("queue is full"));

        let first = pending.take_batch(limits.max_per_update());
        assert!(matches!(
            first.as_slice(),
            [PendingWorldScript::Code { id: 1, .. }]
        ));
        assert!(pending.has_pending());

        let second = pending.take_batch(limits.max_per_update());
        assert!(matches!(
            second.as_slice(),
            [PendingWorldScript::Code { id: 2, .. }]
        ));
        assert!(!pending.has_pending());
    }

    #[test]
    fn world_script_execution_limits_reject_unbounded_or_inconsistent_values() {
        assert!(WorldScriptExecutionLimits::new(0, 1, 1).is_err());
        assert!(WorldScriptExecutionLimits::new(4, 0, 1).is_err());
        assert!(WorldScriptExecutionLimits::new(4, 1, 0).is_err());
        assert!(WorldScriptExecutionLimits::new(1, 2, 1).is_err());
        assert!(WorldScriptExecutionLimits::new(257, 1, 1).is_err());
        assert!(WorldScriptExecutionLimits::new(64, 17, 1).is_err());
        assert!(WorldScriptExecutionLimits::new(64, 1, 1_000_001).is_err());
        assert_eq!(WorldScriptExecutionLimits::default().max_pending(), 64);
        assert_eq!(WorldScriptExecutionLimits::default().max_per_update(), 1);
        assert_eq!(
            WorldScriptExecutionLimits::default().max_operations(),
            100_000
        );
    }

    fn queue_owner_twin(
        workspace: &mut lunco_workspace::WorkspaceResource,
        root: &std::path::Path,
    ) -> lunco_workspace::TwinId {
        let twin = match lunco_workspace::TwinMode::open(root).expect("empty fixture folder opens")
        {
            lunco_workspace::TwinMode::Twin(twin) | lunco_workspace::TwinMode::Folder(twin) => twin,
            lunco_workspace::TwinMode::Orphan(_) => panic!("fixture must be a workspace folder"),
        };
        workspace.add_twin(twin)
    }

    #[test]
    fn callback_binding_pins_endpoint_scope_and_lifetime() {
        use super::{WorldToolOwner, bridge_core};

        let binding = bridge_core::ToolHookBinding {
            retention: bridge_core::ToolHookBindingRetention::Surface,
            tool: "probe".into(),
            hook: "apply".into(),
            owner_twin_id: None,
            lifetime: lunco_core::InteractionLifetime::Scene(None),
            tool_scope: lunco_tools::ToolScope::Application,
        };
        let application =
            || WorldToolOwner::from_scope(lunco_tools::ToolScope::Application, None, None).unwrap();
        let mut owner = application();
        owner
            .bind_callback(&binding, "probe", "apply", None)
            .unwrap();
        assert!(
            application()
                .bind_callback(&binding, "other", "apply", None)
                .is_err(),
            "the dispatched endpoint must match its binding"
        );
        let foreign = bridge_core::ToolHookBinding {
            tool_scope: lunco_tools::ToolScope::Core,
            ..binding.clone()
        };
        assert!(
            application()
                .bind_callback(&foreign, "probe", "apply", None)
                .is_err(),
            "a binding pinned to another registration scope is rejected"
        );

        let mut scene = lunco_core::SceneTransitionCoordinator::default();
        let generation = scene.start(lunco_core::SceneTransition::Clear);
        assert!(scene.complete(generation));
        assert!(
            owner.validate_lifetime(Some(&scene)).is_err(),
            "scene replacement retires work bound to the previous scene"
        );

        let provider = bridge_core::ToolHookBinding {
            lifetime: lunco_core::InteractionLifetime::Owner,
            ..binding.clone()
        };
        let selected = provider.select_for_owner(None).unwrap();
        assert_eq!(
            selected.retention,
            bridge_core::ToolHookBindingRetention::Invocation
        );
        assert!(
            provider.validate_lifetime(Some(&scene)).is_ok(),
            "installation survives scene replacement"
        );
        let mut owner = application();
        owner
            .bind_callback(&selected, "probe", "apply", Some(&scene))
            .unwrap();
        assert!(
            owner.validate_lifetime(Some(&scene)).is_ok(),
            "owner selection remains independent of scene replacement"
        );
        assert!(
            selected.select_for_owner(None).is_err(),
            "only a retained endpoint creates selections"
        );
        let twin_provider = bridge_core::ToolHookBinding {
            owner_twin_id: Some(7),
            ..provider
        };
        assert!(twin_provider.select_for_owner(Some(8)).is_err());
        assert!(twin_provider.select_for_owner(None).is_err());
        assert!(twin_provider.select_for_owner(Some(7)).is_ok());
    }

    #[test]
    fn deferred_scene_retirement_completes_invocations_without_interpreter_readiness() {
        use super::{World, WorldToolOwner, bridge_core};
        let mut world = World::new();
        world.init_resource::<PendingWorldScripts>();
        world.init_resource::<lunco_core::CommandResults>();
        let limits = WorldScriptExecutionLimits::default();
        let binding = bridge_core::ToolHookBinding {
            retention: bridge_core::ToolHookBindingRetention::Invocation,
            tool: "probe".into(),
            hook: "apply".into(),
            owner_twin_id: None,
            lifetime: lunco_core::InteractionLifetime::Scene(None),
            tool_scope: lunco_tools::ToolScope::Application,
        };
        let mut owner =
            WorldToolOwner::from_scope(lunco_tools::ToolScope::Application, None, None).unwrap();
        owner
            .bind_callback(&binding, "probe", "apply", None)
            .unwrap();
        world
            .resource_mut::<PendingWorldScripts>()
            .enqueue_ui(
                PendingWorldScript::Tool {
                    id: 41,
                    tool: "probe".into(),
                    hook: "apply".into(),
                    args: TelemetryValue::Bool(true),
                    execution: super::WorldScriptExecution::default(),
                    correlation_id: None,
                    owner,
                },
                limits,
            )
            .unwrap();
        world
            .resource_mut::<PendingWorldScripts>()
            .enqueue(
                PendingWorldScript::Code {
                    id: 42,
                    code: "diagnostic".into(),
                    execution: super::WorldScriptExecution::default(),
                    correlation_id: None,
                    workspace: super::WorldScriptWorkspace::Detached,
                },
                limits,
            )
            .unwrap();
        world
            .resource_mut::<PendingWorldScripts>()
            .enqueue(
                PendingWorldScript::Code {
                    id: 43,
                    code: "scene-bound child".into(),
                    correlation_id: None,
                    workspace: super::WorldScriptWorkspace::Detached,
                    execution: super::WorldScriptExecution::for_command(
                        Some(lunco_core::CommandOrigin::Rhai {
                            context: lunco_core::RuntimeExecutionContext {
                                route: Some(lunco_core::RuntimeRoute::twin_owned(
                                    lunco_core::RuntimeCycle::Ui,
                                    3,
                                    7,
                                )),
                                ..lunco_core::RuntimeExecutionContext::unclassified()
                            },
                            actor: None,
                            authority: None,
                            client_local: false,
                        }),
                        None,
                    ),
                },
                limits,
            )
            .unwrap();
        world
            .resource_mut::<PendingWorldScripts>()
            .enqueue(
                PendingWorldScript::Code {
                    id: 44,
                    code: "independent Twin UI".into(),
                    correlation_id: None,
                    workspace: super::WorldScriptWorkspace::Detached,
                    execution: super::WorldScriptExecution::for_command(
                        Some(lunco_core::CommandOrigin::Rhai {
                            context: lunco_core::RuntimeExecutionContext {
                                route: Some(lunco_core::RuntimeRoute::twin_owned(
                                    lunco_core::RuntimeCycle::Ui,
                                    0,
                                    7,
                                )),
                                ..lunco_core::RuntimeExecutionContext::unclassified()
                            },
                            actor: None,
                            authority: None,
                            client_local: false,
                        }),
                        None,
                    ),
                },
                limits,
            )
            .unwrap();
        super::retire_scene_world_scripts(&mut world);
        let pending = world.resource::<PendingWorldScripts>();
        assert!(!pending.has_ui_pending());
        assert!(
            pending.has_pending(),
            "application REPL work retains its workspace lifetime"
        );
        assert!(matches!(
            world.resource::<lunco_core::CommandResults>().get(41),
            Some(lunco_core::CommandOutcome::Rejected(_))
        ));
        assert!(matches!(
            world.resource::<lunco_core::CommandResults>().get(43),
            Some(lunco_core::CommandOutcome::Rejected(_))
        ));
        let surviving = world.resource_mut::<PendingWorldScripts>().take_batch(2);
        assert!(matches!(
            surviving.as_slice(),
            [
                PendingWorldScript::Code { id: 42, .. },
                PendingWorldScript::Code { id: 44, .. }
            ]
        ));
        super::retire_scene_world_scripts(&mut world);
    }

    #[test]
    fn queued_tool_owner_preserves_application_lifetime_and_pins_twin_flows() {
        use super::WorldToolOwner;
        use lunco_tools::ToolScope;

        let first_root = tempfile::tempdir().expect("first generic owner fixture");
        let second_root = tempfile::tempdir().expect("second generic owner fixture");
        let mut workspace = lunco_workspace::WorkspaceResource::new();
        let first = queue_owner_twin(&mut workspace, first_root.path());
        let second = queue_owner_twin(&mut workspace, second_root.path());
        let application =
            WorldToolOwner::from_scope(ToolScope::Application, None, Some(&workspace))
                .expect("application tool needs no Twin owner");
        let application_flow =
            WorldToolOwner::from_scope(ToolScope::Application, Some(first.raw()), Some(&workspace))
                .expect("application tool can serve an explicit Twin flow");
        let twin = WorldToolOwner::from_scope(
            ToolScope::Twin(first.raw().to_string()),
            None,
            Some(&workspace),
        )
        .expect("Twin registration supplies its owner without a request field");
        assert_eq!(twin.twin, Some(first));
        assert!(
            WorldToolOwner::from_scope(
                ToolScope::Twin(first.raw().to_string()),
                Some(second.raw()),
                Some(&workspace)
            )
            .is_err()
        );
        assert!(
            WorldToolOwner::from_scope(ToolScope::Twin("invalid".into()), None, Some(&workspace))
                .is_err()
        );

        workspace.close_twin(first);
        assert_eq!(workspace.active_twin, Some(second));
        assert!(twin.validate_twin(Some(&workspace)).is_err());
        assert!(application_flow.validate_twin(Some(&workspace)).is_err());
        assert!(application.validate_twin(Some(&workspace)).is_ok());
        assert!(
            application
                .validate_scope("probe", Some(&ToolScope::Application))
                .is_ok()
        );
        assert!(
            application
                .validate_scope("probe", Some(&ToolScope::Twin(second.raw().to_string())))
                .is_err()
        );
        assert!(
            twin.validate_scope("probe", Some(&ToolScope::Twin(second.raw().to_string())))
                .is_err()
        );
        assert!(
            twin.validate_scope("probe", Some(&ToolScope::Application))
                .is_err()
        );
        assert!(application.validate_scope("probe", None).is_err());

        let mut pending = PendingWorldScripts::default();
        let limits = WorldScriptExecutionLimits::default();
        pending
            .enqueue(
                PendingWorldScript::Code {
                    id: 1,
                    code: String::new(),
                    execution: super::WorldScriptExecution::default(),
                    correlation_id: Some(11),
                    workspace: super::WorldScriptWorkspace::Mounted(Some(first)),
                },
                limits,
            )
            .expect("Twin snippet admission");
        pending
            .enqueue_ui(
                PendingWorldScript::Tool {
                    id: 2,
                    tool: "probe".into(),
                    hook: "on_click".into(),
                    args: TelemetryValue::String(String::new()),
                    execution: super::WorldScriptExecution::default(),
                    correlation_id: Some(12),
                    owner: twin,
                },
                limits,
            )
            .expect("Twin tool admission");
        pending
            .enqueue_ui(
                PendingWorldScript::Tool {
                    id: 3,
                    tool: "application_probe".into(),
                    hook: "on_click".into(),
                    args: TelemetryValue::String(String::new()),
                    execution: super::WorldScriptExecution::default(),
                    correlation_id: Some(13),
                    owner: application,
                },
                limits,
            )
            .expect("application tool admission");
        let retired = pending.take_matching(|request| request.twin_owner() == Some(first));
        assert!(matches!(
            retired.as_slice(),
            [
                PendingWorldScript::Code {
                    id: 1,
                    correlation_id: Some(11),
                    ..
                },
                PendingWorldScript::Tool {
                    id: 2,
                    correlation_id: Some(12),
                    ..
                },
            ]
        ));
        assert!(!pending.has_pending());
        assert!(matches!(
            pending.take_ui_batch(1).as_slice(),
            [PendingWorldScript::Tool { id: 3, .. }]
        ));
        assert!(!pending.has_ui_pending());
        assert!(
            pending
                .take_matching(|request| request.twin_owner() == Some(first))
                .is_empty()
        );
    }

    #[test]
    fn application_tool_target_does_not_rewrite_its_execution_owner_during_loading() {
        use super::{
            RhaiScenarioRuntime, World, WorldScriptExecution, WorldToolOwner, eval_tool_with_engine,
        };
        let tools = lunco_tools::ToolRegistry::default();
        let name = "application_target_scope_probe";
        crate::tool_libs::register_tool_library(
            &tools,
            name,
            "fn apply(ctx) { let c=execution_context(); c.scope+\":\"+c.cycle+\":\"+c.clock+\":\"+c.target_twin_id }",
        );
        let root = tempfile::tempdir().unwrap();
        let mut workspace = lunco_workspace::WorkspaceResource::new();
        let twin = queue_owner_twin(&mut workspace, root.path());
        let mut scene = lunco_core::SceneTransitionCoordinator::default();
        scene.start(lunco_core::SceneTransition::load("fixture.usda", ""));
        let owner = WorldToolOwner::capture(
            &tools,
            name,
            "apply",
            Some(twin.raw()),
            Some(&workspace),
            Some(&scene),
            None,
        )
        .unwrap();
        let mut world = World::new();
        world.insert_resource(workspace);
        world.insert_resource(scene);
        world.insert_resource(bevy::prelude::Time::<bevy::prelude::Real>::default());
        world.insert_resource(tools.clone());
        let runtime = RhaiScenarioRuntime::new(tools.clone());
        let result = eval_tool_with_engine(
            &mut world,
            &runtime.one_shot_engine,
            name,
            "apply",
            &TelemetryValue::Bool(true),
            WorldScriptExecution::default(),
            lunco_core::RuntimeCycle::Ui,
            &owner,
        )
        .unwrap()
        .1;
        assert_eq!(
            result.to_string(),
            format!("application:ui:application:{}", twin.raw())
        );
        tools.unregister(name);
    }

    #[test]
    fn a_tool_call_ends_with_the_outcome_of_the_command_it_returns() {
        use super::World;
        use lunco_core::{CommandOutcome, CommandResults};
        let mut world = World::new();
        let mut results = CommandResults::default();
        for id in [1, 2, 11, 12] {
            results.insert(id, CommandOutcome::Pending);
        }
        world.insert_resource(results);
        let mut pending = PendingWorldScripts::default();
        for (command, id) in [(11, 1), (12, 2)] {
            pending.awaited.push(super::AwaitedCommand {
                command,
                id,
                correlation_id: None,
                stdout: String::new(),
            });
        }
        world.insert_resource(pending);
        super::settle_awaited_commands(&mut world);
        let results = |world: &World, id| world.resource::<CommandResults>().get(id).cloned();
        assert!(matches!(results(&world, 1), Some(CommandOutcome::Pending)));
        world
            .resource_mut::<CommandResults>()
            .insert(11, CommandOutcome::Failed("the file is read-only".into()));
        super::settle_awaited_commands(&mut world);
        assert!(matches!(
            results(&world, 1),
            Some(CommandOutcome::Failed(reason)) if reason == "the file is read-only"
        ));
        assert!(matches!(results(&world, 2), Some(CommandOutcome::Pending)));
        world
            .resource_mut::<CommandResults>()
            .insert(12, CommandOutcome::Succeeded(Default::default()));
        super::settle_awaited_commands(&mut world);
        assert!(matches!(
            results(&world, 2),
            Some(CommandOutcome::Succeeded(_))
        ));
        assert!(!world.resource::<PendingWorldScripts>().has_awaited());
    }

    #[test]
    fn queued_snippet_workspace_fence_rejects_replacement_and_empty_to_mounted() {
        use super::WorldScriptWorkspace;

        let first_root = tempfile::tempdir().expect("first generic owner fixture");
        let second_root = tempfile::tempdir().expect("second generic owner fixture");
        let mut workspace = lunco_workspace::WorkspaceResource::new();
        let empty =
            WorldScriptWorkspace::capture(Some(&workspace), super::WorldScriptExecution::default())
                .expect("empty workspace admission");
        let first = queue_owner_twin(&mut workspace, first_root.path());
        assert!(empty.validate(Some(&workspace)).is_err());
        let admitted =
            WorldScriptWorkspace::capture(Some(&workspace), super::WorldScriptExecution::default())
                .expect("active workspace admission");
        assert!(admitted.validate(Some(&workspace)).is_ok());
        assert!(admitted.validate(None).is_err());
        workspace.close_twin(first);
        let second = queue_owner_twin(&mut workspace, second_root.path());
        assert_ne!(first, second);
        assert!(admitted.validate(Some(&workspace)).is_err());
        assert!(
            WorldScriptWorkspace::Detached
                .validate(Some(&workspace))
                .is_ok()
        );
    }

    #[test]
    fn queued_flow_owner_cannot_override_its_typed_twin_caller() {
        let caller = 41;
        let context = lunco_core::RuntimeExecutionContext {
            route: Some(lunco_core::RuntimeRoute::twin_owned(
                lunco_core::RuntimeCycle::Ui,
                3,
                caller,
            )),
            phase: lunco_core::RuntimePhase::Evaluation,
            ..lunco_core::RuntimeExecutionContext::unclassified()
        };
        let _scope = lunco_scripting_bridge_core::ExecutionContextScope::enter(context);
        assert_eq!(
            super::WorldScriptExecution::capture()
                .twin_owner(None)
                .expect("caller owner is preserved"),
            Some(caller)
        );
        assert_eq!(
            super::WorldScriptExecution::capture()
                .twin_owner(Some(caller))
                .expect("matching flow owner"),
            Some(caller)
        );
        assert!(
            super::WorldScriptExecution::capture()
                .twin_owner(Some(caller + 1))
                .is_err()
        );
        assert!(
            super::WorldScriptWorkspace::capture(None, super::WorldScriptExecution::capture())
                .is_err()
        );
        let application = lunco_core::RuntimeExecutionContext {
            route: Some(lunco_core::RuntimeRoute::application(
                lunco_core::RuntimeCycle::Ui,
            )),
            target_twin_id: Some(caller),
            ..context
        };
        let _application_scope =
            lunco_scripting_bridge_core::ExecutionContextScope::enter(application);
        let inherited = super::WorldScriptExecution::capture();
        assert_eq!(inherited.twin_owner(None).unwrap(), Some(caller));
        assert!(inherited.twin_owner(Some(caller + 1)).is_err());
    }

    #[test]
    fn scenario_compile_runs_as_immutable_prep_and_commits_before_initialization() {
        let mut runtime = super::RhaiScenarioRuntime::new(lunco_tools::ToolRegistry::default());
        let entity = bevy::prelude::World::new().spawn_empty().id();
        let source = "let seeded = 123;".to_owned();
        let CompilePreparation::Worker(job) = runtime.prepare_compile(source.clone(), None) else {
            panic!("first source revision must be compiled on the worker");
        };
        let prepared = std::thread::spawn(job)
            .join()
            .expect("worker compilation must not panic")
            .expect("worker must return a prepared result");
        assert!(matches!(
            runtime.commit_compile(entity, prepared, &Default::default()),
            CompileOutcome::Ready
        ));
        assert_eq!(
            runtime.states[&entity].scope.get_value::<i64>("seeded"),
            None,
            "worker preparation and owner commit must not run authored top-level code"
        );

        assert!(runtime.initialize(entity, 42).is_none());
        assert_eq!(
            runtime.states[&entity].scope.get_value::<i64>("seeded"),
            Some(123),
            "top-level code first runs in the explicit initialization phase"
        );
        assert!(matches!(
            runtime.prepare_compile(source, None),
            CompilePreparation::Ready(_)
        ));

        let CompilePreparation::Worker(stale_job) =
            runtime.prepare_compile("let changed = 456;".to_owned(), None)
        else {
            panic!("a new source revision must be prepared");
        };
        let stale = std::thread::spawn(stale_job)
            .join()
            .expect("worker compilation must not panic")
            .expect("worker must return a prepared result");
        runtime.preparation_revision = runtime.preparation_revision.wrapping_add(1);
        assert!(matches!(
            runtime.commit_compile(entity, stale, &Default::default()),
            CompileOutcome::Stale
        ));
    }

    #[test]
    fn scenario_dependency_hook_returns_typed_causal_and_readiness_inputs() {
        let mut runtime = super::RhaiScenarioRuntime::new(lunco_tools::ToolRegistry::default());
        let mut world = bevy::prelude::World::new();
        let entity = world.spawn_empty().id();
        let source = r#"
            fn simulation_dependencies(me, ctx) {
                #{
                    modelica_entities: [17],
                    required_inputs: [
                        #{ owner: "sysml.twin-analysis", identity: "school" },
                    ],
                    entity_reads: [],
                    entity_writes: [],
                    query_reads: [],
                }
            }
        "#
        .to_owned();
        let CompilePreparation::Worker(job) = runtime.prepare_compile(source, None) else {
            panic!("first source revision must be compiled on the worker");
        };
        let prepared = std::thread::spawn(job)
            .join()
            .expect("worker compilation must not panic")
            .expect("dependency plan must compile");
        assert!(matches!(
            runtime.commit_compile(entity, prepared, &Default::default()),
            CompileOutcome::Ready
        ));

        let plan = runtime
            .simulation_dependencies(entity, 1)
            .expect("typed dependency plan is valid");
        assert_eq!(plan.modelica_entities, vec![17]);
        assert_eq!(
            plan.required_inputs,
            vec![
                lunco_core_runtime::SimulationDependencyKey::new("sysml.twin-analysis", "school",)
                    .unwrap()
            ]
        );
    }

    #[test]
    fn scenario_worker_prepares_transitive_asset_modules_before_initialization() {
        let mut runtime = super::RhaiScenarioRuntime::new(lunco_tools::ToolRegistry::default());
        let sources = runtime.script_sources();
        sources.insert(
            "twin://mission/z.rhai",
            "import \"nested\" as nested; fn value() { nested::value() }",
        );
        sources.insert("twin://mission/nested.rhai", "fn value() { 42 }");
        let entity = bevy::prelude::World::new().spawn_empty().id();
        let source = "import \"z\" as z; let initial = z::value();".to_owned();
        let CompilePreparation::Worker(job) =
            runtime.prepare_compile(source, Some("twin://mission/main.rhai".to_owned()))
        else {
            panic!("file-backed imports must be prepared on a worker");
        };
        let prepared = std::thread::spawn(job)
            .join()
            .expect("worker preparation must not panic")
            .expect("worker must return prepared modules");
        let artifact = prepared
            .prepared
            .result
            .as_ref()
            .expect("scenario and imports must compile");
        assert_eq!(artifact.modules.len(), 2);
        assert_eq!(prepared.prepared.dependencies.len(), 2);

        assert!(matches!(
            runtime.commit_compile(entity, prepared, &Default::default()),
            CompileOutcome::Ready
        ));
        assert!(runtime.initialize(entity, 42).is_none());
        assert_eq!(
            runtime.states[&entity].scope.get_value::<i64>("initial"),
            Some(42),
            "module evaluation must consume the worker-prepared nested ASTs"
        );
    }

    #[test]
    fn scenario_module_result_is_stale_when_an_import_changes_before_commit() {
        let mut runtime = super::RhaiScenarioRuntime::new(lunco_tools::ToolRegistry::default());
        let sources = runtime.script_sources();
        sources.insert("twin://mission/helper.rhai", "fn value() { 1 }");
        let CompilePreparation::Worker(job) = runtime.prepare_compile(
            "import \"helper\" as helper; fn on_start(me, ctx) { helper::value() }".to_owned(),
            Some("twin://mission/main.rhai".to_owned()),
        ) else {
            panic!("file-backed imports must be prepared on a worker");
        };
        let prepared = std::thread::spawn(job)
            .join()
            .expect("worker preparation must not panic")
            .expect("worker must return prepared modules");
        sources.insert("twin://mission/helper.rhai", "fn value() { 2 }");
        let entity = bevy::prelude::World::new().spawn_empty().id();

        assert!(matches!(
            runtime.commit_compile(entity, prepared, &Default::default()),
            CompileOutcome::Stale
        ));
        assert!(!runtime.states.contains_key(&entity));
    }

    #[test]
    fn scenario_import_revision_reprepares_only_when_a_dependency_changes() {
        let mut runtime = super::RhaiScenarioRuntime::new(lunco_tools::ToolRegistry::default());
        let sources = runtime.script_sources();
        sources.insert("twin://mission/helper.rhai", "fn value() { 1 }");
        let entity = bevy::prelude::World::new().spawn_empty().id();
        let source = "import \"helper\" as helper; fn on_start(me, ctx) { helper::value() }";

        let CompilePreparation::Worker(job) = runtime.prepare_compile(
            source.to_owned(),
            Some("twin://mission/main.rhai".to_owned()),
        ) else {
            panic!("a new scenario source must be prepared");
        };
        let prepared = std::thread::spawn(job)
            .join()
            .expect("worker preparation must not panic")
            .expect("worker must prepare the scenario and its imports");
        assert!(matches!(
            runtime.commit_compile(entity, prepared, &Default::default()),
            CompileOutcome::Ready
        ));
        let initial_revision = runtime.source_dependency_revision(entity);

        sources.insert("twin://mission/unrelated.rhai", "fn other() { 2 }");
        assert_eq!(
            runtime.source_dependency_revision(entity),
            initial_revision,
            "unreferenced source changes must not invalidate this scenario"
        );

        sources.insert("twin://mission/helper.rhai", "fn value() { 3 }");
        assert_ne!(
            runtime.source_dependency_revision(entity),
            initial_revision,
            "an imported source edit must invalidate the scenario"
        );
        let CompilePreparation::Worker(job) = runtime.prepare_compile(
            source.to_owned(),
            Some("twin://mission/main.rhai".to_owned()),
        ) else {
            panic!("an imported source edit must request a new worker preparation");
        };
        let prepared = std::thread::spawn(job)
            .join()
            .expect("worker preparation must not panic")
            .expect("worker must return the updated dependency artifact");
        assert!(matches!(
            runtime.commit_compile(entity, prepared, &Default::default()),
            CompileOutcome::Ready
        ));
    }

    #[test]
    fn scenario_import_cycle_failure_retries_after_a_dependency_is_fixed() {
        let mut runtime = super::RhaiScenarioRuntime::new(lunco_tools::ToolRegistry::default());
        let sources = runtime.script_sources();
        sources.insert(
            "twin://mission/a.rhai",
            "import \"b\" as b; fn value() { b::value() }",
        );
        sources.insert("twin://mission/b.rhai", "import \"a\" as a;");
        let entity = bevy::prelude::World::new().spawn_empty().id();
        let source = "import \"a\" as a; let initial = a::value();";
        let CompilePreparation::Worker(job) = runtime.prepare_compile(
            source.to_owned(),
            Some("twin://mission/main.rhai".to_owned()),
        ) else {
            panic!("the cyclic import graph must be inspected by a worker");
        };
        let prepared = std::thread::spawn(job)
            .join()
            .expect("worker preparation must not panic")
            .expect("worker must return the cycle diagnostic");
        assert!(matches!(
            runtime.commit_compile(entity, prepared, &Default::default()),
            CompileOutcome::Failed(_)
        ));
        let cycle_revision = runtime.source_dependency_revision(entity);

        sources.insert("twin://mission/b.rhai", "fn value() { 42 }");
        assert_ne!(
            runtime.source_dependency_revision(entity),
            cycle_revision,
            "a module edit must invalidate a failed cyclic closure"
        );
        let CompilePreparation::Worker(job) = runtime.prepare_compile(
            source.to_owned(),
            Some("twin://mission/main.rhai".to_owned()),
        ) else {
            panic!("fixing a dependency must retry worker preparation");
        };
        let prepared = std::thread::spawn(job)
            .join()
            .expect("worker preparation must not panic")
            .expect("worker must prepare the repaired module graph");
        assert!(matches!(
            runtime.commit_compile(entity, prepared, &Default::default()),
            CompileOutcome::Ready
        ));
        assert!(runtime.initialize(entity, 42).is_none());
        assert_eq!(
            runtime.states[&entity].scope.get_value::<i64>("initial"),
            Some(42)
        );
    }

    #[test]
    fn scenario_compile_concurrent_identical_misses_share_one_prepared_program() {
        let mut runtime = super::RhaiScenarioRuntime::new(lunco_tools::ToolRegistry::default());
        let source = "fn value() { 42 }".to_owned();
        let CompilePreparation::Worker(first_job) = runtime.prepare_compile(source.clone(), None)
        else {
            panic!("first source revision must be prepared");
        };
        let CompilePreparation::Worker(second_job) = runtime.prepare_compile(source, None) else {
            panic!("an uncommitted source revision must join its preparation");
        };

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let first_barrier = barrier.clone();
        let first = std::thread::spawn(move || {
            first_barrier.wait();
            first_job()
        });
        let second_barrier = barrier.clone();
        let second = std::thread::spawn(move || {
            second_barrier.wait();
            second_job()
        });
        let first = first
            .join()
            .expect("first compile worker must not panic")
            .expect("first compile worker must return a result");
        let second = second
            .join()
            .expect("second compile worker must not panic")
            .expect("second compile worker must return a result");
        assert!(
            std::sync::Arc::ptr_eq(
                first.prepared.result.as_ref().expect("source must compile"),
                second
                    .prepared
                    .result
                    .as_ref()
                    .expect("source must compile")
            ),
            "concurrent misses for one source revision must share the prepared AST"
        );

        let mut world = bevy::prelude::World::new();
        let first_entity = world.spawn_empty().id();
        let second_entity = world.spawn_empty().id();
        assert!(matches!(
            runtime.commit_compile(first_entity, first, &Default::default()),
            CompileOutcome::Ready
        ));
        assert!(matches!(
            runtime.commit_compile(second_entity, second, &Default::default()),
            CompileOutcome::Ready
        ));
        assert!(std::sync::Arc::ptr_eq(
            &runtime.states[&first_entity].program,
            &runtime.states[&second_entity].program
        ));
    }

    #[test]
    fn rhai_clock_api_rejects_repl_calls_and_exposes_owner_context() {
        let engine = super::build_world_engine_base(
            &lunco_tools::ToolRegistry::default(),
            Default::default(),
            lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts::default(),
        );
        let mut world = bevy::prelude::World::new();
        world.init_resource::<lunco_core::RuntimeFaults>();
        let context = RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(RuntimeRoute::application(RuntimeCycle::Repl)),
            phase: RuntimePhase::Evaluation,
            clock: RuntimeClock::Application,
            time_seconds: Some(8.0),
            delta_seconds: Some(0.2),
            sequence: Some(5),
            producer: None,
        };
        let _scope = lunco_scripting_bridge_core::WorldScope::enter(&mut world, context);

        let error = engine
            .eval::<i64>("sim_tick()")
            .expect_err("one-shot Rhai evaluation cannot read the simulation tick")
            .to_string();
        assert!(error.contains("only in the simulation cycle"));
        assert!(!world.resource::<lunco_core::RuntimeFaults>().active());

        let exposed: Map = engine
            .eval("execution_context()")
            .expect("Rhai receives the owner-supplied execution context");
        assert_eq!(exposed["cycle"].clone().into_string().unwrap(), "repl");
        assert_eq!(
            exposed["phase"].clone().into_string().unwrap(),
            "evaluation"
        );
        assert_eq!(exposed["sequence"].clone().cast::<u64>(), 5);
        assert_eq!(exposed["time_seconds"].as_float().unwrap(), 8.0);
    }

    #[test]
    fn source_scoped_event_filter_accepts_only_the_declared_emitter() {
        let filter = super::EventFilter::Named {
            exact: std::collections::HashSet::new(),
            prefixes: Vec::new(),
            exact_sources: std::collections::HashMap::from([(
                "cmd:SetPorts".to_string(),
                std::collections::HashSet::from([7]),
            )]),
        };
        assert!(filter.matches("cmd:SetPorts", 7));
        assert!(!filter.matches("cmd:SetPorts", 8));
        assert!(!filter.matches("cmd:DetachJoint", 7));
    }

    #[test]
    fn source_scoped_event_filter_stays_compatible_with_name_subscription() {
        let filter = super::EventFilter::Named {
            exact: std::collections::HashSet::from(["lander_touchdown".to_string()]),
            prefixes: Vec::new(),
            exact_sources: std::collections::HashMap::from([(
                "cmd:SetPorts".to_string(),
                std::collections::HashSet::from([7]),
            )]),
        };
        assert!(filter.matches("lander_touchdown", 1));
        assert!(filter.matches("cmd:SetPorts", 7));
        assert!(!filter.matches("cmd:SetPorts", 8));
    }
    use rhai::{Dynamic, Map};

    #[test]
    fn limit_failures_name_the_limit_and_the_heaviest_state_members() {
        use crate::world_bridge::limit_detail;
        let mut engine = rhai::Engine::new();
        engine.set_max_string_size(800);
        engine.set_max_operations(50);
        let mut state = Map::new();
        state.insert(
            "sources".into(),
            Dynamic::from_array(vec![Dynamic::from("x".repeat(900))]),
        );
        state.insert("label".into(), Dynamic::from("ok"));
        let mut this = Map::new();
        this.insert("state".into(), Dynamic::from_map(state));
        let error =
            rhai::EvalAltResult::ErrorDataTooLarge("Length of string".into(), rhai::Position::NONE);
        let this = Dynamic::from_map(this);
        let detail = limit_detail(&engine, &error, &this);
        assert!(detail.contains("one value may hold 800B"), "{detail}");
        assert!(detail.contains("`this` holds 902B"), "{detail}");
        assert!(detail.contains("this.state=902B"), "{detail}");
        assert!(detail.contains("this.state.sources=900B"), "{detail}");
        let other = rhai::EvalAltResult::ErrorRuntime("x".into(), rhai::Position::NONE);
        assert!(limit_detail(&engine, &other, &Dynamic::UNIT).is_empty());
        let slow = rhai::EvalAltResult::ErrorTooManyOperations(rhai::Position::NONE);
        assert!(limit_detail(&engine, &slow, &this).contains("50 operations"));
    }

    #[test]
    fn a_failure_names_the_line_of_the_program_and_not_of_a_library() {
        let mut engine = rhai::Engine::new();
        let library = engine
            .compile("\n\n\n\n\n\nfn library_read() { throw \"no data\"; }")
            .unwrap();
        let library = rhai::Module::eval_ast_as_new(rhai::Scope::new(), &library, &engine).unwrap();
        engine.register_global_module(library.into());
        let ast = engine
            .compile("fn helper() {\n  library_read()\n}\nfn on_start() {\n  helper()\n}")
            .unwrap();
        let error = engine
            .call_fn::<Dynamic>(&mut rhai::Scope::new(), &ast, "on_start", ())
            .unwrap_err();
        let own = ast.iter_functions().map(|f| f.name.to_owned()).collect();
        let line = |in_program| super::program_position(&own, in_program, &error).line();
        assert_eq!(line(true), Some(2));
        // Called from a library: its own line does not count, `helper`'s does.
        assert_eq!(line(false), Some(2));
        let foreign = super::OwnFunctions::new();
        assert!(super::program_position(&foreign, false, &error).is_none());
    }

    /// **H6** — a re-entrant call into the bridge must not take down the app.
    ///
    /// A live `RhaiTaskCtx` (or any script/RunRhai call that re-enters the bridge)
    /// can hold an `Arc<Engine>` clone while maintenance runs. In that case the
    /// rebuild is deferred, the current generation remains authoritative, and
    /// maintenance retries on the next tick.
    #[test]
    fn reentrant_engine_borrow_defers_reload_instead_of_panicking() {
        use lunco_scripting::scenario::ScenarioRuntime;

        let tools = lunco_tools::ToolRegistry::default();
        let mut rt = super::RhaiScenarioRuntime::new(tools.clone());

        // Simulate the re-entrant call: something else (a task ctx, a nested
        // script call) is holding the engine while a tool library is (re)registered.
        let borrowed = rt.engine.clone();
        crate::tool_libs::register_tool_library(
            &tools,
            "h6_reentrancy_probe",
            "fn h6_probe() { 42 }",
        );
        let bumped = tools.generation();
        assert_ne!(
            rt.tool_gen, bumped,
            "registering a library must bump the generation"
        );

        // A contended maintain must return without panicking or advancing the
        // generation until the engine can be rebuilt.
        let deferred_generation = rt.tool_gen;
        rt.maintain();

        assert_eq!(
            deferred_generation, rt.tool_gen,
            "contended maintain must return without changing the generation"
        );
        assert_ne!(
            rt.tool_gen, bumped,
            "the deferred rebuild must NOT mark itself done — it has to retry"
        );

        // Once the re-entrant borrow is gone, the very next maintain performs the
        // rebuild it deferred: degraded, not dropped.
        drop(borrowed);
        rt.maintain();
        assert_eq!(
            rt.tool_gen, bumped,
            "the deferred tool rebuild lands on the next tick"
        );
    }

    #[test]
    fn removed_tool_is_not_callable_after_engine_maintenance() {
        use lunco_scripting::scenario::ScenarioRuntime;

        let tools = lunco_tools::ToolRegistry::default();
        let name = "h6_removed_tool_probe";
        crate::tool_libs::register_tool_library(&tools, name, "fn ping() { 42 }");
        let mut rt = super::RhaiScenarioRuntime::new(tools.clone());
        let preparation_revision = rt.preparation_revision;
        let before: i64 = rt
            .engine
            .eval(&format!("{name}::ping()"))
            .expect("registered tool must be callable");
        assert_eq!(before, 42);

        assert!(tools.unregister(name).is_some());
        let removed_generation = tools.generation();
        assert_ne!(rt.tool_gen, removed_generation);
        rt.maintain();

        assert!(
            rt.engine.eval::<i64>(&format!("{name}::ping()")).is_err(),
            "removing a tool must remove its static module from the scenario engine"
        );
        assert_eq!(
            rt.preparation_revision, preparation_revision,
            "changing tool bindings must preserve already-compiled scenario programs"
        );
    }

    #[test]
    fn retiring_a_source_asset_releases_only_its_prepared_module() {
        let mut runtime = super::RhaiScenarioRuntime::new(lunco_tools::ToolRegistry::default());
        let twin_id = "twin://17/scenario/helper.rhai";
        let app_id = "lunco://scripts/application_helper.rhai";
        let twin_source = "fn value() { 17 }";
        let app_source = "fn value() { 23 }";
        runtime.prepared_modules.insert(
            twin_id.to_owned(),
            twin_source.to_owned(),
            runtime
                .engine
                .compile(twin_source)
                .expect("Twin module parses"),
        );
        runtime.prepared_modules.insert(
            app_id.to_owned(),
            app_source.to_owned(),
            runtime
                .engine
                .compile(app_source)
                .expect("application module parses"),
        );

        runtime.retire_source_asset(twin_id);

        assert!(runtime.prepared_modules.get(twin_id, twin_source).is_none());
        assert!(runtime.prepared_modules.get(app_id, app_source).is_some());
    }

    #[test]
    fn reflected_bevy_math_uses_shared_native_f64_types() {
        use bevy::math::{DQuat, DVec2, DVec3, Quat, Vec2, Vec3};
        // Bevy's f32 vectors and quaternion widen once into core f64 types.
        let d = lunco_scripting_bridge_core::build_from_reflect(
            &super::RhaiBuilder,
            &Vec2::new(1.0, 2.0),
        )
        .unwrap();
        let vector = d
            .try_cast::<DVec2>()
            .expect("Vec2 should remain a native f64 Rhai vector");
        assert_eq!(vector, DVec2::new(1.0, 2.0));

        let d = lunco_scripting_bridge_core::build_from_reflect(
            &super::RhaiBuilder,
            &Vec3::new(1.0, 2.0, 3.0),
        )
        .unwrap();
        let vector = d
            .try_cast::<DVec3>()
            .expect("Vec3 should remain a native f64 Rhai vector");
        assert_eq!(vector, DVec3::new(1.0, 2.0, 3.0));

        let q = lunco_scripting_bridge_core::build_from_reflect(
            &super::RhaiBuilder,
            &Quat::from_xyzw(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap();
        let quaternion = q
            .try_cast::<DQuat>()
            .expect("Quat should widen to the shared native f64 Rhai rotation");
        assert_eq!(quaternion, DQuat::IDENTITY);

        let q =
            lunco_scripting_bridge_core::build_from_reflect(&super::RhaiBuilder, &DQuat::IDENTITY)
                .unwrap();
        assert_eq!(
            q.try_cast::<DQuat>(),
            Some(DQuat::IDENTITY),
            "core DQuat remains native through reflection"
        );

        // scalar stays scalar
        let s =
            lunco_scripting_bridge_core::build_from_reflect(&super::RhaiBuilder, &7.5_f64).unwrap();
        assert_eq!(s.as_float().unwrap(), 7.5);
    }

    #[test]
    fn emitted_rhai_maps_preserve_typed_payloads() {
        let mut payload = Map::new();
        payload.insert("path".into(), Dynamic::from("/Mission/Target1"));
        payload.insert("state".into(), Dynamic::from("active"));
        let document_id = 114_932_766_189_908_u64;
        payload.insert("doc_id".into(), Dynamic::from(document_id));

        let value = super::rhai_to_telemetry(&Dynamic::from_map(payload))
            .expect("supported Rhai maps must retain their typed telemetry payload");
        let TelemetryValue::Map(value) = value else {
            panic!("structured Rhai event payload must remain a map");
        };
        assert_eq!(
            value.get("path"),
            Some(&TelemetryValue::String("/Mission/Target1".to_string()))
        );
        assert_eq!(
            value.get("state"),
            Some(&TelemetryValue::String("active".to_string()))
        );
        assert_eq!(value.get("doc_id"), Some(&TelemetryValue::U64(document_id)));
        let restored = lunco_scripting_bridge_core::telemetry_value(
            &super::RhaiBuilder,
            value.get("doc_id").expect("document id payload"),
        );
        assert!(restored.is::<u64>());
        assert_eq!(restored.clone().try_cast::<u64>(), Some(document_id));

        let event = TelemetryEvent {
            name: "mission.progress".to_string(),
            source: 42,
            severity: Severity::Info,
            data: TelemetryValue::Map(value),
            timestamp: 12.0,
            sim_secs: 0.0,
            sim_tick: 0,
        };
        let built = lunco_scripting_bridge_core::build_event(&super::RhaiBuilder, &event)
            .try_cast::<Map>()
            .expect("event must be a Rhai map");
        let event_value = built
            .get("value")
            .expect("event payload field")
            .clone()
            .try_cast::<Map>()
            .expect("event payload must remain a Rhai map");
        assert_eq!(
            event_value
                .get("path")
                .and_then(|value| value.clone().into_string().ok()),
            Some("/Mission/Target1".to_string())
        );
    }

    #[test]
    fn native_math_values_lower_at_typed_and_telemetry_boundaries() {
        let mut params = Map::new();
        params.insert(
            "translation".into(),
            Dynamic::from(DVec3::new(1.0, 2.0, 3.0)),
        );
        let value = super::dynamic_to_hook_value(&Dynamic::from_map(params))
            .expect("Vec3 is a supported typed value");
        assert!(matches!(
            value,
            lunco_hooks::HookValue::Map(entries)
                if matches!(entries.first(), Some((name, lunco_hooks::HookValue::Array(values)))
                    if name == "translation" && values.len() == 3)
        ));

        let telemetry = super::rhai_to_telemetry(&Dynamic::from(DVec3::new(4.0, 5.0, 6.0)))
            .expect("a vector must retain its typed telemetry representation");
        assert!(matches!(telemetry, TelemetryValue::Array(values) if values.len() == 3));
    }

    #[test]
    fn unsupported_custom_values_are_rejected_at_typed_boundary() {
        #[derive(Clone)]
        struct NotAWireType;

        let mut params = Map::new();
        params.insert("bad".into(), Dynamic::from(NotAWireType));
        let error = super::dynamic_to_hook_value(&Dynamic::from_map(params))
            .expect_err("custom values must not become an implicit unit value");
        assert!(error.contains("unsupported Rhai hook return type"));
    }

    #[test]
    fn mission_delivery_uses_bounded_event_identities_not_payloads() {
        let event = TelemetryEvent {
            name: "diagnostic".to_string(),
            source: 42,
            severity: Severity::Error,
            data: TelemetryValue::String("x".repeat(128 * 1024)),
            timestamp: 12.0,
            sim_secs: 0.0,
            sim_tick: 0,
        };
        let full = lunco_scripting_bridge_core::build_event(&super::RhaiBuilder, &event);
        let mut limited = rhai::Engine::new();
        lunco_hooks_rhai::rhai_limits::apply(&mut limited);
        assert!(
            limited.ensure_data_size_within_limits(&full).is_err(),
            "the fixture must exceed the Rhai string contract"
        );

        let identity = super::build_event_identities(&[("diagnostic".into(), 42)]);
        limited
            .ensure_data_size_within_limits(&identity)
            .expect("mission delivery must carry only bounded event identity");
        let identity = identity
            .try_cast::<rhai::Array>()
            .expect("identity projection must be an array");
        assert_eq!(identity.len(), 1);
        let identity = identity[0]
            .clone()
            .try_cast::<Map>()
            .expect("event identity must be a map");
        assert_eq!(
            identity["name"].clone().into_string().unwrap(),
            "diagnostic"
        );
        assert_eq!(identity["source"].as_int().unwrap(), 42);
    }

    #[test]
    fn scenario_event_identity_buffer_has_an_explicit_bound() {
        let mut pending = Vec::new();
        for source in 0..(super::SCRIPT_EVENT_BUFFER_CAPACITY + 3) {
            let admitted = super::queue_event_identity(
                &mut pending,
                &TelemetryEvent {
                    name: format!("event-{source}"),
                    source: source as u64,
                    severity: Severity::Info,
                    data: TelemetryValue::Bool(true),
                    timestamp: 0.0,
                    sim_secs: 0.0,
                    sim_tick: 0,
                },
            );
            assert_eq!(admitted, source < super::SCRIPT_EVENT_BUFFER_CAPACITY);
        }
        assert_eq!(pending.len(), super::SCRIPT_EVENT_BUFFER_CAPACITY);
        assert_eq!(pending.first().map(|(_, source)| *source), Some(0));
        assert_eq!(
            pending.last().map(|(_, source)| *source),
            Some((super::SCRIPT_EVENT_BUFFER_CAPACITY - 1) as i64)
        );
    }

    /// A top-level `const` must be readable from inside a `fn` body.
    ///
    /// Rhai fns are pure and cannot see script-level state at runtime, so this
    /// only works because `compile_with_script_consts` folds the constant in at
    /// compile time. Guarding it matters because the failure is a RUNTIME throw
    /// on the tick that first calls the function, not a parse error — in a
    /// scenario that surfaces as a stalled shot, which is expensive to trace back
    /// to a missing constant.
    #[test]
    fn script_const_is_visible_inside_functions() {
        let engine = rhai::Engine::new();
        let src = "const HOVER = 0.327; fn thrust() { HOVER * 2.0 } thrust()";

        // Baseline: plain `compile` (an empty scope) leaves `HOVER` unresolved,
        // so the call throws. If rhai ever changes this, the workaround below is
        // no longer load-bearing and this test should be revisited.
        let plain = engine.compile(src).unwrap();
        assert!(
            engine.eval_ast::<f64>(&plain).is_err(),
            "plain compile resolved a script-level const inside a fn — rhai's \
             semantics changed, re-evaluate compile_with_script_consts"
        );

        let folded = super::compile_with_script_consts(&engine, src).unwrap();
        let got: f64 = engine
            .eval_ast(&folded)
            .expect("const should fold into the fn body");
        assert!((got - 0.654).abs() < 1e-9, "got {got}");
    }

    /// A `const` bound to a non-literal is not foldable, and must not become a
    /// silent behaviour change — it keeps failing exactly as it does today.
    #[test]
    fn non_literal_const_is_left_alone() {
        let engine = rhai::Engine::new();
        // `1 + 2` folds to a literal by the optimizer; a function call does not.
        let src = "const N = [1, 2, 3].len(); fn n() { N } n()";
        let ast = super::compile_with_script_consts(&engine, src).unwrap();
        assert!(engine.eval_ast::<i64>(&ast).is_err());
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Scenario identity (`AST::set_source`) + top-level imports inside functions.
    // ─────────────────────────────────────────────────────────────────────────

    /// Two scripts, one engine, one registry — the shape a scenario compile has.
    fn engine_with_sibling(sibling_id: &str, sibling_src: &str) -> rhai::Engine {
        let sources = lunco_assets_runtime::script_source::ScriptSources::default();
        sources.insert(sibling_id, sibling_src);
        super::build_world_engine_base(
            &lunco_tools::ToolRegistry::default(),
            sources,
            lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts::default(),
        )
    }

    /// TASK A: a BARE relative `import` resolves against the scenario's own asset
    /// id, which only works because the compiled AST carries that id.
    ///
    /// The whole point of threading `asset_id` from the USD loader down to
    /// `ScenarioRuntime::compile`: rhai passes `AST::source()` to
    /// `ModuleResolver::resolve` as the importing script, and
    /// `ScriptSources::canonical_id` anchors the relative path against it.
    #[test]
    fn relative_import_resolves_against_the_scenarios_asset_id() {
        let engine = engine_with_sibling("twin://ep1/shot_camera.rhai", "fn framing() { 7 }");
        let src = r#"import "shot_camera" as cam; cam::framing()"#;

        // Unsourced (an inline `info:sourceCode` / `RunScenario` string): the
        // importer is `None`, so `shot_camera` canonicalizes against the default
        // root and MUST NOT silently find the twin's file.
        let anonymous = super::compile_with_script_consts(&engine, src).unwrap();
        assert!(
            engine.eval_ast::<i64>(&anonymous).is_err(),
            "a script with no asset id must not resolve a relative import"
        );

        // Sourced, exactly as `RhaiScenarioRuntime::compile` does it.
        let mut ast = super::compile_with_script_consts(&engine, src).unwrap();
        ast.set_source("twin://ep1/main.rhai");
        let got: i64 = engine
            .eval_ast(&ast)
            .expect("relative import should resolve");
        assert_eq!(got, 7);
    }

    /// TASK B: a top-level `import` must be usable from inside a `fn` body.
    ///
    /// MEASURED failure this guards: with `eval_ast(false)` (which the scenario
    /// runtime needs, so the world-touching top level doesn't re-fire every tick)
    /// rhai's `GlobalRuntimeState` for the hook call has an empty import stack and
    /// `cam::framing()` throws `Module not found: cam` on EVERY tick — a stalled
    /// shot, not a compile error. The imports-only AST is what fixes it.
    #[test]
    fn top_level_import_is_visible_inside_a_function() {
        let engine = engine_with_sibling("twin://ep1/shot_camera.rhai", "fn framing() { 7 }");
        let src = r#"
            import "shot_camera" as cam;
            fn on_tick(me, ctx) { cam::framing() }
        "#;

        let mut full = super::compile_with_script_consts(&engine, src).unwrap();
        full.set_source("twin://ep1/main.rhai");

        // Baseline — the bug. If rhai ever makes this work on its own, the
        // imports-only AST stops being load-bearing and should be revisited.
        let mut scope = rhai::Scope::new();
        let err = engine
            .call_fn_with_options::<rhai::Dynamic>(
                rhai::CallFnOptions::new()
                    .eval_ast(false)
                    .rewind_scope(true),
                &mut scope,
                &full,
                "on_tick",
                [
                    rhai::Dynamic::from_int(1),
                    rhai::Dynamic::from_map(Map::new()),
                ],
            )
            .expect_err("without the imports AST this must fail");
        assert!(
            err.to_string().contains("Module not found"),
            "expected the measured `Module not found`, got: {err}"
        );

        // The fix: hook calls run against imports-only + all functions.
        let imports_ast =
            super::build_hoisted_ast(&engine, src, &full, Some("twin://ep1/main.rhai"))
                .expect("hoisted imports must parse")
                .expect("script has a top-level import, so an imports AST must be built");
        let mut scope = rhai::Scope::new();
        let got = engine
            .call_fn_with_options::<i64>(
                rhai::CallFnOptions::new().eval_ast(true).rewind_scope(true),
                &mut scope,
                &imports_ast,
                "on_tick",
                [
                    rhai::Dynamic::from_int(1),
                    rhai::Dynamic::from_map(Map::new()),
                ],
            )
            .expect("the hoisted import should make `cam` resolvable inside on_tick");
        assert_eq!(got, 7);
    }

    /// Native task leaves use the same import contract as lifecycle hooks. A
    /// closure is created in the scenario's evaluation, then invoked from the
    /// native kernel; the task invoker must preserve the top-level module scope
    /// instead of requiring authors to repeat the import inside every closure.
    #[test]
    fn native_task_closure_sees_top_level_import() {
        let engine = engine_with_sibling("twin://ep1/shot_camera.rhai", "fn framing() { 7 }");
        let src = r#"
            import "shot_camera" as cam;
            fn make_action() { |me| cam::framing() + me }
        "#;

        let mut full = super::compile_with_script_consts(&engine, src).unwrap();
        full.set_source("twin://ep1/main.rhai");
        let imports = super::build_hoisted_ast(&engine, src, &full, Some("twin://ep1/main.rhai"))
            .expect("hoisted imports must parse")
            .expect("the scenario has a top-level import");
        let task_ast = super::build_task_ast(&full, Some(&imports), Some("twin://ep1/main.rhai"));

        let action: rhai::FnPtr = engine
            .call_fn_with_options(
                rhai::CallFnOptions::new().eval_ast(true),
                &mut rhai::Scope::new(),
                &imports,
                "make_action",
                (),
            )
            .expect("closure factory must run");
        let result: rhai::Dynamic = engine
            .call_fn_with_options(
                rhai::CallFnOptions::new()
                    .eval_ast(true)
                    .in_all_namespaces(true)
                    .bind_this_ptr(&mut rhai::Dynamic::from_map(rhai::Map::new())),
                &mut rhai::Scope::new(),
                &task_ast,
                super::TASK_INVOKER_FN,
                [rhai::Dynamic::from(action), rhai::Dynamic::from_int(3)],
            )
            .expect("native task invoker must preserve imports");
        assert_eq!(result.as_int().unwrap(), 10);
    }

    #[test]
    fn hook_evaluation_keeps_scope_bounded() {
        let engine = super::build_world_engine_base(
            &lunco_tools::ToolRegistry::default(),
            Default::default(),
            lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts::default(),
        );
        let source = r#"
            const INCREMENT = 3;
            fn on_tick(me, ctx) {
                let scratch = [1, 2, 3];
                this.count += global::INCREMENT + scratch.len();
            }
            fn on_stop(me, ctx) {
                let scratch = [4, 5, 6];
                this.count += global::INCREMENT;
                throw("hook rejected");
            }
        "#;
        let full = super::compile_with_script_consts(&engine, source).unwrap();
        let hoisted = super::build_hoisted_ast(&engine, source, &full, None)
            .unwrap()
            .unwrap();
        let mut scope = rhai::Scope::new();
        engine.run_ast_with_scope(&mut scope, &full).unwrap();
        let initial_len = scope.len();
        let mut state = Dynamic::from_map(Map::from([("count".into(), Dynamic::from_int(0))]));
        for _ in 0..64 {
            assert!(
                super::call_hook(
                    &engine,
                    &mut scope,
                    &hoisted,
                    true,
                    "on_tick",
                    1,
                    &mut state,
                    &Dynamic::UNIT,
                    &super::OwnFunctions::new()
                )
                .is_none()
            );
        }
        assert_eq!(
            scope.len(),
            initial_len,
            "each invocation must release its constants and locals"
        );
        assert!(
            super::call_hook(
                &engine,
                &mut scope,
                &hoisted,
                true,
                "on_stop",
                1,
                &mut state,
                &Dynamic::UNIT,
                &super::OwnFunctions::new()
            )
            .unwrap()
            .0
            .contains("hook rejected")
        );
        assert_eq!(
            scope.len(),
            initial_len,
            "error unwinding must also release invocation locals"
        );
        assert_eq!(
            state.read_lock::<Map>().unwrap()["count"].as_int().unwrap(),
            64 * 6 + 3
        );
    }

    #[test]
    fn native_task_callback_preserves_bound_this() {
        use std::sync::Arc;

        struct CloneProbe(Arc<std::sync::atomic::AtomicUsize>);
        impl Clone for CloneProbe {
            fn clone(&self) -> Self {
                self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Self(Arc::clone(&self.0))
            }
        }
        let engine = super::build_world_engine_base(
            &lunco_tools::ToolRegistry::default(),
            Default::default(),
            lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts::default(),
        );
        let src = r#"
            fn make_action() { |me| { this.count += me; this.count } }
            fn make_failed_action() { |me| { this.count += me; throw("task rejected"); } }
        "#;
        let full = super::compile_with_script_consts(&engine, src).unwrap();
        let task_ast = super::build_task_ast(&full, None, Some("twin://state/main.rhai"));
        let action: rhai::FnPtr = engine
            .call_fn_with_options(
                rhai::CallFnOptions::new().eval_ast(true),
                &mut rhai::Scope::new(),
                &full,
                "make_action",
                (),
            )
            .expect("closure factory must run");

        let clones = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut state = rhai::Dynamic::from_map(rhai::Map::from([
            ("count".into(), rhai::Dynamic::from_int(0)),
            (
                "payload".into(),
                rhai::Dynamic::from(CloneProbe(Arc::clone(&clones))),
            ),
        ]));
        for expected in [2_i64, 5_i64] {
            let result: rhai::Dynamic = engine
                .call_fn_with_options(
                    rhai::CallFnOptions::new()
                        .eval_ast(false)
                        .in_all_namespaces(true)
                        .bind_this_ptr(&mut state),
                    &mut rhai::Scope::new(),
                    &task_ast,
                    super::TASK_INVOKER_FN,
                    [
                        rhai::Dynamic::from(action.clone()),
                        rhai::Dynamic::from_int(expected - if expected == 2 { 0 } else { 2 }),
                    ],
                )
                .expect("native task callback must run");
            assert_eq!(result.as_int().unwrap(), expected);
            assert_eq!(
                state.read_lock::<rhai::Map>().unwrap()["count"]
                    .as_int()
                    .unwrap(),
                expected
            );
        }
        let failed_action: rhai::FnPtr = engine
            .call_fn_with_options(
                rhai::CallFnOptions::new().eval_ast(false),
                &mut rhai::Scope::new(),
                &full,
                "make_failed_action",
                (),
            )
            .unwrap();
        let error = engine
            .call_fn_with_options::<rhai::Dynamic>(
                rhai::CallFnOptions::new()
                    .eval_ast(false)
                    .in_all_namespaces(true)
                    .bind_this_ptr(&mut state),
                &mut rhai::Scope::new(),
                &task_ast,
                super::TASK_INVOKER_FN,
                [
                    rhai::Dynamic::from(failed_action),
                    rhai::Dynamic::from_int(1),
                ],
            )
            .expect_err("callback errors must propagate without losing the bound map");
        assert!(error.to_string().contains("task rejected"));
        assert_eq!(
            state.read_lock::<rhai::Map>().unwrap()["count"]
                .as_int()
                .unwrap(),
            6
        );
        assert_eq!(clones.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    /// No top-level imports ⇒ no second AST ⇒ hook calls keep using the full
    /// program with `eval_ast(false)`, i.e. today's behaviour and cost.
    #[test]
    fn a_script_without_imports_builds_no_imports_ast() {
        let engine = super::build_world_engine_base(
            &lunco_tools::ToolRegistry::default(),
            Default::default(),
            lunco_scripting_rhai_core::module_resolver::PreparedModuleAsts::default(),
        );
        let src = "fn on_tick(me, ctx) { 1 }";
        let full = super::compile_with_script_consts(&engine, src).unwrap();
        assert!(
            super::build_hoisted_ast(&engine, src, &full, None)
                .unwrap()
                .is_none()
        );
    }

    /// Two closures over one outer local SHARE it when either mutates it.
    ///
    /// Authored scenarios depend on this. Objective callbacks (`on_complete`, `done`) are
    /// closures, and a closure is not a hook — `this` is unbound inside one — so
    /// per-objective state has nowhere to live EXCEPT a captured local. If rhai's
    /// `closure` feature were off, capture would be by-value: the writer would
    /// mutate a private copy, the reader would see the initial value forever, and
    /// the objective would never complete — silently, with nothing in the log.
    /// Pin the behaviour rather than assume the feature flag.
    #[test]
    fn closures_share_a_captured_local_they_mutate() {
        let engine = rhai::Engine::new();
        let src = r#"
            fn make() {
                let captured = ();
                let write = || { captured = 42; };
                let read = || { captured };
                write.call();
                read.call()
            }
        "#;
        let ast = engine.compile(src).expect("must compile");
        let got: rhai::Dynamic = engine
            .call_fn(&mut rhai::Scope::new(), &ast, "make", ())
            .expect("closures must share the captured local");
        assert_eq!(
            got.as_int().ok(),
            Some(42),
            "a closure's write was not visible to a sibling closure — captured by \
             value, so a scenario objective holding state in a captured local would \
             never complete"
        );
    }

    /// The end-to-end contract: a top-level `const` read as `global::X` inside a
    /// `fn` resolves. Authored scenarios use this behavior, and it is
    /// the SAME path scenarios use — `RunScenarioAsset` attaches the source.
    #[test]
    fn a_fn_can_read_a_top_level_const_via_global() {
        let engine = rhai::Engine::new();
        let src = r#"
            const TIP_DEG = 40.0;
            fn limit() { global::TIP_DEG }
        "#;
        let full = super::compile_with_script_consts(&engine, src).unwrap();
        let hoisted = super::build_hoisted_ast(&engine, src, &full, None)
            .expect("hoisted const must parse")
            .expect("a top-level const must produce a hoist AST");

        let mut scope = rhai::Scope::new();
        let got: f64 = engine
            .call_fn_with_options(
                rhai::CallFnOptions::new().eval_ast(true),
                &mut scope,
                &hoisted,
                "limit",
                (),
            )
            .expect("global::TIP_DEG must resolve inside a fn");
        assert_eq!(got, 40.0);
    }

    #[test]
    fn rhai_unsigned_values_preserve_their_numeric_type() {
        let small = lunco_scripting_bridge_core::build_from_reflect(&super::RhaiBuilder, &42_u64)
            .expect("small unsigned value");
        assert_eq!(small.type_name(), "u64");
        assert_eq!(small.clone().try_cast::<u64>(), Some(42));

        let wide = lunco_scripting_bridge_core::build_from_reflect(&super::RhaiBuilder, &u64::MAX)
            .expect("wide unsigned value");
        assert_eq!(wide.clone().try_cast::<u64>(), Some(u64::MAX));
    }
}

fn contact_debug_value(world: &World, snapshot: lunco_physics::ContactDebugSnapshot) -> Dynamic {
    let source = |collider: Entity| {
        lunco_usd_avian_contracts::collider_source(world, collider)
            .map_or(Dynamic::UNIT, |path| Dynamic::from(path.to_owned()))
    };
    let mut map = Map::new();
    map.insert(
        "parts".into(),
        Dynamic::from_array(
            snapshot
                .parts
                .into_iter()
                .map(|part| {
                    let mut item = Map::new();
                    item.insert("source1".into(), source(part.collider1));
                    item.insert("source2".into(), source(part.collider2));
                    item.insert(
                        "normal_impulse".into(),
                        Dynamic::from_float(part.normal_impulse),
                    );
                    item.insert("penetration".into(), Dynamic::from_float(part.penetration));
                    item.insert("active".into(), Dynamic::from_bool(part.active));
                    for (key, collider) in [("name1", part.collider1), ("name2", part.collider2)] {
                        let name = world
                            .get::<Name>(collider)
                            .map_or_else(|| format!("{collider}"), |name| name.as_str().to_owned());
                        item.insert(key.into(), Dynamic::from(name));
                    }
                    Dynamic::from_map(item)
                })
                .collect(),
        ),
    );
    map.insert(
        "pair_count".into(),
        Dynamic::from_int(snapshot.pair_count as i64),
    );
    map.insert(
        "touching_pair_count".into(),
        Dynamic::from_int(snapshot.touching_pair_count as i64),
    );
    map.insert(
        "manifold_count".into(),
        Dynamic::from_int(snapshot.manifold_count as i64),
    );
    map.insert(
        "max_friction".into(),
        Dynamic::from_float(snapshot.max_friction),
    );
    map.insert(
        "total_normal_impulse".into(),
        Dynamic::from_float(snapshot.total_normal_impulse),
    );
    map.insert(
        "normal_impulse_vector".into(),
        Dynamic::from_array(
            snapshot
                .normal_impulse_vector
                .into_iter()
                .map(Dynamic::from_float)
                .collect(),
        ),
    );
    map.insert(
        "max_normal_speed".into(),
        Dynamic::from_float(snapshot.max_normal_speed),
    );
    map.insert(
        "max_tangent_speed".into(),
        Dynamic::from_float(snapshot.max_tangent_speed),
    );
    map.insert(
        "max_penetration".into(),
        Dynamic::from_float(snapshot.max_penetration),
    );
    map.insert(
        "total_warm_start_tangent_impulse".into(),
        Dynamic::from_float(snapshot.total_warm_start_tangent_impulse),
    );
    map.insert(
        "contact_normal".into(),
        Dynamic::from_array(
            snapshot
                .contact_normal
                .into_iter()
                .map(Dynamic::from_float)
                .collect(),
        ),
    );
    map.insert(
        "contact_point".into(),
        Dynamic::from_array(
            snapshot
                .contact_point
                .into_iter()
                .map(Dynamic::from_float)
                .collect(),
        ),
    );
    Dynamic::from_map(map)
}
