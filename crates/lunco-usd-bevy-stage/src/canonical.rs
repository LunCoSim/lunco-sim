//! `CanonicalStage` — the live composed openusd `Stage` as the single source of
//! truth for a scene (Ph0′ substrate).
//!
//! openusd's `Stage` is `Rc`-backed (`!Send`), so the live authoring/runtime
//! stage lives as a **`NonSend`** resource on the main thread and remains the
//! source for edits and incremental re-projection. Initial asset materialisation
//! crosses that membrane as the loader's `Send` [`crate::UsdStageProjectionPlan`], so
//! hierarchy and default-time visual reads do not run on the UI thread. The rest
//! of the engine (render / physics / async) consumes the `Send` ECS components
//! the projection emits — never the stage.
//!
//! A [`StageSink`] pushes each committed change into a `Send` inbox
//! (`Arc<Mutex<..>>`) that a projection system drains per tick; this is how live
//! edits (and reference-dependent cascade) reach the projector.
//!
//! The canonical owner builds and holds the live stage, exposes a [`StageView`],
//! and captures change notices. Initial asset projection uses the immutable
//! prepared plan; this stage owns authoring and incremental re-projection.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

static NEXT_CANONICAL_STAGE_ID: AtomicU64 = AtomicU64::new(1);

use lunco_usd_compose::recipe::{StageLayerBytes, StageRecipe};
use openusd::sdf::Path as SdfPath;
use openusd::usd::{CommittedChange, PendingChange, Stage, StageSink, StageSinkId};

use crate::read::UsdReadSource;
use crate::view::StageView;
use crate::{UsdRead, UsdStageAsset};

struct ReferenceRecipe {
    recipe: Weak<StageRecipe>,
}

/// One committed change, owned + `Send`, as drained from the stage sink.
/// (`CommittedChange` borrows the stage; we copy the paths out so the inbox can
/// cross the sink→system boundary.)
#[derive(Debug, Clone, Default)]
pub struct RawStageChange {
    /// Structurally-resynced prim paths — includes reference/sublayer dependents
    /// that PCP fanned out (cascade), so the projector re-reads exactly these.
    pub resynced: Vec<SdfPath>,
    /// Native changed-info property or metadata paths for incremental projection.
    pub info_only: Vec<SdfPath>,
    /// Exact property paths with native connection and sample field changes.
    pub connection_paths: Vec<SdfPath>,
    pub sample_paths: Vec<SdfPath>,
    /// Identifier of the layer whose edit produced this change.
    pub layer: String,
}

impl RawStageChange {
    fn may_change_prim_types(&self) -> bool {
        self.resynced.iter().any(|p| !p.is_property())
            || self
                .info_only
                .iter()
                .any(|p| p.is_prim() && !p.is_abs_root())
    }
}

/// The canonical stage's native mutation observer. Read eligibility is retired
/// at the layer's pre-commit seam; composed notices still own ECS reconciliation.
/// A rolled-back edit may conservatively retire a prepared read, never expose stale data.
struct CanonicalChangeSink {
    revision: Rc<Cell<u64>>,
    inbox: Arc<Mutex<Vec<RawStageChange>>>,
    modified_layers: Arc<Mutex<HashSet<String>>>,
}

impl CanonicalChangeSink {
    fn invalidate_reads(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
    }
}

impl StageSink for CanonicalChangeSink {
    fn before_commit(&self, _stage: &Stage, _change: &PendingChange<'_>) {
        self.invalidate_reads();
    }

    fn after_commit(&self, _stage: &Stage, change: &CommittedChange<'_>) {
        self.invalidate_reads();
        self.modified_layers
            .lock()
            .expect("canonical modified-layer lock poisoned")
            .insert(change.layer_identifier.to_owned());
        if let Ok(mut q) = self.inbox.lock() {
            let paths_for_field = |name: &str| {
                change
                    .resynced
                    .iter()
                    .chain(change.changed_info_only.iter())
                    .filter(|path| change.changed_fields(path).any(|field| field == name))
                    .cloned()
                    .collect()
            };
            q.push(RawStageChange {
                resynced: change.resynced.to_vec(),
                info_only: change.changed_info_only.to_vec(),
                connection_paths: paths_for_field("connectionPaths"),
                sample_paths: paths_for_field("timeSamples"),
                layer: change.layer_identifier.to_string(),
            });
        }
    }

    fn layer_muting_changed(
        &self,
        _stage: &Stage,
        _layer: &str,
        _muted: bool,
        _resynced: &[SdfPath],
    ) {
        self.invalidate_reads();
    }

    fn load_rules_changed(&self, _stage: &Stage, _resynced: &[SdfPath]) {
        self.invalidate_reads();
    }
}

/// Required read surface for a composed query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposedReadRequirement {
    /// A current canonical native stage, when mounted.
    Native,
    /// Exact metadata that may be supplied by an admitted immutable plan.
    Metadata,
}

/// One immutable plan binding. Projection consumers use the admitted
/// generation; composed queries additionally require an exact native read lease.
struct PreparedSnapshot {
    plan: Arc<crate::UsdStageProjectionPlan>,
    generation: u64,
    composed_epoch: Option<(u64, u64)>,
}

/// The canonical live-composed stage for the active scene. `NonSend` (holds an
/// `Rc`-backed `Stage`). Insert via `world.insert_non_send(..)`.
pub struct CanonicalStage {
    stage: Stage,
    // Retained non-Send OpenUSD queries, owned by this exact stage lifetime.
    animated_transforms: RefCell<(
        u64,
        HashMap<SdfPath, crate::transform::NativeTransformQuery>,
    )>,
    /// Native mutation epoch, advanced before a layer edit becomes visible.
    read_revision: Rc<Cell<u64>>,
    /// Original authored root identity; its extension selects the native codec.
    pub scene_layer: String,
    /// Sink inbox drained by the projection system each tick.
    inbox: Arc<Mutex<Vec<RawStageChange>>>,
    /// Layers changed since admission. Unedited binary layers retain their
    /// admitted buffers instead of decoding every field during a snapshot.
    modified_layers: Arc<Mutex<HashSet<String>>>,
    // Held to keep the sink alive for the stage's lifetime.
    _sink_id: StageSinkId,
    /// The live resolver's shared byte-map handle, when this stage was built
    /// from a [`StageRecipe`] via [`from_recipe`](Self::from_recipe). `Some`
    /// lets [`add_layer_bytes`](Self::add_layer_bytes) inject a spawned asset's
    /// layer closure so a subsequently [`author_reference`](Self::author_reference)d
    /// arc composes on the live stage (sink-driven referenced spawn). `None` for
    /// stages built via [`from_stage`](Self::from_stage) over a foreign resolver
    /// (native `compose_file_to_stage` / tests) — those can't gain layers.
    resolver_bytes: Option<lunco_usd_compose::SharedLayerBytes>,
    dependency_diagnostics: Vec<lunco_usd_compose::recipe::StageDependencyDiagnostic>,
    /// Identity and revision let document editors reuse the dependency closure
    /// recipe without cloning every layer's bytes on each authored edit.
    resolver_identity: u64,
    resolver_revision: std::cell::Cell<u64>,
    /// Immutable source recipes already merged into this resolver. Weak
    /// references keep revision identity without retaining unloaded assets.
    reference_recipes: HashMap<String, ReferenceRecipe>,
    /// Bumped by the drain step on each observed change (debug / asserts).
    pub generation: u64,
    /// Replacements of this asset's live stage, carried to each replacement.
    replacements: u64,
    /// A replacement's queued root notice belongs to its committed generation.
    replacement_notice_pending: bool,
    /// Prepared snapshot known to describe this live stage at the recorded
    /// generation. Any later live edit makes the snapshot stale by advancing
    /// `generation`.
    prepared_plan: Option<PreparedSnapshot>,
    type_changes: ComposedTypeChanges,
    native_paths: Option<Arc<lunco_assets_core::asset_path::PreparedAssetPaths>>,
    native_paths_generation: u64,
    native_paths_pending: bool,
}

/// Sparse namespace changes relative to the worker-prepared schema index.
/// A structural notice replaces membership beneath its root. Property notices
/// cannot change schema membership and perform no hierarchy work.
#[derive(Default)]
struct ComposedTypeChanges {
    replaced: BTreeSet<String>,
    changed_prims: BTreeSet<String>,
    by_type: HashMap<String, BTreeSet<String>>,
    pending: bool,
}

impl ComposedTypeChanges {
    fn remove_subtree(paths: &mut BTreeSet<String>, root: &SdfPath) {
        if root.is_abs_root() {
            paths.clear();
            return;
        }
        paths.remove(root.as_str());
        let prefix = format!("{root}/");
        let descendants: Vec<_> = paths
            .range(prefix.clone()..)
            .take_while(|path| path.starts_with(&prefix))
            .cloned()
            .collect();
        for path in descendants {
            paths.remove(&path);
        }
    }
}

/// Send-safe authored-layer snapshot of one canonical generation.
///
/// The live OpenUSD stage remains thread-affine. This owned recipe captures
/// the current root layer and loaded dependency closure so readers can prepare
/// immutable facts on a worker and validate them against the captured
/// canonical generation before commit.
pub struct CanonicalStageRecipeSnapshot {
    recipe: StageRecipe,
    authored_layers: Vec<(String, openusd::sdf::Data)>,
}

impl CanonicalStageRecipeSnapshot {
    /// Encode captured authored layers with their native codecs on a worker.
    pub fn into_recipe(mut self) -> anyhow::Result<StageRecipe> {
        for (identifier, data) in self.authored_layers {
            let bytes = lunco_usd_authoring::author::layer_bytes(&identifier, &data)?;
            self.recipe.bytes.insert(identifier, bytes.into());
        }
        Ok(self.recipe)
    }
}

impl CanonicalStage {
    /// Wrap an already-composed [`Stage`] (from `compose_to_stage` /
    /// `compose_file_to_stage`), installing the change sink. `scene_layer` is the
    /// root layer identifier the stage was opened from.
    pub fn from_stage(stage: Stage, scene_layer: impl Into<String>) -> Self {
        let inbox = Arc::new(Mutex::new(Vec::new()));
        let modified_layers = Arc::new(Mutex::new(HashSet::new()));
        let read_revision = Rc::new(Cell::new(0u64));
        let sink_id = stage.add_sink(CanonicalChangeSink {
            revision: read_revision.clone(),
            inbox: inbox.clone(),
            modified_layers: modified_layers.clone(),
        });
        Self {
            stage,
            animated_transforms: RefCell::new((0, HashMap::new())),
            read_revision,
            scene_layer: scene_layer.into(),
            inbox,
            modified_layers,
            _sink_id: sink_id,
            resolver_bytes: None,
            dependency_diagnostics: Vec::new(),
            resolver_identity: NEXT_CANONICAL_STAGE_ID.fetch_add(1, Ordering::Relaxed),
            resolver_revision: std::cell::Cell::new(0),
            reference_recipes: HashMap::new(),
            generation: 0,
            replacements: 0,
            replacement_notice_pending: false,
            prepared_plan: None,
            type_changes: Default::default(),
            native_paths: None,
            native_paths_generation: 0,
            native_paths_pending: false,
        }
    }

    /// Build the live authoring [`CanonicalStage`] from a fetched [`StageRecipe`].
    /// Initial scene materialisation uses the worker-produced projection plan;
    /// this constructor is the explicit live-stage path for authored edits and
    /// runtime reference insertion. It captures the resolver's shared byte-map
    /// handle so referenced spawns can inject their layer closure (see
    /// [`add_layer_bytes`](Self::add_layer_bytes)).
    pub fn from_recipe(recipe: &StageRecipe) -> anyhow::Result<Self> {
        let (stage, shared) = crate::compose::build_stage_with_resolver(recipe)?;
        // Referenced layers enter the native stage during composition. They
        // must be addressable by the first dependency-layer edit, before any
        // reader or log formatter happens to traverse the stage.
        stage.traverse(openusd::usd::PrimPredicate::ALL, |_| {})?;
        let mut cs = Self::from_stage(stage, recipe.root_id.clone());
        cs.resolver_bytes = Some(shared);
        cs.dependency_diagnostics = recipe.dependency_diagnostics.clone();
        Ok(cs)
    }

    /// A [`StageView`] over the live composed stage for typed reads.
    pub fn view(&self) -> StageView<'_> {
        StageView::with_native_paths(&self.stage, self.native_asset_paths())
    }

    /// Sample an animated transform through a retained native ordered stack.
    /// Stage metadata reads settle pending OpenUSD changes before consulting the
    /// cache, and the stage sink invalidates topology before a changed stack is
    /// sampled. A replacement owns an entirely new query cache.
    pub fn sample_animated_transform(
        &self,
        path: &SdfPath,
        time: f64,
    ) -> Result<Option<crate::AnimatedTransformSample>, crate::TransformReadError> {
        let view = self.view();
        let convention = crate::stage_convention(&view).map_err(|_| crate::TransformReadError {
            prim: path.to_string(),
        })?;
        let revision = self.read_revision.get();
        let mut cache = self.animated_transforms.borrow_mut();
        if cache.0 != revision {
            cache.0 = revision;
            cache.1.clear();
        }
        let query = match cache.1.entry(path.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(crate::transform::NativeTransformQuery::new(&view, path)?)
            }
        };
        query.sample(path, time, convention)
    }

    /// Identity of this canonical stage lifetime, independent of its asset id.
    pub fn identity(&self) -> u64 {
        self.resolver_identity
    }

    /// Immutable prior admission results reused by the preparation owner.
    pub fn cached_native_asset_paths(
        &self,
    ) -> Option<&Arc<lunco_assets_core::asset_path::PreparedAssetPaths>> {
        self.native_paths.as_ref()
    }

    /// Native addresses admitted for the current composed generation.
    pub fn native_asset_paths(&self) -> Option<&lunco_assets_core::asset_path::PreparedAssetPaths> {
        (!self.native_paths_pending && self.native_paths_generation == self.generation)
            .then_some(self.native_paths.as_deref())
            .flatten()
    }

    /// Whether native address preparation still holds this projection revision.
    pub fn native_asset_paths_ready(&self) -> bool {
        !self.native_paths_pending
    }

    /// A committed replacement still awaits its root projection notice.
    pub fn root_projection_pending(&self) -> bool {
        self.replacement_notice_pending
    }

    fn composed_read_epoch(&self) -> (u64, u64) {
        (self.read_revision.get(), self.resolver_revision.get())
    }

    fn bind_prepared_snapshot(
        &mut self,
        plan: Arc<crate::UsdStageProjectionPlan>,
        exact_composition: bool,
    ) {
        let composed_epoch = if exact_composition {
            Some(self.composed_read_epoch())
        } else {
            self.prepared_plan
                .as_ref()
                .filter(|snapshot| Arc::ptr_eq(&snapshot.plan, &plan))
                .and_then(|snapshot| snapshot.composed_epoch)
        };
        if let Some(paths) = plan.native_asset_paths_snapshot() {
            self.set_native_asset_paths(paths);
        }
        self.type_changes = Default::default();
        self.prepared_plan = Some(PreparedSnapshot {
            plan,
            generation: self.generation,
            composed_epoch,
        });
    }

    pub fn set_native_asset_paths(
        &mut self,
        paths: Arc<lunco_assets_core::asset_path::PreparedAssetPaths>,
    ) {
        self.native_paths = Some(paths);
        self.native_paths_generation = self.generation;
        self.native_paths_pending = false;
    }

    pub fn hold_native_asset_paths(
        &mut self,
        paths: Arc<lunco_assets_core::asset_path::PreparedAssetPaths>,
    ) {
        self.native_paths = Some(paths);
        self.native_paths_pending = true;
    }

    /// The underlying stage (escape hatch for authoring / reads not yet wrapped).
    pub fn stage(&self) -> &Stage {
        &self.stage
    }

    /// The twin-projection op-replay door — the **only** sanctioned way to
    /// mutate a live stage from outside this crate. See [`StageProjector`].
    pub fn projector(&self) -> StageProjector<'_> {
        StageProjector(self)
    }

    /// Monotonic change counter — bumped whenever [`drain_changes`](Self::drain_changes)
    /// commits sink notices. A stage-reading projector (e.g. the policy projector)
    /// gates on this so it re-runs only when the composed stage actually changed.
    /// How many times [`CanonicalStages::replace_rebuilt`] replaced this
    /// asset's live stage. A mirror of the stage that cannot replay the edit
    /// that caused a replacement reads the replaced stage instead.
    pub fn replacements(&self) -> u64 {
        self.replacements
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Author `xformOp:translate = value` onto the composed prim at `path` (root
    /// edit target) — this fires the change sink, so the projection bridge
    /// (`project_stage_changes` in `lunco-usd-bevy-runtime`) reconciles the move in place.
    /// Inserts `xformOp:translate`
    /// into `xformOpOrder` at its canonical slot when not already listed, so an
    /// existing xform stack is extended, never clobbered.
    ///
    /// The `CanonicalStage` is the live **projection** (rebuilt from the recipe on
    /// a structural reload), so authoring here updates the live view + drives the
    /// sink WITHOUT touching the document's save data (`UsdDocument.base`, which
    /// stays the durable/serialized truth).
    pub(crate) fn author_translate(&self, path: &SdfPath, value: [f64; 3]) -> anyhow::Result<()> {
        use anyhow::anyhow;
        let value = crate::stage_convention(&self.view())
            .map_err(|error| anyhow!("invalid stage convention: {error}"))?
            .stage_point_d(bevy::math::DVec3::from_array(value))
            .to_array();
        self.stage
            .create_attribute(format!("{}.xformOp:translate", path.as_str()), "double3")
            .map_err(|e| anyhow!("author translate at {path}: {e}"))?
            .set(value)
            .map_err(|e| anyhow!("set translate at {path}: {e}"))?;
        self.insert_xform_op(path, "xformOp:translate")
    }

    /// Author `xformOp:rotateXYZ = value` (Euler XYZ, **degrees**) onto the
    /// composed prim at `path` — the rotation counterpart of
    /// [`author_translate`](Self::author_translate). Fires the change sink so the
    /// projection bridge reconciles the new orientation in place, and inserts
    /// `xformOp:rotateXYZ` into `xformOpOrder` at its canonical slot when not
    /// already listed (extends a stack, never clobbers it).
    pub(crate) fn author_rotate(&self, path: &SdfPath, value: [f64; 3]) -> anyhow::Result<()> {
        use anyhow::anyhow;
        let value = crate::stage_convention(&self.view())
            .map_err(|error| anyhow!("invalid stage convention: {error}"))?
            .stage_euler_xyz_deg(value);
        self.stage
            .create_attribute(format!("{}.xformOp:rotateXYZ", path.as_str()), "double3")
            .map_err(|e| anyhow!("author rotate at {path}: {e}"))?
            .set(value)
            .map_err(|e| anyhow!("set rotate at {path}: {e}"))?;
        self.insert_xform_op(path, "xformOp:rotateXYZ")
    }

    /// Author `xformOp:scale = value` (unitless local factors) onto the
    /// composed prim at `path`. Fires the change sink and inserts the standard
    /// scale operation into `xformOpOrder` without disturbing existing ops.
    pub(crate) fn author_scale(&self, path: &SdfPath, value: [f64; 3]) -> anyhow::Result<()> {
        use anyhow::anyhow;
        if value.iter().any(|component| !component.is_finite()) {
            return Err(anyhow!("scale at {path} contains a non-finite component"));
        }
        let value = crate::stage_convention(&self.view())
            .map_err(|error| anyhow!("invalid stage convention: {error}"))?
            .stage_scale_vec_d(bevy::math::DVec3::from_array(value));
        self.stage
            .create_attribute(format!("{}.xformOp:scale", path.as_str()), "double3")
            .map_err(|e| anyhow!("author scale at {path}: {e}"))?
            .set(value.to_array())
            .map_err(|e| anyhow!("set scale at {path}: {e}"))?;
        self.insert_xform_op(path, "xformOp:scale")
    }

    /// Project the document's resolved property after a layer opinion changes.
    /// The live root combines document layers, so removing its flattened spec
    /// directly would discard a weaker document-layer value too.
    pub(crate) fn reconcile_document_property(
        &self,
        path: &SdfPath,
        name: &str,
        source: &openusd::sdf::Data,
    ) -> anyhow::Result<()> {
        let property = path.append_property(name)?;
        self.patch_layer(
            self.stage.edit_target().layer_identifier(),
            source,
            &[property],
            &[(path.clone(), "propertyChildren".to_owned())],
        )?;
        Ok(())
    }

    /// Restore a local prim subtree through one root-layer transaction. The
    /// change sink receives the precise Sdf additions and reconciles this path.
    pub(crate) fn restore_prim_subtree(
        &self,
        path: &SdfPath,
        snapshot_usda: &str,
        sibling_order: &[String],
    ) -> anyhow::Result<()> {
        let plan = lunco_usd_authoring::author::prepare_prim_subtree_restore(
            self.stage
                .layer(self.stage.edit_target().layer_identifier())
                .ok_or_else(|| anyhow::anyhow!("native edit target layer is missing"))?
                .data(),
            path,
            snapshot_usda,
            sibling_order,
        )
        .map_err(|error| anyhow::anyhow!("prepare prim restore at {path}: {error}"))?;
        self.stage
            .batch_edit(&[self.stage.edit_target().layer_identifier()], |edits| {
                lunco_usd_authoring::author::apply_snapshot_restore(edits[0].data_mut(), plan);
                Ok(())
            })
            .map_err(|error| anyhow::anyhow!("restore prim subtree at {path}: {error}"))?;
        Ok(())
    }

    /// Insert `op` into `xformOpOrder` at its XformCommonAPI canonical slot —
    /// a blind append would place a translate authored after a rotate *inside*
    /// it (innermost), flipping the composed transform. No-op when `op` is
    /// already listed; existing ops keep their relative order.
    fn insert_xform_op(&self, path: &SdfPath, op: &str) -> anyhow::Result<()> {
        use anyhow::anyhow;
        let prim = self.stage.prim(path.clone()).expect("validated USD path");
        let existing: Vec<String> = match prim
            .attribute("xformOpOrder")
            .get::<openusd::sdf::Value>()
            .map_err(|e| anyhow!("read xformOpOrder at {path}: {e}"))?
        {
            Some(openusd::sdf::Value::TokenVec(v)) => v.into_iter().map(Into::into).collect(),
            Some(openusd::sdf::Value::StringVec(v)) => v,
            Some(openusd::sdf::Value::TokenListOp(l)) => {
                l.flatten().into_iter().map(Into::into).collect()
            }
            Some(openusd::sdf::Value::StringListOp(l)) => l.flatten(),
            _ => Vec::new(),
        };
        if existing.iter().any(|t| t == op) {
            return Ok(());
        }
        let mut updated = existing;
        lunco_usd_data::units::insert_xform_channel(&mut updated, op);
        prim.create_attribute("xformOpOrder", "token[]")
            .map_err(|e| anyhow!("author xformOpOrder at {path}: {e}"))?
            .set_variability(openusd::sdf::Variability::Uniform)
            .map_err(|e| anyhow!("set xformOpOrder variability at {path}: {e}"))?
            .set_custom(false)
            .map_err(|e| anyhow!("set xformOpOrder custom at {path}: {e}"))?
            .set(openusd::sdf::Value::token_vec(updated))
            .map_err(|e| anyhow!("set xformOpOrder at {path}: {e}"))?;
        Ok(())
    }

    /// Define a prim of `type_name` at `path` (current native edit target) — fires the sink
    /// so the projection bridge spawns it. For a referenced spawn, follow with
    /// [`author_reference`](Self::author_reference).
    pub(crate) fn author_prim(
        &self,
        path: &SdfPath,
        type_name: Option<&str>,
    ) -> anyhow::Result<()> {
        use anyhow::anyhow;
        let prim = self
            .stage
            .define_prim(path.clone())
            .map_err(|e| anyhow!("define_prim {path}: {e}"))?;
        if let Some(t) = type_name {
            prim.set_type_name(t)
                .map_err(|e| anyhow!("set_type_name {path}: {e}"))?;
        }
        Ok(())
    }

    /// Remove the prim at `path` from the current native edit target — fires the sink so the
    /// projection bridge despawns its subtree.
    pub(crate) fn remove_prim_at(&self, path: &SdfPath) -> anyhow::Result<bool> {
        use anyhow::anyhow;
        self.stage
            .remove_prim(path.clone())
            .map_err(|e| anyhow!("remove_prim {path}: {e}"))
    }

    /// Inject a spawned asset's layer closure (`id → bytes`, keyed by the same
    /// canonical id [`StageRecipe`] uses) into the live resolver, so a
    /// subsequently [`author_reference`](StageProjector::author_reference)d arc to any of
    /// those ids composes on this stage. Returns `false` if this stage has no
    /// injectable resolver (built via [`from_stage`](Self::from_stage) over a
    /// foreign resolver). Merges — existing ids keep their bytes.
    pub fn add_layer_bytes(&mut self, extra: HashMap<String, StageLayerBytes>) -> bool {
        match self.add_layer_bytes_from(&extra) {
            Some(changed) => {
                if changed {
                    self.reference_recipes.clear();
                }
                true
            }
            None => false,
        }
    }

    /// Merge a referenced asset's immutable closure once for each admitted
    /// recipe revision. Warm instances of the same loaded asset skip both the
    /// byte-map clone and the per-layer equality scan. A reloaded recipe has a
    /// different identity and replaces changed layer bytes before composition.
    pub fn add_layer_recipe(&mut self, recipe: &Arc<StageRecipe>) -> bool {
        if self
            .reference_recipes
            .get(&recipe.root_id)
            .and_then(|known| known.recipe.upgrade())
            .is_some_and(|known| Arc::ptr_eq(&known, recipe))
        {
            return self.resolver_bytes.is_some();
        }
        if self.add_layer_bytes_from(&recipe.bytes).is_none() {
            return false;
        }
        self.reference_recipes.insert(
            recipe.root_id.clone(),
            ReferenceRecipe {
                recipe: Arc::downgrade(recipe),
            },
        );
        true
    }

    /// Copy selected authored specs and fields from `source` into one existing
    /// resolver layer in one USD transaction. The stage recomposes only the
    /// affected composition paths and the normal sink reconciles those paths
    /// into ECS; unrelated live prims keep their entity identities.
    ///
    /// This is the live propagation door for a changed dependency layer. The
    /// source document remains authoritative for durable edits; this method
    /// updates only the composed stage's cached authored layer.
    pub fn patch_layer(
        &self,
        layer_identifier: &str,
        source: &openusd::sdf::Data,
        spec_paths: &[SdfPath],
        fields: &[(SdfPath, String)],
    ) -> anyhow::Result<bool> {
        use openusd::sdf::AbstractData;

        self.stage
            .batch_edit(&[layer_identifier], |edits| {
                for path in spec_paths {
                    if source.spec_type(path).is_some() {
                        openusd::sdf::copy_spec(source, path, edits[0].data_mut(), path)?;
                    } else {
                        edits[0].remove_spec(path)?;
                    }
                }

                for (path, field) in fields {
                    if source.spec_type(path).is_none() {
                        continue;
                    }
                    match source.spec(path).and_then(|spec| spec.get(field)) {
                        Some(value) => edits[0].data_mut().set_field(path, field, value.clone()),
                        None => edits[0].data_mut().erase_field(path, field),
                    }
                }
                Ok(())
            })
            .map_err(Into::into)
    }

    fn add_layer_bytes_from(&self, extra: &HashMap<String, StageLayerBytes>) -> Option<bool> {
        match &self.resolver_bytes {
            Some(shared) => {
                let mut bytes = shared.borrow_mut();
                let mut changed = false;
                for (id, layer) in extra {
                    if bytes.get(id) != Some(layer) {
                        bytes.insert(id.clone(), layer.clone());
                        changed = true;
                    }
                }
                if changed {
                    self.resolver_revision.set(
                        self.resolver_revision
                            .get()
                            .checked_add(1)
                            .expect("canonical stage resolver revision exhausted"),
                    );
                }
                Some(changed)
            }
            None => None,
        }
    }

    /// Identity of this resolver and its current byte-closure revision.
    /// Rebuilt stages receive a new identity even when their revision starts
    /// at zero, so consumers cannot mistake a replacement closure for a cache hit.
    pub fn layer_bytes_revision(&self) -> (u64, u64) {
        (self.resolver_identity, self.resolver_revision.get())
    }

    /// Whether the live resolver already holds bytes for layer `id` — so a
    /// referenced spawn can skip the async fetch when its asset closure is
    /// already loaded (e.g. spawning a second rover of an already-referenced
    /// asset).
    pub fn has_layer_bytes(&self, id: &str) -> bool {
        self.resolver_bytes
            .as_ref()
            .map(|shared| shared.borrow().contains_key(id))
            .unwrap_or(false)
    }

    /// Record a live reference whose layer is absent. OpenUSD leaves that arc
    /// unresolved; the miss stays reported until bytes for the layer arrive.
    pub fn record_missing_dependency(
        &mut self,
        diagnostic: lunco_usd_compose::recipe::StageDependencyDiagnostic,
    ) {
        if !self.dependency_diagnostics.contains(&diagnostic) {
            self.dependency_diagnostics.push(diagnostic);
        }
    }

    /// Composition dependencies of this live stage that have no layer bytes.
    pub fn missing_dependencies(
        &self,
    ) -> impl Iterator<Item = &lunco_usd_compose::recipe::StageDependencyDiagnostic> {
        self.dependency_diagnostics
            .iter()
            .filter(|diagnostic| !self.has_layer_bytes(&diagnostic.dependency))
    }

    /// Admitted layer ids for the same Twin-relative file as `id` under a
    /// different Twin authority. A reference spelled with a Twin name instead
    /// of the layer's own mount composes as a different layer than the one its
    /// load admitted; naming the admitted id explains that mismatch.
    pub fn layer_ids_under_other_authority(&self, id: &str) -> Vec<String> {
        let relative = |layer: &str| {
            lunco_assets_core::parse_twin_uri(layer).map(|(_, relative)| relative.to_owned())
        };
        let Some(wanted) = relative(id) else {
            return Vec::new();
        };
        self.resolver_bytes
            .as_ref()
            .map(|shared| {
                shared
                    .borrow()
                    .keys()
                    .filter(|key| {
                        key.as_str() != id && relative(key).as_deref() == Some(wanted.as_str())
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Capture the admitted source buffers and native root/session identities.
    /// Live edits are captured separately by [`Self::recipe_snapshot`]. A stage
    /// without an owned resolver closure cannot provide a replayable recipe.
    pub fn admitted_recipe(&self) -> anyhow::Result<StageRecipe> {
        let shared = self.resolver_bytes.as_ref().ok_or_else(|| {
            anyhow::anyhow!("canonical stage has no admitted resolver byte closure")
        })?;
        let bytes = shared.borrow().clone();
        let root_id = self.stage.root_layer().identifier().to_owned();
        anyhow::ensure!(
            bytes.contains_key(&root_id),
            "admitted root layer is missing: {root_id}"
        );
        let session_layer = self
            .stage
            .session_layer()
            .map(|layer| layer.identifier().to_owned());
        if let Some(identifier) = &session_layer {
            anyhow::ensure!(
                bytes.contains_key(identifier),
                "admitted session layer is missing: {identifier}"
            );
        }
        let dependency_diagnostics = self
            .dependency_diagnostics
            .iter()
            .filter(|diagnostic| !bytes.contains_key(&diagnostic.dependency))
            .cloned()
            .collect();
        Ok(StageRecipe {
            root_id,
            session_layer,
            bytes,
            dependency_diagnostics,
        })
    }

    /// Capture current authored opinions without merging layers or encoding on
    /// the live thread. The worker selects each changed layer's native codec;
    /// unedited and not-yet-opened dependencies retain their admitted bytes.
    pub fn recipe_snapshot(&self) -> anyhow::Result<CanonicalStageRecipeSnapshot> {
        let recipe = self.admitted_recipe()?;
        let mut authored_layers = Vec::new();
        let mut identifiers = self.stage.layer_identifiers();
        identifiers.sort();
        let modified = self
            .modified_layers
            .lock()
            .map_err(|_| anyhow::anyhow!("canonical modified-layer lock poisoned"))?
            .clone();
        for identifier in identifiers {
            if modified.contains(&identifier) || !recipe.bytes.contains_key(&identifier) {
                let layer = self.stage.layer(&identifier).ok_or_else(|| {
                    anyhow::anyhow!("loaded native layer is missing: {identifier}")
                })?;
                authored_layers
                    .push((identifier, openusd::sdf::Data::from_abstract(layer.data())?));
            }
        }
        Ok(CanonicalStageRecipeSnapshot {
            recipe,
            authored_layers,
        })
    }

    /// The canonical layer id an `asset_path` reference resolves to on *this*
    /// stage — `asset_path` anchored against the scene (root) layer, exactly as
    /// PCP will canonicalize the authored `references` arc. This is the key to
    /// load the asset closure under (`AssetServer::load` / [`add_layer_bytes`])
    /// so the injected bytes match what PCP demands.
    pub fn canonical_reference_id(&self, asset_path: &str) -> anyhow::Result<String> {
        let anchor = openusd::ar::ResolvedPath::new(&self.scene_layer);
        lunco_usd_compose::canonicalize_at(asset_path, Some(&anchor))
    }

    fn reference_for_loaded_asset(
        &self,
        asset_path: &str,
    ) -> anyhow::Result<openusd::sdf::Reference> {
        use anyhow::anyhow;
        let reference_id = self.canonical_reference_id(asset_path)?;
        let source = self
            .resolver_bytes
            .as_ref()
            .and_then(|shared| shared.borrow().get(&reference_id).cloned())
            .ok_or_else(|| anyhow!("reference source `{asset_path}` is not loaded"))?;
        let layer = openusd::sdf::Layer::from_bytes(&reference_id, source.asset_buffer())?;
        let root = SdfPath::abs_root();
        let default_prim = layer
            .data()
            .try_field(&root, openusd::sdf::FieldKey::DefaultPrim.as_str())?
            .ok_or_else(|| anyhow!("reference source `{asset_path}` has no defaultPrim"))?;
        let path = openusd::sdf::default_prim_path(default_prim.as_str().ok_or_else(|| {
            anyhow!("reference source `{asset_path}` has an invalid defaultPrim")
        })?)
        .ok_or_else(|| anyhow!("reference source `{asset_path}` has an invalid defaultPrim"))?;
        Ok(openusd::sdf::Reference {
            asset_path: asset_path.to_string(),
            prim_path: path,
            ..Default::default()
        })
    }

    /// Define a referenced runtime instance in one atomic native-target edit.
    ///
    /// The prim definition and reference must become visible to the live
    /// projection together. Separate authoring commits briefly expose a
    /// typeless instance root; its one-shot Avian observer can then mark the
    /// entity processed before the referenced root schemas arrive.
    pub(crate) fn author_referenced_prim(
        &self,
        path: &SdfPath,
        type_name: Option<&str>,
        asset_path: &str,
        reference_prim_path: Option<&str>,
    ) -> anyhow::Result<()> {
        use anyhow::anyhow;
        let explicit_target = reference_prim_path.is_some();
        // An absent layer admitted by the composition policy keeps its authored
        // arc; OpenUSD leaves it unresolved, as it does at scene load.
        let absent = !asset_path.is_empty() && {
            let id = self.canonical_reference_id(asset_path)?;
            !self.has_layer_bytes(&id)
                && self
                    .missing_dependencies()
                    .any(|missing| missing.dependency == id)
        };
        let reference = if let Some(target) = reference_prim_path {
            if !asset_path.is_empty()
                && !absent
                && !self.has_layer_bytes(&self.canonical_reference_id(asset_path)?)
            {
                return Err(anyhow!("reference source `{asset_path}` is not loaded"));
            }
            openusd::sdf::Reference {
                asset_path: asset_path.to_owned(),
                prim_path: SdfPath::new(target)
                    .map_err(|e| anyhow!("invalid referenced prim path `{target}`: {e}"))?,
                ..Default::default()
            }
        } else if asset_path.is_empty() {
            return Err(anyhow!(
                "an internal reference requires an explicit prim target"
            ));
        } else if absent {
            openusd::sdf::Reference {
                asset_path: asset_path.to_owned(),
                ..Default::default()
            }
        } else {
            self.reference_for_loaded_asset(asset_path)?
        };
        let references = if explicit_target {
            openusd::sdf::ReferenceListOp::prepended([reference])
        } else {
            openusd::sdf::ReferenceListOp::explicit([reference])
        };
        self.stage
            .batch_edit(&[self.stage.edit_target().layer_identifier()], |edits| {
                let edit = &mut edits[0];
                let mut prim = openusd::sdf::PrimSpec::new(
                    edit.data_mut(),
                    path.clone(),
                    openusd::sdf::Specifier::Def,
                    type_name.unwrap_or_default(),
                )?;
                prim.set(
                    openusd::sdf::FieldKey::References.as_str(),
                    openusd::sdf::Value::ReferenceListOp(references.clone()),
                );
                Ok(())
            })
            .map_err(|e| anyhow!("author referenced prim {path}: {e}"))?;
        Ok(())
    }

    /// Author a reference to a source asset at `path` (current native edit target),
    /// turning it into a **referenced spawn**. `reference_prim_path` selects an
    /// explicit source prim when supplied; otherwise the source asset's
    /// `defaultPrim` is used. The target path is authored explicitly from the
    /// already-injected source layer rather than relying on the empty-path
    /// default-prim sentinel: openusd's live incremental composition otherwise
    /// grafts the child namespace but does not carry the source root's applied
    /// schemas onto the new instance prim.
    /// Fires the change sink so the projection bridge instantiates the composed
    /// subtree. The referenced asset's layer closure must already be resolvable
    /// — inject it first via [`add_layer_bytes`](Self::add_layer_bytes) (or it
    /// was loaded with the scene).
    pub(crate) fn author_reference(&self, path: &SdfPath, asset_path: &str) -> anyhow::Result<()> {
        use anyhow::anyhow;
        let reference = self.reference_for_loaded_asset(asset_path)?;
        // Merge into any existing `references` list-op (`UsdReferences::AddReference`
        // semantics) — an unconditional set would erase prior arcs on the prim.
        self.stage
            .prim(path.clone())
            .expect("validated USD path")
            .update_metadata(openusd::sdf::FieldKey::References.as_str(), |current| {
                let mut op = match current {
                    Some(openusd::sdf::Value::ReferenceListOp(op)) => op,
                    _ => openusd::sdf::ReferenceListOp::default(),
                };
                if !op.iter().any(|r| *r == reference) {
                    let position = if op.is_explicit() {
                        openusd::sdf::ListOpType::Explicit
                    } else {
                        openusd::sdf::ListOpType::Prepended
                    };
                    op.push(position, reference);
                }
                Some(openusd::sdf::Value::ReferenceListOp(op))
            })
            .map_err(|e| anyhow!("author reference @{asset_path}@ at {path}: {e}"))?;
        Ok(())
    }

    /// Author relationship `name` on `prim`, pointing at `targets` — the
    /// live-stage counterpart of the document's `SetRelationship` op.
    ///
    /// Without this, every relationship edit fell to the projector's whole-scene
    /// rebuild path. That is the difference between snapping a part onto an
    /// assembly and respawning every prim in the world: a physics joint authors
    /// `physics:body0` / `physics:body1`, so a component attach is *two*
    /// relationship edits. Set-semantics — `targets` replaces any prior list.
    pub(crate) fn author_relationship(
        &self,
        prim: &SdfPath,
        name: &str,
        targets: &[String],
    ) -> anyhow::Result<()> {
        use anyhow::anyhow;
        let target_paths = targets
            .iter()
            .map(|t| {
                openusd::sdf::Path::new(t)
                    .map_err(|e| anyhow!("relationship {prim}.{name}: bad target `{t}`: {e}"))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        self.stage
            .create_relationship(format!("{}.{}", prim.as_str(), name))
            .map_err(|e| anyhow!("author relationship {prim}.{name}: {e}"))?
            .set_targets(target_paths)
            .map_err(|e| anyhow!("set relationship targets {prim}.{name}: {e}"))?;
        Ok(())
    }

    /// Author attribute `name`'s connection targets (`connectionPaths`) onto the
    /// prim at `prim` — the live-stage counterpart of the document's
    /// `SetConnection` op. Creates the attribute spec if absent (like
    /// [`author_attribute`](Self::author_attribute)) so a wire can be drawn to a
    /// not-yet-materialised port. `sources` replaces any prior list; empty clears.
    ///
    /// The stage sink preserves the native `connectionPaths` field notice so the
    /// live projector can invalidate only the derived wiring cache.
    pub(crate) fn author_connection(
        &self,
        prim: &SdfPath,
        name: &str,
        type_name: &str,
        sources: &[String],
    ) -> anyhow::Result<()> {
        use anyhow::anyhow;
        let source_paths = sources
            .iter()
            .map(|s| {
                openusd::sdf::Path::new(s)
                    .map_err(|e| anyhow!("connection {prim}.{name}: bad source `{s}`: {e}"))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        self.stage
            .create_attribute(format!("{}.{}", prim.as_str(), name), type_name)
            .map_err(|e| anyhow!("author connection {prim}.{name} ({type_name}): {e}"))?
            .set_connections(source_paths)
            .map_err(|e| anyhow!("set connection sources {prim}.{name}: {e}"))?;
        Ok(())
    }

    /// Author an applied-schema list on the live stage. Callers must still decide
    /// whether the schema's ECS consequence can be reconciled incrementally.
    pub(crate) fn author_api_schemas(
        &self,
        prim: &SdfPath,
        schemas: &[String],
    ) -> anyhow::Result<()> {
        self.stage.override_prim(prim.clone()).map_err(|e| {
            anyhow::anyhow!("override prim before authoring apiSchemas at {prim}: {e}")
        })?;
        let tokens: Vec<openusd::tf::Token> = schemas
            .iter()
            .cloned()
            .map(openusd::tf::Token::from)
            .collect();
        self.stage
            .prim(prim.clone())
            .expect("validated USD path")
            .set_metadata(
                openusd::sdf::FieldKey::ApiSchemas.as_str(),
                openusd::sdf::Value::TokenListOp(openusd::sdf::TokenListOp::prepended(tokens)),
            )
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!("author apiSchemas at {prim}: {e}"))
    }

    /// Author standard USD child ordering on the live stage. This changes the
    /// composed order seen by readers while leaving each child's path and
    /// projected ECS identity intact.
    pub(crate) fn author_prim_order(
        &self,
        prim: &SdfPath,
        order: Option<&[String]>,
    ) -> anyhow::Result<()> {
        let prim_spec = self
            .stage
            .override_prim(prim.clone())
            .map_err(|error| anyhow::anyhow!("override prim before ordering {prim}: {error}"))?;
        match order {
            Some(order) => {
                let tokens = order
                    .iter()
                    .cloned()
                    .map(openusd::tf::Token::from)
                    .collect::<Vec<_>>();
                prim_spec
                    .set_metadata(
                        openusd::sdf::FieldKey::PrimOrder.as_str(),
                        openusd::sdf::Value::TokenVec(tokens),
                    )
                    .map(|_| ())
                    .map_err(|error| anyhow::anyhow!("author child order at {prim}: {error}"))
            }
            None => self
                .stage
                .batch_edit(&[self.stage.edit_target().layer_identifier()], |edits| {
                    edits[0]
                        .data_mut()
                        .erase_field(prim, openusd::sdf::FieldKey::PrimOrder.as_str());
                    Ok(())
                })
                .map(|_| ())
                .map_err(|error| anyhow::anyhow!("clear child order at {prim}: {error}")),
        }
    }

    /// Author the USD `kind` metadata on the live stage.  Kind is identity
    /// metadata, not composition, so it can be replayed without rebuilding the
    /// entire scene.  Passing `None` clears the local opinion and reveals the
    /// weaker composed value.
    pub(crate) fn author_kind(&self, prim: &SdfPath, kind: Option<&str>) -> anyhow::Result<()> {
        use anyhow::anyhow;
        self.stage
            .override_prim(prim.clone())
            .map_err(|e| anyhow!("override prim before authoring kind at {prim}: {e}"))?;
        let prim_spec = self.stage.prim(prim.clone()).expect("validated USD path");
        match kind {
            Some(kind) => prim_spec
                .set_kind(kind)
                .map(|_| ())
                .map_err(|e| anyhow!("author kind `{kind}` at {prim}: {e}")),
            None => self
                .stage
                .batch_edit(&[self.stage.edit_target().layer_identifier()], |edits| {
                    edits[0]
                        .data_mut()
                        .erase_field(prim, openusd::sdf::FieldKey::Kind.as_str());
                    Ok(())
                })
                .map(|_| ())
                .map_err(|e| anyhow!("clear kind at {prim}: {e}")),
        }
    }

    /// Author `active` onto the prim's spec on the current native edit target. This is the
    /// live-stage counterpart of the document's `SetActive` op. A hide or
    /// reactivation reaches the live world without a whole-scene reload: the
    /// projection bridge applies the sink's structural change to the affected
    /// subtree. Firing the sink lets `project_stage_changes` in `lunco-usd-bevy-runtime`
    /// reconcile ECS.
    ///
    /// The shared structural reconciler observes the active flag and reconciles
    /// entity presence and projection for the affected subtree.
    pub(crate) fn author_active(&self, prim: &SdfPath, active: bool) -> anyhow::Result<()> {
        use anyhow::anyhow;
        // `Prim::set_active` requires a spec to exist on this layer's edit target.
        // Upsert the spec first (idempotent), then set the flag so this works for
        // both locally authored and composed prims.
        self.stage
            .define_prim(prim.clone())
            .map_err(|e| anyhow!("define_prim before author_active at {prim}: {e}"))?;
        self.stage
            .prim(prim.clone())
            .expect("validated USD path")
            .set_active(active)
            .map(|_| ())
            .map_err(|e| anyhow!("author active={active} at {prim}: {e}"))
    }

    /// Clear the local `active` opinion on the live stage, revealing the
    /// weaker composed state without rebuilding unrelated prims.
    pub(crate) fn clear_active(&self, prim: &SdfPath) -> anyhow::Result<()> {
        self.stage
            .prim(prim)?
            .clear_metadata(openusd::sdf::FieldKey::Active.as_str())
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!("clear active at {prim}: {error}"))
    }

    /// Author attribute `name = value` (USD type `type_name`) onto the prim at
    /// `prim` (current native edit target), firing the sink so the projection refreshes the
    /// prim's visual. Creates the attribute if absent, overwrites it otherwise —
    /// the live-stage counterpart of the document's `SetAttribute` op, so a
    /// material / inspector edit reaches the live world without a whole-scene
    /// reload. `value` is a typed [`openusd::sdf::Value`] (read from the composed
    /// document or parsed by the authoring command layer).
    pub fn author_attribute(
        &self,
        prim: &SdfPath,
        name: &str,
        type_name: &str,
        value: openusd::sdf::Value,
    ) -> anyhow::Result<()> {
        use anyhow::anyhow;
        let value = crate::stage_convention(&self.view())
            .map_err(|error| anyhow!("invalid stage convention: {error}"))?
            .stage_xform_value(name, type_name, value);
        self.stage
            .create_attribute(format!("{}.{}", prim.as_str(), name), type_name)
            .map_err(|e| anyhow!("author attribute {prim}.{name} ({type_name}): {e}"))?
            .set(value)
            .map_err(|e| anyhow!("set attribute {prim}.{name}: {e}"))?;
        Ok(())
    }

    /// Discover native assets and update composed type membership in the same
    /// walk of the changed namespaces. Unrelated namespaces keep their facts.
    pub fn discover_changed_assets(
        &mut self,
        changes: &[RawStageChange],
    ) -> anyhow::Result<BTreeSet<lunco_assets_core::asset_path::AssetReference>> {
        let facts = crate::native_paths::changed_native_facts(&self.view(), changes)?;
        let delta = &mut self.type_changes;
        for root in facts.roots {
            if !root
                .ancestors()
                .any(|p| delta.replaced.contains(p.as_str()))
            {
                ComposedTypeChanges::remove_subtree(&mut delta.replaced, &root);
                delta.replaced.insert(root.to_string());
            }
            ComposedTypeChanges::remove_subtree(&mut delta.changed_prims, &root);
            for paths in delta.by_type.values_mut() {
                ComposedTypeChanges::remove_subtree(paths, &root);
            }
        }
        for path in facts.changed_prims {
            if !path
                .ancestors()
                .any(|p| delta.replaced.contains(p.as_str()))
            {
                delta.changed_prims.insert(path.to_string());
            }
            for paths in delta.by_type.values_mut() {
                paths.remove(path.as_str());
            }
        }
        for (kind, paths) in facts.types {
            delta.by_type.entry(kind).or_default().extend(paths);
        }
        delta.by_type.retain(|_, paths| !paths.is_empty());
        delta.pending = false;
        Ok(facts.references)
    }

    /// Drain and clear the change inbox, bumping `generation` if anything landed.
    pub fn drain_changes(&mut self) -> Vec<RawStageChange> {
        let drained = self
            .inbox
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();
        if !drained.is_empty() {
            self.type_changes.pending |= drained.iter().any(RawStageChange::may_change_prim_types);
            if !self.replacement_notice_pending {
                self.generation += 1;
            }
            self.replacement_notice_pending = false;
        }
        drained
    }
}

/// The twin-projection **op-replay door** onto a [`CanonicalStage`], obtained
/// via [`CanonicalStage::projector`].
///
/// Contract ("author once, replay everywhere"): every mutation of the document
/// flows through `ApplyUsdOp`; `lunco-usd-bevy-runtime`'s twin-projection replayer then
/// mirrors the already-applied op onto the live stage through *this* wrapper —
/// and through nothing else. The surface below is exactly the set of ops the
/// replayer mirrors incrementally (everything else takes the rebuild path).
/// Do not reach for this to author new edits: that bypasses the document,
/// undo, and persistence.
pub struct StageProjector<'a>(&'a CanonicalStage);

impl StageProjector<'_> {
    /// Propagate selected source-layer specs and fields into the canonical
    /// stage without replacing the stage or its ECS projection.
    pub fn patch_layer(
        &self,
        layer_identifier: &str,
        source: &openusd::sdf::Data,
        spec_paths: &[SdfPath],
        fields: &[(SdfPath, String)],
    ) -> anyhow::Result<bool> {
        self.0
            .patch_layer(layer_identifier, source, spec_paths, fields)
    }

    /// Replay a `SetTranslate` op — see [`CanonicalStage::author_translate`].
    pub fn author_translate(&self, path: &SdfPath, value: [f64; 3]) -> anyhow::Result<()> {
        self.0.author_translate(path, value)
    }

    /// Replay a `SetRotate` op — see [`CanonicalStage::author_rotate`].
    pub fn author_rotate(&self, path: &SdfPath, value: [f64; 3]) -> anyhow::Result<()> {
        self.0.author_rotate(path, value)
    }

    /// Replay a `SetScale` op — see [`CanonicalStage::author_scale`].
    pub fn author_scale(&self, path: &SdfPath, value: [f64; 3]) -> anyhow::Result<()> {
        self.0.author_scale(path, value)
    }

    /// Replay an attribute or relationship removal history operation.
    pub fn reconcile_document_property(
        &self,
        path: &SdfPath,
        name: &str,
        source: &openusd::sdf::Data,
    ) -> anyhow::Result<()> {
        self.0.reconcile_document_property(path, name, source)
    }

    /// Replay a `RestorePrim` history operation.
    pub fn restore_prim_subtree(
        &self,
        path: &SdfPath,
        snapshot_usda: &str,
        sibling_order: &[String],
    ) -> anyhow::Result<()> {
        self.0
            .restore_prim_subtree(path, snapshot_usda, sibling_order)
    }

    /// Replay a `DefinePrim` op — see [`CanonicalStage::author_prim`].
    pub fn author_prim(&self, path: &SdfPath, type_name: Option<&str>) -> anyhow::Result<()> {
        self.0.author_prim(path, type_name)
    }

    /// Replay an atomic referenced runtime spawn — define the instance root and
    /// author its source reference together, optionally targeting an explicit
    /// source prim instead of `defaultPrim`.
    pub fn author_referenced_prim(
        &self,
        path: &SdfPath,
        type_name: Option<&str>,
        asset_path: &str,
        reference_prim_path: Option<&str>,
    ) -> anyhow::Result<()> {
        self.0
            .author_referenced_prim(path, type_name, asset_path, reference_prim_path)
    }

    /// Replay a `RemovePrim` op — see [`CanonicalStage::remove_prim_at`].
    pub fn remove_prim_at(&self, path: &SdfPath) -> anyhow::Result<bool> {
        self.0.remove_prim_at(path)
    }

    /// Replay an `AddReference` op — see [`CanonicalStage::author_reference`].
    pub fn author_reference(&self, path: &SdfPath, asset_path: &str) -> anyhow::Result<()> {
        self.0.author_reference(path, asset_path)
    }

    /// Replay a `SetRelationship` op — see [`CanonicalStage::author_relationship`].
    pub fn author_relationship(
        &self,
        prim: &SdfPath,
        name: &str,
        targets: &[String],
    ) -> anyhow::Result<()> {
        self.0.author_relationship(prim, name, targets)
    }

    /// Replay a `SetConnection` op — see [`CanonicalStage::author_connection`].
    pub fn author_connection(
        &self,
        prim: &SdfPath,
        name: &str,
        type_name: &str,
        sources: &[String],
    ) -> anyhow::Result<()> {
        self.0.author_connection(prim, name, type_name, sources)
    }

    /// Replay a `SetApiSchemas` op. The runtime classifies metadata-only lists
    /// as refresh-free and refreshes only the affected subtree for physical
    /// schemas.
    pub fn author_api_schemas(&self, prim: &SdfPath, schemas: &[String]) -> anyhow::Result<()> {
        self.0.author_api_schemas(prim, schemas)
    }

    /// Replay a `SetPrimOrder` op on the live stage.
    pub fn author_prim_order(
        &self,
        prim: &SdfPath,
        order: Option<&[String]>,
    ) -> anyhow::Result<()> {
        self.0.author_prim_order(prim, order)
    }

    /// Replay a `SetPrimKind` op on the live stage.
    pub fn author_kind(&self, prim: &SdfPath, kind: Option<&str>) -> anyhow::Result<()> {
        self.0.author_kind(prim, kind)
    }

    /// Replay a `SetActive` op — see [`CanonicalStage::author_active`]. Callers
    /// classify whether the prim's ECS consequence (entity presence / physics
    /// component set) can be reconciled through the shared structural path.
    pub fn author_active(&self, prim: &SdfPath, active: bool) -> anyhow::Result<()> {
        self.0.author_active(prim, active)
    }

    /// Replay a `ClearActive` history op.
    pub fn clear_active(&self, prim: &SdfPath) -> anyhow::Result<()> {
        self.0.clear_active(prim)
    }

    /// Replay a `SetAttribute` op — see [`CanonicalStage::author_attribute`].
    pub fn author_attribute(
        &self,
        prim: &SdfPath,
        name: &str,
        type_name: &str,
        value: openusd::sdf::Value,
    ) -> anyhow::Result<()> {
        self.0.author_attribute(prim, name, type_name, value)
    }
}

/// The set of live canonical stages, keyed by the `UsdStageAsset` they were
/// built from — the runtime home of the Ph0′ canonical document. `NonSend`
/// (each `CanonicalStage` holds an `Rc`-backed `Stage`). Parallels
/// `Assets<UsdStageAsset>`: a consumer that has an entity's
/// `UsdPrimPath.stage_handle` can look up the matching live stage here.
#[derive(Default)]
pub struct CanonicalStages {
    by_asset: HashMap<bevy::asset::AssetId<crate::UsdStageAsset>, CanonicalStage>,
}

impl CanonicalStages {
    /// Capture the admitted source context for this stage lifetime. Before the
    /// live stage opens, its prepared asset owns that context. Once open, the
    /// canonical resolver owns every additional admitted dependency.
    pub fn admitted_recipe_for(
        &self,
        id: bevy::asset::AssetId<UsdStageAsset>,
        assets: &bevy::asset::Assets<UsdStageAsset>,
    ) -> anyhow::Result<StageRecipe> {
        self.recipe_snapshot_for(id, assets)?.into_recipe()
    }

    /// Capture native inputs without encoding edited layers on the caller thread.
    pub fn recipe_snapshot_for(
        &self,
        id: bevy::asset::AssetId<UsdStageAsset>,
        assets: &bevy::asset::Assets<UsdStageAsset>,
    ) -> anyhow::Result<CanonicalStageRecipeSnapshot> {
        if let Some(stage) = self.get(id) {
            return stage.recipe_snapshot();
        }
        let asset = assets
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("USD stage source asset is unavailable: {id:?}"))?;
        let recipe = asset.recipe.as_deref().ok_or_else(|| {
            anyhow::anyhow!("USD stage source has no admitted resolver recipe: {id:?}")
        })?;
        Ok(CanonicalStageRecipeSnapshot {
            recipe: recipe.clone(),
            authored_layers: Vec::new(),
        })
    }

    /// The live canonical stage built from `asset`, if any.
    pub fn get(
        &self,
        asset: bevy::asset::AssetId<crate::UsdStageAsset>,
    ) -> Option<&CanonicalStage> {
        self.by_asset.get(&asset)
    }

    pub fn get_mut(
        &mut self,
        asset: bevy::asset::AssetId<crate::UsdStageAsset>,
    ) -> Option<&mut CanonicalStage> {
        self.by_asset.get_mut(&asset)
    }

    /// Retire the live stage when its scene is replaced. The next stage is
    /// built from the replacement asset's prepared source and has a new lease.
    pub fn retire(&mut self, asset: bevy::asset::AssetId<crate::UsdStageAsset>) {
        self.by_asset.remove(&asset);
    }

    /// Admit a worker projection plan after a validated live dependency patch.
    /// A projection binding alone does not prove equality of native view opinions.
    pub fn admit_projection_snapshot(
        &mut self,
        asset: bevy::asset::AssetId<crate::UsdStageAsset>,
        plan: Arc<crate::UsdStageProjectionPlan>,
    ) -> bool {
        let Some(stage) = self.get_mut(asset) else {
            return false;
        };
        stage.bind_prepared_snapshot(plan, false);
        true
    }

    /// Whether the worker plan is admitted for the current projection generation.
    pub fn projection_plan_is_current(
        &self,
        asset: bevy::asset::AssetId<crate::UsdStageAsset>,
        plan: &Arc<crate::UsdStageProjectionPlan>,
    ) -> bool {
        self.get(asset).is_some_and(|stage| {
            stage.prepared_plan.as_ref().is_some_and(|snapshot| {
                snapshot.generation == stage.generation && Arc::ptr_eq(&snapshot.plan, plan)
            })
        })
    }

    /// Whether the prepared type index and its native namespace deltas cover
    /// the current composition, including changes awaiting the next sink drain.
    pub fn type_paths_ready(&self, id: bevy::asset::AssetId<UsdStageAsset>) -> bool {
        self.get(id).is_none_or(|stage| {
            !stage.type_changes.pending
                && stage
                    .inbox
                    .lock()
                    .expect("canonical change inbox lock poisoned")
                    .iter()
                    .all(|change| !change.may_change_prim_types())
        })
    }

    /// Active composed prims of one exact type under the given mount, in stable path order. The
    /// immutable asset supplies untouched namespaces; native resyncs supply
    /// replacements, including prims with invalid authored field values.
    pub fn paths_of_type(
        &self,
        id: bevy::asset::AssetId<UsdStageAsset>,
        asset: &UsdStageAsset,
        namespace: &str,
        kind: &str,
    ) -> Result<Vec<SdfPath>, String> {
        let namespace = SdfPath::new(namespace).map_err(|error| error.to_string())?;
        let live = self.get(id);
        if !self.type_paths_ready(id) {
            return Err("USD namespace changes are awaiting projection".into());
        }
        let delta = live.map(|stage| &stage.type_changes);
        let plan = live
            .and_then(|s| s.prepared_plan.as_ref().map(|snapshot| &snapshot.plan))
            .unwrap_or(&asset.projection_plan);
        let mut paths = BTreeSet::new();
        for prim in plan.prims_of_type(kind) {
            let path = SdfPath::new(&prim.path).map_err(|e| e.to_string())?;
            if path.has_prefix(&namespace)
                && delta.is_none_or(|d| {
                    !d.changed_prims.contains(path.as_str())
                        && !path.ancestors().any(|p| d.replaced.contains(p.as_str()))
                })
            {
                paths.insert(path);
            }
        }
        if let Some(additions) = delta.and_then(|d| d.by_type.get(kind)) {
            for path in additions {
                let path = SdfPath::new(path).map_err(|e| e.to_string())?;
                if path.has_prefix(&namespace) {
                    paths.insert(path);
                }
            }
        }
        Ok(paths.into_iter().collect())
    }

    /// Native admission data from the same generation selected by `reader_for`.
    pub fn native_asset_paths_for<'a>(
        &'a self,
        asset: bevy::asset::AssetId<UsdStageAsset>,
        stage_asset: &'a UsdStageAsset,
    ) -> Option<&'a lunco_assets_core::asset_path::PreparedAssetPaths> {
        if let Some(stage) = self.get(asset)
            && stage.generation() > 0
        {
            return stage.native_asset_paths();
        }
        UsdRead::native_asset_paths(stage_asset.projection_plan.as_ref())
    }

    /// Select the one composed read surface for an asset generation.
    ///
    /// A stage at generation zero is still the unedited load transaction, so the
    /// worker-produced plan remains authoritative even when a live stage happens
    /// to have been opened for another reason. A later generation is authored
    /// state and must be read from the live canonical stage. The method never
    /// opens a stage; callers that need one for authoring use [`Self::get_or_build`]
    /// explicitly.
    pub fn reader_for<'a>(
        &'a self,
        asset: bevy::asset::AssetId<UsdStageAsset>,
        stage_asset: &'a UsdStageAsset,
    ) -> (UsdReadSource<'a>, u64) {
        if let Some(stage) = self.get(asset) {
            if stage.generation() > 0 {
                return (UsdReadSource::Live(stage.view()), stage.generation());
            }
        }
        (
            UsdReadSource::Prepared(stage_asset.projection_plan.as_ref()),
            0,
        )
    }

    /// Select the composed read surface for an explicit query. A metadata-only
    /// request may reuse an exact immutable snapshot; the native mutation epoch
    /// invalidates it even before composed projection notices drain. Consumers requiring native
    /// stage handles request the live view.
    pub fn reader_for_composed_query<'a>(
        &'a self,
        asset: bevy::asset::AssetId<UsdStageAsset>,
        stage_asset: &'a UsdStageAsset,
        requirement: ComposedReadRequirement,
    ) -> (UsdReadSource<'a>, u64) {
        if let Some(stage) = self.get(asset) {
            // Only the exact bound plan and native composition lease can
            // answer a live query without reading the canonical stage.
            if requirement == ComposedReadRequirement::Metadata
                && stage.prepared_plan.as_ref().is_some_and(|snapshot| {
                    Arc::ptr_eq(&snapshot.plan, &stage_asset.projection_plan)
                        && snapshot.composed_epoch == Some(stage.composed_read_epoch())
                })
            {
                return (
                    UsdReadSource::Prepared(stage_asset.projection_plan.as_ref()),
                    stage.generation(),
                );
            }
            return (UsdReadSource::Live(stage.view()), stage.generation());
        }
        (
            UsdReadSource::Prepared(stage_asset.projection_plan.as_ref()),
            0,
        )
    }

    /// Return the current projection generation without opening a live stage.
    /// A prepared asset is generation zero until the first authored change is
    /// committed to its canonical stage.
    pub fn generation_for(&self, asset: bevy::asset::AssetId<UsdStageAsset>) -> u64 {
        self.get(asset).map_or(0, CanonicalStage::generation)
    }

    pub fn len(&self) -> usize {
        self.by_asset.len()
    }

    /// Iterate every live stage keyed by its asset id — the door a whole-stage
    /// projector (e.g. the policy projector, which reads composed `LunCoPolicy`
    /// prims across all live scenes) uses to walk the composed stages.
    pub fn iter(
        &self,
    ) -> impl Iterator<Item = (bevy::asset::AssetId<crate::UsdStageAsset>, &CanonicalStage)> {
        self.by_asset.iter().map(|(id, cs)| (*id, cs))
    }

    /// Insert (or replace) the live stage for `asset` — the door the live-doc
    /// projection uses to publish a `CanonicalStage` it built from a document's
    /// native authored stack, so the extractors read the live stage in-app and the
    /// change sink is installed. Replacing drops the previous stage (and its
    /// sink) for that asset.
    pub fn insert(
        &mut self,
        asset: bevy::asset::AssetId<crate::UsdStageAsset>,
        stage: CanonicalStage,
    ) {
        self.by_asset.insert(asset, stage);
    }

    /// Drain the change-sink inbox of **every** live stage, returning the
    /// committed changes per asset (empty stages omitted). The Step-1 projection
    /// bridge calls this each tick, then reconciles ECS off each stage's live
    /// [`view`](CanonicalStage::view) — the read counterpart to authoring onto
    /// the stage. Draining bumps each affected stage's `generation`.
    pub fn drain_all_changes(
        &mut self,
    ) -> Vec<(
        bevy::asset::AssetId<crate::UsdStageAsset>,
        Vec<RawStageChange>,
    )> {
        self.by_asset
            .iter_mut()
            .filter_map(|(id, cs)| {
                let changes = cs.drain_changes();
                (!changes.is_empty()).then_some((*id, changes))
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.by_asset.is_empty()
    }

    /// Replace the live stage after a coarse document edit. The new stage has
    /// an empty change sink, but is already authored state: advance the existing
    /// generation so every reader selects it instead of the initial asset plan.
    /// A failed build leaves the previous stage and generation unchanged.
    pub fn rebuild(
        &mut self,
        asset: bevy::asset::AssetId<crate::UsdStageAsset>,
        recipe: &lunco_usd_compose::recipe::StageRecipe,
    ) -> bool {
        match CanonicalStage::from_recipe(recipe) {
            Ok(stage) => {
                self.replace_rebuilt(asset, stage, None);
                true
            }
            Err(e) => {
                bevy::log::warn!("[canonical] rebuild from recipe failed for {asset:?}: {e}");
                false
            }
        }
    }

    /// Commit a canonical stage that was built and validated before any
    /// stage-owned ECS state was retired. This keeps the replacement boundary
    /// infallible after owners prepare for the reset.
    pub fn replace_rebuilt(
        &mut self,
        asset: bevy::asset::AssetId<crate::UsdStageAsset>,
        mut replacement: CanonicalStage,
        exact_plan: Option<Arc<crate::UsdStageProjectionPlan>>,
    ) {
        replacement.generation = self.get(asset).map_or(1, |stage| stage.generation + 1);
        replacement.replacements = self.get(asset).map_or(1, |stage| stage.replacements + 1);
        replacement.native_paths_pending = true;
        replacement.replacement_notice_pending = true;
        if let Some(plan) = exact_plan {
            replacement.bind_prepared_snapshot(plan, true);
        }
        replacement
            .inbox
            .lock()
            .expect("canonical change inbox lock poisoned")
            .push(RawStageChange {
                resynced: vec![SdfPath::abs_root()],

                layer: replacement.scene_layer.clone(),
                ..Default::default()
            });
        self.by_asset.insert(asset, replacement);
    }

    /// Ensure the live canonical stage for `asset` exists and return it. This is
    /// the explicit stage-owner entry point for runtime entities created before
    /// the asset event is published; all callers share the resulting stage.
    /// Initial visual and domain projection still read the asset's prepared
    /// plan, so this method never supplies a second initial-read path.
    pub fn get_or_build(
        &mut self,
        asset: bevy::asset::AssetId<crate::UsdStageAsset>,
        stage_asset: &UsdStageAsset,
    ) -> Option<&CanonicalStage> {
        if let std::collections::hash_map::Entry::Vacant(entry) = self.by_asset.entry(asset) {
            let recipe = stage_asset.recipe.as_ref()?;
            match CanonicalStage::from_recipe(recipe) {
                Ok(mut cs) => {
                    cs.bind_prepared_snapshot(stage_asset.projection_plan.clone(), true);
                    bevy::log::debug!("[canonical] opened live CanonicalStage for {asset:?}");
                    entry.insert(cs);
                }
                Err(e) => {
                    bevy::log::warn!("[canonical] failed to open live stage for {asset:?}: {e}");
                    return None;
                }
            }
        }
        self.by_asset.get(&asset)
    }
}

/// Main-thread system: replace the live [`CanonicalStage`] after an authored
/// asset modification. Initial loading is already represented by the worker
/// [`crate::UsdStageProjectionPlan`], so an `Added` event does not open OpenUSD on the
/// UI thread. `NonSend` is required because the live `Stage` is `!Send`.
pub fn sync_canonical_stages(
    mut events: bevy::prelude::MessageReader<bevy::asset::AssetEvent<crate::UsdStageAsset>>,
    assets: bevy::prelude::Res<bevy::asset::Assets<crate::UsdStageAsset>>,
    mut stages: bevy::prelude::NonSendMut<CanonicalStages>,
) {
    use bevy::asset::AssetEvent;
    for event in events.read() {
        match event {
            AssetEvent::Modified { id } => {
                let Some(asset) = assets.get(*id) else {
                    continue;
                };
                let Some(recipe) = asset.recipe.as_ref() else {
                    continue;
                };
                let prepared_plan_current =
                    stages.projection_plan_is_current(*id, &asset.projection_plan);
                let generation = stages.get(*id).map_or(0, CanonicalStage::generation);
                let _sync_span = bevy::log::info_span!(
                    "usd_canonical_stage_asset_sync",
                    generation,
                    prepared_plan_current
                )
                .entered();
                if prepared_plan_current {
                    continue;
                }
                match CanonicalStage::from_recipe(recipe) {
                    Ok(mut cs) => {
                        cs.bind_prepared_snapshot(asset.projection_plan.clone(), true);
                        bevy::log::info!("[canonical] reopened live CanonicalStage for {id:?}");
                        stages.by_asset.insert(*id, cs);
                    }
                    Err(e) => {
                        bevy::log::warn!("[canonical] failed to reopen live stage for {id:?}: {e}");
                    }
                }
            }
            AssetEvent::Added { .. } => {}
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                stages.by_asset.remove(id);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod recipe_tests {
    //! A `StageRecipe` opens the live canonical stage through the same composed
    //! layer-closure path used by the asset loader.

    use super::*;
    const FIXTURE: &str = "#usda 1.0\n\ndef Xform \"Root\"\n{\n    def Cube \"Box\"\n    {\n        double size = 3\n    }\n}\n";

    #[test]
    fn from_recipe_builds_composed_stage() {
        // Recipe mirrors what `fetch_layer_closure` produces for a ref-less scene:
        // root keyed by the SAME canonical id the resolver uses.
        let recipe = StageRecipe::from_source("scene.usda", FIXTURE);

        let cstage = CanonicalStage::from_recipe(&recipe).expect("from_recipe builds a stage");
        let view = cstage.view();
        let prims: Vec<String> = view.prim_paths().iter().map(|p| p.to_string()).collect();
        assert!(
            prims.iter().any(|p| p == "/Root/Box"),
            "recipe-built stage must contain /Root/Box, got {prims:?}"
        );
        assert_eq!(
            view.value::<f64>(&SdfPath::new("/Root/Box").unwrap(), "size"),
            Some(3.0)
        );
    }

    #[test]
    fn selective_composed_queries_reuse_only_the_exact_composition_lease() {
        let asset =
            UsdStageAsset::from_recipe(StageRecipe::from_source("scene.usda", FIXTURE)).unwrap();
        let id = bevy::asset::AssetId::default();
        let mut stages = CanonicalStages::default();
        let recipe = asset.recipe.as_ref().unwrap();
        stages.get_or_build(id, &asset).unwrap();
        let path = SdfPath::new("/Root/Box").unwrap();
        let root = SdfPath::new("/Root").unwrap();
        let (prepared, _) =
            stages.reader_for_composed_query(id, &asset, ComposedReadRequirement::Metadata);
        let (live, _) =
            stages.reader_for_composed_query(id, &asset, ComposedReadRequirement::Native);
        assert!(matches!(prepared, UsdReadSource::Prepared(_)));
        assert!(matches!(live, UsdReadSource::Live(_)));
        assert_eq!(
            prepared.attr_value(&path, "size"),
            live.attr_value(&path, "size")
        );
        assert_eq!(prepared.children(&root), live.children(&root));
        assert_eq!(
            prepared.attr_value(&path, "visibility"),
            live.attr_value(&path, "visibility")
        );
        let distinct =
            UsdStageAsset::from_recipe(StageRecipe::from_source("scene.usda", FIXTURE)).unwrap();
        assert!(matches!(
            stages
                .reader_for_composed_query(id, &distinct, ComposedReadRequirement::Metadata)
                .0,
            UsdReadSource::Live(_)
        ));
        // A committed edit must retire snapshot eligibility immediately, even
        // while the ECS projection generation has not advanced yet.
        let canonical = stages.get(id).unwrap();
        canonical
            .stage()
            .layer_mut(&recipe.root_id)
            .unwrap()
            .edit(|edit| {
                edit.data_mut().set_field(
                    &SdfPath::new("/Root/Box.size").unwrap(),
                    openusd::sdf::FieldKey::Default.as_str(),
                    openusd::sdf::Value::Double(11.0),
                );
                Ok(())
            })
            .unwrap();
        assert_eq!(canonical.generation(), 0);
        let (current, _) =
            stages.reader_for_composed_query(id, &asset, ComposedReadRequirement::Metadata);
        assert!(matches!(current, UsdReadSource::Live(_)));
        assert_eq!(
            current.attr_value(&path, "size"),
            Some(openusd::sdf::Value::Double(11.0))
        );
        let rebuilt = CanonicalStage::from_recipe(distinct.recipe.as_ref().unwrap()).unwrap();
        stages.replace_rebuilt(id, rebuilt, Some(distinct.projection_plan.clone()));
        assert!(stages.generation_for(id) > 0);
        assert!(matches!(
            stages
                .reader_for_composed_query(id, &distinct, ComposedReadRequirement::Metadata)
                .0,
            UsdReadSource::Prepared(_)
        ));
        stages.retire(id);
        assert!(matches!(
            stages
                .reader_for_composed_query(id, &asset, ComposedReadRequirement::Metadata)
                .0,
            UsdReadSource::Prepared(_)
        ));
    }

    #[test]
    fn recipe_snapshot_preserves_native_codecs_sessions_and_captured_edits() {
        use openusd::sdf::{FieldKey, Value};
        let root_id = "lunco://fixture/scene.usdc";
        let base = lunco_usd_authoring::author::usda_to_data(FIXTURE).unwrap();
        let runtime = lunco_usd_authoring::author::usda_to_data(
            "#usda 1.0\nover \"Root\" { over \"Box\" { double size = 7 } }",
        )
        .unwrap();
        let mut input = lunco_usd_authoring::author::document_stage_recipe(
            &base,
            &runtime,
            &openusd::sdf::Data::new(),
            Some(&StageRecipe::new(root_id.to_owned(), HashMap::new())),
        )
        .unwrap();
        let unopened_id = "lunco://fixture/unopened.usda";
        input
            .bytes
            .insert(unopened_id.to_owned(), FIXTURE.as_bytes().to_vec().into());
        let session_id = input.session_layer.clone().unwrap();
        let canonical = CanonicalStage::from_recipe(&input).unwrap();
        let size = SdfPath::new("/Root/Box.size").unwrap();
        let runtime_id = canonical
            .stage()
            .sub_layers(&session_id)
            .into_iter()
            .find(|id| id.ends_with("document_runtime__.usdc"))
            .unwrap();
        for (id, value) in [(root_id, 5.0), (runtime_id.as_str(), 11.0)] {
            canonical
                .stage()
                .layer_mut(id)
                .unwrap()
                .edit(|edit| {
                    edit.data_mut().set_field(
                        &size,
                        FieldKey::Default.as_str(),
                        Value::Double(value),
                    );
                    Ok(())
                })
                .unwrap();
        }
        canonical
            .stage()
            .layer_mut(&session_id)
            .unwrap()
            .edit(|edit| {
                edit.data_mut().set_field(
                    &SdfPath::abs_root(),
                    FieldKey::Comment.as_str(),
                    Value::String("captured session".to_owned()),
                );
                Ok(())
            })
            .unwrap();
        let snapshot = canonical.recipe_snapshot().unwrap();
        assert_eq!(snapshot.authored_layers.len(), 3);
        canonical
            .stage()
            .layer_mut(root_id)
            .unwrap()
            .edit(|edit| {
                edit.data_mut()
                    .set_field(&size, FieldKey::Default.as_str(), Value::Double(99.0));
                Ok(())
            })
            .unwrap();
        let captured = std::thread::spawn(move || snapshot.into_recipe())
            .join()
            .unwrap()
            .unwrap();
        assert_eq!(captured.root_id, root_id);
        assert_eq!(captured.session_layer.as_deref(), Some(session_id.as_str()));
        assert_eq!(captured.bytes[unopened_id], input.bytes[unopened_id]);
        assert!(captured.bytes[root_id].starts_with(b"PXR-USDC"));
        let replay = CanonicalStage::from_recipe(&captured).unwrap();
        assert_eq!(
            replay
                .view()
                .value::<f64>(&SdfPath::new("/Root/Box").unwrap(), "size"),
            Some(11.0)
        );
        assert_eq!(
            replay
                .stage()
                .root_layer()
                .data()
                .try_field(&size, FieldKey::Default.as_str())
                .unwrap()
                .unwrap()
                .as_ref(),
            &Value::Double(5.0)
        );
        assert_eq!(
            replay
                .stage()
                .session_layer()
                .unwrap()
                .data()
                .try_field(&SdfPath::abs_root(), FieldKey::Comment.as_str())
                .unwrap()
                .unwrap()
                .as_ref(),
            &Value::String("captured session".to_owned())
        );
        assert!(replay.recipe_snapshot().unwrap().authored_layers.is_empty());

        let foreign = CanonicalStage::from_stage(
            lunco_usd_authoring::author::open_doc_stage(&base).unwrap(),
            root_id,
        );
        assert!(
            foreign
                .recipe_snapshot()
                .err()
                .unwrap()
                .to_string()
                .contains("no admitted resolver byte closure")
        );
    }

    #[test]
    fn layer_byte_revision_changes_only_when_the_resolver_closure_changes() {
        let recipe = StageRecipe::from_source("scene.usda", FIXTURE);
        let mut canonical = CanonicalStage::from_recipe(&recipe).expect("create canonical stage");
        let initial = canonical.layer_bytes_revision();
        let dependency =
            HashMap::from([("part.usda".to_string(), FIXTURE.as_bytes().to_vec().into())]);

        assert!(canonical.add_layer_bytes(dependency.clone()));
        let updated = canonical.layer_bytes_revision();
        assert_eq!(updated.0, initial.0);
        assert_ne!(updated.1, initial.1);

        assert!(canonical.add_layer_bytes(dependency));
        assert_eq!(canonical.layer_bytes_revision(), updated);
    }

    #[test]
    fn referenced_recipe_reuse_skips_warm_merge_and_accepts_reloaded_source() {
        let scene = StageRecipe::from_source("scene.usda", FIXTURE);
        let mut canonical = CanonicalStage::from_recipe(&scene).expect("create canonical stage");
        let source = Arc::new(StageRecipe::from_source("part.usda", FIXTURE));

        assert!(canonical.add_layer_recipe(&source));
        let first_merge = canonical.layer_bytes_revision();
        assert!(canonical.add_layer_recipe(&source));
        assert_eq!(
            canonical.layer_bytes_revision(),
            first_merge,
            "warm spawns reusing one immutable asset recipe must skip closure merging"
        );

        assert!(canonical.add_layer_bytes(HashMap::from([(
            source.root_id.clone(),
            b"#usda 1.0\ndef Xform \"Replacement\" {}\n".to_vec().into(),
        )])));
        let explicit_merge = canonical.layer_bytes_revision();
        assert_ne!(explicit_merge, first_merge);
        assert!(canonical.add_layer_recipe(&source));
        let restored_merge = canonical.layer_bytes_revision();
        assert_ne!(
            restored_merge, explicit_merge,
            "a direct resolver update must invalidate cached recipe identity"
        );
        assert!(canonical.add_layer_recipe(&source));
        assert_eq!(
            canonical.layer_bytes_revision(),
            restored_merge,
            "the restored recipe remains warm after its resolver bytes are current"
        );

        let changed_source = Arc::new(StageRecipe::from_source(
            "part.usda",
            "#usda 1.0\ndef Xform \"UpdatedPart\" {}\n",
        ));
        assert!(canonical.add_layer_recipe(&changed_source));
        assert_ne!(
            canonical.layer_bytes_revision(),
            restored_merge,
            "a new asset recipe revision must still update the live resolver"
        );
    }

    #[test]
    fn clearing_active_reveals_usd_default_active_state() {
        let recipe = StageRecipe::from_source("root.usda", "#usda 1.0\ndef Xform \"Point\" {}\n");
        let canonical = CanonicalStage::from_recipe(&recipe).expect("created canonical stage");
        let point = SdfPath::new("/Point").expect("valid point path");
        canonical
            .author_active(&point, false)
            .expect("authored active override");
        assert!(!canonical.view().is_active(&point).unwrap());

        canonical
            .clear_active(&point)
            .expect("clear active opinion through OpenUSD Sdf editing");

        assert!(canonical.view().is_active(&point).unwrap());
    }
}

#[cfg(test)]
mod sync_system_tests {
    //! The initial `UsdStageAsset` carries a prepared composed projection plan.
    //! `sync_canonical_stages` only opens the non-`Send` live stage for an
    //! authored modification, never for the initial `Added` event.

    use super::*;
    use bevy::asset::{AssetApp, AssetPlugin};
    use bevy::prelude::*;

    const FIXTURE: &str = "#usda 1.0\n\ndef Xform \"Root\"\n{\n    def Cube \"Box\"\n    {\n        double size = 3\n    }\n}\n";

    #[test]
    fn added_asset_keeps_live_stage_closed() {
        let recipe = StageRecipe::from_source("scene.usda", FIXTURE);

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(AssetPlugin::default())
            .init_asset::<crate::UsdStageAsset>()
            .init_non_send::<CanonicalStages>()
            .add_systems(Update, sync_canonical_stages);

        // `Assets::add` emits `AssetEvent::Added`, which deliberately does not
        // open the non-Send live stage. The worker-produced plan is the initial
        // composed reader for projection systems.
        let handle = app
            .world_mut()
            .resource_mut::<Assets<crate::UsdStageAsset>>()
            .add(crate::UsdStageAsset::from_recipe(recipe).expect("prepare stage asset"));

        assert!(
            app.world()
                .resource::<Assets<crate::UsdStageAsset>>()
                .get(handle.id())
                .map(|asset| asset.projection_plan.as_ref())
                .is_some(),
            "initial asset must carry its prepared composed projection plan"
        );

        // One frame flushes the asset event; the next lets the system act on it.
        app.update();
        app.update();

        let stages = app
            .world()
            .get_non_send::<CanonicalStages>()
            .expect("CanonicalStages resource present");
        assert_eq!(
            stages.len(),
            0,
            "initial projection must not open a live stage"
        );
    }

    #[test]
    fn added_event_does_not_replace_an_explicit_live_stage() {
        let recipe = StageRecipe::from_source("scene.usda", FIXTURE);

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(AssetPlugin::default())
            .init_asset::<crate::UsdStageAsset>()
            .init_non_send::<CanonicalStages>()
            .add_systems(Update, sync_canonical_stages);

        let handle = app
            .world_mut()
            .resource_mut::<Assets<crate::UsdStageAsset>>()
            .add(crate::UsdStageAsset::from_recipe(recipe.clone()).expect("prepare stage asset"));

        let mut canonical = CanonicalStage::from_recipe(&recipe).expect("build stage");
        let rover = SdfPath::new("/Root/Box").unwrap();
        canonical
            .author_translate(&rover, [1.0, 2.0, 3.0])
            .expect("author existing stage");
        canonical.drain_changes();
        assert_eq!(canonical.generation(), 1);
        app.world_mut()
            .get_non_send_mut::<CanonicalStages>()
            .expect("CanonicalStages resource present")
            .insert(handle.id(), canonical);

        app.update();
        app.update();

        let stages = app
            .world()
            .get_non_send::<CanonicalStages>()
            .expect("CanonicalStages resource present");
        assert_eq!(
            stages
                .get(handle.id())
                .expect("existing canonical stage retained")
                .generation(),
            1,
            "an Added event must not replace a stage explicitly opened by its owner"
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod authoring_tests {
    //! Keystone (write half): authoring op-deltas onto the live `CanonicalStage`
    //! fires the change sink, so the projection bridge reconciles the edit — the
    //! "author onto the stage → sink → project" loop, headless.

    use super::*;
    use crate::UsdRead;

    const SCENE: &str = "#usda 1.0\n(\n    defaultPrim = \"World\"\n    metersPerUnit = 1.0\n    upAxis = \"Y\"\n)\ndef Xform \"World\"\n{\n    def Xform \"Rover\"\n    {\n    }\n}\n";

    fn touches(changes: &[RawStageChange], path: &str) -> bool {
        changes.iter().any(|c| {
            c.info_only
                .iter()
                .chain(c.resynced.iter())
                .any(|p| p.prim_path().as_str() == path)
        })
    }

    #[test]
    fn authoring_translate_prim_remove_fires_sink() {
        let recipe = StageRecipe::from_source("scene.usda", SCENE);
        let mut cs = CanonicalStage::from_recipe(&recipe).expect("build stage");
        let _ = cs.drain_changes(); // clear any initial notices

        // MOVE: author a translate → sink reports the prim; it composes live.
        let rover = SdfPath::new("/World/Rover").unwrap();
        cs.author_translate(&rover, [1.0, 2.0, 3.0])
            .expect("author translate");
        assert!(
            touches(&cs.drain_changes(), "/World/Rover"),
            "translate fires the sink"
        );
        assert_eq!(
            UsdRead::vec3_f64(&cs.view(), &rover, "xformOp:translate"),
            Some([1.0, 2.0, 3.0]),
            "the authored translate composes on the live stage"
        );

        // SPAWN (plain): define a prim → resync; it's live.
        let r2 = SdfPath::new("/World/Rover2").unwrap();
        cs.author_prim(&r2, Some("Xform")).expect("author prim");
        assert!(
            cs.drain_changes()
                .iter()
                .any(|c| c.resynced.iter().any(|p| p.to_string() == "/World/Rover2")),
            "defining a prim fires a resync"
        );
        assert!(
            cs.view().has_prim(&r2),
            "the defined prim is live on the stage"
        );

        // REMOVE: drop it → resync; it's gone.
        assert!(cs.remove_prim_at(&r2).expect("remove prim"));
        assert!(
            cs.drain_changes()
                .iter()
                .any(|c| c.resynced.iter().any(|p| p.to_string() == "/World/Rover2")),
            "removing a prim fires a resync"
        );
        assert!(
            !cs.view().has_prim(&r2),
            "the removed prim is gone from the stage"
        );
    }

    #[test]
    fn authoring_prim_order_changes_composed_child_order_without_rekeying_paths() {
        let scene = "#usda 1.0\n(\n    defaultPrim = \"World\"\n)\ndef Xform \"World\"\n{\n    def Scope \"Route\"\n    {\n        def Xform \"P0\" {}\n        def Xform \"P1\" {}\n        def Xform \"P2\" {}\n    }\n}\n";
        let recipe = StageRecipe::from_source("route-order.usda", scene);
        let mut cs = CanonicalStage::from_recipe(&recipe).expect("build stage");
        let route = SdfPath::new("/World/Route").unwrap();
        let expected = ["P2", "P0", "P1"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();

        cs.projector()
            .author_prim_order(&route, Some(&expected))
            .expect("author native child order");
        assert_eq!(
            UsdRead::children(&cs.view(), &route)
                .iter()
                .map(|path| path.name().unwrap_or_default().to_owned())
                .collect::<Vec<_>>(),
            expected
        );
        assert!(
            cs.drain_changes()
                .iter()
                .any(|change| change.info_only.iter().any(|path| path == &route)),
            "child order authors a parent info change"
        );

        cs.projector()
            .author_prim_order(&route, None)
            .expect("clear native child order");
        assert_eq!(
            UsdRead::children(&cs.view(), &route)
                .iter()
                .map(|path| path.name().unwrap_or_default().to_owned())
                .collect::<Vec<_>>(),
            ["P0", "P1", "P2"].map(str::to_owned)
        );
    }

    #[test]
    fn property_removal_projects_revealed_document_opinions() {
        let combined = "#usda 1.0\ndef Xform \"World\" { double value = 2 rel link = </World/Strong> }\ndef Xform \"Unrelated\" {}\n";
        let mut stage =
            CanonicalStage::from_recipe(&StageRecipe::from_source("scene.usda", combined)).unwrap();
        let world = SdfPath::new("/World").unwrap();
        let revealed=lunco_usd_compose::parse_usda("#usda 1.0\ndef Xform \"World\" { double value = 1 rel link = </World/Weak> }\ndef Xform \"Unrelated\" {}\n").unwrap();
        for name in ["value", "link"] {
            stage
                .projector()
                .reconcile_document_property(&world, name, &revealed)
                .unwrap();
        }
        assert_eq!(stage.view().value::<f64>(&world, "value"), Some(1.0));
        assert_eq!(
            stage.view().rel_targets(&world, "link"),
            vec![SdfPath::new("/World/Weak").unwrap()]
        );
        let empty = lunco_usd_compose::parse_usda(
            "#usda 1.0\ndef Xform \"World\" {}\ndef Xform \"Unrelated\" {}\n",
        )
        .unwrap();
        for name in ["value", "link"] {
            stage
                .projector()
                .reconcile_document_property(&world, name, &empty)
                .unwrap();
        }
        assert_eq!(stage.view().value::<f64>(&world, "value"), None);
        assert!(stage.view().rel_targets(&world, "link").is_empty());
        let restored = lunco_usd_compose::parse_usda(combined).unwrap();
        for name in ["value", "link"] {
            stage
                .projector()
                .reconcile_document_property(&world, name, &restored)
                .unwrap();
        }
        assert_eq!(stage.view().value::<f64>(&world, "value"), Some(2.0));
        assert_eq!(
            stage.view().rel_targets(&world, "link"),
            vec![SdfPath::new("/World/Strong").unwrap()]
        );
        assert!(stage.view().has_prim(&SdfPath::new("/Unrelated").unwrap()));
        assert!(stage.drain_changes().iter().all(|change| {
            change
                .resynced
                .iter()
                .chain(&change.info_only)
                .all(|path| !path.to_string().starts_with("/Unrelated"))
        }));
    }

    #[test]
    fn first_dependent_patch_addresses_an_unread_reference_layer() {
        let recipe = StageRecipe::new(
            "scene.usda".to_owned(),
            HashMap::from([
                ("scene.usda".to_owned(), b"#usda 1.0\ndef Xform \"World\" (prepend references = @part.usda@</Part>) {}\n".to_vec()),
                ("part.usda".to_owned(), b"#usda 1.0\ndef Xform \"Part\" { double value = 1 }\n".to_vec()),
            ]),
        );
        let canonical = CanonicalStage::from_recipe(&recipe).expect("build live stage");
        let source =
            lunco_usd_compose::parse_usda("#usda 1.0\ndef Xform \"Part\" { double value = 2 }\n")
                .expect("parse updated layer");
        canonical
            .projector()
            .patch_layer(
                "part.usda",
                &source,
                &[],
                &[(SdfPath::new("/Part.value").unwrap(), "default".to_owned())],
            )
            .expect("first edit reaches the referenced layer without an earlier read");
        assert_eq!(
            canonical
                .view()
                .value::<f64>(&SdfPath::new("/World").unwrap(), "value"),
            Some(2.0)
        );
    }

    #[test]
    fn dependent_layer_patch_updates_only_named_subtree_and_fields() {
        let initial =
            "#usda 1.0\ndef Xform \"Route\" { def Xform \"W0\" {} }\ndef Cube \"Unrelated\" {}\n";
        let updated = "#usda 1.0\ndef Xform \"Route\" { reorder nameChildren = [\"W1\", \"W0\"] def Xform \"W0\" {} def Xform \"W1\" {} }\ndef Cube \"Unrelated\" {}\n";
        let recipe = StageRecipe::from_source("scene.usda", initial);
        let mut canonical = CanonicalStage::from_recipe(&recipe).expect("build live stage");
        let source = lunco_usd_compose::parse_usda(updated).expect("parse updated layer");
        let route = SdfPath::new("/Route").expect("route path");
        let waypoint = SdfPath::new("/Route/W1").expect("waypoint path");

        canonical
            .projector()
            .patch_layer(
                "scene.usda",
                &source,
                std::slice::from_ref(&waypoint),
                &[
                    (route.clone(), "primChildren".to_owned()),
                    (route.clone(), "primOrder".to_owned()),
                ],
            )
            .expect("patch the authored layer");

        let expected_order = source
            .spec(&route)
            .and_then(|spec| spec.get(openusd::sdf::FieldKey::PrimOrder.as_str()));
        let actual_order = canonical
            .stage
            .root_layer()
            .data()
            .field(&route, openusd::sdf::FieldKey::PrimOrder.as_str())
            .ok()
            .map(|value| value.into_owned());
        assert_eq!(
            actual_order.as_ref(),
            expected_order,
            "copy authored primOrder"
        );

        assert!(canonical.view().has_prim(&waypoint));
        assert!(
            canonical
                .view()
                .has_prim(&SdfPath::new("/Unrelated").unwrap())
        );
        assert_eq!(
            UsdRead::children(&canonical.view(), &route)
                .iter()
                .map(|path| path.name().unwrap_or_default().to_owned())
                .collect::<Vec<_>>(),
            ["W1", "W0"].map(str::to_owned)
        );
        let changes = canonical.drain_changes();
        assert!(
            changes
                .iter()
                .any(|change| { change.resynced.iter().any(|path| path == &waypoint) }),
            "the stage sink must report the newly composed waypoint"
        );
        assert!(
            changes.iter().all(|change| !change
                .resynced
                .iter()
                .any(|path| path.to_string() == "/Unrelated")),
            "unrelated prims must not enter the stage change set"
        );

        let deleted = lunco_usd_compose::parse_usda(
            "#usda 1.0\ndef Xform \"Route\" { reorder nameChildren = [\"W0\"] def Xform \"W0\" {} }\ndef Cube \"Unrelated\" {}\n",
        )
        .expect("parse deleted layer");
        canonical
            .projector()
            .patch_layer(
                "scene.usda",
                &deleted,
                std::slice::from_ref(&waypoint),
                &[
                    (route.clone(), "primChildren".to_owned()),
                    (route, "primOrder".to_owned()),
                ],
            )
            .expect("remove the authored waypoint");
        assert!(!canonical.view().has_prim(&waypoint));
        assert!(
            canonical
                .view()
                .has_prim(&SdfPath::new("/Unrelated").unwrap())
        );
        assert!(
            canonical
                .drain_changes()
                .iter()
                .any(|change| change.resynced.iter().any(|path| path == &waypoint)),
            "the stage sink must report the removed waypoint"
        );
    }

    #[test]
    fn live_authoring_converts_canonical_values_to_stage_metrics() {
        let scene = "#usda 1.0\n(\n    metersPerUnit = 0.01\n    upAxis = \"Z\"\n)\ndef Xform \"World\"\n{\n    def Xform \"Rover\"\n    {\n    }\n}\n";
        let recipe = StageRecipe::from_source("noncanonical.usda", scene);
        let cs = CanonicalStage::from_recipe(&recipe).expect("build non-canonical stage");
        let rover = SdfPath::new("/World/Rover").unwrap();

        cs.author_translate(&rover, [0.0, 1.0, 0.0])
            .expect("author canonical metre position");
        let stage_translation =
            UsdRead::vec3_f64(&cs.view(), &rover, "xformOp:translate").expect("stage translate");
        assert!(
            stage_translation
                .iter()
                .zip([0.0, 0.0, 100.0])
                .all(|(actual, expected)| (actual - expected).abs() < 1e-3),
            "canonical +Y metre must be authored as +Z stage centimetres: {stage_translation:?}"
        );

        cs.author_rotate(&rover, [0.0, 90.0, 0.0])
            .expect("author canonical local rotation");
        let stage_rotation =
            UsdRead::vec3_f64(&cs.view(), &rover, "xformOp:rotateXYZ").expect("stage rotateXYZ");
        assert!(
            stage_rotation
                .iter()
                .zip([0.0, 0.0, 90.0])
                .all(|(actual, expected)| (actual - expected).abs() < 1e-3),
            "canonical rotation must be expressed in the Z-up stage basis: {stage_rotation:?}"
        );

        cs.author_scale(&rover, [1.0, 2.0, 3.0])
            .expect("author canonical local scale");
        let stage_scale =
            UsdRead::vec3_f64(&cs.view(), &rover, "xformOp:scale").expect("stage scale");
        assert!(
            stage_scale
                .iter()
                .zip([1.0, 3.0, 2.0])
                .all(|(actual, expected)| (actual - expected).abs() < 1e-6),
            "canonical scale must exchange Y/Z in the Z-up stage basis: {stage_scale:?}"
        );
    }

    /// Keystone of #1 — **referenced spawn onto a live stage**: inject an asset's
    /// layer bytes at runtime, author a prim + a `references` arc to it, and PCP
    /// composes the referenced subtree on the live stage (its default prim's
    /// children land under the spawn) with the sink reporting the resync — no
    /// whole-scene rebuild, no async reload. This is what lets the palette-spawn
    /// of a rover ride the "author onto the stage → sink → project" loop.
    #[test]
    fn injected_reference_spawns_composed_subtree_and_fires_sink() {
        // The scene knows NOTHING about the rover — it isn't in the recipe.
        let recipe = StageRecipe::from_source("scene.usda", SCENE);
        let mut cs = CanonicalStage::from_recipe(&recipe).expect("build scene stage");
        let _ = cs.drain_changes();

        // The rover asset has a defaultPrim and a root schema. The live
        // author must preserve both on the runtime instance root.
        const ROVER: &str = "#usda 1.0\n(\n    defaultPrim = \"RoverRoot\"\n)\ndef Xform \"RoverRoot\" (\n    prepend apiSchemas = [\"PhysicsRigidBodyAPI\"]\n)\n{\n    def Cube \"Body\"\n    {\n    }\n}\n";

        // The reference id PCP will demand === what we inject the bytes under.
        let asset_path = "rover.usda";
        let ref_id = cs
            .canonical_reference_id(asset_path)
            .expect("valid reference");
        assert!(!cs.has_layer_bytes(&ref_id), "rover not loaded yet");

        // Inject the rover's closure into the LIVE resolver, then author the
        // spawn: a prim + a reference to the rover.
        assert!(
            cs.add_layer_bytes(HashMap::from([(
                ref_id.clone(),
                ROVER.as_bytes().to_vec().into()
            )])),
            "a recipe-built stage must accept injected layer bytes"
        );
        assert!(
            cs.has_layer_bytes(&ref_id),
            "bytes now present in the live resolver"
        );

        let spawn = SdfPath::new("/World/rover_1").unwrap();
        cs.author_referenced_prim(&spawn, Some("Xform"), asset_path, None)
            .expect("author the referenced spawn atomically");

        // The sink reports the spawn path as resynced (the projector reconciles it).
        assert!(
            cs.drain_changes()
                .iter()
                .any(|c| c.resynced.iter().any(|p| p.to_string() == "/World/rover_1")),
            "authoring a referenced spawn must resync its prim"
        );

        // And PCP composed the referenced subtree onto the live stage: the
        // rover's `Body` child is now present under the spawn.
        let body = SdfPath::new("/World/rover_1/Body").unwrap();
        assert!(
            cs.view().has_prim(&body),
            "the referenced rover's Body child must compose under the runtime spawn"
        );
        assert_eq!(
            cs.view().type_name(&spawn).as_deref(),
            Some("Xform"),
            "the runtime reference root must retain its authored type"
        );
        assert!(
            cs.view().has_api_schema(&spawn, "PhysicsRigidBodyAPI"),
            "the runtime reference root must retain its applied schemas"
        );
    }

    #[test]
    fn explicit_reference_selects_a_member_of_a_library_without_a_default_prim() {
        let recipe = StageRecipe::from_source("scene.usda", SCENE);
        let mut stage = CanonicalStage::from_recipe(&recipe).unwrap();
        let library =
            b"#usda 1.0\ndef Scope \"Mixer\" {}\ndef Scope \"Cart\" { def Cube \"Deck\" {} }\n";
        let id = stage.canonical_reference_id("machines.usda").unwrap();
        stage.add_layer_bytes(HashMap::from([(id, library.to_vec().into())]));
        let instance = SdfPath::new("/World/cart").unwrap();
        stage
            .author_referenced_prim(&instance, None, "machines.usda", Some("/Cart"))
            .unwrap();
        assert!(
            stage
                .view()
                .has_prim(&SdfPath::new("/World/cart/Deck").unwrap())
        );
    }

    /// H8: a second `author_reference` on the same prim must merge into the
    /// existing `references` list-op (`UsdReferences::AddReference` semantics),
    /// not replace it — both referenced subtrees compose.
    #[test]
    fn second_author_reference_preserves_the_first() {
        let recipe = StageRecipe::from_source("scene.usda", SCENE);
        let mut cs = CanonicalStage::from_recipe(&recipe).expect("build scene stage");
        let _ = cs.drain_changes();

        const A: &str = "#usda 1.0\n(\n    defaultPrim = \"A\"\n)\ndef Xform \"A\"\n{\n    def Cube \"FromA\"\n    {\n    }\n}\n";
        const B: &str = "#usda 1.0\n(\n    defaultPrim = \"B\"\n)\ndef Xform \"B\"\n{\n    def Cube \"FromB\"\n    {\n    }\n}\n";
        for (path, src) in [("a.usda", A), ("b.usda", B)] {
            let id = cs.canonical_reference_id(path).expect("valid reference");
            assert!(cs.add_layer_bytes(HashMap::from([(id, src.as_bytes().to_vec().into())])));
        }

        let spawn = SdfPath::new("/World/combo").unwrap();
        cs.author_prim(&spawn, Some("Xform")).expect("define prim");
        cs.author_reference(&spawn, "a.usda").expect("first arc");
        cs.author_reference(&spawn, "b.usda").expect("second arc");

        let view = cs.view();
        assert!(
            view.has_prim(&SdfPath::new("/World/combo/FromA").unwrap()),
            "the first reference arc must survive the second author_reference"
        );
        assert!(
            view.has_prim(&SdfPath::new("/World/combo/FromB").unwrap()),
            "the second reference arc must compose too"
        );
    }

    /// xformOp ordering: a translate authored after a rotate must land BEFORE
    /// it in `xformOpOrder` (XformCommonAPI canonical translate→rotate→scale),
    /// not innermost via a blind append.
    #[test]
    fn translate_authored_after_rotate_lands_before_it_in_xform_op_order() {
        let recipe = StageRecipe::from_source("scene.usda", SCENE);
        let cs = CanonicalStage::from_recipe(&recipe).expect("build stage");

        let rover = SdfPath::new("/World/Rover").unwrap();
        cs.author_rotate(&rover, [0.0, 90.0, 0.0]).expect("rotate");
        cs.author_translate(&rover, [1.0, 2.0, 3.0])
            .expect("translate");

        let order: Vec<String> = match cs
            .stage()
            .prim(rover)
            .unwrap()
            .attribute("xformOpOrder")
            .get::<openusd::sdf::Value>()
            .expect("read xformOpOrder")
        {
            Some(openusd::sdf::Value::TokenVec(v)) => v.into_iter().map(Into::into).collect(),
            other => panic!("xformOpOrder must be a token array, got {other:?}"),
        };
        assert_eq!(
            order,
            vec![
                "xformOp:translate".to_string(),
                "xformOp:rotateXYZ".to_string()
            ],
            "translate must sit at its canonical slot before the rotate"
        );
    }

    // ── Assembly live authors (doc 48 §3.2/§3.3) ──
    // These four are what made the rebuild cliff go away: each edit now composes on
    // the LIVE stage instead of forcing a whole-scene rebuild. The document-level
    // `UsdOp` tests prove the ops author into save-data; THESE prove the live-stage
    // counterparts compose, which is the claim the projector arms actually depend on.

    const RIG: &str = "#usda 1.0\n(\n    defaultPrim = \"Rig\"\n)\ndef Xform \"Rig\"\n{\n    def Xform \"Chassis\"\n    {\n    }\n    def Xform \"Wheel\"\n    {\n    }\n    def PhysicsRevoluteJoint \"Hinge\"\n    {\n    }\n    def Xform \"Bus\"\n    {\n        float inputs:voltage\n    }\n    def Xform \"Battery\"\n    {\n        float outputs:voltage = 28\n    }\n}\n";

    #[test]
    fn author_relationship_composes_joint_bodies_on_live_stage() {
        let recipe = StageRecipe::from_source("rig.usda", RIG);
        let mut cs = CanonicalStage::from_recipe(&recipe).expect("build rig");
        let _ = cs.drain_changes();

        let hinge = SdfPath::new("/Rig/Hinge").unwrap();
        cs.author_relationship(&hinge, "physics:body0", &["/Rig/Chassis".into()])
            .expect("author body0");
        cs.author_relationship(&hinge, "physics:body1", &["/Rig/Wheel".into()])
            .expect("author body1");

        // The joint's two bodies compose on the LIVE stage — this is the read the
        // Avian joint builder does. Before the live author, this required a rebuild.
        assert_eq!(
            cs.view()
                .rel_targets(&hinge, "physics:body0")
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>(),
            vec!["/Rig/Chassis".to_string()],
        );
        assert_eq!(
            cs.view()
                .rel_targets(&hinge, "physics:body1")
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>(),
            vec!["/Rig/Wheel".to_string()],
        );
    }

    #[test]
    fn author_connection_composes_on_live_stage() {
        // A native connection edit composes immediately and carries an exact
        // field-level invalidation signal for the derived wiring cache.
        let recipe = StageRecipe::from_source("rig.usda", RIG);
        let mut cs = CanonicalStage::from_recipe(&recipe).expect("build rig");
        let _ = cs.drain_changes();

        let bus = SdfPath::new("/Rig/Bus").unwrap();
        cs.author_connection(
            &bus,
            "inputs:voltage",
            "float",
            &["/Rig/Battery.outputs:voltage".into()],
        )
        .expect("author connection");

        assert_eq!(
            cs.view().connections(&bus, "inputs:voltage"),
            vec!["/Rig/Battery.outputs:voltage".to_string()],
            "the authored wire composes on the live stage"
        );
        assert!(
            cs.drain_changes().iter().any(|change| change
                .connection_paths
                .iter()
                .any(|path| path.as_str() == "/Rig/Bus.inputs:voltage")),
            "native connectionPaths edits must be typed in the stage change"
        );
    }

    #[test]
    fn author_active_flips_the_live_prim_active_flag() {
        // The live-stage counterpart of `UsdOp::SetActive`: active state composes
        // on the live stage so structural reconciliation can update its subtree.
        let recipe = StageRecipe::from_source("rig.usda", RIG);
        let mut cs = CanonicalStage::from_recipe(&recipe).expect("build rig");
        let _ = cs.drain_changes();

        let chassis = SdfPath::new("/Rig/Chassis").unwrap();
        assert!(
            cs.view().is_active(&chassis).unwrap(),
            "an authored prim starts active"
        );
        cs.author_active(&chassis, false)
            .expect("author active=false");
        assert!(
            !cs.view().is_active(&chassis).unwrap(),
            "author_active(false) composes on the live stage"
        );
        // The prim is still DEFINED (just inactive), preserving the local USD
        // opinion while the structural reconciler removes its live subtree.
        assert!(
            cs.view().has_prim(&chassis),
            "deactivation does not remove the prim spec"
        );
        cs.author_active(&chassis, true)
            .expect("author active=true");
        assert!(
            cs.view().is_active(&chassis).unwrap(),
            "reactivation is symmetric"
        );
    }

    // API schema and kind authoring are replayed by the runtime's scoped live
    // projector. Active-state authoring and structural reconciliation are
    // covered by the generic canonical-stage and projection tests above;
    // document-level authoring + inverse remain in
    // `lunco_usd_document::document::tests`.
}
