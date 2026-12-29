//! Path-addressed USD authoring for the document layer (Phase C2/C3).
//!
//! The document layer mutates its canonical `.usda` **authored data** through
//! openusd's path-addressed authoring engine. Editing `/World/Box.radius`
//! addresses that property structurally, so a nested `/World/Box/Inner.radius`
//! cannot be mistaken for the target.
//!
//! This module routes every edit through openusd's authoring engine instead.
//! The document's canonical representation is a Send-safe [`sdf::Data`] holding
//! the **root layer's own authored specs** (references, payloads, sublayers and
//! all — composition is NOT flattened in, so the data still round-trips
//! losslessly with external USD tools). To apply an edit we:
//!
//!   1. Copy the current [`sdf::Data`] directly into a writable in-memory root
//!      layer of a transient [`Stage`] using `sdf::copy_spec`. External
//!      dependencies remain unresolved; this path edits authored opinions.
//!   2. Author the edit by **SDF path** (`define_prim`, `create_attribute`,
//!      `remove_prim`) into that root layer. Path-addressed authoring cannot
//!      touch a sibling or nested prim that happens to share a name.
//!   3. Extract the root layer's authored specs back out as a fresh
//!      [`sdf::Data`] ([`extract_edit_layer_data`]) — references untouched,
//!      because the edit only added/removed opinions on the root layer.
//!
//! `Stage` is `!Send` (`Rc`-backed), so it never escapes a synchronous call; the
//! `sdf::Data` in and out is the Send-safe handoff the rest of the stack uses.

use anyhow::{Result, anyhow};
use lunco_usd_compose::parse_usda;
use openusd::ar::ResolvedPath;
use openusd::sdf::{self, AbstractData, Path as SdfPath, SpecData, Value};
use openusd::usd::Stage;
use openusd::usda;

/// Synthetic tag for a document's in-memory root layer. The `.usda` suffix
/// keeps diagnostics and any authored relative arcs in the textual USD domain.
const DOC_ROOT_ID: &str = "lunco://__lunco_document_root__.usda";

const HISTORY_SNAPSHOT_PRIM: &str = "__lunco_history_snapshot__";

/// A fully validated local history restore ready to author to one Sdf layer.
/// Prepare it against the current layer data, then apply it in that layer's
/// atomic edit so the normal USD change sink observes the exact local delta.
#[derive(Debug)]
pub struct SnapshotRestorePlan {
    parent: SdfPath,
    child_field: &'static str,
    restored_order: Vec<String>,
    specs: Vec<(SdfPath, sdf::SpecType, sdf::SpecData)>,
}

/// Serialize `data` to USDA text for persistence, export, and explicit source
/// replacement. Normal path-addressed edits use [`open_doc_stage`] directly
/// and do not pass through this formatter.
pub fn data_to_usda(data: &sdf::Data) -> Result<String> {
    usda::TextWriter::write_to_string(data).map_err(|e| anyhow!("serialize layer to USDA: {e}"))
}

/// Parse USDA `text` into a single root layer's [`sdf::Data`] (no composition).
/// Inverse of [`data_to_usda`]; used to load a document and to apply a
/// full-source replacement.
pub fn usda_to_data(text: &str) -> Result<sdf::Data> {
    parse_usda(text).map_err(|e| anyhow!("{e}"))
}

/// Encode replacement bytes with the native editable codec for this identity.
/// This preserves the resolver anchor and never stores text under a binary id.
pub fn layer_bytes(identifier: &str, data: &sdf::Data) -> Result<Vec<u8>> {
    let anchor = ResolvedPath::new(identifier);
    let extension = anchor
        .extension()
        .and_then(|extension| extension.to_str())
        .ok_or_else(|| anyhow!("USD layer has no UTF-8 format extension: {identifier}"))?;
    let format = sdf::LayerRegistry::find_by_extension(extension)
        .ok_or_else(|| anyhow!("unknown USD layer format: {identifier}"))?;
    if !format.caps().can_edit() {
        return Err(sdf::ExportError::NotEditable {
            identifier: identifier.to_owned(),
            format: format.format_id(),
        }
        .into());
    }
    Ok(format.write_bytes(data)?.bytes.as_ref().to_vec())
}

/// Capture one authored prim subtree as a self-contained USDA fragment.
///
/// The fragment contains only the selected spec subtree, remapped beneath a
/// reserved wrapper prim. It is suitable for typed document-history payloads:
/// unlike a layer snapshot, its size follows the edited subtree, and the
/// standard USDA parser/writer preserves arbitrary authored Sdf fields.
pub fn snapshot_prim_subtree(data: &dyn AbstractData, path: &SdfPath) -> Result<String> {
    if data.spec_type(path) != Some(sdf::SpecType::Prim) {
        return Err(anyhow!(
            "prim snapshot target {path} is not an authored prim spec"
        ));
    }
    let wrapper = SdfPath::new("/__lunco_history_snapshot__")
        .map_err(|error| anyhow!("history wrapper path: {error}"))?;
    let mut snapshot = history_snapshot_root()?;
    sdf::copy_spec_with(
        data,
        path,
        &mut snapshot,
        &wrapper,
        |_| sdf::CopyValue::Copy,
        sdf::should_copy_children,
    )
    .map_err(|error| anyhow!("copy prim subtree {path} into history snapshot: {error}"))?;
    data_to_usda(&snapshot)
}

/// Capture one authored property and any Sdf child specs below that property.
pub fn snapshot_property_subtree(
    data: &dyn AbstractData,
    path: &SdfPath,
    name: &str,
) -> Result<String> {
    let property = path
        .append_property(name)
        .map_err(|error| anyhow!("property snapshot path {path}.{name}: {error}"))?;
    if !matches!(
        data.spec_type(&property),
        Some(sdf::SpecType::Attribute | sdf::SpecType::Relationship)
    ) {
        return Err(anyhow!(
            "property snapshot target {property} is not an authored property"
        ));
    }
    let wrapper = SdfPath::new("/__lunco_history_snapshot__")
        .map_err(|error| anyhow!("history wrapper path: {error}"))?;
    let wrapper_property = wrapper
        .append_property(name)
        .map_err(|error| anyhow!("history wrapper property {name}: {error}"))?;
    let mut snapshot = history_snapshot_root()?;
    let mut shell = sdf::SpecData::new(sdf::SpecType::Prim);
    shell.add("specifier", sdf::Value::Specifier(sdf::Specifier::Def));
    shell.add("propertyChildren", sdf::Value::token_vec([name]));
    *snapshot.create_spec(wrapper.clone(), sdf::SpecType::Prim) = shell;
    sdf::copy_spec_with(
        data,
        &property,
        &mut snapshot,
        &wrapper_property,
        |_| sdf::CopyValue::Copy,
        sdf::should_copy_children,
    )
    .map_err(|error| anyhow!("copy property subtree {property} into history snapshot: {error}"))?;
    data_to_usda(&snapshot)
}

/// Return the authored order of a prim's direct children or properties, and
/// require the removed name to be present in that order.
pub fn snapshot_child_order(
    data: &dyn AbstractData,
    parent: &SdfPath,
    field: &str,
    child: &str,
) -> Result<Vec<String>> {
    let value = data
        .field(parent, field)
        .map_err(|error| anyhow!("read {field} at {parent}: {error}"))?;
    let order = match value.as_ref() {
        sdf::Value::TokenVec(values) => values.iter().map(ToString::to_string).collect(),
        sdf::Value::StringVec(values) => values.clone(),
        other => return Err(anyhow!("{field} at {parent} has invalid value {other:?}")),
    };
    if !order.iter().any(|name| name == child) {
        return Err(anyhow!("{field} at {parent} does not contain `{child}`"));
    }
    Ok(order)
}

/// Restore a prim subtree captured by [`snapshot_prim_subtree`]. Existing
/// specs are rejected; unrelated current siblings keep their order and the
/// restored name is placed relative to the nearest surviving authored sibling.
pub fn restore_prim_subtree(
    data: &mut dyn AbstractData,
    path: &SdfPath,
    snapshot_usda: &str,
    sibling_order: &[String],
) -> Result<()> {
    let plan = prepare_prim_subtree_restore(data, path, snapshot_usda, sibling_order)?;
    apply_snapshot_restore(data, plan);
    Ok(())
}

/// Validate and prepare a prim-subtree restore without mutating the layer.
pub fn prepare_prim_subtree_restore(
    data: &dyn AbstractData,
    path: &SdfPath,
    snapshot_usda: &str,
    sibling_order: &[String],
) -> Result<SnapshotRestorePlan> {
    let wrapper = SdfPath::new("/__lunco_history_snapshot__")
        .map_err(|error| anyhow!("history wrapper path: {error}"))?;
    if data.spec_type(path).is_some() {
        return Err(anyhow!(
            "cannot restore prim {path}: a target-layer spec already exists"
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("prim restore target {path} has no parent"))?;
    let name = path
        .name()
        .ok_or_else(|| anyhow!("prim restore target {path} has no name"))?;
    validate_snapshot_order(sibling_order, name, "prim")?;
    let restored_order = merged_child_order(data, &parent, "primChildren", sibling_order, name)?;
    let source = validate_snapshot(snapshot_usda, &wrapper, sdf::SpecType::Prim)?;
    let specs = remapped_snapshot_specs(&source, &wrapper, path)?;
    if specs.iter().all(|(target, _, _)| target != path) {
        return Err(anyhow!("prim snapshot has no root spec for {path}"));
    }
    ensure_destinations_absent(data, &specs)?;
    ensure_prim_parent(data, &parent, true)?;
    Ok(SnapshotRestorePlan {
        parent,
        child_field: "primChildren",
        restored_order,
        specs,
    })
}

/// Restore a property subtree captured by [`snapshot_property_subtree`].
pub fn restore_property_subtree(
    data: &mut dyn AbstractData,
    path: &SdfPath,
    name: &str,
    snapshot_usda: &str,
    sibling_order: &[String],
) -> Result<()> {
    let plan = prepare_property_subtree_restore(data, path, name, snapshot_usda, sibling_order)?;
    apply_snapshot_restore(data, plan);
    Ok(())
}

/// Validate and prepare a property-subtree restore without mutating the layer.
pub fn prepare_property_subtree_restore(
    data: &dyn AbstractData,
    path: &SdfPath,
    name: &str,
    snapshot_usda: &str,
    sibling_order: &[String],
) -> Result<SnapshotRestorePlan> {
    let wrapper = SdfPath::new("/__lunco_history_snapshot__")
        .map_err(|error| anyhow!("history wrapper path: {error}"))?;
    let wrapper_property = wrapper
        .append_property(name)
        .map_err(|error| anyhow!("history wrapper property {name}: {error}"))?;
    let property = path
        .append_property(name)
        .map_err(|error| anyhow!("property restore path {path}.{name}: {error}"))?;
    if data.spec_type(&property).is_some() {
        return Err(anyhow!(
            "cannot restore property {property}: a target-layer spec already exists"
        ));
    }
    validate_snapshot_order(sibling_order, name, "property")?;
    let restored_order = merged_child_order(data, path, "propertyChildren", sibling_order, name)?;
    let source = validate_snapshot(snapshot_usda, &wrapper, sdf::SpecType::Prim)?;
    if !matches!(
        source.spec_type(&wrapper_property),
        Some(sdf::SpecType::Attribute | sdf::SpecType::Relationship)
    ) {
        return Err(anyhow!("property snapshot has no property spec for {name}"));
    }
    let mut specs = remapped_snapshot_specs(&source, &wrapper, path)?;
    // The wrapper prim is scaffolding; only the property subtree is restored.
    specs.retain(|(target, _, _)| target != path);
    if specs.iter().all(|(target, _, _)| target != &property) {
        return Err(anyhow!(
            "property snapshot has no property spec for {property}"
        ));
    }
    ensure_destinations_absent(data, &specs)?;
    ensure_prim_parent(data, path, false)?;
    Ok(SnapshotRestorePlan {
        parent: path.clone(),
        child_field: "propertyChildren",
        restored_order,
        specs,
    })
}

/// Apply a validated local snapshot inside the caller's atomic Sdf layer edit.
pub fn apply_snapshot_restore(data: &mut dyn AbstractData, mut plan: SnapshotRestorePlan) {
    author_snapshot_specs(data, &mut plan.specs);
    data.set_field(
        &plan.parent,
        plan.child_field,
        sdf::Value::token_vec(plan.restored_order),
    );
}

fn history_snapshot_root() -> Result<sdf::Data> {
    let mut data = sdf::Data::new();
    let root = SdfPath::abs_root();
    let mut pseudo_root = sdf::SpecData::new(sdf::SpecType::PseudoRoot);
    pseudo_root.add(
        "primChildren",
        sdf::Value::token_vec([HISTORY_SNAPSHOT_PRIM]),
    );
    *data.create_spec(root, sdf::SpecType::PseudoRoot) = pseudo_root;
    Ok(data)
}

fn validate_snapshot(
    snapshot_usda: &str,
    wrapper: &SdfPath,
    expected_type: sdf::SpecType,
) -> Result<sdf::Data> {
    let source = usda_to_data(snapshot_usda)
        .map_err(|error| anyhow!("invalid history snapshot: {error}"))?;
    if source.spec_type(wrapper) != Some(expected_type) {
        return Err(anyhow!(
            "history snapshot is missing wrapper spec {wrapper}"
        ));
    }
    let root_order = snapshot_child_order(
        &source,
        &SdfPath::abs_root(),
        "primChildren",
        HISTORY_SNAPSHOT_PRIM,
    )?;
    if root_order.len() != 1 {
        return Err(anyhow!(
            "history snapshot must contain exactly one wrapper prim"
        ));
    }
    if source
        .spec_paths()
        .into_iter()
        .any(|path| path != SdfPath::abs_root() && !path.has_prefix(wrapper))
    {
        return Err(anyhow!("history snapshot contains specs outside {wrapper}"));
    }
    Ok(source)
}

fn remapped_snapshot_specs(
    source: &dyn AbstractData,
    wrapper: &SdfPath,
    destination: &SdfPath,
) -> Result<Vec<(SdfPath, sdf::SpecType, sdf::SpecData)>> {
    let mut specs = Vec::new();
    for source_path in source
        .spec_paths()
        .into_iter()
        .filter(|path| path != &SdfPath::abs_root() && path.has_prefix(wrapper))
    {
        let target_path = source_path
            .replace_prefix(wrapper, destination)
            .ok_or_else(|| anyhow!("could not map history spec {source_path} to {destination}"))?;
        let ty = source
            .spec_type(&source_path)
            .ok_or_else(|| anyhow!("history snapshot spec {source_path} is missing"))?;
        let mut spec = sdf::SpecData::new(ty);
        if let Some(fields) = source.list_fields(&source_path) {
            for field in fields {
                let value = source
                    .field(&source_path, &field)
                    .map_err(|error| {
                        anyhow!("read history field {field} at {source_path}: {error}")
                    })?
                    .into_owned();
                spec.add(field, value);
            }
        }
        specs.push((target_path, ty, spec));
    }
    Ok(specs)
}

fn ensure_destinations_absent(
    data: &dyn AbstractData,
    specs: &[(SdfPath, sdf::SpecType, sdf::SpecData)],
) -> Result<()> {
    if let Some((path, _, _)) = specs.iter().find(|(path, _, _)| data.has_spec(path)) {
        return Err(anyhow!(
            "cannot restore history spec {path}: a target-layer spec already exists"
        ));
    }
    Ok(())
}

fn ensure_prim_parent(
    data: &dyn AbstractData,
    parent: &SdfPath,
    allow_pseudo_root: bool,
) -> Result<()> {
    let actual = data.spec_type(parent);
    if matches!(actual, Some(sdf::SpecType::Prim | sdf::SpecType::Variant))
        || (allow_pseudo_root && actual == Some(sdf::SpecType::PseudoRoot))
    {
        Ok(())
    } else {
        Err(anyhow!(
            "history restore parent {parent} has invalid spec type {actual:?}"
        ))
    }
}

fn author_snapshot_specs(
    destination: &mut dyn AbstractData,
    specs: &mut [(SdfPath, sdf::SpecType, sdf::SpecData)],
) {
    for (path, ty, spec) in specs {
        destination.create_spec(path.clone(), *ty);
        for (field, value) in &spec.fields {
            destination.set_field(path, field, value.clone());
        }
    }
}

fn validate_snapshot_order(order: &[String], child: &str, kind: &str) -> Result<()> {
    if order.iter().filter(|name| name.as_str() == child).count() == 1 {
        Ok(())
    } else {
        Err(anyhow!(
            "{kind} history order must contain `{child}` exactly once"
        ))
    }
}

fn merged_child_order(
    data: &dyn AbstractData,
    parent: &SdfPath,
    field: &str,
    saved_order: &[String],
    restored_name: &str,
) -> Result<Vec<String>> {
    let mut current = match data
        .try_field(parent, field)
        .map_err(|error| anyhow!("read {field} at {parent}: {error}"))?
    {
        None => Vec::new(),
        Some(value) => match value.as_ref() {
            sdf::Value::TokenVec(values) => values.iter().map(ToString::to_string).collect(),
            sdf::Value::StringVec(values) => values.clone(),
            other => return Err(anyhow!("{field} at {parent} has invalid value {other:?}")),
        },
    };
    if current.iter().any(|name| name == restored_name) {
        return Err(anyhow!(
            "cannot restore `{restored_name}` at {parent}: it is already listed in {field}"
        ));
    }
    let position = saved_order
        .iter()
        .position(|name| name == restored_name)
        .ok_or_else(|| anyhow!("saved {field} order does not contain `{restored_name}`"))?;
    let next = saved_order[position + 1..]
        .iter()
        .find_map(|name| current.iter().position(|existing| existing == name));
    let insert_at = next.unwrap_or_else(|| {
        saved_order[..position]
            .iter()
            .rev()
            .find_map(|name| {
                current
                    .iter()
                    .position(|existing| existing == name)
                    .map(|i| i + 1)
            })
            .unwrap_or(position.min(current.len()))
    });
    current.insert(insert_at, restored_name.to_owned());
    Ok(current)
}

/// Open `data` as the root layer of a transient, writable [`Stage`]. Authoring
/// calls (`stage.define_prim`, `stage.create_attribute`, `stage.remove_prim`)
/// target the root layer by default, so callers author directly on the returned
/// stage and then pass it to [`extract_edit_layer_data`].
///
/// `Stage` is `!Send`; keep it on the stack of one synchronous edit. The root
/// layer is populated through the public SDF authoring interface, so an edit
/// never serializes or reparses the whole document.
pub fn open_doc_stage(data: &sdf::Data) -> Result<Stage> {
    let stage = Stage::builder()
        .resolver(lunco_usd_compose::LuncoUsdResolver::new(Default::default())?)
        .schema_registry(crate::schema::native_registry())
        .in_memory(DOC_ROOT_ID)
        .map_err(|e| anyhow!("create document stage: {e}"))?;
    populate_doc_root(stage, data)
}

/// Open the current document layers over the resolved authored root.
///
/// The document's `runtime` and `view` data are overlays, not edits to the base
/// layer. Keep them as USD session-layer opinions when composing references and
/// variants; flattening them into the root changes composition strength and can
/// hide children contributed by a selected variant.
/// The root opens at its admitted identifier and receives authored specs through
/// native Sdf copying. Session layers use native USDC buffers. Composition does
/// not require text export of the document's authored data.
pub fn open_doc_stage_with_layers(
    base: &sdf::Data,
    runtime: &sdf::Data,
    view: &sdf::Data,
    recipe: Option<&lunco_usd_compose::recipe::StageRecipe>,
) -> Result<Stage> {
    let input = {
        let _span = bevy::log::info_span!("usd_doc_stage_recipe").entered();
        document_stage_recipe(&sdf::Data::new(), runtime, view, recipe)?
    };
    let (stage, _) = {
        let _span = bevy::log::info_span!("usd_doc_stage_open_recipe").entered();
        lunco_usd_compose::open_recipe(input, crate::schema::native_registry())?
    };
    let _span = bevy::log::info_span!("usd_doc_stage_populate_root").entered();
    populate_doc_root(stage, base)
}

/// Explicit identities of one document's native authored layer stack.
/// Each root gets its own session opinions, even beside another root file.
pub struct DocumentLayerIds {
    /// Original authored root layer identity.
    pub base: String,
    /// Simulation and document runtime opinions.
    pub runtime: String,
    /// Editor presentation opinions.
    pub view: String,
    /// Native session layer containing view and runtime sublayers, and the
    /// start values of the running scene.
    pub session: String,
}

impl DocumentLayerIds {
    /// Derive distinct native layer identities from the exact root identity.
    pub fn for_root(root_id: &str) -> Self {
        Self {
            base: root_id.to_owned(),
            runtime: format!("{root_id}.__luncosim_document_runtime__.usdc"),
            view: format!("{root_id}.__luncosim_document_view__.usdc"),
            session: format!("{root_id}.__luncosim_document_session__.usdc"),
        }
    }
}

/// Capture the document's separate layers as a send-safe native stage input.
/// The root codec matches its identifier; runtime and view use native USDC.
/// Authored arcs and the original root identity are preserved. Runtime and view
/// are session opinions, never a merged root or a flattened scene.
pub fn document_stage_recipe(
    base: &sdf::Data,
    runtime: &sdf::Data,
    view: &sdf::Data,
    recipe: Option<&lunco_usd_compose::recipe::StageRecipe>,
) -> Result<lunco_usd_compose::recipe::StageRecipe> {
    let root_id = recipe
        .map(|recipe| recipe.root_id.as_str())
        .unwrap_or(DOC_ROOT_ID)
        .to_owned();
    let ids = DocumentLayerIds::for_root(&root_id);
    let session = document_session_layer(&ids, None);
    let mut output = recipe.cloned().unwrap_or_else(|| {
        lunco_usd_compose::recipe::StageRecipe::new(root_id.clone(), Default::default())
    });
    output.session_layer = Some(ids.session.clone());
    let root_bytes = layer_bytes(&root_id, base)?;
    output.bytes.insert(root_id, root_bytes.into());
    for (id, data) in [
        (ids.runtime, runtime),
        (ids.view, view),
        (ids.session, &session),
    ] {
        let bytes = layer_bytes(&id, data)?;
        output.bytes.insert(id, bytes.into());
    }
    Ok(output)
}

/// The session layer of a document stage. It holds the view and runtime layers,
/// and the start values of the running scene as its own, strongest, opinions.
fn document_session_layer(ids: &DocumentLayerIds, start_values: Option<&sdf::Data>) -> sdf::Data {
    let mut session = start_values.cloned().unwrap_or_default();
    let root = SdfPath::abs_root();
    if session.spec(&root).is_none() {
        session.create_spec(root.clone(), sdf::SpecType::PseudoRoot);
    }
    if let Some(spec) = session.spec_mut(&root) {
        spec.add(
            sdf::FieldKey::SubLayers.as_str(),
            Value::StringVec(vec![ids.view.clone(), ids.runtime.clone()]),
        );
    }
    session
}

/// Replace the start values that a captured document stage composes. `None`
/// leaves the stage with the document's own opinions.
pub fn set_recipe_start_values(
    recipe: &mut lunco_usd_compose::recipe::StageRecipe,
    start_values: Option<&sdf::Data>,
) -> Result<()> {
    let ids = DocumentLayerIds::for_root(&recipe.root_id);
    if recipe.session_layer.as_deref() != Some(ids.session.as_str()) {
        return Err(anyhow!(
            "stage {} has no document session layer",
            recipe.root_id
        ));
    }
    let bytes = layer_bytes(&ids.session, &document_session_layer(&ids, start_values))?;
    recipe.bytes.insert(ids.session, bytes.into());
    Ok(())
}

fn populate_doc_root(stage: Stage, data: &sdf::Data) -> Result<Stage> {
    let root_id = stage.root_layer().identifier().to_owned();
    let source = data.clone();
    let mut root = stage
        .layer_mut(&root_id)
        .ok_or_else(|| anyhow!("document stage has no root layer"))?;
    root.edit(|edit| {
        edit.pseudo_root_mut()?;
        sdf::copy_spec(
            &source,
            &SdfPath::abs_root(),
            edit.data_mut(),
            &SdfPath::abs_root(),
        )?;
        Ok(())
    })
    .map_err(|e| anyhow!("copy document root layer: {e}"))?;
    drop(root);
    Ok(stage)
}

/// Extract the **edit-target layer's** authored specs from `stage` as a fresh
/// [`sdf::Data`]. This is the document's new canonical representation after an
/// edit — references/payloads/sublayers are preserved verbatim because the edit
/// only altered opinions on the root layer; the composition is never flattened
/// in.
pub fn extract_edit_layer_data(stage: &Stage) -> Result<sdf::Data> {
    let target = stage.edit_target();
    let layer = stage
        .layer(target.layer_identifier())
        .ok_or_else(|| anyhow!("document stage has no edit-target layer"))?;
    sdf::Data::from_abstract(layer.data())
        .map_err(|error| anyhow!("extract edit-target layer: {error}"))
}

/// Author a `references = @asset_path@` arc onto the prim at `prim_path` in
/// `data` (an explicit single-item reference list — `asset_path` is the bare
/// path, no `@` delimiters; the serializer adds them). The prim spec must
/// already exist — a reference is prim metadata, so the caller defines the prim
/// first (e.g. [`open_doc_stage`] + `define_prim` + [`extract_edit_layer_data`]).
///
/// openusd's Stage authoring API exposes no `add_reference`, so this is authored
/// at the `sdf` level — the symmetric counterpart of how `compose` *reads*
/// `Value::ReferenceListOp`, kept here so the op layer never hand-builds openusd
/// value variants. The reference survives `data_to_usda` as a `references = @…@`
/// metadata opinion and is resolved at render time by the PCP composer. An
/// optional prim path keeps the target explicit for a referenced layer whose
/// selected variants are owned by a non-default prim.
pub fn author_reference(
    data: &mut sdf::Data,
    prim_path: &SdfPath,
    asset_path: &str,
    reference_prim_path: Option<&str>,
) -> Result<()> {
    let spec = data
        .spec_mut(prim_path)
        .ok_or_else(|| anyhow!("author_reference: no prim spec at {prim_path}"))?;
    let list_op = if reference_prim_path.is_some() {
        ReferenceListEdit::Prepend
    } else {
        ReferenceListEdit::Explicit
    };
    let value = reference_list_value(
        &[(
            asset_path.to_owned(),
            reference_prim_path.map(str::to_owned),
        )],
        list_op,
    )?;
    spec.add("references", value);
    Ok(())
}

/// The ordinary USD list-edit forms supported by the document's typed
/// reference operation. This stays in the authoring owner so callers do not
/// hand-build `sdf::ReferenceListOp` values or duplicate path conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceListEdit {
    /// Add the arcs before the weaker/composed list.
    Prepend,
    /// Add the arcs after the weaker/composed list.
    Append,
    /// Add the arcs without changing their relative position.
    Add,
    /// Remove matching arcs from weaker opinions.
    Delete,
    /// Replace the complete list; an empty input explicitly clears it.
    Explicit,
}

/// Build a typed OpenUSD reference list value from the document operation's
/// plain asset identities. The returned value is suitable for either
/// `Prim::set_metadata` or an authored SDF spec.
pub fn reference_list_value(
    arcs: &[(String, Option<String>)],
    edit: ReferenceListEdit,
) -> Result<Value> {
    let references = arcs
        .iter()
        .map(|(asset_path, prim_path)| {
            let prim_path = prim_path
                .as_deref()
                .map(SdfPath::new)
                .transpose()
                .map_err(|error| anyhow!("invalid referenced prim path: {error}"))?
                .unwrap_or_default();
            Ok(sdf::Reference {
                asset_path: asset_path.clone(),
                prim_path,
                ..Default::default()
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let op = match edit {
        ReferenceListEdit::Prepend => sdf::ReferenceListOp::prepended(references),
        ReferenceListEdit::Append => sdf::ReferenceListOp::appended(references),
        ReferenceListEdit::Add => sdf::ReferenceListOp::added(references),
        ReferenceListEdit::Delete => sdf::ReferenceListOp::deleted(references),
        ReferenceListEdit::Explicit => sdf::ReferenceListOp::explicit(references),
    };
    Ok(Value::ReferenceListOp(op))
}

/// Write one transform channel of a prim in the type the prim declares for it.
///
/// USD offers every channel in single and in double precision, and an override
/// keeps the declared one: `UsdGeomXformCommonAPI`, and so most authoring tools,
/// declare rotation and scale as `float3`. That declaration is where the value is
/// rounded to f32. A channel that nothing declares yet becomes a `double3`.
pub fn author_xform_channel(
    stage: &Stage,
    path: &str,
    op_name: &str,
    value: [f64; 3],
) -> Result<()> {
    let attribute = stage.create_attribute(format!("{path}.{op_name}"), "double3")?;
    if attribute.type_name()? != Some(sdf::ValueTypeName::from("float3")) {
        attribute.set(value)?;
        return Ok(());
    }
    let single = value.map(|component| component as f32);
    if single.iter().any(|component| !component.is_finite()) {
        return Err(anyhow!(
            "`{path}.{op_name}` is a float3 and cannot hold {value:?}"
        ));
    }
    attribute.set(single)?;
    Ok(())
}

/// Remove the time sample at `time` from the attribute at `attr_path`, the
/// symmetric counterpart of authoring one via openusd's `Attribute::set_at`.
/// Returns the removed [`Value`] (so the op layer can build a typed inverse) or
/// `None` if the attribute carried no sample at that exact time. When the last
/// sample is removed the `timeSamples` field is cleared entirely, so the spec
/// round-trips identically to one that never authored samples.
///
/// openusd's Stage `Attribute` API exposes sample *authoring* (`set_at`) but no
/// per-sample erase, so this drops to the `sdf` spec level — the same level at
/// which [`author_reference`] writes reference metadata.
pub fn remove_time_sample(
    data: &mut sdf::Data,
    attr_path: &SdfPath,
    time: f64,
) -> Result<Option<Value>> {
    let Some(spec) = data.spec_mut(attr_path) else {
        return Ok(None);
    };
    let Some(Value::TimeSamples(mut map)) = spec.get("timeSamples").cloned() else {
        return Ok(None);
    };
    // `total_cmp` matches the total ordering openusd's `set_time_sample` uses, so
    // a sample authored at any `f64` (incl. signed zero / NaN) is locatable here.
    let Some(idx) = map.iter().position(|(t, _)| t.total_cmp(&time).is_eq()) else {
        return Ok(None);
    };
    let (_, removed) = map.remove(idx);
    if map.is_empty() {
        spec.remove("timeSamples");
    } else {
        spec.add("timeSamples", Value::TimeSamples(map));
    }
    Ok(Some(removed))
}

/// Parse a single attribute value literal (e.g. `"(1, 0, 0)"`, `"0.5"`,
/// `"(0.2, 0.2, 0.8)"`) of the given USD `type_name` into an [`sdf::Value`], by
/// embedding it in a throwaway USDA snippet and letting openusd's own parser do
/// the typing. General over every value type the parser understands, so the
/// document op layer doesn't reimplement USD value literal parsing.
pub fn parse_attribute_value(type_name: &str, literal: &str) -> Result<Value> {
    let snippet = format!("#usda 1.0\ndef \"_v\"\n{{\n    {type_name} _a = {literal}\n}}\n");
    let data = usda_to_data(&snippet)?;
    let attr = SdfPath::new("/_v._a").map_err(|e| anyhow!("attr path: {e}"))?;
    data.spec(&attr)
        .and_then(|s| s.get("default"))
        .cloned()
        .ok_or_else(|| anyhow!("could not parse `{type_name} = {literal}` into a USD value"))
}

/// Normalize a USDA literal through the OpenUSD parser and writer.
///
/// Adapters can use this for values assembled from typed controls without
/// maintaining a second literal formatter. The returned spelling is the
/// canonical spelling used by typed document inverses.
pub fn normalize_value_literal(type_name: &str, literal: &str) -> Result<String> {
    let value = parse_attribute_value(type_name, literal)?;
    value_to_literal(type_name, value)
        .ok_or_else(|| anyhow!("USD value type `{type_name}` has no USDA literal form"))
}

/// Inverse of [`parse_attribute_value`]: format `value` (of USD type
/// `type_name`) back into the USDA literal that `parse_attribute_value(type_name,
/// <literal>)` would re-read to the same value. Delegates to the native
/// writer-side formatter ([`openusd::usda::TextWriter::value_to_string`]) so every
/// value type — including arrays and matrices, which it emits single-line —
/// formats exactly as the parser expects; no hand-maintained per-type formatter
/// to drift.
///
/// Returns `None` only for values with no USDA literal form (`Value::None`,
/// `Value::Value`). Callers use this for *typed* op inverses (so undo replays
/// incrementally) and fall back to a whole-layer snapshot inverse on `None`,
/// which is always correct; so a miss here only costs a coarser undo, never
/// correctness.
pub fn value_to_literal(type_name: &str, value: Value) -> Option<String> {
    let _ = type_name; // typing is carried by the value itself
    openusd::usda::TextWriter::value_to_string(&value).ok()
}

/// Prepare authored base/runtime opinions for a dependent-layer patch.
///
/// The dependent stage retains its native composition arcs, so this transport
/// combines local Sdf opinions while preserving reference, payload and variant
/// specs. Runtime stage reads and document inspection use native composition.
/// Returns an error if a composite opinion cannot be reduced losslessly.
pub fn compose_layers(base: &sdf::Data, runtime: &sdf::Data) -> Result<sdf::Data> {
    let mut out = base.clone();
    for (path, rspec) in runtime.iter() {
        match out.spec_mut(path) {
            Some(bspec) => {
                // Value resolution picks the strongest layer with ANY value
                // opinion: a runtime `default` must block a base `timeSamples`
                // (and vice versa), so the two value fields replace as a UNIT.
                // A per-field merge would let a weaker layer's samples outlive
                // a stronger layer's default.
                if rspec
                    .fields
                    .iter()
                    .any(|(k, _)| k == "default" || k == "timeSamples")
                {
                    bspec.remove("default");
                    bspec.remove("timeSamples");
                }
                for (key, value) in &rspec.fields {
                    if key == "primChildren" || key == "propertyChildren" {
                        // Both are ordering token-lists (the `TextWriter` emits a
                        // prim's children/attributes by enumerating these): a
                        // runtime sparse `over` names only the prims/attributes IT
                        // touched, so blindly overwriting would drop every base
                        // sibling on serialize. Union instead — keep base order,
                        // append runtime-only names.
                        union_token_list(bspec, key, value);
                    } else if key == "specifier" {
                        // Keep the strongest layer's DEFINING specifier. A runtime
                        // sparse edit authors `over` prims (an overlay opinion);
                        // blindly copying that would DOWNGRADE the base's `def` →
                        // `over`. When this merged layer is later serialized and
                        // re-parsed standalone (the E1b twin overlay → `UsdLoader`
                        // path), an `over` with no underlying `def` defines
                        // nothing, so the whole subtree would silently vanish.
                        merge_specifier(bspec, value);
                    } else if let Some(merged) = merge_composite(bspec.get(key), value)
                        .map_err(|error| anyhow!("compose field {key} at {path}: {error}"))?
                    {
                        // Dictionaries merge key-wise, list-ops compose stronger-
                        // over-weaker — never wholesale replacement.
                        bspec.add(key, merged);
                    } else {
                        // Runtime opinion wins (stronger layer). `add` upserts
                        // in place, preserving field order.
                        bspec.add(key, value.clone());
                    }
                }
            }
            None => {
                // Runtime-only spec: copy it in wholesale.
                *out.create_spec(path.clone(), rspec.ty) = rspec.clone();
            }
        }
    }
    Ok(out)
}

/// Compose the runtime `specifier` opinion onto the base spec: the composed
/// specifier is the strongest layer's DEFINING opinion. `over` is NOT a
/// defining opinion — it contributes nothing, so a sparse runtime `over` keeps
/// the base's specifier (a downgrade would lose the prim once the merged layer
/// is serialized and re-parsed standalone: an `over` with no `def` defines
/// nothing). `def` and `class` are both defining, so a runtime `def` OR `class`
/// wins over whatever the base authored — base `def` ⊕ runtime `class` = `class`.
fn merge_specifier(bspec: &mut SpecData, rval: &Value) {
    let runtime = match rval {
        Value::Specifier(s) => *s,
        // Non-specifier value under the `specifier` key — shouldn't happen; just
        // take the runtime opinion verbatim.
        _ => {
            bspec.add("specifier", rval.clone());
            return;
        }
    };
    match runtime {
        // No defining opinion from the stronger layer: keep the base's, unless
        // the base authored none at all.
        sdf::Specifier::Over => {
            if !matches!(bspec.get("specifier"), Some(Value::Specifier(_))) {
                bspec.add("specifier", Value::Specifier(runtime));
            }
        }
        // A defining opinion from the stronger layer wins outright.
        sdf::Specifier::Def | sdf::Specifier::Class => {
            bspec.add("specifier", Value::Specifier(runtime));
        }
    }
}

/// Compose a runtime field value onto the base's same-keyed value for the two
/// composite kinds USD does NOT replace wholesale: dictionaries (`customData`,
/// `assetInfo`) use native recursive composition, and list-ops (`references`,
/// `apiSchemas`, relationship / connection targets) compose per the spec's
/// list-op application, the stronger
/// op applied over the weaker (native `ListOp::combined_with`, its
/// `SdfListOp::ComposeAndReduce`). An explicit stronger op still replaces the
/// weaker entirely, exactly as the spec requires. Returns `None` for every
/// other pairing — the caller then replaces plainly. Rejects list operations
/// whose composition cannot be represented losslessly by one layer.
fn merge_composite(base: Option<&Value>, runtime: &Value) -> Result<Option<Value>> {
    use Value as V;
    let Some(base) = base else {
        return Ok(None);
    };
    let merged = match (runtime, base) {
        (V::Dictionary(r), V::Dictionary(b)) => {
            let mut merged = r.clone();
            merged.over(b.clone());
            Some(V::Dictionary(merged))
        }
        (V::TokenListOp(r), V::TokenListOp(b)) => r.combined_with(b).map(V::TokenListOp),
        (V::StringListOp(r), V::StringListOp(b)) => r.combined_with(b).map(V::StringListOp),
        (V::PathListOp(r), V::PathListOp(b)) => r.combined_with(b).map(V::PathListOp),
        (V::ReferenceListOp(r), V::ReferenceListOp(b)) => {
            r.combined_with(b).map(V::ReferenceListOp)
        }
        (V::PayloadListOp(r), V::PayloadListOp(b)) => r.combined_with(b).map(V::PayloadListOp),
        (V::IntListOp(r), V::IntListOp(b)) => r.combined_with(b).map(V::IntListOp),
        (V::Int64ListOp(r), V::Int64ListOp(b)) => r.combined_with(b).map(V::Int64ListOp),
        (V::UIntListOp(r), V::UIntListOp(b)) => r.combined_with(b).map(V::UIntListOp),
        (V::UInt64ListOp(r), V::UInt64ListOp(b)) => r.combined_with(b).map(V::UInt64ListOp),
        _ => return Ok(None),
    };
    merged.map(Some).ok_or_else(|| {
        anyhow!("list operations cannot be represented losslessly in one authored layer")
    })
}

/// Union a runtime token-list ordering field (`primChildren` or `properties`)
/// into the base spec's, preserving base order and appending only names base
/// doesn't already list — so a runtime `over` that touches one child/attribute
/// doesn't drop the base's siblings when the merged layer is serialized.
fn union_token_list(bspec: &mut SpecData, key: &str, rval: &Value) {
    let Value::TokenVec(rnames) = rval else {
        bspec.add(key, rval.clone());
        return;
    };
    match bspec.get_mut(key) {
        Some(Value::TokenVec(bnames)) => {
            for k in rnames {
                if !bnames.iter().any(|x| x == k) {
                    bnames.push(k.clone());
                }
            }
        }
        _ => bspec.add(key, rval.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_usd_data::usd_data::UsdDataExt;

    const SCENE: &str = "#usda 1.0\n(\n    defaultPrim = \"World\"\n)\n\ndef Xform \"World\"\n{\n    def Sphere \"Box\"\n    {\n        double radius = 1\n        def Sphere \"Inner\"\n        {\n            double radius = 9\n        }\n    }\n}\n";

    #[test]
    fn source_codec_respects_native_editability() {
        let data = usda_to_data(SCENE).unwrap();
        for extension in ["usd", "usda", "usdc"] {
            let identifier = format!("lunco://models/root.{extension}");
            let bytes = layer_bytes(&identifier, &data).unwrap();
            let restored = sdf::Layer::from_bytes(&identifier, bytes).unwrap();
            assert_eq!(
                restored
                    .data()
                    .try_field(&SdfPath::new("/World/Box.radius").unwrap(), "default")
                    .unwrap()
                    .as_deref(),
                Some(&Value::Double(1.0))
            );
        }
        let package_format = sdf::LayerRegistry::find_by_extension("usdz").unwrap();
        assert!(package_format.caps().can_write());
        assert!(!package_format.caps().can_edit());
        assert!(package_format.write_bytes(&data).is_ok());
        let identifier = "lunco://models/root.usdz";
        let error = layer_bytes(identifier, &data).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<sdf::ExportError>(),
            Some(sdf::ExportError::NotEditable { identifier: rejected, format })
                if rejected == identifier && format == "usdz"
        ));
    }

    #[test]
    fn layered_stage_preserves_inheritance_identity_and_opinion_strength() {
        let base = usda_to_data(
            r#"#usda 1.0
(defaultPrim = "World")
class "Template" { double inherited = 17 }
def "World" (
    inherits = </Template>
    references = @parts/part.usda@</Part>
) {
    double value = 1
}
"#,
        )
        .unwrap();
        let runtime = usda_to_data(
            r#"#usda 1.0
over "World" { double value = 2 }
"#,
        )
        .unwrap();
        let view = usda_to_data(
            r#"#usda 1.0
over "World" { double value = 3 }
"#,
        )
        .unwrap();
        for extension in ["usda", "usdc", "usd"] {
            let root_id = format!("lunco://models/root.{extension}");
            let recipe = lunco_usd_compose::recipe::StageRecipe {
                root_id: root_id.to_owned(),
                session_layer: None,
                bytes: std::collections::HashMap::from([(
                    "lunco://models/parts/part.usda".to_owned(),
                    br#"#usda 1.0
def "Part" { double referenced = 23 }
"#
                    .to_vec()
                    .into(),
                )]),
                dependency_diagnostics: Vec::new(),
            };
            if extension != "usda" {
                let captured =
                    document_stage_recipe(&base, &runtime, &view, Some(&recipe)).unwrap();
                assert_eq!(captured.root_id, root_id);
                assert!(captured.session_layer.is_some());
                let (captured_stage, _) = lunco_usd_compose::open_recipe(
                    captured.clone(),
                    crate::schema::native_registry(),
                )
                .unwrap();
                assert_eq!(captured_stage.root_layer().identifier(), root_id.as_str());
                assert_eq!(
                    captured_stage
                        .attribute("/World.inherited")
                        .unwrap()
                        .get::<f64>()
                        .unwrap(),
                    Some(17.0)
                );
                assert_eq!(
                    captured_stage
                        .attribute("/World.referenced")
                        .unwrap()
                        .get::<f64>()
                        .unwrap(),
                    Some(23.0)
                );
                assert_eq!(
                    captured_stage
                        .attribute("/World.value")
                        .unwrap()
                        .get::<f64>()
                        .unwrap(),
                    Some(3.0)
                );
                let mut missing_session = captured.clone();
                missing_session
                    .bytes
                    .remove(missing_session.session_layer.as_ref().unwrap());
                assert!(
                    lunco_usd_compose::open_recipe(
                        missing_session,
                        crate::schema::native_registry()
                    )
                    .unwrap_err()
                    .to_string()
                    .contains("captured session")
                );
            }
            let stage = open_doc_stage_with_layers(&base, &runtime, &view, Some(&recipe)).unwrap();
            assert_eq!(stage.root_layer().identifier(), root_id.as_str());
            for (name, expected) in [("inherited", 17.0), ("referenced", 23.0), ("value", 3.0)] {
                let attribute = stage.attribute(format!("/World.{name}")).unwrap();
                assert_eq!(attribute.get::<f64>().unwrap(), Some(expected));
            }
            let extracted = extract_edit_layer_data(&stage).unwrap();
            assert_eq!(
                extracted
                    .spec(&SdfPath::new("/World").unwrap())
                    .unwrap()
                    .get("inheritPaths"),
                base.spec(&SdfPath::new("/World").unwrap())
                    .unwrap()
                    .get("inheritPaths")
            );
            assert_eq!(
                extracted
                    .spec(&SdfPath::new("/World.value").unwrap())
                    .unwrap()
                    .get("default"),
                Some(&Value::Double(1.0))
            );
            let restored = usda_to_data(&data_to_usda(&extracted).unwrap()).unwrap();
            let world = SdfPath::new("/World").unwrap();
            for field in ["inheritPaths", "references"] {
                let authored = base.spec(&world).unwrap().get(field).unwrap();
                assert_eq!(restored.spec(&world).unwrap().get(field), Some(authored));
            }
        }
    }

    /// A reference arc authored onto a defined prim survives serialization back
    /// to USDA and re-parsing — the load-bearing property for the C4b spawn
    /// producer (a spawn = a runtime prim that `references` its asset).
    #[test]
    fn author_reference_round_trips_through_usda() {
        // Define the spawn prim exactly as `AddPrim` does (stage round-trip),
        // then author the reference into the extracted data.
        let stage =
            open_doc_stage(&usda_to_data("#usda 1.0\ndef Xform \"World\"\n{\n}\n").unwrap())
                .unwrap();
        stage.define_prim("/World/spawn_1").unwrap();
        let mut data = extract_edit_layer_data(&stage).unwrap();
        let prim = SdfPath::new("/World/spawn_1").unwrap();
        author_reference(&mut data, &prim, "vessels/rover.usda", None).unwrap();

        // Serializes as a `references = @…@` opinion...
        let text = data_to_usda(&data).unwrap();
        assert!(
            text.contains("@vessels/rover.usda@"),
            "USDA must carry the reference:\n{text}"
        );

        // ...and survives a re-parse as an explicit ReferenceListOp.
        let reparsed = usda_to_data(&text).unwrap();
        match reparsed.spec(&prim).and_then(|s| s.get("references")) {
            Some(Value::ReferenceListOp(op)) => {
                assert_eq!(op.explicit_items().len(), 1);
                assert_eq!(op.explicit_items()[0].asset_path, "vessels/rover.usda");
            }
            other => panic!("expected a ReferenceListOp at {prim}, got {other:?}"),
        }
    }

    /// [`value_to_literal`] is the exact inverse of [`parse_attribute_value`] for
    /// the single-line value types op inverses use (colors, scalars, tokens,
    /// small vectors): formatting a parsed value and re-parsing it yields the same
    /// value. This is what lets a `SetAttribute` undo carry a typed value instead
    /// of a whole-source snapshot.
    #[test]
    fn value_to_literal_round_trips_parse_attribute_value() {
        let cases = [
            ("color3f", "(1, 0.5, 0.25)"),
            ("float", "0.1"),
            ("double", "3.5"),
            ("int", "7"),
            ("bool", "true"),
            ("token", "\"srgb\""),
            ("float3", "(1, 2, 3)"),
        ];
        for (ty, literal) in cases {
            let parsed = parse_attribute_value(ty, literal)
                .unwrap_or_else(|e| panic!("parse {ty} = {literal}: {e}"));
            let round = value_to_literal(ty, parsed.clone())
                .unwrap_or_else(|| panic!("value_to_literal returned None for {ty} = {literal}"));
            let reparsed = parse_attribute_value(ty, &round)
                .unwrap_or_else(|e| panic!("re-parse {ty} = {round}: {e}"));
            assert_eq!(
                parsed, reparsed,
                "{ty}: {literal} → {round} must round-trip"
            );
        }
    }

    /// THE load-bearing property: a resolver-opened root layer is writable,
    /// path-addressed authoring lands in it, and `extract_edit_layer_data`
    /// reflects the change — proving the whole C2/C3 mechanic.
    #[test]
    fn author_round_trips_through_stage() {
        let data = usda_to_data(SCENE).unwrap();
        let stage = open_doc_stage(&data).unwrap();

        // Author a brand-new prim by SDF path.
        stage
            .define_prim("/World/Rover")
            .unwrap()
            .set_type_name("Xform")
            .unwrap();
        let out = extract_edit_layer_data(&stage).unwrap();

        assert_eq!(
            out.prim_type_name(&SdfPath::new("/World/Rover").unwrap())
                .as_deref(),
            Some("Xform"),
            "newly authored prim must appear in the extracted root layer data"
        );
        // Pre-existing structure survives.
        assert_eq!(
            out.prim_type_name(&SdfPath::new("/World/Box").unwrap())
                .as_deref(),
            Some("Sphere")
        );
    }

    /// CQ-503 anti-corruption property: setting the PARENT's `radius` must not
    /// touch the nested CHILD's same-named `radius`. This is exactly what text
    /// splicing could not guarantee.
    #[test]
    fn parent_attribute_edit_does_not_clobber_nested_child() {
        let data = usda_to_data(SCENE).unwrap();
        let stage = open_doc_stage(&data).unwrap();

        let val = parse_attribute_value("double", "2").unwrap();
        stage
            .create_attribute("/World/Box.radius", "double")
            .unwrap()
            .set(val)
            .unwrap();
        let out = extract_edit_layer_data(&stage).unwrap();

        assert_eq!(
            out.prim_attribute_value::<f64>(&SdfPath::new("/World/Box").unwrap(), "radius"),
            Some(2.0),
            "parent radius override must win"
        );
        assert_eq!(
            out.prim_attribute_value::<f64>(&SdfPath::new("/World/Box/Inner").unwrap(), "radius"),
            Some(9.0),
            "nested child's same-named radius must be untouched (CQ-503)"
        );
    }

    /// References authored on the root layer must survive an edit — the doc
    /// canonical is the root layer, NOT the flattened composition, so a
    /// `references = @other.usda@` opinion is preserved without resolving its
    /// external dependency.
    #[test]
    fn references_survive_authoring() {
        let with_ref = "#usda 1.0\ndef Xform \"World\"\n{\n    def \"Vehicle\" (\n        references = @vessels/rover.usda@\n    )\n    {\n    }\n}\n";
        let data = usda_to_data(with_ref).unwrap();
        let stage = open_doc_stage(&data).unwrap();

        stage
            .define_prim("/World/Light")
            .unwrap()
            .set_type_name("DistantLight")
            .unwrap();
        let out = extract_edit_layer_data(&stage).unwrap();

        let vehicle = SdfPath::new("/World/Vehicle").unwrap();
        assert!(
            out.spec(&vehicle)
                .and_then(|s| s.get("references"))
                .is_some(),
            "root-layer reference opinion must survive an unrelated edit"
        );
        assert_eq!(
            out.prim_type_name(&SdfPath::new("/World/Light").unwrap())
                .as_deref(),
            Some("DistantLight")
        );
    }

    /// `compose_layers` overlays runtime onto base: runtime-only prims appear,
    /// runtime attribute opinions win, base structure (incl. unrelated children)
    /// survives, and base references are preserved as opinions (not resolved).
    #[test]
    fn compose_layers_overlays_runtime_onto_base() {
        let base = usda_to_data(SCENE).unwrap(); // /World/Box(radius=1)/Inner(radius=9)
        // Runtime: override Box.radius and add a new sibling prim under /World.
        let runtime = usda_to_data(
            "#usda 1.0\nover \"World\"\n{\n    over \"Box\"\n    {\n        double radius = 7\n    }\n    def Sphere \"Obstacle\"\n    {\n    }\n}\n",
        )
        .unwrap();

        let composed = compose_layers(&base, &runtime).unwrap();

        // Runtime attribute opinion wins.
        assert_eq!(
            composed.prim_attribute_value::<f64>(&SdfPath::new("/World/Box").unwrap(), "radius"),
            Some(7.0)
        );
        // Base-only nested child survives untouched.
        assert_eq!(
            composed
                .prim_attribute_value::<f64>(&SdfPath::new("/World/Box/Inner").unwrap(), "radius"),
            Some(9.0)
        );
        // Runtime-only prim is present in the composed tree...
        assert_eq!(
            composed
                .prim_type_name(&SdfPath::new("/World/Obstacle").unwrap())
                .as_deref(),
            Some("Sphere")
        );
        // ...and `prim_children` of /World lists BOTH the base Box and the runtime Obstacle.
        let kids: Vec<String> = composed
            .prim_children(&SdfPath::new("/World").unwrap())
            .iter()
            .map(|p| p.name().unwrap_or_default().to_string())
            .collect();
        assert!(
            kids.contains(&"Box".to_string()),
            "base child survives: {kids:?}"
        );
        assert!(
            kids.contains(&"Obstacle".to_string()),
            "runtime child added: {kids:?}"
        );
    }

    /// A sparse runtime over retains the base definition when a dependent
    /// source layer is serialized and reparsed with its changed opinions.
    #[test]
    fn compose_layers_keeps_base_def_and_survives_roundtrip() {
        let base = usda_to_data(SCENE).unwrap(); // /World(def)/Box(def, radius=1)/Inner(def)
        let runtime = usda_to_data(
            "#usda 1.0\nover \"World\"\n{\n    over \"Box\"\n    {\n        double radius = 7\n    }\n}\n",
        )
        .unwrap();
        let composed = compose_layers(&base, &runtime).unwrap();

        // Specifier stays `def` on every overridden prim (not downgraded to over).
        for p in ["/World", "/World/Box"] {
            let spec = composed.spec(&SdfPath::new(p).unwrap()).unwrap();
            let specifier = spec
                .fields
                .iter()
                .find(|(k, _)| k == "specifier")
                .map(|(_, v)| v);
            assert!(
                matches!(specifier, Some(Value::Specifier(sdf::Specifier::Def))),
                "{p} must stay `def`, got {specifier:?}"
            );
        }

        // The override survives a serialize → reparse round-trip (what the live
        // world actually does when reloading the twin overlay).
        let text = data_to_usda(&composed).unwrap();
        let reparsed = usda_to_data(&text).unwrap();
        assert_eq!(
            reparsed.prim_attribute_value::<f64>(&SdfPath::new("/World/Box").unwrap(), "radius"),
            Some(7.0),
            "override must survive the round-trip:\n{text}"
        );
        // The base prim type + nested child survive the round-trip too.
        assert_eq!(
            reparsed
                .prim_type_name(&SdfPath::new("/World/Box").unwrap())
                .as_deref(),
            Some("Sphere"),
            "base prim type must survive:\n{text}"
        );
        assert_eq!(
            reparsed
                .prim_attribute_value::<f64>(&SdfPath::new("/World/Box/Inner").unwrap(), "radius"),
            Some(9.0),
            "nested base child must survive:\n{text}"
        );
    }

    /// A runtime sparse override of ONE attribute must not drop the prim's other
    /// attributes when the merged layer is serialized — the prim `properties`
    /// ordering list must be UNIONed, not overwritten. (The bug: a `SetAttribute`
    /// edit authors a runtime prim whose `properties` names only the edited attr,
    /// so a plain overwrite made `data_to_usda` emit only that one attr — e.g. a
    /// terrain Craters layer kept `density` but lost `lunco:layer`, sizeMode, ….)
    #[test]
    fn compose_layers_unions_properties_on_sparse_override() {
        let base = usda_to_data(
            "#usda 1.0\ndef Xform \"P\"\n{\n    custom float a = 1.0\n    custom float b = 2.0\n    custom string tag = \"keep\"\n}\n",
        )
        .unwrap();
        // Runtime sparse `over` touching only `a` — the shape SetAttribute authors.
        let runtime =
            usda_to_data("#usda 1.0\nover \"P\"\n{\n    custom float a = 9.0\n}\n").unwrap();
        let composed = compose_layers(&base, &runtime).unwrap();
        let text = data_to_usda(&composed).unwrap();
        let reparsed = usda_to_data(&text).unwrap();
        let p = SdfPath::new("/P").unwrap();
        assert_eq!(
            reparsed.prim_attribute_value::<f32>(&p, "a"),
            Some(9.0),
            "override lost:\n{text}"
        );
        assert_eq!(
            reparsed.prim_attribute_value::<f32>(&p, "b"),
            Some(2.0),
            "sibling `b` dropped:\n{text}"
        );
        assert_eq!(
            reparsed
                .prim_attribute_value::<String>(&p, "tag")
                .as_deref(),
            Some("keep"),
            "sibling `tag` dropped:\n{text}"
        );
    }

    /// A stronger layer's `default` blocks a weaker layer's `timeSamples`
    /// entirely: value resolution picks the strongest layer with ANY value
    /// opinion, so the merged attribute must carry the runtime default and NO
    /// base samples (which a per-field merge would have let survive and win).
    #[test]
    fn compose_layers_stronger_default_blocks_weaker_time_samples() {
        let base = usda_to_data(
            "#usda 1.0\ndef Xform \"P\"\n{\n    double r = 1\n    double r.timeSamples = {\n        0: 1,\n        10: 5,\n    }\n}\n",
        )
        .unwrap();
        let runtime = usda_to_data("#usda 1.0\nover \"P\"\n{\n    double r = 7\n}\n").unwrap();
        let composed = compose_layers(&base, &runtime).unwrap();
        let attr = SdfPath::new("/P.r").unwrap();
        let spec = composed.spec(&attr).unwrap();
        assert_eq!(
            spec.get("default"),
            Some(&Value::Double(7.0)),
            "runtime default must win"
        );
        assert!(
            spec.get("timeSamples").is_none(),
            "weaker-layer timeSamples must be blocked by the stronger default"
        );
    }

    /// Dictionary composition preserves weaker nested keys and respects stronger
    /// scalar opinions, including a scalar that replaces a dictionary.
    #[test]
    fn compose_layers_merges_custom_data_key_wise() {
        let base = usda_to_data(
            "#usda 1.0\ndef Xform \"P\"\n{\n    custom float a = 1.0 (\n        customData = {\n            double min = 0\n            double max = 10\n            dictionary limits = { double min = 1; double max = 11 }\n            dictionary mode = { token value = \"base\" }\n        }\n    )\n}\n",
        )
        .unwrap();
        let runtime = usda_to_data(
            "#usda 1.0\nover \"P\"\n{\n    custom float a = 1.0 (\n        customData = {\n            double max = 99\n            dictionary limits = { double max = 77 }\n            token mode = \"runtime\"\n        }\n    )\n}\n",
        )
        .unwrap();
        let composed = compose_layers(&base, &runtime).unwrap();
        let attr = SdfPath::new("/P.a").unwrap();
        let dict = match composed.spec(&attr).and_then(|s| s.get("customData")) {
            Some(Value::Dictionary(d)) => d.clone(),
            other => panic!("expected a customData dictionary, got {other:?}"),
        };
        assert_eq!(
            dict.get("max").cloned().and_then(|v| v.get::<f64>()),
            Some(99.0),
            "runtime key wins"
        );
        assert_eq!(
            dict.get("min").cloned().and_then(|v| v.get::<f64>()),
            Some(0.0),
            "base-only key survives"
        );
        let Some(Value::Dictionary(limits)) = dict.get("limits") else {
            panic!("expected nested limits dictionary");
        };
        assert_eq!(limits.get("min"), Some(&Value::Double(1.0)));
        assert_eq!(limits.get("max"), Some(&Value::Double(77.0)));
        assert_eq!(dict.get("mode"), Some(&Value::Token("runtime".into())));
    }

    /// The composed specifier is the strongest layer's DEFINING opinion: `over`
    /// is no opinion (base `def` survives it — pinned above), while `def` and
    /// `class` are both defining, so base `def` ⊕ runtime `class` = `class`.
    #[test]
    fn compose_layers_runtime_class_wins_over_base_def() {
        let base = usda_to_data("#usda 1.0\ndef Xform \"P\"\n{\n}\n").unwrap();
        let runtime = usda_to_data("#usda 1.0\nclass Xform \"P\"\n{\n}\n").unwrap();
        let composed = compose_layers(&base, &runtime).unwrap();
        let spec = composed.spec(&SdfPath::new("/P").unwrap()).unwrap();
        assert!(
            matches!(
                spec.get("specifier"),
                Some(Value::Specifier(sdf::Specifier::Class))
            ),
            "runtime `class` (a defining opinion) must win over base `def`"
        );
    }

    #[test]
    fn compose_layers_rejects_irreducible_list_operations_without_mutating_inputs() {
        let base = usda_to_data("#usda 1.0\ndef Xform \"P\" (append apiSchemas = [\"Weak\"]) {}\n")
            .unwrap();
        let runtime =
            usda_to_data("#usda 1.0\nover \"P\" (add apiSchemas = [\"Strong\"]) {}\n").unwrap();
        let base_before = data_to_usda(&base).unwrap();
        let runtime_before = data_to_usda(&runtime).unwrap();
        let error = compose_layers(&base, &runtime).unwrap_err().to_string();
        assert!(error.contains("apiSchemas at /P"), "{error}");
        assert!(error.contains("losslessly"), "{error}");
        assert_eq!(data_to_usda(&base).unwrap(), base_before);
        assert_eq!(data_to_usda(&runtime).unwrap(), runtime_before);
    }

    /// An empty runtime layer composes to exactly the base.
    #[test]
    fn compose_layers_empty_runtime_is_base() {
        let base = usda_to_data(SCENE).unwrap();
        let empty = usda_to_data("#usda 1.0\n").unwrap();
        let composed = compose_layers(&base, &empty).unwrap();
        assert_eq!(
            composed
                .prim_type_name(&SdfPath::new("/World/Box").unwrap())
                .as_deref(),
            Some("Sphere")
        );
    }

    /// `remove_prim` drops the whole subtree by path.
    #[test]
    fn remove_prim_drops_subtree() {
        let data = usda_to_data(SCENE).unwrap();
        let stage = open_doc_stage(&data).unwrap();

        stage.remove_prim("/World/Box").unwrap();
        let out = extract_edit_layer_data(&stage).unwrap();

        assert!(out.spec(&SdfPath::new("/World/Box").unwrap()).is_none());
        assert!(
            out.spec(&SdfPath::new("/World/Box/Inner").unwrap())
                .is_none()
        );
        assert_eq!(
            out.prim_type_name(&SdfPath::new("/World").unwrap())
                .as_deref(),
            Some("Xform"),
            "sibling structure survives"
        );
    }
}
