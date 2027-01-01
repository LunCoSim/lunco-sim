//! `UsdRead` — the composed-read surface shared by the worker-produced
//! [`UsdStageProjectionPlan`](crate::UsdStageProjectionPlan) and the live
//! [`StageView`](crate::view::StageView).
//!
//! This is the **composed-read plane**: every read resolves through PCP, so an
//! extractor sees the values usdview would. Its counterpart is the *authoring*
//! plane — the Document's authored `sdf::Data` layers, read through
//! [`UsdDataExt`](lunco_usd_data::usd_data::UsdDataExt), deliberately pre-composition
//! because "which layer holds this opinion" is a question only it can answer.
//! Two planes, two traits; do not conflate them.
//!
//! **Real-valued reads use the [`real`](UsdRead::real) family, never
//! `scalar::<f64>`/`scalar::<f32>` directly** — a bare typed scalar matches only
//! one authored precision and silently drops a value authored in the other (see
//! [`real`](UsdRead::real)).

use bevy::log::{error, warn};
use bevy::math::DQuat;
use bevy::prelude::Transform;
use openusd::ar::ResolvedPath;
use openusd::sdf::{Path as SdfPath, Value};
use openusd::usd::Stage;
use std::collections::HashSet;

use crate::view::StageView;
use lunco_usd_data::metadata::AttrUiHint;

/// Read binary asset arcs from one authored prim spec in the live stage.
///
/// Unsupported binary formats remain unresolved in native USD composition.
/// Their authored payload/reference is the asset identity; reading it here keeps the render
/// projection live and avoids a second precomputed cache or a custom USD
/// attribute.
fn binary_assets_in_spec(
    stage: &Stage,
    layer_id: &str,
    path: &SdfPath,
) -> anyhow::Result<Vec<String>> {
    let Some(layer) = stage.layer(layer_id) else {
        return Ok(Vec::new());
    };
    let data = layer.data();
    let anchor = ResolvedPath::new(layer_id);
    let mut arcs = Vec::new();

    if let Ok(Some(value)) = data.try_field(path, "references") {
        if let Value::ReferenceListOp(op) = value.as_ref() {
            arcs.extend(
                op.iter()
                    .filter(|reference| !reference.asset_path.is_empty())
                    .map(|reference| reference.asset_path.clone()),
            );
        }
    }
    if let Ok(Some(value)) = data.try_field(path, "payload") {
        match value.as_ref() {
            Value::Payload(payload) if !payload.asset_path.is_empty() => {
                arcs.push(payload.asset_path.clone());
            }
            Value::PayloadListOp(op) => arcs.extend(
                op.iter()
                    .filter(|payload| !payload.asset_path.is_empty())
                    .map(|payload| payload.asset_path.clone()),
            ),
            _ => {}
        }
    }

    let canonical = arcs
        .into_iter()
        .map(|asset_path| lunco_usd_compose::canonicalize_at(&asset_path, Some(&anchor)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(canonical
        .into_iter()
        .filter(|asset_path| lunco_usd_compose::is_binary_asset(asset_path))
        .collect())
}

fn numeric_value_as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Float(value) => Some(f64::from(*value)),
        Value::Double(value) => Some(*value),
        Value::Int(value) => Some(f64::from(*value)),
        Value::Int64(value) => Some(*value as f64),
        _ => None,
    }
}

/// Composed schema and authored-property facts for a prim selected by one
/// candidate query. Carrying these facts with the path lets consumers reuse
/// the same native USD reads instead of probing the prim again.
#[derive(Clone, Debug)]
pub struct UsdReadPrimFacts {
    /// The composed prim path.
    pub path: SdfPath,
    /// Composed schema type, when present.
    pub type_name: Option<String>,
    /// All composed applied API schemas.
    pub api_schemas: Vec<String>,
    /// Whether the prim owns a property with the queried prefix.
    pub has_attr_prefix: bool,
}

/// A composed asset value lacks the contributing layer's canonical identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetIdentifierReadError {
    pub property: String,
    pub authored: String,
    pub reason: String,
}

impl std::fmt::Display for AssetIdentifierReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "asset {} (`{}`) {}",
            self.property, self.authored, self.reason
        )
    }
}
impl std::error::Error for AssetIdentifierReadError {}

/// Canonical identifier of a consumed asset value. An OpenUSD search path in a
/// Twin returns the location chosen by worker preparation: beside its layer
/// when that exists, otherwise from the Twin root.
pub(crate) fn consumed_asset_identifier(
    value: Option<Value>,
    prepared: Option<&lunco_assets_core::asset_path::PreparedAssetPaths>,
    source_layer: Option<&str>,
    prim: &SdfPath,
    name: &str,
) -> Result<Option<String>, AssetIdentifierReadError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let error = |authored: String, reason: String| AssetIdentifierReadError {
        property: format!("{prim}.{name}"),
        authored,
        reason,
    };
    let Some(asset) = value.try_as_asset_path() else {
        return Err(error(
            "non-asset value".to_owned(),
            "has no composed canonical identifier".to_owned(),
        ));
    };
    if asset.asset_path().is_empty() {
        return Ok(Some(String::new()));
    }
    if openusd::sdf::expr::is_expression(asset.as_str()) && asset.evaluated_path().is_none() {
        return Err(error(
            asset.into_string(),
            "has an unevaluated USD asset expression".to_owned(),
        ));
    }
    let Some(source_layer) = source_layer else {
        return Err(error(
            asset.into_string(),
            "has no contributing USD layer".to_owned(),
        ));
    };
    let identifier = lunco_usd_compose::canonicalize_at(
        asset.asset_path(),
        Some(&openusd::ar::ResolvedPath::new(source_layer)),
    )
    .map_err(|failure| error(asset.asset_path().to_owned(), failure.to_string()))?;
    let Some(lunco_assets_core::asset_path::AssetReference::Search {
        identifier,
        authored,
    }) = lunco_assets_core::asset_path::AssetReference::for_asset_value(
        &identifier,
        asset.asset_path(),
    )
    else {
        return Ok(Some(identifier.to_owned()));
    };
    match prepared.and_then(|prepared| prepared.search_resolution(&identifier, &authored)) {
        Some(Ok(path)) => Ok(Some(lunco_assets_core::asset_path::anchor_of(path))),
        Some(Err(failure)) => Err(error(authored, failure.to_string())),
        None => Err(error(
            authored,
            "is a search path with no preparation for this source revision".to_owned(),
        )),
    }
}

/// Composed, default-time reads served by either the worker-produced initial
/// plan or the live canonical `StageView`. Extractors depend on this seam rather
/// than reaching into OpenUSD directly.
pub trait UsdRead {
    /// Worker-prepared native addresses for this exact composed read revision.
    fn native_asset_paths(&self) -> Option<&lunco_assets_core::asset_path::PreparedAssetPaths> {
        None
    }

    /// Composed `typeName` of the prim at `prim` (e.g. `"Cube"`, `"Mesh"`).
    /// Named `type_name` to distinguish it from authoring-layer helpers.
    fn type_name(&self, prim: &SdfPath) -> Option<String>;

    /// Composed USD `kind` metadata of the prim (for example
    /// `"component"`, `"assembly"`, or `"subcomponent"`).
    ///
    /// `kind` is standard prim metadata, not an attribute. Keeping this read
    /// on the composed USD seam preserves opinions from references, variants,
    /// and other composition arcs.
    fn kind(&self, prim: &SdfPath) -> Option<String>;

    /// The default-time composed value of attribute `name` on `prim`, owned.
    fn attr_value(&self, prim: &SdfPath, name: &str) -> Option<Value>;
    /// Layer supplying this asset value, reported by native USD value resolution.
    fn asset_source_layer(
        &self,
        _prim: &SdfPath,
        _name: &str,
        _time: Option<f64>,
    ) -> Option<String> {
        None
    }

    /// Whether a layer authors a value for the composed attribute (OpenUSD
    /// `UsdAttribute::HasAuthoredValue`). A schema fallback is not a value a
    /// scene authored, and neither is a block (`= None`), which returns the
    /// attribute to that fallback.
    fn has_authored_attribute(&self, _prim: &SdfPath, _name: &str) -> bool {
        false
    }

    /// The composed USD `doc` metadata for `prim`, or `None` when no authored
    /// opinion exists. Implementations must resolve the prim's authored stack
    /// in strength order; this is metadata, not a custom attribute namespace.
    fn documentation(&self, prim: &SdfPath) -> Option<String>;

    /// Typed default-time read of attribute `name` on `prim`, via the SAME
    /// `TryFrom<Value>` conversion used by the live reader. Provided.
    fn scalar<T>(&self, prim: &SdfPath, name: &str) -> Option<T>
    where
        T: TryFrom<Value>,
    {
        self.attr_value(prim, name).and_then(|v| v.get::<T>())
    }

    /// The canonical precision-tolerant scalar vec3 read. USD authors the
    /// same semantic vector as fixed-size float/double values or as a vector
    /// array, so callers must not select one Rust representation as a type
    /// contract. The conversion is kept here with the other composed readers
    /// so live and prepared readers cannot drift.
    fn vec3_f64(&self, prim: &SdfPath, name: &str) -> Option<[f64; 3]> {
        if let Some(v) = self.scalar::<[f32; 3]>(prim, name) {
            return Some([v[0] as f64, v[1] as f64, v[2] as f64]);
        }
        if let Some(v) = self.scalar::<[f64; 3]>(prim, name) {
            return Some([v[0], v[1], v[2]]);
        }
        if let Some(v) = self.scalar::<Vec<f32>>(prim, name) {
            if v.len() >= 3 {
                return Some([v[0] as f64, v[1] as f64, v[2] as f64]);
            }
        }
        if let Some(v) = self.scalar::<Vec<f64>>(prim, name) {
            if v.len() >= 3 {
                return Some([v[0], v[1], v[2]]);
            }
        }
        None
    }

    /// The authored USD quaternion at default time, normalized into Bevy's
    /// component order and `f64` precision. USD stores quaternion components as
    /// `(w, x, y, z)` while Bevy exposes `(x, y, z, w)`; keeping that conversion
    /// here means composed readers and editor consumers cannot each get the
    /// order wrong. The stage-to-canonical basis conversion remains the
    /// caller's responsibility because a raw stage read is also needed by
    /// authoring and diagnostics.
    fn quat_d(&self, prim: &SdfPath, name: &str) -> Option<DQuat> {
        match self.attr_value(prim, name)? {
            Value::Quatf(q) => Some(DQuat::from_xyzw(
                q.x as f64, q.y as f64, q.z as f64, q.w as f64,
            )),
            Value::Quatd(q) => Some(DQuat::from_xyzw(q.x, q.y, q.z, q.w)),
            Value::Quath(q) => Some(DQuat::from_xyzw(
                q.x.to_f32() as f64,
                q.y.to_f32() as f64,
                q.z.to_f32() as f64,
                q.w.to_f32() as f64,
            )),
            _ => None,
        }
    }

    /// The composed USD declaration of an attribute, including its role and
    /// array shape (`color3f[]`, `point3f`, `quatd`, ...).
    ///
    /// This must come from USD's composed `typeName` field, not from the Rust
    /// value variant: OpenUSD intentionally decodes `color3f`, `point3f`, and
    /// `vector3f` into the same `Vec3f` value. Editors and keyframe authors
    /// need the declaration to preserve that semantic role and cardinality.
    fn attr_type_name(&self, prim: &SdfPath, name: &str) -> Option<String>;

    /// The text of a `string`- **or** `token`-typed attribute.
    ///
    /// USD has three textual value types — `string`, `token`, `asset` — and they are
    /// *distinct* `sdf::Value` variants. `scalar::<String>` matches `Value::String`
    /// alone, so it reads a `token` as `None`. That is not a hypothetical: a reader
    /// asking a schema-declared `token` for a `String` gets `None` for every prim in
    /// the scene, silently — and a look that never binds is a default-grey surface,
    /// not an error.
    ///
    /// A `token` is USD's interned enum-ish string (`"shader"`, `"dem"`, `"rock"`) and
    /// a `string` is free text; which one a property is, is the *schema's* call, not
    /// the reader's. So a reader that wants the text should say so, and this is how —
    /// via openusd's own [`Value::as_str`], the same coercion the `upAxis` read below
    /// uses. It is one documented coercion, not a fallback chain: there is exactly one
    /// place a textual value comes from.
    ///
    /// Use [`asset`](Self::asset) for an `asset`-typed property — not because this
    /// could not read it, but because an asset reference is a different *thing* from a
    /// token, and the call site should say which it means.
    ///
    /// Provided.
    fn text(&self, prim: &SdfPath, name: &str) -> Option<String> {
        self.attr_value(prim, name)
            .and_then(|v| v.as_str().map(str::to_string))
    }

    /// The authored path of an `asset`-typed attribute, as a plain string.
    ///
    /// USD's `asset` is its own value type (`@shaders/wheel.wesl@`), NOT a `string`.
    /// The distinction is load-bearing: only an `asset` is seen by USD's asset
    /// resolver, and only an `asset` is discoverable by anything that walks a layer
    /// looking for the files a scene depends on — asset-sync's reference closure, a
    /// packaging step, `usdzip`. A shader path smuggled in a `string` travels
    /// nowhere: the scene references a `.wesl` that does not ship with it.
    ///
    /// `scalar::<String>` will NOT read one — the value is `Value::AssetPath`, so a
    /// `String` extraction returns `None`. That is the whole reason this exists: the
    /// type is the contract, and a reader that quietly accepted both would let the
    /// wrong one keep working. This authoring read returns the authored path;
    /// I/O consumers use [`Self::asset_identifier`] for the composed layer anchor.
    fn asset(&self, prim: &SdfPath, name: &str) -> Option<String> {
        self.attr_value(prim, name)
            .and_then(|v| v.try_as_asset_path())
            .map(|a| a.into_string())
    }

    /// Canonical load identifier anchored by the strongest default opinion.
    /// Payload existence is handled at the asset boundary. Missing provenance,
    /// including unanchored time samples, rejects rather than using a root guess.
    fn asset_identifier(
        &self,
        prim: &SdfPath,
        name: &str,
    ) -> Result<Option<String>, AssetIdentifierReadError> {
        consumed_asset_identifier(
            self.attr_value(prim, name),
            self.native_asset_paths(),
            self.asset_source_layer(prim, name, None).as_deref(),
            prim,
            name,
        )
    }

    /// A real scalar tolerant of `float`, `double`, `int`, or `int64` authoring,
    /// as `f64`.
    ///
    /// `scalar::<f64>` matches only a `Double` opinion, so a value authored in the
    /// other precision — a gain authored `float` to match the `float` port it
    /// scales, a georeference metre offset, a hand-authored `float radius`, or
    /// an integer-valued range — reads as `None` and is silently dropped. Every
    /// real-valued read should use this, not `scalar::<f64>`. Provided.
    fn real(&self, prim: &SdfPath, name: &str) -> Option<f64> {
        self.attr_value(prim, name)
            .as_ref()
            .and_then(numeric_value_as_f64)
    }

    /// The ARRAY counterpart of [`text`](Self::text): a `token[]` **or** `string[]`.
    ///
    /// Same trap, one dimension up, and a nastier one — an array read that misses
    /// yields an *empty* vec, which most call sites treat as "not authored" and
    /// substitute a default for. So the wrong element type does not fail, it silently
    /// selects fallback behaviour for every entry. Returns empty when unauthored or
    /// not a textual array. Provided.
    fn texts(&self, prim: &SdfPath, name: &str) -> Vec<String> {
        match self.attr_value(prim, name) {
            // A `Token` is interned, so it is its own type rather than a `String`;
            // `to_string` is the same coercion `prim_type_name` uses.
            Some(Value::TokenVec(v)) => v.iter().map(ToString::to_string).collect(),
            Some(Value::StringVec(v)) => v,
            _ => Vec::new(),
        }
    }

    /// The ARRAY counterpart of [`real`](Self::real): a `double[]` **or** `float[]`.
    ///
    /// Every real-valued array read should use this rather than
    /// `scalar::<Vec<f64>>`, for the reason given on [`texts`](Self::texts):
    /// precision mismatch degrades to "unauthored", not to an error. Provided.
    fn reals(&self, prim: &SdfPath, name: &str) -> Vec<f64> {
        match self.attr_value(prim, name) {
            Some(Value::DoubleVec(v)) => v,
            Some(Value::FloatVec(v)) => v.into_iter().map(f64::from).collect(),
            _ => Vec::new(),
        }
    }

    /// A 3-vector array tolerant of authored precision — `point3f[]`, `float3[]`,
    /// `normal3f[]`, `vector3f[]`, `color3f[]` (all `Vec3fVec`) **or** their `…3d[]`
    /// double-precision spellings (`Vec3dVec`).
    ///
    /// Point arrays are the one place authors reach for `double` most naturally,
    /// because coordinates feel like they deserve the precision — and a strict
    /// `scalar::<Vec<[f32; 3]>>` drops exactly those, reporting the attribute as
    /// absent. Doubles are narrowed to `f32`, which is what mesh and curve consumers
    /// want. Provided.
    fn points3(&self, prim: &SdfPath, name: &str) -> Vec<[f32; 3]> {
        match self.attr_value(prim, name) {
            Some(Value::Vec3fVec(v)) => v.into_iter().map(|p| [p.x, p.y, p.z]).collect(),
            Some(Value::Vec3dVec(v)) => v
                .into_iter()
                .map(|p| [p.x as f32, p.y as f32, p.z as f32])
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The 2-vector counterpart of [`points3`](Self::points3) — `texCoord2f[]`,
    /// `float2[]` (both `Vec2fVec`) **or** their double spellings `texCoord2d[]` /
    /// `double2[]` (`Vec2dVec`).
    ///
    /// This exists for `primvars:st`. UV sets are the one array where the authoring
    /// tool, not the author, picks the precision: Maya and Houdini both emit
    /// `texCoord2d[]` by default while Blender's USD exporter emits `texCoord2f[]`.
    /// A strict `scalar::<Vec<[f32; 2]>>` reads the double spelling as "no UVs", and
    /// the mesh builder's documented response to absent UVs is to substitute a ZEROED
    /// UV set — so the texture is not missing, it is sampled entirely at (0,0) and the
    /// whole surface takes on one flat colour. That reads as a material bug, which is
    /// the wrong place to look. Doubles are narrowed to `f32`, which is what a Bevy
    /// `ATTRIBUTE_UV_0` wants. Provided.
    fn points2(&self, prim: &SdfPath, name: &str) -> Vec<[f32; 2]> {
        match self.attr_value(prim, name) {
            Some(Value::Vec2fVec(v)) => v.into_iter().map(|p| [p.x, p.y]).collect(),
            Some(Value::Vec2dVec(v)) => v.into_iter().map(|p| [p.x as f32, p.y as f32]).collect(),
            _ => Vec::new(),
        }
    }

    /// The [`real`](Self::real) counterpart for `f32` consumers (mesh sizes, shader
    /// params, physics gains). Tolerant of `double`/`float`/`int`/`int64`
    /// authoring, so a value is not dropped by a strict typed scalar read. The
    /// ONE tolerant scalar read: every float-like attribute goes through here
    /// (or [`real_f32_at`](Self::real_f32_at) when animated).
    /// Provided.
    fn real_f32(&self, prim: &SdfPath, name: &str) -> Option<f32> {
        self.real(prim, name).map(|value| value as f32)
    }

    /// Read a boolean attribute, accepting USD's native `bool` and integer
    /// spellings used by some exporters. Integer authoring follows the usual
    /// USD convention: zero is false and any non-zero value is true.
    /// Provided.
    fn boolean(&self, prim: &SdfPath, name: &str) -> Option<bool> {
        match self.attr_value(prim, name)? {
            Value::Bool(value) => Some(value),
            Value::Int(value) => Some(value != 0),
            Value::Int64(value) => Some(value != 0),
            _ => None,
        }
    }

    /// The timeSamples-or-default [`real`](Self::real) — precision-tolerant sibling
    /// of [`scalar_at`](Self::scalar_at) for animated real channels. Provided.
    fn real_at(&self, prim: &SdfPath, name: &str, time: f64) -> Option<f64> {
        self.attr_value_at(prim, name, time)
            .as_ref()
            .and_then(numeric_value_as_f64)
    }

    /// The `f32` timeSamples-or-default tolerant read — [`real_f32`](Self::real_f32)
    /// at a time code, with the same `float`/`double`/`int`/`int64` tolerance.
    /// Provided.
    fn real_f32_at(&self, prim: &SdfPath, name: &str, time: f64) -> Option<f32> {
        self.real_at(prim, name, time).map(|value| value as f32)
    }

    /// Whether `prim` applies the named API schema (its composed `apiSchemas`) —
    /// the physics extractor's body/collider/terrain detection read
    /// (`PhysicsRigidBodyAPI` / `PhysicsCollisionAPI` / `LunCoTerrainAPI`).
    fn has_api_schema(&self, prim: &SdfPath, schema: &str) -> bool;

    /// All composed applied API schemas on `prim`, in OpenUSD's resolved order.
    /// Snapshot readers need the complete set so a worker-produced plan cannot
    /// silently omit a schema that a later extractor asks for.
    fn api_schemas(&self, prim: &SdfPath) -> Vec<String>;

    /// First composed target of **relationship** `name` on `prim`, as a path
    /// string (e.g. a joint's `physics:body0`). Composed = PCP-translated.
    ///
    /// A relationship ONLY. It does not fall back to an attribute *connection* of
    /// the same name — those are different USD concepts and conflating them is a
    /// trap: a relationship is an untyped namespace link (`physics:body0`,
    /// `material:binding`), while a connection is a typed dataflow edge on an
    /// attribute (`outputs:surface`, `inputs:diffuseColor`). Reading one where the
    /// author wrote the other used to "work", which meant a scene could author the
    /// WRONG one and never find out. Use
    /// [`connection_source`](Self::connection_source) for connections.
    fn rel_target(&self, prim: &SdfPath, name: &str) -> Option<String>;

    /// All composed targets of relationship `name`, preserving USD list-op
    /// order. Relationship cardinality is part of the authored contract; a
    /// reader must not silently select the first target when a singular link
    /// has been authored more than once.
    fn rel_targets(&self, prim: &SdfPath, name: &str) -> Vec<SdfPath>;

    /// Names of composed relationship properties on `prim`.
    ///
    /// This keeps snapshot readers and live readers on the same relationship
    /// discovery path. Consumers that need a relationship should ask for the
    /// composed property here, rather than maintaining a list of schema names.
    /// Empty and schema-declared relationships are included; absent prims and
    /// native enumeration failures return errors.
    fn relationship_names(&self, prim: &SdfPath) -> Result<Vec<String>, String>;

    /// **All** composed connection sources of attribute `name` on `prim` — the
    /// full `connectionPaths` list (fan-in), as path strings, in list order. The
    /// co-sim wiring derivation needs *every* source on an `inputs:` attr (a
    /// fan-in sink sums multiple producers). Empty when the attribute carries no
    /// authored connections.
    fn connections(&self, prim: &SdfPath, name: &str) -> Vec<String>;

    /// First composed connection source of **attribute** `name` on `prim` — the
    /// single-producer read (`outputs:surface` on a Material, `inputs:diffuseColor`
    /// on a Shader). The connection counterpart of
    /// [`rel_target`](Self::rel_target). Provided.
    fn connection_source(&self, prim: &SdfPath, name: &str) -> Option<String> {
        self.connections(prim, name).into_iter().next()
    }

    /// Immediate composed prim children of `prim`.
    fn children(&self, prim: &SdfPath) -> Vec<SdfPath>;

    /// Expand the standard USD collection membership query for `prim`.
    /// Implementations retain USD's collection semantics; callers do not
    /// reconstruct includes/excludes or subtree expansion themselves.
    fn collection_members(
        &self,
        prim: &SdfPath,
        instance_name: &str,
    ) -> Result<Vec<SdfPath>, String>;

    /// Select members from active, defined, non-abstract prims enumerated by
    /// this reader at the same revision. Preserve candidate order.
    fn collection_members_among_prims(
        &self,
        prim: &SdfPath,
        instance_name: &str,
        candidates: &[SdfPath],
    ) -> Result<Vec<SdfPath>, String> {
        let members: HashSet<_> = self
            .collection_members(prim, instance_name)?
            .into_iter()
            .collect();
        Ok(candidates
            .iter()
            .filter(|path| members.contains(*path))
            .cloned()
            .collect())
    }

    /// Every live composed prim path (active, defined, non-abstract), in
    /// traversal order — the set a per-stage scan iterates. On the live stage
    /// this is `Stage::traverse`.
    fn prim_paths(&self) -> Vec<SdfPath>;

    /// Every composed prim path matching any listed schema type or applied API
    /// schema, in composed traversal order. The default filters the live path
    /// set; prepared readers can answer from their immutable schema indexes.
    fn prim_paths_matching(&self, type_names: &[&str], api_schemas: &[&str]) -> Vec<SdfPath> {
        if type_names.is_empty() && api_schemas.is_empty() {
            return Vec::new();
        }

        self.prim_paths()
            .into_iter()
            .filter(|prim| {
                let matches_type = if type_names.is_empty() {
                    false
                } else {
                    let composed_type = self.type_name(prim);
                    type_names
                        .iter()
                        .any(|type_name| composed_type.as_deref() == Some(*type_name))
                };
                matches_type
                    || api_schemas
                        .iter()
                        .any(|schema| self.has_api_schema(prim, schema))
            })
            .collect()
    }

    /// Read the schema and property facts for every prim matching any supplied
    /// schema type, applied API schema, or authored property prefix. One native
    /// pass returns both the candidates and the facts consumers need to
    /// classify them.
    fn prim_schema_facts_matching(
        &self,
        type_names: &[&str],
        api_schemas: &[&str],
        attr_prefix: &str,
    ) -> Vec<UsdReadPrimFacts> {
        if type_names.is_empty() && api_schemas.is_empty() && attr_prefix.is_empty() {
            return Vec::new();
        }

        self.prim_paths()
            .into_iter()
            .filter_map(|path| {
                let type_name = self.type_name(&path);
                let applied = self.api_schemas(&path);
                let has_attr_prefix =
                    !attr_prefix.is_empty() && self.any_attr_with_prefix(&path, attr_prefix);
                let matches_type = type_name
                    .as_deref()
                    .is_some_and(|name| type_names.contains(&name));
                let matches_api = applied
                    .iter()
                    .any(|name| api_schemas.contains(&name.as_str()));
                (matches_type || matches_api || has_attr_prefix).then_some(UsdReadPrimFacts {
                    path,
                    type_name,
                    api_schemas: applied,
                    has_attr_prefix,
                })
            })
            .collect()
    }

    /// The leaf names of every authored property on `prim` (e.g.
    /// `"primvars:baseColor"`, `"xformOp:translate"`) — the set the shader
    /// authoring pass enumerates to apply arbitrary `primvars:*`. On the live
    /// stage this is `Prim::property_names`.
    fn attr_names(&self, prim: &SdfPath) -> Vec<String>;

    /// Whether `prim` authors ANY property whose name begins with `prefix` —
    /// the namespace-membership question, without materialising the names.
    ///
    /// Asked per candidate prim on hot paths (the cosim wiring pass tests every
    /// `outputs:` sink for `collection:components:` before treating it as a
    /// domain-network root), where [`attr_names`](Self::attr_names) would build
    /// a `Vec<String>` per call only to drop it. The default is that same read,
    /// so an implementation only overrides it to go faster, never to answer
    /// differently.
    fn any_attr_with_prefix(&self, prim: &SdfPath, prefix: &str) -> bool {
        self.attr_names(prim)
            .iter()
            .any(|name| name.starts_with(prefix))
    }

    /// The composed value of attribute `name` on `prim` at time code `time` —
    /// resolved from the strongest value source (local `timeSamples`, value
    /// clips, arc `timeSamples`, then the `default` opinion), samples
    /// interpolated. The transform decoders read at `time = 0.0` for static
    /// geometry.
    fn attr_value_at(&self, prim: &SdfPath, name: &str, time: f64) -> Option<Value>;

    /// The canonical local transform at `time`, already converted from the
    /// stage's authored units/axis. Live readers delegate to OpenUSD's
    /// Xformable implementation; prepared readers return the worker-produced
    /// value used for initial projection.
    /// Canonical double-precision transform for physical geometry consumers.
    fn local_transform_matrix_d_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<bevy::math::DMat4>, crate::TransformReadError>;

    /// Native reset-stack fact, independent of the sentinel's position.
    fn resets_xform_stack(&self, prim: &SdfPath) -> Result<bool, crate::TransformReadError>;

    /// Native ordered-stack variation, including suffixed transform ops.
    fn transform_might_be_time_varying(
        &self,
        prim: &SdfPath,
    ) -> Result<bool, crate::TransformReadError>;

    fn local_transform_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<Transform>, crate::TransformReadError>;

    /// Native Imageable purpose, including nearest authored ancestor opinions.
    fn purpose(&self, prim: &SdfPath) -> Result<openusd_schemas::geom::Purpose, String>;

    /// Native effective visibility for this prim's resolved purpose. Missing
    /// prims and failed native reads remain errors in both reader planes.
    fn effective_visibility(
        &self,
        prim: &SdfPath,
    ) -> Result<openusd_schemas::geom::PurposeVisibility, String>;

    /// The first producing Shader of the bound material's universal surface or
    /// volume output. Native failures, connected graphs without a producer and a
    /// material that connects both outputs are errors.
    fn bound_terminal(&self, prim: &SdfPath) -> Result<Option<crate::BoundShader>, String>;

    /// The Shader of [`Self::bound_terminal`], for readers of its inputs.
    fn bound_shader(&self, prim: &SdfPath) -> Result<Option<SdfPath>, String> {
        Ok(self.bound_terminal(prim)?.map(|bound| bound.path))
    }

    /// Resolve the standard UsdShade material binding for a purpose. The
    /// returned path is owned so a worker-produced reader can cross the asset
    /// boundary without OpenUSD handles.
    fn bound_material(
        &self,
        prim: &SdfPath,
        purpose: crate::MaterialPurpose,
    ) -> Result<Option<String>, String>;

    /// Typed timeSamples-or-default read — the `_at` sibling of [`scalar`](Self::scalar).
    fn scalar_at<T>(&self, prim: &SdfPath, name: &str, time: f64) -> Option<T>
    where
        T: TryFrom<Value>,
    {
        self.attr_value_at(prim, name, time)
            .and_then(|v| v.get::<T>())
    }

    /// The single binary asset URI authored by a payload/reference on `prim`'s
    /// composed stack. The read is live: it scans the current authored arc
    /// opinions and never consults a generated cache or custom attribute.
    fn binary_asset_uri(&self, prim: &SdfPath) -> Option<String>;

    /// Whether `prim` is active (`active` metadata; defaults to `true`, matching
    /// USD semantics). The visual extractor skips mesh/child creation for
    /// inactive prims.
    fn is_active(&self, prim: &SdfPath) -> Result<bool, String>;
    /// Whether this prim's native spec stack has a contributor outside the document session layers.
    fn has_source_spec(&self, prim: &SdfPath) -> Result<bool, String>;

    /// Whether a prim exists at `prim` in the composed scene — the existence
    /// test the incremental structural reconcile uses to tell a spawn (present in
    /// the stage, no live entity) from a remove (absent, but a live entity
    /// survives). On the live stage this is `Prim::is_valid`.
    fn has_prim(&self, prim: &SdfPath) -> bool;

    /// The stage's `defaultPrim`, root-relative (no leading slash), or `None`
    /// when the stage declares none. USD ≥ 23.11 allows a prim PATH as well as
    /// the classic bare root-prim name (`defaultPrim = "/World/Sub"`); both
    /// forms are accepted and normalized to the leading-slash-free spelling, so
    /// a caller's `format!("/{name}")` yields the absolute prim path either
    /// way. The empty-path scene-root sentinel resolves through this to the
    /// concrete subtree the reference/scene mounts.
    fn default_prim(&self) -> Option<String>;

    /// The parsed `customData` UI hint on attribute `name` of `prim` — the
    /// `{ double min; double max; string unit; string type }` bag a bounded
    /// parameter control reads. Returns `None` when the attribute authors no
    /// `customData`. The live reader parses it here (not in callers), so consumers
    /// never touch `openusd` value types.
    fn attr_ui_hint(&self, _prim: &SdfPath, _name: &str) -> Option<AttrUiHint> {
        None
    }

    /// Whether attribute `name` on `prim` actually carries authored
    /// `timeSamples` (not merely a `default`) — the per-channel test the
    /// [`UsdAnimated`](crate::UsdAnimated) tagging uses so only genuinely
    /// animated prims are sampled per frame.
    fn has_time_samples(&self, prim: &SdfPath, name: &str) -> bool;

    /// The stage's `timeCodesPerSecond` — seconds × this = time code (USD maps a
    /// time code `t` to `t / tcps` seconds). Defaults to 24.0 (USD spec) when
    /// unauthored; callers apply their own non-positive guard.
    fn time_codes_per_second(&self) -> f64;

    /// The authored `timeSamples` time codes of attribute `name` on `prim`,
    /// ascending. Empty when the attribute carries no `timeSamples`. Feeds the
    /// animated-clip span ([`time_sample_span`](Self::time_sample_span)) and the
    /// camera-track key enumeration.
    fn time_sample_times(&self, prim: &SdfPath, name: &str) -> Vec<f64>;

    /// The composed pseudo-root metadata value for `name`, or `None` when the
    /// metadata is unauthored. Stage convention metadata is interpreted in one
    /// place by [`StageMetrics::from_reader`](lunco_usd_data::units::StageMetrics::from_reader),
    /// which must distinguish an omitted USD default from an authored value of
    /// the wrong type.
    fn stage_metadata_value(&self, name: &str) -> Option<Value>;

    /// The authored `timeSamples` span `(first, last)` of attribute `name` on
    /// `prim` — the min/max sample time codes. Provided from
    /// [`time_sample_times`](Self::time_sample_times) (samples are stored
    /// ascending). `None` when the attribute is unsampled.
    fn time_sample_span(&self, prim: &SdfPath, name: &str) -> Option<(f64, f64)> {
        let ts = self.time_sample_times(prim, name);
        Some((*ts.first()?, *ts.last()?))
    }
}

/// Object-safe composed reads used by work that may execute outside Bevy's
/// main thread.
///
/// [`UsdRead`] remains the typed reader used by ordinary Rust code. Its
/// generic `scalar` helpers intentionally cannot be put behind a trait object,
/// so this is the concrete-value subset shared by the live canonical reader
/// and the send-safe asset projection plan. It is an adapter over the same
/// [`UsdRead`] implementation, not a second source of USD facts.
pub trait UsdReadObject {
    fn native_asset_paths(&self) -> Option<&lunco_assets_core::asset_path::PreparedAssetPaths>;

    fn type_name(&self, prim: &SdfPath) -> Option<String>;
    fn kind(&self, prim: &SdfPath) -> Option<String>;
    fn attr_value(&self, prim: &SdfPath, name: &str) -> Option<Value>;
    /// Layer supplying this asset value, reported by native USD value resolution.
    fn asset_source_layer(
        &self,
        _prim: &SdfPath,
        _name: &str,
        _time: Option<f64>,
    ) -> Option<String> {
        None
    }
    fn points3(&self, prim: &SdfPath, name: &str) -> Vec<[f32; 3]>;
    fn vec3_f64(&self, prim: &SdfPath, name: &str) -> Option<[f64; 3]>;
    fn quat_d(&self, prim: &SdfPath, name: &str) -> Option<DQuat>;
    fn attr_type_name(&self, prim: &SdfPath, name: &str) -> Option<String>;
    fn text(&self, prim: &SdfPath, name: &str) -> Option<String>;
    fn asset(&self, prim: &SdfPath, name: &str) -> Option<String>;
    fn asset_identifier(
        &self,
        prim: &SdfPath,
        name: &str,
    ) -> Result<Option<String>, AssetIdentifierReadError> {
        consumed_asset_identifier(
            self.attr_value(prim, name),
            self.native_asset_paths(),
            self.asset_source_layer(prim, name, None).as_deref(),
            prim,
            name,
        )
    }
    fn real(&self, prim: &SdfPath, name: &str) -> Option<f64>;
    fn real_f32(&self, prim: &SdfPath, name: &str) -> Option<f32>;
    fn real_f32_at(&self, prim: &SdfPath, name: &str, time: f64) -> Option<f32>;
    fn integer(&self, prim: &SdfPath, name: &str) -> Option<i32>;
    fn boolean(&self, prim: &SdfPath, name: &str) -> Option<bool>;
    fn has_authored_attribute(&self, prim: &SdfPath, name: &str) -> bool;
    fn documentation(&self, prim: &SdfPath) -> Option<String>;
    fn has_api_schema(&self, prim: &SdfPath, schema: &str) -> bool;
    fn api_schemas(&self, prim: &SdfPath) -> Vec<String>;
    fn rel_target(&self, prim: &SdfPath, name: &str) -> Option<String>;
    fn rel_targets(&self, prim: &SdfPath, name: &str) -> Vec<SdfPath>;
    fn relationship_names(&self, prim: &SdfPath) -> Result<Vec<String>, String>;
    fn connections(&self, prim: &SdfPath, name: &str) -> Vec<String>;
    fn connection_source(&self, prim: &SdfPath, name: &str) -> Option<String> {
        self.connections(prim, name).into_iter().next()
    }
    fn children(&self, prim: &SdfPath) -> Vec<SdfPath>;
    fn collection_members(
        &self,
        prim: &SdfPath,
        instance_name: &str,
    ) -> Result<Vec<SdfPath>, String>;

    fn collection_members_among_prims(
        &self,
        prim: &SdfPath,
        instance_name: &str,
        candidates: &[SdfPath],
    ) -> Result<Vec<SdfPath>, String>;
    fn prim_paths(&self) -> Vec<SdfPath>;
    fn prim_paths_matching(&self, type_names: &[&str], api_schemas: &[&str]) -> Vec<SdfPath>;
    fn prim_schema_facts_matching(
        &self,
        type_names: &[&str],
        api_schemas: &[&str],
        attr_prefix: &str,
    ) -> Vec<UsdReadPrimFacts>;
    fn attr_names(&self, prim: &SdfPath) -> Vec<String>;
    fn any_attr_with_prefix(&self, prim: &SdfPath, prefix: &str) -> bool;
    fn attr_value_at(&self, prim: &SdfPath, name: &str, time: f64) -> Option<Value>;
    fn has_time_samples(&self, prim: &SdfPath, name: &str) -> bool;
    fn time_codes_per_second(&self) -> f64;
    fn time_sample_times(&self, prim: &SdfPath, name: &str) -> Vec<f64>;
    fn stage_metadata_value(&self, name: &str) -> Option<Value>;
    /// Canonical double-precision transform for physical geometry consumers.
    fn local_transform_matrix_d_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<bevy::math::DMat4>, crate::TransformReadError>;

    fn resets_xform_stack(&self, prim: &SdfPath) -> Result<bool, crate::TransformReadError>;

    fn transform_might_be_time_varying(
        &self,
        prim: &SdfPath,
    ) -> Result<bool, crate::TransformReadError>;

    fn local_transform_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<Transform>, crate::TransformReadError>;
    fn purpose(&self, prim: &SdfPath) -> Result<openusd_schemas::geom::Purpose, String>;
    fn effective_visibility(
        &self,
        prim: &SdfPath,
    ) -> Result<openusd_schemas::geom::PurposeVisibility, String>;
    fn bound_terminal(&self, prim: &SdfPath) -> Result<Option<crate::BoundShader>, String>;
    fn bound_shader(&self, prim: &SdfPath) -> Result<Option<SdfPath>, String>;

    fn bound_material(
        &self,
        prim: &SdfPath,
        purpose: crate::MaterialPurpose,
    ) -> Result<Option<String>, String>;
    fn binary_asset_uri(&self, prim: &SdfPath) -> Option<String>;
    fn is_active(&self, prim: &SdfPath) -> Result<bool, String>;
    /// Whether this prim's native spec stack has a contributor outside the document session layers.
    fn has_source_spec(&self, prim: &SdfPath) -> Result<bool, String>;
    fn has_prim(&self, prim: &SdfPath) -> bool;
    fn default_prim(&self) -> Option<String>;
    fn attr_ui_hint(&self, prim: &SdfPath, name: &str) -> Option<AttrUiHint>;
}

// -----------------------------------------------------------------------------
// USD value readers shared by every projection.
//
// These functions intentionally live beside the composed reader traits. They
// decode USD values without depending on a renderer, mesh builder, or visual
// ECS component, so simulation, validation, and visual adapters all use the
// same type and authored-value rules.
// -----------------------------------------------------------------------------

/// The canonical USD vec3 reader. Returns the raw `[f64; 3]` so callers keep
/// full precision (for example, physics joint anchors need it; downcasting in
/// this shared layer would silently lose precision).
///
/// Tries, in order: `[f32; 3]` → `[f64; 3]` → `Vec<f32>` → `Vec<f64>`.
/// This four-branch ladder prevents a `point3f` anchor from being silently
/// treated as absent and defaulting a joint anchor to zero.
pub fn read_vec3_f64(reader: &dyn UsdReadObject, path: &SdfPath, attr: &str) -> Option<[f64; 3]> {
    reader.vec3_f64(path, attr)
}

/// Read a composed USD vec3 as a Bevy Vec3.
///
/// This is the presentation-sized adapter over read_vec3_f64. Keeping the
/// precision-preserving reader above and the f32 conversion here gives visual
/// and non-visual consumers one canonical USD decoding path without making the
/// core reader depend on a visual crate.
pub fn get_attribute_as_vec3(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Option<bevy::math::Vec3> {
    read_vec3_f64(reader, path, attr)
        .map(|v| bevy::math::Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32))
}

/// Read an array-valued `UsdGeomGprim` display primvar such as
/// `primvars:displayColor`. The schema's `constant` interpolation means the
/// first array element is the prim's value.
pub fn read_primvar_vec3<R: UsdRead>(reader: &R, path: &SdfPath, attr: &str) -> Option<[f64; 3]> {
    let out = primvar_vec3_from(reader.attr_value(path, attr)?);
    if out.is_none() {
        // Authored, but not as the schema's array type. Report this once rather
        // than silently turning malformed display data into a white surface.
        static NON_ARRAY_PRIMVAR: std::sync::Once = std::sync::Once::new();
        NON_ARRAY_PRIMVAR.call_once(|| {
            warn!(
                "[usd-read] {} authors `{attr}` with a non-array value — the schema type \
                 is `color3f[]`; the value is ignored (further cases not logged)",
                path.as_str()
            );
        });
    }
    out
}

/// Error returned when an authored strict USD value cannot be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrictAttributeError {
    /// Prim that owns the malformed authored value.
    pub path: String,
    /// Attribute whose authored value failed strict decoding.
    pub attribute: String,
}

impl StrictAttributeError {
    fn new(path: &SdfPath, attribute: &str) -> Self {
        Self {
            path: path.to_string(),
            attribute: attribute.to_owned(),
        }
    }
}

impl std::fmt::Display for StrictAttributeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} has an invalid authored `{}` value",
            self.path, self.attribute
        )
    }
}

impl std::error::Error for StrictAttributeError {}

/// Strict authored twin of [`read_primvar_vec3`]. `Ok(None)` means the
/// attribute is genuinely omitted; `Err` means an authored value has the wrong
/// USD type, is empty, or contains a non-finite component.
pub fn read_primvar_vec3_strict(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Result<Option<[f64; 3]>, StrictAttributeError> {
    match reader.attr_value_at(path, attr, 0.0) {
        Some(value) => primvar_vec3_from(value)
            .filter(|values| values.iter().all(|value| value.is_finite()))
            .map(Some)
            .ok_or_else(|| StrictAttributeError::new(path, attr)),
        None if reader.has_authored_attribute(path, attr) => {
            Err(StrictAttributeError::new(path, attr))
        }
        None => Ok(None),
    }
}

/// Time-sampled twin of [`read_primvar_vec3`].
pub fn read_primvar_vec3_at(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
    time: f64,
) -> Option<[f64; 3]> {
    primvar_vec3_from(reader.attr_value_at(path, attr, time)?)
}

/// First element of an array-valued vec3 primvar (`constant` interpolation).
fn primvar_vec3_from(value: Value) -> Option<[f64; 3]> {
    match value {
        Value::Vec3fVec(v) => v.first().map(|c| [c.x as f64, c.y as f64, c.z as f64]),
        Value::Vec3dVec(v) => v.first().map(|c| [c.x, c.y, c.z]),
        Value::Vec3hVec(v) => v.first().map(|c| {
            [
                f32::from(c.x) as f64,
                f32::from(c.y) as f64,
                f32::from(c.z) as f64,
            ]
        }),
        _ => None,
    }
}

/// Read an array-valued `UsdGeomGprim` display opacity primvar. The schema's
/// `constant` interpolation means the first array element is the value.
pub fn read_primvar_f32<R: UsdRead>(reader: &R, path: &SdfPath, attr: &str) -> Option<f32> {
    primvar_f32_from(reader.attr_value(path, attr)?)
}

/// Strict authored twin of [`read_primvar_f32`]. It preserves omission while
/// rejecting authored wrong types, empty arrays, and non-finite values.
pub fn read_primvar_f32_strict(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Result<Option<f32>, StrictAttributeError> {
    match reader.attr_value_at(path, attr, 0.0) {
        Some(value) => primvar_f32_from(value)
            .filter(|value| value.is_finite())
            .map(Some)
            .ok_or_else(|| StrictAttributeError::new(path, attr)),
        None if reader.has_authored_attribute(path, attr) => {
            Err(StrictAttributeError::new(path, attr))
        }
        None => Ok(None),
    }
}

/// Strict authored boolean reader for USD surface flags. Integer spellings
/// remain supported by [`UsdRead::boolean`], but an authored value that is not
/// a USD boolean/integer is not treated as `false`.
pub fn read_authored_bool_strict(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Result<Option<bool>, StrictAttributeError> {
    match reader.boolean(path, attr) {
        Some(value) => Ok(Some(value)),
        None if reader.has_authored_attribute(path, attr) => {
            Err(StrictAttributeError::new(path, attr))
        }
        None => Ok(None),
    }
}

/// Time-sampled twin of [`read_primvar_f32`].
pub fn read_primvar_f32_at(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
    time: f64,
) -> Option<f32> {
    primvar_f32_from(reader.attr_value_at(path, attr, time)?)
}

fn primvar_f32_from(value: Value) -> Option<f32> {
    match value {
        Value::FloatVec(v) => v.first().copied(),
        Value::DoubleVec(v) => v.first().map(|d| *d as f32),
        Value::HalfVec(v) => v.first().map(|h| f32::from(*h)),
        _ => None,
    }
}

/// Time-sampled twin of [`read_vec3_f64`]. It evaluates `timeSamples` at
/// `time`, falling back to the default value when no samples exist.
pub fn read_vec3_f64_at(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
    time: f64,
) -> Option<[f64; 3]> {
    let value = reader.attr_value_at(path, attr, time)?;
    if let Some(v) = value.clone().get::<[f32; 3]>() {
        return Some([v[0] as f64, v[1] as f64, v[2] as f64]);
    }
    if let Some(v) = value.clone().get::<[f64; 3]>() {
        return Some([v[0], v[1], v[2]]);
    }
    if let Some(v) = value.clone().get::<Vec<f32>>() {
        if v.len() >= 3 {
            return Some([v[0] as f64, v[1] as f64, v[2] as f64]);
        }
    }
    if let Some(v) = value.get::<Vec<f64>>() {
        if v.len() >= 3 {
            return Some([v[0], v[1], v[2]]);
        }
    }
    None
}

/// Error returned when a curve attribute is missing, malformed, or out of range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurveAttributeError {
    /// The authored value is missing, has the wrong USD type, or is out of range.
    InvalidValue,
}

/// Read a USD integer array while preserving the distinction between an
/// omitted optional value and an authored value of the wrong type.
///
/// Curve topology is structural USD data; callers must not replace an
/// authored type mismatch with a guessed single-curve layout.
pub fn read_curve_int_array(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Result<Option<Vec<i32>>, CurveAttributeError> {
    match reader.attr_value(path, attr) {
        Some(Value::IntVec(values)) => Ok(Some(values)),
        Some(Value::Int64Vec(values)) => Ok(Some(
            values
                .iter()
                .map(|value| i32::try_from(*value))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| CurveAttributeError::InvalidValue)?,
        )),
        Some(_) => Err(CurveAttributeError::InvalidValue),
        None if reader.has_authored_attribute(path, attr) => Err(CurveAttributeError::InvalidValue),
        None => Ok(None),
    }
}

/// Read a USD real array (`float[]` or `double[]`) without turning an authored
/// type mismatch into an omitted optional value.
pub fn read_curve_real_array(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Result<Option<Vec<f64>>, CurveAttributeError> {
    match reader.attr_value(path, attr) {
        Some(Value::DoubleVec(values)) => Ok(Some(values)),
        Some(Value::FloatVec(values)) => Ok(Some(values.into_iter().map(f64::from).collect())),
        Some(_) => Err(CurveAttributeError::InvalidValue),
        None if reader.has_authored_attribute(path, attr) => Err(CurveAttributeError::InvalidValue),
        None => Ok(None),
    }
}

/// Read a schema-declared textual array without treating an authored value of
/// another type as an empty optional list.
pub fn read_curve_token_array(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Result<Option<Vec<String>>, CurveAttributeError> {
    match reader.attr_value(path, attr) {
        Some(Value::TokenVec(values)) => Ok(Some(
            values.into_iter().map(|value| value.to_string()).collect(),
        )),
        Some(_) => Err(CurveAttributeError::InvalidValue),
        None if reader.has_authored_attribute(path, attr) => Err(CurveAttributeError::InvalidValue),
        None => Ok(None),
    }
}

/// Read one native composed token, including its registered schema opinion. A token
/// outside the allowed set is malformed and is rejected rather than
/// interpreted as a different curve basis or wrap mode.
pub fn read_curve_token(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
    allowed: &[&str],
) -> Result<String, CurveAttributeError> {
    match reader.attr_value(path, attr) {
        Some(Value::Token(value)) => {
            let value = value.to_string();
            if allowed.contains(&value.as_str()) {
                Ok(value)
            } else {
                error!(
                    "[usd-read] {} has unsupported {} token `{}`",
                    path.as_str(),
                    attr,
                    value
                );
                Err(CurveAttributeError::InvalidValue)
            }
        }
        Some(_) => {
            error!(
                "[usd-read] {} has authored {} with an unsupported value type",
                path.as_str(),
                attr
            );
            Err(CurveAttributeError::InvalidValue)
        }
        None if reader.has_authored_attribute(path, attr) => {
            error!(
                "[usd-read] {} has authored {} with an unsupported value type",
                path.as_str(),
                attr
            );
            Err(CurveAttributeError::InvalidValue)
        }
        None => {
            error!(
                "[usd-read] {} has no native value for required token {}",
                path.as_str(),
                attr
            );
            Err(CurveAttributeError::InvalidValue)
        }
    }
}

/// Read a `double2[]` / `float2[]` array as `Vec<[f64; 2]>` without narrowing
/// knot values through `f32`. This is used for USD trim ranges, where preserving
/// the authored knot precision determines whether a span is included.
pub fn read_double2_array_strict(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Result<Option<Vec<[f64; 2]>>, CurveAttributeError> {
    match reader.attr_value(path, attr) {
        Some(Value::Vec2dVec(values)) => Ok(Some(
            values.iter().map(|value| [value[0], value[1]]).collect(),
        )),
        Some(Value::Vec2fVec(values)) => Ok(Some(
            values
                .iter()
                .map(|value| [value[0] as f64, value[1] as f64])
                .collect(),
        )),
        Some(_) => Err(CurveAttributeError::InvalidValue),
        None if reader.has_authored_attribute(path, attr) => Err(CurveAttributeError::InvalidValue),
        None => Ok(None),
    }
}

/// True iff an attribute carries authored USD `timeSamples`, rather than only
/// a default value. Runtime samplers use this to avoid overwriting static
/// channels with a repeated default.
pub fn attr_has_time_samples(reader: &dyn UsdReadObject, path: &SdfPath, attr: &str) -> bool {
    reader.has_time_samples(path, attr)
}

/// Read the stage `timeCodesPerSecond` metadata with USD's 24-code default.
/// A malformed non-positive value is rejected into the same safe semantic
/// default so an invalid stage cannot freeze a time-domain conversion.
pub fn stage_time_codes_per_second(reader: &dyn UsdReadObject) -> f64 {
    let tcps = reader.time_codes_per_second();
    if tcps > 0.0 { tcps } else { 24.0 }
}

pub fn read_token_at(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
    time: f64,
) -> Option<String> {
    if !reader.has_time_samples(path, attr) {
        return None;
    }
    reader
        .attr_value_at(path, attr, time)?
        .as_str()
        .map(str::to_string)
}

/// Enumerate a token/string channel's authored keys as `(time_code, value)`
/// pairs in ascending time order. The resolved held value is read at each raw
/// key, so the result is independent of the inner textual value representation.
pub fn read_token_timesamples(
    reader: &dyn UsdReadObject,
    path: &SdfPath,
    attr: &str,
) -> Vec<(f64, String)> {
    reader
        .time_sample_times(path, attr)
        .into_iter()
        .filter_map(|time| read_token_at(reader, path, attr, time).map(|value| (time, value)))
        .collect()
}

/// The authored provider schema that can publish runtime-discovered value ports.
///
/// USD authored connections describe the topology, but Avian bodies, joints,
/// environment probes, raycast providers, and Modelica program facets publish
/// some values only after projection/compilation. Those values deliberately
/// stay out of the authored USD property surface. A connection may therefore
/// target an existing runtime provider without having an authored source
/// attribute; an absent source prim is still always invalid.
pub fn runtime_port_provider(view: &dyn UsdReadObject, prim: &SdfPath) -> Option<&'static str> {
    if let Some(schema) = match view.type_name(prim).as_deref() {
        Some("PhysicsRevoluteJoint") => Some("PhysicsRevoluteJoint"),
        Some("PhysicsPrismaticJoint") => Some("PhysicsPrismaticJoint"),
        _ => None,
    } {
        return Some(schema);
    }

    const DIRECT_PROVIDERS: &[&str] = &[
        "PhysicsRigidBodyAPI",
        "LunCoEnvironmentProbeAPI",
        "LunCoOrbitStateAPI",
        "LunCoDatasetAPI",
        "LunCoRaycastAPI",
        "LunCoProgramAPI",
    ];
    if let Some(schema) = DIRECT_PROVIDERS
        .iter()
        .copied()
        .find(|schema| view.has_api_schema(prim, schema))
    {
        return Some(schema);
    }

    // Visit only the prims below this one: a stage asks once per connection.
    let mut below = view.children(prim);
    while let Some(candidate) = below.pop() {
        if view.has_api_schema(&candidate, "LunCoProgramAPI") {
            return Some("LunCoProgramAPI (descendant)");
        }
        below.extend(view.children(&candidate));
    }
    None
}

/// Whether a prim is an owner of runtime-discovered value ports.
pub fn has_runtime_port_surface(view: &dyn UsdReadObject, prim: &SdfPath) -> bool {
    runtime_port_provider(view, prim).is_some()
}

impl<T: UsdRead + ?Sized> UsdReadObject for T {
    fn native_asset_paths(&self) -> Option<&lunco_assets_core::asset_path::PreparedAssetPaths> {
        UsdRead::native_asset_paths(self)
    }

    fn type_name(&self, prim: &SdfPath) -> Option<String> {
        UsdRead::type_name(self, prim)
    }

    fn kind(&self, prim: &SdfPath) -> Option<String> {
        UsdRead::kind(self, prim)
    }

    fn asset_source_layer(&self, prim: &SdfPath, name: &str, time: Option<f64>) -> Option<String> {
        UsdRead::asset_source_layer(self, prim, name, time)
    }

    fn attr_value(&self, prim: &SdfPath, name: &str) -> Option<Value> {
        UsdRead::attr_value(self, prim, name)
    }

    fn points3(&self, prim: &SdfPath, name: &str) -> Vec<[f32; 3]> {
        UsdRead::points3(self, prim, name)
    }

    fn vec3_f64(&self, prim: &SdfPath, name: &str) -> Option<[f64; 3]> {
        UsdRead::vec3_f64(self, prim, name)
    }

    fn quat_d(&self, prim: &SdfPath, name: &str) -> Option<DQuat> {
        UsdRead::quat_d(self, prim, name)
    }

    fn attr_type_name(&self, prim: &SdfPath, name: &str) -> Option<String> {
        UsdRead::attr_type_name(self, prim, name)
    }

    fn text(&self, prim: &SdfPath, name: &str) -> Option<String> {
        UsdRead::text(self, prim, name)
    }

    fn asset(&self, prim: &SdfPath, name: &str) -> Option<String> {
        UsdRead::asset(self, prim, name)
    }

    fn real(&self, prim: &SdfPath, name: &str) -> Option<f64> {
        UsdRead::real(self, prim, name)
    }

    fn real_f32(&self, prim: &SdfPath, name: &str) -> Option<f32> {
        UsdRead::real_f32(self, prim, name)
    }

    fn real_f32_at(&self, prim: &SdfPath, name: &str, time: f64) -> Option<f32> {
        UsdRead::real_f32_at(self, prim, name, time)
    }

    fn integer(&self, prim: &SdfPath, name: &str) -> Option<i32> {
        UsdRead::scalar(self, prim, name)
    }

    fn boolean(&self, prim: &SdfPath, name: &str) -> Option<bool> {
        UsdRead::boolean(self, prim, name)
    }

    fn has_authored_attribute(&self, prim: &SdfPath, name: &str) -> bool {
        UsdRead::has_authored_attribute(self, prim, name)
    }

    fn documentation(&self, prim: &SdfPath) -> Option<String> {
        UsdRead::documentation(self, prim)
    }

    fn has_api_schema(&self, prim: &SdfPath, schema: &str) -> bool {
        UsdRead::has_api_schema(self, prim, schema)
    }

    fn api_schemas(&self, prim: &SdfPath) -> Vec<String> {
        UsdRead::api_schemas(self, prim)
    }

    fn rel_target(&self, prim: &SdfPath, name: &str) -> Option<String> {
        UsdRead::rel_target(self, prim, name)
    }

    fn rel_targets(&self, prim: &SdfPath, name: &str) -> Vec<SdfPath> {
        UsdRead::rel_targets(self, prim, name)
    }

    fn relationship_names(&self, prim: &SdfPath) -> Result<Vec<String>, String> {
        UsdRead::relationship_names(self, prim)
    }

    fn connections(&self, prim: &SdfPath, name: &str) -> Vec<String> {
        UsdRead::connections(self, prim, name)
    }

    fn connection_source(&self, prim: &SdfPath, name: &str) -> Option<String> {
        UsdRead::connection_source(self, prim, name)
    }

    fn children(&self, prim: &SdfPath) -> Vec<SdfPath> {
        UsdRead::children(self, prim)
    }

    fn collection_members(
        &self,
        prim: &SdfPath,
        instance_name: &str,
    ) -> Result<Vec<SdfPath>, String> {
        UsdRead::collection_members(self, prim, instance_name)
    }

    fn collection_members_among_prims(
        &self,
        prim: &SdfPath,
        instance_name: &str,
        candidates: &[SdfPath],
    ) -> Result<Vec<SdfPath>, String> {
        UsdRead::collection_members_among_prims(self, prim, instance_name, candidates)
    }

    fn prim_paths(&self) -> Vec<SdfPath> {
        UsdRead::prim_paths(self)
    }

    fn prim_paths_matching(&self, type_names: &[&str], api_schemas: &[&str]) -> Vec<SdfPath> {
        UsdRead::prim_paths_matching(self, type_names, api_schemas)
    }

    fn prim_schema_facts_matching(
        &self,
        type_names: &[&str],
        api_schemas: &[&str],
        attr_prefix: &str,
    ) -> Vec<UsdReadPrimFacts> {
        UsdRead::prim_schema_facts_matching(self, type_names, api_schemas, attr_prefix)
    }

    fn attr_names(&self, prim: &SdfPath) -> Vec<String> {
        UsdRead::attr_names(self, prim)
    }

    fn any_attr_with_prefix(&self, prim: &SdfPath, prefix: &str) -> bool {
        UsdRead::any_attr_with_prefix(self, prim, prefix)
    }

    fn attr_value_at(&self, prim: &SdfPath, name: &str, time: f64) -> Option<Value> {
        UsdRead::attr_value_at(self, prim, name, time)
    }

    fn has_time_samples(&self, prim: &SdfPath, name: &str) -> bool {
        UsdRead::has_time_samples(self, prim, name)
    }

    fn time_codes_per_second(&self) -> f64 {
        UsdRead::time_codes_per_second(self)
    }

    fn time_sample_times(&self, prim: &SdfPath, name: &str) -> Vec<f64> {
        UsdRead::time_sample_times(self, prim, name)
    }

    fn stage_metadata_value(&self, name: &str) -> Option<Value> {
        UsdRead::stage_metadata_value(self, name)
    }

    /// Canonical double-precision transform for physical geometry consumers.
    fn local_transform_matrix_d_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<bevy::math::DMat4>, crate::TransformReadError> {
        UsdRead::local_transform_matrix_d_at(self, prim, time)
    }

    fn resets_xform_stack(&self, prim: &SdfPath) -> Result<bool, crate::TransformReadError> {
        UsdRead::resets_xform_stack(self, prim)
    }

    fn transform_might_be_time_varying(
        &self,
        prim: &SdfPath,
    ) -> Result<bool, crate::TransformReadError> {
        UsdRead::transform_might_be_time_varying(self, prim)
    }

    fn local_transform_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<Transform>, crate::TransformReadError> {
        UsdRead::local_transform_at(self, prim, time)
    }

    fn effective_visibility(
        &self,
        prim: &SdfPath,
    ) -> Result<openusd_schemas::geom::PurposeVisibility, String> {
        UsdRead::effective_visibility(self, prim)
    }

    fn purpose(&self, prim: &SdfPath) -> Result<openusd_schemas::geom::Purpose, String> {
        UsdRead::purpose(self, prim)
    }

    fn bound_terminal(&self, prim: &SdfPath) -> Result<Option<crate::BoundShader>, String> {
        UsdRead::bound_terminal(self, prim)
    }

    fn bound_shader(&self, prim: &SdfPath) -> Result<Option<SdfPath>, String> {
        UsdRead::bound_shader(self, prim)
    }

    fn bound_material(
        &self,
        prim: &SdfPath,
        purpose: crate::MaterialPurpose,
    ) -> Result<Option<String>, String> {
        UsdRead::bound_material(self, prim, purpose)
    }

    fn binary_asset_uri(&self, prim: &SdfPath) -> Option<String> {
        UsdRead::binary_asset_uri(self, prim)
    }

    fn is_active(&self, prim: &SdfPath) -> Result<bool, String> {
        UsdRead::is_active(self, prim)
    }

    fn has_source_spec(&self, prim: &SdfPath) -> Result<bool, String> {
        UsdRead::has_source_spec(self, prim)
    }

    fn has_prim(&self, prim: &SdfPath) -> bool {
        UsdRead::has_prim(self, prim)
    }

    fn default_prim(&self) -> Option<String> {
        UsdRead::default_prim(self)
    }

    fn attr_ui_hint(&self, prim: &SdfPath, name: &str) -> Option<AttrUiHint> {
        UsdRead::attr_ui_hint(self, prim, name)
    }
}

/// The hint authored on `attribute`, else the one its schema property declares.
pub(crate) fn attribute_ui_hint(
    prim: &openusd::usd::Prim,
    attribute: &openusd::usd::Attribute,
    name: &str,
) -> Option<AttrUiHint> {
    if let Some(Value::Dictionary(dict)) = attribute.metadata::<Value>("customData").ok().flatten()
        && let Some(hint) = AttrUiHint::from_dict(&dict)
    {
        return Some(hint);
    }
    let declared = lunco_usd_authoring::schema::SchemaMetadata::global()
        .property(name)?
        .ui_hint
        .as_ref()?;
    prim.prim_definition()
        .ok()?
        .has_property(&openusd::tf::Token::from(name))
        .then(|| declared.clone())
}

impl UsdRead for StageView<'_> {
    fn native_asset_paths(&self) -> Option<&lunco_assets_core::asset_path::PreparedAssetPaths> {
        self.prepared_native_paths()
    }

    fn type_name(&self, prim: &SdfPath) -> Option<String> {
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .type_name()
            .ok()
            .flatten()
            .map(|t| t.to_string())
    }

    fn kind(&self, prim: &SdfPath) -> Option<String> {
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .kind()
            .ok()
            .flatten()
            .map(|kind| kind.to_string())
    }

    fn asset_source_layer(&self, prim: &SdfPath, name: &str, time: Option<f64>) -> Option<String> {
        let attribute = self.stage().prim(prim).ok()?.attribute(name);
        let info = attribute
            .resolve_info_at(time.map(openusd::usd::TimeCode::new))
            .ok()?;
        let site = info.spec_site()?;
        let layer = self.stage().layer(&site.layer)?;
        Some(
            layer
                .resolved_path()
                .unwrap_or(layer.identifier())
                .to_owned(),
        )
    }

    fn attr_value(&self, prim: &SdfPath, name: &str) -> Option<Value> {
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .attribute(name)
            .get::<Value>()
            .ok()
            .flatten()
    }

    fn attr_type_name(&self, prim: &SdfPath, name: &str) -> Option<String> {
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .attribute(name)
            .type_name()
            .ok()
            .flatten()
            .map(|type_name| type_name.to_string())
    }

    fn has_authored_attribute(&self, prim: &SdfPath, name: &str) -> bool {
        self.stage()
            .prim(prim)
            .expect("validated USD path")
            .attribute(name)
            .resolve_info()
            .map(|info| info.has_authored_value())
            .unwrap_or(false)
    }

    fn documentation(&self, prim: &SdfPath) -> Option<String> {
        self.stage()
            .prim(prim)
            .ok()?
            .metadata::<String>("documentation")
            .ok()
            .flatten()
    }

    fn has_api_schema(&self, prim: &SdfPath, schema: &str) -> bool {
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .api_schemas()
            .map(|v| v.iter().any(|s| s.as_str() == schema))
            .unwrap_or(false)
    }

    fn api_schemas(&self, prim: &SdfPath) -> Vec<String> {
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .api_schemas()
            .map(|schemas| schemas.iter().map(ToString::to_string).collect())
            .unwrap_or_default()
    }

    fn collection_members(
        &self,
        prim: &SdfPath,
        instance_name: &str,
    ) -> Result<Vec<SdfPath>, String> {
        StageView::collection_members(self, prim, instance_name)
    }

    fn collection_members_among_prims(
        &self,
        prim: &SdfPath,
        instance_name: &str,
        candidates: &[SdfPath],
    ) -> Result<Vec<SdfPath>, String> {
        let query = self.collection_membership_query(prim, instance_name)?;
        Ok(candidates
            .iter()
            .filter(|path| query.is_included(path))
            .cloned()
            .collect())
    }

    /// Canonical double-precision transform for physical geometry consumers.
    fn local_transform_matrix_d_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<bevy::math::DMat4>, crate::TransformReadError> {
        crate::local_transform_matrix_d_at(self, prim, time)
    }

    fn resets_xform_stack(&self, prim: &SdfPath) -> Result<bool, crate::TransformReadError> {
        use openusd_schemas::geom::{Xformable, XformableExt};
        crate::transform::validated_live_xform_op_order(self, prim)?;
        let failure = || crate::TransformReadError {
            prim: prim.to_string(),
        };
        let native = self.stage().prim(prim.clone()).map_err(|_| failure())?;
        Xformable::from_prim_unchecked(native)
            .resets_xform_stack()
            .map_err(|_| failure())
    }

    fn transform_might_be_time_varying(
        &self,
        prim: &SdfPath,
    ) -> Result<bool, crate::TransformReadError> {
        use openusd_schemas::geom::{Xformable, XformableExt};
        crate::transform::validated_live_xform_op_order(self, prim)?;
        let failure = || crate::TransformReadError {
            prim: prim.to_string(),
        };
        let native = self.stage().prim(prim.clone()).map_err(|_| failure())?;
        Xformable::from_prim_unchecked(native)
            .transform_might_be_time_varying()
            .map_err(|_| failure())
    }

    fn local_transform_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<Transform>, crate::TransformReadError> {
        crate::compose_live_xform_order_at(self, prim, time)
    }

    fn effective_visibility(
        &self,
        prim: &SdfPath,
    ) -> Result<openusd_schemas::geom::PurposeVisibility, String> {
        use openusd_schemas::geom::{Imageable, ImageableExt};
        let purpose = UsdRead::purpose(self, prim)?;
        let imageable = Imageable::from_prim_unchecked(
            self.stage()
                .prim(prim.clone())
                .map_err(|error| error.to_string())?,
        );
        imageable
            .effective_visibility(purpose, None)
            .map_err(|error| format!("{prim}: {error}"))
    }

    fn purpose(&self, prim: &SdfPath) -> Result<openusd_schemas::geom::Purpose, String> {
        use openusd_schemas::geom::{Imageable, ImageableExt};
        let native_prim = self
            .stage()
            .prim(prim.clone())
            .map_err(|error| error.to_string())?;
        if !native_prim.is_valid().map_err(|error| error.to_string())? {
            return Err(format!("{prim}: prim is absent from the live stage"));
        }
        let imageable = Imageable::from_prim_unchecked(native_prim);
        imageable
            .compute_purpose()
            .map_err(|error| format!("{prim}: {error}"))
    }

    fn bound_terminal(&self, prim: &SdfPath) -> Result<Option<crate::BoundShader>, String> {
        crate::material_binding::resolve_bound_shader(self, prim)
    }

    fn bound_material(
        &self,
        prim: &SdfPath,
        purpose: crate::MaterialPurpose,
    ) -> Result<Option<String>, String> {
        crate::material_binding::resolve_bound_material(
            self,
            prim,
            purpose,
            &mut openusd_schemas::shade::BindingCache::default(),
        )
        .map(|path| path.map(|path| path.to_string()))
    }

    fn rel_target(&self, prim: &SdfPath, name: &str) -> Option<String> {
        // Relationship targets ONLY (`material:binding`, `physics:body0`). An
        // attribute connection of the same name is deliberately NOT accepted —
        // see the trait doc.
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .relationship(name)
            .targets()
            .unwrap_or_default()
            .into_iter()
            .next()
            .map(|t| t.to_string())
    }

    fn rel_targets(&self, prim: &SdfPath, name: &str) -> Vec<SdfPath> {
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .relationship(name)
            .targets()
            .unwrap_or_default()
    }

    fn relationship_names(&self, prim: &SdfPath) -> Result<Vec<String>, String> {
        let native = self
            .stage()
            .prim(prim.clone())
            .map_err(|error| error.to_string())?;
        if !native.is_valid().map_err(|error| error.to_string())? {
            return Err(format!("{prim}: prim is absent from the live stage"));
        }
        native
            .relationships()
            .map(|relationships| {
                relationships
                    .iter()
                    // A schema instance with an invalid name declares properties
                    // that have no path. Their handles have an empty name.
                    .filter(|rel| !rel.name().is_empty())
                    .map(|rel| rel.name().to_owned())
                    .collect()
            })
            .map_err(|error| format!("{prim}: {error}"))
    }

    fn connections(&self, prim: &SdfPath, name: &str) -> Vec<String> {
        // `Attribute::connections()` returns the composed list-op resolved to a
        // flat `Vec<Path>` — exactly the fan-in set the derivation needs.
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .attribute(name)
            .connections()
            .map(|cs| cs.into_iter().map(|p| p.to_string()).collect())
            .unwrap_or_default()
    }

    fn children(&self, prim: &SdfPath) -> Vec<SdfPath> {
        // OpenUSD can expose the same composed child more than once where a
        // reference/variant overlay meets an existing parent opinion.  The
        // composed read contract is a set of live prims, not a list of arc
        // contributions: returning the duplicate would make the visual
        // projector spawn two ECS entities for one authored path.  Normalize
        // it at this shared reader boundary so every consumer gets one child.
        let mut children = Vec::new();
        let mut seen = HashSet::new();
        if let Ok(composed) = self
            .stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .children()
        {
            for child in composed.iter() {
                let path = child.path().clone();
                if seen.insert(path.clone()) {
                    children.push(path);
                }
            }
        }
        children
    }

    fn prim_paths(&self) -> Vec<SdfPath> {
        // Every live (active, defined, non-abstract) composed prim path, in
        // traversal order. Some composed variant/reference overlays can expose
        // the same path more than once through the underlying traversal; the
        // read contract is a set of prims, so normalize that representation at
        // this shared seam before topology consumers see it.
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        let _ = self
            .stage()
            .traverse(openusd::usd::PrimPredicate::DEFAULT, |p| {
                if seen.insert(p.clone()) {
                    paths.push(p.clone());
                }
            });
        paths
    }

    fn prim_paths_matching(&self, type_names: &[&str], api_schemas: &[&str]) -> Vec<SdfPath> {
        if type_names.is_empty() && api_schemas.is_empty() {
            return Vec::new();
        }

        let stage = self.stage();
        let mut matching = Vec::new();
        let mut seen = HashSet::new();
        let _ = stage.traverse(openusd::usd::PrimPredicate::DEFAULT, |path| {
            if !seen.insert(path.clone()) {
                return;
            }
            let prim = stage.prim(path.clone()).expect("validated USD path");
            let matches_type = !type_names.is_empty()
                && prim
                    .type_name()
                    .ok()
                    .flatten()
                    .is_some_and(|name| type_names.contains(&name.as_str()));
            let matches_api = !matches_type
                && !api_schemas.is_empty()
                && prim.api_schemas().ok().is_some_and(|schemas| {
                    schemas
                        .iter()
                        .any(|schema| api_schemas.contains(&schema.as_str()))
                });
            if matches_type || matches_api {
                matching.push(path.clone());
            }
        });
        matching
    }

    fn prim_schema_facts_matching(
        &self,
        type_names: &[&str],
        api_schemas: &[&str],
        attr_prefix: &str,
    ) -> Vec<UsdReadPrimFacts> {
        if type_names.is_empty() && api_schemas.is_empty() && attr_prefix.is_empty() {
            return Vec::new();
        }

        let stage = self.stage();
        let mut matching = Vec::new();
        let mut seen = HashSet::new();
        let _ = stage.traverse(openusd::usd::PrimPredicate::DEFAULT, |path| {
            if !seen.insert(path.clone()) {
                return;
            }
            let prim = stage.prim(path.clone()).expect("validated USD path");
            let type_name = prim.type_name().ok().flatten();
            let applied_api_schemas = prim.api_schemas().ok().unwrap_or_default();
            let has_attr_prefix = !attr_prefix.is_empty()
                && prim.property_names().ok().is_some_and(|properties| {
                    properties
                        .iter()
                        .any(|property| property.as_str().starts_with(attr_prefix))
                });
            let matches_type = type_name
                .as_ref()
                .is_some_and(|name| type_names.contains(&name.as_str()));
            let matches_api = applied_api_schemas
                .iter()
                .any(|schema| api_schemas.contains(&schema.as_str()));
            if matches_type || matches_api || has_attr_prefix {
                matching.push(UsdReadPrimFacts {
                    path: path.clone(),
                    type_name: type_name.map(|name| name.to_string()),
                    api_schemas: applied_api_schemas
                        .into_iter()
                        .map(|schema| schema.to_string())
                        .collect(),
                    has_attr_prefix,
                });
            }
        });
        matching
    }

    fn attr_names(&self, prim: &SdfPath) -> Vec<String> {
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .property_names()
            .map(|ns| ns.iter().map(|t| t.to_string()).collect())
            .unwrap_or_default()
    }

    fn any_attr_with_prefix(&self, prim: &SdfPath, prefix: &str) -> bool {
        // Short-circuits on the first match and borrows each token's `&str`, so
        // the common answer (no match on a plain geometry prim) costs one
        // property-name walk and no allocation at all.
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .property_names()
            .map(|ns| ns.iter().any(|t| t.as_str().starts_with(prefix)))
            .unwrap_or(false)
    }

    fn attr_value_at(&self, prim: &SdfPath, name: &str, time: f64) -> Option<Value> {
        // Native value resolution selects the strongest source: local samples,
        // value clips, arc samples and defaults under the stage's interpolation
        // type.
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .attribute(name)
            .get_at::<Value>(openusd::usd::TimeCode::new(time))
            .ok()
            .flatten()
    }

    fn binary_asset_uri(&self, prim: &SdfPath) -> Option<String> {
        let stack = self
            .stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .prim_stack()
            .ok()?;
        let mut matches = Vec::new();
        for openusd::usd::SpecSite {
            layer: layer_id,
            path: authored_path,
            ..
        } in stack
        {
            let assets = match binary_assets_in_spec(self.stage(), &layer_id, &authored_path) {
                Ok(assets) => assets,
                Err(error) => {
                    error!(target: "usd-bevy", prim = %prim.as_str(), %error,
                        "invalid binary payload/reference identifier");
                    return None;
                }
            };
            for asset in assets {
                if !matches.contains(&asset) {
                    matches.push(asset);
                }
            }
        }
        match matches.as_slice() {
            [asset] => Some(asset.clone()),
            [] => None,
            _ => {
                bevy::log::error!(
                    target: "usd-bevy",
                    prim = %prim.as_str(),
                    assets = ?matches,
                    "ambiguous binary payload/reference set; author exactly one binary asset"
                );
                None
            }
        }
    }

    fn is_active(&self, prim: &SdfPath) -> Result<bool, String> {
        self.stage()
            .prim(prim.clone())
            .map_err(|error| error.to_string())?
            .is_active()
            .map_err(|error| error.to_string())
    }

    fn has_source_spec(&self, prim: &SdfPath) -> Result<bool, String> {
        let stage = self.stage();
        let layers = lunco_usd_authoring::author::DocumentLayerIds::for_root(
            stage.root_layer().identifier(),
        );
        let sites = stage
            .prim(prim.clone())
            .map_err(|error| error.to_string())?
            .prim_stack()
            .map_err(|error| error.to_string())?;
        Ok(sites.iter().any(|site| {
            site.layer != layers.view
                && site.layer != layers.runtime
                && site.layer != layers.session
        }))
    }

    fn has_prim(&self, prim: &SdfPath) -> bool {
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .is_valid()
            .unwrap_or(false)
    }

    fn default_prim(&self) -> Option<String> {
        // Accepts both the classic bare root-prim name and the USD ≥ 23.11
        // prim-path form; strip the leading slash so both normalize to the
        // root-relative spelling the trait promises.
        self.stage()
            .default_prim()
            .map(|t| t.as_str().trim_start_matches('/').to_string())
            .filter(|s| !s.is_empty())
    }

    fn attr_ui_hint(&self, prim: &SdfPath, name: &str) -> Option<AttrUiHint> {
        let prim = self.stage().prim(prim).ok()?;
        attribute_ui_hint(&prim, &prim.attribute(name), name)
    }

    fn has_time_samples(&self, prim: &SdfPath, name: &str) -> bool {
        // `Attribute::time_sample_times` gathers from the strongest value
        // source — local timeSamples, value clips, arc timeSamples — so a
        // clip-animated channel registers as animated too.
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .attribute(name)
            .time_sample_times()
            .map(|ts| !ts.is_empty())
            .unwrap_or(false)
    }

    fn time_codes_per_second(&self) -> f64 {
        self.stage().time_codes_per_second()
    }

    fn time_sample_times(&self, prim: &SdfPath, name: &str) -> Vec<f64> {
        // Same strongest-value-source gather as `has_time_samples`, retimed to
        // stage time (clip and layer offsets applied).
        self.stage()
            .prim(prim.clone())
            .expect("validated USD path")
            .attribute(name)
            .time_sample_times()
            .unwrap_or_default()
    }

    fn stage_metadata_value(&self, name: &str) -> Option<Value> {
        self.stage().stage_metadata(name).ok().flatten()
    }
}

/// The composed reader selected for one projection generation.
///
/// The initial generation is served by the immutable plan prepared by the asset
/// loader. Once an authored edit exists, the live canonical stage is selected so
/// the editor and incremental projection observe the same OpenUSD document. This
/// enum is the single boundary adapter; consumers do not duplicate that choice.
pub enum UsdReadSource<'a> {
    /// Worker-produced, `Send`-safe initial projection data.
    Prepared(&'a crate::UsdStageProjectionPlan),
    /// Main-thread live stage used for authored edits and later generations.
    Live(StageView<'a>),
}

impl UsdRead for UsdReadSource<'_> {
    fn native_asset_paths(&self) -> Option<&lunco_assets_core::asset_path::PreparedAssetPaths> {
        match self {
            Self::Prepared(reader) => UsdRead::native_asset_paths(*reader),
            Self::Live(reader) => UsdRead::native_asset_paths(reader),
        }
    }

    fn type_name(&self, prim: &SdfPath) -> Option<String> {
        match self {
            Self::Prepared(reader) => UsdRead::type_name(*reader, prim),
            Self::Live(reader) => UsdRead::type_name(reader, prim),
        }
    }

    fn kind(&self, prim: &SdfPath) -> Option<String> {
        match self {
            Self::Prepared(reader) => UsdRead::kind(*reader, prim),
            Self::Live(reader) => UsdRead::kind(reader, prim),
        }
    }

    fn asset_source_layer(&self, prim: &SdfPath, name: &str, time: Option<f64>) -> Option<String> {
        match self {
            Self::Prepared(reader) => UsdRead::asset_source_layer(*reader, prim, name, time),
            Self::Live(reader) => UsdRead::asset_source_layer(reader, prim, name, time),
        }
    }

    fn attr_value(&self, prim: &SdfPath, name: &str) -> Option<Value> {
        match self {
            Self::Prepared(reader) => UsdRead::attr_value(*reader, prim, name),
            Self::Live(reader) => UsdRead::attr_value(reader, prim, name),
        }
    }

    fn attr_type_name(&self, prim: &SdfPath, name: &str) -> Option<String> {
        match self {
            Self::Prepared(reader) => UsdRead::attr_type_name(*reader, prim, name),
            Self::Live(reader) => UsdRead::attr_type_name(reader, prim, name),
        }
    }

    fn has_authored_attribute(&self, prim: &SdfPath, name: &str) -> bool {
        match self {
            Self::Prepared(reader) => UsdRead::has_authored_attribute(*reader, prim, name),
            Self::Live(reader) => UsdRead::has_authored_attribute(reader, prim, name),
        }
    }

    fn documentation(&self, prim: &SdfPath) -> Option<String> {
        match self {
            Self::Prepared(reader) => UsdRead::documentation(*reader, prim),
            Self::Live(reader) => UsdRead::documentation(reader, prim),
        }
    }

    fn has_api_schema(&self, prim: &SdfPath, schema: &str) -> bool {
        match self {
            Self::Prepared(reader) => UsdRead::has_api_schema(*reader, prim, schema),
            Self::Live(reader) => UsdRead::has_api_schema(reader, prim, schema),
        }
    }

    fn api_schemas(&self, prim: &SdfPath) -> Vec<String> {
        match self {
            Self::Prepared(reader) => UsdRead::api_schemas(*reader, prim),
            Self::Live(reader) => UsdRead::api_schemas(reader, prim),
        }
    }

    fn rel_target(&self, prim: &SdfPath, name: &str) -> Option<String> {
        match self {
            Self::Prepared(reader) => UsdRead::rel_target(*reader, prim, name),
            Self::Live(reader) => UsdRead::rel_target(reader, prim, name),
        }
    }

    fn rel_targets(&self, prim: &SdfPath, name: &str) -> Vec<SdfPath> {
        match self {
            Self::Prepared(reader) => UsdRead::rel_targets(*reader, prim, name),
            Self::Live(reader) => UsdRead::rel_targets(reader, prim, name),
        }
    }

    fn relationship_names(&self, prim: &SdfPath) -> Result<Vec<String>, String> {
        match self {
            Self::Prepared(reader) => UsdRead::relationship_names(*reader, prim),
            Self::Live(reader) => UsdRead::relationship_names(reader, prim),
        }
    }

    fn connections(&self, prim: &SdfPath, name: &str) -> Vec<String> {
        match self {
            Self::Prepared(reader) => UsdRead::connections(*reader, prim, name),
            Self::Live(reader) => UsdRead::connections(reader, prim, name),
        }
    }

    fn children(&self, prim: &SdfPath) -> Vec<SdfPath> {
        match self {
            Self::Prepared(reader) => UsdRead::children(*reader, prim),
            Self::Live(reader) => UsdRead::children(reader, prim),
        }
    }

    fn collection_members(
        &self,
        prim: &SdfPath,
        instance_name: &str,
    ) -> Result<Vec<SdfPath>, String> {
        match self {
            Self::Prepared(reader) => UsdRead::collection_members(*reader, prim, instance_name),
            Self::Live(reader) => UsdRead::collection_members(reader, prim, instance_name),
        }
    }

    fn collection_members_among_prims(
        &self,
        prim: &SdfPath,
        instance_name: &str,
        candidates: &[SdfPath],
    ) -> Result<Vec<SdfPath>, String> {
        match self {
            Self::Prepared(reader) => {
                UsdRead::collection_members_among_prims(*reader, prim, instance_name, candidates)
            }
            Self::Live(reader) => {
                UsdRead::collection_members_among_prims(reader, prim, instance_name, candidates)
            }
        }
    }

    fn prim_paths(&self) -> Vec<SdfPath> {
        match self {
            Self::Prepared(reader) => UsdRead::prim_paths(*reader),
            Self::Live(reader) => UsdRead::prim_paths(reader),
        }
    }

    fn prim_paths_matching(&self, type_names: &[&str], api_schemas: &[&str]) -> Vec<SdfPath> {
        match self {
            Self::Prepared(reader) => {
                UsdRead::prim_paths_matching(*reader, type_names, api_schemas)
            }
            Self::Live(reader) => UsdRead::prim_paths_matching(reader, type_names, api_schemas),
        }
    }

    fn prim_schema_facts_matching(
        &self,
        type_names: &[&str],
        api_schemas: &[&str],
        attr_prefix: &str,
    ) -> Vec<UsdReadPrimFacts> {
        match self {
            Self::Prepared(reader) => {
                UsdRead::prim_schema_facts_matching(*reader, type_names, api_schemas, attr_prefix)
            }
            Self::Live(reader) => {
                UsdRead::prim_schema_facts_matching(reader, type_names, api_schemas, attr_prefix)
            }
        }
    }

    fn attr_names(&self, prim: &SdfPath) -> Vec<String> {
        match self {
            Self::Prepared(reader) => UsdRead::attr_names(*reader, prim),
            Self::Live(reader) => UsdRead::attr_names(reader, prim),
        }
    }

    fn any_attr_with_prefix(&self, prim: &SdfPath, prefix: &str) -> bool {
        match self {
            Self::Prepared(reader) => UsdRead::any_attr_with_prefix(*reader, prim, prefix),
            Self::Live(reader) => UsdRead::any_attr_with_prefix(reader, prim, prefix),
        }
    }

    fn attr_value_at(&self, prim: &SdfPath, name: &str, time: f64) -> Option<Value> {
        match self {
            Self::Prepared(reader) => UsdRead::attr_value_at(*reader, prim, name, time),
            Self::Live(reader) => UsdRead::attr_value_at(reader, prim, name, time),
        }
    }

    /// Canonical double-precision transform for physical geometry consumers.
    fn local_transform_matrix_d_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<bevy::math::DMat4>, crate::TransformReadError> {
        match self {
            Self::Prepared(reader) => UsdRead::local_transform_matrix_d_at(*reader, prim, time),
            Self::Live(reader) => UsdRead::local_transform_matrix_d_at(reader, prim, time),
        }
    }

    fn resets_xform_stack(&self, prim: &SdfPath) -> Result<bool, crate::TransformReadError> {
        match self {
            Self::Prepared(reader) => UsdRead::resets_xform_stack(*reader, prim),
            Self::Live(reader) => UsdRead::resets_xform_stack(reader, prim),
        }
    }

    fn transform_might_be_time_varying(
        &self,
        prim: &SdfPath,
    ) -> Result<bool, crate::TransformReadError> {
        match self {
            Self::Prepared(reader) => UsdRead::transform_might_be_time_varying(*reader, prim),
            Self::Live(reader) => UsdRead::transform_might_be_time_varying(reader, prim),
        }
    }

    fn local_transform_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<Transform>, crate::TransformReadError> {
        match self {
            Self::Prepared(reader) => UsdRead::local_transform_at(*reader, prim, time),
            Self::Live(reader) => UsdRead::local_transform_at(reader, prim, time),
        }
    }

    fn effective_visibility(
        &self,
        prim: &SdfPath,
    ) -> Result<openusd_schemas::geom::PurposeVisibility, String> {
        match self {
            Self::Prepared(reader) => UsdRead::effective_visibility(*reader, prim),
            Self::Live(reader) => UsdRead::effective_visibility(reader, prim),
        }
    }

    fn purpose(&self, prim: &SdfPath) -> Result<openusd_schemas::geom::Purpose, String> {
        match self {
            Self::Prepared(reader) => UsdRead::purpose(*reader, prim),
            Self::Live(reader) => UsdRead::purpose(reader, prim),
        }
    }

    fn bound_terminal(&self, prim: &SdfPath) -> Result<Option<crate::BoundShader>, String> {
        match self {
            Self::Prepared(reader) => UsdRead::bound_terminal(*reader, prim),
            Self::Live(reader) => UsdRead::bound_terminal(reader, prim),
        }
    }

    fn bound_material(
        &self,
        prim: &SdfPath,
        purpose: crate::MaterialPurpose,
    ) -> Result<Option<String>, String> {
        match self {
            Self::Prepared(reader) => UsdRead::bound_material(*reader, prim, purpose),
            Self::Live(reader) => UsdRead::bound_material(reader, prim, purpose),
        }
    }

    fn binary_asset_uri(&self, prim: &SdfPath) -> Option<String> {
        match self {
            Self::Prepared(reader) => UsdRead::binary_asset_uri(*reader, prim),
            Self::Live(reader) => UsdRead::binary_asset_uri(reader, prim),
        }
    }

    fn is_active(&self, prim: &SdfPath) -> Result<bool, String> {
        match self {
            Self::Prepared(reader) => UsdRead::is_active(*reader, prim),
            Self::Live(reader) => UsdRead::is_active(reader, prim),
        }
    }

    fn has_source_spec(&self, prim: &SdfPath) -> Result<bool, String> {
        match self {
            Self::Prepared(reader) => UsdRead::has_source_spec(*reader, prim),
            Self::Live(reader) => UsdRead::has_source_spec(reader, prim),
        }
    }

    fn has_prim(&self, prim: &SdfPath) -> bool {
        match self {
            Self::Prepared(reader) => UsdRead::has_prim(*reader, prim),
            Self::Live(reader) => UsdRead::has_prim(reader, prim),
        }
    }

    fn default_prim(&self) -> Option<String> {
        match self {
            Self::Prepared(reader) => UsdRead::default_prim(*reader),
            Self::Live(reader) => UsdRead::default_prim(reader),
        }
    }

    fn attr_ui_hint(&self, prim: &SdfPath, name: &str) -> Option<AttrUiHint> {
        match self {
            Self::Prepared(reader) => UsdRead::attr_ui_hint(*reader, prim, name),
            Self::Live(reader) => UsdRead::attr_ui_hint(reader, prim, name),
        }
    }

    fn has_time_samples(&self, prim: &SdfPath, name: &str) -> bool {
        match self {
            Self::Prepared(reader) => UsdRead::has_time_samples(*reader, prim, name),
            Self::Live(reader) => UsdRead::has_time_samples(reader, prim, name),
        }
    }

    fn time_codes_per_second(&self) -> f64 {
        match self {
            Self::Prepared(reader) => UsdRead::time_codes_per_second(*reader),
            Self::Live(reader) => UsdRead::time_codes_per_second(reader),
        }
    }

    fn time_sample_times(&self, prim: &SdfPath, name: &str) -> Vec<f64> {
        match self {
            Self::Prepared(reader) => UsdRead::time_sample_times(*reader, prim, name),
            Self::Live(reader) => UsdRead::time_sample_times(reader, prim, name),
        }
    }

    fn stage_metadata_value(&self, name: &str) -> Option<Value> {
        match self {
            Self::Prepared(reader) => UsdRead::stage_metadata_value(*reader, name),
            Self::Live(reader) => UsdRead::stage_metadata_value(reader, name),
        }
    }
}

#[cfg(test)]
mod asset_identifier_tests {
    use super::*;

    #[test]
    fn prepared_and_live_reads_keep_child_layer_asset_identity() {
        let root = if cfg!(windows) {
            "file:///C:/fixture/scenes/root.usda"
        } else {
            "file:///fixture/scenes/root.usda"
        };
        let child = if cfg!(windows) {
            "file:///C:/fixture/scenes/parts/source.usda"
        } else {
            "file:///fixture/scenes/parts/source.usda"
        };
        let recipe = lunco_usd_compose::recipe::StageRecipe::new(
            root,
            std::collections::HashMap::from([
                (
                    root.to_owned(),
                    br#"#usda 1.0
                def Scope "Instance" (prepend references = @parts/source.usda@</Source>) {}
            "#
                    .to_vec(),
                ),
                (
                    child.to_owned(),
                    br#"#usda 1.0
                def Scope "Source" { asset image = @textures/image # %.png@ }
            "#
                    .to_vec(),
                ),
            ]),
        );
        let plan = crate::UsdStageProjectionPlan::from_recipe(&recipe).unwrap();
        let live = crate::canonical::CanonicalStage::from_recipe(&recipe).unwrap();
        let prim = SdfPath::new("/Instance").unwrap();
        let expected = if cfg!(windows) {
            "file:///C:/fixture/scenes/parts/textures/image%20%23%20%25.png"
        } else {
            "file:///fixture/scenes/parts/textures/image%20%23%20%25.png"
        };
        let identifier = UsdRead::asset_identifier(&plan, &prim, "image")
            .unwrap()
            .unwrap();
        assert_eq!(identifier, expected);
        assert_eq!(
            UsdRead::asset_identifier(&live.view(), &prim, "image")
                .unwrap()
                .as_deref(),
            Some(expected)
        );
        assert_eq!(
            UsdRead::asset(&plan, &prim, "image").as_deref(),
            Some("textures/image # %.png")
        );
        let references = crate::native_paths::native_references_for_prims(&plan, [prim]);
        assert_eq!(
            references,
            std::collections::BTreeSet::from([
                lunco_assets_core::asset_path::AssetReference::Native(identifier)
            ])
        );
    }

    /// A block unsets the weaker value, so neither reader reports it as authored.
    #[test]
    fn a_blocked_value_is_not_authored() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\ndef Camera \"Set\" { float2 clippingRange = (2, 9) }\n\
             def Camera \"Blocked\" (prepend references = </Set>) { float2 clippingRange = None }\n",
        );
        let plan = crate::UsdStageProjectionPlan::from_recipe(&recipe).unwrap();
        let live = crate::canonical::CanonicalStage::from_recipe(&recipe).unwrap();
        for (path, authored) in [("/Set", true), ("/Blocked", false)] {
            let prim = SdfPath::new(path).unwrap();
            assert_eq!(
                UsdRead::has_authored_attribute(&plan, &prim, "clippingRange"),
                authored,
                "prepared {path}"
            );
            assert_eq!(
                UsdRead::has_authored_attribute(&live.view(), &prim, "clippingRange"),
                authored,
                "live {path}"
            );
        }
    }

    #[test]
    fn consumed_asset_requires_composed_context_and_prepared_search() {
        let prim = SdfPath::new("/Source").unwrap();
        let error = consumed_asset_identifier(
            Some(Value::AssetPath("raw.png".into())),
            None,
            None,
            &prim,
            "inputs:file",
        )
        .unwrap_err();
        assert_eq!(error.property, "/Source.inputs:file");
        assert_eq!(error.authored, "raw.png");
        assert_eq!(
            consumed_asset_identifier(
                Some(Value::AssetPath("./raw.png".into())),
                None,
                Some("twin://mount/child/source.usda"),
                &prim,
                "inputs:file"
            )
            .unwrap(),
            Some("twin://mount/child/raw.png".into())
        );
        let error = consumed_asset_identifier(
            Some(Value::AssetPath("raw.png".into())),
            None,
            Some("twin://mount/child/source.usda"),
            &prim,
            "inputs:file",
        )
        .unwrap_err();
        assert!(error.reason.contains("no preparation"), "{error}");
        assert_eq!(
            consumed_asset_identifier(None, None, None, &prim, "inputs:file").unwrap(),
            None
        );
    }
}
