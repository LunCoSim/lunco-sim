//! Asset-backed OpenUSD composition.
//!
//! `lunco-assets-core` owns canonical asset identities and storage locations. This
//! crate owns the USD meaning of those bytes: sublayers, references, payloads,
//! variants, and OpenUSD stage assembly. It is deliberately below the Bevy
//! projector and the simulation umbrella, so scenarios and headless tools can
//! consume a composed stage without creating an upward dependency cycle.

mod resolver;

#[cfg(not(target_arch = "wasm32"))]
pub mod layer_text;
pub mod recipe;
#[cfg(not(target_arch = "wasm32"))]
pub mod scene_export;

use recipe::StageClosureLimits;
#[cfg(not(target_arch = "wasm32"))]
use recipe::StageDependencyDiagnostic;

#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
use std::path::Path;

use anyhow::{Result, anyhow};
use openusd::ar::ResolvedPath;
use openusd::sdf::Data;
use openusd::usd::Stage;
use openusd::usda;

/// Maximum nesting accepted by the USDA front-end before handing the source to
/// openusd's recursive parser.  A malformed or hostile layer must fail as data;
/// it must never be able to consume the process stack.
pub const MAX_USDA_NESTING: usize = 128;

/// A comment, quoted string or asset literal of a USDA text.
struct UsdaLiteral {
    /// Byte offset after the literal; the end of the text when it is not closed.
    end: usize,
    /// Byte range of the path between the `@` or `@@@` of an asset literal.
    /// Only the native scene export reads it.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code))]
    asset_path: Option<std::ops::Range<usize>>,
}

/// The literal that starts at byte `start`, delimited as openusd's lexer does.
/// Its content is data, so no delimiter in it is structure.
fn usda_literal(bytes: &[u8], start: usize) -> Option<UsdaLiteral> {
    let rest = &bytes[start..];
    let closed_by = |opening: usize, closing: &[u8]| {
        rest[opening..]
            .windows(closing.len())
            .position(|window| window == closing)
            .map(|offset| start + opening + offset)
    };
    let plain = |end| UsdaLiteral {
        end,
        asset_path: None,
    };
    match rest[0] {
        b'#' => {
            let length = rest.iter().position(|byte| matches!(byte, b'\n' | b'\r'));
            Some(plain(start + length.unwrap_or(rest.len())))
        }
        b'/' if rest.starts_with(b"/*") => {
            Some(plain(closed_by(2, b"*/").map_or(bytes.len(), |at| at + 2)))
        }
        quote @ (b'"' | b'\'') => {
            let triple = [quote; 3];
            if rest.starts_with(&triple) {
                return Some(plain(
                    closed_by(3, &triple).map_or(bytes.len(), |at| at + 3),
                ));
            }
            let mut end = start + 1;
            while end < bytes.len() {
                match bytes[end] {
                    b'\\' => end += 2,
                    byte if byte == quote => return Some(plain(end + 1)),
                    _ => end += 1,
                }
            }
            Some(plain(bytes.len()))
        }
        b'@' => {
            // `@@` followed by another path is an empty literal, so the triple
            // form counts only when it is closed.
            let triple = rest
                .starts_with(b"@@@")
                .then(|| closed_by(3, b"@@@").map(|at| (3, at)))
                .flatten();
            Some(
                match triple.or_else(|| closed_by(1, b"@").map(|at| (1, at))) {
                    Some((delimiter, at)) => UsdaLiteral {
                        end: at + delimiter,
                        asset_path: Some(start + delimiter..at),
                    },
                    None => plain(bytes.len()),
                },
            )
        }
        _ => None,
    }
}

/// Validate delimiter nesting without invoking the recursive USDA parser.
///
/// USDA uses braces for prim/variant bodies, brackets for arrays and
/// parentheses for metadata.  Delimiters inside comments, strings, and asset
/// path literals are data, not structure, so they are skipped.  This is a
/// deliberately small preflight rather than a second parser: syntax remains
/// owned by openusd, while the resource bound is enforced at our asset edge.
pub fn validate_usda_nesting(text: &str) -> Result<()> {
    let bytes = text.as_bytes();
    let line_at = |offset: usize| 1 + bytes[..offset].iter().filter(|b| **b == b'\n').count();
    // Open delimiters with the byte offset each was written at.
    let mut stack = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(literal) = usda_literal(bytes, i) {
            i = literal.end;
            continue;
        }
        match bytes[i] {
            open @ (b'{' | b'[' | b'(') => {
                stack.push((open, i));
                if stack.len() > MAX_USDA_NESTING {
                    anyhow::bail!(
                        "line {}: USDA nesting exceeds the safety limit of {} levels",
                        line_at(i),
                        MAX_USDA_NESTING
                    );
                }
                i += 1;
            }
            close @ (b'}' | b']' | b')') => {
                let expected = match close {
                    b'}' => b'{',
                    b']' => b'[',
                    b')' => b'(',
                    _ => unreachable!(),
                };
                if stack.pop().map(|(open, _)| open) != Some(expected) {
                    anyhow::bail!(
                        "line {}: `{}` closes nothing",
                        line_at(i),
                        char::from(close)
                    );
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    if let Some((open, offset)) = stack.pop() {
        anyhow::bail!(
            "line {}: `{}` is never closed",
            line_at(offset),
            char::from(open)
        );
    }
    Ok(())
}

/// Parse one USDA layer after applying the stack-safety preflight.
pub fn parse_usda(text: &str) -> Result<Data> {
    validate_usda_nesting(text)?;
    let data = usda::parse(text).map_err(|e| anyhow!("USD parse error: {e}"))?;
    validate_layer_structure("<source>", &data)?;
    Ok(data)
}

/// Reject malformed authored child lists before composition can project them.
/// Child names are identifiers, not relative prim paths. Accepting a slash here
/// can project the same prim beneath both its parent and a more distant ancestor.
pub fn validate_layer_structure(id: &str, data: &dyn openusd::sdf::AbstractData) -> Result<()> {
    use openusd::sdf::{Path as SdfPath, SpecType, Value};
    for path in data.spec_paths() {
        let Some(value) = data.try_field(&path, "primChildren")? else {
            continue;
        };
        let Value::TokenVec(names) = value.as_ref() else {
            return Err(anyhow!(
                "USD asset `{id}`, prim `{path}`: primChildren must be a list of child identifiers"
            ));
        };
        let mut seen = std::collections::HashSet::new();
        for name in names {
            let name = name.as_str();
            if !SdfPath::is_valid_identifier(name) {
                return Err(anyhow!(
                    "USD asset `{id}`, prim `{path}`: invalid child name `{name}`. A prim name must be one identifier; author separate nested prims instead of a path in the name."
                ));
            }
            if !seen.insert(name) {
                return Err(anyhow!(
                    "USD asset `{id}`, prim `{path}`: duplicate child name `{name}`"
                ));
            }
            let child = path.append_path(name)?;
            if data.spec_type(&child) != Some(SpecType::Prim) {
                return Err(anyhow!(
                    "USD asset `{id}`, prim `{path}`: child `{name}` has no authored prim spec at `{child}`"
                ));
            }
        }
    }
    Ok(())
}

/// Validate one layer-closure accounting snapshot against the shared safety
/// policy used by every USD fetch adapter.
pub fn check_stage_closure_limits(
    limits: &StageClosureLimits,
    layer_count: usize,
    depth: usize,
    dependency_count: usize,
    byte_count: usize,
) -> Result<()> {
    if layer_count > limits.max_layers {
        anyhow::bail!(
            "USD layer closure contains {layer_count} discovered layers; the limit is {}",
            limits.max_layers
        );
    }
    if depth > limits.max_depth {
        anyhow::bail!(
            "USD layer closure reaches depth {depth}; the limit is {}",
            limits.max_depth
        );
    }
    if dependency_count > limits.max_dependencies_per_layer {
        anyhow::bail!(
            "USD layer declares {dependency_count} composition dependencies; the limit is {}",
            limits.max_dependencies_per_layer
        );
    }
    if byte_count > limits.max_bytes {
        anyhow::bail!(
            "USD layer closure retains {byte_count} bytes; the limit is {}",
            limits.max_bytes
        );
    }
    Ok(())
}

pub use resolver::{
    LuncoUsdResolver, ResolverDiagnostics, SharedLayerBytes, canonicalize_at, is_binary_asset,
};

/// True when `path` is a USD layer that can declare further asset dependencies.
pub fn is_usd_layer(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("usd" | "usda" | "usdc")
    )
}

/// Extract every raw dependency declared by a native USD layer, including
/// asset-valued attributes as well as composition arcs.
///
/// This is USD interpretation only. Traversal and storage access remain in
/// `lunco-assets-core`.
pub fn layer_dependency_arcs(bytes: &[u8]) -> Result<Vec<String>> {
    authored_dependencies(
        "lunco://__dependency_source__.usd",
        &recipe::StageLayerBytes::from(bytes.to_vec()),
    )
}

/// Compose a native USDA file using the canonical LunCo asset traversal.
///
/// The root is promoted to `lunco://` when it lives below an `assets/` root, so
/// all arcs in the closure use the same canonical identity space.
pub fn compose_file_to_stage(
    path: &Path,
    registry: std::sync::Arc<openusd::usd::SchemaRegistry>,
) -> Result<Stage> {
    let assets_root = lunco_assets_core::shipped_asset_root(path);
    compose_file_to_stage_with_assets(path, assets_root, registry)
}

/// Compose an authored file with an explicit shipped-asset root. Twin/campaign
/// callers use this when the scene itself is outside the library but its
/// `lunco://` arcs still target the engine asset source.
pub fn compose_file_to_stage_with_assets(
    path: &Path,
    assets_root: Option<&Path>,
    registry: std::sync::Arc<openusd::usd::SchemaRegistry>,
) -> Result<Stage> {
    compose_file_to_stage_with_roots(path, assets_root, None, registry)
}

/// Compose a document with the asset roots that belong to its provenance.
/// `twin_root` captures the admitted root and identity for `twin://` arcs; the
/// engine library remains resolved through `assets_root`. Foreign Twin
/// authorities fail before byte lookup. Neither source searches the working
/// directory.
///
/// This synchronous byte-assembly API is native-only. Browser USD loading
/// goes through `lunco-usd-bevy`'s `LoadContext`, which is the async asset
/// boundary that can fetch `lunco://` and `twin://` resources without touching
/// a filesystem. Returning an explicit error here keeps the target boundary
/// honest instead of exposing a native reader that cannot work on wasm.
#[cfg(not(target_arch = "wasm32"))]
pub fn compose_file_to_stage_with_roots(
    path: &Path,
    assets_root: Option<&Path>,
    twin_root: Option<&lunco_assets_core::TwinReadScope>,
    registry: std::sync::Arc<openusd::usd::SchemaRegistry>,
) -> Result<Stage> {
    let absolute = lunco_storage::canonicalize_file_path(path)
        .map_err(|error| anyhow!("cannot resolve USD root {}: {error}", path.display()))?;
    let source_uri = lunco_storage::file_path_to_uri(&absolute)
        .map_err(|error| anyhow!("cannot identify USD root {}: {error}", path.display()))?;
    // A Twin's file is that Twin's also when the engine library contains the
    // Twin: its `twin:/` and dependency names have a meaning only there.
    let root_id = twin_root
        .and_then(|twin| twin.uri_of(&absolute))
        .or_else(|| {
            let rel = path.strip_prefix(assets_root?).ok()?;
            Some(lunco_assets_core::engine_asset_uri(
                &lunco_assets_path::slashed(rel),
            ))
        })
        .unwrap_or_else(|| source_uri.clone());
    let limits = StageClosureLimits::default();
    let root_bytes = lunco_assets_core::read_asset_bytes_in_scope(
        &source_uri,
        assets_root,
        twin_root,
        limits.max_bytes,
    )
    .map_err(|error| anyhow!("cannot read {}: {error}", path.display()))?;
    let recipe =
        recipe_from_bytes_with_roots(&root_id, root_bytes, assets_root, twin_root, limits)?;
    compose_recipe_to_stage(recipe, registry).map(|(stage, _)| stage)
}

/// Compose current in-memory layer source against the same asset resolver used
/// for file-backed stages. Document authoring uses this when no live canonical
/// stage is attached, so referenced schemas and dynamic API ports keep their
/// normal USD composition semantics during typed preflight.
#[cfg(not(target_arch = "wasm32"))]
pub fn compose_source_to_stage_with_roots(
    root_id: &str,
    source: &str,
    assets_root: Option<&Path>,
    twin_root: Option<&lunco_assets_core::TwinReadScope>,
    registry: std::sync::Arc<openusd::usd::SchemaRegistry>,
) -> Result<(Stage, Vec<StageDependencyDiagnostic>)> {
    let recipe = recipe_from_source_with_roots(root_id, source, assets_root, twin_root)?;
    compose_recipe_to_stage(recipe, registry)
}

#[cfg(not(target_arch = "wasm32"))]
fn compose_recipe_to_stage(
    mut recipe: recipe::StageRecipe,
    registry: std::sync::Arc<openusd::usd::SchemaRegistry>,
) -> Result<(Stage, Vec<StageDependencyDiagnostic>)> {
    let diagnostics = std::mem::take(&mut recipe.dependency_diagnostics);
    let (stage, _) = open_recipe(recipe, registry)?;
    Ok((stage, diagnostics))
}

/// Open one captured native layer stack and expose its admitted resolver bytes
/// for deterministic layer injection by the live-stage owner.
pub fn open_recipe(
    recipe: recipe::StageRecipe,
    registry: std::sync::Arc<openusd::usd::SchemaRegistry>,
) -> Result<(Stage, SharedLayerBytes)> {
    anyhow::ensure!(
        recipe.bytes.contains_key(&recipe.root_id),
        "USD captured root `{}` is missing",
        recipe.root_id
    );
    if let Some(session_layer) = &recipe.session_layer {
        anyhow::ensure!(
            recipe.bytes.contains_key(session_layer),
            "USD captured session `{session_layer}` is missing"
        );
    }
    let resolver = LuncoUsdResolver::new(recipe.bytes)?;
    let shared = resolver.shared();
    let diagnostics = resolver.diagnostics();
    let mut builder = Stage::builder()
        .schema_registry(registry)
        .resolver(resolver);
    if let Some(session_layer) = &recipe.session_layer {
        builder = builder.session_layer(session_layer);
    }
    let stage = builder.open(&recipe.root_id);
    diagnostics.check()?;
    let stage = stage.map_err(|error| anyhow!("USD composition error: {error}"))?;
    Ok((stage, shared))
}

/// Resolve the transitive USD layer closure for an in-memory root layer using
/// the asset roots belonging to its document. The returned recipe can be
/// attached to a USD document so each typed edit composes its current root
/// opinions through the same dependency resolver.
#[cfg(not(target_arch = "wasm32"))]
pub fn recipe_from_source_with_roots(
    root_id: &str,
    source: &str,
    assets_root: Option<&Path>,
    twin_root: Option<&lunco_assets_core::TwinReadScope>,
) -> Result<recipe::StageRecipe> {
    recipe_from_bytes_with_roots(
        root_id,
        source.as_bytes().to_vec(),
        assets_root,
        twin_root,
        StageClosureLimits::default(),
    )
}

/// Resolve a native USD layer closure from bytes already read by its source
/// owner. OpenUSD interprets each layer through its registered file format.
#[cfg(not(target_arch = "wasm32"))]
pub fn recipe_from_bytes_with_roots(
    root_id: &str,
    root_bytes: Vec<u8>,
    assets_root: Option<&Path>,
    twin_root: Option<&lunco_assets_core::TwinReadScope>,
    limits: StageClosureLimits,
) -> Result<recipe::StageRecipe> {
    let mut root_id = canonicalize_at(root_id, None)?;
    // A Twin file read from disk composes under its `twin://` identity, the
    // same one the runtime loader gives it.
    if let Some(scope) = twin_root {
        if let Some(uri) =
            lunco_storage::file_uri_to_path(&root_id)?.and_then(|path| scope.uri_of(&path))
        {
            root_id = uri;
        }
    }
    let input = recipe::StageRecipe::new(root_id.clone(), HashMap::from([(root_id, root_bytes)]));
    fetch_recipe_with_roots(input, assets_root, twin_root, limits)
}

/// Resolve the dependencies of a captured native root/session layer stack.
/// Captured layers take precedence over storage reads; all retained bytes and
/// discovered arcs share the same closure budget. Fetch order is stable.
#[cfg(not(target_arch = "wasm32"))]
pub fn fetch_recipe_with_roots(
    mut recipe: recipe::StageRecipe,
    assets_root: Option<&Path>,
    twin_root: Option<&lunco_assets_core::TwinReadScope>,
    limits: StageClosureLimits,
) -> Result<recipe::StageRecipe> {
    anyhow::ensure!(
        recipe.bytes.contains_key(&recipe.root_id),
        "USD captured root `{}` is missing",
        recipe.root_id
    );
    if let Some(session_layer) = &recipe.session_layer {
        anyhow::ensure!(
            recipe.bytes.contains_key(session_layer),
            "USD captured session `{session_layer}` is missing"
        );
    }
    let mut total_bytes = recipe.bytes.values().try_fold(0usize, |total, bytes| {
        total
            .checked_add(bytes.len())
            .ok_or_else(|| anyhow!("USD layer closure byte count overflowed"))
    })?;
    check_stage_closure_limits(&limits, recipe.bytes.len(), 0, 0, total_bytes)?;
    let mut bytes = std::mem::take(&mut recipe.bytes);
    let mut seen = bytes
        .keys()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    let mut queue = bytes
        .keys()
        .cloned()
        .map(|id| (id, 0usize))
        .collect::<Vec<_>>();
    queue.sort_by(|left, right| right.0.cmp(&left.0));
    let mut diagnostics = Vec::new();
    while let Some((id, depth)) = queue.pop() {
        let raw = bytes.get(&id).expect("queued USD layer is present");
        let child_ids = raw.child_layer_ids(&id)?;
        check_stage_closure_limits(&limits, seen.len(), depth, child_ids.len(), total_bytes)?;
        for child_id in child_ids {
            if !seen.insert(child_id.clone()) {
                continue;
            }
            let child_depth = depth + 1;
            check_stage_closure_limits(&limits, seen.len(), child_depth, 0, total_bytes)?;
            let child = lunco_assets_core::read_asset_bytes_in_scope(
                &child_id,
                assets_root,
                twin_root,
                limits.max_bytes.saturating_sub(total_bytes),
            );
            let child = match child {
                Ok(child) => child,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    diagnostics.push(StageDependencyDiagnostic::missing(
                        id.clone(),
                        child_id.clone(),
                    ));
                    continue;
                }
                Err(error) => {
                    return Err(anyhow!(
                        "failed to fetch USD composition dependency {child_id} for {id}: {error}"
                    ));
                }
            };
            total_bytes = total_bytes
                .checked_add(child.len())
                .ok_or_else(|| anyhow!("USD layer closure byte count overflowed"))?;
            check_stage_closure_limits(&limits, seen.len(), child_depth, 0, total_bytes)?;
            bytes.insert(child_id.clone(), child.into());
            queue.push((child_id, child_depth));
        }
    }
    recipe.bytes = bytes;
    recipe.dependency_diagnostics = diagnostics;
    Ok(recipe)
}

#[cfg(target_arch = "wasm32")]
pub fn compose_file_to_stage_with_roots(
    path: &Path,
    assets_root: Option<&Path>,
    twin_root: Option<&lunco_assets_core::TwinReadScope>,
    registry: std::sync::Arc<openusd::usd::SchemaRegistry>,
) -> Result<Stage> {
    let _ = (path, assets_root, twin_root, registry);
    Err(anyhow!(
        "synchronous USD composition is unavailable on wasm; load the stage through lunco-usd-bevy"
    ))
}

/// Discover USD-layer dependencies through the native format reader and asset
/// visitor. Results follow sorted authored spellings before anchoring, so a
/// recipe can reanchor relative and absolute arcs without changing their pairing.
/// Fetch adapters consume the identifiers; they do not parse USD.
pub fn child_layer_ids(id: &str, raw: &[u8]) -> Result<Vec<String>> {
    recipe::StageLayerBytes::from(raw.to_vec()).child_layer_ids(id)
}

fn child_layer_ids_for_layer(id: &str, raw: &recipe::StageLayerBytes) -> Result<Vec<String>> {
    let anchor = ResolvedPath::new(id);
    authored_dependencies(id, raw)?
        .into_iter()
        .map(|arc| canonicalize_at(&arc, Some(&anchor)))
        .filter_map(|result| match result {
            Ok(path) if is_usd_layer(Path::new(&path)) => Some(Ok(path)),
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        })
        .collect()
}

/// The native rewrite visitor includes inactive list-op items. Normalize only
/// the analysis copy with native ListOp evaluation before walking its paths;
/// source opinions and expression spellings stay intact. This does not use
/// UsdUtilsComputeAllDependencies, whose expansion contract currently refuses
/// variable expressions and UDIM patterns accepted by the stage reader.
fn authored_dependencies(id: &str, raw: &recipe::StageLayerBytes) -> Result<Vec<String>> {
    canonicalize_at(id, None)?;
    raw.validate_nesting()?;
    let mut layer = openusd::sdf::Layer::from_bytes(id, raw.asset_buffer())?;
    validate_layer_structure(id, layer.data())?;
    dependency_paths(&mut layer)
}

/// Inspect dependencies in parsed authored opinions without requesting a text
/// representation. Native Sdf copying and the asset visitor own this analysis;
/// normalization affects only the private analysis layer.
pub fn layer_dependency_paths(data: &dyn openusd::sdf::AbstractData) -> Result<Vec<String>> {
    let root = openusd::sdf::Path::abs_root();
    if data.spec_type(&root) != Some(openusd::sdf::SpecType::PseudoRoot) {
        return Err(anyhow!(
            "dependency analysis requires a USD layer pseudo-root"
        ));
    }
    let mut layer = openusd::sdf::Layer::new_anonymous("dependencies");
    layer.edit(|edit| {
        openusd::sdf::copy_spec(data, &root, edit.data_mut(), &root)?;
        Ok(())
    })?;
    dependency_paths(&mut layer)
}

fn dependency_paths(layer: &mut openusd::sdf::Layer) -> Result<Vec<String>> {
    layer.edit(|edit| {
        let data = edit.data_mut();
        for path in data.spec_paths() {
            for field in [
                openusd::sdf::FieldKey::References,
                openusd::sdf::FieldKey::Payload,
            ] {
                let applied = match data.try_field(&path, field.as_str())?.as_deref() {
                    Some(openusd::sdf::Value::ReferenceListOp(op)) => {
                        Some(openusd::sdf::Value::ReferenceListOp(
                            openusd::sdf::ReferenceListOp::explicit(op.flatten()),
                        ))
                    }
                    Some(openusd::sdf::Value::PayloadListOp(op)) => {
                        Some(openusd::sdf::Value::PayloadListOp(
                            openusd::sdf::PayloadListOp::explicit(op.flatten()),
                        ))
                    }
                    _ => None,
                };
                if let Some(applied) = applied {
                    data.set_field(&path, field.as_str(), applied);
                }
            }
        }
        Ok(())
    })?;
    let mut paths = Vec::new();
    openusd::usd_utils::modify_asset_paths(
        layer,
        |path| {
            paths.push(path.to_owned());
            path.to_owned()
        },
        true,
    )?;
    paths.sort();
    paths.dedup();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_prim_child_names_fail_before_composition() {
        let id = "lunco://fixtures/invalid-wheel.usda";
        let invalid = br#"#usda 1.0
def Xform "Vehicle" {
    over "Carrier" {}
    over "Carrier/Wheel" { float physics:mass = 18 }
}
"#;
        let error = child_layer_ids(id, invalid).unwrap_err().to_string();
        assert!(error.contains(id), "{error}");
        assert!(error.contains("/Vehicle"), "{error}");
        assert!(
            error.contains("invalid child name `Carrier/Wheel`"),
            "{error}"
        );
        assert!(parse_usda(std::str::from_utf8(invalid).unwrap()).is_err());
        let valid = br#"#usda 1.0
def Xform "Vehicle" (
    prepend variantSets = "drive"
    variants = { string drive = "physical" }
) {
    variantSet "drive" = {
        "physical" {
            over "Carrier" {
                over "Wheel" { float physics:mass = 18 }
            }
        }
    }
}
"#;
        assert!(child_layer_ids("lunco://fixtures/valid-wheel.usda", valid).is_ok());
        assert!(parse_usda(std::str::from_utf8(valid).unwrap()).is_ok());
        let layer = openusd::sdf::Layer::from_bytes(id, invalid.to_vec()).unwrap();
        let format = openusd::sdf::LayerRegistry::find_by_extension("usdc").unwrap();
        let binary = format.write_bytes(layer.data()).unwrap();
        assert!(child_layer_ids("lunco://fixtures/invalid-wheel.usdc", &binary.bytes).is_err());
    }

    #[test]
    fn asset_provenance_follows_the_strongest_contributing_layer() {
        let root = "twin://fixture/scenes/root.usda";
        let child = "twin://fixture/scenes/parts/child.usda";
        let bytes = std::collections::HashMap::from([
            (
                root.to_owned(),
                br#"#usda 1.0
                def Scope "Instance" (prepend references = @parts/child.usda@</Source>) {
                    asset override = @parent.png@
                    asset blocked = None
                }
            "#
                .to_vec()
                .into(),
            ),
            (
                child.to_owned(),
                br#"#usda 1.0
                (expressionVariables = { string NAME = "image" })
                def Scope "Source" {
                    asset image = @textures/image # %.png@
                    asset override = @child.png@
                    asset blocked = @blocked.png@
                    asset[] images = [@textures/a.png@, @textures/missing.png@]
                    asset expression = @`"textures/${NAME}.png"`@
                    asset binary = @meshes/model.glb@
                }
            "#
                .to_vec()
                .into(),
            ),
        ]);
        let stage = Stage::builder()
            .schema_registry(openusd_schemas::schema_registry())
            .resolver(LuncoUsdResolver::new(bytes).unwrap())
            .open(root)
            .unwrap();
        let asset = |name: &str| {
            stage
                .attribute(openusd::sdf::Path::new(&format!("/Instance.{name}")).unwrap())
                .unwrap()
                .get::<openusd::sdf::AssetPath>()
                .unwrap()
        };
        let identifier = |name: &str, asset: &openusd::sdf::AssetPath| {
            let attr = stage.attribute(format!("/Instance.{name}")).unwrap();
            let info = attr.resolve_info().unwrap();
            let anchor = ResolvedPath::new(&info.spec_site().unwrap().layer);
            canonicalize_at(asset.asset_path(), Some(&anchor)).unwrap()
        };
        let image = asset("image").unwrap();
        assert_eq!(image.as_str(), "textures/image # %.png");
        assert_eq!(
            identifier("image", &image),
            "twin://fixture/scenes/parts/textures/image # %.png"
        );
        assert_eq!(
            image.resolved_path(),
            None,
            "identity does not require payload existence"
        );
        assert_eq!(
            identifier("override", &asset("override").unwrap()),
            "twin://fixture/scenes/parent.png"
        );
        assert_eq!(asset("blocked"), None);
        let images = stage
            .attribute(openusd::sdf::Path::new("/Instance.images").unwrap())
            .unwrap()
            .get::<Vec<openusd::sdf::AssetPath>>()
            .unwrap()
            .unwrap();
        assert_eq!(
            identifier("images", &images[1]),
            "twin://fixture/scenes/parts/textures/missing.png"
        );
        let expression = asset("expression").unwrap();
        assert_eq!(expression.as_str(), "`\"textures/${NAME}.png\"`");
        assert_eq!(
            identifier("expression", &expression),
            "twin://fixture/scenes/parts/textures/image.png"
        );
        assert_eq!(
            identifier("binary", &asset("binary").unwrap()),
            "twin://fixture/scenes/parts/meshes/model.glb"
        );
    }

    #[test]
    fn child_layer_ids_normalize_windows_separators_in_twin_uris() {
        let source = r#"#usda 1.0
(
    subLayers = [
        @twin://fixture\sim\scenes\traverse.usda@
    ]
)
"#;

        assert_eq!(
            child_layer_ids("twin://fixture/sim/scenes/entry.usda", source.as_bytes())
                .expect("valid scene layer"),
            vec!["twin://fixture/sim/scenes/traverse.usda"]
        );
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn compose_reads_a_windows_authored_twin_sublayer_on_every_native_os() {
        let temp = tempfile::tempdir().expect("temporary Twin root");
        let scene = temp.path().join("sim/scenes/entry.usda");
        let world = temp.path().join("sim/scenes/traverse.usda");
        lunco_storage::ensure_directory_sync(scene.parent().expect("scene parent"))
            .expect("create scene parent");
        lunco_storage::ensure_directory_sync(world.parent().expect("world parent"))
            .expect("create world parent");
        lunco_storage::write_file_sync(
            &scene,
            br#"#usda 1.0
(
    subLayers = [
        @twin://fixture\sim\scenes\traverse.usda@
    ]
)
"#,
        )
        .expect("write scene");
        lunco_storage::write_file_sync(&world, b"#usda 1.0\ndef Scope \"Traverse\" {}\n")
            .expect("write world");

        compose_file_to_stage_with_roots(
            &scene,
            None,
            Some(&lunco_assets_core::TwinReadScope::declared("fixture", temp.path()).unwrap()),
            openusd_schemas::schema_registry(),
        )
        .expect("a Windows-authored Twin URI composes on this OS");
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn external_twin_composition_reads_authored_engine_layers() {
        let temp = tempfile::tempdir().expect("temporary Twin root");
        let scene = temp.path().join("scenes/external_twin_surface_ops.usda");
        lunco_storage::ensure_directory_sync(scene.parent().expect("scene parent"))
            .expect("create scene parent");
        lunco_storage::write_file_sync(
            &scene,
            br#"#usda 1.0
(
    subLayers = [
        @lunco://scenes\base\lunar_surface.usda@
    ]
)
"#,
        )
        .expect("write external Twin scene");

        compose_file_to_stage_with_roots(
            &scene,
            None,
            Some(&lunco_assets_core::TwinReadScope::declared("fixture", temp.path()).unwrap()),
            openusd_schemas::schema_registry(),
        )
        .expect("external Twin can resolve authored engine layers");
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn twin_root_references_bind_to_the_composing_twin() {
        let temp = tempfile::tempdir().expect("temporary Twin root");
        let root = lunco_storage::canonicalize_file_path(temp.path()).expect("canonical root");
        let scene = root.join("scenes/surface.usda");
        let world = root.join("environments/world.usda");
        for (path, source) in [
            (
                &scene,
                "#usda 1.0\n(\n    subLayers = [@twin:/environments/world.usda@]\n)\n",
            ),
            (&world, "#usda 1.0\ndef Scope \"World\" {}\n"),
        ] {
            lunco_storage::ensure_directory_sync(path.parent().expect("parent")).expect("parent");
            lunco_storage::write_file_sync(path, source.as_bytes()).expect("write layer");
        }
        let scope = lunco_assets_core::TwinReadScope::declared("fixture", &root).unwrap();

        let recipe = recipe_from_bytes_with_roots(
            &lunco_storage::file_path_to_uri(&scene).expect("scene URI"),
            lunco_storage::read_file_sync(&scene).expect("scene bytes"),
            None,
            Some(&scope),
            StageClosureLimits::default(),
        )
        .expect("layer closure");

        assert_eq!(recipe.dependency_diagnostics, Vec::new());
        assert_eq!(recipe.bytes.len(), 2);
        // Named by the Twin, not by the per-mount authority, so a second scope
        // for the same Twin gives a layer the same identity.
        assert_eq!(recipe.root_id, "twin://fixture/scenes/surface.usda");
    }

    #[test]
    fn rejects_deep_nesting_before_recursive_parser() {
        let mut source = String::from("#usda 1.0\n");
        for depth in 0..=MAX_USDA_NESTING {
            source.push_str(&format!("def Xform \"P{depth}\" {{\n"));
        }
        for _ in 0..=MAX_USDA_NESTING {
            source.push_str("}\n");
        }
        let error = parse_usda(&source).expect_err("deep USDA must be rejected");
        assert!(error.to_string().contains("nesting exceeds"));
    }

    #[test]
    fn delimiters_in_comments_strings_and_assets_are_not_structure() {
        let source = r#"#usda 1.0
# { [ ( } ] )
def Xform "World"
{
    custom string note = "{ [ ( } ] )"
    custom asset source = @asset/{nested}/mesh.usd@
}
"#;
        validate_usda_nesting(source).expect("quoted and commented delimiters are data");
        validate_usda_nesting("#usda 1.0\n/* { */ ( doc = '[ \\' (' )\n[@@, @@@a@{b@@@, @c@]\n")
            .expect("block comments, single quotes and triple asset delimiters are data");
        parse_usda(source).expect("valid USDA remains parseable");
    }

    #[test]
    fn closure_limits_reject_unbounded_graph_dimensions() {
        let limits = StageClosureLimits {
            max_layers: 2,
            max_dependencies_per_layer: 2,
            max_depth: 2,
            max_bytes: 8,
            max_parallel_reads: 2,
        };

        assert!(check_stage_closure_limits(&limits, 3, 0, 0, 0).is_err());
        assert!(check_stage_closure_limits(&limits, 1, 3, 0, 0).is_err());
        assert!(check_stage_closure_limits(&limits, 1, 0, 3, 0).is_err());
        assert!(check_stage_closure_limits(&limits, 1, 0, 0, 9).is_err());
        check_stage_closure_limits(&limits, 2, 2, 2, 8).expect("boundary values are permitted");
    }
}
