//! `StageView` — composed reads over a **live** openusd `Stage` (Ph0′ substrate).
//!
//! This is the ONE composed-read source: typed reads straight against the live
//! (`!Send`) `Stage`, which every domain extractor reads through.
//!
//! Reads are default-time composed opinions (LIVRPS): references, sublayers,
//! variants, and inherits are resolved by the stage. (Time-sampled / animation
//! reads live with the animation projector, not here.)

use std::collections::{HashMap, HashSet};

use openusd::sdf::{Path as SdfPath, Value};
use openusd::usd::{
    CollectionAPI, MembershipQuery, PathRule, PrimPredicate, Stage, included_paths,
};

/// A borrow of a live composed [`Stage`] offering [`UsdDataExt`]-equivalent typed
/// reads. `!Send` — construct per-system from the runtime adapter's `NonSend`
/// canonical stage.
///
/// [`UsdDataExt`]: lunco_usd_data::usd_data::UsdDataExt
pub struct StageView<'a> {
    stage: &'a Stage,
    native_paths: Option<&'a lunco_assets_core::asset_path::PreparedAssetPaths>,
}

impl<'a> StageView<'a> {
    pub fn new(stage: &'a Stage) -> Self {
        Self {
            stage,
            native_paths: None,
        }
    }

    pub(crate) fn with_native_paths(
        stage: &'a Stage,
        native_paths: Option<&'a lunco_assets_core::asset_path::PreparedAssetPaths>,
    ) -> Self {
        Self {
            stage,
            native_paths,
        }
    }

    pub(crate) fn prepared_native_paths(
        &self,
    ) -> Option<&lunco_assets_core::asset_path::PreparedAssetPaths> {
        self.native_paths
    }

    /// The underlying stage (escape hatch for reads not yet wrapped).
    pub fn stage(&self) -> &Stage {
        self.stage
    }

    /// A prim's composed `typeName` (e.g. `"Xform"`, `"Mesh"`), if any.
    /// Mirrors [`UsdDataExt::prim_type_name`](lunco_usd_data::usd_data::UsdDataExt::prim_type_name).
    pub fn prim_type_name(&self, prim: &SdfPath) -> Option<String> {
        self.stage
            .prim(prim.clone())
            .expect("validated USD path")
            .type_name()
            .ok()
            .flatten()
            .map(|t| t.to_string())
    }

    /// The default-time composed value of attribute `name` on `prim`, typed as
    /// `T`. Mirrors
    /// [`UsdDataExt::prim_attribute_value`](lunco_usd_data::usd_data::UsdDataExt::prim_attribute_value).
    pub fn value<T>(&self, prim: &SdfPath, name: &str) -> Option<T>
    where
        T: TryFrom<Value>,
        T::Error: std::error::Error + Send + Sync + 'static,
    {
        self.stage
            .prim(prim)
            .expect("validated USD path")
            .attribute(name)
            .get::<Value>()
            .ok()
            .flatten()?
            .get::<T>()
    }

    /// Attribute `name` on `prim` coerced to a string — handles `String`,
    /// `Token`, and `AssetPath` (the `@…@` form). Inherent helper for the reads
    /// whose value type is genuinely either a path authored as an asset value
    /// or plain text.
    pub fn value_str(&self, prim: &SdfPath, name: &str) -> Option<String> {
        match self
            .stage
            .prim(prim.clone())
            .expect("validated USD path")
            .attribute(name)
            .get::<Value>()
            .ok()
            .flatten()?
        {
            Value::String(s) => Some(s),
            Value::Token(t) => Some(t.to_string()),
            Value::AssetPath(a) => Some(a.as_str().to_string()),
            _ => None,
        }
    }

    /// Composed, path-translated targets of relationship `name` on `prim`.
    pub fn rel_targets(&self, prim: &SdfPath, name: &str) -> Vec<SdfPath> {
        self.stage
            .prim(prim.clone())
            .expect("validated USD path")
            .relationship(name)
            .targets()
            .unwrap_or_default()
    }

    /// Composed members of a standard USD collection.
    ///
    /// Membership, excludes, expansion, references, and variants are evaluated
    /// by the native CollectionAPI.
    pub fn collection_members(
        &self,
        prim: &SdfPath,
        instance_name: &str,
    ) -> Result<Vec<SdfPath>, String> {
        let query = self.collection_membership_query(prim, instance_name)?;
        self.expand_collection_membership(&query)
    }

    /// The resolved membership rules of a collection, without its members. Two
    /// equal queries have the same members on one stage.
    pub fn collection_membership_query(
        &self,
        prim: &SdfPath,
        instance_name: &str,
    ) -> Result<MembershipQuery, String> {
        CollectionAPI::from_prim_unchecked(
            self.stage.prim(prim).map_err(|error| error.to_string())?,
            instance_name,
        )
        .membership_query()
        .map_err(|error| format!("could not compute collection membership: {error}"))
    }

    /// The members that `query` includes on this stage.
    pub fn expand_collection_membership(
        &self,
        query: &MembershipQuery,
    ) -> Result<Vec<SdfPath>, String> {
        let lists_prims_only = query.uses_rule_map()
            && query.rule_map().iter().all(|(path, rule)| {
                !path.is_property() && *rule != PathRule::ExpandPrimsAndProperties
            });
        if lists_prims_only {
            self.member_prims(query)
        } else {
            included_paths(self.stage, query, PrimPredicate::DEFAULT)
        }
        .map_err(|error| format!("could not expand collection membership: {error}"))
    }

    /// The members of a collection that lists prims only, in the order of
    /// [`included_paths`]. That function visits every prim of the stage for each
    /// collection; this walk enters only the prims that are on the way to an
    /// included path or below one, so its cost follows the collection's size.
    fn member_prims(&self, query: &MembershipQuery) -> openusd::Result<Vec<SdfPath>> {
        let rules = query.rule_map();
        let leads_to_member: HashSet<SdfPath> = rules
            .iter()
            .filter(|(_, rule)| **rule != PathRule::Exclude)
            .flat_map(|(path, _)| path.ancestors().skip(1))
            .collect();
        let root = SdfPath::abs_root();
        let root_rule = rules.get(&root).copied().unwrap_or(PathRule::Exclude);
        let mut entered = HashMap::from([(root.clone(), root_rule)]);
        let mut members = Vec::new();
        let mut walk = self
            .stage
            .prim(&root)?
            .filtered_descendants(PrimPredicate::DEFAULT)?;
        while let Some(prim) = walk.next() {
            let path = prim?.path().clone();
            let parent_rule = path
                .parent()
                .and_then(|parent| entered.get(&parent).copied())
                .expect("a walk reaches a prim only through its parent");
            let (included, rule) = query.is_included_below(&path, parent_rule);
            if rule == PathRule::ExpandPrims || leads_to_member.contains(&path) {
                entered.insert(path.clone(), rule);
            } else {
                walk.prune_children();
            }
            if included {
                members.push(path);
            }
        }
        Ok(members)
    }

    /// Attribute `name` on `prim` as a 3-vector (`double3`/`float3`).
    pub fn value_vec3(&self, prim: &SdfPath, name: &str) -> Option<[f64; 3]> {
        self.value::<[f64; 3]>(prim, name)
    }
}

// `rel_target`, `has_api_schema`, `prim_paths` and `children` live on
// [`UsdRead`] ONLY — never add an inherent method of the same name. A Rust
// inherent method silently shadows the trait method, so a duplicate pair can
// differ in return type and each call site picks whichever is in scope. One
// name, one definition.
