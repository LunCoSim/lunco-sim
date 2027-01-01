//! Native dataset provisioning executor. Application Rhai chooses the plan;
//! Rust owns authorization, bounded worker admission and publication leases.

use bevy::prelude::*;
use lunco_assets_datasets::{CancelDataset, ProcessDataset, RequestDataset};
use lunco_core::{on_command, register_commands};

#[cfg(not(target_arch = "wasm32"))]
pub use crate::provision_plan::{DATASET_PLAN_HOOK, DATASET_START_HOOK, DatasetPlanPolicy};
#[cfg(not(target_arch = "wasm32"))]
pub use lunco_assets_download::download::ASSET_DOWNLOAD_PREPARE_HOOK;

/// Ordered owner boundary for supplying the application policy before admission.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct DatasetPlanAdmission;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use crate::provision_plan::{
        Intent, Request, Startable, Step, plan_requests, select_starting, startable,
    };
    use lunco_assets_datasets::{
        DatasetEntry, DatasetInstalled, DatasetRegistry, DatasetScope, DatasetScopeRemoved,
        DatasetState, SceneDatasetRequirements, dataset_state_changed,
    };
    use lunco_assets_download::download::{
        DownloadControl, DownloadError, DownloadPhase, download_source,
    };
    use lunco_core_runtime::{AsyncWorkAdmission, AsyncWorkKey, AsyncWorkKind, AsyncWorkRejection};
    use std::{
        collections::{BTreeMap, HashMap, VecDeque},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    #[derive(Default)]
    struct WorkerProgress {
        state: Option<DatasetState>,
        inputs: Option<Vec<lunco_assets_datasets::DatasetInput>>,
        transfers: BTreeMap<String, SourceProgress>,
    }
    #[derive(Default)]
    struct SourceProgress {
        done: u64,
        total: u64,
        rate: u64,
        complete: bool,
    }

    impl WorkerProgress {
        fn transfer_state(&mut self, source: &str, detail: Option<String>) {
            let active = self
                .transfers
                .values()
                .filter(|source| !source.complete)
                .count();
            let bytes_done = self
                .transfers
                .values()
                .fold(0u64, |sum, source| sum.saturating_add(source.done));
            let bytes_total = if self
                .transfers
                .values()
                .any(|source| !source.complete && source.total == 0)
            {
                0
            } else {
                self.transfers.values().fold(0u64, |sum, source| {
                    sum.saturating_add(source.total.max(source.done))
                })
            };
            let bytes_per_second = self
                .transfers
                .values()
                .fold(0u64, |sum, source| sum.saturating_add(source.rate));
            self.state = Some(DatasetState::Downloading {
                source: if self.transfers.len() > 1 {
                    format!(
                        "{active} of {} source files remaining",
                        self.transfers.len()
                    )
                } else {
                    source.to_owned()
                },
                bytes_done,
                bytes_total,
                bytes_per_second,
                detail: detail.map(|detail| {
                    if self.transfers.len() > 1 {
                        format!("{source}: {detail}")
                    } else {
                        detail
                    }
                }),
            });
        }
    }
    type StatusSlot = Arc<Mutex<WorkerProgress>>;

    struct WorkerResult {
        state: DatasetState,
        available: Option<bool>,
    }
    struct Operation {
        request: Request,
        network: bool,
        sources: Vec<std::path::PathBuf>,
        key: Option<AsyncWorkKey>,
        cancel: Arc<AtomicBool>,
        status: StatusSlot,
        result: crossbeam_channel::Receiver<WorkerResult>,
    }

    #[derive(Resource)]
    struct DatasetRuntime {
        pending: VecDeque<Request>,
        active: HashMap<String, Operation>,
        retiring: Vec<Operation>,
        commit_gate: Arc<Mutex<()>>,
        processors: lunco_assets_processing::process::ProcessorRegistry,
        network_pool: Option<(usize, Arc<rayon::ThreadPool>)>,
        revision: u64,
        sequence: u64,
        last_admission: Option<(u64, u64, usize, (Option<usize>, Option<usize>), Vec<String>)>,
    }
    impl Default for DatasetRuntime {
        fn default() -> Self {
            Self {
                pending: VecDeque::new(),
                active: HashMap::new(),
                retiring: Vec::new(),
                commit_gate: Arc::new(Mutex::new(())),
                processors: lunco_assets_processing::process::ProcessorRegistry::builtin(),
                network_pool: None,
                revision: 0,
                sequence: 0,
                last_admission: None,
            }
        }
    }
    impl DatasetRuntime {
        fn changed(&mut self) {
            self.revision = self.revision.wrapping_add(1);
        }
        fn stop(operation: &Operation, admission: &mut AsyncWorkAdmission) {
            operation.cancel.store(true, Ordering::Release);
            if let Some(key) = operation.key {
                admission.cancel_queued(key);
            }
        }
        fn retire(&mut self, scopes: &[DatasetScope], admission: &mut AsyncWorkAdmission) {
            self.pending
                .retain(|job| !scopes.contains(&job.entry.scope));
            {
                let _gate = self
                    .commit_gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let ids: Vec<_> = self
                    .active
                    .iter()
                    .filter(|(_, op)| scopes.contains(&op.request.entry.scope))
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in ids {
                    if let Some(op) = self.active.remove(&id) {
                        Self::stop(&op, admission);
                        self.retiring.push(op);
                    }
                }
            }
            self.changed();
        }
    }

    fn report_phase(commands: &mut Commands, entry: &DatasetEntry, state: &DatasetState) {
        let event = dataset_state_changed(&entry.id, &entry.name, state);
        if !matches!(state, DatasetState::Failed(_)) {
            let detail = match state {
                DatasetState::Missing => "Not downloaded".into(),
                DatasetState::Queued => "Queued; waiting for an execution slot".into(),
                DatasetState::Downloading { source, detail, .. } => detail
                    .clone()
                    .unwrap_or_else(|| format!("Downloading source: {source}")),
                DatasetState::Processing { kind } => format!("Preparing: {kind}"),
                DatasetState::Cancelling => "Stopping preparation".into(),
                DatasetState::Installed => "Data ready".into(),
                DatasetState::Cancelled => {
                    "Cancelled; available to resume in Settings > Data & libraries".into()
                }
                DatasetState::Failed(_) => unreachable!(),
            };
            let message = format!("{}: {detail}", entry.name);
            commands.queue(move |world: &mut World| {
                if let Some(mut status) =
                    world.get_resource_mut::<lunco_status_core::status_bus::StatusBus>()
                {
                    status.push(
                        "datasets",
                        lunco_status_core::status_bus::StatusLevel::Info,
                        message,
                    );
                }
            });
        } else if let DatasetState::Failed(error) = state {
            warn!("[datasets] '{}' failed: {error}", entry.id);
        }
        commands.trigger(event);
    }

    fn apply_state(
        registry: &mut DatasetRegistry,
        id: &str,
        state: DatasetState,
        commands: &mut Commands,
    ) {
        let phase_changed = registry.state(id).is_some_and(|previous| {
            previous.kind() != state.kind()
                || match (previous, &state) {
                    (
                        DatasetState::Downloading {
                            source: a,
                            detail: ad,
                            ..
                        },
                        DatasetState::Downloading {
                            source: b,
                            detail: bd,
                            ..
                        },
                    ) => a != b || ad != bd,
                    (DatasetState::Processing { .. } | DatasetState::Failed(_), _) => {
                        previous != &state
                    }
                    _ => false,
                }
        });
        if !registry.set_state(id, state.clone()) {
            return;
        }
        if let Some(entry) = registry.entry(id) {
            if phase_changed {
                report_phase(commands, entry, &state);
            }
            if state.is_installed() {
                commands.trigger(DatasetInstalled {
                    id: entry.id.clone(),
                    scope: entry.scope.clone(),
                });
            }
        }
    }

    #[on_command(RequestDataset)]
    fn on_request_dataset(
        trigger: On<RequestDataset>,
        mut registry: ResMut<DatasetRegistry>,
        mut runtime: ResMut<DatasetRuntime>,
        mut commands: Commands,
    ) -> Result<lunco_command_contracts::Ack, String> {
        let id = &trigger.event().id;
        let entry = registry
            .entry(id)
            .cloned()
            .ok_or_else(|| format!("dataset is not declared: {id}"))?;
        if !registry.request(id) {
            return Err(format!("dataset '{id}' is already installed or active"));
        }
        registry.set_state(id, DatasetState::Queued);
        report_phase(&mut commands, &entry, &DatasetState::Queued);
        runtime
            .pending
            .push_back(Request::new(entry, Intent::Obtain));
        runtime.changed();
        Ok(lunco_command_contracts::Ack::new(
            lunco_command_contracts::OpId::new(),
        ))
    }

    #[on_command(ProcessDataset)]
    fn on_process_dataset(
        trigger: On<ProcessDataset>,
        mut registry: ResMut<DatasetRegistry>,
        mut runtime: ResMut<DatasetRuntime>,
        mut commands: Commands,
    ) -> Result<lunco_command_contracts::Ack, String> {
        let id = &trigger.event().id;
        let entry = registry
            .entry(id)
            .cloned()
            .ok_or_else(|| format!("dataset is not declared: {id}"))?;
        if !registry.process(id) {
            return Err(format!(
                "dataset '{id}' is active or has no preparation recipe"
            ));
        }
        registry.set_state(id, DatasetState::Queued);
        report_phase(&mut commands, &entry, &DatasetState::Queued);
        runtime.pending.push_back(Request::new(
            entry,
            Intent::Prepare {
                force: trigger.event().force,
            },
        ));
        runtime.changed();
        Ok(lunco_command_contracts::Ack::new(
            lunco_command_contracts::OpId::new(),
        ))
    }

    #[on_command(CancelDataset)]
    fn on_cancel_dataset(
        trigger: On<CancelDataset>,
        mut registry: ResMut<DatasetRegistry>,
        mut runtime: ResMut<DatasetRuntime>,
        mut admission: ResMut<AsyncWorkAdmission>,
        mut commands: Commands,
    ) -> Result<lunco_command_contracts::Ack, String> {
        let id = &trigger.event().id;
        let entry = registry
            .entry(id)
            .cloned()
            .ok_or_else(|| format!("dataset is not declared: {id}"))?;
        if !registry.cancel(id) {
            return Err(format!("dataset '{id}' has no cancellable operation"));
        }
        if let Some(op) = runtime.active.get(id) {
            DatasetRuntime::stop(op, &mut admission);
            report_phase(&mut commands, &entry, &DatasetState::Cancelling);
        } else {
            runtime.pending.retain(|job| job.entry.id != *id);
            apply_state(&mut registry, id, DatasetState::Cancelled, &mut commands);
        }
        runtime.changed();
        Ok(lunco_command_contracts::Ack::new(
            lunco_command_contracts::OpId::new(),
        ))
    }
    register_commands!(on_request_dataset, on_process_dataset, on_cancel_dataset);

    fn on_twin_closed(
        event: On<lunco_workspace::TwinClosed>,
        mut registry: ResMut<DatasetRegistry>,
        mut runtime: ResMut<DatasetRuntime>,
        mut admission: ResMut<AsyncWorkAdmission>,
        mut commands: Commands,
    ) {
        let scopes = registry.scopes_for_root(&event.root);
        runtime.retire(&scopes, &mut admission);
        for scope in scopes {
            registry.forget_scope(&scope);
            commands.trigger(DatasetScopeRemoved { scope });
        }
    }
    fn on_retire_scope(
        event: On<lunco_assets_datasets::RetireDatasetScope>,
        mut registry: ResMut<DatasetRegistry>,
        mut runtime: ResMut<DatasetRuntime>,
        mut admission: ResMut<AsyncWorkAdmission>,
        mut commands: Commands,
    ) {
        runtime.retire(std::slice::from_ref(&event.scope), &mut admission);
        registry.forget_scope(&event.scope);
        commands.trigger(DatasetScopeRemoved {
            scope: event.scope.clone(),
        });
    }

    fn cancelled(cancel: &AtomicBool) -> bool {
        cancel.load(Ordering::Acquire)
    }

    fn download_phase(status: &StatusSlot, id: &str, source: &str, phase: DownloadPhase) {
        let Ok(mut slot) = status.lock() else {
            return;
        };
        let Some(progress) = slot.transfers.get_mut(id) else {
            return;
        };
        progress.rate = 0;
        let detail = match phase {
            DownloadPhase::WaitingForSource => "Waiting for shared source".into(),
            DownloadPhase::Connecting { attempt, offset } => {
                progress.done = offset;
                format!("Connecting · attempt {attempt}")
            }
            DownloadPhase::Retrying {
                attempt,
                delay,
                detail,
            } => format!(
                "Attempt {attempt}: {detail}; retry in {:.1}s",
                delay.as_secs_f64()
            ),
            DownloadPhase::Verifying => "Verifying checksum".into(),
            DownloadPhase::Installing => "Installing verified source".into(),
        };
        slot.transfer_state(source, Some(detail));
    }

    fn acquire(
        entry: &DatasetEntry,
        ids: &[String],
        settings: &lunco_settings::DownloadSettings,
        status: &StatusSlot,
        cancel: &Arc<AtomicBool>,
        commit_gate: &Arc<Mutex<()>>,
        pool: &rayon::ThreadPool,
        policy: &Arc<lunco_hooks::RegisteredHook>,
    ) -> Result<(), String> {
        let root = entry.scope.local_cache_root();
        let inputs = Mutex::new(entry.inputs.clone());
        let work = ids
            .iter()
            .map(|id| {
                let spec = entry
                    .source_spec(id)
                    .ok_or_else(|| format!("retired declared source '{id}'"))?;
                Ok((id, spec))
            })
            .collect::<Result<Vec<_>, String>>()?;
        {
            let mut slot = status
                .lock()
                .map_err(|_| "dataset progress channel poisoned")?;
            slot.transfers = ids
                .iter()
                .map(|id| (id.clone(), SourceProgress::default()))
                .collect();
        }
        let errors = Mutex::new(BTreeMap::new());
        // This pool is exclusively for transfers, bounded globally across every
        // dataset. The coordinator is outside the pool, never a compute worker.
        pool.scope(|scope| {
            for (id, spec) in work {
                let (root, inputs, errors) = (&root, &inputs, &errors);
                scope.spawn(move |_| {
                    let result = (|| -> Result<(), String> {
                        if cancelled(cancel) {
                            return Err("cancelled".into());
                        }
                        let mut last = std::time::Instant::now();
                        let mut last_bytes = 0;
                        let mut first = true;
                        let control = DownloadControl {
                            policy: Some(policy.clone()),
                            phase: Some(Box::new(move |source, phase| {
                                download_phase(status, id, source, phase)
                            })),
                            progress: Some(Box::new(move |source, done, total| {
                                let elapsed = last.elapsed();
                                if !first
                                    && elapsed < std::time::Duration::from_millis(250)
                                    && done != total
                                    && done >= last_bytes
                                {
                                    return;
                                }
                                let delta = done.saturating_sub(last_bytes);
                                let rate = if first || elapsed.is_zero() {
                                    0
                                } else {
                                    (delta as f64 / elapsed.as_secs_f64()) as u64
                                };
                                first = false;
                                last = std::time::Instant::now();
                                last_bytes = done;
                                if let Ok(mut slot) = status.lock() {
                                    if let Some(progress) = slot.transfers.get_mut(id) {
                                        progress.done = done;
                                        progress.total = total;
                                        progress.rate = rate;
                                    }
                                    slot.transfer_state(source, None);
                                }
                            })),
                            extracting: Some(Box::new(move |entries| {
                                if let Ok(mut slot) = status.lock() {
                                    slot.transfer_state(
                                        &spec.name,
                                        Some(format!("Extracting archive ({entries} entries)")),
                                    );
                                }
                            })),
                            cancel: Some(cancel.clone()),
                            commit_gate: Some(commit_gate.clone()),
                        };
                        match download_source(
                            spec,
                            &format!("{}/{}", entry.key, id),
                            settings,
                            control,
                            if matches!(entry.scope, DatasetScope::Engine) {
                                None
                            } else {
                                Some(root)
                            },
                        ) {
                            Ok(()) => {}
                            Err(DownloadError::Cancelled) => return Err("cancelled".into()),
                            Err(error) => return Err(error.to_string()),
                        }
                        let mut inputs =
                            inputs.lock().map_err(|_| "dataset input facts poisoned")?;
                        let input = inputs
                            .iter_mut()
                            .find(|input| input.id == *id)
                            .ok_or("source absent from admitted input facts")?;
                        input.state = lunco_assets_datasets::DatasetInputState::Ready;
                        let mut slot = status
                            .lock()
                            .map_err(|_| "dataset progress channel poisoned")?;
                        slot.inputs = Some(inputs.clone());
                        Ok(())
                    })();
                    if let Ok(mut slot) = status.lock() {
                        if let Some(progress) = slot.transfers.get_mut(id) {
                            progress.complete = true;
                            progress.rate = 0;
                        }
                        slot.transfer_state(&spec.name, None);
                    }
                    if let Err(error) = result {
                        errors
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(id.clone(), format!("{}: {error}", spec.name));
                    }
                });
            }
        });
        let errors = errors
            .into_inner()
            .map_err(|_| "dataset transfer results poisoned")?;
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.into_values().collect::<Vec<_>>().join("\n"))
        }
    }

    fn prepare(
        entry: &DatasetEntry,
        force: bool,
        budget: u64,
        processors: &lunco_assets_processing::process::ProcessorRegistry,
        status: &StatusSlot,
        cancel: &Arc<AtomicBool>,
        gate: &Arc<Mutex<()>>,
        hooks: &lunco_hooks::HookRegistry,
    ) -> Result<(), String> {
        let spec = &entry.spec;
        let process = spec
            .process
            .as_ref()
            .ok_or("missing admitted process declaration")?;
        let source =
            lunco_assets_datasets::source_cache_path(spec, &entry.scope.local_cache_root())
                .map_err(|e| e.to_string())?;
        let progress = status.clone();
        let control = lunco_assets_processing::process::ProcessControl::new(
            cancel.clone(),
            gate.clone(),
            hooks.clone(),
        )
        .with_force(force)
        .with_texture_decode_budget(budget)
        .with_progress(move |step| {
            if let Ok(mut slot) = progress.lock() {
                slot.state = Some(DatasetState::Processing {
                    kind: step.to_owned(),
                });
            }
        });
        let twin = match &entry.scope {
            DatasetScope::Twin { root, .. } => Some(root.as_path()),
            DatasetScope::Engine => None,
        };
        lunco_assets_processing::process::process_asset_with_registry(
            &source,
            process,
            &entry.scope.cache_root(spec.shared),
            twin,
            &control,
            processors,
        )
        .map_err(|e| format!("processing failed: {e}"))
    }

    fn run_worker(
        entry: DatasetEntry,
        step: Step,
        final_step: bool,
        settings: lunco_settings::DownloadSettings,
        network_pool: Option<Arc<rayon::ThreadPool>>,
        transfer_policy: Option<Arc<lunco_hooks::RegisteredHook>>,
        budget: u64,
        processors: lunco_assets_processing::process::ProcessorRegistry,
        status: StatusSlot,
        cancel: Arc<AtomicBool>,
        gate: Arc<Mutex<()>>,
        hooks: lunco_hooks::HookRegistry,
    ) -> WorkerResult {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let result = match &step {
                Step::Acquire(ids) => acquire(
                    &entry,
                    ids,
                    &settings,
                    &status,
                    &cancel,
                    &gate,
                    network_pool.as_deref().ok_or("missing transport pool")?,
                    transfer_policy
                        .as_ref()
                        .ok_or("missing application transfer policy")?,
                ),
                Step::Prepare { force } => prepare(
                    &entry,
                    *force,
                    budget,
                    &processors,
                    &status,
                    &cancel,
                    &gate,
                    &hooks,
                ),
            };
            if result.is_ok() && final_step {
                entry
                    .installed_artifact()?
                    .ok_or_else(|| entry.delivery_error())?;
            }
            result
        }))
        .unwrap_or_else(|_| Err("dataset worker panicked".into()));
        let state = match result {
            Ok(()) => DatasetState::Installed,
            Err(_) if cancelled(&cancel) => DatasetState::Cancelled,
            Err(error) => DatasetState::Failed(error),
        };
        let available = if state.is_installed() && final_step {
            Some(true)
        } else if !state.is_installed() {
            match entry.installed_artifact() {
                Ok(value) => Some(value.is_some()),
                Err(_) => Some(false),
            }
        } else {
            None
        };
        if !state.is_installed() || matches!(step, Step::Prepare { .. }) {
            if let Ok(inputs) = entry.inspect_inputs() {
                if let Ok(mut slot) = status.lock() {
                    slot.inputs = Some(inputs);
                }
            }
        }
        WorkerResult { state, available }
    }

    fn poll_result(op: &Operation) -> Option<WorkerResult> {
        match op.result.try_recv() {
            Ok(result) => Some(result),
            Err(crossbeam_channel::TryRecvError::Empty) => None,
            Err(crossbeam_channel::TryRecvError::Disconnected) => Some(WorkerResult {
                state: if cancelled(&op.cancel) {
                    DatasetState::Cancelled
                } else {
                    DatasetState::Failed("dataset worker exited without a result".into())
                },
                available: None,
            }),
        }
    }

    fn drain(
        mut runtime: ResMut<DatasetRuntime>,
        mut registry: ResMut<DatasetRegistry>,
        mut commands: Commands,
    ) {
        let count = runtime.retiring.len();
        runtime.retiring.retain(|op| poll_result(op).is_none());
        if count != runtime.retiring.len() {
            runtime.changed();
        }
        let mut finished = Vec::new();
        let mut input_facts_changed = false;
        let mut ids: Vec<_> = runtime.active.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let op = &runtime.active[&id];
            match op.status.lock() {
                Ok(mut slot) => {
                    if let Some(inputs) = slot.inputs.take() {
                        registry.set_inputs(&id, inputs);
                        input_facts_changed = true;
                    }
                    if let Some(state) = slot.state.take() {
                        apply_state(&mut registry, &id, state, &mut commands);
                    }
                }
                Err(_) => {
                    apply_state(
                        &mut registry,
                        &id,
                        DatasetState::Failed("dataset progress channel poisoned".into()),
                        &mut commands,
                    );
                }
            }
            if let Some(result) = poll_result(op) {
                finished.push((id, result));
            }
        }
        if input_facts_changed {
            runtime.changed();
        }
        for (id, result) in finished {
            let mut op = runtime
                .active
                .remove(&id)
                .expect("completed operation still owned");
            if let Some(available) = result.available {
                registry.set_available(&id, available);
            }
            if result.state.is_installed()
                && op
                    .request
                    .remaining
                    .as_ref()
                    .is_some_and(|steps| !steps.is_empty())
                && !cancelled(&op.cancel)
            {
                if let Some(entry) = registry.entry(&id) {
                    op.request.entry = entry.clone();
                }
                apply_state(&mut registry, &id, DatasetState::Queued, &mut commands);
                runtime.pending.push_back(op.request);
            } else {
                let state = if result.state.is_installed()
                    && op
                        .request
                        .remaining
                        .as_ref()
                        .is_some_and(|steps| !steps.is_empty())
                {
                    DatasetState::Cancelled
                } else {
                    result.state
                };
                apply_state(&mut registry, &id, state, &mut commands);
            }
            runtime.changed();
        }
    }

    fn decode_budget(
        entry: &DatasetEntry,
        processing: &lunco_settings::AssetProcessingSettings,
        workspace: Option<&lunco_workspace::WorkspaceResource>,
    ) -> Result<u64, String> {
        let manifest = match &entry.scope {
            DatasetScope::Engine => None,
            DatasetScope::Twin { root, .. } => workspace
                .and_then(|w| {
                    w.twins()
                        .find(|(_, twin)| &twin.root == root)
                        .map(|(_, twin)| twin)
                })
                .and_then(|twin| twin.manifest.as_ref()),
        };
        crate::settings::texture_decode_budget(
            processing,
            manifest.and_then(|m| m.setting(crate::settings::TWIN_TEXTURE_DECODE_MAX_BYTES)),
        )
    }

    /// Request the idle datasets that the `assets.provision.start` policy selects:
    /// the scene's files, and files that are on this computer and not prepared.
    fn start_idle(
        registry: Res<DatasetRegistry>,
        requirements: Option<Res<SceneDatasetRequirements>>,
        policy: Res<DatasetPlanPolicy>,
        mut asked: Local<Vec<Startable>>,
        mut commands: Commands,
    ) {
        if !registry.is_changed()
            && !policy.is_changed()
            && !requirements.as_ref().is_some_and(|r| r.is_changed())
        {
            return;
        }
        let idle = startable(&registry, requirements.as_deref());
        if idle == *asked && !policy.is_changed() {
            return;
        }
        match select_starting(&policy, &idle) {
            Ok(ids) => {
                for id in ids {
                    info!("[datasets] '{id}' starts by itself");
                    commands.trigger(RequestDataset { id });
                }
            }
            Err(error) => {
                warn!("[datasets] {error}");
                commands.trigger(lunco_assets_datasets::dataset_failed(error));
            }
        }
        *asked = idle;
    }

    fn admit(
        settings: Res<lunco_settings::DownloadSettings>,
        processing: Res<lunco_settings::AssetProcessingSettings>,
        workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
        requirements: Option<Res<SceneDatasetRequirements>>,
        policy: Res<DatasetPlanPolicy>,
        hooks: Res<lunco_hooks::HookRegistry>,
        mut admission: ResMut<AsyncWorkAdmission>,
        mut runtime: ResMut<DatasetRuntime>,
        mut registry: ResMut<DatasetRegistry>,
        mut commands: Commands,
    ) {
        if runtime.pending.is_empty() {
            return;
        }
        let required = requirements
            .as_ref()
            .map(|r| r.required().cloned().collect())
            .unwrap_or_default();
        let fingerprint = (
            runtime.revision,
            admission.capacity_revision(),
            settings.max_parallel_downloads,
            policy.identity(),
            required,
        );
        if runtime.last_admission.as_ref() == Some(&fingerprint) {
            return;
        }
        runtime.last_admission = Some(fingerprint);
        let plan = match plan_requests(
            &policy,
            &runtime.pending,
            &registry,
            requirements.as_deref(),
        ) {
            Ok(plan) => plan,
            Err(error) => {
                for request in runtime.pending.drain(..) {
                    apply_state(
                        &mut registry,
                        &request.entry.id,
                        DatasetState::Failed(error.clone()),
                        &mut commands,
                    );
                }
                return;
            }
        };
        runtime.pending = plan;
        let mut network_count = runtime
            .active
            .values()
            .chain(runtime.retiring.iter())
            .filter(|op| op.network)
            .count();
        let limit = settings.max_parallel_downloads.max(1);
        let mut index = 0;
        while index < runtime.pending.len() {
            let mut request = runtime.pending[index].clone();
            let Some(step) = request.remaining.as_mut().and_then(VecDeque::pop_front) else {
                unreachable!("validated plan stage")
            };
            let network = matches!(step, Step::Acquire(_));
            if network && network_count >= limit {
                index += 1;
                continue;
            }
            let sources: Vec<_> = match &step {
                Step::Acquire(ids) => ids
                    .iter()
                    .filter_map(|id| request.entry.source_destination(id))
                    .collect(),
                Step::Prepare { .. } => Vec::new(),
            };
            if network
                && runtime
                    .active
                    .values()
                    .chain(runtime.retiring.iter())
                    .any(|op| op.sources.iter().any(|source| sources.contains(source)))
            {
                index += 1;
                continue;
            }
            let network_pool = if network {
                if runtime
                    .network_pool
                    .as_ref()
                    .is_none_or(|(threads, _)| *threads != limit)
                {
                    // A settings change applies after existing transfers drain,
                    // so there is never a second unbounded pool.
                    if network_count > 0 {
                        index += 1;
                        continue;
                    }
                    match rayon::ThreadPoolBuilder::new()
                        .num_threads(limit)
                        .thread_name(|index| format!("LunCo transfer {index}"))
                        .build()
                    {
                        Ok(pool) => runtime.network_pool = Some((limit, Arc::new(pool))),
                        Err(error) => {
                            runtime.pending.remove(index);
                            apply_state(
                                &mut registry,
                                &request.entry.id,
                                DatasetState::Failed(format!(
                                    "could not start transport pool: {error}"
                                )),
                                &mut commands,
                            );
                            continue;
                        }
                    }
                }
                runtime.network_pool.as_ref().map(|(_, pool)| pool.clone())
            } else {
                None
            };
            request.started = true;
            let budget = if network {
                0
            } else {
                match decode_budget(&request.entry, &processing, workspace.as_deref()) {
                    Ok(budget) => budget,
                    Err(error) => {
                        runtime.pending.remove(index);
                        apply_state(
                            &mut registry,
                            &request.entry.id,
                            DatasetState::Failed(error),
                            &mut commands,
                        );
                        continue;
                    }
                }
            };
            let final_step = request.remaining.as_ref().is_some_and(VecDeque::is_empty);
            let status = Arc::new(Mutex::new(WorkerProgress::default()));
            let cancel = Arc::new(AtomicBool::new(false));
            let (send, result) = crossbeam_channel::bounded(1);
            let transfer_policy = policy.transfer();
            let entry = request.entry.clone();
            let settings = settings.as_ref().clone();
            let processors = runtime.processors.clone();
            let worker_status = status.clone();
            let worker_cancel = cancel.clone();
            let gate = runtime.commit_gate.clone();
            let hooks = hooks.clone();
            let work = move || {
                let _ = send.send(run_worker(
                    entry,
                    step,
                    final_step,
                    settings,
                    network_pool,
                    transfer_policy,
                    budget,
                    processors,
                    worker_status,
                    worker_cancel,
                    gate,
                    hooks,
                ));
            };
            let key = if network {
                if let Err(error) = std::thread::Builder::new()
                    .name("LunCo source transfer".into())
                    .spawn(work)
                {
                    runtime.pending.remove(index);
                    apply_state(
                        &mut registry,
                        &request.entry.id,
                        DatasetState::Failed(format!("could not start transfer: {error}")),
                        &mut commands,
                    );
                    continue;
                }
                network_count += 1;
                None
            } else {
                runtime.sequence = runtime.sequence.wrapping_add(1);
                let sequence = runtime.sequence;
                let key = AsyncWorkKey::new(
                    AsyncWorkKind::DatasetPreparation,
                    0,
                    sequence as u128,
                    0,
                    sequence,
                );
                match admission.submit(request.priority, key, work) {
                    Ok(()) => Some(key),
                    Err(AsyncWorkRejection::QueueFull) => {
                        index += 1;
                        continue;
                    }
                    Err(error) => {
                        runtime.pending.remove(index);
                        apply_state(
                            &mut registry,
                            &request.entry.id,
                            DatasetState::Failed(format!(
                                "preparation admission failed: {error:?}"
                            )),
                            &mut commands,
                        );
                        continue;
                    }
                }
            };
            let state = if network {
                DatasetState::Downloading {
                    source: request.entry.name.clone(),
                    bytes_done: 0,
                    bytes_total: 0,
                    bytes_per_second: 0,
                    detail: Some("Connecting".into()),
                }
            } else {
                DatasetState::Processing {
                    kind: "waiting for preparation worker".into(),
                }
            };
            let id = request.entry.id.clone();
            apply_state(&mut registry, &id, state, &mut commands);
            runtime.pending.remove(index);
            runtime.active.insert(
                id,
                Operation {
                    request,
                    network,
                    sources,
                    key,
                    cancel,
                    status,
                    result,
                },
            );
        }
    }

    /// Native generic dataset executor. Application policy is supplied separately.
    pub struct DatasetProvisioningPlugin {
        processors: lunco_assets_processing::process::ProcessorRegistry,
    }
    impl Default for DatasetProvisioningPlugin {
        fn default() -> Self {
            Self {
                processors: lunco_assets_processing::process::ProcessorRegistry::builtin(),
            }
        }
    }
    impl DatasetProvisioningPlugin {
        /// Register an operation available to authored recipes.
        pub fn with_processor(
            mut self,
            processor: lunco_assets_processing::process::ProcessorSpec,
        ) -> Self {
            self.processors.register(processor);
            self
        }
    }
    impl Plugin for DatasetProvisioningPlugin {
        fn build(&self, app: &mut App) {
            use lunco_settings::AppSettingsExt;
            app.register_settings_section::<lunco_settings::AssetProcessingSettings>();
            app.insert_resource(DatasetRuntime {
                processors: self.processors.clone(),
                ..Default::default()
            });
            app.init_resource::<lunco_hooks::HookRegistry>();
            app.init_resource::<DatasetPlanPolicy>();
            app.init_resource::<lunco_assets_datasets::DatasetProvisioningActive>();
            if !app.is_plugin_added::<lunco_core_runtime::AsyncWorkAdmissionPlugin>() {
                app.add_plugins(lunco_core_runtime::AsyncWorkAdmissionPlugin);
            }
            register_all_commands(app);
            app.add_observer(on_twin_closed)
                .add_observer(on_retire_scope);
            app.add_systems(
                Update,
                (
                    drain,
                    (start_idle, admit).chain().in_set(DatasetPlanAdmission),
                )
                    .chain(),
            );
        }
    }
}
#[cfg(not(target_arch = "wasm32"))]
pub use native::DatasetProvisioningPlugin;

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    #[on_command(RequestDataset)]
    fn request(_: On<RequestDataset>) -> Result<lunco_command_contracts::Ack, String> {
        Err("dataset provisioning requires the native application".into())
    }
    #[on_command(ProcessDataset)]
    fn process(_: On<ProcessDataset>) -> Result<lunco_command_contracts::Ack, String> {
        Err("dataset preparation requires the native application".into())
    }
    #[on_command(CancelDataset)]
    fn cancel(_: On<CancelDataset>) -> Result<lunco_command_contracts::Ack, String> {
        Err("no native dataset operation".into())
    }
    register_commands!(request, process, cancel);
    /// Browser command boundary; datasets are provided by its host.
    #[derive(Default)]
    pub struct DatasetProvisioningPlugin;
    impl Plugin for DatasetProvisioningPlugin {
        fn build(&self, app: &mut App) {
            register_all_commands(app);
        }
    }
}
#[cfg(target_arch = "wasm32")]
pub use web::DatasetProvisioningPlugin;
