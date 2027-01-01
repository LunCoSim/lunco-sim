//! Send-safe USD projection data prepared at the asset boundary.
//!
//! OpenUSD's composed `Stage` is intentionally `!Send`, but the visual
//! projector does not need to retain OpenUSD handles after composition. This
//! module snapshots the composed read surface while the asset loader is on the
//! async path. The main thread then binds the owned facts to Bevy entities;
//! it does not parse USD, walk the hierarchy, resolve materials, or decode
//! transforms during initial scene materialisation.
//! Native composition and snapshot extraction run on Bevy's async-compute pool
//! after source-layer reads complete.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use bevy::prelude::Transform;
use openusd::sdf::{Path as SdfPath, Value};
use openusd::usd::{MembershipQuery, ResolveInfoSource, Stage};
use openusd_schemas::geom::{Imageable, ImageableExt, PurposeInfo};

use crate::named::{Named, Names};
use crate::read::attribute_ui_hint;
use crate::{BoundShader, MaterialPurpose, StageView, UsdRead, UsdReadPrimFacts};
use lunco_usd_compose::recipe::StageRecipe;
use lunco_usd_data::metadata::AttrUiHint;

/// One composed prim's owned facts needed by the initial visual projection.
#[derive(Clone, Debug)]
pub struct UsdPrimProjectionPlan {
    /// The composed prim path.
    pub path: String,
    /// The authored local transform after the shared stage convention
    /// conversion. `None` means the prim omitted `xformOpOrder`; callers must
    /// preserve an existing ECS spawn pose for that USD identity case.
    pub transform: Option<Transform>,
    pub transform_matrix_d: Option<bevy::math::DMat4>,
    transform_might_be_time_varying: bool,
    resets_xform_stack: bool,
    /// Whether the prim is an authored placeable unit.
    pub selectable: bool,
    /// The composed catalog identity, when authored.
    pub catalog_entry_id: Option<String>,
    type_name: Option<String>,
    kind: Option<String>,
    property_names: Box<[Arc<str>]>,
    attributes: Named<Value>,
    attribute_types: Named<Arc<str>>,
    asset_sources: Named<String>,
    sampled_asset_sources: HashMap<(String, u64), String>,
    authored_attributes: Named<()>,
    attr_ui_hints: Named<AttrUiHint>,
    api_schemas: Box<[Arc<str>]>,
    relationships: Named<Vec<String>>,
    connections: Named<Vec<String>>,
    time_samples: Named<Vec<f64>>,
    time_sample_values: Named<Vec<(f64, Value)>>,
    binary_asset_uri: Option<String>,
    documentation: Option<String>,
    active: bool,
    has_source_spec: bool,
    purpose: openusd_schemas::geom::Purpose,
    effective_visibility: openusd_schemas::geom::PurposeVisibility,
    pub(crate) hidden_visibility: Option<Box<crate::visibility::HiddenVisibility>>,
    bound_materials: HashMap<MaterialPurpose, String>,
    bound_shader: Option<BoundShader>,
}

impl UsdPrimProjectionPlan {
    /// Composed USD schema type name, when the prim has one.
    pub fn type_name(&self) -> Option<&str> {
        self.type_name.as_deref()
    }

    /// Borrow a composed string, token, or asset-path attribute value.
    pub fn text_attribute(&self, name: &str) -> Option<&str> {
        self.attributes.get(name).and_then(Value::as_str)
    }

    /// Borrow the authored path of a composed USD asset attribute.
    pub fn asset_attribute(&self, name: &str) -> Option<&str> {
        match self.attributes.get(name)? {
            Value::AssetPath(path) => Some(path.as_str()),
            _ => None,
        }
    }

    /// Read a composed boolean attribute.
    pub fn boolean_attribute(&self, name: &str) -> Option<bool> {
        match self.attributes.get(name)? {
            Value::Bool(value) => Some(*value),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct UsdStageProjectionData {
    default_prim: Option<String>,
    prims: Vec<UsdPrimProjectionPlan>,
    children: HashMap<String, Vec<usize>>,
    /// Composed schema type → prim indices, built while the load is prepared.
    type_indices: HashMap<String, Vec<usize>>,
    /// Composed applied API schema → prim indices, built with the type index.
    api_schema_indices: HashMap<String, Vec<usize>>,
    collections: HashMap<(String, String), Result<Arc<Vec<String>>, String>>,
    prim_indices: HashMap<String, usize>,
    stage_metadata: HashMap<String, Value>,
    time_codes_per_second: f64,
}

/// A Send-safe snapshot of the composed USD read surface for one asset.
///
/// Paths, relationships, bindings and transforms are already composed by native
/// USD. Runtime edits use the canonical live stage as their owner.
#[derive(Clone, Debug, Default)]
pub struct UsdStageProjectionPlan {
    native_paths: Option<Arc<lunco_assets_core::asset_path::PreparedAssetPaths>>,
    asset_identifiers: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    data: Arc<UsdStageProjectionData>,
}

/// Asset-source context captured for an asset-backed projection.
struct AssetPreparation<'a> {
    origin: Option<bevy::asset::AssetPath<'static>>,
    roots: Option<&'a lunco_assets_core::TwinRoots>,
}

impl UsdStageProjectionPlan {
    /// Immutable active-scene requirements, extracted during composition.
    pub fn asset_identifiers(
        &self,
    ) -> &std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
        &self.asset_identifiers
    }

    /// Share the immutable native admission snapshot with its live stage owner.
    pub fn native_asset_paths_snapshot(
        &self,
    ) -> Option<Arc<lunco_assets_core::asset_path::PreparedAssetPaths>> {
        self.native_paths.clone()
    }

    /// Build the initial projection from the same composed OpenUSD stage that
    /// runtime readers use. The stage is local to this worker call and is
    /// dropped before the plan crosses the async asset boundary.
    pub fn from_recipe(recipe: &StageRecipe) -> Result<Self> {
        Self::project_recipe(recipe, None)
    }

    /// Compose an asset-backed stage and prepare its consuming asset identities
    /// in the same worker operation.
    pub fn prepare_recipe(
        recipe: &StageRecipe,
        origin: Option<bevy::asset::AssetPath<'static>>,
        roots: Option<&lunco_assets_core::TwinRoots>,
    ) -> Result<Self> {
        Self::project_recipe(recipe, Some(AssetPreparation { origin, roots }))
    }

    fn project_recipe(recipe: &StageRecipe, assets: Option<AssetPreparation<'_>>) -> Result<Self> {
        let _span = bevy::log::info_span!("usd_projection_plan", root = %recipe.root_id).entered();
        let (stage, _) = crate::compose::build_stage_with_resolver(recipe)?;
        Self::project_stage(&stage, assets)
    }

    /// Snapshot an already-composed stage into the owned read surface used by
    /// an external native adapter. The caller retains the live stage separately
    /// for explicit authoring; this plan owns no OpenUSD handles.
    pub fn from_stage(stage: &Stage) -> Result<Self> {
        Self::project_stage(stage, None)
    }

    fn project_stage(stage: &Stage, assets: Option<AssetPreparation<'_>>) -> Result<Self> {
        let _span = bevy::log::info_span!("usd_projection_facts").entered();
        let reader = StageView::new(stage);
        let _ = crate::units::stage_convention(&reader)
            .map_err(|error| anyhow!("invalid stage convention: {error}"))?;
        let traversal_span = bevy::log::debug_span!("usd_projection_traversal").entered();
        let mut paths = Vec::new();
        stage
            .traverse(openusd::usd::PrimPredicate::DEFAULT, |path| {
                paths.push((path.clone(), true));
            })
            .map_err(|error| anyhow!("native stage traversal failed: {error}"))?;
        let active_count = paths.len();
        // Explicit queries retain inactive identity and metadata. Keep the
        // projection region identical to native default traversal, including
        // its payload and abstract-prim boundaries.
        let inactive = openusd::usd::PrimPredicate::new(
            openusd::usd::PrimStatus::empty(),
            openusd::usd::PrimStatus::ACTIVE,
        )
        .with_instance_proxies(true);
        stage
            .traverse(inactive, |path| {
                paths.push((path.clone(), false));
            })
            .map_err(|error| anyhow!("native stage traversal failed: {error}"))?;
        drop(traversal_span);
        let mut data = UsdStageProjectionData {
            default_prim: reader.default_prim(),
            time_codes_per_second: reader.time_codes_per_second(),
            stage_metadata: ["upAxis", "metersPerUnit", "kilogramsPerUnit"]
                .into_iter()
                .filter_map(|name| {
                    reader
                        .stage_metadata_value(name)
                        .map(|value| (name.into(), value))
                })
                .collect(),
            ..UsdStageProjectionData::default()
        };

        // Native query equality certifies reuse only within this immutable stage.
        // Evaluator queries remain distinct under that native contract.
        let mut collection_expansions: Vec<(MembershipQuery, Arc<Vec<String>>)> = Vec::new();
        let mut material_binding_cache = openusd_schemas::shade::BindingCache::default();
        let mut collection_requests = 0;
        let mut collection_reuses = 0;
        let mut collection_expansion_count = 0;
        // The stage and universal render context are fixed for this snapshot.
        let mut material_shaders = HashMap::<String, Option<BoundShader>>::new();
        let mut material_terminal_requests = 0;
        // Native purpose info is valid only within this immutable stage. Reuse
        // its inheritable state through the existing prim index during traversal.
        let mut purpose_infos = Vec::<PurposeInfo>::new();
        let mut prim_paths = Vec::with_capacity(active_count);
        let mut names = Names::default();
        for (path, active) in paths {
            let path_string = path.to_string();
            let transform_span = bevy::log::debug_span!("usd_projection_transforms").entered();
            let prepared_transform =
                crate::transform::prepare_transform_at(&reader, &path, 0.0, active)
                    .map_err(|error| anyhow!("{path_string}: {error}"))?;
            let (transform, transform_matrix_d) = prepared_transform.local.unzip();
            drop(transform_span);
            let properties_span = bevy::log::debug_span!("usd_projection_property_names").entered();
            let attribute_names: Box<[Arc<str>]> = reader
                .attr_names(&path)
                .iter()
                .map(|name| names.share(name))
                .collect();
            // Retain native property paths across reads of this prim. Their
            // immutable parent derivation is shared by the native queries.
            let native_prim = stage.prim(&path)?;
            let native_attributes = attribute_names
                .iter()
                .map(|name| native_prim.attribute(&**name))
                .collect::<Vec<_>>();
            drop(properties_span);
            let values_span = bevy::log::debug_span!("usd_projection_attribute_values").entered();
            // Where each value comes from also says which attributes have no value
            // and which cannot vary, so neither is looked up again below.
            let sources = native_attributes
                .iter()
                .map(|attribute| attribute.resolve_info().ok())
                .collect::<Vec<_>>();
            let attributes = attribute_names
                .iter()
                .zip(native_attributes.iter().zip(&sources))
                .filter(|(_, (_, source))| {
                    source
                        .as_ref()
                        .is_none_or(|source| source.source() != ResolveInfoSource::None)
                })
                .filter_map(|(name, (attribute, _))| {
                    attribute
                        .get::<Value>()
                        .ok()
                        .flatten()
                        .map(|value| (name.clone(), value))
                })
                .collect::<Named<_>>();
            drop(values_span);
            let metadata_span =
                bevy::log::debug_span!("usd_projection_attribute_metadata").entered();
            let attribute_types = attribute_names
                .iter()
                .zip(&native_attributes)
                .filter_map(|(name, attribute)| {
                    attribute
                        .type_name()
                        .ok()
                        .flatten()
                        .map(|type_name| (name.clone(), names.share(&type_name.to_string())))
                })
                .collect::<Named<_>>();
            let authored_attributes = attribute_names
                .iter()
                .zip(&sources)
                .filter(|(_, source)| {
                    source
                        .as_ref()
                        .is_some_and(|source| source.has_authored_value())
                })
                .map(|(name, _)| (name.clone(), ()))
                .collect();
            let attr_ui_hints = attribute_names
                .iter()
                .zip(&native_attributes)
                .filter_map(|(name, attribute)| {
                    attribute_ui_hint(&native_prim, attribute, name)
                        .map(|hint| (name.clone(), hint))
                })
                .collect();
            drop(metadata_span);
            let connections_span = bevy::log::debug_span!("usd_projection_connections").entered();
            let api_schemas: Box<[Arc<str>]> = reader
                .api_schemas(&path)
                .iter()
                .map(|name| names.share(name))
                .collect();
            let connections = attribute_names
                .iter()
                .zip(&native_attributes)
                .map(|(name, attribute)| {
                    let paths = attribute.connections().unwrap_or_default();
                    (
                        name.clone(),
                        paths
                            .into_iter()
                            .map(|path| path.to_string())
                            .collect::<Vec<_>>(),
                    )
                })
                .filter(|(_, values)| !values.is_empty())
                .collect();
            drop(connections_span);
            let time_span = bevy::log::debug_span!("usd_projection_time_samples").entered();
            let time_samples: Named<Vec<f64>> = attribute_names
                .iter()
                .zip(native_attributes.iter().zip(&sources))
                .filter(|(_, (_, source))| {
                    source
                        .as_ref()
                        .is_none_or(|source| source.value_source_might_be_time_varying())
                })
                .map(|(name, (attribute, _))| {
                    (
                        name.clone(),
                        attribute.time_sample_times().unwrap_or_default(),
                    )
                })
                .filter(|(_, values)| !values.is_empty())
                .collect();
            let time_sample_values = attribute_names
                .iter()
                .zip(&native_attributes)
                .filter_map(|(name, attribute)| {
                    let mut times = time_samples.get(name)?.clone();
                    if !times.contains(&0.0) {
                        times.push(0.0);
                    }
                    let values = times
                        .into_iter()
                        .filter_map(|time| {
                            attribute
                                .get_at::<Value>(openusd::usd::TimeCode::new(time))
                                .ok()
                                .flatten()
                                .map(|value| (time, value))
                        })
                        .collect();
                    Some((name.clone(), values))
                })
                .collect();
            drop(time_span);
            let relationships_span =
                bevy::log::debug_span!("usd_projection_relationships").entered();
            let relationships = reader
                .relationship_names(&path)
                .map_err(|error| anyhow!(error))?
                .into_iter()
                .map(|name| {
                    let targets = reader
                        .rel_targets(&path, &name)
                        .into_iter()
                        .map(|target| target.to_string())
                        .collect::<Vec<_>>();
                    (names.share(&name), targets)
                })
                .collect();
            drop(relationships_span);
            let bindings_span =
                bevy::log::debug_span!("usd_projection_material_bindings").entered();
            let mut bound_materials = HashMap::new();
            for purpose in [MaterialPurpose::Render, MaterialPurpose::Physics] {
                if let Some(material) = crate::material_binding::resolve_bound_material(
                    &reader,
                    &path,
                    purpose,
                    &mut material_binding_cache,
                )
                .map_err(|error| anyhow!(error))?
                {
                    bound_materials.insert(purpose, material.to_string());
                }
            }
            let bound_shader = if let Some(material) = bound_materials.get(&MaterialPurpose::Render)
            {
                material_terminal_requests += 1;
                if let Some(shader) = material_shaders.get(material) {
                    shader.clone()
                } else {
                    let _span =
                        bevy::log::debug_span!("usd_projection_material_terminal").entered();
                    let material_path = SdfPath::new(material)?;
                    let shader =
                        crate::material_binding::resolve_material_shader(&reader, &material_path)
                            .map_err(|error| anyhow!(error))?;
                    material_shaders.insert(material.clone(), shader.clone());
                    shader
                }
            } else {
                None
            };
            drop(bindings_span);
            let collection_names: std::collections::BTreeSet<String> = api_schemas
                .iter()
                .filter_map(|schema| schema.strip_prefix("CollectionAPI:").map(str::to_owned))
                .chain(attribute_names.iter().filter_map(|name| {
                    name.strip_prefix("collection:")
                        .and_then(|rest| rest.split_once(':'))
                        .map(|(instance, _)| instance.to_owned())
                }))
                .collect();
            let assets_span = bevy::log::debug_span!("usd_projection_asset_sources").entered();
            let asset_sources = attribute_names
                .iter()
                .filter(|name| {
                    matches!(
                        attribute_types.get(*name).map(|kind| &**kind),
                        Some("asset" | "asset[]")
                    )
                })
                .filter_map(|name| {
                    reader
                        .asset_source_layer(&path, name, None)
                        .map(|source| (name.clone(), source))
                })
                .collect();
            let sampled_asset_sources = attribute_names
                .iter()
                .filter(|name| {
                    matches!(
                        attribute_types.get(*name).map(|kind| &**kind),
                        Some("asset" | "asset[]")
                    )
                })
                .flat_map(|name| {
                    time_samples
                        .get(name)
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter_map(|time| {
                            reader
                                .asset_source_layer(&path, name, Some(time))
                                .map(|source| ((name.to_string(), time.to_bits()), source))
                        })
                        .collect::<Vec<_>>()
                })
                .collect();
            drop(assets_span);
            let identity_span = bevy::log::debug_span!("usd_projection_prim_identity").entered();
            let imageable = Imageable::from_prim_unchecked(native_prim.clone());
            let parent_purpose = path
                .parent()
                .and_then(|parent| data.prim_indices.get(parent.as_str()))
                .map(|index| purpose_infos[*index]);
            let purpose_info = match parent_purpose {
                Some(parent) => imageable.purpose_info_from(parent),
                // A snapshot region can omit ancestors, including abstract
                // parents of retained inactive prims. Resolve that boundary
                // through the same native owner before reusing its descendants.
                None => imageable.purpose_info(),
            }
            .map_err(|error| anyhow!("{path_string}: {error}"))?;
            let effective_visibility = imageable
                .effective_visibility(purpose_info.purpose, None)
                .map_err(|error| anyhow!("{path_string}: {error}"))?;
            let prim = UsdPrimProjectionPlan {
                path: path_string.clone(),
                transform,
                transform_matrix_d,
                selectable: reader.boolean(&path, "lunco:spawnable").unwrap_or(false),
                catalog_entry_id: reader
                    .text(&path, "lunco:catalogId")
                    .filter(|id| !id.trim().is_empty()),
                type_name: reader.type_name(&path),
                kind: reader.kind(&path),
                property_names: attribute_names,
                attributes,
                attribute_types,
                asset_sources,
                sampled_asset_sources,
                authored_attributes,
                attr_ui_hints,
                api_schemas,
                relationships,
                connections,
                time_samples,
                time_sample_values,
                binary_asset_uri: reader.binary_asset_uri(&path),
                documentation: reader.documentation(&path),
                active,
                has_source_spec: reader
                    .has_source_spec(&path)
                    .map_err(|error| anyhow!(error))?,
                transform_might_be_time_varying: prepared_transform.might_vary,
                resets_xform_stack: prepared_transform.resets_stack,
                purpose: purpose_info.purpose,
                hidden_visibility: (effective_visibility
                    == openusd_schemas::geom::PurposeVisibility::Invisible)
                    .then(|| {
                        Box::new(crate::visibility::HiddenVisibility::from_prim(
                            &native_prim,
                            purpose_info.purpose,
                        ))
                    }),
                effective_visibility,
                bound_materials,
                bound_shader,
            };
            drop(identity_span);
            let index = data.prims.len();
            data.prim_indices.insert(path_string.clone(), index);
            data.prims.push(prim);
            purpose_infos.push(purpose_info);

            if active {
                if let Some(parent) = path.parent() {
                    data.children
                        .entry(parent.to_string())
                        .or_default()
                        .push(index);
                }
            }

            let collections_span = bevy::log::debug_span!("usd_projection_collections").entered();
            for instance in collection_names {
                collection_requests += 1;
                let members = reader
                    .collection_membership_query(&path, &instance)
                    .and_then(|query| {
                        if let Some((_, members)) = collection_expansions
                            .iter()
                            .find(|(previous, _)| previous == &query)
                        {
                            collection_reuses += 1;
                            return Ok(members.clone());
                        }
                        let expansion_span =
                            bevy::log::debug_span!("usd_projection_collection_expansion").entered();
                        collection_expansion_count += 1;
                        let members = Arc::new(
                            reader
                                .expand_collection_membership(&query)?
                                .into_iter()
                                .map(|path| path.to_string())
                                .collect::<Vec<_>>(),
                        );
                        drop(expansion_span);
                        if query.evaluator().is_none() {
                            collection_expansions.push((query, members.clone()));
                        }
                        Ok(members)
                    });
                data.collections
                    .insert((path_string.clone(), instance), members);
            }
            drop(collections_span);
            if active {
                prim_paths.push(path);
            }
        }
        bevy::log::debug!(
            collection_requests,
            collection_reuses,
            collection_expansion_count,
            material_terminal_requests,
            material_terminal_resolutions = material_shaders.len(),
            "prepared native memberships and surface terminals"
        );
        for diagnostic in stage.composition_errors() {
            bevy::log::warn!(target: "usd-bevy", %diagnostic, "USD composition diagnostic");
        }
        for (index, prim) in data.prims.iter().enumerate() {
            if !prim.active {
                continue;
            }
            if let Some(type_name) = &prim.type_name {
                data.type_indices
                    .entry(type_name.clone())
                    .or_default()
                    .push(index);
            }
            for schema in &prim.api_schemas {
                data.api_schema_indices
                    .entry(schema.to_string())
                    .or_default()
                    .push(index);
            }
        }
        let mut plan = Self {
            data: Arc::new(data),
            ..Self::default()
        };
        let layer_identifiers = crate::native_paths::composed_layer_identifiers_for_active_prims(
            stage,
            prim_paths.iter().cloned(),
        );
        plan.asset_identifiers = if let Some(AssetPreparation { origin, roots }) = assets {
            let _span = bevy::log::info_span!("usd_projection_native_paths").entered();
            let references =
                crate::native_paths::native_references_for_prims(&plan, prim_paths.iter().cloned());
            plan.native_paths = Some(Arc::new(
                lunco_assets_core::asset_path::PreparedAssetPaths::prepare_on_worker(
                    references, origin, roots,
                ),
            ));
            crate::native_paths::consumed_asset_identifiers_for_active_prims(&plan, prim_paths)
        } else {
            crate::native_paths::composed_asset_identifiers_for_active_prims(&plan, prim_paths)
        };
        for (prim, identifiers) in layer_identifiers {
            plan.asset_identifiers
                .entry(prim)
                .or_default()
                .extend(identifiers);
        }
        Ok(plan)
    }

    /// Iterate prims with one composed USD schema type from the source stage.
    pub fn prims_of_type(
        &self,
        type_name: &str,
    ) -> impl Iterator<Item = &UsdPrimProjectionPlan> + '_ {
        self.data
            .type_indices
            .get(type_name)
            .into_iter()
            .flatten()
            .filter_map(|index| self.data.prims.get(*index))
    }

    /// Return direct children in composed USD order.
    pub(crate) fn child_indices(&self, parent: &str) -> &[usize] {
        self.data
            .children
            .get(parent)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Validate all prepared transforms before they become ECS state.
    pub fn validate(&self) -> Result<()> {
        for prim in &self.data.prims {
            if let Some(transform) = prim.transform {
                let t = transform.translation;
                let s = transform.scale;
                let q = transform.rotation;
                if !t.is_finite() || !s.is_finite() || !q.is_finite() {
                    anyhow::bail!(
                        "{}: composed transform contains a non-finite value",
                        prim.path
                    );
                }
            }
        }
        Ok(())
    }

    /// Return the prepared prim for a composed path.
    pub(crate) fn prim(&self, path: &SdfPath) -> Option<&UsdPrimProjectionPlan> {
        self.data
            .prim_indices
            .get(path.as_str())
            .and_then(|index| self.data.prims.get(*index))
    }

    fn transform_snapshot(
        &self,
        path: &SdfPath,
        time: f64,
    ) -> Result<&UsdPrimProjectionPlan, crate::TransformReadError> {
        let plan = self.prim(path).ok_or_else(|| crate::TransformReadError {
            prim: path.to_string(),
        })?;
        if time != 0.0
            && plan
                .time_samples
                .names()
                .any(|name| name.starts_with("xformOp:"))
        {
            bevy::log::error!(%path, %time, "continuous USD transforms require the native temporal stage");
            return Err(crate::TransformReadError {
                prim: path.to_string(),
            });
        }
        Ok(plan)
    }

    /// Composed default prim name, without a leading slash.
    pub fn default_prim_name(&self) -> Option<&str> {
        self.data.default_prim.as_deref()
    }

    /// Number of composed prims in the immutable source snapshot.
    pub fn prim_count(&self) -> usize {
        self.data.prims.len()
    }

    fn schema_facts_for<'a>(
        &'a self,
        prims: impl Iterator<Item = &'a UsdPrimProjectionPlan>,
        type_names: &[&str],
        api_schemas: &[&str],
        attr_prefix: &str,
    ) -> Vec<UsdReadPrimFacts> {
        prims
            .filter(|prim| prim.active)
            .filter_map(|prim| {
                let matches_type = prim
                    .type_name
                    .as_deref()
                    .is_some_and(|name| type_names.contains(&name));
                let matches_api = prim
                    .api_schemas
                    .iter()
                    .any(|name| api_schemas.contains(&&**name));
                let has_attr_prefix = !attr_prefix.is_empty()
                    && prim
                        .property_names
                        .iter()
                        .any(|name| name.starts_with(attr_prefix));
                if !matches_type && !matches_api && !has_attr_prefix {
                    return None;
                }
                Some(UsdReadPrimFacts {
                    path: SdfPath::new(&prim.path).ok()?,
                    type_name: prim.type_name.clone(),
                    api_schemas: prim.api_schemas.iter().map(ToString::to_string).collect(),
                    has_attr_prefix,
                })
            })
            .collect()
    }
}

impl UsdRead for UsdStageProjectionPlan {
    fn native_asset_paths(&self) -> Option<&lunco_assets_core::asset_path::PreparedAssetPaths> {
        self.native_paths.as_deref()
    }

    fn type_name(&self, prim: &SdfPath) -> Option<String> {
        self.prim(prim).and_then(|prim| prim.type_name.clone())
    }

    fn kind(&self, prim: &SdfPath) -> Option<String> {
        self.prim(prim).and_then(|prim| prim.kind.clone())
    }

    fn asset_source_layer(&self, prim: &SdfPath, name: &str, time: Option<f64>) -> Option<String> {
        let prim = self.prim(prim)?;
        match time {
            None => prim.asset_sources.get(name).cloned(),
            Some(time) => prim
                .sampled_asset_sources
                .get(&(name.to_owned(), time.to_bits()))
                .cloned(),
        }
    }

    fn attr_value(&self, prim: &SdfPath, name: &str) -> Option<Value> {
        self.prim(prim)
            .and_then(|prim| prim.attributes.get(name).cloned())
    }

    fn attr_type_name(&self, prim: &SdfPath, name: &str) -> Option<String> {
        self.prim(prim)
            .and_then(|prim| prim.attribute_types.get(name))
            .map(ToString::to_string)
    }

    fn has_authored_attribute(&self, prim: &SdfPath, name: &str) -> bool {
        self.prim(prim)
            .is_some_and(|prim| prim.authored_attributes.contains(name))
    }

    fn documentation(&self, prim: &SdfPath) -> Option<String> {
        self.prim(prim).and_then(|prim| prim.documentation.clone())
    }

    fn has_api_schema(&self, prim: &SdfPath, schema: &str) -> bool {
        self.prim(prim)
            .is_some_and(|prim| prim.api_schemas.iter().any(|name| &**name == schema))
    }

    fn api_schemas(&self, prim: &SdfPath) -> Vec<String> {
        self.prim(prim)
            .map(|prim| prim.api_schemas.iter().map(ToString::to_string).collect())
            .unwrap_or_default()
    }

    fn rel_target(&self, prim: &SdfPath, name: &str) -> Option<String> {
        self.prim(prim)
            .and_then(|prim| prim.relationships.get(name))
            .and_then(|values| values.first())
            .cloned()
    }

    fn rel_targets(&self, prim: &SdfPath, name: &str) -> Vec<SdfPath> {
        self.prim(prim)
            .and_then(|prim| prim.relationships.get(name))
            .into_iter()
            .flatten()
            .filter_map(|target| SdfPath::new(target).ok())
            .collect()
    }

    fn relationship_names(&self, prim: &SdfPath) -> Result<Vec<String>, String> {
        self.prim(prim)
            .map(|prim| {
                prim.property_names
                    .iter()
                    .filter(|name| prim.relationships.contains(name))
                    .map(ToString::to_string)
                    .collect()
            })
            .ok_or_else(|| format!("{prim}: prim is absent from the prepared stage"))
    }

    fn connections(&self, prim: &SdfPath, name: &str) -> Vec<String> {
        self.prim(prim)
            .and_then(|prim| prim.connections.get(name).cloned())
            .unwrap_or_default()
    }

    fn children(&self, prim: &SdfPath) -> Vec<SdfPath> {
        if self.prim(prim).is_none() {
            return Vec::new();
        }
        self.child_indices(prim.as_str())
            .iter()
            .filter_map(|index| self.data.prims.get(*index))
            .filter_map(|prim| SdfPath::new(&prim.path).ok())
            .collect()
    }

    fn collection_members(
        &self,
        prim: &SdfPath,
        instance_name: &str,
    ) -> Result<Vec<SdfPath>, String> {
        if self.prim(prim).is_none() {
            return Err(format!("prim {prim} does not exist"));
        }
        self.data
            .collections
            .get(&(prim.to_string(), instance_name.to_string()))
            .map(|members| {
                members.as_ref().map_err(Clone::clone).and_then(|members| {
                    members
                        .iter()
                        .map(|member| SdfPath::new(member).map_err(|error| error.to_string()))
                        .collect()
                })
            })
            .ok_or_else(|| format!("collection {instance_name} is not authored on {prim}"))?
    }

    fn prim_paths(&self) -> Vec<SdfPath> {
        self.data
            .prims
            .iter()
            .filter(|prim| prim.active)
            .filter_map(|prim| SdfPath::new(&prim.path).ok())
            .collect()
    }

    fn prim_paths_matching(&self, type_names: &[&str], api_schemas: &[&str]) -> Vec<SdfPath> {
        let mut indices = Vec::new();
        for type_name in type_names {
            indices.extend(
                self.data
                    .type_indices
                    .get(*type_name)
                    .into_iter()
                    .flatten()
                    .copied(),
            );
        }
        for schema in api_schemas {
            indices.extend(
                self.data
                    .api_schema_indices
                    .get(*schema)
                    .into_iter()
                    .flatten()
                    .copied(),
            );
        }
        indices.sort_unstable();
        indices.dedup();
        indices
            .into_iter()
            .filter_map(|index| self.data.prims.get(index))
            .filter_map(|prim| SdfPath::new(&prim.path).ok())
            .collect()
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
        self.schema_facts_for(self.data.prims.iter(), type_names, api_schemas, attr_prefix)
    }

    fn attr_names(&self, prim: &SdfPath) -> Vec<String> {
        self.prim(prim)
            .map(|prim| {
                prim.property_names
                    .iter()
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn any_attr_with_prefix(&self, prim: &SdfPath, prefix: &str) -> bool {
        self.prim(prim).is_some_and(|prim| {
            prim.property_names
                .iter()
                .any(|name| name.starts_with(prefix))
        })
    }

    fn attr_value_at(&self, prim: &SdfPath, name: &str, time: f64) -> Option<Value> {
        let prim_plan = self.prim(prim)?;
        if let Some(samples) = prim_plan.time_sample_values.get(name) {
            if let Some((_, value)) = samples.iter().find(|(sample_time, _)| *sample_time == time) {
                return Some(value.clone());
            }
            bevy::log::error!(%prim, %name, %time,
                "continuous USD sampling requires the native temporal stage");
            return None;
        }
        prim_plan.attributes.get(name).cloned()
    }

    fn local_transform_matrix_d_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<bevy::math::DMat4>, crate::TransformReadError> {
        Ok(self.transform_snapshot(prim, time)?.transform_matrix_d)
    }

    fn resets_xform_stack(&self, prim: &SdfPath) -> Result<bool, crate::TransformReadError> {
        self.prim(prim)
            .map(|prim| prim.resets_xform_stack)
            .ok_or_else(|| crate::TransformReadError {
                prim: prim.to_string(),
            })
    }

    fn transform_might_be_time_varying(
        &self,
        prim: &SdfPath,
    ) -> Result<bool, crate::TransformReadError> {
        self.prim(prim)
            .map(|prim| prim.transform_might_be_time_varying)
            .ok_or_else(|| crate::TransformReadError {
                prim: prim.to_string(),
            })
    }

    fn local_transform_at(
        &self,
        prim: &SdfPath,
        time: f64,
    ) -> Result<Option<Transform>, crate::TransformReadError> {
        Ok(self.transform_snapshot(prim, time)?.transform)
    }

    fn effective_visibility(
        &self,
        prim: &SdfPath,
    ) -> Result<openusd_schemas::geom::PurposeVisibility, String> {
        self.prim(prim)
            .map(|prim| prim.effective_visibility)
            .ok_or_else(|| format!("{prim}: prim is absent from the prepared stage"))
    }

    fn purpose(&self, prim: &SdfPath) -> Result<openusd_schemas::geom::Purpose, String> {
        self.prim(prim)
            .map(|prim| prim.purpose)
            .ok_or_else(|| format!("{prim}: prim is absent from the prepared stage"))
    }

    fn bound_terminal(&self, prim: &SdfPath) -> Result<Option<BoundShader>, String> {
        self.prim(prim)
            .map(|prim| prim.bound_shader.clone())
            .ok_or_else(|| format!("{prim}: prim is absent from the prepared stage"))
    }

    fn bound_material(
        &self,
        prim: &SdfPath,
        purpose: MaterialPurpose,
    ) -> Result<Option<String>, String> {
        self.prim(prim)
            .map(|prim| prim.bound_materials.get(&purpose).cloned())
            .ok_or_else(|| format!("{prim}: prim is absent from the prepared stage"))
    }

    fn binary_asset_uri(&self, prim: &SdfPath) -> Option<String> {
        self.prim(prim)
            .and_then(|prim| prim.binary_asset_uri.clone())
    }

    fn is_active(&self, prim: &SdfPath) -> Result<bool, String> {
        Ok(self.prim(prim).is_some_and(|prim| prim.active))
    }

    fn has_source_spec(&self, prim: &SdfPath) -> Result<bool, String> {
        Ok(self.prim(prim).is_some_and(|prim| prim.has_source_spec))
    }

    fn has_prim(&self, prim: &SdfPath) -> bool {
        self.prim(prim).is_some()
    }

    fn default_prim(&self) -> Option<String> {
        self.data.default_prim.clone()
    }

    fn attr_ui_hint(&self, prim: &SdfPath, name: &str) -> Option<AttrUiHint> {
        self.prim(prim)
            .and_then(|prim| prim.attr_ui_hints.get(name).cloned())
    }

    fn has_time_samples(&self, prim: &SdfPath, name: &str) -> bool {
        self.prim(prim)
            .is_some_and(|prim| prim.time_samples.contains(name))
    }

    fn time_codes_per_second(&self) -> f64 {
        self.data.time_codes_per_second
    }

    fn time_sample_times(&self, prim: &SdfPath, name: &str) -> Vec<f64> {
        self.prim(prim)
            .and_then(|prim| prim.time_samples.get(name).cloned())
            .unwrap_or_default()
    }

    fn stage_metadata_value(&self, name: &str) -> Option<Value> {
        self.data.stage_metadata.get(name).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepared_stage_admission_preserves_and_checks_mass_units() {
        let recipe = StageRecipe::from_source(
            "mass_units.usda",
            r#"#usda 1.0
(metersPerUnit = 1
kilogramsPerUnit = 1)
def Xform "Body" {}
"#,
        );
        let plan = UsdStageProjectionPlan::from_recipe(&recipe).unwrap();
        assert_eq!(
            plan.stage_metadata_value("kilogramsPerUnit"),
            Some(openusd::sdf::Value::Double(1.0))
        );
        let recipe = StageRecipe::from_source(
            "mass_units.usda",
            r#"#usda 1.0
(metersPerUnit = 1
kilogramsPerUnit = 0.001)
def Xform "Body" {}
"#,
        );
        let error = UsdStageProjectionPlan::from_recipe(&recipe).unwrap_err();
        assert!(error.to_string().contains("kilogramsPerUnit"));
    }

    #[test]
    fn native_spec_provenance_survives_prepared_admission() {
        use lunco_usd_authoring::author::{open_doc_stage_with_layers, usda_to_data};
        let base = usda_to_data(
            r#"#usda 1.0
(metersPerUnit = 1
 subLayers = [@assets.usda@])
def Xform "Instance" (prepend references = </Asset>) {}
"#,
        )
        .unwrap();
        let runtime = usda_to_data(
            r#"#usda 1.0
over "Asset" { double value = 2 }
def Xform "Spawned" {}
"#,
        )
        .unwrap();
        let view = usda_to_data(
            r#"#usda 1.0
def Xform "Preview" {}
"#,
        )
        .unwrap();
        let recipe = StageRecipe::new(
            "scene.usda",
            HashMap::from([(
                "assets.usda".into(),
                br#"#usda 1.0
def Xform "Asset" { def Cube "Child" {} }
"#
                .to_vec(),
            )]),
        );
        let stage = open_doc_stage_with_layers(&base, &runtime, &view, Some(&recipe)).unwrap();
        let live = StageView::new(&stage);
        let prepared = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        for (path, expected) in [
            ("/Asset", true),
            ("/Asset/Child", true),
            ("/Instance/Child", true),
            ("/Spawned", false),
            ("/Preview", false),
            ("/Missing", false),
        ] {
            let path = SdfPath::new(path).unwrap();
            assert_eq!(live.has_source_spec(&path).unwrap(), expected, "{path}");
            assert_eq!(prepared.has_source_spec(&path).unwrap(), expected, "{path}");
        }
    }

    #[test]
    fn native_relationship_discovery_preserves_empty_properties() {
        let recipe = StageRecipe::from_source(
            "relationships.usda",
            r#"#usda 1.0
def "Root" {
    double value = 2
    double inputs:drive.connect = </Root.outputs:speed>
    double outputs:speed = 1
    custom rel empty = []
    rel linked = </Root/Child>
    def "Child" {}
}
def Scope "Collection" (prepend apiSchemas = ["CollectionAPI:parts"]) {}
"#,
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
        let root = SdfPath::new("/Root").unwrap();
        stage
            .prim(root.clone())
            .unwrap()
            .set_metadata(
                "propertyOrder",
                Value::TokenVec(
                    ["empty", "value", "linked"]
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                ),
            )
            .unwrap();
        let live = StageView::new(&stage);
        let plan = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        let expected = vec!["empty".to_owned(), "linked".to_owned()];
        assert_eq!(
            (
                live.relationship_names(&root).unwrap(),
                plan.relationship_names(&root).unwrap()
            ),
            (expected.clone(), expected),
            "relationship discovery must exclude attributes and retain empty relationships"
        );
        let collection = SdfPath::new("/Collection").unwrap();
        assert_eq!(
            live.relationship_names(&collection),
            plan.relationship_names(&collection)
        );
        for reader in [&live as &dyn crate::UsdReadObject, &plan] {
            assert!(
                reader
                    .relationship_names(&SdfPath::new("/Missing").unwrap())
                    .is_err()
            );
            assert!(
                reader
                    .relationship_names(&collection)
                    .unwrap()
                    .contains(&"collection:parts:includes".to_owned())
            );
            assert!(
                reader
                    .rel_targets(&collection, "collection:parts:includes")
                    .is_empty()
            );
            assert!(reader.rel_targets(&root, "empty").is_empty());
            assert_eq!(
                reader.rel_targets(&root, "linked"),
                vec![SdfPath::new("/Root/Child").unwrap()]
            );
            assert_eq!(
                reader.connections(&root, "inputs:drive"),
                vec!["/Root.outputs:speed".to_owned()]
            );
        }
    }

    #[test]
    fn prepared_transform_pair_preserves_native_representations() {
        for axis in ["Y", "Z"] {
            for meters in [1.0, 0.01] {
                let source = format!(
                    r#"#usda 1.0
(metersPerUnit = {meters}
upAxis = "{axis}")
def Xform "Body" {{
    double3 xformOp:translate.timeSamples = {{0: (1000000000.125, 2, -3), 10: (1000000000.375, 4, -5)}}
    double3 xformOp:translate:pivot = (0.25, 0.5, 0.75)
    double3 xformOp:rotateXYZ = (13, 27, 43)
    double3 xformOp:scale = (1, 1.000001, 2)
    uniform token[] xformOpOrder = ["!resetXformStack!", "xformOp:translate", "xformOp:translate:pivot", "xformOp:rotateXYZ", "xformOp:scale", "!invert!xformOp:translate:pivot"]
}}
def Xform "Empty" {{ uniform token[] xformOpOrder = [] }}
def Xform "Omitted" {{}}
def Xform "Blocked" {{ uniform token[] xformOpOrder = None }}
def Xform "Inactive" (active = false) {{
    double3 xformOp:translate = (1, 2, 3)
    uniform token[] xformOpOrder = ["xformOp:translate"]
}}
"#
                );
                let recipe = StageRecipe::from_source("transforms.usda", &source);
                let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
                let live = StageView::new(&stage);
                let plan = UsdStageProjectionPlan::from_stage(&stage).unwrap();
                for name in ["Body", "Empty", "Omitted", "Blocked"] {
                    let path = SdfPath::new(&format!("/{name}")).unwrap();
                    for time in [0.0, 5.0, 10.0] {
                        let expected = (
                            crate::local_transform_at(&live, &path, time).unwrap(),
                            crate::local_transform_matrix_d_at(&live, &path, time).unwrap(),
                        );
                        let prepared =
                            crate::transform::prepare_transform_at(&live, &path, time, true)
                                .unwrap();
                        assert_eq!(
                            prepared.resets_stack,
                            live.resets_xform_stack(&path).unwrap()
                        );
                        assert_eq!(
                            prepared.might_vary,
                            live.transform_might_be_time_varying(&path).unwrap()
                        );
                        let actual = prepared.local.unzip();
                        assert_eq!(actual, expected, "{name} at {time}, {axis}, {meters}");
                        if time == 0.0 {
                            assert_eq!(plan.local_transform_at(&path, time).unwrap(), expected.0);
                            assert_eq!(
                                plan.local_transform_matrix_d_at(&path, time).unwrap(),
                                expected.1
                            );
                        }
                    }
                }
                let inactive = plan.prim(&SdfPath::new("/Inactive").unwrap()).unwrap();
                assert!(inactive.transform.is_none() && inactive.transform_matrix_d.is_none());
            }
        }
        for stack in [
            "uniform bool xformOpOrder = true",
            "double3 xformOp:scale = (0, 1, 1)\nuniform token[] xformOpOrder = [\"xformOp:scale\"]",
            "double3 xformOp:translate = (1e100, 0, 0)\nuniform token[] xformOpOrder = [\"xformOp:translate\"]",
        ] {
            let source = format!("#usda 1.0\ndef Xform \"Invalid\" {{\n{stack}\n}}");
            let recipe = StageRecipe::from_source("invalid.usda", &source);
            let error = UsdStageProjectionPlan::from_recipe(&recipe)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("malformed authored transform at /Invalid"),
                "{error}"
            );
        }
    }

    #[test]
    #[ignore = "diagnostic timing; run explicitly for snapshot read changes"]
    fn native_projection_snapshot_benchmark() {
        for depth in [1, 16] {
            for authored_transform in [false, true] {
                let mut source = String::from(
                    "#usda 1.0\n(metersPerUnit = 1\nupAxis = \"Y\")\ndef Xform \"RootWithRepresentativeAssemblyNamespace\" {\n",
                );
                for _ in 1..depth {
                    source.push_str("def Xform \"HierarchyLevel\" {\n");
                }
                let root_path = "/RootWithRepresentativeAssemblyNamespace".to_owned()
                    + &"/HierarchyLevel".repeat(depth - 1);
                for index in 0..1000 {
                    source.push_str(&format!(
                        "def Xform \"ComponentWithRepresentativeNamespace{index}\" {{\n"
                    ));
                    if authored_transform {
                        source.push_str(&format!(
                    "double3 xformOp:translate = ({}, 0.125, -3)\n\
                     double3 xformOp:rotateXYZ = (13, 27, 43)\n\
                     double3 xformOp:scale = (1, 1.000001, 2)\n\
                     uniform token[] xformOpOrder = [\"xformOp:translate\", \"xformOp:rotateXYZ\", \"xformOp:scale\"]\n",
                    1_000_000_000.125_f64 + f64::from(index),
                ));
                    }
                    for field in 0..12 {
                        source.push_str(&format!(
                            "custom double value{field} = {}\n",
                            index * 12 + field
                        ));
                    }
                    source.push_str("}\n");
                }
                for _ in 0..depth {
                    source.push_str("}\n");
                }
                let recipe = StageRecipe::from_source("snapshot.usda", &source);
                for complete_recipe in [false, true] {
                    let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
                    let mut durations = Vec::new();
                    for _ in 0..5 {
                        let started = std::time::Instant::now();
                        let snapshot = if complete_recipe {
                            UsdStageProjectionPlan::from_recipe(&recipe).unwrap()
                        } else {
                            UsdStageProjectionPlan::from_stage(&stage).unwrap()
                        };
                        durations.push(started.elapsed().as_nanos());
                        assert_eq!(snapshot.data.prims.len(), 1000 + depth);
                        let path = SdfPath::new(&format!(
                            "{root_path}/ComponentWithRepresentativeNamespace999"
                        ))
                        .unwrap();
                        assert_eq!(
                            snapshot.attr_value(&path, "value11"),
                            Some(Value::Double(11999.0))
                        );
                        let prim = &snapshot.data.prims[snapshot.data.prim_indices[path.as_str()]];
                        if authored_transform {
                            assert_eq!(
                                prim.transform_matrix_d.unwrap().w_axis.x,
                                1_000_000_999.125
                            );
                            assert!(prim.transform.is_some());
                        } else {
                            assert!(prim.transform_matrix_d.is_none() && prim.transform.is_none());
                        }
                        std::hint::black_box(snapshot);
                    }
                    durations.sort_unstable();
                    println!(
                        "depth={depth} authored_transform={authored_transform} complete_recipe={complete_recipe} snapshot_ns={durations:?} median_ns={}",
                        durations[2]
                    );
                }
            }
        }
    }

    #[test]
    fn native_invalid_material_bindings_reject_snapshot_admission() {
        for target in ["Missing", "WrongType"] {
            let source = format!(
                r#"#usda 1.0
                def Cube "Shape" (prepend apiSchemas = ["MaterialBindingAPI"]) {{
                    rel material:binding = </{target}>
                }}
                def Cube "WrongType" {{}}
            "#
            );
            let (stage, _) = crate::compose::build_stage_with_resolver(&StageRecipe::from_source(
                "scene.usda",
                &source,
            ))
            .unwrap();
            let path = SdfPath::new("/Shape").unwrap();
            let live_error = StageView::new(&stage)
                .bound_material(&path, MaterialPurpose::Render)
                .unwrap_err();
            let snapshot_error = UsdStageProjectionPlan::from_stage(&stage)
                .unwrap_err()
                .to_string();
            for error in [live_error, snapshot_error] {
                assert!(
                    error.contains(&format!("bound target /{target} is not a Material")),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn inactive_prims_resolve_no_material_binding() {
        let build = |source: &str| {
            crate::compose::build_stage_with_resolver(&StageRecipe::from_source(
                "scene.usda",
                source,
            ))
            .unwrap()
            .0
        };
        let stage = build(
            r#"#usda 1.0
def Xform "Model" (
    active = false
    prepend apiSchemas = ["MaterialBindingAPI"]
)
{
    rel material:binding = </Model/Looks/Paint>
    rel material:binding:physics = </Model/Physics/Contact>
    def Scope "Looks" { def Material "Paint" {} }
    def Scope "Physics" { def Material "Contact" {} }
}
"#,
        );
        let model = SdfPath::new("/Model").unwrap();
        let plan = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        assert!(plan.has_prim(&model));
        assert!(!plan.is_active(&model).unwrap());
        for purpose in [MaterialPurpose::Render, MaterialPurpose::Physics] {
            assert_eq!(
                StageView::new(&stage).bound_material(&model, purpose),
                Ok(None)
            );
            assert_eq!(plan.bound_material(&model, purpose), Ok(None));
        }

        // An active prim bound into the uncomposed subtree is still rejected.
        let stage = build(
            r#"#usda 1.0
def Cube "Shape" (prepend apiSchemas = ["MaterialBindingAPI"]) {
    rel material:binding:physics = </Model/Physics/Contact>
}
def Xform "Model" (active = false) {
    def Scope "Physics" { def Material "Contact" {} }
}
"#,
        );
        let live_error = StageView::new(&stage)
            .bound_material(&SdfPath::new("/Shape").unwrap(), MaterialPurpose::Physics)
            .unwrap_err();
        let snapshot_error = UsdStageProjectionPlan::from_stage(&stage)
            .unwrap_err()
            .to_string();
        for error in [live_error, snapshot_error] {
            assert!(
                error.contains("bound target /Model/Physics/Contact is not a Material"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_volume_terminal_names_its_shader_in_both_readers() {
        let source = r#"#usda 1.0
def Sphere "Fog" (prepend apiSchemas = ["MaterialBindingAPI"]) {
    rel material:binding = </Mat>
}
def Material "Mat" {
    token outputs:volume.connect = </Mat/Medium.outputs:volume>
    def Shader "Medium" {
        uniform token info:implementationSource = "sourceAsset"
        token outputs:volume
        token outputs:surface
    }
}
"#;
        let build = |source: &str| {
            crate::compose::build_stage_with_resolver(&StageRecipe::from_source(
                "scene.usda",
                source,
            ))
            .unwrap()
            .0
        };
        let stage = build(source);
        let live = StageView::new(&stage);
        let plan = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        let fog = SdfPath::new("/Fog").unwrap();
        let expected = crate::BoundShader {
            path: SdfPath::new("/Mat/Medium").unwrap(),
            terminal: crate::MaterialTerminal::Volume,
        };
        for reader in [&live as &dyn crate::UsdReadObject, &plan] {
            assert_eq!(reader.bound_terminal(&fog).unwrap(), Some(expected.clone()));
            assert_eq!(
                reader.bound_shader(&fog).unwrap(),
                Some(expected.path.clone())
            );
        }

        // One geometry cannot show both its boundary and its filling.
        let both = build(&source.replace(
            "    token outputs:volume.connect",
            "    token outputs:surface.connect = </Mat/Medium.outputs:surface>\n    token outputs:volume.connect",
        ));
        let error = StageView::new(&both).bound_terminal(&fog).unwrap_err();
        assert!(error.contains("both connected"), "{error}");
        assert!(UsdStageProjectionPlan::from_stage(&both).is_err());
    }

    #[test]
    fn native_surface_terminals_survive_prepared_admission() {
        let source = r#"#usda 1.0
def Cube "Shape" (prepend apiSchemas = ["MaterialBindingAPI"]) {
    rel material:binding = </Mat>
}
def Cube "OtherShape" (prepend apiSchemas = ["MaterialBindingAPI"]) {
    rel material:binding = </Mat>
}
def Cube "EmptyShape" (prepend apiSchemas = ["MaterialBindingAPI"]) {
    rel material:binding = </EmptyMat>
}
def Cube "OtherEmptyShape" (prepend apiSchemas = ["MaterialBindingAPI"]) {
    rel material:binding = </EmptyMat>
}
def Cube "Unbound" {}
def Material "EmptyMat" {}
def Material "Mat" {
    token outputs:surface.connect = </Mat/Graph.outputs:surface>
    def NodeGraph "Graph" {
        token outputs:surface.connect = </Mat/Preview.outputs:surface>
    }
    def Shader "Preview" {
        uniform token info:id = "UsdPreviewSurface"
        token outputs:surface
    }
}
"#;
        let (stage, _) = crate::compose::build_stage_with_resolver(&StageRecipe::from_source(
            "scene.usda",
            source,
        ))
        .unwrap();
        let live = StageView::new(&stage);
        let plan = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        for reader in [&live as &dyn crate::UsdReadObject, &plan] {
            for path in ["/Shape", "/OtherShape"] {
                assert_eq!(
                    reader.bound_shader(&SdfPath::new(path).unwrap()).unwrap(),
                    Some(SdfPath::new("/Mat/Preview").unwrap())
                );
            }
            for path in ["/Unbound", "/EmptyShape", "/OtherEmptyShape"] {
                assert!(
                    reader
                        .bound_shader(&SdfPath::new(path).unwrap())
                        .unwrap()
                        .is_none()
                );
            }
            assert!(
                reader
                    .bound_shader(&SdfPath::new("/Missing").unwrap())
                    .is_err()
            );
        }
        let updated = source.replace("Preview", "Updated");
        let (updated_stage, _) = crate::compose::build_stage_with_resolver(
            &StageRecipe::from_source("scene.usda", &updated),
        )
        .unwrap();
        let updated_plan = UsdStageProjectionPlan::from_stage(&updated_stage).unwrap();
        assert_eq!(
            updated_plan
                .bound_shader(&SdfPath::new("/OtherShape").unwrap())
                .unwrap(),
            Some(SdfPath::new("/Mat/Updated").unwrap())
        );
        let cycle = source.replace("</Mat/Preview.outputs:surface>", "</Mat.outputs:surface>");
        let (stage, _) = crate::compose::build_stage_with_resolver(&StageRecipe::from_source(
            "scene.usda",
            &cycle,
        ))
        .unwrap();
        let error = StageView::new(&stage)
            .bound_shader(&SdfPath::new("/Shape").unwrap())
            .unwrap_err();
        assert!(error.contains("no producing shader"), "{error}");
        assert!(UsdStageProjectionPlan::from_stage(&stage).is_err());
    }

    #[test]
    fn native_reset_facts_survive_prepared_admission() {
        let recipe = StageRecipe::from_source(
            "scene.usda",
            r#"#usda 1.0
(metersPerUnit = 1)
def Xform "Parent" {
    double3 xformOp:translate = (10,0,0)
    uniform token[] xformOpOrder = ["xformOp:translate"]
    def Cube "Reset" {
        double3 xformOp:translate:discarded = (100,0,0)
        double3 xformOp:translate:after = (2,0,0)
        uniform token[] xformOpOrder = ["xformOp:translate:discarded","!resetXformStack!","xformOp:translate:after"]
    }
}
"#,
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
        let live = StageView::new(&stage);
        let plan = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        for (path, reset) in [("/Parent", false), ("/Parent/Reset", true)] {
            let path = SdfPath::new(path).unwrap();
            assert_eq!(live.resets_xform_stack(&path).unwrap(), reset);
            assert_eq!(plan.resets_xform_stack(&path).unwrap(), reset);
        }
        let path = SdfPath::new("/Parent/Reset").unwrap();
        for reader in [&live as &dyn crate::UsdReadObject, &plan] {
            let matrix = crate::world_transform_matrix_d_at(reader, &path, 0.0).unwrap();
            assert_eq!(
                matrix.transform_point3(bevy::math::DVec3::ZERO),
                bevy::math::DVec3::new(2.0, 0.0, 0.0)
            );
        }
        let missing = SdfPath::new("/Missing").unwrap();
        assert!(live.resets_xform_stack(&missing).is_err());
        assert!(plan.resets_xform_stack(&missing).is_err());
    }

    #[test]
    fn inactive_identity_is_queryable_but_never_projected() {
        let recipe = StageRecipe::from_source(
            "scene.usda",
            r#"#usda 1.0
def Xform "Active" {}
def Xform "Inactive" (active = false) {}
"#,
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
        let plan = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        let inactive = SdfPath::new("/Inactive").unwrap();
        assert!(plan.has_prim(&inactive));
        assert!(!plan.is_active(&inactive).unwrap());
        assert_eq!(plan.type_name(&inactive).as_deref(), Some("Xform"));
        assert!(!plan.prim_paths().contains(&inactive));
        assert!(
            plan.prims_of_type("Xform")
                .all(|prim| prim.path != "/Inactive")
        );
        assert!(
            plan.prim_schema_facts_matching(&["Xform"], &[], "")
                .iter()
                .all(|prim| prim.path != inactive)
        );
        assert!(
            plan.child_indices("/")
                .iter()
                .all(|index| plan.data.prims[*index].path != "/Inactive")
        );
    }

    #[test]
    fn native_xform_variation_survives_prepared_admission() {
        let recipe = StageRecipe::from_source(
            "scene.usda",
            r#"#usda 1.0
def Xform "Ordered" {
    float xformOp:rotateZ:spin.timeSamples = {0: 0, 1: 90}
    uniform token[] xformOpOrder = ["xformOp:rotateZ:spin"]
}
def Xform "Unordered" {
    float xformOp:rotateZ.timeSamples = {0: 0, 1: 90}
    uniform token[] xformOpOrder = []
}
"#,
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
        let live = StageView::new(&stage);
        let plan = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        for (path, varying) in [("/Ordered", true), ("/Unordered", false)] {
            let path = SdfPath::new(path).unwrap();
            assert_eq!(
                live.transform_might_be_time_varying(&path).unwrap(),
                varying
            );
            assert_eq!(
                plan.transform_might_be_time_varying(&path).unwrap(),
                varying
            );
        }
        let missing = SdfPath::new("/Missing").unwrap();
        assert!(live.transform_might_be_time_varying(&missing).is_err());
        assert!(plan.transform_might_be_time_varying(&missing).is_err());

        let malformed = StageRecipe::from_source(
            "invalid.usda",
            "#usda 1.0\ndef Xform \"Invalid\" { uniform bool xformOpOrder = true }",
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&malformed).unwrap();
        assert!(
            StageView::new(&stage)
                .transform_might_be_time_varying(&SdfPath::new("/Invalid").unwrap())
                .is_err()
        );
        assert!(UsdStageProjectionPlan::from_stage(&stage).is_err());
    }

    #[test]
    fn native_activity_read_errors_are_not_active_defaults() {
        let recipe = StageRecipe::from_source(
            "scene.usda",
            r#"#usda 1.0
def Scope "Good" {}
def Scope "Inactive" (active = false) { def Scope "Child" {} }
class Scope "Abstract" { def Scope "Invalid" {} }
"#,
        );
        let invalid = SdfPath::new("/Abstract/Invalid").unwrap();
        let mut data = lunco_usd_compose::parse_usda(
            std::str::from_utf8(&recipe.bytes["scene.usda"]).unwrap(),
        )
        .unwrap();
        data.spec_mut(&invalid)
            .unwrap()
            .add("active", openusd::sdf::Value::String("invalid".into()));
        let bytes = openusd::sdf::LayerRegistry::find_by_extension("usdc")
            .unwrap()
            .write_bytes(&data)
            .unwrap()
            .bytes
            .as_ref()
            .to_vec();
        let recipe = StageRecipe::new(
            "scene.usdc",
            std::collections::HashMap::from([("scene.usdc".to_owned(), bytes)]),
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
        let live = StageView::new(&stage);
        assert_eq!(
            live.is_active(&SdfPath::new("/Good").unwrap()).unwrap(),
            true
        );
        assert_eq!(
            live.is_active(&SdfPath::new("/Inactive/Child").unwrap())
                .unwrap(),
            false
        );
        assert!(live.is_active(&invalid).is_err());
        assert!(UsdStageProjectionPlan::from_stage(&stage).is_err());
    }

    #[test]
    fn prepared_curve_tokens_use_native_schema_values() {
        let recipe = StageRecipe::from_source(
            "scene.usda",
            r#"#usda 1.0
def BasisCurves "Curve" {}
def BasisCurves "CameraPath" (prepend apiSchemas = ["LunCoCameraPathAPI"]) {}
def NurbsPatch "Surface" {}
def Scope "NonCurve" {}
"#,
        );
        let plan = UsdStageProjectionPlan::from_recipe(&recipe).unwrap();
        let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
        let live = StageView::new(&stage);
        for reader in [&live as &dyn crate::read::UsdReadObject, &plan] {
            for (path, name, expected, allowed) in [
                ("/Curve", "type", "cubic", &["linear", "cubic"][..]),
                ("/Curve", "basis", "bezier", &["bezier", "catmullRom"][..]),
                (
                    "/Curve",
                    "wrap",
                    "nonperiodic",
                    &["nonperiodic", "periodic", "pinned"][..],
                ),
                (
                    "/Surface",
                    "orientation",
                    "rightHanded",
                    &["rightHanded", "leftHanded"][..],
                ),
                (
                    "/CameraPath",
                    "lunco:path:clock",
                    "sim",
                    &["sim", "real"][..],
                ),
            ] {
                assert_eq!(
                    crate::read::read_curve_token(
                        reader,
                        &SdfPath::new(path).unwrap(),
                        name,
                        allowed
                    )
                    .unwrap(),
                    expected
                );
            }
            assert!(
                crate::read::read_curve_token(
                    reader,
                    &SdfPath::new("/NonCurve").unwrap(),
                    "basis",
                    &["bezier", "catmullRom"]
                )
                .is_err()
            );
        }
    }

    #[test]
    fn prepared_visibility_preserves_native_opinions_and_read_errors() {
        use openusd_schemas::geom::PurposeVisibility as V;
        let recipe = StageRecipe::from_source(
            "visibility.usda",
            r#"#usda 1.0
def Xform "Guide" (prepend apiSchemas = ["VisibilityAPI"]) {
    uniform token purpose = "guide"
    uniform token guideVisibility = "visible"
    def Cube "Shown" {}
    def Cube "Suppressed" (prepend apiSchemas = ["VisibilityAPI"]) {
        uniform token guideVisibility = "invisible"
    }
}
def Xform "Hidden" {
    token visibility = "invisible"
    def Cube "Child" (prepend apiSchemas = ["VisibilityAPI"]) {
        uniform token purpose = "guide"
        uniform token guideVisibility = "visible"
    }
}
"#,
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
        let live = StageView::new(&stage);
        let prepared = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        for (path, expected) in [
            ("/Guide/Shown", V::Visible),
            ("/Guide/Suppressed", V::Invisible),
            ("/Hidden/Child", V::Invisible),
        ] {
            let path = SdfPath::new(path).unwrap();
            assert_eq!(live.effective_visibility(&path), Ok(expected));
            assert_eq!(
                prepared.effective_visibility(&path),
                live.effective_visibility(&path)
            );
        }
        let reveal = HashMap::from([("/Hidden".to_string(), true)]);
        for source in [
            crate::UsdReadSource::Prepared(&prepared),
            crate::UsdReadSource::Live(StageView::new(&stage)),
        ] {
            assert_eq!(
                source.invisible_with_overrides(&SdfPath::new("/Hidden/Child").unwrap(), &reveal),
                Ok(false)
            );
            assert_eq!(
                source
                    .invisible_with_overrides(&SdfPath::new("/Guide/Suppressed").unwrap(), &reveal),
                Ok(true)
            );
            assert_eq!(
                source.invisible_with_overrides(
                    &SdfPath::new("/Hidden/Child").unwrap(),
                    &HashMap::new()
                ),
                Ok(true)
            );
        }
        let missing = SdfPath::new("/Missing").unwrap();
        assert!(live.effective_visibility(&missing).is_err());
        assert!(prepared.effective_visibility(&missing).is_err());

        let invalid = StageRecipe::from_source(
            "invalid.usda",
            r#"#usda 1.0
def Cube "Invalid" (prepend apiSchemas = ["VisibilityAPI"]) {
    uniform token purpose = "guide"
    uniform token guideVisibility = "invalid-visibility"
}
"#,
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&invalid).unwrap();
        assert!(
            StageView::new(&stage)
                .effective_visibility(&SdfPath::new("/Invalid").unwrap())
                .is_err()
        );
        assert!(UsdStageProjectionPlan::from_stage(&stage).is_err());
    }

    #[test]
    fn prepared_purpose_preserves_native_inheritance_and_missing_prim_errors() {
        let recipe = StageRecipe::from_source(
            "purpose.usda",
            r#"#usda 1.0
def Xform "Root" {
    uniform token purpose = "guide"
    def Cube "Inherited" {}
    def Cube "Override" { uniform token purpose = "default" }
    def Cube "Blocked" { uniform token purpose = None }
    def Xform "Unknown" {
        uniform token purpose = "unrecognized-purpose"
        def Cube "Child" {}
    }
    def Material "Bridge" {
        uniform token purpose = "proxy"
        def Cube "Shape" {}
    }
    def Xform "Proxy" {
        uniform token purpose = "proxy"
        def Cube "Shape" {}
    }
}
class Xform "Abstract" {
    uniform token purpose = "render"
    def Cube "Inactive" (active = false) {}
}
"#,
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
        let live = StageView::new(&stage);
        let prepared = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        for (path, expected) in [
            ("/Root/Inherited", openusd_schemas::geom::Purpose::Guide),
            ("/Root/Override", openusd_schemas::geom::Purpose::Default),
            ("/Root/Blocked", openusd_schemas::geom::Purpose::Guide),
            (
                "/Root/Unknown/Child",
                openusd_schemas::geom::Purpose::Default,
            ),
            ("/Root/Bridge/Shape", openusd_schemas::geom::Purpose::Guide),
            ("/Root/Proxy/Shape", openusd_schemas::geom::Purpose::Proxy),
            ("/Abstract/Inactive", openusd_schemas::geom::Purpose::Render),
        ] {
            let path = SdfPath::new(path).unwrap();
            assert_eq!(live.purpose(&path), Ok(expected));
            assert_eq!(prepared.purpose(&path), live.purpose(&path));
        }
        let missing = SdfPath::new("/Root/Missing").unwrap();
        assert!(live.purpose(&missing).is_err());
        assert!(prepared.purpose(&missing).is_err());
    }

    #[test]
    fn snapshots_composed_hierarchy_and_time_samples() {
        let recipe = StageRecipe::from_source(
            "scene.usda",
            "#usda 1.0\n(\n    defaultPrim = \"World\"\n)\n\
def Xform \"World\"\n\
{\n\
    def Xform \"Child\"\n\
    {\n\
        double3 xformOp:translate.timeSamples = {\n\
            0: (1, 2, 3),\n\
            10: (11, 2, 3),\n\
        }\n\
        asset inputs:map.timeSamples = { 2: @a.png@, 10: @b.png@ }\n\
        uniform token[] xformOpOrder = [\"xformOp:translate\"]\n\
    }\n\
}\n",
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
        let live = StageView::new(&stage);
        let plan = UsdStageProjectionPlan::from_stage(&stage).expect("projection plan builds");
        let world = SdfPath::new("/World").unwrap();
        let child = SdfPath::new("/World/Child").unwrap();

        assert_eq!(plan.default_prim_name(), Some("World"));
        assert_eq!(plan.data.children.get("/World"), Some(&vec![1]));
        assert_eq!(
            plan.time_sample_times(&child, "xformOp:translate"),
            vec![0.0, 10.0]
        );
        assert_eq!(
            plan.scalar_at::<[f64; 3]>(&child, "xformOp:translate", 0.0),
            Some([1.0, 2.0, 3.0])
        );
        assert_eq!(plan.children(&world), vec![child.clone()]);
        assert_eq!(
            plan.time_sample_times(&child, "inputs:map"),
            vec![2.0, 10.0]
        );
        assert!(plan.time_sample_times(&child, "missing").is_empty());
        for time in [0.0, 2.0, 10.0] {
            assert_eq!(
                plan.attr_value_at(&child, "inputs:map", time),
                live.attr_value_at(&child, "inputs:map", time)
            );
        }
        for time in [2.0, 10.0] {
            assert_eq!(
                plan.asset_source_layer(&child, "inputs:map", Some(time)),
                live.asset_source_layer(&child, "inputs:map", Some(time))
            );
        }
    }

    #[test]
    fn every_value_source_reads_the_same_prepared_and_live() {
        let recipe = StageRecipe::from_source(
            "scene.usda",
            r#"#usda 1.0
def Cube "Parent"
{
    double weak.timeSamples = { 1: 5, 2: 6 }
    double hidden.timeSamples = { 1: 5, 2: 6 }
    double blocked = 3
}
def Cube "Part" (
    references = </Parent>
)
{
    double size.timeSamples = { 4: 1, 8: 2 }
    double hidden = 7
    double blocked = None
    double both = 1
    double both.timeSamples = { 3: 2 }
    double emptied.timeSamples = {}
    double valueless
    double hinted = 1 (
        customData = { double min = 0
            double max = 9
            string unit = "m" }
    )
}
"#,
        );
        let (stage, _) = crate::compose::build_stage_with_resolver(&recipe).unwrap();
        let live = StageView::new(&stage);
        let plan = UsdStageProjectionPlan::from_stage(&stage).unwrap();
        let part = SdfPath::new("/Part").unwrap();
        let names = live.attr_names(&part);
        for name in ["weak", "hidden", "blocked", "both", "valueless"] {
            assert!(names.iter().any(|found| found == name), "{name}");
        }
        for name in &names {
            assert_eq!(
                plan.time_sample_times(&part, name),
                live.time_sample_times(&part, name),
                "{name}"
            );
            assert_eq!(
                plan.attr_value(&part, name),
                live.attr_value(&part, name),
                "{name}"
            );
            assert_eq!(
                plan.attr_ui_hint(&part, name),
                live.attr_ui_hint(&part, name),
                "{name}"
            );
            for time in std::iter::once(0.0).chain(live.time_sample_times(&part, name)) {
                assert_eq!(
                    plan.attr_value_at(&part, name, time),
                    live.attr_value_at(&part, name, time),
                    "{name} at {time}"
                );
            }
        }
        assert_eq!(plan.time_sample_times(&part, "weak"), vec![1.0, 2.0]);
        assert_eq!(plan.time_sample_times(&part, "both"), vec![3.0]);
        assert!(plan.time_sample_times(&part, "hidden").is_empty());
        assert!(plan.attr_ui_hint(&part, "hinted").is_some());
    }

    #[test]
    fn prepared_reader_preserves_unauthored_transform_as_usd_identity() {
        let recipe = StageRecipe::from_source(
            "scene.usda",
            r#"#usda 1.0
(
    defaultPrim = "World"
)
def Xform "World"
{
    def Xform "Authored"
    {
        double3 xformOp:translate = (1, 2, 3)
        uniform token[] xformOpOrder = ["xformOp:translate"]
    }
    def Xform "Unauthored"
    {
    }
}
"#,
        );
        let plan = UsdStageProjectionPlan::from_recipe(&recipe).expect("projection plan builds");
        let authored = SdfPath::new("/World/Authored").unwrap();
        let unauthored = SdfPath::new("/World/Unauthored").unwrap();

        assert!(
            plan.local_transform_at(&authored, 0.0)
                .expect("authored prim exists")
                .is_some()
        );
        assert_eq!(
            plan.local_transform_at(&unauthored, 0.0)
                .expect("unauthored prim exists"),
            None,
            "an omitted xformOpOrder must remain distinguishable from authored identity"
        );
    }

    #[test]
    fn prepared_reader_preserves_usd_attribute_roles() {
        let recipe = StageRecipe::from_source(
            "scene.usda",
            r#"#usda 1.0
(
    defaultPrim = "World"
)
def Xform "World"
{
    color3f[] primvars:displayColor = [(1, 0, 0)]
    point3f point = (1, 2, 3)
}
"#,
        );
        let plan = UsdStageProjectionPlan::from_recipe(&recipe).expect("projection plan builds");
        let world = SdfPath::new("/World").unwrap();

        assert_eq!(
            plan.attr_type_name(&world, "primvars:displayColor")
                .as_deref(),
            Some("color3f[]")
        );
        assert_eq!(
            plan.attr_type_name(&world, "point").as_deref(),
            Some("point3f")
        );
    }

    #[test]
    fn prepared_reader_matches_live_composed_network_and_material_reads() {
        let recipe = StageRecipe::from_source(
            "scene.usda",
            r#"#usda 1.0
(
    defaultPrim = "Test"
)
def Xform "Test"
{
    def Xform "Vehicle" (
        prepend apiSchemas = ["CollectionAPI:components"]
    )
    {
        uniform token collection:components:expansionRule = "explicitOnly"
        prepend rel collection:components:includes = [</Test/Vehicle/Chassis>]
        def Xform "Chassis" (
            prepend apiSchemas = ["MaterialBindingAPI"]
        )
        {
            float inputs:voltage
            float outputs:power = 42
            double blocked = None
            double sampled.timeSamples = {0: 0.125, 1: 1000000000.125}
            rel material:binding = </Test/Vehicle/Looks/Chassis>
        }
        def Xform "Thermal" (
            prepend apiSchemas = ["CollectionAPI:components"]
        )
        {
            uniform token collection:components:expansionRule = "explicitOnly"
            prepend rel collection:components:includes = [</Test/Vehicle/Chassis>]
        }
        def Scope "Looks"
        {
            def Material "Chassis" {}
        }
    }
}
"#,
        );
        let plan = UsdStageProjectionPlan::from_recipe(&recipe).expect("projection plan builds");
        let (live_stage, _) =
            crate::compose::build_stage_with_resolver(&recipe).expect("live stage builds");
        let live = StageView::new(&live_stage);

        for path in live.prim_paths() {
            assert_eq!(
                live.api_schemas(&path),
                plan.api_schemas(&path),
                "prepared applied API schemas differ at {path}"
            );
        }

        for root in ["/Test/Vehicle", "/Test/Vehicle/Thermal"] {
            let root = SdfPath::new(root).expect("test root path");
            assert_eq!(
                live.collection_members(&root, "components"),
                plan.collection_members(&root, "components"),
                "prepared collection differs at {root}"
            );
            let live_attrs = live.attr_names(&root);
            assert_eq!(
                live_attrs,
                plan.attr_names(&root),
                "prepared property names differ at {root}"
            );
            for attr in live_attrs {
                assert_eq!(
                    live.connections(&root, &attr),
                    plan.connections(&root, &attr),
                    "prepared connection differs at {root}.{attr}"
                );
            }

            for path in live
                .prim_paths()
                .into_iter()
                .filter(|path| path.as_str().starts_with(root.as_str()))
            {
                for purpose in [MaterialPurpose::Render, MaterialPurpose::Physics] {
                    assert_eq!(
                        live.bound_material(&path, purpose),
                        plan.bound_material(&path, purpose),
                        "prepared material binding differs at {path} for {purpose:?}"
                    );
                }
                assert_eq!(
                    live.bound_shader(&path),
                    plan.bound_shader(&path),
                    "prepared shader binding differs at {path}"
                );
                let live_attrs = live.attr_names(&path);
                assert_eq!(
                    live_attrs,
                    plan.attr_names(&path),
                    "prepared property names differ at {path}"
                );
                for attr in live_attrs {
                    assert_eq!(
                        live.attr_value(&path, &attr),
                        plan.attr_value(&path, &attr),
                        "value at {path}.{attr}"
                    );
                    assert_eq!(
                        live.attr_type_name(&path, &attr),
                        plan.attr_type_name(&path, &attr),
                        "type at {path}.{attr}"
                    );
                    assert_eq!(
                        live.has_authored_attribute(&path, &attr),
                        plan.has_authored_attribute(&path, &attr),
                        "authored value at {path}.{attr}"
                    );
                    let times = live.time_sample_times(&path, &attr);
                    assert_eq!(
                        times,
                        plan.time_sample_times(&path, &attr),
                        "samples at {path}.{attr}"
                    );
                    for time in times {
                        assert_eq!(
                            live.attr_value_at(&path, &attr, time),
                            plan.attr_value_at(&path, &attr, time),
                            "value at {path}.{attr}, t={time}"
                        );
                    }
                    assert_eq!(
                        live.connections(&path, &attr),
                        plan.connections(&path, &attr),
                        "prepared connection differs at {path}.{attr}"
                    );
                }
            }
        }
    }
}
