//! Modelica authoring engine for the active Twin.
//!
//! The shared Rumoca session holds open documents and admitted source libraries.
//! Generation-checked document synchronization and source-root admission update
//! that session; typed member queries and diagram snapshots consume its caches.
//! The separate compiler/worker host owns checked compilation and simulation.

use lunco_doc::DocumentId;
use lunco_modelica_ast::ModelicaDefinitionExt;
use rumoca_compile::{
    Session,
    parsing::ast::{AstIndexMap, ClassDef, StoredDefinition},
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Inherited member info with variability + causality.
#[derive(Debug, Clone)]
pub struct InheritedMember {
    pub name: String,
    pub type_name: String,
    pub variability: InheritedVariability,
    pub causality: InheritedCausality,
    pub default_value: Option<String>,
    /// Authored metadata combined with Rumoca's resolved type facts.
    pub metadata: lunco_modelica_ast::ast_extract::TypedComponent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InheritedVariability {
    Constant,
    Parameter,
    Discrete,
    Continuous,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InheritedCausality {
    Input,
    Output,
    Internal,
}

fn map_variability_inherited(v: &lunco_modelica_ast::Variability) -> InheritedVariability {
    use lunco_modelica_ast::Variability as V;
    match v {
        V::Empty | V::Continuous(_) => InheritedVariability::Continuous,
        V::Constant(_) => InheritedVariability::Constant,
        V::Discrete(_) => InheritedVariability::Discrete,
        V::Parameter(_) => InheritedVariability::Parameter,
    }
}

fn map_causality_inherited(c: &lunco_modelica_ast::Causality) -> InheritedCausality {
    use lunco_modelica_ast::Causality as C;
    match c {
        C::Empty => InheritedCausality::Internal,
        C::Input(_) => InheritedCausality::Input,
        C::Output(_) => InheritedCausality::Output,
    }
}

/// Workspace-wide rumoca state for one Twin's Modelica content.
///
/// Plain Rust — **not** a Bevy `Resource`. Bevy users wrap this in
/// [`crate::engine::ModelicaEngineRes`] (below) which is the actual `Resource`.
///
/// Holds a single [`rumoca_compile::Session`] populated with the
/// source of every open Modelica document; cross-file queries route
/// through the session's caches.
pub struct ModelicaEngine {
    session: Session,
    /// `DocumentId` → URI used inside the session. Stable for the
    /// document's lifetime; freed on `Self::close_document`.
    uri_for_doc: HashMap<DocumentId, String>,
    /// Merged icon projection keyed by exact class identity. Source memo
    /// invalidation retires this projection and its paint-side texture together.
    icon_cache: lunco_modelica_ast::source_memo::SourceMemo<lunco_modelica_ast::annotations::Icon>,
    /// Documents whose async parse is currently in flight. Prevents
    /// double-spawning the same parse while a worker is mid-flight.
    /// Inserted by `mark_pending`; cleared by the worker on completion.
    pending: HashSet<DocumentId>,
    /// Async-parse completions ready for the Bevy adapter to drain.
    /// Each result owns the exact syntax and diagnostics for its spawn
    /// generation. Draining moves that result without copying the session AST.
    completed: Vec<(DocumentId, lunco_modelica_document::SyntaxCache)>,
    /// Source-root state changes since the last Bevy adapter drain.
    changed_source_roots: Vec<String>,
    /// Complete parsed source sets installed through the session source-set
    /// boundary. This is distinct from class lookup: a single lazily loaded
    /// document must not masquerade as a complete library installation.
    installed_source_sets: HashSet<String>,
    /// Failures while mirroring a worker-accepted source set into the
    /// authoring session. Kept by source-set identity so namespace aliases
    /// resolve through the source-root registry before reporting the failure.
    failed_source_sets: HashMap<String, String>,
}

/// Remove declarations shadowed by the selected document, keeping other
/// classes from the same source available as cross-document dependencies.
fn retain_diagram_dependencies(
    classes: &mut AstIndexMap<String, ClassDef>,
    within: &str,
    owned: &HashSet<String>,
) {
    classes.retain(|name, class| {
        let qualified = lunco_modelica_ast::ast_extract::qualify(within, name);
        if owned.contains(&qualified) {
            return false;
        }
        retain_diagram_dependencies(&mut class.classes, &qualified, owned);
        true
    });
}

impl Default for ModelicaEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelicaEngine {
    pub fn new() -> Self {
        Self {
            session: Session::default(),
            uri_for_doc: HashMap::new(),
            icon_cache: lunco_modelica_ast::source_memo::SourceMemo::default(),
            pending: HashSet::new(),
            completed: Vec::new(),
            changed_source_roots: Vec::new(),
            installed_source_sets: HashSet::new(),
            failed_source_sets: HashMap::new(),
        }
    }

    /// URI we'd use for `doc_id` — same value `uri()` would produce, but
    /// callable from `&self` contexts where holding `self` mutably
    /// across a parse would block other engine queries.
    pub fn uri_for(&self, doc_id: DocumentId) -> String {
        self.uri(doc_id)
    }

    /// Reserve an async-parse slot for `doc_id`. Returns `true` if the
    /// caller now owns the spawn (no parse was in flight); `false` if
    /// another parse is already running for this doc.
    pub fn mark_pending(&mut self, doc_id: DocumentId) -> bool {
        self.pending.insert(doc_id)
    }

    /// Worker reports its parse finished. Clears the in-flight slot
    /// and queues the result for the adapter to drain.
    pub fn finish_parse(
        &mut self,
        doc_id: DocumentId,
        syntax: lunco_modelica_document::SyntaxCache,
    ) {
        self.pending.remove(&doc_id);
        self.completed.push((doc_id, syntax));
    }

    /// Cancel a parse that was not admitted to a worker queue.
    ///
    /// Unlike `finish_parse`, rejection has no result to publish and must not
    /// create a completion that can never be installed by the adapter.
    pub fn cancel_parse(&mut self, doc_id: DocumentId) {
        self.pending.remove(&doc_id);
    }

    /// Whether `doc_id` has async parse work that the adapter has not fully
    /// consumed yet. A worker completion remains busy until it is drained;
    /// otherwise a bounded completion batch could requeue the same document
    /// while its result was still waiting for the main-thread install.
    pub fn has_parse_work(&self, doc_id: DocumentId) -> bool {
        self.pending.contains(&doc_id)
            || self
                .completed
                .iter()
                .any(|(completed, _)| *completed == doc_id)
    }

    /// Number of async parses currently in flight. Used by
    /// `drive_engine_sync` on wasm to throttle the cooperative
    /// `AsyncComputeTaskPool` to one parse at a time so a 5 s rumoca
    /// parse for a hidden tab can't starve the active tab.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Clear all pending parses. Used to unwedge the queue when a worker crashes.
    pub fn clear_all_pending(&mut self) {
        self.pending.clear();
    }

    /// Take at most `limit` completions accumulated since the last drain.
    ///
    /// The Bevy adapter installs each AST into the document registry on the
    /// update schedule. Keeping this queue bounded per update prevents a burst of
    /// worker completions from turning one frame into an unbounded batch of
    /// AST/index rebuilds. FIFO order keeps document readiness deterministic.
    pub fn drain_completed_up_to(
        &mut self,
        limit: usize,
    ) -> Vec<(DocumentId, lunco_modelica_document::SyntaxCache)> {
        let count = limit.min(self.completed.len());
        self.completed.drain(..count).collect()
    }

    /// Whether the adapter still has completion notifications to drain.
    /// Called while the engine mutex is held when the async-sync wakeup latch
    /// is cleared.
    pub(crate) fn has_completed_work(&self) -> bool {
        !self.completed.is_empty() || !self.changed_source_roots.is_empty()
    }

    /// Install a strict AST under `doc_id`'s session URI without
    /// touching pending/completed bookkeeping. Used by the async
    /// worker after it parses off-lock.
    pub fn install_parsed_ast(
        &mut self,
        doc_id: DocumentId,
        ast: impl Into<Arc<StoredDefinition>>,
    ) {
        let uri = self.uri(doc_id);
        self.uri_for_doc
            .entry(doc_id)
            .or_insert_with(|| uri.clone());
        lunco_modelica_ast::source_memo::invalidate_source_memos();
        self.session.add_parsed_batch(vec![(uri, ast.into())]);
    }

    /// Lenient install — used when the strict parse fails. Falls back
    /// to `Session::add_document` so the recovered tree (if any) lands
    /// in the session for partial-data queries.
    pub fn install_lenient(&mut self, doc_id: DocumentId, source: &str) {
        let uri = self.uri(doc_id);
        self.uri_for_doc
            .entry(doc_id)
            .or_insert_with(|| uri.clone());
        lunco_modelica_ast::source_memo::invalidate_source_memos();
        let _ = self.session.add_document(&uri, source);
    }

    /// URI we use for `doc_id` inside the session. Untitled / on-disk
    /// docs share the same naming scheme so cross-doc references
    /// work uniformly.
    fn uri(&self, doc_id: DocumentId) -> String {
        format!("doc-{}.mo", doc_id.raw())
    }

    /// Install a document whose AST has already been parsed elsewhere
    /// (typically by `ModelicaDocument`). Bypasses the parser entirely
    /// via `Session::add_parsed_batch`. Use this in steady-state sync
    /// paths to avoid re-parsing the same bytes the doc just parsed.
    pub fn upsert_document_with_ast(
        &mut self,
        doc_id: DocumentId,
        ast: impl Into<Arc<StoredDefinition>>,
    ) {
        let uri = self.uri(doc_id);
        self.uri_for_doc
            .entry(doc_id)
            .or_insert_with(|| uri.clone());
        lunco_modelica_ast::source_memo::invalidate_source_memos();
        self.session.add_parsed_batch(vec![(uri, ast.into())]);
    }

    /// The engine's view of `doc_id`'s parsed AST, or `None` if the
    /// document hasn't been upserted yet (or its parse failed).
    ///
    /// This is the canonical accessor for code that wants the
    /// engine-canonical AST of a doc — replaces direct
    /// `ModelicaDocument::ast()` reads in code paths that should
    /// follow the engine as source of truth (notably the per-doc
    /// `Index` rebuild in `Document::rebuild_index`).
    pub fn parsed_for_doc(
        &mut self,
        doc_id: DocumentId,
    ) -> Option<&rumoca_compile::parsing::ast::StoredDefinition> {
        let uri = self.uri_for_doc.get(&doc_id)?.clone();
        self.session.parsed_file_query(&uri)
    }

    /// Forget a document. Drops the URI map entry **and** removes the
    /// document from rumoca's session — its parsed AST, per-file
    /// caches, and any resolved-tree state referencing it are
    /// invalidated. Reopening the same `DocumentId` starts fresh.
    pub fn close_document(&mut self, doc_id: DocumentId) {
        if let Some(uri) = self.uri_for_doc.remove(&doc_id) {
            self.session.remove_document(&uri);
            lunco_modelica_ast::source_memo::invalidate_source_memos();
        }
    }

    /// Resolved + merged Icon for `qualified`.
    ///
    /// **Single AST-aware entry point for icon resolution.** Panels
    /// must use this — never start a second inheritance walk from a panel.
    /// Rumoca supplies exact source declarations and scope-resolved member
    /// facts. The application caches its merged icon projection; every AST
    /// install invalidates that projection.
    ///
    /// The background projection reads resident session source; Rumoca owns
    /// any declaration materialization. No library filesystem discovery runs here.
    /// If `qualified` isn't in the session yet, returns `None` and
    /// the caller preserves an explicit unresolved/loading state. A
    /// subsequent projection after the class lands picks up the resolved
    /// authored icon.
    ///
    /// AST-as-source-of-truth: the session IS the AST store;
    /// consulting it is consulting the AST.
    pub fn icon_for(&mut self, qualified: &str) -> Option<lunco_modelica_ast::annotations::Icon> {
        let _span = bevy::log::info_span!("modelica_icon", class = qualified).entered();
        // Result cache — see `icon_cache`. The inheritance-walk +
        // per-base ClassDef clones in the engine adapter are far
        // too costly to repeat every frame for a static class. Cleared
        // on AST install so edits still reflect.
        if let Some(hit) = self.icon_cache.peek(qualified) {
            return hit;
        }
        let icon =
            lunco_modelica_ast::annotations::project_session_icon(&mut self.session, qualified);
        self.icon_cache.insert(qualified, icon.clone());
        icon
    }

    /// Read an icon only when the merged-icon memo already contains a result.
    ///
    /// This is the UI-side read contract: painting may consult a completed
    /// background resolution, but it must never start an inheritance walk or
    /// hold the shared engine mutex while doing so. `None` means either a
    /// cached negative or that the background resolver has not published a
    /// result yet; callers may use an icon authored directly on their local
    /// AST while waiting for the next projection.
    pub fn cached_icon_for(
        &mut self,
        qualified: &str,
    ) -> Option<Option<lunco_modelica_ast::annotations::Icon>> {
        self.icon_cache.peek(qualified)
    }

    /// Replace one complete parsed source set in the shared session.
    ///
    /// This is the canonical boundary for immutable library batches such as
    /// source library. Keeping the invalidation rules here makes the background bootstrap
    /// and a first class lookup observe the same engine state.
    pub fn replace_in_memory_source_set(
        &mut self,
        set_id: &str,
        kind: rumoca_compile::compile::SourceRootKind,
        files: Vec<lunco_modelica_ast::resource_uri::SourceFileSnapshot>,
    ) -> usize {
        let count = self.session.replace_parsed_source_set(
            set_id,
            kind,
            files
                .into_iter()
                .map(|file| (file.source_uri, file.definition))
                .collect(),
            None,
        );
        if count > 0 {
            self.installed_source_sets.insert(set_id.to_string());
            lunco_modelica_ast::source_memo::invalidate_source_memos();
        }
        count
    }

    /// Whether a complete source set has crossed the shared-session boundary.
    pub fn source_set_installed(&self, set_id: &str) -> bool {
        self.installed_source_sets.contains(set_id)
    }

    /// Mirror one compiler-admitted source operation into the authoring session.
    /// A complete named set can be replaced or retired without leaving sibling
    /// declarations behind. Open document overlays keep their existing owner.
    /// An admitted install that produces no declarations is terminal and is
    /// recorded against the source-set identity for projection diagnostics.
    pub fn update_admitted_source_set(
        &mut self,
        id: &str,
        files: Option<Vec<lunco_modelica_ast::resource_uri::SourceFileSnapshot>>,
    ) -> Result<(), String> {
        match files {
            Some(files) => {
                let inserted = self.replace_in_memory_source_set(
                    id,
                    rumoca_compile::compile::SourceRootKind::DurableExternal,
                    files,
                );
                if inserted == 0 {
                    let error = format!(
                        "Modelica source set `{id}` installed no declarations in the authoring session"
                    );
                    self.fail_admitted_source_set(id, error.clone());
                    return Err(error);
                }
                self.failed_source_sets.remove(id);
            }
            None => {
                self.session.remove_source_set(id);
                self.installed_source_sets.remove(id);
                self.failed_source_sets.remove(id);
                lunco_modelica_ast::source_memo::invalidate_source_memos();
            }
        }
        self.changed_source_roots.push(id.to_owned());
        Ok(())
    }

    /// Retire a source-set mirror that could not be reconstructed from the
    /// worker-accepted source snapshot, and publish that terminal condition.
    pub fn fail_admitted_source_set(&mut self, id: &str, error: String) {
        self.session.remove_source_set(id);
        self.installed_source_sets.remove(id);
        lunco_modelica_ast::source_memo::invalidate_source_memos();
        self.failed_source_sets.insert(id.to_owned(), error);
        self.changed_source_roots.push(id.to_owned());
    }

    /// Return a terminal authoring-session mirror failure for one registered
    /// source-set identity.
    pub fn admitted_source_set_failure(&self, id: &str) -> Option<&str> {
        self.failed_source_sets.get(id).map(String::as_str)
    }

    pub fn drain_changed_source_roots(&mut self) -> Vec<String> {
        std::mem::take(&mut self.changed_source_roots)
    }

    /// Inheritance-merged component members for a fully-qualified
    /// class. Returns `(name, type)` pairs walking the `extends`
    /// chain — including across files when the bases are in other
    /// open documents.
    ///
    /// This is the call panels SHOULD make instead of running their
    /// own `extract_*_inherited` walker. Cached inside the session
    /// (per [`rumoca_compile::Session::class_component_members_query`]).
    pub fn inherited_components(&mut self, qualified: &str) -> Vec<(String, String)> {
        self.session.class_component_members_query(qualified)
    }

    /// Project Rumoca's complete inherited declarations into the application
    /// member ABI. Unresolved source facts have no complete member result.
    pub fn inherited_members_typed(&mut self, qualified: &str) -> Option<Vec<InheritedMember>> {
        let members = lunco_modelica_ast::rumoca_adapter::component_declarations(
            &mut self.session,
            qualified,
        )?;
        Some(
            members
                .iter()
                .map(|member| {
                    let component = &member.component;
                    let default_value = component
                        .binding
                        .as_ref()
                        .map(ToString::to_string)
                        .or_else(|| {
                            component
                                .start_is_modification
                                .then(|| component.start.to_string())
                        });
                    InheritedMember {
                        name: component.name.clone(),
                        type_name: member.type_name.clone(),
                        variability: map_variability_inherited(&component.variability),
                        causality: map_causality_inherited(&member.effective_causality),
                        default_value,
                        metadata: lunco_modelica_ast::ast_extract::component_metadata(
                            component,
                            member.scalar_type,
                            member.has_type_dimensions,
                        ),
                    }
                })
                .collect(),
        )
    }

    /// Capture semantic diagram facts and merged icons from the same session.
    /// Called by background projection; no source reads or parsing occur here.
    pub fn diagram_snapshot(
        &mut self,
        target: &str,
        scope: crate::diagram::DiagramScope,
    ) -> Result<crate::diagram::DiagramSnapshot, String> {
        let _span = bevy::log::info_span!("modelica_diagram_snapshot", class = target).entered();
        let _capture_span = bevy::log::info_span!("modelica_diagram_capture").entered();
        let mut snapshot =
            crate::diagram::DiagramSnapshot::capture(&mut self.session, target, scope)?;
        drop(_capture_span);
        for (name, class) in snapshot.classes_mut() {
            if scope == crate::diagram::DiagramScope::ComponentGraph || name == target {
                class.icon = self.icon_for(name);
            }
        }
        Ok(snapshot)
    }

    /// Prepare an isolated diagram view when the selected syntax needs to
    /// replace the shared session's version or shadow competing declarations.
    /// Callers use the same view for the graph, icons, and nested previews.
    pub fn isolated_for_document_diagram(
        &self,
        doc_id: DocumentId,
        ast: &StoredDefinition,
    ) -> Option<Self> {
        let uri = self.uri_for(doc_id);
        let installed = self
            .session
            .get_document(&uri)
            .and_then(|document| document.parsed());
        let owned: HashSet<_> = ast.class_paths().into_iter().collect();
        let competing: Vec<_> = self
            .session
            .document_uris()
            .into_iter()
            .filter(|candidate| *candidate != uri)
            .filter_map(|candidate| {
                let definition = self.session.get_document(candidate)?.parsed()?;
                owned
                    .iter()
                    .any(|name| definition.qualified_class_name(name).as_ref() == Some(name))
                    .then_some((candidate, definition))
            })
            .collect();
        let is_installed =
            installed.is_some_and(|installed| std::ptr::eq(installed, ast) || installed == ast);
        if is_installed && competing.is_empty() {
            return None;
        }
        let mut scoped = Self {
            session: self.session.clone_for_isolated_work(),
            ..Self::new()
        };
        let mut retained = Vec::new();
        for (candidate, definition) in competing {
            let mut definition = definition.clone();
            let within = definition
                .within
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            retain_diagram_dependencies(&mut definition.classes, &within, &owned);
            if definition.classes.is_empty() {
                scoped.session.remove_document(candidate);
            } else {
                retained.push((candidate.to_owned(), definition));
            }
        }
        if !is_installed {
            retained.push((uri, ast.clone()));
        }
        if !retained.is_empty() {
            scoped.session.add_parsed_batch(retained);
        }
        Some(scoped)
    }

    /// Read-only access to the underlying session for advanced queries
    /// not yet wrapped here. Use sparingly — prefer growing this
    /// crate's API over leaking the session through panels.
    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// Retrieve a class declaration through Rumoca's current session index.
    /// The caller owns the returned definition independently of the engine lock.
    pub fn class_def(&mut self, qualified: &str) -> Option<rumoca_compile::parsing::ast::ClassDef> {
        lunco_modelica_ast::rumoca_adapter::class_definition(&mut self.session, qualified)
    }

    /// Whether `qualified` resolves to a class currently in the
    /// session. Used as the first step in lazy source library
    /// loading: if the class isn't here, the caller resolves a
    /// file path, reads it, and pushes via
    /// `session_mut().add_document(...)`. Subsequent calls then
    /// return `true` without touching the filesystem.
    pub fn has_class(&mut self, qualified: &str) -> bool {
        lunco_modelica_ast::rumoca_adapter::resolve_class_name(&mut self.session, qualified)
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Install an explicitly parsed inline source at the engine boundary.
    fn upsert_test(engine: &mut ModelicaEngine, id: DocumentId, src: &str) {
        let ast = rumoca_phase_parse::parse_to_ast(src, "test.mo").expect("test source must parse");
        engine.upsert_document_with_ast(id, ast);
    }

    #[test]
    fn document_diagrams_resolve_reused_class_names_independently() {
        use crate::diagram::DiagramScope::ComponentGraph;

        let mut engine = ModelicaEngine::new();
        let installed = DocumentId::new(1);
        let variant = DocumentId::new(2);
        let parse = |source: &str| rumoca_phase_parse::parse_to_ast(source, "fixture.mo").unwrap();
        let original = parse("model Plant Feeder installedFeed; end Plant;");
        let alternate =
            parse("model Plant Feeder alternateFeed; end Plant; model Feeder end Feeder;");
        engine.upsert_document_with_ast(installed, original.clone());
        engine.upsert_document_with_ast(variant, alternate.clone());
        let edited = parse("model Plant Feeder draftFeed; end Plant;");
        for (id, ast, expected) in [
            (installed, &original, "installedFeed"),
            (variant, &alternate, "alternateFeed"),
            (installed, &edited, "draftFeed"),
            (installed, &original, "installedFeed"),
        ] {
            let mut scoped = engine.isolated_for_document_diagram(id, ast).unwrap();
            let snapshot = scoped.diagram_snapshot("Plant", ComponentGraph).unwrap();
            assert_eq!(snapshot.members.len(), 1);
            assert_eq!(snapshot.members[0].component.name, expected);
            assert!(snapshot.class("Feeder").is_some());
        }
        assert!(
            engine
                .isolated_for_document_diagram(DocumentId::new(3), &original)
                .is_some(),
            "an unpublished syntax revision has its own view"
        );
    }

    #[test]
    fn diagram_conflicts_respect_exact_qualified_classes() {
        use crate::diagram::DiagramScope::ComponentGraph;

        let mut engine = ModelicaEngine::new();
        let selected = DocumentId::new(1);
        let source = "within Parts; model Feed Real selectedValue; end Feed;";
        let ast = rumoca_phase_parse::parse_to_ast(source, "workspace.mo").unwrap();
        engine.upsert_document_with_ast(selected, ast.clone());
        upsert_test(
            &mut engine,
            DocumentId::new(2),
            "within Other; model Feed Real unrelated; end Feed;",
        );
        assert!(
            engine
                .isolated_for_document_diagram(selected, &ast)
                .is_none()
        );
        upsert_test(
            &mut engine,
            DocumentId::new(3),
            "package Parts model Feed Real previous; end Feed; model Chute end Chute; end Parts;",
        );
        let mut scoped = engine
            .isolated_for_document_diagram(selected, &ast)
            .unwrap();
        let snapshot = scoped
            .diagram_snapshot("Parts.Feed", ComponentGraph)
            .unwrap();
        assert_eq!(snapshot.members[0].component.name, "selectedValue");
        assert!(scoped.has_class("Parts.Chute"));
        assert!(scoped.has_class("Other.Feed"));
    }

    #[test]
    fn inherited_components_walks_extends_across_docs() {
        let mut engine = ModelicaEngine::new();
        let base = "model Base\n  Real x;\n  Real y;\nend Base;\n";
        let derived = "model Derived\n  extends Base;\n  Real z;\nend Derived;\n";
        upsert_test(&mut engine, DocumentId::new(1), base);
        upsert_test(&mut engine, DocumentId::new(2), derived);

        let members = engine.inherited_components("Derived");
        let names: Vec<&str> = members.iter().map(|(n, _)| n.as_str()).collect();
        assert!(
            names.contains(&"x") && names.contains(&"y"),
            "expected inherited x + y, got {names:?}"
        );
        assert!(names.contains(&"z"), "expected own z, got {names:?}");
    }

    #[test]
    fn upsert_overwrites_previous_source() {
        let mut engine = ModelicaEngine::new();
        let v1 = "model M\n  Real a;\nend M;\n";
        let v2 = "model M\n  Real a;\n  Real b;\nend M;\n";
        upsert_test(&mut engine, DocumentId::new(1), v1);
        let n1 = engine.inherited_components("M").len();
        upsert_test(&mut engine, DocumentId::new(1), v2);
        let n2 = engine.inherited_components("M").len();
        assert!(n2 > n1, "second upsert should replace v1; n1={n1}, n2={n2}");
    }

    #[test]
    fn close_document_drops_uri_mapping() {
        let mut engine = ModelicaEngine::new();
        upsert_test(&mut engine, DocumentId::new(1), "model M\nend M;\n");
        assert!(engine.uri_for_doc.contains_key(&DocumentId::new(1)));
        engine.close_document(DocumentId::new(1));
        assert!(!engine.uri_for_doc.contains_key(&DocumentId::new(1)));
    }

    #[test]
    fn completion_drain_is_bounded_and_fifo() {
        let mut engine = ModelicaEngine::new();
        let first = DocumentId::new(1);
        let second = DocumentId::new(2);
        let third = DocumentId::new(3);

        engine.finish_parse(
            first,
            lunco_modelica_document::SyntaxCache::from_source("model A end A;", 11),
        );
        engine.finish_parse(
            second,
            lunco_modelica_document::SyntaxCache::from_source("model B end B;", 22),
        );
        engine.finish_parse(
            third,
            lunco_modelica_document::SyntaxCache::from_source("model C end C;", 33),
        );

        assert!(engine.has_parse_work(first));

        assert_eq!(
            engine
                .drain_completed_up_to(2)
                .into_iter()
                .map(|(id, syntax)| (id, syntax.generation))
                .collect::<Vec<_>>(),
            vec![(first, 11), (second, 22)]
        );
        assert!(!engine.has_parse_work(first));
        assert_eq!(
            engine
                .drain_completed_up_to(2)
                .into_iter()
                .map(|(id, syntax)| (id, syntax.generation))
                .collect::<Vec<_>>(),
            vec![(third, 33)]
        );
        assert!(engine.drain_completed_up_to(1).is_empty());
    }

    #[test]
    fn class_def_follows_class_after_document_close() {
        let mut engine = ModelicaEngine::new();
        upsert_test(
            &mut engine,
            DocumentId::new(1),
            "model M\n  Real old;\nend M;\n",
        );
        assert!(engine.class_def("M").is_some());

        engine.close_document(DocumentId::new(1));
        upsert_test(
            &mut engine,
            DocumentId::new(2),
            "model M\n  Real replacement;\nend M;\n",
        );

        let class = engine
            .class_def("M")
            .expect("class_def must not retain the closed document URI");
        assert!(class.components.contains_key("replacement"));
    }

    #[test]
    fn has_class_reflects_session_contents() {
        let mut engine = ModelicaEngine::new();
        assert!(!engine.has_class("Foo"), "empty session reports no class");

        upsert_test(&mut engine, DocumentId::new(1), "model Foo\nend Foo;\n");
        assert!(engine.has_class("Foo"), "Foo present after upsert");

        engine.close_document(DocumentId::new(1));
        assert!(!engine.has_class("Foo"), "Foo gone after close");
    }

    #[test]
    fn admitted_source_sets_resolve_diagrams_and_retire_only_their_owner() {
        let file = |uri: &str, source: &str| {
            lunco_modelica_ast::rumoca_adapter::SourceFileParser::default()
                .parse(uri, source)
                .unwrap()
        };
        let mut engine = ModelicaEngine::new();
        engine
            .update_admitted_source_set(
                "application:models",
                Some(vec![file(
                    "support.mo",
                    "model Support Real x; end Support;",
                )]),
            )
            .expect("parsed support source set installs");
        engine
            .update_admitted_source_set(
                "twin:1:models",
                Some(vec![file(
                    "plant.mo",
                    "model Plant Support support; end Plant;",
                )]),
            )
            .expect("parsed plant source set installs");
        assert!(
            engine
                .diagram_snapshot("Plant", crate::diagram::DiagramScope::ComponentGraph)
                .is_ok()
        );
        engine
            .update_admitted_source_set(
                "twin:1:models",
                Some(vec![file(
                    "replacement.mo",
                    "model Replacement Support support; end Replacement;",
                )]),
            )
            .expect("replacement source set installs");
        assert!(!engine.has_class("Plant"));
        assert!(engine.has_class("Replacement"));
        engine
            .fail_admitted_source_set("twin:1:models", "authoring-session parse failed".to_owned());
        assert!(!engine.has_class("Replacement"));
        assert_eq!(
            engine.admitted_source_set_failure("twin:1:models"),
            Some("authoring-session parse failed")
        );
        engine
            .update_admitted_source_set(
                "twin:1:models",
                Some(vec![file(
                    "replacement.mo",
                    "model Replacement Support support; end Replacement;",
                )]),
            )
            .expect("restored source set installs");
        assert!(engine.has_class("Replacement"));
        assert_eq!(engine.admitted_source_set_failure("twin:1:models"), None);
        engine
            .update_admitted_source_set("twin:1:models", None)
            .expect("source set retires");
        assert!(!engine.has_class("Replacement"));
        assert!(engine.has_class("Support"));
    }

    #[test]
    fn inherited_icon_uses_the_declaring_scope() {
        let mut engine = ModelicaEngine::new();
        upsert_test(
            &mut engine,
            DocumentId::new(1),
            r#"
model Base annotation(Icon(graphics={Rectangle(extent={{-10,-10},{10,10}})})); end Base;
model Imported annotation(Icon(graphics={Ellipse(extent={{-20,-20},{20,20}})})); end Imported;
package Local
  import Base = Imported;
  model Derived extends Base; end Derived;
end Local;
"#,
        );
        let icon = engine.icon_for("Local.Derived").expect("inherited icon");
        assert_eq!(icon.graphics.len(), 1);
        assert!(matches!(
            icon.graphics[0],
            lunco_modelica_ast::annotations::GraphicItem::Ellipse(_)
        ));
    }

    #[test]
    fn close_document_purges_session_state() {
        let mut engine = ModelicaEngine::new();
        // Two docs, where Derived inherits from Base across files.
        upsert_test(
            &mut engine,
            DocumentId::new(1),
            "model Base\n  Real x;\nend Base;\n",
        );
        upsert_test(
            &mut engine,
            DocumentId::new(2),
            "model Derived\n  extends Base;\n  Real y;\nend Derived;\n",
        );
        // Sanity: inheritance resolves while Base is still open.
        let before = engine.inherited_components("Derived");
        assert!(
            before.iter().any(|(n, _)| n == "x"),
            "x should be inherited before close: {before:?}"
        );

        // Close Base — its source must actually leave rumoca's
        // session, not just our URI map. After this, Derived's
        // inherited member walk shouldn't find `x` anymore.
        engine.close_document(DocumentId::new(1));
        let after = engine.inherited_components("Derived");
        assert!(
            !after.iter().any(|(n, _)| n == "x"),
            "x should NOT be inherited after Base is closed: {after:?}"
        );
    }

    #[test]
    fn inherited_members_typed_preserves_variability_and_causality() {
        let mut engine = ModelicaEngine::new();
        let src = "model Base\n  parameter Real k = 1;\n  input Real u;\n  output Real y;\nend Base;\n\nmodel Derived\n  extends Base;\n  Real x;\nend Derived;\n";
        upsert_test(&mut engine, DocumentId::new(1), src);

        let members = engine
            .inherited_members_typed("Derived")
            .expect("complete declarations");
        let by_name: HashMap<&str, &InheritedMember> =
            members.iter().map(|m| (m.name.as_str(), m)).collect();

        assert_eq!(
            by_name["k"].variability,
            InheritedVariability::Parameter,
            "k should be a parameter"
        );
        assert_eq!(
            by_name["u"].causality,
            InheritedCausality::Input,
            "u should be an input"
        );
        assert_eq!(
            by_name["y"].causality,
            InheritedCausality::Output,
            "y should be an output"
        );
        assert_eq!(
            by_name["x"].variability,
            InheritedVariability::Continuous,
            "x should be continuous"
        );
        assert_eq!(by_name["x"].causality, InheritedCausality::Internal);
    }

    #[test]
    fn inherited_members_typed_carries_default_values() {
        let mut engine = ModelicaEngine::new();
        let src = "model Base\n  parameter Real R = 100;\n  parameter Real C = 0.001;\n  Real free;\nend Base;\n\nmodel Derived\n  extends Base;\n  parameter Real extra = 42;\nend Derived;\n";
        upsert_test(&mut engine, DocumentId::new(1), src);

        let members = engine
            .inherited_members_typed("Derived")
            .expect("complete declarations");
        let by_name: HashMap<&str, &InheritedMember> =
            members.iter().map(|m| (m.name.as_str(), m)).collect();

        // Inherited parameter values come through the extends chain.
        assert_eq!(
            by_name["R"].default_value.as_deref(),
            Some("100"),
            "R from Base should carry its default"
        );
        assert_eq!(
            by_name["C"].default_value.as_deref(),
            Some("0.001"),
            "C from Base should carry its default"
        );
        // Local Derived members.
        assert_eq!(
            by_name["extra"].default_value.as_deref(),
            Some("42"),
            "Derived.extra has its own default"
        );
        // Free variables (no binding) report None.
        assert!(
            by_name["free"].default_value.is_none(),
            "free has no default: {:?}",
            by_name["free"].default_value
        );
    }
}
