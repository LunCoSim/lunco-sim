//! Backend-agnostic **internal hook** registry — the extension-point substrate.
//!
//! # Why this exists
//!
//! Some internal decisions want to be *policy*, authored outside Rust: how to
//! order two concurrent edits when merging divergent history, whether a session
//! may perform an action, and (later) physics/render/lifecycle decisions. Baking
//! each into Rust means every new policy is a recompile; scripting each *directly*
//! in rhai hard-wires one language.
//!
//! This crate owns the **one abstraction** every scripting backend implements, so
//! a hook point is defined once (a Rust trait in the crate that owns it, e.g.
//! [`MergePolicy`](../lunco_twin_journal) in `lunco-twin-journal`) and can be
//! *filled* by rhai today, Python/wasm tomorrow — none of which this crate,
//! or the domain crate, depends on.
//!
//! # Shape (mirrors the proven `lunco-tools` split)
//!
//! - [`HookValue`] — a small, **typed** owned value (NOT JSON) that crosses the
//!   language boundary. Object-safe dispatch needs a concrete value type, so
//!   unlike the read-path [`ValueBuilder`](../lunco_scripting) (generic, monomorphized
//!   per language for zero-copy reflect reads), the hook boundary marshals through
//!   this owned enum. Hook args are small (two journal entries, a session record),
//!   so the one extra conversion hop is irrelevant.
//! - [`ScriptHook`] — the single interface a language backend implements once;
//!   every hook receives typed arguments and the caller's runtime context.
//! - [`HookRegistry`] — one per application, keyed by a `HookId` string. The
//!   handle is dependency-light and headless-safe (a pure crate like the journal
//!   receives it from its owner); the optional `bevy` feature makes it a Bevy
//!   resource. Two Apps in one process never share installed hooks.
//!   Owner-side declarations use [`declare_hook!`], whose inventory submission
//!   is collected automatically across crates.
//! - [`wire`] — a bounded, versioned binary representation used only by native
//!   dynamic providers. It keeps plugin calls typed without putting Rust,
//!   Bevy, USD, or a serializer ABI across a shared-library boundary.
//!
//! # Determinism contract
//!
//! A hook consumed on a **replicated / convergent** path (merge ordering) MUST be
//! a *pure function of its arguments* and **identical on every peer**, or state
//! diverges. Such hooks are registered with [`RegisteredHook::deterministic`] set;
//! the convergent consumer refuses a hook that isn't, and a language binding must
//! give each invocation a fresh state (no cross-call carry). Authorization and
//! other local-only hooks carry no such requirement.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

pub use lunco_runtime_context::{
    RuntimeClock, RuntimeCycle, RuntimeExecutionContext, RuntimeExecutionContextError,
    RuntimePhase, RuntimeProducerStamp, RuntimeRoute, RuntimeScope,
};

// ── Neutral value ────────────────────────────────────────────────────────────

/// A language-neutral, owned, **typed** value crossing the hook boundary.
///
/// Deliberately not `serde_json::Value` (per the "no JSON for internal logic"
/// rule) and deliberately owned (an object-safe `dyn ScriptHook` can't be generic
/// over a `ValueBuilder`). Each language binding converts to/from its native value
/// (`HookValue ↔ rhai::Dynamic`, later `↔ PyObject`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HookValue {
    /// The unit / nothing value (rhai `()`, Python `None`).
    Unit,
    /// A 64-bit signed integer.
    Int(i64),
    /// A 64-bit unsigned integer.
    UInt(u64),
    /// A 64-bit float.
    Float(f64),
    /// A boolean.
    Bool(bool),
    /// A UTF-8 string.
    Str(String),
    /// An ordered array.
    Array(Vec<HookValue>),
    /// A string-keyed map (insertion-ordered; small, so a `Vec` not a `HashMap`).
    Map(Vec<(String, HookValue)>),
    /// An owned byte buffer for native providers and other bulk boundaries.
    ///
    /// Rhai may see this as a `Blob`, but policy should pass identifiers and
    /// bounded metadata whenever a provider can read the authoritative asset
    /// through its host rather than copying a large raster through the script.
    Bytes(Vec<u8>),
}

impl Default for HookValue {
    fn default() -> Self {
        Self::Unit
    }
}

impl HookValue {
    /// A map value from key/value pairs.
    pub fn map(entries: impl IntoIterator<Item = (impl Into<String>, HookValue)>) -> Self {
        HookValue::Map(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }
    /// A string value.
    pub fn str(s: impl Into<String>) -> Self {
        HookValue::Str(s.into())
    }
    /// This value as an `i64`, if it is an integer.
    ///
    /// Hook contracts are typed at the boundary. Numeric and boolean
    /// coercions belong to an explicit policy, not to schema validation.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            HookValue::Int(i) => Some(*i),
            _ => None,
        }
    }
    /// This value as a `u64`, if it is an unsigned integer.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            HookValue::UInt(value) => Some(*value),
            _ => None,
        }
    }
    /// This value as an `f64`, if numeric.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            HookValue::Float(f) => Some(*f),
            HookValue::Int(i) => Some(*i as f64),
            HookValue::UInt(value) => Some(*value as f64),
            _ => None,
        }
    }
    /// This value as a `bool`, if boolean (or a nonzero integer).
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            HookValue::Bool(b) => Some(*b),
            HookValue::Int(i) => Some(*i != 0),
            HookValue::UInt(value) => Some(*value != 0),
            _ => None,
        }
    }
    /// This value as a `&str`, if a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            HookValue::Str(s) => Some(s),
            _ => None,
        }
    }
    /// This value as a byte slice, if it is binary data.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            HookValue::Bytes(bytes) => Some(bytes),
            _ => None,
        }
    }
    /// The value under `key`, if this is a map containing it.
    pub fn get(&self, key: &str) -> Option<&HookValue> {
        match self {
            HookValue::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Stable ABI spelling for the runtime value kind.
    pub fn type_name(&self) -> &'static str {
        match self {
            HookValue::Unit => HookValueType::Unit.as_str(),
            HookValue::Int(_) => HookValueType::Int.as_str(),
            HookValue::UInt(_) => HookValueType::UInt.as_str(),
            HookValue::Float(_) => HookValueType::Float.as_str(),
            HookValue::Bool(_) => HookValueType::Bool.as_str(),
            HookValue::Str(_) => HookValueType::String.as_str(),
            HookValue::Array(_) => HookValueType::Array.as_str(),
            HookValue::Map(_) => HookValueType::Map.as_str(),
            HookValue::Bytes(_) => HookValueType::Bytes.as_str(),
        }
    }
}

/// Bounded binary encoding for values crossing a native shared-library hook
/// boundary.
///
/// This is deliberately owned by the hook substrate so Rhai, Rust, and native
/// providers use one encoding. The format is not Rust-layout based: it has a
/// magic/version prefix, fixed little-endian scalar encodings, bounded lengths,
/// and a depth limit. A plugin therefore never receives a Rust enum, allocator
/// pointer, trait object, or domain type.
pub mod wire {
    use super::HookValue;

    /// Current wire format version.
    pub const VERSION: u8 = 2;
    /// Maximum complete encoded value accepted by the host.
    pub const MAX_BYTES: usize = 64 * 1024 * 1024;
    /// Maximum number of elements in one array or map.
    pub const MAX_ELEMENTS: usize = 1_000_000;
    /// Maximum UTF-8 string or map-key length.
    pub const MAX_STRING_BYTES: usize = 16 * 1024 * 1024;
    /// Maximum nesting depth.
    pub const MAX_DEPTH: usize = 64;

    const MAGIC: [u8; 4] = *b"LHK\0";
    const UNIT: u8 = 0;
    const INT: u8 = 1;
    const FLOAT: u8 = 2;
    const BOOL: u8 = 3;
    const STRING: u8 = 4;
    const ARRAY: u8 = 5;
    const MAP: u8 = 6;
    const BYTES: u8 = 7;
    const UINT: u8 = 8;

    /// An error produced while encoding or decoding a native hook value.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Error(pub String);

    impl std::fmt::Display for Error {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl std::error::Error for Error {}

    /// Encode one value with the format header.
    pub fn encode(value: &HookValue) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        write_value(value, 0, &mut out)?;
        if out.len() > MAX_BYTES {
            return Err(Error(format!(
                "encoded hook value exceeds the {}-byte limit",
                MAX_BYTES
            )));
        }
        Ok(out)
    }

    /// Encode positional arguments as one top-level array.
    pub fn encode_arguments(arguments: &[HookValue]) -> Result<Vec<u8>, Error> {
        encode(&HookValue::Array(arguments.to_vec()))
    }

    /// Decode one complete value and reject trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<HookValue, Error> {
        if bytes.len() > MAX_BYTES {
            return Err(Error(format!(
                "encoded hook value exceeds the {}-byte limit",
                MAX_BYTES
            )));
        }
        let mut reader = Reader { bytes, offset: 0 };
        if reader.take(4)? != MAGIC {
            return Err(Error("invalid LunCo hook wire magic".into()));
        }
        if reader.byte()? != VERSION {
            return Err(Error(format!(
                "unsupported LunCo hook wire version (expected {})",
                VERSION
            )));
        }
        let value = read_value(&mut reader, 0)?;
        if reader.offset != bytes.len() {
            return Err(Error("trailing bytes after encoded hook value".into()));
        }
        Ok(value)
    }

    /// Decode the top-level positional argument array.
    pub fn decode_arguments(bytes: &[u8]) -> Result<Vec<HookValue>, Error> {
        match decode(bytes)? {
            HookValue::Array(arguments) => Ok(arguments),
            other => Err(Error(format!(
                "hook arguments must be an array, received {}",
                other.type_name()
            ))),
        }
    }

    fn write_value(value: &HookValue, depth: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        if depth > MAX_DEPTH {
            return Err(Error("hook value nesting exceeds the depth limit".into()));
        }
        match value {
            HookValue::Unit => out.push(UNIT),
            HookValue::Int(value) => {
                out.push(INT);
                out.extend_from_slice(&value.to_le_bytes());
            }
            HookValue::UInt(value) => {
                out.push(UINT);
                out.extend_from_slice(&value.to_le_bytes());
            }
            HookValue::Float(value) => {
                out.push(FLOAT);
                out.extend_from_slice(&value.to_bits().to_le_bytes());
            }
            HookValue::Bool(value) => {
                out.push(BOOL);
                out.push(u8::from(*value));
            }
            HookValue::Str(value) => {
                out.push(STRING);
                write_string(value, out)?;
            }
            HookValue::Array(values) => {
                out.push(ARRAY);
                write_len(values.len(), "array", out)?;
                for value in values {
                    write_value(value, depth + 1, out)?;
                }
            }
            HookValue::Map(entries) => {
                out.push(MAP);
                write_len(entries.len(), "map", out)?;
                for (key, value) in entries {
                    write_string(key, out)?;
                    write_value(value, depth + 1, out)?;
                }
            }
            HookValue::Bytes(bytes) => {
                out.push(BYTES);
                write_len(bytes.len(), "byte buffer", out)?;
                out.extend_from_slice(bytes);
            }
        }
        if out.len() > MAX_BYTES {
            return Err(Error(format!(
                "encoded hook value exceeds the {}-byte limit",
                MAX_BYTES
            )));
        }
        Ok(())
    }

    fn write_string(value: &str, out: &mut Vec<u8>) -> Result<(), Error> {
        if value.len() > MAX_STRING_BYTES {
            return Err(Error(format!(
                "hook string exceeds the {}-byte limit",
                MAX_STRING_BYTES
            )));
        }
        write_len(value.len(), "string", out)?;
        out.extend_from_slice(value.as_bytes());
        Ok(())
    }

    fn write_len(length: usize, kind: &str, out: &mut Vec<u8>) -> Result<(), Error> {
        let length = u32::try_from(length)
            .map_err(|_| Error(format!("hook {kind} is too large for the wire format")))?;
        out.extend_from_slice(&length.to_le_bytes());
        Ok(())
    }

    fn read_value(reader: &mut Reader<'_>, depth: usize) -> Result<HookValue, Error> {
        if depth > MAX_DEPTH {
            return Err(Error("hook value nesting exceeds the depth limit".into()));
        }
        match reader.byte()? {
            UNIT => Ok(HookValue::Unit),
            INT => Ok(HookValue::Int(i64::from_le_bytes(reader.array()?))),
            UINT => Ok(HookValue::UInt(u64::from_le_bytes(reader.array()?))),
            FLOAT => Ok(HookValue::Float(f64::from_bits(u64::from_le_bytes(
                reader.array()?,
            )))),
            BOOL => match reader.byte()? {
                0 => Ok(HookValue::Bool(false)),
                1 => Ok(HookValue::Bool(true)),
                _ => Err(Error("invalid boolean in hook wire value".into())),
            },
            STRING => Ok(HookValue::Str(reader.string()?)),
            ARRAY => {
                let length = reader.length("array")?;
                let mut values = Vec::with_capacity(length.min(1024));
                for _ in 0..length {
                    values.push(read_value(reader, depth + 1)?);
                }
                Ok(HookValue::Array(values))
            }
            MAP => {
                let length = reader.length("map")?;
                let mut entries = Vec::with_capacity(length.min(1024));
                for _ in 0..length {
                    let key = reader.string()?;
                    let value = read_value(reader, depth + 1)?;
                    entries.push((key, value));
                }
                Ok(HookValue::Map(entries))
            }
            BYTES => {
                let length = reader.length("byte buffer")?;
                Ok(HookValue::Bytes(reader.take(length)?.to_vec()))
            }
            tag => Err(Error(format!("unknown hook wire value tag {tag}"))),
        }
    }

    struct Reader<'a> {
        bytes: &'a [u8],
        offset: usize,
    }

    impl<'a> Reader<'a> {
        fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
            let end = self
                .offset
                .checked_add(length)
                .ok_or_else(|| Error("hook wire length overflows usize".into()))?;
            let value = self
                .bytes
                .get(self.offset..end)
                .ok_or_else(|| Error("truncated hook wire value".into()))?;
            self.offset = end;
            Ok(value)
        }

        fn byte(&mut self) -> Result<u8, Error> {
            self.take(1)?
                .first()
                .copied()
                .ok_or_else(|| Error("internal hook wire reader error for one-byte value".into()))
        }

        fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
            self.take(N)?.try_into().map_err(|_| {
                Error(format!(
                    "internal hook wire reader error for {N}-byte scalar"
                ))
            })
        }

        fn length(&mut self, kind: &str) -> Result<usize, Error> {
            let length = u32::from_le_bytes(self.array()?) as usize;
            if length > MAX_ELEMENTS && matches!(kind, "array" | "map") {
                return Err(Error(format!(
                    "hook {kind} exceeds the {MAX_ELEMENTS}-element limit"
                )));
            }
            if length > MAX_STRING_BYTES && kind == "string" {
                return Err(Error(format!(
                    "hook string exceeds the {MAX_STRING_BYTES}-byte limit"
                )));
            }
            Ok(length)
        }

        fn string(&mut self) -> Result<String, Error> {
            let length = self.length("string")?;
            String::from_utf8(self.take(length)?.to_vec())
                .map_err(|_| Error("hook wire string is not valid UTF-8".into()))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn round_trips_typed_arguments_without_json() {
            let value = HookValue::Array(vec![
                HookValue::Int(-7),
                HookValue::UInt(u64::MAX),
                HookValue::Float(f64::from_bits(0x3ff0_0000_0000_0001)),
                HookValue::Bool(true),
                HookValue::str("terrain"),
                HookValue::Bytes(vec![0, 1, 255]),
                HookValue::map([("nested", HookValue::Unit)]),
            ]);
            let encoded = encode(&value).expect("value must encode");
            assert_eq!(decode(&encoded).expect("value must decode"), value);
        }

        #[test]
        fn rejects_trailing_and_invalid_values() {
            let mut encoded = encode(&HookValue::Unit).expect("unit must encode");
            encoded.push(0);
            assert!(decode(&encoded).is_err());
            assert!(decode(b"bad").is_err());
        }
    }
}

// ── The one interface every language implements ──────────────────────────────

/// The result of a hook invocation: the native value it returned, or an error
/// message (a compile/runtime fault in the scripted implementation).
pub type HookResult = Result<HookValue, HookError>;

/// A hook invocation failure — the scripted implementation faulted (raised, threw,
/// or produced the wrong shape). The message is human-facing (surfaced in a log /
/// diagnostic); callers on convergent paths treat it as "policy unavailable".
#[derive(Clone, Debug)]
pub struct HookError(pub String);

impl std::fmt::Display for HookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for HookError {}

/// One synchronous hook call, with the owner-supplied runtime context.
#[derive(Clone, Copy, Debug)]
pub struct HookInvocation<'a> {
    /// Positional values validated against the declared hook contract.
    pub args: &'a [HookValue],
    /// Clock and ordering facts from the calling owner.
    pub context: RuntimeExecutionContext,
}

impl<'a> HookInvocation<'a> {
    /// Construct a call for a discrete boundary with no classified runtime
    /// owner.
    pub const fn unclassified(args: &'a [HookValue]) -> Self {
        Self {
            args,
            context: RuntimeExecutionContext::unclassified(),
        }
    }

    /// Construct a call using the cycle and clock facts from its owner.
    pub const fn with_context(args: &'a [HookValue], context: RuntimeExecutionContext) -> Self {
        Self { args, context }
    }
}

impl HookInvocation<'_> {
    /// Lower the call to the shared value ABI used by native providers.
    pub fn to_hook_value(self) -> HookValue {
        HookValue::map([
            ("args", HookValue::Array(self.args.to_vec())),
            ("context", runtime_context_hook_value(self.context)),
        ])
    }
}

/// Convert the shared runtime context into the stable hook-facing map.
///
/// Rhai hooks receive this map as `runtime_context`; native providers receive
/// the same map in the invocation wire value. The source remains the typed
/// [`RuntimeExecutionContext`] supplied by the caller.
pub fn runtime_context_hook_value(context: RuntimeExecutionContext) -> HookValue {
    fn label(value: impl std::fmt::Debug) -> HookValue {
        HookValue::str(format!("{value:?}").to_ascii_lowercase())
    }

    fn route_fields(route: lunco_runtime_context::RuntimeRoute) -> Vec<(String, HookValue)> {
        let mut fields = vec![
            ("scope".into(), label(route.scope)),
            ("cycle".into(), label(route.cycle)),
            ("generation".into(), HookValue::UInt(route.generation)),
        ];
        if route.scope != lunco_runtime_context::RuntimeScope::Twin {
            fields.push((
                "owner_id".into(),
                route.owner_id.map_or(HookValue::Unit, HookValue::UInt),
            ));
        }
        fields
    }

    let (scope, cycle, generation, owner_id) = context.route.map_or(
        (
            HookValue::Unit,
            HookValue::Unit,
            HookValue::Unit,
            HookValue::Unit,
        ),
        |route| {
            (
                label(route.scope),
                label(route.cycle),
                HookValue::UInt(route.generation),
                if route.scope == lunco_runtime_context::RuntimeScope::Twin {
                    HookValue::Unit
                } else {
                    route.owner_id.map_or(HookValue::Unit, HookValue::UInt)
                },
            )
        },
    );
    let producer = context.producer.map_or(HookValue::Unit, |producer| {
        let mut fields = route_fields(producer.route);
        fields.push(("sequence".into(), HookValue::UInt(producer.sequence)));
        HookValue::Map(fields)
    });

    let mut fields = vec![
        ("scope", scope),
        ("cycle", cycle),
        ("phase", label(context.phase)),
        ("generation", generation),
        ("clock", label(context.clock)),
        (
            "sequence",
            context.sequence.map_or(HookValue::Unit, HookValue::UInt),
        ),
        ("producer", producer),
        (
            "time_seconds",
            context
                .time_seconds
                .map_or(HookValue::Unit, HookValue::Float),
        ),
        (
            "delta_seconds",
            context
                .delta_seconds
                .map_or(HookValue::Unit, HookValue::Float),
        ),
    ];
    if !context
        .route
        .is_some_and(|route| route.scope == lunco_runtime_context::RuntimeScope::Twin)
    {
        fields.push(("owner_id", owner_id));
        fields.push((
            "target_twin_id",
            context
                .target_twin_id
                .map_or(HookValue::Unit, HookValue::UInt),
        ));
    }
    HookValue::map(fields)
}

/// The single, object-safe interface a scripting backend implements to fill any
/// hook point. One implementation per language services the complete typed
/// invocation, including its runtime context.
pub trait ScriptHook: Send + Sync + 'static {
    /// Invoke the hook and return its value or a runtime/contract error.
    fn invoke(&self, invocation: &HookInvocation<'_>) -> HookResult;
}

/// Declare one hook contract with a small, repeatable owner-side syntax.
///
/// The macro is intentionally only for the Rust-owned seam contract. Policy
/// source and entry-point metadata are loaded from authored manifests at
/// runtime with [`HookRegistry::bind_policy`]. The declaration is submitted to
/// the shared catalog at link time, so the owner writes it exactly where the
/// hook id and ABI are defined; no application-composition list is required.
#[macro_export]
macro_rules! declare_hook {
    (
        id: $id:expr_2021,
        owner: $owner:expr_2021,
        description: $description:expr_2021,
        signature: [$($parameter:ident : $parameter_type:ident),* $(,)?],
        output: $output:ident,
        deterministic: $deterministic:expr_2021,
        required: $required:expr_2021,
        installable: $installable:expr_2021 $(,)?
    ) => {
        $crate::__inventory::submit! {
            $crate::HookDeclaration {
                id: $id,
                owner: $owner,
                description: $description,
                parameters: &[
                    $(
                        $crate::HookParameterDeclaration {
                            name: stringify!($parameter),
                            value_type: $crate::HookValueType::$parameter_type,
                        }
                    ),*
                ],
                output: $crate::HookValueType::$output,
                deterministic: $deterministic,
                required: $required,
                installable: $installable,
            }
        }
    };
}

// ── Registry (one per App, generation-tracked; declarations are link-collected)

/// A registered hook: its id, which backend authored it, whether it is safe for
/// convergent/replicated use (see the crate-level determinism contract), and the
/// callable itself.
pub struct RegisteredHook {
    /// Unique id the hook is invoked by (e.g. `"merge.concurrent_cmp"`).
    pub id: String,
    /// Implementation backend, for discovery: `"rhai"`, `"rust"`, `"python"`, …
    pub backend: String,
    /// `true` ⇒ the hook is a pure function of its args and identical on every
    /// peer, so a convergent consumer (merge) may use it. `false` ⇒ local-only.
    pub deterministic: bool,
    /// The callable.
    pub hook: Arc<dyn ScriptHook>,
}

/// Discovery record for a registered hook (id + backend + determinism), for a
/// `ListHooks` API surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookInfo {
    pub id: String,
    pub backend: String,
    pub deterministic: bool,
}

/// A type in the closed `HookValue` ABI.
///
/// The variants intentionally describe the boundary, rather than a Rhai or
/// serde representation. `ArrayOfString`, `ArrayOfMap`, and `StringOrUnit`
/// capture the compound shapes used by current hooks without falling back to
/// an unstructured signature string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookValueType {
    /// No value (`()` in Rhai).
    Unit,
    /// Signed integer.
    Int,
    /// Unsigned 64-bit integer.
    UInt,
    /// 64-bit floating-point number.
    Float,
    /// Boolean.
    Bool,
    /// UTF-8 string.
    String,
    /// Ordered array with an unspecified element type.
    Array,
    /// String-keyed map.
    Map,
    /// An owned byte buffer.
    Bytes,
    /// Ordered array of strings.
    ArrayOfString,
    /// Ordered array of maps.
    ArrayOfMap,
    /// A string or the unit value.
    StringOrUnit,
    /// An unconstrained value, used only where a future extension has no
    /// closed ABI yet.
    Any,
}

impl HookValueType {
    /// Stable lower-case spelling used by API and Rhai reflection.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unit => "unit",
            Self::Int => "int",
            Self::UInt => "u64",
            Self::Float => "float",
            Self::Bool => "bool",
            Self::String => "string",
            Self::Array => "array",
            Self::Map => "map",
            Self::Bytes => "bytes",
            Self::ArrayOfString => "array<string>",
            Self::ArrayOfMap => "array<map>",
            Self::StringOrUnit => "string|unit",
            Self::Any => "any",
        }
    }
}

/// One named positional parameter in a hook function signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookParameterDeclaration {
    /// Rhai-facing parameter name.
    pub name: &'static str,
    /// Closed type accepted at the hook boundary.
    pub value_type: HookValueType,
}

/// One owned hook parameter for runtime reflection consumers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookParameter {
    /// Rhai-facing parameter name.
    pub name: String,
    /// Closed type accepted at the hook boundary.
    pub value_type: HookValueType,
}

/// A link-collected hook contract submitted by [`declare_hook!`].
///
/// Static string fields keep the declaration link-time friendly and avoid
/// allocating or initializing a Bevy/serde value in every owner crate. The
/// runtime catalog converts these to owned records for API/Rhai consumers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookDeclaration {
    /// Stable hook id used by [`HookRegistry::invoke`].
    pub id: &'static str,
    /// Crate or subsystem that owns the decision point.
    pub owner: &'static str,
    /// Human-readable purpose of the decision point.
    pub description: &'static str,
    /// Named positional inputs and their closed ABI types.
    pub parameters: &'static [HookParameterDeclaration],
    /// Returned closed ABI type.
    pub output: HookValueType,
    /// Whether the contract may be used on a convergent/replicated path.
    pub deterministic: bool,
    /// Whether an implementation is required for operation.
    pub required: bool,
    /// Whether a runtime policy may install or replace the implementation.
    pub installable: bool,
}

#[doc(hidden)]
pub use inventory as __inventory;

inventory::collect!(HookDeclaration);

/// The contract of a hook point, independent of whether an implementation is
/// currently installed.
///
/// This intentionally uses only owned strings and primitive values. The hook
/// substrate remains usable by headless and low-level crates, so it does not
/// depend on Bevy, serde, a scripting language, or a domain crate. The
/// owner crate supplies these declarations next to the hook definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookDescriptor {
    /// Stable hook id used by [`HookRegistry::invoke`].
    pub id: String,
    /// Crate or subsystem that owns the decision point.
    pub owner: String,
    /// Human-readable purpose of the decision point.
    pub description: String,
    /// Named positional inputs and their closed ABI types.
    pub parameters: Vec<HookParameter>,
    /// Returned closed ABI type.
    pub output: HookValueType,
    /// Whether the contract may be used on a convergent/replicated path.
    pub deterministic: bool,
    /// Whether an implementation is required for this seam to operate.
    ///
    /// Keep this false unless the owning mechanism genuinely cannot make
    /// progress without a policy. A missing optional policy is a visible
    /// unconfigured state, not a reason to invent a Rust fallback.
    pub required: bool,
    /// Whether a runtime policy may install or replace the implementation.
    pub installable: bool,
}

/// Active authored policy metadata associated with a hook seam.
///
/// This is separate from [`HookDescriptor`] because policy source is loaded
/// from the application or Twin asset set at runtime; it is not a Rust-owned
/// property of the low-level hook contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookPolicyBinding {
    /// Relative source asset used by the active policy.
    pub policy_file: String,
    /// Entry function compiled from [`policy_file`].
    pub policy_entry: String,
}

/// One row in the complete hook reflection catalog.
///
/// A declared hook with no backend is still a real hook point: its owner has
/// exposed the seam, but no implementation is active. An installed hook with
/// `declared == false` is an explicitly dynamic extension and is reported as
/// such instead of being made to look like a documented built-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookCatalogEntry {
    /// Stable hook id.
    pub id: String,
    /// Declared owner, or `runtime` for an undeclared dynamic extension.
    pub owner: String,
    /// Contract description, or an explicit undeclared-extension description.
    pub description: String,
    /// Declared named positional parameters, or an empty list for a dynamic extension.
    pub parameters: Vec<HookParameter>,
    /// Declared output type, or [`HookValueType::Any`] for a dynamic extension.
    pub output: HookValueType,
    /// Authored policy source, when one is associated with the seam.
    pub policy_file: Option<String>,
    /// Authored policy entry function, when one is associated with the seam.
    pub policy_entry: Option<String>,
    /// Determinism contract of the declared or installed implementation.
    pub deterministic: bool,
    /// Whether the owner says an implementation is required for operation.
    pub required: bool,
    /// Whether this seam can be installed through the policy registration API.
    pub installable: bool,
    /// Whether the owner declared this hook contract.
    pub declared: bool,
    /// Whether an implementation is installed now.
    pub installed: bool,
    /// Backend of the installed implementation, if any.
    pub backend: Option<String>,
}

/// One application's installed hook implementations and policy bindings.
///
/// Each App owns exactly one registry, so two simulation worlds in one process
/// cannot install, replace or remove each other's policies. The handle is an
/// `Arc`: owners clone it into asynchronous jobs instead of reaching for process
/// state. Declared contracts are link-time facts and stay shared through
/// [`descriptor`]; only installed state lives here.
#[derive(Clone, Default)]
#[cfg_attr(feature = "bevy", derive(bevy_ecs::resource::Resource))]
pub struct HookRegistry {
    inner: Arc<HookRegistryState>,
}

/// The registry that holds the active Twin's installed policy hooks. The App
/// that loads Twin policies publishes its own [`HookRegistry`] handle here; a
/// presentation World that presents another World's Twin holds that World's
/// handle, so its presentation consumers invoke the Twin's hooks.
#[derive(Clone)]
#[cfg_attr(feature = "bevy", derive(bevy_ecs::resource::Resource))]
pub struct TwinHookRegistry(pub HookRegistry);

#[derive(Default)]
struct HookRegistryState {
    hooks: RwLock<HashMap<String, Arc<RegisteredHook>>>,
    policies: RwLock<HashMap<String, HookPolicyBinding>>,
    generation: AtomicU64,
}

impl std::fmt::Debug for HookRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HookRegistry")
            .field("generation", &self.generation())
            .finish_non_exhaustive()
    }
}

impl HookRegistry {
    /// Whether two handles name the same registry.
    pub fn same_registry(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    fn hooks_read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<String, Arc<RegisteredHook>>> {
        self.inner
            .hooks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn hooks_write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, Arc<RegisteredHook>>> {
        self.inner
            .hooks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn bump_generation(&self) {
        self.inner.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Register (or hot-replace) a hook by its [`RegisteredHook::id`]. Bumps the
    /// generation. Returns the id, for convenience.
    pub fn register(&self, hook: RegisteredHook) -> String {
        let id = hook.id.clone();
        self.hooks_write().insert(id.clone(), Arc::new(hook));
        self.bump_generation();
        id
    }

    /// Register a hook only when no implementation currently occupies its id.
    ///
    /// The returned [`Arc`] is the registration identity that can later be
    /// passed to [`Self::unregister_if`]. This is the atomic admission primitive
    /// for dynamic providers; a check followed by [`Self::register`] would allow
    /// two providers to race and silently replace one another.
    pub fn register_if_vacant(&self, hook: RegisteredHook) -> Result<Arc<RegisteredHook>, String> {
        let id = hook.id.clone();
        let hook = Arc::new(hook);
        let mut hooks = self.hooks_write();
        if hooks.contains_key(&id) {
            return Err(format!("hook `{id}` already has an active implementation"));
        }
        hooks.insert(id, Arc::clone(&hook));
        drop(hooks);
        self.bump_generation();
        Ok(hook)
    }

    /// Remove a hook, if present. Bumps the generation.
    pub fn unregister(&self, id: &str) {
        if self.hooks_write().remove(id).is_some() {
            self.bump_generation();
        }
    }

    /// Remove a hook only when the registry still contains the exact
    /// registration supplied by the caller.
    ///
    /// Dynamic providers use this at Twin teardown. Comparing registration
    /// identity prevents an old provider from removing a newer implementation
    /// that replaced the same hook id while it was active.
    pub fn unregister_if(&self, id: &str, expected: &Arc<RegisteredHook>) -> bool {
        let removed = {
            let mut hooks = self.hooks_write();
            hooks
                .get(id)
                .is_some_and(|current| Arc::ptr_eq(current, expected))
                .then(|| hooks.remove(id))
                .flatten()
        };
        let was_removed = removed.is_some();
        drop(removed);
        if was_removed {
            self.bump_generation();
        }
        was_removed
    }

    /// Associate the active authored policy source with a hook seam.
    ///
    /// Policy loading is dynamic and may replace this binding when a Twin opens
    /// or a policy source is reloaded. It does not alter the hook implementation
    /// or its generation; [`Self::register`] and [`Self::unregister`] own that
    /// state transition.
    pub fn bind_policy(&self, id: impl Into<String>, binding: HookPolicyBinding) {
        self.inner
            .policies
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.into(), binding);
    }

    /// Remove active policy metadata for a seam.
    pub fn unbind_policy(&self, id: &str) {
        self.inner
            .policies
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
    }

    /// The registered hook under `id`, if any (clones the `Arc`; cheap).
    pub fn get(&self, id: &str) -> Option<Arc<RegisteredHook>> {
        self.hooks_read().get(id).cloned()
    }

    /// Invoke a hook at a discrete boundary with no classified runtime owner.
    ///
    /// The backend receives an explicit unclassified context; it must not infer
    /// a clock from process state. Owners inside a runtime cycle use
    /// [`Self::invoke_with_context`] instead.
    pub fn invoke_unclassified(&self, id: &str, args: &[HookValue]) -> Option<HookResult> {
        self.invoke_with_context(id, args, RuntimeExecutionContext::unclassified())
    }

    /// Invoke a hook with the cycle and clock facts supplied by its owner.
    /// `None` means the implementation is unavailable; `Some(Err)` means the
    /// installed hook faulted or returned an invalid contract value.
    pub fn invoke_with_context(
        &self,
        id: &str,
        args: &[HookValue],
        context: RuntimeExecutionContext,
    ) -> Option<HookResult> {
        self.invoke(id, &HookInvocation { args, context })
    }

    /// Invoke a registered hook call after validating its declared argument and
    /// result types.
    pub fn invoke(&self, id: &str, invocation: &HookInvocation<'_>) -> Option<HookResult> {
        self.get(id).map(|hook| hook.invoke(invocation))
    }

    /// Monotonic registry generation — changes on every register/unregister.
    /// A consumer can compare it against a cached value to detect hot-reloads.
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Relaxed)
    }

    /// Discovery index of every registered hook, sorted by id.
    pub fn index(&self) -> Vec<HookInfo> {
        let mut v: Vec<HookInfo> = self
            .hooks_read()
            .values()
            .map(|h| HookInfo {
                id: h.id.clone(),
                backend: h.backend.clone(),
                deterministic: h.deterministic,
            })
            .collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }

    /// Complete reflection catalog of declared seams and this registry's
    /// installed extensions, sorted by id.
    pub fn catalog(&self) -> Vec<HookCatalogEntry> {
        let declared = inventory::iter::<HookDeclaration>
            .into_iter()
            .map(|declaration| (declaration.id.to_owned(), describe(declaration)))
            .collect::<HashMap<_, _>>();
        let policies = self
            .inner
            .policies
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let installed = self.hooks_read().clone();

        let mut ids = declared.keys().cloned().collect::<Vec<_>>();
        ids.extend(
            policies
                .keys()
                .filter(|id| !declared.contains_key(*id))
                .cloned(),
        );
        ids.extend(
            installed
                .keys()
                .filter(|id| !declared.contains_key(*id))
                .cloned(),
        );
        ids.sort_unstable();

        ids.into_iter()
            .map(|id| match (declared.get(&id), installed.get(&id)) {
                (Some(descriptor), hook) => HookCatalogEntry {
                    id: id.clone(),
                    owner: descriptor.owner.clone(),
                    description: descriptor.description.clone(),
                    parameters: descriptor.parameters.clone(),
                    output: descriptor.output,
                    policy_file: policies.get(&id).map(|p| p.policy_file.clone()),
                    policy_entry: policies.get(&id).map(|p| p.policy_entry.clone()),
                    deterministic: hook
                        .map(|hook| hook.deterministic)
                        .unwrap_or(descriptor.deterministic),
                    required: descriptor.required,
                    installable: descriptor.installable,
                    declared: true,
                    installed: hook.is_some(),
                    backend: hook.map(|hook| hook.backend.clone()),
                },
                (None, Some(hook)) => HookCatalogEntry {
                    id: id.clone(),
                    owner: if policies.contains_key(&id) {
                        "policy"
                    } else {
                        "runtime"
                    }
                    .into(),
                    description: if policies.contains_key(&id) {
                        "Runtime policy has no declared hook contract"
                    } else {
                        "Undeclared runtime hook extension"
                    }
                    .into(),
                    parameters: Vec::new(),
                    output: HookValueType::Any,
                    policy_file: policies.get(&id).map(|p| p.policy_file.clone()),
                    policy_entry: policies.get(&id).map(|p| p.policy_entry.clone()),
                    deterministic: hook.deterministic,
                    required: false,
                    installable: true,
                    declared: false,
                    installed: true,
                    backend: Some(hook.backend.clone()),
                },
                (None, None) => {
                    let policy = policies
                        .get(&id)
                        .expect("hook catalog id came from one registry");
                    HookCatalogEntry {
                        id,
                        owner: "policy".into(),
                        description: "Runtime policy has no declared hook contract".into(),
                        parameters: Vec::new(),
                        output: HookValueType::Any,
                        policy_file: Some(policy.policy_file.clone()),
                        policy_entry: Some(policy.policy_entry.clone()),
                        deterministic: false,
                        required: false,
                        installable: true,
                        declared: false,
                        installed: false,
                        backend: None,
                    }
                }
            })
            .collect()
    }
}

fn describe(declaration: &HookDeclaration) -> HookDescriptor {
    HookDescriptor {
        id: declaration.id.into(),
        owner: declaration.owner.into(),
        description: declaration.description.into(),
        parameters: declaration
            .parameters
            .iter()
            .map(|parameter| HookParameter {
                name: parameter.name.into(),
                value_type: parameter.value_type,
            })
            .collect(),
        output: declaration.output,
        deterministic: declaration.deterministic,
        required: declaration.required,
        installable: declaration.installable,
    }
}

/// The declared contract under `id`, if any. Contracts are link-time owner
/// declarations, identical for every registry in the process.
pub fn descriptor(id: &str) -> Option<HookDescriptor> {
    inventory::iter::<HookDeclaration>
        .into_iter()
        .find(|declaration| declaration.id == id)
        .map(describe)
}

impl RegisteredHook {
    /// Invoke this captured implementation with the registry's typed contract.
    /// An asynchronous owner retains the registration selected with its inputs;
    /// later policy replacement cannot change the callable halfway through a job.
    pub fn invoke(&self, invocation: &HookInvocation<'_>) -> HookResult {
        let id = self.id.as_str();
        if let Err(error) = invocation.context.validate() {
            return Err(HookError(format!(
                "hook '{id}' received an invalid runtime execution context: {error}"
            )));
        }
        let contract = descriptor(id);
        if let Some(contract) = &contract {
            if invocation.args.len() != contract.parameters.len() {
                return Err(HookError(format!(
                    "hook '{id}' expects {} argument(s), received {}",
                    contract.parameters.len(),
                    invocation.args.len()
                )));
            }
            for (index, (argument, parameter)) in
                invocation.args.iter().zip(&contract.parameters).enumerate()
            {
                if !matches_value_type(parameter.value_type, argument) {
                    return Err(HookError(format!(
                        "hook '{id}' argument {} ('{}') expects {}, received {}",
                        index,
                        parameter.name,
                        parameter.value_type.as_str(),
                        argument.type_name()
                    )));
                }
            }
        }
        let result = self.hook.invoke(invocation);
        result.and_then(|value| {
            let Some(contract) = &contract else {
                return Ok(value);
            };
            if matches_value_type(contract.output, &value) {
                Ok(value)
            } else {
                Err(HookError(format!(
                    "hook '{id}' must return {}, received {}",
                    contract.output.as_str(),
                    value.type_name()
                )))
            }
        })
    }
}

fn matches_value_type(expected: HookValueType, value: &HookValue) -> bool {
    match (expected, value) {
        (HookValueType::Unit, HookValue::Unit)
        | (HookValueType::Int, HookValue::Int(_))
        | (HookValueType::UInt, HookValue::UInt(_))
        | (HookValueType::Float, HookValue::Float(_))
        | (HookValueType::Bool, HookValue::Bool(_))
        | (HookValueType::String, HookValue::Str(_))
        | (HookValueType::Array, HookValue::Array(_))
        | (HookValueType::Map, HookValue::Map(_))
        | (HookValueType::Bytes, HookValue::Bytes(_))
        | (HookValueType::StringOrUnit, HookValue::Unit)
        | (HookValueType::StringOrUnit, HookValue::Str(_))
        | (HookValueType::Any, _) => true,
        (HookValueType::ArrayOfString, HookValue::Array(values)) => values
            .iter()
            .all(|value| matches!(value, HookValue::Str(_))),
        (HookValueType::ArrayOfMap, HookValue::Array(values)) => values
            .iter()
            .all(|value| matches!(value, HookValue::Map(_))),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn captured_registration_keeps_implementation_and_context_validation() {
        let hooks = HookRegistry::default();
        const ID: &str = "test.captured.registration";
        hooks.register(RegisteredHook {
            id: ID.into(),
            backend: "rust".into(),
            deterministic: true,
            hook: Arc::new(AddHook),
        });
        let captured = hooks.get(ID).unwrap();
        hooks.register(RegisteredHook {
            id: ID.into(),
            backend: "rust".into(),
            deterministic: true,
            hook: Arc::new(CountCallsHook(Arc::new(AtomicUsize::new(0)))),
        });
        let args = [HookValue::Int(2), HookValue::Int(3)];
        assert_eq!(
            captured
                .invoke(&HookInvocation::unclassified(&args))
                .unwrap(),
            HookValue::Int(5)
        );
        let mut invalid = RuntimeExecutionContext::unclassified();
        invalid.time_seconds = Some(f64::NAN);
        assert!(
            captured
                .invoke(&HookInvocation::with_context(&args, invalid))
                .is_err()
        );
        hooks.unregister(ID);
    }

    /// A native (Rust) hook that returns the sum of two int args — proves the
    /// registry works with a non-scripted `ScriptHook` too.
    struct AddHook;
    impl ScriptHook for AddHook {
        fn invoke(&self, invocation: &HookInvocation<'_>) -> HookResult {
            let a = invocation
                .args
                .first()
                .and_then(HookValue::as_i64)
                .unwrap_or(0);
            let b = invocation
                .args
                .get(1)
                .and_then(HookValue::as_i64)
                .unwrap_or(0);
            Ok(HookValue::Int(a + b))
        }
    }

    struct CountCallsHook(Arc<AtomicUsize>);

    impl ScriptHook for CountCallsHook {
        fn invoke(&self, _invocation: &HookInvocation<'_>) -> HookResult {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(HookValue::Unit)
        }
    }

    #[test]
    fn register_invoke_and_discover() {
        let hooks = HookRegistry::default();
        let gen0 = hooks.generation();
        hooks.register(RegisteredHook {
            id: "test.add".into(),
            backend: "rust".into(),
            deterministic: true,
            hook: Arc::new(AddHook),
        });
        assert!(
            hooks.generation() > gen0,
            "register must bump the generation"
        );

        // An absent implementation is observable as None; the owning seam
        // decides whether that is valid.
        assert!(hooks.invoke_unclassified("test.missing", &[]).is_none());

        // Present hook runs.
        let out = hooks.invoke_unclassified("test.add", &[HookValue::Int(2), HookValue::Int(40)]);
        assert_eq!(out.unwrap().unwrap(), HookValue::Int(42));

        // Discovery reflects the determinism flag.
        let info = hooks
            .index()
            .into_iter()
            .find(|i| i.id == "test.add")
            .unwrap();
        assert_eq!(info.backend, "rust");
        assert!(info.deterministic);

        hooks.unregister("test.add");
        assert!(hooks.get("test.add").is_none());
    }

    #[test]
    fn invalid_clock_context_is_rejected_before_hook_execution() {
        let hooks = HookRegistry::default();
        const ID: &str = "test.invalid-runtime-context";
        let calls = Arc::new(AtomicUsize::new(0));
        hooks.register(RegisteredHook {
            id: ID.into(),
            backend: "rust".into(),
            deterministic: true,
            hook: Arc::new(CountCallsHook(Arc::clone(&calls))),
        });

        let invalid = RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(RuntimeRoute::application(RuntimeCycle::Ui)),
            phase: RuntimePhase::Evaluation,
            clock: RuntimeClock::Simulation,
            time_seconds: Some(1.0),
            delta_seconds: Some(1.0 / 60.0),
            sequence: Some(1),
            producer: None,
        };
        let result = hooks
            .invoke_with_context(ID, &[], invalid)
            .expect("hook is installed");
        let error = result.expect_err("mismatched clock must fault the invocation");
        assert!(
            error
                .to_string()
                .contains("does not match the runtime cycle")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        hooks.unregister(ID);
    }

    #[test]
    fn hookvalue_accessors() {
        let m = HookValue::map([
            ("lamport", HookValue::Int(7)),
            ("author", HookValue::str("peer-1")),
        ]);
        assert_eq!(m.get("lamport").and_then(HookValue::as_i64), Some(7));
        assert_eq!(m.get("author").and_then(HookValue::as_str), Some("peer-1"));
        assert_eq!(m.get("missing"), None);
        assert_eq!(HookValue::Float(1.0).as_i64(), None);
        assert_eq!(HookValue::Bool(true).as_i64(), None);
        assert_eq!(
            HookValue::Bytes(vec![1, 2]).as_bytes(),
            Some([1, 2].as_slice())
        );
    }

    #[test]
    fn exact_registration_teardown_does_not_remove_a_replacement() {
        let hooks = HookRegistry::default();
        let registration = hooks
            .register_if_vacant(RegisteredHook {
                id: "test.identity".into(),
                backend: "native:test".into(),
                deterministic: false,
                hook: Arc::new(AddHook),
            })
            .expect("identity registration must be vacant");
        hooks.register(RegisteredHook {
            id: "test.identity".into(),
            backend: "replacement".into(),
            deterministic: false,
            hook: Arc::new(AddHook),
        });
        assert!(!hooks.unregister_if("test.identity", &registration));
        assert_eq!(hooks.get("test.identity").unwrap().backend, "replacement");
        hooks.unregister("test.identity");
    }

    #[test]
    fn registries_isolate_installed_hooks_and_policies() {
        let first = HookRegistry::default();
        let second = HookRegistry::default();
        first.register(RegisteredHook {
            id: "test.isolated".into(),
            backend: "rust".into(),
            deterministic: true,
            hook: Arc::new(AddHook),
        });
        first.bind_policy(
            "test.isolated",
            HookPolicyBinding {
                policy_file: "first.rhai".into(),
                policy_entry: "decide".into(),
            },
        );

        assert!(second.get("test.isolated").is_none());
        assert_eq!(second.generation(), 0);
        assert!(
            second
                .catalog()
                .iter()
                .all(|entry| entry.id != "test.isolated")
        );
        assert!(first.clone().same_registry(&first));
        assert!(!first.same_registry(&second));

        second.register(RegisteredHook {
            id: "test.isolated".into(),
            backend: "second".into(),
            deterministic: false,
            hook: Arc::new(AddHook),
        });
        second.unregister("test.isolated");
        assert_eq!(first.get("test.isolated").unwrap().backend, "rust");
        let row = first
            .catalog()
            .into_iter()
            .find(|entry| entry.id == "test.isolated")
            .unwrap();
        assert_eq!(row.policy_file.as_deref(), Some("first.rhai"));
    }
}
