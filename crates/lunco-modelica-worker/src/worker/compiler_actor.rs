//! Single-owner native Rumoca session actor.
//!
//! Source-root installation mutates Rumoca's session, so it shares one FIFO
//! mailbox with every compile request. The simulation worker sends immutable
//! source units and commits returned artifacts on its own ordered lane.

use super::{
    BackendCompileResult, CompileUnit, CompiledArtifactCache, ModelicaCompiler, PreparedSourceRoot,
    WorkerPreparationResult, compile_shared,
};
use crossbeam_channel::{Receiver, Sender};
use std::num::NonZeroUsize;
use std::thread::JoinHandle;

pub(super) enum CompilerCompletion {
    Interface {
        id: u64,
        artifact: BackendCompileResult,
    },
    Batch {
        id: u64,
        reply: Sender<Result<lunco_modelica_runtime::ModelicaBatchArtifact, String>>,
        outcome: Result<lunco_modelica_runtime::ModelicaBatchArtifact, String>,
    },
    Compile {
        id: u64,
        artifact: BackendCompileResult,
    },
    SourceRoot {
        id: u64,
        source_root_operation_id: u64,
        commit: SourceRootCommit,
    },
    SourceRootUnload {
        id: u64,
        root_id: String,
        source_root_operation_id: u64,
        removed: bool,
        error: Option<String>,
        library_revision: u64,
    },
}

pub(super) struct SourceRootCommit {
    pub root_id: String,
    pub namespaces: Vec<String>,
    pub sources: Vec<lunco_modelica_ast::resource_uri::SourceFileFacts>,
    pub documents: Vec<lunco_modelica_ast::resource_uri::SourceFileSnapshot>,
    pub error: Option<String>,
    pub inserted_file_count: usize,
    pub parsed_file_count: usize,
    pub library_revision: u64,
}

enum Request {
    PrepareInterface {
        id: u64,
        model_name: String,
        unit: CompileUnit,
        doc_uri: String,
        library_gen: u64,
    },
    CompileBatch {
        id: u64,
        model_name: String,
        unit: CompileUnit,
        doc_uri: String,
        library_gen: u64,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        reply: Sender<Result<lunco_modelica_runtime::ModelicaBatchArtifact, String>>,
    },
    CompileAsync {
        id: u64,
        model_name: String,
        unit: CompileUnit,
        doc_uri: String,
        library_gen: u64,
    },
    InstallSourceRoot {
        id: u64,
        source_root_operation_id: u64,
        prepared: PreparedSourceRoot,
    },
    UnloadSourceRoot {
        id: u64,
        root_id: String,
        source_root_operation_id: u64,
    },
}

pub(super) struct CompilerActor {
    tx: Option<Sender<Request>>,
    next_id: u64,
    thread: Option<JoinHandle<()>>,
}

impl CompilerActor {
    pub(super) fn new(
        results: Sender<WorkerPreparationResult>,
        cache_capacity: NonZeroUsize,
        disk_limits: Option<super::ModelicaArtifactDiskLimits>,
        hooks: lunco_hooks::HookRegistry,
    ) -> Result<Self, String> {
        if let Some(limits) = disk_limits {
            limits.validate()?;
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        let thread = std::thread::Builder::new()
            .name("modelica-rumoca-owner".to_owned())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || compiler_actor_loop(rx, results, cache_capacity, disk_limits, hooks))
            .map_err(|error| format!("cannot start Modelica compiler actor: {error}"))?;
        Ok(Self {
            tx: Some(tx),
            next_id: 1,
            thread: Some(thread),
        })
    }

    pub(super) fn submit_interface(
        &mut self,
        model_name: String,
        unit: CompileUnit,
        doc_uri: String,
        library_gen: u64,
    ) -> Result<u64, String> {
        let id = self.allocate_id()?;
        self.sender()
            .send(Request::PrepareInterface {
                id,
                model_name,
                unit,
                doc_uri,
                library_gen,
            })
            .map_err(|_| "Rumoca compiler actor is unavailable".to_owned())?;
        Ok(id)
    }

    pub(super) fn submit_compile(
        &mut self,
        model_name: String,
        unit: CompileUnit,
        doc_uri: String,
        library_gen: u64,
    ) -> Result<u64, String> {
        let id = self.allocate_id()?;
        self.sender()
            .send(Request::CompileAsync {
                id,
                model_name,
                unit,
                doc_uri,
                library_gen,
            })
            .map_err(|_| "Rumoca compiler actor is unavailable".to_owned())?;
        Ok(id)
    }

    pub(super) fn submit_batch(
        &mut self,
        model_name: String,
        mut unit: CompileUnit,
        doc_uri: String,
        library_gen: u64,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        reply: Sender<Result<lunco_modelica_runtime::ModelicaBatchArtifact, String>>,
    ) -> Result<u64, String> {
        let id = self.allocate_id()?;
        unit.project_edit_interface = false;
        self.sender()
            .send(Request::CompileBatch {
                id,
                model_name,
                unit,
                doc_uri,
                library_gen,
                cancel,
                reply,
            })
            .map_err(|_| "Rumoca compiler actor is unavailable".to_owned())?;
        Ok(id)
    }

    pub(super) fn submit_source_root(
        &mut self,
        prepared: PreparedSourceRoot,
        source_root_operation_id: u64,
    ) -> Result<u64, (String, PreparedSourceRoot)> {
        let id = match self.allocate_id() {
            Ok(id) => id,
            Err(error) => return Err((error, prepared)),
        };
        match self.sender().send(Request::InstallSourceRoot {
            id,
            source_root_operation_id,
            prepared,
        }) {
            Ok(()) => Ok(id),
            Err(error) => match error.0 {
                Request::InstallSourceRoot { prepared, .. } => {
                    Err(("Rumoca compiler actor is unavailable".to_owned(), prepared))
                }
                _ => unreachable!("the failed request was a source-root install"),
            },
        }
    }

    pub(super) fn submit_source_root_unload(
        &mut self,
        root_id: String,
        source_root_operation_id: u64,
    ) -> Result<u64, String> {
        let id = self.allocate_id()?;
        self.sender()
            .send(Request::UnloadSourceRoot {
                id,
                root_id,
                source_root_operation_id,
            })
            .map_err(|_| "Rumoca compiler actor is unavailable".to_owned())?;
        Ok(id)
    }

    fn sender(&self) -> &Sender<Request> {
        self.tx
            .as_ref()
            .expect("compiler actor sender is present until drop")
    }

    fn allocate_id(&mut self) -> Result<u64, String> {
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .ok_or_else(|| "Rumoca compiler operation identity exhausted".to_owned())?;
        Ok(id)
    }
}

impl Drop for CompilerActor {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                bevy::log::error!("[modelica-runtime] Rumoca compiler actor panicked on shutdown");
            }
        }
    }
}

fn compiler_actor_loop(
    rx: Receiver<Request>,
    results: Sender<WorkerPreparationResult>,
    cache_capacity: NonZeroUsize,
    disk_limits: Option<super::ModelicaArtifactDiskLimits>,
    hooks: lunco_hooks::HookRegistry,
) {
    let mut compiler: Option<ModelicaCompiler> = None;
    let mut compiled_artifacts = CompiledArtifactCache::new(cache_capacity, hooks);
    if let Some(limits) = disk_limits {
        compiled_artifacts.enable_disk(limits);
    }
    let mut terminal_error: Option<String> = None;

    while let Ok(request) = rx.recv() {
        match request {
            Request::CompileBatch {
                id,
                model_name,
                unit,
                doc_uri,
                library_gen,
                cancel,
                reply,
            } => {
                let outcome = if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                    Err("batch compilation cancelled".to_owned())
                } else {
                    let outcome = compile_artifact(
                        &mut compiler,
                        &mut compiled_artifacts,
                        &mut terminal_error,
                        &model_name,
                        unit,
                        &doc_uri,
                        library_gen,
                    )
                    .outcome;
                    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                        Err("batch compilation cancelled".to_owned())
                    } else {
                        outcome.map(|artifact| lunco_modelica_runtime::ModelicaBatchArtifact {
                            dae: artifact.compiled.dae.clone(),
                            source_content: artifact.source_content,
                            structural_overrides: artifact.structural_overrides,
                        })
                    }
                };
                if results
                    .send(WorkerPreparationResult::Compiler(
                        CompilerCompletion::Batch { id, reply, outcome },
                    ))
                    .is_err()
                {
                    return;
                }
            }
            Request::PrepareInterface {
                id,
                model_name,
                unit,
                doc_uri,
                library_gen,
            } => {
                let artifact = compile_artifact(
                    &mut compiler,
                    &mut compiled_artifacts,
                    &mut terminal_error,
                    &model_name,
                    unit,
                    &doc_uri,
                    library_gen,
                );
                if results
                    .send(WorkerPreparationResult::Compiler(
                        CompilerCompletion::Interface { id, artifact },
                    ))
                    .is_err()
                {
                    return;
                }
            }
            Request::CompileAsync {
                id,
                model_name,
                unit,
                doc_uri,
                library_gen,
            } => {
                let artifact = compile_artifact(
                    &mut compiler,
                    &mut compiled_artifacts,
                    &mut terminal_error,
                    &model_name,
                    unit,
                    &doc_uri,
                    library_gen,
                );
                if results
                    .send(WorkerPreparationResult::Compiler(
                        CompilerCompletion::Compile { id, artifact },
                    ))
                    .is_err()
                {
                    bevy::log::error!("[modelica-runtime] Rumoca compile result dropped id={id}");
                    return;
                }
            }
            Request::InstallSourceRoot {
                id,
                source_root_operation_id,
                prepared,
            } => {
                let commit = install_source_root(
                    &mut compiler,
                    &mut compiled_artifacts,
                    &mut terminal_error,
                    prepared,
                );
                if results
                    .send(WorkerPreparationResult::Compiler(
                        CompilerCompletion::SourceRoot {
                            id,
                            source_root_operation_id,
                            commit,
                        },
                    ))
                    .is_err()
                {
                    bevy::log::error!(
                        "[modelica-runtime] Rumoca source-root result dropped id={id}"
                    );
                    return;
                }
            }
            Request::UnloadSourceRoot {
                id,
                root_id,
                source_root_operation_id,
            } => {
                let (removed, error, library_revision) = unload_source_root(
                    &mut compiler,
                    &mut compiled_artifacts,
                    &mut terminal_error,
                    &root_id,
                );
                if results
                    .send(WorkerPreparationResult::Compiler(
                        CompilerCompletion::SourceRootUnload {
                            id,
                            root_id,
                            source_root_operation_id,
                            removed,
                            error,
                            library_revision,
                        },
                    ))
                    .is_err()
                {
                    bevy::log::error!(
                        "[modelica-runtime] Rumoca source-root unload result dropped id={id}"
                    );
                    return;
                }
            }
        }
    }
}

fn compile_artifact(
    compiler: &mut Option<ModelicaCompiler>,
    compiled_artifacts: &mut CompiledArtifactCache,
    terminal_error: &mut Option<String>,
    model_name: &str,
    unit: CompileUnit,
    doc_uri: &str,
    library_gen: u64,
) -> BackendCompileResult {
    let started = web_time::Instant::now();
    if let Some(error) = terminal_error {
        return BackendCompileResult {
            unit,
            outcome: Err(format!("Rumoca compiler actor faulted: {error}")),
            diagnostics: Vec::new(),
            library_revision: 0,
        };
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let compiler = compiler.get_or_insert_with(ModelicaCompiler::new);

        let outcome = compile_shared(
            compiled_artifacts,
            compiler,
            model_name,
            &unit,
            doc_uri,
            library_gen,
        );
        let diagnostics = if outcome.is_err() {
            compiler.take_compile_diagnostics(model_name, doc_uri)
        } else {
            Vec::new()
        };
        let library_revision = compiler.library_revision();
        compiler.clear_user_documents();
        (outcome, diagnostics, library_revision)
    }));
    let (outcome, diagnostics, library_revision) = match outcome {
        Ok(result) => result,
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            let fault = format!("compile `{model_name}` panicked: {message}");
            *terminal_error = Some(fault.clone());
            *compiler = None;
            compiled_artifacts.clear();
            (Err(fault), Vec::new(), 0)
        }
    };
    let elapsed = started.elapsed();
    if elapsed > std::time::Duration::from_secs(2) {
        bevy::log::warn!(
            "[modelica-runtime] Rumoca compile `{model_name}` took {elapsed:?} on the compiler actor"
        );
    } else {
        bevy::log::debug!(
            "[modelica-runtime] Rumoca compile `{model_name}` completed in {elapsed:?}"
        );
    }
    BackendCompileResult {
        unit,
        outcome,
        diagnostics,
        library_revision,
    }
}

fn install_source_root(
    compiler: &mut Option<ModelicaCompiler>,
    compiled_artifacts: &mut CompiledArtifactCache,
    terminal_error: &mut Option<String>,
    prepared: PreparedSourceRoot,
) -> SourceRootCommit {
    let root_id = prepared.source_set_id().to_owned();
    let started = web_time::Instant::now();
    if let Some(error) = terminal_error {
        return SourceRootCommit {
            root_id,
            namespaces: Vec::new(),
            sources: Vec::new(),
            documents: Vec::new(),
            error: Some(format!("Rumoca compiler actor faulted: {error}")),
            inserted_file_count: 0,
            parsed_file_count: 0,
            library_revision: 0,
        };
    }
    let documents = prepared.source_snapshots();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        compiler
            .get_or_insert_with(ModelicaCompiler::new)
            .install_source_root(prepared)
    }));
    let commit = match result {
        Ok(report) => {
            let error = (!report.diagnostics.is_empty()).then(|| report.diagnostics.join("; "));
            let compiler = compiler
                .as_ref()
                .expect("source-root installation initializes the compiler");
            if report.inserted_file_count > 0 {
                compiled_artifacts.clear();
            }
            SourceRootCommit {
                root_id: root_id.clone(),
                documents: if error.is_none() {
                    documents
                } else {
                    Vec::new()
                },
                sources: if error.is_none() {
                    compiler.source_root_source_facts(&root_id)
                } else {
                    Vec::new()
                },
                namespaces: if error.is_none() {
                    compiler.source_root_namespaces(&root_id)
                } else {
                    Vec::new()
                },
                error,
                inserted_file_count: report.inserted_file_count,
                parsed_file_count: report.parsed_file_count,
                library_revision: compiler.library_revision(),
            }
        }
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            let fault = format!("source-root `{root_id}` installation panicked: {message}");
            *terminal_error = Some(fault.clone());
            *compiler = None;
            compiled_artifacts.clear();
            SourceRootCommit {
                root_id: root_id.clone(),
                namespaces: Vec::new(),
                sources: Vec::new(),
                documents: Vec::new(),
                error: Some(fault),
                inserted_file_count: 0,
                parsed_file_count: 0,
                library_revision: 0,
            }
        }
    };
    let elapsed = started.elapsed();
    if elapsed > std::time::Duration::from_secs(2) {
        bevy::log::warn!(
            "[modelica-runtime] Rumoca source-root `{root_id}` install took {elapsed:?}"
        );
    } else {
        bevy::log::debug!(
            "[modelica-runtime] Rumoca source-root `{root_id}` installed in {elapsed:?}"
        );
    }
    commit
}

fn unload_source_root(
    compiler: &mut Option<ModelicaCompiler>,
    compiled_artifacts: &mut CompiledArtifactCache,
    terminal_error: &mut Option<String>,
    root_id: &str,
) -> (bool, Option<String>, u64) {
    if let Some(error) = terminal_error {
        return (
            false,
            Some(format!("Rumoca compiler actor faulted: {error}")),
            0,
        );
    }
    let Some(session) = compiler.as_mut() else {
        return (false, None, 0);
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session.remove_source_root(root_id)
    }));
    match result {
        Ok(removed) => {
            if removed {
                compiled_artifacts.clear();
            }
            (removed, None, session.library_revision())
        }
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            let fault = format!("source-root `{root_id}` removal panicked: {message}");
            *terminal_error = Some(fault.clone());
            *compiler = None;
            compiled_artifacts.clear();
            (false, Some(fault), 0)
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn source_root_and_compile_share_one_fifo_owner() {
        let (results_tx, results_rx) = crossbeam_channel::unbounded();
        let mut actor = CompilerActor::new(
            results_tx,
            NonZeroUsize::new(2).unwrap(),
            None,
            Default::default(),
        )
        .expect("test compiler actor");
        let root_id = actor
            .submit_source_root(
                PreparedSourceRoot::prepare(
                    "actor-test-root",
                    "inline actor test",
                    vec![(
                        "ActorLibrary/Rate.mo".into(),
                        "within ActorLibrary;\nmodel Rate\n  output Real y;\nequation\n  y = 1;\nend Rate;\n".into(),
                    )],
                    Vec::new(),
                ),
                1,
            )
            .unwrap_or_else(|_| panic!("source-root operation should be admitted"));
        let compile_id = actor
            .submit_compile(
                "ActorCompileProbe".into(),
                super::super::assemble_compile_unit(
                    "model ActorCompileProbe\n  ActorLibrary.Rate rate;\n  Real x(start=0);\nequation\n  der(x) = rate.y;\nend ActorCompileProbe;\n",
                    Vec::new(),
                ),
                "ActorCompileProbe.mo".into(),
                0,
            )
            .unwrap_or_else(|_| panic!("compile operation should be admitted"));

        match results_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("source-root result should arrive")
        {
            WorkerPreparationResult::Compiler(CompilerCompletion::SourceRoot {
                id,
                source_root_operation_id,
                commit,
            }) => {
                assert_eq!(id, root_id);
                assert_eq!(source_root_operation_id, 1);
                assert_eq!(commit.root_id, "actor-test-root");
                assert_eq!(commit.inserted_file_count, 1);
                assert_eq!(commit.namespaces, vec!["ActorLibrary"]);
                assert_eq!(commit.error, None);
            }
            _ => panic!("source-root result must precede the later compile result"),
        }
        match results_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("compile result should arrive")
        {
            WorkerPreparationResult::Compiler(CompilerCompletion::Compile { id, artifact }) => {
                assert_eq!(id, compile_id);
                if let Err(error) = artifact.outcome {
                    panic!("Modelica actor compile failed: {error}");
                }
                assert!(artifact.unit.source.contains("ActorCompileProbe"));
            }
            _ => panic!("compile result must follow source-root installation"),
        }
        let unload_id = actor
            .submit_source_root_unload("actor-test-root".into(), 2)
            .expect("source-root unload should be admitted");
        match results_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("source-root unload result should arrive")
        {
            WorkerPreparationResult::Compiler(CompilerCompletion::SourceRootUnload {
                id,
                root_id,
                source_root_operation_id,
                removed,
                error,
                ..
            }) => {
                assert_eq!(id, unload_id);
                assert_eq!(root_id, "actor-test-root");
                assert_eq!(source_root_operation_id, 2);
                assert!(removed);
                assert_eq!(error, None);
            }
            _ => panic!("unload result must follow the earlier compile result"),
        }
    }
}
