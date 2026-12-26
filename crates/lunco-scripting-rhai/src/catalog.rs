//! Scripting authoring catalog — the discoverability surface.
//!
//! A single `ScriptingCatalog` query that aggregates *everything* a script can
//! call, so editors (completion / hover / signature help), agents, and docs have
//! one source of truth instead of stitching together `DiscoverSchema` +
//! `ListToolLibraries` + tribal knowledge of the built-in verbs.
//!
//! The catalog is the data layer; wiring it into the editor's autocomplete is a
//! separate (UI) step. Returns:
//!   - `verbs`   — the world-bridge built-ins (`cmd`/`get`/`query`/…) + signatures.
//!   - `hooks`   — the lifecycle and policy entrypoints a scenario *defines*
//!     (`task`, `mission`, `on_event`, …).
//!   - `prelude` — ergonomic helpers authored in `prelude.rhai` (name + params).
//!   - `tools`   — registered `name::fn` tool libraries (incl. file-loaded ones).
//!   - `commands`— every reflected API command (the `cmd("…")` targets) + fields.
//!   - `queries` — every registered read-only provider.
//!   - `reflection` — reflected component/resource types and their fields, with
//!     writable flags derived from the same converter used by `set()`.
//!
//! `ScriptComplete { prefix, limit? }` is the lightweight completion query over
//! this same surface. UI/LSP clients can consume it without reimplementing the
//! matcher.

use bevy::ecs::reflect::{ReflectComponent, ReflectResource};
use bevy::prelude::*;
use bevy::reflect::TypeInfo;
use lunco_api::queries::{
    ApiQueryError, ApiQueryProvider, ApiQueryRegistry, ApiQueryResult, ApiVisibility,
};
use lunco_api_core::{
    ApiErrorCode, ApiQueryParameterSchema, ApiQuerySchema, ApiValue, api_value,
    api_value_from_serializable,
};
use std::collections::BTreeMap;

fn query_ok(value: ApiValue) -> ApiQueryResult {
    Ok(Some(value))
}

fn query_error(code: ApiErrorCode, message: impl Into<String>) -> ApiQueryResult {
    Err(ApiQueryError::new(code, message))
}

fn workspace_twin_selector(name: &str, type_name: &str) -> bool {
    lunco_scripting_bridge_core::is_workspace_twin_selector(name, type_name)
}

const SCRIPTING_CATALOG_SECTIONS: &[&str] = &[
    "verbs",
    "hooks",
    "policy_hooks",
    "policy_status",
    "prelude",
    "tools",
    "commands",
    "queries",
    "reflection",
];

fn requested_catalog_sections(params: &ApiValue) -> Result<Vec<&'static str>, ApiQueryError> {
    let Some(value) = params.get("sections") else {
        return Ok(SCRIPTING_CATALOG_SECTIONS.to_vec());
    };
    let ApiValue::Array(values) = value else {
        return Err(ApiQueryError::new(
            ApiErrorCode::DeserializationError,
            "ScriptingCatalog: `sections` must be a non-empty array of section names",
        ));
    };
    if values.is_empty() {
        return Err(ApiQueryError::new(
            ApiErrorCode::DeserializationError,
            "ScriptingCatalog: `sections` must be a non-empty array of section names",
        ));
    }

    let mut sections = Vec::with_capacity(values.len());
    for value in values {
        let Some(name) = value.as_str() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "ScriptingCatalog: each section name must be a string",
            ));
        };
        let Some(section) = SCRIPTING_CATALOG_SECTIONS
            .iter()
            .copied()
            .find(|section| *section == name)
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!(
                    "ScriptingCatalog: unknown section `{name}`; expected one of {}",
                    SCRIPTING_CATALOG_SECTIONS.join(", ")
                ),
            ));
        };
        if !sections.contains(&section) {
            sections.push(section);
        }
    }
    Ok(sections)
}

fn twin_scoped_script() -> bool {
    lunco_scripting_bridge_core::execution_context()
        .route
        .is_some_and(|route| route.scope == lunco_core::RuntimeScope::Twin)
}

fn redact_twin_command_selectors(commands: &mut [lunco_api_core::CommandSchema]) {
    for command in commands {
        command
            .fields
            .retain(|field| !workspace_twin_selector(&field.name, &field.type_name));
    }
}

fn redact_twin_query_selectors(queries: &mut [ApiQuerySchema]) {
    for query in queries {
        if let Some(parameters) = query.parameters.as_mut() {
            parameters.retain(|parameter| {
                !workspace_twin_selector(&parameter.name, &parameter.type_name)
            });
        }
        query.exactly_one_of.retain(|group| {
            !group
                .iter()
                .any(|name| lunco_scripting_bridge_core::is_workspace_twin_selector_name(name))
        });
        query.response = None;
    }
}

fn scripting_catalog_query_schema() -> ApiQuerySchema {
    ApiQuerySchema {
        name: "ScriptingCatalog".to_owned(),
        description: Some(
            "Discover the scripting authoring surface. Request selected sections when consuming the result from Rhai; the full catalog is intended for application-level discovery.".to_owned(),
        ),
        parameters: Some(vec![ApiQueryParameterSchema {
            name: "sections".to_owned(),
            type_name: "array<string>".to_owned(),
            required: false,
            description: "Optional non-empty list of catalog sections to return. Omit to return the full catalog.".to_owned(),
            allowed_values: Some(
                SCRIPTING_CATALOG_SECTIONS
                    .iter()
                    .map(|section| (*section).to_owned())
                    .collect(),
            ),
        }]),
        exactly_one_of: Vec::new(),
        response: Some(format!(
            "Selected sections from: {}",
            SCRIPTING_CATALOG_SECTIONS.join(", ")
        )),
    }
}

fn required_field<'a>(value: &'a ApiValue, name: &str) -> Result<&'a ApiValue, ApiQueryError> {
    value.get(name).ok_or_else(|| {
        ApiQueryError::new(
            ApiErrorCode::InternalError,
            format!("scripting catalog entry is missing `{name}`"),
        )
    })
}

fn required_str<'a>(value: &'a ApiValue, name: &str) -> Result<&'a str, ApiQueryError> {
    required_field(value, name)?.as_str().ok_or_else(|| {
        ApiQueryError::new(
            ApiErrorCode::InternalError,
            format!("scripting catalog field `{name}` is not a string"),
        )
    })
}

fn push_completion(
    candidates: &mut Vec<(String, ApiValue)>,
    prefix: &str,
    label: String,
    value: ApiValue,
) {
    if label.to_ascii_lowercase().starts_with(prefix) {
        candidates.push((label, value));
    }
}

#[derive(Clone)]
struct NativeVerbEntry {
    name: String,
    signature: String,
    returns: String,
    doc: Option<&'static str>,
}

/// Derive native call signatures from the exact Engine registration path used
/// to build scenario runtimes. Human descriptions remain curated by name, but
/// a documented verb with no runtime registration is an authoring-catalog
/// error instead of a stale callable claim.
fn native_verb_entries() -> Result<Vec<NativeVerbEntry>, ApiQueryError> {
    let mut entries = Vec::new();
    let mut documented = BTreeMap::new();
    for (name, returns, doc) in VERB_DOCS {
        if documented.insert(*name, (*returns, *doc)).is_some() {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                format!("duplicate Rhai verb documentation for `{name}`"),
            ));
        }
    }

    for signature in lunco_scripting_rhai_world::world_bridge::world_native_function_signatures() {
        let Some((name, _)) = signature.split_once('(') else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                format!("Rhai runtime registered a malformed function signature `{signature}`"),
            ));
        };
        if name.contains("::") {
            continue;
        }
        let (returns, doc) = documented
            .get(name)
            .copied()
            .map(|(returns, doc)| (returns.to_owned(), Some(doc)))
            .unwrap_or_else(|| {
                let return_type = signature
                    .rsplit_once(" -> ")
                    .map_or("()", |(_, return_type)| return_type);
                (return_type.to_owned(), None)
            });
        entries.push(NativeVerbEntry {
            name: name.to_owned(),
            signature: signature.clone(),
            returns,
            doc,
        });
    }

    entries.sort_unstable_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.signature.cmp(&right.signature))
    });
    entries.dedup_by(|left, right| left.name == right.name && left.signature == right.signature);

    let registered_names = entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect::<std::collections::HashSet<_>>();
    if let Some((missing, _, _)) = VERB_DOCS
        .iter()
        .find(|(name, _, _)| !registered_names.contains(name))
    {
        return Err(ApiQueryError::new(
            ApiErrorCode::InternalError,
            format!("documented Rhai verb `{missing}` has no runtime registration"),
        ));
    }
    Ok(entries)
}

/// Curated descriptions and product return-type labels for public native
/// verbs. Callable signatures are read from the runtime registration schema.
const VERB_DOCS: &[(&str, &str, &str)] = &[
    (
        "parse_toml",
        "map",
        "Parse TOML text into typed values; datetime values retain their canonical string spelling.",
    ),
    (
        "http_request",
        "integer request id",
        "Native. `http_request(url)` GETs, `http_request(url, body)` POSTs and `http_request(method, url, body)` sends any method to any http or https URL. A string body is sent as text, another value as JSON, unit as none; the response is at most 1 MiB.",
    ),
    (
        "declare_dataset",
        "string dataset id",
        "Native. `declare_dataset(key, entry)` declares or replaces a dataset of the calling Twin with Assets.toml fields (name, url, dest, sha256, version, extract, process); fetch it with RequestDataset. Twin cache only; lasts until the Twin closes.",
    ),
    (
        "http_result",
        "map | ()",
        "Native. Poll a Twin HTTP request. Unit while pending; consumes the terminal response.",
    ),
    (
        "parse_csv",
        "array",
        "`parse_csv(text)` / `parse_csv(text, #{ delimiter, header })`: with a header (default) an array of maps from column to text, without one an array of arrays. A malformed row, an unequal field count or a duplicate column throws an error naming the line.",
    ),
    (
        "to_csv",
        "string",
        "`to_csv(rows, columns)`: CSV text with a header of `columns`, one line per map, quoted where needed. A missing or unlisted key, or a map/array value, throws.",
    ),
    (
        "parse_jsonl",
        "array",
        "`parse_jsonl(text)`: one JSON value per line. An empty or invalid line throws an error naming it.",
    ),
    (
        "to_jsonl",
        "string",
        "`to_jsonl(values)`: each value as one compact JSON line.",
    ),
    (
        "period_totals",
        "array",
        "`period_totals([[unix_s, value], ...], #{ of, unit, max_gap_s, boundary_s, period_s, duplicates, late })`: totals over equal UTC periods, a day when `period_s` is omitted. `of` is `increment` or `counter`, `duplicates` is `reject`, `first` or `last`, `late` is `reject`, `drop` or `sort`. Each entry is `#{ start_unix_s, end_unix_s, total, unit, coverage, resets, complete }`; `total` is unit for a period without samples.",
    ),
    (
        "twin_read",
        "integer read id",
        "Native. `twin_read(path)` / `twin_read(path, max_bytes)` read a UTF-8 file of the calling Twin on a worker (default limit 4 MiB, at most 16 MiB). The path is Twin-relative and cannot leave the Twin or read `.lunco/`.",
    ),
    (
        "twin_read_result",
        "map | ()",
        "Native. Poll a Twin file read. Unit while pending; consumes `#{ ok, text, error }`.",
    ),
    (
        "celestial_bodies",
        "array",
        "Native. Every body of the celestial registry: `#{ id, name, radius_m, gm, soi_radius_m, parent_id, spins }`.",
    ),
    (
        "celestial_body",
        "map | ()",
        "Native. `celestial_body(id)` / `celestial_body(name)`: one registry body, or unit.",
    ),
    (
        "site_frame",
        "map | ()",
        "Native. The scene's site frame: `#{ body_id, body, radius_m, lat, lon, height }`, or unit without exactly one SiteAnchor on a known body.",
    ),
    (
        "site_position",
        "[x, y, z] | ()",
        "Native. Site-frame position of `#{ lat, lon, height }` or `[lat, lon, height]`; the exact inverse of `site_geolocation`.",
    ),
    (
        "site_positions",
        "array",
        "Native. `site_positions(points)`: `site_position` for many points with one world read. An invalid point throws an error naming its index.",
    ),
    (
        "site_geolocation",
        "map | ()",
        "Native. `#{ lat, lon, height }` of a site-frame `[x, y, z]`.",
    ),
    (
        "site_geolocations",
        "array",
        "Native. `site_geolocations(positions)`: `site_geolocation` for many positions with one world read.",
    ),
    (
        "geodetic_to_body_fixed",
        "[x, y, z]",
        "`geodetic_to_body_fixed(point, radius_m)`: body-fixed Cartesian metres of a point on a sphere.",
    ),
    (
        "body_fixed_to_geodetic",
        "map",
        "`body_fixed_to_geodetic([x, y, z], radius_m)`: the inverse, `#{ lat, lon, height }`.",
    ),
    (
        "great_circle_distance",
        "float metres",
        "`great_circle_distance(a, b, radius_m)`: surface distance between two points along the great circle of a sphere; heights are ignored.",
    ),
    (
        "wrap_lon",
        "float degrees",
        "`wrap_lon(deg)`: a longitude in (-180, 180].",
    ),
    (
        "cmd",
        "#{ id: u64, ok, status, data, error }",
        "WRITE. Fire a command by name through ApiCommandEvent — every #[Command] is reachable with no per-command binding. `status` is applied, rejected, failed, or pending; `data` carries command-specific result data (a spawned gid, stdout, etc.). A command the window World owns returns pending: its outcome arrives as the `command_settled` event, whose value is #{ id, command, ok, status, error }, and a refusal is also logged and shown in Recent Events. Use command_result(id) when any other deferred owner has not finished yet.",
    ),
    (
        "command_available",
        "bool",
        "READ. Resolve an exact public command name on this host. Dispatch checks authority and target state.",
    ),
    (
        "command_result",
        "#{ id, ok, status, data, error }",
        "READ. Get the shared terminal result of a prior cmd() call. Deferred commands remain status=pending until their owner records applied, rejected, or failed; do not treat acceptance as applied. A command routed to the other World holds its result here when its `command_settled` event is delivered.",
    ),
    (
        "get",
        "value | ()",
        "READ. Generic reflection read of a live component field. Vectors come back as [x,y,z] arrays; () if absent.",
    ),
    (
        "set",
        "bool",
        "LOCAL WRITE. The mirror of get(): write a supported value straight onto a reflected component field (native → reflect, no JSON). This is host-side tuning, not the authoritative/replicated/undoable command bus; it is authority-gated and false on bad path/type.",
    ),
    (
        "get_setting",
        "value | ()",
        "READ. Reflection read of a global Resource field — settings/config live in resources, not components. () if absent.",
    ),
    (
        "get_twin_setting",
        "value | ()",
        "READ. Read a scalar project-owned setting from the active Twin manifest. () when the Twin or key is absent.",
    ),
    (
        "get_exposure",
        "value | ()",
        "READ. Read one raw scalar from the generic engine exposure registry. Presentation policy belongs in Rhai; () means the producer or property is unavailable.",
    ),
    (
        "input_binding",
        "string | ()",
        "READ. Resolve a semantic input binding from the active user settings. Authored scenarios use this for current labels; () means the intent is unbound.",
    ),
    (
        "set_setting",
        "bool",
        "LOCAL WRITE. The resource twin of set(): tune a supported reflect-registered Resource field from a host-authoritative scenario. Use cmd() for authoritative, replicated, or undoable changes. false on bad path/type.",
    ),
    (
        "set_twin_setting",
        "bool",
        "WRITE. Persist a scalar project-owned setting on the active Twin through SetTwinSetting. false when no Twin is active or the key/value is invalid.",
    ),
    (
        "query",
        "value | ()",
        "READ. Invoke a registered ApiQueryProvider by name (Raycast, Nearest, …). Successful data is returned directly; no-data is (); failures return #{ok:false,status,code,error}, where status distinguishes not_found, invalid, unauthorized, rejected, and failed. A query the other World serves is rejected; use request_query.",
    ),
    (
        "request_query",
        "u64",
        "READ. Request a query by name and return the id its answer is read under with query_answer(id). Reaches queries this World serves (answered at once) and queries the other World serves (answered on a later update).",
    ),
    (
        "query_answer",
        "#{ ok, status, data, code, error }",
        "READ. The answer of a request_query(): status pending until it arrives, ok with data for a provider result, or the query() failure value.",
    ),
    (
        "vadd",
        "Vec3 | [x,y,z] | ()",
        "Pure vector addition. Native Vec3 operands stay in glam; array operands retain the compatibility contract.",
    ),
    (
        "vsub",
        "Vec3 | [x,y,z] | ()",
        "Pure vector subtraction; native Vec3 operands avoid an array round-trip.",
    ),
    (
        "vcross",
        "Vec3 | [x,y,z] | ()",
        "Pure vector cross product; native Vec3 operands stay in glam.",
    ),
    (
        "vscale",
        "Vec3 | [x,y,z] | ()",
        "Pure vector scaling; native Vec3 operands are checked in Rust.",
    ),
    (
        "vlen",
        "f64 | ()",
        "Pure vector length (native Vec3 or array).",
    ),
    (
        "norm_squared",
        "f64 | ()",
        "Pure squared Euclidean norm of one vector (native Vec3 or array).",
    ),
    (
        "vdot",
        "f64 | ()",
        "Pure vector dot product (native Vec3 or array).",
    ),
    (
        "vnorm",
        "Vec3 | [x,y,z] | ()",
        "Pure checked normalization; native Vec3 stays native.",
    ),
    (
        "vcomponent",
        "f64 | ()",
        "`vcomponent(v, index)`: component 0, 1 or 2 of a native Vec3 or array.",
    ),
    (
        "vcosine",
        "f64 | ()",
        "`vcosine(a, b)`: cosine of the angle between two vectors of any non-zero length.",
    ),
    (
        "vangle_rad",
        "f64 | ()",
        "`vangle_rad(a, b)`: unsigned angle in radians between two vectors of any non-zero length.",
    ),
    (
        "vec3",
        "Vec3",
        "Construct a finite native glam DVec3. Invalid values are a script error.",
    ),
    (
        "vec3_from",
        "Vec3",
        "Admit either a finite Vec3 or a three-element array into the native math path; malformed input is an error.",
    ),
    ("vec3_zero", "Vec3", "The native zero vector."),
    (
        "vec3_is_finite",
        "bool",
        "Whether a value is a Vec3 or [x, y, z] of finite numbers.",
    ),
    (
        "vec3_is_valid",
        "bool",
        "Whether a Vec3 or [x, y, z] is finite and has a direction (non-zero length).",
    ),
    (
        "vec3_is_native",
        "bool",
        "Whether a value is a native Vec3 and not an array.",
    ),
    (
        "vec3_array",
        "[x,y,z]",
        "Explicitly lower a native Vec3 at a report/command boundary.",
    ),
    (
        "vec2",
        "Vec2",
        "`vec2(x, y)`: construct a finite native two-component vector.",
    ),
    (
        "vec2_from",
        "Vec2",
        "Admit a finite Vec2 or [x, y]; malformed input is an error.",
    ),
    ("vec2_zero", "Vec2", "The native zero two-component vector."),
    (
        "vec2_array",
        "[x,y]",
        "Lower a native Vec2 at a report/command boundary.",
    ),
    (
        "vec2_is_finite",
        "bool",
        "Whether a native Vec2 holds only finite numbers.",
    ),
    (
        "vec2_is_native",
        "bool",
        "Whether a value is a native Vec2 and not an array.",
    ),
    ("v2add", "Vec2", "Native Vec2 addition."),
    ("v2sub", "Vec2", "Native Vec2 subtraction."),
    (
        "v2scale",
        "Vec2",
        "`v2scale(v, factor)`: native Vec2 scaling.",
    ),
    ("v2dot", "f64", "Native Vec2 dot product."),
    ("v2len", "f64", "Native Vec2 length."),
    (
        "v2norm",
        "Vec2",
        "Native Vec2 normalization; a zero-length vector is an error.",
    ),
    (
        "quat",
        "Quat",
        "`quat(x, y, z, w)`: construct and normalize a finite native glam DQuat. Zero-length input is an error.",
    ),
    (
        "quat_from",
        "Quat",
        "Admit either a finite Quat or an xyzw array into the native orientation path.",
    ),
    (
        "quat_array",
        "[x,y,z,w]",
        "Explicitly lower a native Quat at a report/command boundary.",
    ),
    (
        "quat_identity",
        "Quat",
        "The rotation that changes nothing.",
    ),
    (
        "quat_is_finite",
        "bool",
        "Whether a native Quat holds only finite numbers.",
    ),
    (
        "quat_is_valid",
        "bool",
        "Whether a value is a native Quat that is finite and has a non-zero length; false for an array.",
    ),
    (
        "quat_from_euler_xyz_deg",
        "Quat",
        "Build a native Quat from USD rotateXYZ degrees using the shared Rust Euler convention.",
    ),
    (
        "quat_to_euler_xyz_deg",
        "Vec3",
        "Decompose a native Quat into the shared USD rotateXYZ degree convention.",
    ),
    ("quat_inverse", "Quat", "Checked native quaternion inverse."),
    (
        "quat_from_axis_angle",
        "Quat",
        "`quat_from_axis_angle(axis, radians)`: right-handed rotation about an axis (Vec3, any length but zero).",
    ),
    (
        "quat_from_directions",
        "Quat",
        "quat_from_directions(axis, onto, second_axis, second_onto): the rotation that takes the body direction `axis` exactly onto `onto` and `second_axis` as near to `second_onto` as that allows. Parallel or zero directions are an error.",
    ),
    (
        "transform",
        "Transform",
        "`transform(translation, rotation, scale)`: finite native transform from a Vec3, a Quat and a Vec3.",
    ),
    (
        "transform_identity",
        "Transform",
        "The transform that changes nothing.",
    ),
    (
        "transform_is_finite",
        "bool",
        "Whether a value is a native Transform with finite parts and a valid rotation.",
    ),
    (
        "transform_compose",
        "Transform",
        "`transform_compose(parent, local)`: the local transform expressed in the parent's frame.",
    ),
    (
        "transform_apply_point",
        "Vec3",
        "`transform_apply_point(transform, point)`: scale, rotate, then translate a Vec3.",
    ),
    (
        "coordinate_transform",
        "CoordinateTransform",
        "Bind a rigid Transform to explicit source and target frame identities. Frame scale is rejected; convert units separately.",
    ),
    (
        "framed_position",
        "FramedPosition",
        "Tag a finite native Vec3 position with the coordinate frame in which it is expressed.",
    ),
    (
        "framed_pose",
        "FramedPose",
        "Tag a finite Transform with the coordinate frame in which it is expressed.",
    ),
    (
        "transform_position_between_frames",
        "FramedPosition",
        "Convert a framed position through a CoordinateTransform; mismatched frame identities are errors.",
    ),
    (
        "transform_pose_between_frames",
        "FramedPose",
        "Convert a framed pose through a CoordinateTransform; mismatched frame identities are errors.",
    ),
    (
        "compose_coordinate_transforms",
        "CoordinateTransform",
        "Compose two frame transforms when the first target frame equals the next source frame.",
    ),
    (
        "inverse_coordinate_transform",
        "CoordinateTransform",
        "Reverse a rigid coordinate mapping while swapping its source and target frames.",
    ),
    ("clamp", "f64", "Finite-safe scalar clamp."),
    (
        "qrot",
        "Vec3 | [x,y,z] | ()",
        "`qrot(q, v)`: rotate a vector by a native Quat or xyzw array; mixed/array calls retain the array form.",
    ),
    (
        "angle_deg",
        "f64 | ()",
        "Unsigned angle between directions in degrees.",
    ),
    (
        "yaw_delta_deg",
        "f64 | ()",
        "Signed per-step heading delta in degrees.",
    ),
    (
        "world_pos",
        "[x, y, z] | ()",
        "f64 position in the active simulation frame (site-local on a surface); stable across camera recentering and celestial ancestor motion.",
    ),
    (
        "world_pos3",
        "Vec3 | ()",
        "Native glam position for hot-loop geometry/control code; use vec3_array only when emitting a wire/report value.",
    ),
    (
        "world_pose",
        "#{ pos: Vec3, rot: Quat } | ()",
        "Native position and orientation of an entity from one pose sample.",
    ),
    (
        "nav_command",
        "#{ throttle, steer, brake, arrived } | ()",
        "Compute one authored-capability-aware navigation command through the shared host law; () means the authoritative pose or steering geometry is unavailable and the caller must hold brake.",
    ),
    (
        "publish_scenario_state",
        "()",
        "Publish a typed value under a key for the executing scenario instance; () clears that key.",
    ),
    (
        "scenario_public_state",
        "value | ()",
        "Read a detached snapshot for a host and key; absent or retired publications return (). Simulation reads require declared target access.",
    ),
    (
        "mission_checkpoint_read",
        "string | ()",
        "Read a saved checkpoint by mission namespace and key for the executing mounted host.",
    ),
    (
        "mission_checkpoint_write",
        "()",
        "Save a nonempty checkpoint string for the executing mounted host and mission namespace.",
    ),
    (
        "mission_checkpoint_clear",
        "()",
        "Remove a checkpoint for the executing mounted host and mission namespace.",
    ),
    (
        "usd_types_agree",
        "bool",
        "Whether the source and sink USD attribute types agree under native Sdf role and array rules.",
    ),
    (
        "usd_document_generation",
        "u64 | ()",
        "Read the authoritative USD document generation as a cheap structural invalidation clock; perform detailed topology queries only after it changes.",
    ),
    (
        "geolocation",
        "#{lat, lon, height} | ()",
        "Where on the BODY an entity is — lat/lon in degrees, height in metres (body datum). Works for any positioned entity, including route points, masts, and markers. () when the scene has no SiteAnchor.",
    ),
    (
        "world_forward",
        "[x, y, z] | ()",
        "Unit forward/heading vector in the active simulation frame.",
    ),
    (
        "world_forward3",
        "Vec3 | ()",
        "Native glam heading for hot-loop geometry/control code.",
    ),
    (
        "world_rotation",
        "[x, y, z, w] | ()",
        "Orientation quaternion in the active simulation frame. Derive any axis rhai-side (up/forward/right = quat * unit); feeds tilt/tip-over checks.",
    ),
    (
        "world_rotation_quat",
        "Quat | ()",
        "Native glam orientation for hot-loop geometry/control code; array world_rotation remains the compatibility/report form.",
    ),
    (
        "find",
        "id (i64)",
        "Entity id with the given canonical Name, or -1 if none.",
    ),
    (
        "name",
        "string | ()",
        "The entity's human-readable presentation label; QueryEntity supplies the canonical USD path.",
    ),
    (
        "parent",
        "id | ()",
        "Parent entity id, or () if no parent / parent unregistered.",
    ),
    (
        "children",
        "[id, ...]",
        "Direct, registered child entity ids (empty if none).",
    ),
    (
        "owner_of",
        "i64 | ()",
        "READ. Session currently controlling the entity, if any.",
    ),
    (
        "controller",
        "string | ()",
        "READ. Role of the current controller, if any.",
    ),
    (
        "is_controlled",
        "bool",
        "READ. Whether a control session currently owns the entity.",
    ),
    (
        "list_entities",
        "[#{ id, name, type, pos, catalog_id, input_surface, control_bound, celestial_body }]",
        "Every registered entity with display metadata; `catalog_id` is empty when the entity was not catalog-spawned and `input_surface` reports the authoritative InputPorts readiness.",
    ),
    (
        "add",
        "bool",
        "STRUCTURAL. Insert/replace a reflected component, built from its default + the field map (native → reflect). The C of CRUD; requires the type to register ReflectDefault. false on bad entity/type/field.",
    ),
    (
        "remove",
        "bool",
        "STRUCTURAL. Strip a reflected component from an entity. false if absent.",
    ),
    (
        "despawn",
        "bool",
        "STRUCTURAL. Despawn an entity (+ children); replicates on a networked host. Runtime SPAWN has no generic verb — use cmd(\"SpawnEntity\", #{entry_id, position}) so clients can reconstruct from the catalog.",
    ),
    (
        "emit",
        "bool",
        "Fire a TelemetryEvent on the shared bus; an active scenario receives it on its next eligible pass (fixed Simulation, or paused Lifecycle). The event keeps its producer tick stamp; execution_context() describes the consumer pass. `value` may be a scalar, array, or map and keeps its typed structure.",
    ),
    (
        "bind_policy",
        "#{ id, ok, status, value, error }",
        "PRIVILEGED POLICY. Compile and install an inline Rhai policy into an installable hook seam; requires Operator authority. A rejected replacement removes the old implementation.",
    ),
    (
        "unbind_policy",
        "#{ id, ok, status, value, error }",
        "PRIVILEGED POLICY. Remove exactly the installed policy implementation; it never restores a hidden fallback. Requires Operator authority.",
    ),
    (
        "invoke_hook",
        "#{ id, ok, status, value, error }",
        "READ. Invoke a reflected hook with native Rhai values. `status=unavailable` means no implementation; `status=fault` means an installed policy failed.",
    ),
    (
        "list_hooks",
        "[#{id, owner, description, input, output, policy_file, policy_entry, deterministic, required, installable, declared, installed, backend}]",
        "READ. Reflect every declared hook contract, authored policy binding, and current implementation. `input` and `output` describe the HookValue ABI accepted by invoke_hook.",
    ),
    (
        "policy_status",
        "#{scope, installed, failed, required_failures, error}",
        "READ. Report the last application/Twin policy-set transition, including source/compile failures and whether any failed policy was mandatory.",
    ),
    (
        "subscribe",
        "()",
        "OPTIONAL, call in on_start to filter this scenario's on_event deliveries by exact name. With no subscribe calls, all event names are delivered. Subscriptions affect event selection only; they do not select an execution cycle.",
    ),
    (
        "subscribe_prefix",
        "()",
        "OPTIONAL, call in on_start to include events with this name prefix (e.g. \"enter:\"). Prefix and exact-name subscriptions combine; they do not select an execution cycle.",
    ),
    (
        "sim_tick",
        "i64",
        "Current admitted simulation tick; calling outside the simulation cycle raises a Rhai invocation error.",
    ),
    (
        "solver_configuration_fingerprint",
        "u64 | ()",
        "READ. Fingerprint of the live fixed-step and Avian solver clock profile. Scene and body configuration are identified by their owning document/provider generations.",
    ),
    (
        "dt",
        "f64",
        "Fixed-step integration delta in seconds — multiply rates by this. Calling outside the simulation cycle raises a Rhai invocation error.",
    ),
    (
        "elapsed_seconds",
        "f64",
        "Admitted simulation seconds derived from SimTick; excludes scheduler overstep while a causal barrier is held. Calling outside the simulation cycle raises a Rhai invocation error.",
    ),
    (
        "utc",
        "string | error",
        "READ. Admitted simulation time as ISO 8601 UTC, derived from the mission clock and SimTick, so the same start time gives the same sequence on replay. Calling outside the simulation cycle raises a Rhai invocation error.",
    ),
    (
        "clock_snapshot",
        "map",
        "READ. Snapshot of fixed, virtual, physics, mission, wall, clock-tree, transport, and co-simulation clocks, including active physics-hold reasons. `sim_tick` is the deterministic master; wall time is diagnostic-only. `epoch_jd` and `utc` give the simulation time in TDB and civil UTC.",
    ),
    (
        "execution_context",
        "map",
        "READ. The cycle owner's scope, cycle, phase, clock sample, logical sequence, and optional event producer sequence. Nested Rhai calls inherit this context.",
    ),
    (
        "param",
        "f64 | ()",
        "READ. Read the authored USD `lunco:param:<key>` value from ScriptParams.",
    ),
    (
        "twin_root",
        "string",
        "READ. Absolute root of the active Twin, or an empty string.",
    ),
    (
        "twin_source_identity",
        "string",
        "READ. Stable logical source identity of the active Twin, or an empty string when none is active. Asset operations resolve it to the current mount internally. Use twin_display_name() for UI text.",
    ),
    (
        "twin_address",
        "string",
        "READ. twin_address(\"twin:/rel\") returns the calling script's own Twin address for rel, for commands that take a source address outside an authored layer. USD references (AddPrim, reference arcs) stay `twin:/rel` or layer-relative so they compose under the scene's own mount. Scripts never name their Twin; other addresses pass through unchanged.",
    ),
    (
        "twin_display_name",
        "string",
        "READ. Human-readable active Twin name, or an empty string when none is active.",
    ),
    (
        "asset_source_relative_uri",
        "string | error",
        "READ. Resolve a safe document-relative asset while preserving its stable source identity (for example, twin://mission). This is URI algebra only; it does not read files.",
    ),
    (
        "is_unattended",
        "bool",
        "READ. Whether the current run has no interactive controller.",
    ),
    (
        "rand",
        "f64",
        "Uniform [0,1). DETERMINISTIC — seeded per hook from (entity, tick, hook), so identical on every networked peer and every replay. Use this, never an OS/wall-clock source.",
    ),
    (
        "rand_range",
        "f64",
        "Deterministic uniform float in [lo, hi).",
    ),
    (
        "rand_int",
        "i64",
        "Deterministic uniform integer in [lo, hi) (half-open).",
    ),
];

fn reflected_surface(world: &World) -> Vec<ApiValue> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let mut entries = registry
        .iter()
        .filter_map(|registration| {
            let is_component = registration.data::<ReflectComponent>().is_some();
            let is_resource = registration.data::<ReflectResource>().is_some();
            if !is_component && !is_resource {
                return None;
            }
            let short_type = registration.type_info().type_path_table().short_path();
            registry.get_with_short_type_path(short_type)?;
            let (fields, writable_field) = match registration.type_info() {
                TypeInfo::Struct(info) => {
                    let mut writable = false;
                    let fields = info
                        .iter()
                        .map(|field| {
                            let field_writable =
                                lunco_scripting_rhai_core::values::dynamic_write_supported(
                                    field.type_path(),
                                );
                            writable |= field_writable;
                            api_value!({
                                "name": field.name(),
                                "type": field.type_path(),
                                "readable": true,
                                "writable": field_writable,
                            })
                        })
                        .collect::<Vec<_>>();
                    (fields, writable)
                }
                _ => (Vec::new(), false),
            };
            let type_writable =
                lunco_scripting_rhai_core::values::dynamic_write_supported(short_type);
            Some(api_value!({
                "type": short_type,
                "kind": if is_resource { "resource" } else { "component" },
                "readable": true,
                "writable": (is_component || is_resource) && (type_writable || writable_field),
                "fields": fields,
            }))
        })
        .collect::<Vec<_>>();
    entries.sort_unstable_by(|a, b| {
        a.get("type")
            .and_then(ApiValue::as_str)
            .cmp(&b.get("type").and_then(ApiValue::as_str))
    });
    entries
}

fn prelude_surface(world: &World) -> Vec<ApiValue> {
    let mut engine = rhai::Engine::new();
    // This engine only introspects prelude text already admitted by the shared
    // asset registry. Keep imports fail-closed: completion must not read
    // arbitrary files from the process working directory.
    engine.set_module_resolver(rhai::module_resolvers::StaticModuleResolver::new());
    lunco_hooks_rhai::rhai_limits::apply(&mut engine);
    let Some(sources) = world.get_resource::<lunco_assets_runtime::script_source::ScriptSources>()
    else {
        return Vec::new();
    };
    lunco_scripting_rhai_world::world_bridge::prelude_files_from_sources(
        world.resource::<lunco_hooks::HookRegistry>(),
        sources,
    )
    .ok()
    .and_then(|files| {
        lunco_scripting_rhai_world::world_bridge::compile_prelude_set_for_runtime(&engine, files)
            .ok()
    })
    .map(|ast| {
        let mut functions: Vec<ApiValue> = ast
            .iter_functions()
            .map(|function| {
                api_value!({
                    "name": function.name,
                    "params": function.params,
                })
            })
            .collect();
        functions.sort_by(|a, b| {
            a.get("name")
                .and_then(ApiValue::as_str)
                .cmp(&b.get("name").and_then(ApiValue::as_str))
        });
        functions
    })
    .unwrap_or_default()
}

fn tool_surface(tools: &lunco_tools::ToolRegistry) -> Vec<ApiValue> {
    tools
        .index()
        .into_iter()
        .map(|info| {
            api_value!({
                "name": info.name,
                "backend": info.backend,
                "functions": info.functions,
                "scope": info.scope,
            })
        })
        .collect()
}

fn hook_surface(hooks: &lunco_hooks::HookRegistry) -> Vec<ApiValue> {
    hooks
        .catalog()
        .into_iter()
        .map(|hook| {
            api_value!({
                "id": hook.id,
                "owner": hook.owner,
                "description": hook.description,
                "parameters": hook.parameters.into_iter().map(|parameter| {
                    api_value!({
                        "name": parameter.name,
                        "type": parameter.value_type.as_str(),
                    })
                }).collect::<Vec<_>>(),
                "output": hook.output.as_str(),
                "policy_file": hook.policy_file,
                "policy_entry": hook.policy_entry,
                "deterministic": hook.deterministic,
                "required": hook.required,
                "installable": hook.installable,
                "declared": hook.declared,
                "installed": hook.installed,
                "backend": hook.backend,
            })
        })
        .collect()
}

/// Completion query over the same runtime catalog used by authoring tools.
struct ScriptCompleteProvider;

impl ApiQueryProvider for ScriptCompleteProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ScriptComplete"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let prefix = match params.get("prefix") {
            None => String::new(),
            Some(ApiValue::Str(prefix)) => prefix.to_ascii_lowercase(),
            Some(_) => {
                return query_error(
                    ApiErrorCode::DeserializationError,
                    "ScriptComplete: `prefix` must be a string",
                );
            }
        };
        let limit = match params.get("limit") {
            None => 50,
            Some(ApiValue::Int(limit)) if *limit >= 0 => (*limit as usize).clamp(1, 200),
            Some(ApiValue::UInt(limit)) => (*limit).min(200) as usize,
            Some(_) => {
                return query_error(
                    ApiErrorCode::DeserializationError,
                    "ScriptComplete: `limit` must be an unsigned integer",
                );
            }
        };
        let mut candidates: Vec<(String, ApiValue)> = Vec::new();
        let mut verbs_by_name: BTreeMap<String, (Vec<String>, Option<&'static str>)> =
            BTreeMap::new();
        for entry in native_verb_entries()? {
            let group = verbs_by_name
                .entry(entry.name)
                .or_insert_with(|| (Vec::new(), entry.doc));
            group.0.push(entry.signature);
        }
        for (name, (signatures, doc)) in verbs_by_name {
            push_completion(
                &mut candidates,
                &prefix,
                name.clone(),
                api_value!({
                    "label": name,
                    "kind": "verb",
                    "detail": signatures.join(" | "),
                    "documentation": doc,
                }),
            );
        }
        for (name, doc) in HOOKS {
            push_completion(
                &mut candidates,
                &prefix,
                (*name).to_owned(),
                api_value!({ "label": *name, "kind": "hook", "detail": *doc }),
            );
        }
        for function in prelude_surface(world) {
            let name = required_str(&function, "name")?.to_owned();
            let params = required_field(&function, "params")?.clone();
            push_completion(
                &mut candidates,
                &prefix,
                name.clone(),
                api_value!({ "label": name, "kind": "prelude", "detail": params }),
            );
        }
        for hook in hook_surface(world.resource::<lunco_hooks::HookRegistry>()) {
            let name = required_str(&hook, "id")?.to_owned();
            let parameters = match required_field(&hook, "parameters")? {
                ApiValue::Array(parameters) => parameters,
                _ => {
                    return query_error(
                        ApiErrorCode::InternalError,
                        "scripting hook parameter catalog is not an array",
                    );
                }
            };
            let parameters = parameters
                .iter()
                .map(|parameter| {
                    Ok(format!(
                        "{}: {}",
                        required_str(parameter, "name")?,
                        required_str(parameter, "type")?,
                    ))
                })
                .collect::<Result<Vec<_>, ApiQueryError>>()?
                .join(", ");
            let detail = format!("({parameters}) -> {}", required_str(&hook, "output")?);
            let documentation = required_field(&hook, "description")?.clone();
            push_completion(
                &mut candidates,
                &prefix,
                name.clone(),
                api_value!({
                    "label": name,
                    "kind": "policy-hook",
                    "detail": detail,
                    "documentation": documentation,
                }),
            );
        }
        for tool in tool_surface(world.resource::<lunco_tools::ToolRegistry>()) {
            let namespace = required_str(&tool, "name")?.to_owned();
            let backend = required_str(&tool, "backend")?.to_owned();
            let functions = match required_field(&tool, "functions")? {
                ApiValue::Array(functions) => functions,
                _ => {
                    return query_error(
                        ApiErrorCode::InternalError,
                        "scripting tool function catalog is not an array",
                    );
                }
            };
            for function in functions {
                let Some(signature) = function.as_str() else {
                    return query_error(
                        ApiErrorCode::InternalError,
                        "scripting tool function signature is not a string",
                    );
                };
                let function_name = signature.split('/').next().unwrap_or(signature);
                let label = format!("{namespace}::{function_name}");
                push_completion(
                    &mut candidates,
                    &prefix,
                    label.clone(),
                    api_value!({
                        "label": label,
                        "kind": "tool",
                        "detail": format!("{backend} {signature}"),
                    }),
                );
            }
        }
        let type_registry = world.resource::<AppTypeRegistry>().clone();
        let twin_scope = twin_scoped_script();
        let mut commands = {
            let registry = type_registry.read();
            let visibility = world.get_resource::<ApiVisibility>();
            lunco_api::discover_commands(&registry, visibility)
        };
        if twin_scope {
            redact_twin_command_selectors(&mut commands);
        }
        for command in commands {
            let name = command.name.clone();
            let detail = command
                .fields
                .iter()
                .map(|field| field.name.clone())
                .collect::<Vec<_>>()
                .join(", ");
            push_completion(
                &mut candidates,
                &prefix,
                name.clone(),
                api_value!({ "label": name, "kind": "command", "detail": detail }),
            );
        }
        let mut queries = lunco_api::discover_queries(world.get_resource::<ApiQueryRegistry>());
        if twin_scope {
            redact_twin_query_selectors(&mut queries);
        }
        for query in queries {
            let name = query.name.clone();
            let detail = query
                .description
                .clone()
                .unwrap_or_else(|| "read-only structured provider".to_owned());
            let schema = api_value_from_serializable(&query)?;
            push_completion(
                &mut candidates,
                &prefix,
                name.clone(),
                api_value!({
                    "label": name,
                    "kind": "query",
                    "detail": detail,
                    "schema": schema,
                }),
            );
        }
        for entry in reflected_surface(world) {
            let name = required_str(&entry, "type")?.to_owned();
            let kind = required_field(&entry, "kind")?.clone();
            push_completion(
                &mut candidates,
                &prefix,
                name.clone(),
                api_value!({ "label": name, "kind": kind, "detail": "reflected type" }),
            );
        }
        candidates.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        candidates.truncate(limit);
        let candidates = candidates
            .into_iter()
            .map(|(_, candidate)| candidate)
            .collect::<Vec<_>>();
        query_ok(api_value!({ "prefix": prefix, "candidates": candidates }))
    }
}

/// Lifecycle hooks a persistent scenario *defines* (not verbs it calls).
const HOOKS: &[(&str, &str)] = &[
    (
        "task",
        "fn task(me, ctx) — returns the native task tree; action/predicate leaves are anonymous |me| closures, and the behavior kernel binds this and advances the tree every fixed step.",
    ),
    (
        "mission",
        "fn mission(me, ctx) — returns declarative objectives evaluated alongside the task tree.",
    ),
    (
        "on_start",
        "fn on_start(me, ctx) — called once after per-instance module initialization and declared-input readiness; this is the scenario's ready callback. `me` is the host entity id, `ctx` is the launch context, and `this` is persistent scenario state.",
    ),
    (
        "on_tick",
        "fn on_tick(me, ctx) — test-only fixed-step observer for sampling state and publishing a bounded verdict; production missions use task/events.",
    ),
    (
        "on_stop",
        "fn on_stop(me, ctx) — teardown: called before a hot-reload swaps in a new compile, and when the scenario is detached/despawned (StopScenario). Stop actuators / release here.",
    ),
    (
        "on_event",
        "fn on_event(me, evt, ctx) — react to a TelemetryEvent in this scenario's next eligible pass (fixed Simulation, or paused Lifecycle); the callback does not move to the producer's cycle. evt is #{ name, source, value, severity, timestamp, sim_secs, sim_tick }; execution_context() includes the consumer cycle and producer stamp. `source` is the emitter gid; `value` is the typed payload.",
    ),
];

/// `ScriptingCatalog` → the full authoring surface as one document.
struct ScriptingCatalogProvider;

impl ApiQueryProvider for ScriptingCatalogProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "ScriptingCatalog"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let requested = requested_catalog_sections(params)?;
        let includes = |section: &str| requested.contains(&section);
        let twin_scope = twin_scoped_script();
        let mut fields = Vec::with_capacity(requested.len());

        if includes("verbs") {
            let verbs = native_verb_entries()?
                .into_iter()
                .map(|entry| {
                    api_value!({
                        "name": entry.name,
                        "signature": entry.signature,
                        "returns": entry.returns,
                        "doc": entry.doc,
                    })
                })
                .collect();
            fields.push(("verbs".to_owned(), ApiValue::Array(verbs)));
        }
        if includes("hooks") {
            let hooks = HOOKS
                .iter()
                .map(|(name, doc)| api_value!({ "name": *name, "doc": *doc }))
                .collect();
            fields.push(("hooks".to_owned(), ApiValue::Array(hooks)));
        }
        if includes("policy_hooks") {
            fields.push((
                "policy_hooks".to_owned(),
                ApiValue::Array(hook_surface(world.resource::<lunco_hooks::HookRegistry>())),
            ));
        }
        if includes("prelude") {
            fields.push((
                "prelude".to_owned(),
                ApiValue::Array(prelude_surface(world)),
            ));
        }
        if includes("tools") {
            fields.push((
                "tools".to_owned(),
                ApiValue::Array(tool_surface(world.resource::<lunco_tools::ToolRegistry>())),
            ));
        }
        if includes("commands") {
            let type_registry = world.resource::<AppTypeRegistry>().clone();
            let mut commands = {
                let reg = type_registry.read();
                let visibility = world.get_resource::<ApiVisibility>();
                lunco_api::discover_commands(&reg, visibility)
            };
            if twin_scope {
                redact_twin_command_selectors(&mut commands);
            }
            fields.push((
                "commands".to_owned(),
                api_value_from_serializable(&commands)?,
            ));
        }
        if includes("queries") {
            let mut queries =
                lunco_api::discover_queries(Some(world.resource::<ApiQueryRegistry>()));
            if twin_scope {
                redact_twin_query_selectors(&mut queries);
            }
            fields.push(("queries".to_owned(), api_value_from_serializable(&queries)?));
        }
        if includes("reflection") {
            fields.push((
                "reflection".to_owned(),
                ApiValue::Array(reflected_surface(world)),
            ));
        }
        if includes("policy_status") {
            fields.push((
                "policy_status".to_owned(),
                lunco_scripting_rhai_world::world_bridge::policy_status_value(world),
            ));
        }

        query_ok(ApiValue::Map(fields))
    }

    fn schema(&self) -> ApiQuerySchema {
        scripting_catalog_query_schema()
    }
}

/// Register the authoring-catalog query. Idempotent re: the registry resource.
pub fn register_queries(app: &mut App) {
    app.init_resource::<ApiQueryRegistry>();
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(ScriptingCatalogProvider);
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(ScriptCompleteProvider);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_catalog_signatures_come_from_live_registrations() {
        let entries = native_verb_entries().expect("every documented verb is registered");
        assert!(entries.iter().any(|entry| {
            entry.name == "coordinate_transform"
                && entry.signature.starts_with("coordinate_transform(")
        }));
        assert!(entries.iter().any(|entry| {
            entry.name == "solver_configuration_fingerprint"
                && entry
                    .signature
                    .starts_with("solver_configuration_fingerprint(")
        }));
        assert!(
            entries
                .iter()
                .all(|entry| !entry.signature.contains("signature("))
        );
    }
}
