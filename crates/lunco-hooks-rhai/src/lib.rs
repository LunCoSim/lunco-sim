//! rhai binding for the runtime-agnostic [`lunco_hooks`] registry.
//!
//! The whole point of the hook substrate is that a *language* is bound **once**
//! and then services **every** hook point. This crate is that one binding for
//! rhai: [`RhaiHook`] implements [`ScriptHook`] by calling a named function in a
//! compiled rhai script, marshalling [`HookValue`] ↔ [`rhai::Dynamic`] at the
//! boundary. [`register_rhai_hook`] compiles a snippet and drops the resulting
//! hook into the given App registry under a `HookId`.
//!
//! Mirrors the `lunco-tools` / `lunco-tools-rhai` split (mechanism vs binding)
//! and stays wasm-clean — rhai only, no Bevy — so it can back hooks that fire deep
//! in dependency-free crates (the journal's merge, `lunco-core`'s authorize gate).

/// Shared bounded-resource policy for every Rhai engine in the workspace.
/// Used by the world-bound `lunco-scripting-rhai-runtime` plane.
pub mod rhai_limits;

use lunco_hooks::{
    HookError, HookInvocation, HookResult, HookValue, RegisteredHook, RuntimeExecutionContext,
    ScriptHook, runtime_context_hook_value,
};
use rhai::{AST, Dynamic, Engine, Scope};

mod integers;
mod strings;
mod tables;

/// Install value operations shared by hooks and world-bound scripts. Unsigned
/// ABI values retain their type and compare exactly with signed Rhai literals.
pub fn register_value_functions(engine: &mut Engine) {
    strings::register_string_functions(engine);
    integers::register_integer_functions(engine);
    tables::register_table_functions(engine);
    engine.register_fn("parse_toml", parse_toml);
}

/// Parse a bounded text document into the common typed value ABI. TOML dates
/// retain their canonical textual spelling; no application schema is imposed.
fn parse_toml(source: &str) -> Result<Dynamic, Box<rhai::EvalAltResult>> {
    fn lower(value: toml::Value) -> HookValue {
        match value {
            toml::Value::String(value) => HookValue::Str(value),
            toml::Value::Integer(value) => HookValue::Int(value),
            toml::Value::Float(value) => HookValue::Float(value),
            toml::Value::Boolean(value) => HookValue::Bool(value),
            toml::Value::Datetime(value) => HookValue::Str(value.to_string()),
            toml::Value::Array(values) => HookValue::Array(values.into_iter().map(lower).collect()),
            toml::Value::Table(values) => HookValue::Map(
                values
                    .into_iter()
                    .map(|(key, value)| (key, lower(value)))
                    .collect(),
            ),
        }
    }
    let table: toml::Table = toml::from_str(source).map_err(|error| {
        Box::new(rhai::EvalAltResult::ErrorRuntime(
            Dynamic::from(format!("invalid TOML: {error}")),
            rhai::Position::NONE,
        ))
    })?;
    Ok(hook_to_dynamic(&lower(toml::Value::Table(table))))
}

/// Register the shared JSON-to-Rhai value bridge on an engine.
///
/// JSON parsing is available to both ordinary script engines and Rhai hooks;
/// conversion rejects integers that Rhai cannot represent exactly.
pub fn register_json(engine: &mut Engine) {
    engine.register_fn("parse_json", |source: String| parse_json(&source));
}

fn parse_json(source: &str) -> Result<Dynamic, Box<rhai::EvalAltResult>> {
    let value = serde_json::from_str::<serde_json::Value>(source).map_err(|error| {
        Box::new(rhai::EvalAltResult::ErrorRuntime(
            Dynamic::from(format!("invalid JSON: {error}")),
            rhai::Position::NONE,
        ))
    })?;
    json_to_dynamic(value, "$").map_err(|error| {
        Box::new(rhai::EvalAltResult::ErrorRuntime(
            Dynamic::from(error),
            rhai::Position::NONE,
        ))
    })
}

fn json_to_dynamic(value: serde_json::Value, path: &str) -> Result<Dynamic, String> {
    use serde_json::Value;

    match value {
        Value::Null => Ok(Dynamic::UNIT),
        Value::Bool(value) => Ok(Dynamic::from_bool(value)),
        Value::String(value) => Ok(Dynamic::from(value)),
        Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Ok(Dynamic::from_int(value))
            } else if let Some(value) = value.as_u64() {
                Err(format!(
                    "JSON integer at {path} exceeds Rhai's signed integer range: {value}"
                ))
            } else if let Some(value) = value.as_f64() {
                Ok(Dynamic::from_float(value))
            } else {
                Err(format!(
                    "JSON number at {path} cannot be represented by Rhai"
                ))
            }
        }
        Value::Array(values) => values
            .into_iter()
            .enumerate()
            .map(|(index, value)| json_to_dynamic(value, &format!("{path}[{index}]")))
            .collect::<Result<Vec<_>, _>>()
            .map(Dynamic::from_array),
        Value::Object(values) => values
            .into_iter()
            .map(|(key, value)| {
                let child_path = format!("{path}.{key}");
                json_to_dynamic(value, &child_path).map(|value| (key.into(), value))
            })
            .collect::<Result<rhai::Map, _>>()
            .map(Dynamic::from_map),
    }
}

/// A hook implemented by a rhai function.
///
/// Holds its own `Engine` + compiled `AST` with literal top-level constants
/// propagated into callable functions, and the initial `Scope` produced by
/// running the script's top-level once. Each [`invoke`](ScriptHook::invoke) runs
/// with a **fresh clone** of that initial scope — no state carries across calls,
/// which is what makes a hook safe to mark `deterministic` for convergent use
/// (merge).
pub struct RhaiHook {
    engine: Engine,
    ast: AST,
    scope: Scope<'static>,
    entry: String,
}

impl RhaiHook {
    /// Compile `source` and target its function `entry`. `source` may define
    /// helper functions and top-level `const`s; `entry` is the function invoked
    /// per hook call, receiving the marshalled args positionally.
    pub fn compile(source: &str, entry: impl Into<String>) -> Result<Self, String> {
        Self::compile_with(source, entry, |_| {})
    }

    /// Compile a hook after registering a small, caller-owned native surface.
    ///
    /// This is used only for generic hook infrastructure that needs a private
    /// bootstrap function, such as the application policy installer. Ordinary
    /// policies use [`Self::compile`] and therefore cannot access host
    /// functions or filesystem state through this backend.
    pub fn compile_with(
        source: &str,
        entry: impl Into<String>,
        configure: impl FnOnce(&mut Engine),
    ) -> Result<Self, String> {
        let mut engine = Engine::new();
        register_json(&mut engine);
        register_value_functions(&mut engine);

        // Close the file-import hole BEFORE compiling anything. `Engine::new()`
        // installs rhai's `FileModuleResolver`, which reads arbitrary files
        // relative to the process CWD — so a hook source (a peer-supplied merge
        // policy, an authored runtime `.rhai` source) could
        // `import "../../../etc/passwd"`. Hook sources are self-contained
        // snippets: no shipped policy or lint script uses `import`, and this
        // crate has no asset layer to resolve one against, so an EMPTY static
        // resolver is the correct fail-closed choice. If hooks ever need
        // libraries, they must resolve through `lunco-assets`' script registry —
        // never off the filesystem.
        engine.set_module_resolver(rhai::module_resolvers::StaticModuleResolver::new());

        // NOT applying the `rhai_limits` resource budget here — deliberate.
        //
        // The op budget, call depth and string/array caps are a
        // MULTIPLAYER/untrusted-source concern: they bound what a peer-supplied
        // policy can spend. Single-user is the current target.
        //
        // The resolver above stays: file access is a different question from
        // resource budget, and closing it costs authored content nothing (no
        // shipped hook uses `import`).
        //
        // `rhai_limits` lives in this crate, so the hook runtime keeps the
        // resource-budget policy beside the interpreter configuration.
        // Hook sources are local authored inputs in this path. A remote source
        // must enter through the authenticated session boundary before it can
        // be compiled or registered as a hook.
        //
        // Expression depth is still explicit: Rhai lowers its default depth in
        // builds with debug assertions, so the same policy would parse in a
        // release binary and fail in a development one.
        engine.set_max_expr_depths(
            rhai_limits::MAX_GLOBAL_EXPR_DEPTH,
            rhai_limits::MAX_FUNCTION_EXPR_DEPTH,
        );
        configure(&mut engine);
        let ast = compile_with_script_consts(&engine, source).map_err(|e| e.to_string())?;
        let entry = entry.into();
        let Some(_function) = ast.iter_functions().find(|function| function.name == entry) else {
            return Err(format!("Rhai hook entry function '{entry}' is not defined"));
        };
        // Run top-level statements once to populate runtime state into the
        // base scope; literal constants are propagated at compile time above.
        let mut scope = Scope::new();
        engine
            .run_ast_with_scope(&mut scope, &ast)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            engine,
            ast,
            scope,
            entry,
        })
    }

    /// Whether the compiled source exports an overload with this positional
    /// arity. The hook registry validates value kinds at invocation time; this
    /// check catches a missing or obviously incompatible function at bind time.
    pub fn supports_arity(&self, arity: usize) -> bool {
        self.ast
            .iter_functions()
            .any(|function| function.name == self.entry && function.params.len() == arity)
    }
}

/// Compile a hook so its literal top-level `const`s are visible inside its
/// functions. Rhai functions do not close over script scope, and hook calls
/// intentionally run with `eval_ast(false)`, so executing the top level alone
/// cannot make those names resolvable. Recompile with the constants in the
/// compile scope; this is generic hook machinery, not policy-specific logic.
fn compile_with_script_consts(engine: &Engine, source: &str) -> Result<AST, rhai::ParseError> {
    let first = engine.compile(source)?;
    let mut constants = Scope::new();
    for (name, is_const, value) in first.iter_literal_variables(true, false) {
        if is_const {
            constants.push_constant_dynamic(name.to_string(), value);
        }
    }
    if constants.is_empty() {
        return Ok(first);
    }
    engine.compile_with_scope(&constants, source)
}

impl ScriptHook for RhaiHook {
    fn invoke(&self, invocation: &HookInvocation<'_>) -> HookResult {
        let dyn_args: Vec<Dynamic> = invocation.args.iter().map(hook_to_dynamic).collect();
        // Fresh scope clone per call → no cross-call state (determinism).
        let mut scope = self.scope.clone();
        scope.push_constant_dynamic(
            "runtime_context",
            hook_to_dynamic(&runtime_context_hook_value(invocation.context)),
        );
        let options = rhai::CallFnOptions::new()
            .eval_ast(false)
            .rewind_scope(true);
        let result: Dynamic = self
            .engine
            .call_fn_with_options(options, &mut scope, &self.ast, &self.entry, dyn_args)
            .map_err(|e| HookError(e.to_string()))?;
        dynamic_to_hook(&result)
    }
}

/// Compile `source` and register its `entry` function as the hook `id`.
///
/// `deterministic` declares whether the hook is safe for convergent/replicated use
/// (see the [`lunco_hooks`] determinism contract) — set it `true` ONLY for a pure
/// merge-ordering policy that every peer runs identically. Returns the compile
/// error (unregistered) on failure.
pub fn register_rhai_hook(
    hooks: &lunco_hooks::HookRegistry,
    id: impl Into<String>,
    entry: impl Into<String>,
    source: &str,
    deterministic: bool,
) -> Result<String, String> {
    let id = id.into();
    let hook = RhaiHook::compile(source, entry)?;
    if let Some(contract) = lunco_hooks::descriptor(&id) {
        if !hook.supports_arity(contract.parameters.len()) {
            return Err(format!(
                "Rhai hook '{}' has no '{}' overload accepting {} argument(s)",
                contract.id,
                hook.entry,
                contract.parameters.len()
            ));
        }
    }
    Ok(hooks.register(RegisteredHook {
        id,
        backend: "rhai".into(),
        deterministic,
        hook: std::sync::Arc::new(hook),
    }))
}

/// Invoke an installed Rhai-backed hook using native Rhai values.
///
/// `Ok(None)` means the seam has no implementation. A runtime or return-shape
/// failure is an `Err`; callers can therefore distinguish an unconfigured
/// optional seam from a configured policy that faulted.
pub fn invoke_rhai_hook(
    hooks: &lunco_hooks::HookRegistry,
    id: &str,
    args: Vec<Dynamic>,
    context: RuntimeExecutionContext,
) -> Result<Option<Dynamic>, String> {
    let values = args
        .iter()
        .map(dynamic_to_hook)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    match hooks.invoke_with_context(id, &values, context) {
        None => Ok(None),
        Some(Ok(value)) => Ok(Some(hook_to_dynamic(&value))),
        Some(Err(error)) => Err(error.to_string()),
    }
}

// ── HookValue ↔ Dynamic marshalling ──────────────────────────────────────────

/// Convert a neutral hook value into its native Rhai representation.
pub fn hook_to_dynamic(v: &HookValue) -> Dynamic {
    match v {
        HookValue::Unit => Dynamic::UNIT,
        HookValue::Int(i) => Dynamic::from_int(*i),
        HookValue::UInt(value) => Dynamic::from(*value),
        HookValue::Float(f) => Dynamic::from_float(*f),
        HookValue::Bool(b) => Dynamic::from_bool(*b),
        HookValue::Str(s) => rhai::ImmutableString::from(s.as_str()).into(),
        HookValue::Array(a) => {
            let arr: rhai::Array = a.iter().map(hook_to_dynamic).collect();
            Dynamic::from_array(arr)
        }
        HookValue::Map(m) => {
            // Collect large maps directly into Rhai's BTreeMap, preserving the
            // last value for duplicate keys without a separate entry buffer.
            const LARGE_MAP_MIN_ENTRIES: usize = 64;
            if m.len() >= LARGE_MAP_MIN_ENTRIES {
                let map: rhai::Map = m
                    .iter()
                    .map(|(key, value)| (key.as_str().into(), hook_to_dynamic(value)))
                    .collect();
                Dynamic::from_map(map)
            } else {
                let mut map = rhai::Map::new();
                for (k, val) in m {
                    map.insert(k.as_str().into(), hook_to_dynamic(val));
                }
                Dynamic::from_map(map)
            }
        }
        HookValue::Bytes(bytes) => Dynamic::from_blob(bytes.clone()),
    }
}

/// Convert a Rhai value to the closed typed hook ABI. Opaque native values are
/// errors; containers are borrowed while their leaves enter the owned result.
pub fn dynamic_to_hook(d: &Dynamic) -> HookResult {
    dynamic_to_hook_with_native(d, &|_| Ok(None))
}

/// Convert through the canonical traversal with an owner's native leaf lowering.
/// The callback sees only values outside the scalar/container ABI. `None` rejects
/// that native type, and an error terminates the conversion without a partial
/// result. A native leaf enters the owned ABI directly.
pub fn dynamic_to_hook_with_native(
    d: &Dynamic,
    native: &impl Fn(&Dynamic) -> Result<Option<HookValue>, HookError>,
) -> HookResult {
    if d.is_unit() {
        Ok(HookValue::Unit)
    } else if d.is::<u64>() {
        d.read_lock::<u64>()
            .map(|value| HookValue::UInt(*value))
            .ok_or_else(|| HookError("failed to read Rhai unsigned integer".into()))
    } else if d.is_int() {
        d.as_int()
            .map(HookValue::Int)
            .map_err(|error| HookError(format!("failed to read Rhai integer: {error}")))
    } else if d.is_float() {
        d.as_float()
            .map(HookValue::Float)
            .map_err(|error| HookError(format!("failed to read Rhai float: {error}")))
    } else if d.is_bool() {
        d.as_bool()
            .map(HookValue::Bool)
            .map_err(|error| HookError(format!("failed to read Rhai bool: {error}")))
    } else if d.is_string() {
        d.as_immutable_string_ref()
            .map(|value| HookValue::Str(value.to_string()))
            .map_err(|error| HookError(format!("failed to read Rhai string: {error}")))
    } else if d.is_blob() {
        d.as_blob_ref()
            .map(|value| HookValue::Bytes(value.to_vec()))
            .map_err(|error| HookError(format!("failed to read Rhai blob: {error}")))
    } else if d.is_array() {
        let arr = d
            .as_array_ref()
            .map_err(|error| HookError(format!("failed to read Rhai array: {error}")))?;
        arr.iter()
            .map(|value| dynamic_to_hook_with_native(value, native))
            .collect::<Result<Vec<_>, _>>()
            .map(HookValue::Array)
    } else if d.is_map() {
        let map = d
            .as_map_ref()
            .map_err(|error| HookError(format!("failed to read Rhai map: {error}")))?;
        map.iter()
            .map(|(k, v)| {
                dynamic_to_hook_with_native(v, native).map(|value| (k.to_string(), value))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(HookValue::Map)
    } else {
        native(d)?.ok_or_else(|| {
            HookError(format!(
                "unsupported Rhai hook return type `{}`",
                d.type_name()
            ))
        })
    }
}

#[cfg(test)]
mod map_conversion_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_hooks::{RuntimeClock, RuntimeCycle, RuntimePhase, RuntimeRoute, RuntimeScope};

    /// Rhai must be built with `portable_math`: a script's result can steer
    /// the simulation, and that has the same bits on every computer. Over this
    /// many inputs a C library rounds some last digit its own way.
    #[test]
    fn scripts_calculate_with_the_portable_functions() {
        let engine = Engine::new();
        let ast = engine
            .compile("fn power(x) { x ** 0.7 } fn assign(x) { x **= 1.7; x } fn sine(x) { sin(x) } fn exponential(x) { exp(x) }")
            .unwrap();
        let expected: [(&str, fn(f64) -> f64); 4] = [
            ("power", |x| libm::pow(x, 0.7)),
            ("assign", |x| libm::pow(x, 1.7)),
            ("sine", libm::sin),
            ("exponential", libm::exp),
        ];
        for (name, function) in expected {
            for step in 1..2000 {
                let x = f64::from(step) / 200.0;
                let value: f64 = engine.call_fn(&mut Scope::new(), &ast, name, (x,)).unwrap();
                assert_eq!(value.to_bits(), function(x).to_bits(), "{name}({x})");
            }
        }
    }

    #[test]
    fn unsigned_values_round_trip_without_string_coercion() {
        let value = HookValue::UInt(u64::MAX);
        let dynamic = hook_to_dynamic(&value);
        assert_eq!(dynamic.type_name(), "u64");
        assert_eq!(dynamic_to_hook(&dynamic).unwrap(), value);

        let engine = Engine::new();
        let mut scope = Scope::new();
        scope.push_dynamic("revision", dynamic);
        assert!(
            engine
                .eval_with_scope::<bool>(&mut scope, "revision == revision")
                .expect("Rhai compares typed unsigned values")
        );
    }

    #[test]
    fn roundtrip_and_invoke_a_rhai_hook() {
        // A merge-ordering-shaped hook: given two entry maps, order by lamport
        // then author. Returns -1 / 0 / 1 (the ScriptedMergePolicy contract).
        let src = r#"
            fn cmp(a, b) {
                if a.lamport != b.lamport { return a.lamport - b.lamport; }
                if a.author < b.author { return -1; }
                if a.author > b.author { return 1; }
                return 0;
            }
        "#;
        let hook = RhaiHook::compile(src, "cmp").unwrap();
        let a = HookValue::map([
            ("lamport", HookValue::Int(3)),
            ("author", HookValue::str("peer-1")),
        ]);
        let b = HookValue::map([
            ("lamport", HookValue::Int(5)),
            ("author", HookValue::str("peer-2")),
        ]);
        let out = hook
            .invoke(&HookInvocation::unclassified(&[a.clone(), b.clone()]))
            .unwrap();
        assert_eq!(out.as_i64(), Some(-2), "lamport 3 sorts before 5");
        // Symmetric.
        let out = hook.invoke(&HookInvocation::unclassified(&[b, a])).unwrap();
        assert_eq!(out.as_i64(), Some(2));
    }

    #[test]
    fn function_reads_a_top_level_constant() {
        let hook = RhaiHook::compile(
            "const SCALE = 3; fn scale(value) { value * SCALE }",
            "scale",
        )
        .expect("literal policy constants must be available inside hook functions");
        let out = hook
            .invoke(&HookInvocation::unclassified(&[HookValue::Int(4)]))
            .expect("the hook call must resolve its constant");
        assert_eq!(out, HookValue::Int(12));
    }

    #[test]
    fn prefixed_top_level_constants_are_collected() {
        let engine = Engine::new();
        let ast = engine
            .compile(
                "const WRENCH_ALLOCATION_ITERATIONS = 64; \
                 const WRENCH_ICON_BOX_HALF_WIDTH = 92;",
            )
            .unwrap();
        let names: Vec<_> = ast
            .iter_literal_variables(true, false)
            .map(|(name, _, _)| name.to_string())
            .collect();
        assert_eq!(
            names,
            ["WRENCH_ALLOCATION_ITERATIONS", "WRENCH_ICON_BOX_HALF_WIDTH"]
        );
    }

    #[test]
    fn helper_function_reads_a_top_level_constant() {
        let hook = RhaiHook::compile(
            "const RADIUS = 10; fn helper() { RADIUS * 1 } fn entry() { helper() }",
            "entry",
        )
        .expect("helper functions must receive the same constant propagation");
        let out = hook
            .invoke(&HookInvocation::unclassified(&[]))
            .expect("entry must call helper");
        assert_eq!(out, HookValue::Int(10));
    }

    #[test]
    fn register_places_hook_in_registry() {
        let hooks = lunco_hooks::HookRegistry::default();
        register_rhai_hook(
            &hooks,
            "test.rhai_id",
            "pick",
            "fn pick(a, b) { a + b }",
            true,
        )
        .unwrap();
        let got =
            hooks.invoke_unclassified("test.rhai_id", &[HookValue::Int(1), HookValue::Int(2)]);
        assert_eq!(got.unwrap().unwrap(), HookValue::Int(3));
    }

    #[test]
    fn hook_expression_depth_uses_the_shared_limit_in_every_build() {
        let nested =
            |depth: usize| format!("fn f(x) {{ {}x{} }}", "(".repeat(depth), ")".repeat(depth));
        // Each parenthesised level costs two parser levels: 12 exceeds Rhai's
        // debug-build default of 16 and stays inside the shared limit of 32.
        assert!(RhaiHook::compile(&nested(12), "f").is_ok());
        assert!(RhaiHook::compile(&nested(rhai_limits::MAX_FUNCTION_EXPR_DEPTH), "f").is_err());
    }

    #[test]
    fn compile_error_is_reported_not_registered() {
        let hooks = lunco_hooks::HookRegistry::default();
        let err = register_rhai_hook(&hooks, "test.bad", "f", "fn f( { oops", false);
        assert!(err.is_err());
        assert!(hooks.get("test.bad").is_none());
    }

    #[test]
    fn typed_conversion_rejects_nested_native_values_without_cloning_them() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        struct Opaque(Arc<AtomicUsize>);
        impl Clone for Opaque {
            fn clone(&self) -> Self {
                self.0.fetch_add(1, Ordering::SeqCst);
                Self(Arc::clone(&self.0))
            }
        }
        let clones = Arc::new(AtomicUsize::new(0));
        let mut nested = rhai::Map::new();
        nested.insert("native".into(), Dynamic::from(Opaque(Arc::clone(&clones))));
        let mut root = rhai::Map::new();
        root.insert(
            "nested".into(),
            Dynamic::from_array(vec![Dynamic::from_map(nested)]),
        );
        let value = Dynamic::from_map(root);
        let error =
            dynamic_to_hook(&value).expect_err("opaque native values remain outside the ABI");
        assert!(error.0.contains("unsupported Rhai hook return type"));
        assert_eq!(
            clones.load(Ordering::SeqCst),
            0,
            "boundary traversal must borrow native containers"
        );
    }

    #[test]
    fn typed_conversion_lowers_native_leaves_inside_shared_containers() {
        #[derive(Clone)]
        struct NativeScalar(f64);
        let mut fields = rhai::Map::new();
        fields.insert(
            "values".into(),
            Dynamic::from_array(vec![
                Dynamic::from(NativeScalar(-0.0)).into_shared(),
                Dynamic::from(u64::MAX),
                Dynamic::from_blob(vec![0, 255]),
                Dynamic::from("text"),
                Dynamic::from_bool(true),
                Dynamic::UNIT,
            ])
            .into_shared(),
        );
        let value = Dynamic::from_map(fields).into_shared();
        let calls = std::cell::Cell::new(0);
        let lowered = dynamic_to_hook_with_native(&value, &|leaf| {
            calls.set(calls.get() + 1);
            Ok(leaf
                .read_lock::<NativeScalar>()
                .map(|scalar| HookValue::Float(scalar.0)))
        })
        .unwrap();
        assert_eq!(
            calls.get(),
            1,
            "native adapters cannot replace ABI scalars or containers"
        );
        assert_eq!(
            lowered,
            HookValue::map([(
                "values",
                HookValue::Array(vec![
                    HookValue::Float(-0.0),
                    HookValue::UInt(u64::MAX),
                    HookValue::Bytes(vec![0, 255]),
                    HookValue::str("text"),
                    HookValue::Bool(true),
                    HookValue::Unit,
                ])
            )])
        );
        let HookValue::Array(values) = lowered.get("values").unwrap() else {
            panic!("array was not retained");
        };
        assert_eq!(values[0].as_f64().unwrap().to_bits(), (-0.0f64).to_bits());
        assert!(
            dynamic_to_hook(&value)
                .unwrap_err()
                .0
                .contains("unsupported Rhai hook return type")
        );
        let error = dynamic_to_hook_with_native(&value, &|_| {
            Err(HookError("native value rejected".into()))
        })
        .unwrap_err();
        assert_eq!(error.0, "native value rejected");
    }

    #[test]
    fn opaque_rhai_values_are_rejected_at_the_hook_boundary() {
        let hook = RhaiHook::compile("fn emit() { #{value: [1, 2]}[\"value\"] }", "emit")
            .expect("policy compiles");
        assert_eq!(
            hook.invoke(&HookInvocation::unclassified(&[]))
                .expect("hook invocation succeeds"),
            HookValue::Array(vec![HookValue::Int(1), HookValue::Int(2),])
        );

        let opaque = RhaiHook::compile("fn emit() { 1..3 }", "emit").expect("policy compiles");
        let error = opaque
            .invoke(&HookInvocation::unclassified(&[]))
            .expect_err("ranges are not part of the hook ABI");
        assert!(error.0.contains("unsupported Rhai hook return type"));
    }

    #[test]
    fn registered_hook_reads_its_callers_runtime_context() {
        let hook = RhaiHook::compile(
            "fn inspect() { runtime_context.scope + \"/\" + runtime_context.cycle + \"/\" + runtime_context.phase + \"/\" + runtime_context.clock + \"/\" + runtime_context.generation }",
            "inspect",
        )
        .unwrap();
        let simulation = RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(RuntimeRoute {
                scope: RuntimeScope::Twin,
                cycle: RuntimeCycle::Simulation,
                generation: 17,
                owner_id: None,
            }),
            phase: RuntimePhase::Behavior,
            clock: RuntimeClock::Simulation,
            time_seconds: Some(2.5),
            delta_seconds: Some(0.01),
            sequence: Some(250),
            producer: None,
        };
        let first = hook
            .invoke(&HookInvocation::with_context(&[], simulation))
            .unwrap();
        assert_eq!(
            first,
            HookValue::str("twin/simulation/behavior/simulation/17")
        );

        let ui = RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(RuntimeRoute::application(RuntimeCycle::Ui)),
            phase: RuntimePhase::Evaluation,
            clock: RuntimeClock::Application,
            time_seconds: Some(8.0),
            delta_seconds: None,
            sequence: Some(3),
            producer: None,
        };
        let second = hook.invoke(&HookInvocation::with_context(&[], ui)).unwrap();
        assert_eq!(
            second,
            HookValue::str("application/ui/evaluation/application/0")
        );
    }

    #[test]
    fn discrete_hook_has_explicit_unclassified_context() {
        let hook = RhaiHook::compile(
            "fn inspect() { runtime_context.cycle == () && runtime_context.phase == \"unclassified\" && runtime_context.clock == \"none\" }",
            "inspect",
        )
        .unwrap();
        assert_eq!(
            hook.invoke(&HookInvocation::unclassified(&[])).unwrap(),
            HookValue::Bool(true)
        );
    }

    #[test]
    fn registry_invocation_forwards_the_callers_context() {
        let hook_id = "test.rhai_context";
        let hooks = lunco_hooks::HookRegistry::default();
        register_rhai_hook(
            &hooks,
            hook_id,
            "inspect",
            "fn inspect() { runtime_context.cycle + \"/\" + runtime_context.sequence }",
            true,
        )
        .unwrap();
        let context = RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(RuntimeRoute::twin(RuntimeCycle::Simulation, 9)),
            phase: RuntimePhase::Event,
            clock: RuntimeClock::Simulation,
            time_seconds: Some(1.25),
            delta_seconds: Some(0.01),
            sequence: Some(125),
            producer: None,
        };
        let result = invoke_rhai_hook(&hooks, hook_id, Vec::new(), context)
            .unwrap()
            .expect("registered Rhai hook is available");
        assert_eq!(
            dynamic_to_hook(&result).unwrap(),
            HookValue::str("simulation/125")
        );
    }
}
