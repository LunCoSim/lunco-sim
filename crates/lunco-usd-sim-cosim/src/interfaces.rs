//! Resolved Modelica declarations admitted before the causal surface is ready.

use super::preparations::ModelicaPreparations;
use super::*;
use lunco_modelica_ast::resolved_interface::{ModelicaCausality, ModelicaScalarType};
use lunco_modelica_runtime::{
    ModelicaInterfaceOutcome, ModelicaPreparationId, ModelicaPreparationOutcome,
};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SourceLease {
    generation: u64,
    handle: Option<Handle<ModelicaSource>>,
    source_address: String,
    doc_uri: String,
    source: String,
    class: String,
    session: u64,
    roots: Vec<String>,
    authored: std::collections::BTreeMap<String, u64>,
    /// Authored values that this class need not declare.
    optional_values: BTreeSet<String>,
    /// Authored `parameters:*` of a standalone program, compiled into the
    /// instance. Empty for generated network sources, whose parameters are
    /// already modifications in the generated text.
    parameters: UsdProgramParameters,
    native_inputs: BTreeSet<String>,
    native_outputs: BTreeSet<String>,
}

impl SourceLease {
    fn authored_bindings(&self) -> lunco_modelica_runtime::ModelicaAuthoredBindings {
        lunco_modelica_runtime::ModelicaAuthoredBindings {
            values: self
                .authored
                .iter()
                .map(|(name, bits)| (name.clone(), f64::from_bits(*bits)))
                .collect(),
            external_inputs: self
                .native_inputs
                .union(&self.optional_values)
                .cloned()
                .collect(),
        }
    }

    fn parameter_overrides(&self) -> Result<Vec<(String, f64)>, String> {
        self.parameters.bindings()
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn roots(&self) -> &[String] {
        &self.roots
    }

    /// Accept authored values that this class does not declare: the scene
    /// authors them for another model of the same program.
    pub(super) fn with_optional_values(mut self) -> Self {
        self.optional_values = self.authored.keys().cloned().collect();
        self
    }

    pub(super) fn prepare_command(
        &self,
        request: ModelicaPreparationId,
        entity: Entity,
    ) -> Result<ModelicaCommand, String> {
        Ok(ModelicaCommand::PrepareInterface {
            request_id: request,
            entity,
            session_id: self.session,
            model_name: self.class.clone(),
            source: self.source.clone(),
            doc_uri: self.doc_uri.clone(),
            extra_sources: Vec::new(),
            parameter_overrides: self.parameter_overrides()?,
            authored_bindings: self.authored_bindings(),
        })
    }
}

#[derive(Component)]
pub(super) struct QueuedInterface(SourceLease);

#[derive(Component)]
pub(super) struct PendingInterface {
    request: ModelicaPreparationId,
    lease: SourceLease,
}

type UnsubmittedInterface = (
    With<SimComponent>,
    With<lunco_port_core::PortSurfacePending>,
    Without<PendingInterface>,
    Or<(With<PendingModelicaSource>, With<GeneratedModelicaSource>)>,
);

#[derive(Component, Clone)]
pub(super) struct ResolvedUsdModelicaInterface {
    lease: SourceLease,
    pub(super) outcome: std::sync::Arc<ModelicaInterfaceOutcome>,
    pub(super) inputs: BTreeSet<String>,
    pub(super) outputs: BTreeSet<String>,
    pub(super) parameters: BTreeSet<String>,
    pub(super) native_inputs: BTreeSet<String>,
    pub(super) native_outputs: BTreeSet<String>,
}

impl ResolvedUsdModelicaInterface {
    pub(super) fn matches(&self, session: u64, source_address: &str, source: &str) -> bool {
        self.lease.session == session
            && self.lease.source_address == source_address
            && self.lease.source == source
    }

    pub(super) fn matches_authored(
        &self,
        defaults: Option<&UsdInputDefaults>,
        parameters: Option<&UsdProgramParameters>,
    ) -> bool {
        self.lease.authored == authored_snapshot(defaults)
            && self.lease.parameters == parameters.cloned().unwrap_or_default()
    }

    /// Compiler bindings of the authored program parameters this interface
    /// was checked with; the live compile uses exactly these.
    pub(super) fn parameter_overrides(&self) -> Result<Vec<(String, f64)>, String> {
        self.lease.parameter_overrides()
    }

    /// The same checked model, installed under another session.
    pub(super) fn for_session(&self, session: u64) -> Self {
        let mut surface = self.clone();
        surface.lease.session = session;
        surface
    }

    /// Start this checked model from the state and clock of the running one.
    pub(super) fn take_over_command(
        &self,
        entity: Entity,
        session_id: u64,
        live_solver: lunco_modelica_runtime::ModelicaLiveSolverRequest,
        initial_inputs: Vec<(String, f64)>,
        state: Vec<(String, f64)>,
        time: f64,
    ) -> Result<ModelicaCommand, String> {
        Ok(ModelicaCommand::Compile {
            entity,
            session_id,
            execution_domain: lunco_modelica_runtime::ModelicaExecutionDomain::Scene,
            model_name: self.outcome.interface.model_name.clone(),
            source: self.lease.source.clone(),
            live_solver,
            doc_uri: self.outcome.doc_uri.clone(),
            extra_sources: Vec::new(),
            expected_library_revision: Some(self.outcome.library_revision),
            parameter_overrides: self.parameter_overrides()?,
            authored_bindings: self.lease.authored_bindings(),
            initial_inputs,
            initial_state_values: Some(state),
            take_over_at: Some(time),
        })
    }
}

fn authored_snapshot(
    defaults: Option<&UsdInputDefaults>,
) -> std::collections::BTreeMap<String, u64> {
    defaults
        .into_iter()
        .flat_map(|defaults| &defaults.0)
        .map(|(name, value)| (name.clone(), value.to_bits()))
        .collect()
}

/// The lease of a Modelica file selected by a USD program. `None` until the
/// file is loaded.
pub(super) fn asset_lease(
    world: &World,
    entity: Entity,
    handle: &Handle<ModelicaSource>,
    asset_path: &str,
    selected: Option<&String>,
    session: u64,
) -> Result<Option<SourceLease>, String> {
    let Some(generation) = world
        .get_resource::<lunco_core::SceneTransitionCoordinator>()
        .and_then(lunco_core::SceneTransitionCoordinator::lifecycle_generation)
    else {
        return Ok(None);
    };
    if world
        .resource::<AssetServer>()
        .load_state(handle)
        .is_failed()
    {
        return Err(format!("failed to load Modelica source `{asset_path}`"));
    }
    let Some(source) = world.resource::<Assets<ModelicaSource>>().get(handle) else {
        return Ok(None);
    };
    let class = match selected {
        Some(qualified) => qualified.clone(),
        None => {
            let name = source.interface.model_name.as_ref().ok_or_else(|| {
                format!("Modelica source `{asset_path}` contains no runnable class")
            })?;
            lunco_modelica_ast::ast_extract::qualify(
                source.interface.within.as_deref().unwrap_or(""),
                name,
            )
        }
    };
    // Keep the exact mount address for the lease. Compiler diagnostics and
    // content-addressed artifacts use the Twin's stable source identity.
    let doc_uri = lunco_assets_core::asset_path::source_uri_for_address(
        asset_path,
        world.get_resource::<lunco_assets_core::TwinRoots>(),
    )
    .map_err(|error| format!("Modelica source `{asset_path}`: {error}"))?;
    let (native_inputs, native_outputs) = native_ports(world, entity)?;
    Ok(Some(SourceLease {
        generation,
        handle: Some(handle.clone()),
        source_address: asset_path.to_owned(),
        doc_uri,
        source: source.text.clone(),
        class,
        session,
        roots: source
            .interface
            .required_source_roots
            .iter()
            .cloned()
            .collect(),
        authored: authored_snapshot(world.get::<UsdInputDefaults>(entity)),
        optional_values: BTreeSet::new(),
        parameters: world
            .get::<UsdProgramParameters>(entity)
            .cloned()
            .unwrap_or_default(),
        native_inputs,
        native_outputs,
    }))
}

fn source_lease(world: &World, entity: Entity) -> Result<Option<SourceLease>, String> {
    let Some(generation) = world
        .get_resource::<lunco_core::SceneTransitionCoordinator>()
        .and_then(lunco_core::SceneTransitionCoordinator::lifecycle_generation)
    else {
        return Ok(None);
    };
    if let Some(pending) = world.get::<PendingModelicaSource>(entity) {
        let selected = pending.class.as_ref().map_err(Clone::clone)?;
        return asset_lease(
            world,
            entity,
            &pending.handle,
            &pending.asset_path,
            selected.as_ref(),
            pending.session_id,
        );
    }
    let Some(source) = world.get::<GeneratedModelicaSource>(entity) else {
        return Ok(None);
    };
    if let Some(error) = &source.projection_error {
        return Err(error.clone());
    }
    let Some(model) = world.get::<ModelicaModel>(entity) else {
        return Ok(None);
    };
    if model.document.is_unassigned() {
        return Ok(None);
    }
    let documents = world.get_resource::<lunco_doc_bevy::DocumentRegistry<lunco_modelica_document::ModelicaDocument>>()
        .ok_or("generated Modelica document registry is unavailable")?;
    let Some(host) = documents.host(model.document) else {
        return Ok(None);
    };
    let document = host.document();
    // The document owner supplies the same source identity consumed by live
    // compilation. Wait for its source projection before preparing that lease.
    if document.source() != source.source {
        return Ok(None);
    }
    let doc_uri = document.origin().session_uri();
    let authored = authored_snapshot(world.get::<UsdInputDefaults>(entity));
    let parameters = world
        .get::<UsdProgramParameters>(entity)
        .cloned()
        .unwrap_or_default();
    let (native_inputs, native_outputs) = native_ports(world, entity)?;
    Ok(Some(SourceLease {
        generation,
        handle: None,
        source_address: doc_uri.clone(),
        doc_uri,
        source: source.source.clone(),
        class: model.model_name.clone(),
        session: model.session_id,
        roots: source.source_roots.clone(),
        authored,
        optional_values: BTreeSet::new(),
        parameters,
        native_inputs,
        native_outputs,
    }))
}

fn native_ports(
    world: &World,
    entity: Entity,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let registry = world
        .get_resource::<lunco_port_core::ports::PortRegistry>()
        .ok_or("Modelica interface admission requires the registered port owners")?;
    let participant = world
        .get_resource::<lunco_cosim::ports::ParticipantPortBackend>()
        .ok_or("Modelica interface admission requires the participant port backend")?;
    let mut inputs = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    for owner in registry.entity_port_owners(world, entity) {
        if owner.backend == participant.0 || owner.backend == registry.input_storage_backend() {
            continue;
        }
        use lunco_port_core::ports::PortDirection;
        if matches!(owner.direction, PortDirection::In | PortDirection::InOut) {
            inputs.insert(owner.name.clone());
        }
        if matches!(owner.direction, PortDirection::Out | PortDirection::InOut) {
            outputs.insert(owner.name);
        }
    }
    Ok((inputs, outputs))
}

/// The ports and parameters of a checked interface, before the scene's port
/// contract is applied.
pub(super) fn checked_surface(
    entity: Entity,
    lease: SourceLease,
    outcome: ModelicaInterfaceOutcome,
) -> Result<ResolvedUsdModelicaInterface, String> {
    if outcome.entity != entity
        || outcome.session_id != lease.session
        || outcome.doc_uri != lease.doc_uri
        || outcome.interface.model_name != lease.class
    {
        return Err("Modelica interface preparation returned a different source lease".into());
    }
    // Every authored program parameter must be a declared parameter of the
    // checked instance, authored with its Modelica type.
    check_program_parameters_against_interface(&lease.parameters, &outcome.interface)?;
    let native_inputs = lease.native_inputs.clone();
    let native_outputs = lease.native_outputs.clone();
    let mut inputs = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    let mut parameters = BTreeSet::new();
    for (name, declaration) in &outcome.interface.declarations {
        if declaration.is_parameter {
            parameters.insert(name.clone());
        }
        let numeric = declaration
            .scalar_type
            .is_some_and(|kind| kind != ModelicaScalarType::String);
        if numeric && declaration.causality == ModelicaCausality::Input {
            inputs.insert(name.clone());
        }
        if declaration.observable {
            outputs.insert(name.clone());
        }
    }
    // The worker classified and validated every supplied numeric binding before
    // deriving this exact instance interface. Native-only values stayed with
    // their registered owner and never became Modelica modifications.
    Ok(ResolvedUsdModelicaInterface {
        lease,
        outcome: std::sync::Arc::new(outcome),
        inputs,
        outputs,
        parameters,
        native_inputs,
        native_outputs,
    })
}

fn resolved_surface(
    world: &World,
    entity: Entity,
    lease: SourceLease,
    outcome: ModelicaInterfaceOutcome,
) -> Result<ResolvedUsdModelicaInterface, String> {
    let surface = checked_surface(entity, lease, outcome)?;
    let ResolvedUsdModelicaInterface {
        outcome,
        inputs,
        outputs,
        parameters,
        native_inputs,
        native_outputs,
        ..
    } = &surface;
    if let Some(contract) = world.get::<UsdModelicaPortContract>(entity) {
        for name in &contract.inputs {
            let actual_input = outcome
                .interface
                .declarations
                .get(name)
                .is_some_and(|declaration| declaration.causality == ModelicaCausality::Input);
            if actual_input && !inputs.contains(name) {
                return Err(format!(
                    "USD numeric input `{name}` has a nonnumeric Modelica type"
                ));
            }
            if !inputs.contains(name) && !parameters.contains(name) && !native_inputs.contains(name)
            {
                return Err(format!(
                    "USD input `{name}` has no checked Modelica input, parameter, or registered native owner"
                ));
            }
        }
        for name in &contract.outputs {
            if !outputs.contains(name) && !native_outputs.contains(name) {
                return Err(format!(
                    "USD output `{name}` has no checked Modelica observable or registered native owner"
                ));
            }
        }
    }
    Ok(surface)
}

fn reject(world: &mut World, entity: Entity, error: String) {
    let subject = world
        .get::<UsdPrimPath>(entity)
        .map(|path| path.path.clone())
        .unwrap_or_else(|| format!("{entity:?}"));
    // Interface preparation performs strict compilation before a live actor
    // exists. Its terminal failure therefore owns the same simulation fault
    // as a failed live participant constructor, without waiting for readiness.
    world.init_resource::<lunco_core::RuntimeFaults>();
    world.resource_mut::<lunco_core::RuntimeFaults>().raise(
        "modelica-compile-failed",
        Some(entity),
        subject.clone(),
        error.clone(),
    );
    if let Some(mut component) = world.get_mut::<SimComponent>(entity) {
        component.status = SimStatus::Error(error.clone());
        component.is_stepping = false;
        component.inputs.clear();
        component.outputs.clear();
        component.parameters.clear();
    }
    if let Some(mut model) = world.get_mut::<ModelicaModel>(entity) {
        model.last_error = Some(error.clone());
        model.is_compiling = false;
        model.is_stepping = false;
        model.paused = true;
        model.resume_after_compile = false;
    }
    if let Ok(mut owner) = world.get_entity_mut(entity) {
        // Model removal delegates worker, variables and publisher retirement
        // to their existing lifecycle observers; the terminal SimComponent
        // remains so the readiness owner closes its compile ticket as failed.
        owner.remove::<ModelicaModel>();
        owner.remove::<(
            PendingModelicaSource,
            PendingInterface,
            QueuedInterface,
            ResolvedUsdModelicaInterface,
            lunco_modelica_runtime::ModelicaResolvedInterface,
            ModelicaSignalLayout,
            lunco_port_core::ScalarPortContracts,
            DeclaredOutputPorts,
            lunco_port_core::PortSurfacePending,
        )>();
    }
    error!("[usd-cosim] {subject}: {error}");
    world.write_message(lunco_modelica_runtime::ModelicaNotice {
        level: lunco_modelica_runtime::NoticeLevel::Error,
        text: format!("{subject}: {error}"),
    });
}

pub(super) fn publish(
    world: &mut World,
    entity: Entity,
    surface: ResolvedUsdModelicaInterface,
) -> Result<(), String> {
    let mut layout = world
        .get::<ModelicaSignalLayout>(entity)
        .cloned()
        .unwrap_or_default();
    if surface.lease.handle.is_some() {
        layout.metadata.clear();
    }
    layout
        .metadata
        .extend(
            surface
                .outcome
                .interface
                .declarations
                .iter()
                .filter_map(|(name, declaration)| {
                    (declaration.description.is_some()
                        || declaration.unit.is_some()
                        || declaration.display_unit.is_some())
                    .then(|| {
                        (
                            name.clone(),
                            lunco_modelica_ast::ast_extract::ModelicaVariableMetadata {
                                description: declaration.description.clone(),
                                unit: declaration.unit.clone(),
                                display_unit: declaration.display_unit.clone(),
                            },
                        )
                    })
                }),
        );
    let mut contracts = layout.port_contracts()?;
    if let Some(current) = world.get::<lunco_port_core::ScalarPortContracts>(entity) {
        for name in surface.native_inputs.union(&surface.native_outputs) {
            if !surface.inputs.contains(name) && !surface.outputs.contains(name) {
                if let Some(contract) = current.get(name) {
                    contracts.set(name.clone(), contract.clone())?;
                }
            }
        }
    }
    let mut component = world
        .get_mut::<SimComponent>(entity)
        .ok_or("Modelica participant retired before interface publication")?;
    let mut inputs = lunco_cosim_core::ScalarPortMap::default();
    for name in &surface.inputs {
        inputs.declare(name.clone());
        if let Some(value) = component.inputs.get(name) {
            inputs.set(name, *value);
        }
    }
    component.inputs = inputs;
    component
        .parameters
        .retain(|name, _| surface.parameters.contains(name));
    drop(component);
    let runtime_interface =
        lunco_modelica_runtime::ModelicaResolvedInterface(surface.outcome.clone());
    world
        .entity_mut(entity)
        .insert((
            DeclaredOutputPorts::new(surface.outputs.iter().cloned().collect()),
            contracts,
            layout,
            runtime_interface,
            surface,
        ))
        .remove::<(PendingInterface, lunco_port_core::PortSurfacePending)>();
    // Another tick may follow in this frame, before the structural check at its
    // end: consumers must resolve these ports again before they use them.
    world
        .resource_mut::<lunco_port_core::ports::PortTopologyRevision>()
        .bump();
    Ok(())
}

fn source_discovery_pending(world: &mut World) -> bool {
    world.contains_resource::<SceneLoadInFlight>()
        || world
            .get_resource::<lunco_core_runtime::SimulationProgress>()
            .is_some_and(|progress| {
                progress.contains(lunco_core_runtime::SimulationProgressKey::usd_domain_discovery())
            })
        || world
            .query_filtered::<Entity, (
                With<lunco_usd_sim_domain::DomainNetworkProjectionPending>,
                Without<SimComponent>,
            )>()
            .iter(world)
            .next()
            .is_some()
}

/// Admission is one source-root batch. No request sees a partially committed
/// cohort merely because an asset or source-root worker completed first.
fn admit_interface_roots(world: &mut World, entities: &[(Entity, String)]) -> Result<bool, String> {
    let roots: Vec<_> = entities
        .iter()
        .filter_map(|(entity, _)| world.get::<QueuedInterface>(*entity))
        .flat_map(|queued| queued.0.roots.iter().cloned())
        .collect();
    admit_roots(world, &roots)
}

/// Load the source roots a preparation needs. `false` while one is loading.
pub(super) fn admit_roots(world: &mut World, roots: &[String]) -> Result<bool, String> {
    let roots: BTreeSet<_> = roots.iter().cloned().collect();
    if !world.contains_resource::<ModelicaChannels>() {
        return Err("Modelica preparation channels are unavailable".into());
    }
    if !world.contains_resource::<lunco_modelica_source_roots::SourceRootRegistry>() {
        return if roots.is_empty() {
            Ok(true)
        } else {
            Err("Modelica source-root registry is unavailable".into())
        };
    }
    world.resource_scope(
        |world, mut registry: Mut<lunco_modelica_source_roots::SourceRootRegistry>| {
            if registry.namespaces_pending(roots.iter().map(String::as_str)) {
                return Ok(false);
            }
            lunco_modelica_source_roots::admit_compile_roots(
                &mut registry,
                roots,
                world.resource::<ModelicaChannels>(),
            )?;
            Ok(!registry.roots.values().any(|root| {
                matches!(
                    root.state,
                    lunco_modelica_source_roots::LoadState::Loading { .. }
                )
            }))
        },
    )
}

pub(super) fn interface_completion_needed(
    pending: Query<&PendingInterface>,
    preparations: Res<ModelicaPreparations>,
) -> bool {
    pending
        .iter()
        .any(|pending| preparations.ready(pending.request))
}

pub(super) fn receive_interfaces(
    world: &mut World,
    mut pending: Local<QueryState<(Entity, &'static UsdPrimPath, &'static PendingInterface)>>,
) {
    if source_discovery_pending(world) {
        return;
    }
    let preparations = world.resource::<ModelicaPreparations>();
    let mut ready: Vec<_> = pending
        .iter(world)
        .filter(|(_, _, pending)| preparations.ready(pending.request))
        .map(|(entity, path, _)| (entity, path.path.clone()))
        .collect();
    ready.sort_by(|a, b| a.1.cmp(&b.1));
    for (entity, _) in ready {
        let Some(pending) = world.get::<PendingInterface>(entity) else {
            continue;
        };
        let request = pending.request;
        let lease = pending.lease.clone();
        let Some(result) = world.resource_mut::<ModelicaPreparations>().take(request) else {
            continue;
        };
        match source_lease(world, entity) {
            Ok(Some(current)) if current == lease => {}
            Ok(_) => {
                retire_interface_preparation(world, entity);
                continue;
            }
            Err(error) => {
                reject(world, entity, error);
                continue;
            }
        }
        let result = result
            .and_then(|outcome| {
                let ModelicaPreparationOutcome::Interface(outcome) = outcome else {
                    return Err(
                        "Modelica interface request returned an initialization result".into(),
                    );
                };
                resolved_surface(world, entity, lease, outcome)
            })
            .and_then(|surface| publish(world, entity, surface));
        if let Err(error) = result {
            reject(world, entity, error);
        }
    }
}

pub(super) fn submit_interfaces(
    world: &mut World,
    mut pending: Local<QueryState<(Entity, &'static UsdPrimPath), UnsubmittedInterface>>,
) {
    if source_discovery_pending(world) {
        return;
    }
    let mut entities: Vec<_> = pending
        .iter(world)
        .map(|(entity, path)| (entity, path.path.clone()))
        .collect();
    entities.sort_by(|a, b| a.1.cmp(&b.1));
    let mut waiting_for_sources = false;
    for (entity, _) in &entities {
        if world.get::<QueuedInterface>(*entity).is_some() {
            continue;
        }
        match source_lease(world, *entity) {
            Ok(Some(lease)) => {
                world.entity_mut(*entity).insert(QueuedInterface(lease));
            }
            Ok(None) => waiting_for_sources = true,
            Err(error) => reject(world, *entity, error),
        }
    }
    if !entities
        .iter()
        .any(|(entity, _)| world.get::<QueuedInterface>(*entity).is_some())
    {
        return;
    }
    match admit_interface_roots(world, &entities) {
        Ok(true) if !waiting_for_sources => {}
        Ok(_) => return,
        Err(error) => {
            for (entity, _) in entities {
                if world.get::<QueuedInterface>(entity).is_some() {
                    reject(world, entity, error.clone());
                }
            }
            return;
        }
    }
    for (entity, _) in entities {
        let Some(QueuedInterface(lease)) = world.entity_mut(entity).take::<QueuedInterface>()
        else {
            continue;
        };
        match source_lease(world, entity) {
            Ok(Some(current)) if current == lease => {}
            Ok(_) => {
                retire_interface_preparation(world, entity);
                continue;
            }
            Err(error) => {
                reject(world, entity, error);
                continue;
            }
        }
        let request = match world
            .resource_mut::<ModelicaPreparations>()
            .allocate(lease.generation)
        {
            Ok(request) => request,
            Err(error) => {
                reject(world, entity, error);
                continue;
            }
        };
        let command = match lease.prepare_command(request, entity) {
            Ok(command) => command,
            Err(error) => {
                world
                    .resource_mut::<ModelicaPreparations>()
                    .cancel(request, None);
                reject(world, entity, error);
                continue;
            }
        };
        if world
            .resource::<ModelicaChannels>()
            .tx
            .send(command)
            .is_err()
        {
            world.resource_scope(|world, mut preparations: Mut<ModelicaPreparations>| {
                preparations.cancel(request, world.get_resource::<ModelicaChannels>())
            });
            reject(
                world,
                entity,
                "Modelica interface worker channel closed".into(),
            );
            continue;
        }
        world
            .entity_mut(entity)
            .insert(PendingInterface { request, lease });
    }
}

pub(super) fn interface_submission_needed(pending: Query<(), UnsubmittedInterface>) -> bool {
    !pending.is_empty()
}

pub(super) fn cancel_removed_interface(
    trigger: On<Remove<PendingInterface>>,
    pending: Query<&PendingInterface>,
    channels: Option<Res<ModelicaChannels>>,
    mut preparations: ResMut<ModelicaPreparations>,
) {
    if let Ok(pending) = pending.get(trigger.entity) {
        preparations.cancel(pending.request, channels.as_deref());
    }
}

pub(super) fn cancel_removed_source<T: Component>(trigger: On<Remove<T>>, mut commands: Commands) {
    commands
        .entity(trigger.entity)
        .try_remove::<(PendingInterface, QueuedInterface)>();
}

fn retire_interface_preparation(world: &mut World, entity: Entity) {
    if let Ok(mut owner) = world.get_entity_mut(entity) {
        owner.remove::<(
            PendingInterface,
            QueuedInterface,
            ResolvedUsdModelicaInterface,
            lunco_modelica_runtime::ModelicaResolvedInterface,
        )>();
        if owner.contains::<PendingModelicaSource>() || owner.contains::<GeneratedModelicaSource>()
        {
            owner.insert(lunco_port_core::PortSurfacePending);
        }
    }
}

pub(super) fn invalidate_inserted_source<T: Component>(
    trigger: On<Insert<T>>,
    mut commands: Commands,
) {
    let entity = trigger.entity;
    commands.queue(move |world: &mut World| retire_interface_preparation(world, entity));
}

pub(super) fn invalidate_preparing_bindings(
    trigger: On<Insert<UsdInputDefaults>>,
    mut commands: Commands,
) {
    let entity = trigger.entity;
    commands.queue(move |world: &mut World| {
        let preparing = world.get::<PendingInterface>(entity).is_some()
            || world.get::<QueuedInterface>(entity).is_some()
            || world.get::<PendingModelicaSource>(entity).is_some()
            || world
                .get::<ResolvedUsdModelicaInterface>(entity)
                .is_some_and(|interface| {
                    world.get::<ModelicaModel>(entity).is_some_and(|model| {
                        !model.is_compiled && model.session_id == interface.lease.session
                    })
                });
        if preparing {
            retire_interface_preparation(world, entity);
        }
    });
}

pub(super) fn invalidate_changed_source_assets(
    mut events: MessageReader<AssetEvent<ModelicaSource>>,
    pending: Query<(Entity, &PendingModelicaSource)>,
    mut commands: Commands,
) {
    let changed: HashSet<_> = events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Modified { id } | AssetEvent::Removed { id } => Some(*id),
            _ => None,
        })
        .collect();
    for (entity, source) in &pending {
        if changed.contains(&source.handle.id()) {
            commands.queue(move |world: &mut World| retire_interface_preparation(world, entity));
        }
    }
}
