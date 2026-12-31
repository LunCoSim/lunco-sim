//! Several models of one Modelica program, exchanged between two steps.
//!
//! A program prim carries its own model and may list others: child prims that
//! apply `LunCoProgramModelAPI`. All of them offer the same ports and declare
//! the authored shared state. The others are compiled and checked once the
//! program runs. [`SelectProgramModel`] then selects one: the running model
//! finishes the current tick, the shared state is read, and the selected model
//! starts from it at the same clock reading while the shared clock stands.
//! After a refusal the running model goes on.
//!
//! A peer that follows a host does not decide: [`follow_host`] selects the model
//! the host reports, and that peer's own commands go to the host.
//!
//! The policy that selects is Rhai's; see
//! `docs/architecture/14-simulation-layers.md`.

use super::interfaces::{ResolvedUsdModelicaInterface, SourceLease};
use super::preparations::ModelicaPreparations;
use super::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{on_command, register_commands};
use lunco_core_session::NetworkRole;
use lunco_cosim_core::commands::{SelectProgramModel, UnpinProgramModel};
use lunco_cosim_core::{HostProgramModels, RunningProgramModel};
use lunco_modelica_runtime::{
    ModelicaPreparationId, ModelicaPreparationOutcome, ModelicaTakeOver, ModelicaTakeOverFinished,
};
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

/// Telemetry event: a program changed to another of its models.
pub const PROGRAM_MODEL_CHANGED: &str = "PROGRAM_MODEL_CHANGED";
/// Telemetry event: a selected model could not take over; the running one goes on.
pub const PROGRAM_MODEL_REFUSED: &str = "PROGRAM_MODEL_REFUSED";

/// Name of the model a program carries itself, unless the prim names it.
const OWN_MODEL_NAME: &str = "default";

/// The models of one program and which of them runs.
#[derive(Component)]
pub struct ProgramModels {
    shared_state: Vec<String>,
    minimum_secs: f64,
    /// The program's own model, then the authored others.
    models: Vec<ProgramModel>,
    running: usize,
    selected: Option<Selection>,
    pinned: bool,
    /// Reading of the program's clock at the last change.
    changed_at: Option<f64>,
    /// The host's model this peer last tried to follow. A refusal is final
    /// until the host reports another one.
    followed: Option<usize>,
}

#[derive(Clone, Copy)]
struct Selection {
    index: usize,
    pin: bool,
}

struct ProgramModel {
    name: String,
    handle: Handle<ModelicaSource>,
    asset_path: String,
    class: Option<String>,
    preparation: Preparation,
}

enum Preparation {
    Waiting,
    Submitted {
        request: ModelicaPreparationId,
        lease: SourceLease,
    },
    Ready(Box<ResolvedUsdModelicaInterface>),
    Failed(String),
}

impl ProgramModels {
    /// Names of the models, the program's own first.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.models.iter().map(|model| model.name.as_str())
    }

    pub fn running(&self) -> &str {
        &self.models[self.running].name
    }

    /// The model that is about to take over.
    pub fn selected(&self) -> Option<&str> {
        self.selected
            .map(|selection| self.models[selection.index].name.as_str())
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    /// Go back to the program's own model for a rebuild that starts it from
    /// its beginning. Returns the source to build.
    pub(super) fn restart(&mut self) -> (String, Option<String>) {
        self.running = 0;
        self.selected = None;
        self.pinned = false;
        self.changed_at = None;
        self.followed = None;
        for model in &mut self.models {
            model.preparation = Preparation::Waiting;
        }
        (
            self.models[0].asset_path.clone(),
            self.models[0].class.clone(),
        )
    }

    /// Select the model the host runs. Returns whether an exchange is due.
    fn follow(&mut self, host: &RunningProgramModel) -> Result<bool, String> {
        if self.selected.is_some() {
            return Ok(false);
        }
        let index = self
            .models
            .iter()
            .position(|model| model.name == host.model)
            .ok_or_else(|| format!("the host runs `{}`, which is no model here", host.model))?;
        self.pinned = host.pinned;
        if index == self.running {
            self.followed = None;
            return Ok(false);
        }
        if self.followed == Some(index) {
            return Ok(false);
        }
        self.followed = Some(index);
        self.selected = Some(Selection { index, pin: false });
        Ok(true)
    }

    fn select(&mut self, name: &str, pin: bool, clock: f64) -> Result<bool, String> {
        let index = self
            .models
            .iter()
            .position(|model| model.name == name)
            .ok_or_else(|| {
                format!(
                    "the program has no model `{name}`; it has {}",
                    self.names().collect::<Vec<_>>().join(", ")
                )
            })?;
        if let Some(selected) = &mut self.selected {
            if selected.index == index {
                selected.pin |= pin;
                return Ok(false);
            }
            return Err(format!(
                "the program is changing to `{}`",
                self.models[selected.index].name
            ));
        }
        if index == self.running {
            self.pinned |= pin;
            return Ok(false);
        }
        if !pin {
            if self.pinned {
                return Err(format!("the program is pinned to `{}`", self.running()));
            }
            if let Some(changed_at) = self.changed_at
                && clock - changed_at < self.minimum_secs
            {
                return Err(format!(
                    "`{}` has run for {:.3} s of its minimum {:.3} s",
                    self.running(),
                    clock - changed_at,
                    self.minimum_secs
                ));
            }
        }
        // Whether the model fits is reported by the exchange and not here: the
        // answer must not depend on how fast this computer has checked it.
        self.selected = Some(Selection { index, pin });
        Ok(true)
    }
}

/// Read the other models a program prim lists. `None` when it lists none.
pub(super) fn read(
    reader: &dyn UsdReadObject,
    prim: &SdfPath,
    own_source: (Handle<ModelicaSource>, String, Option<String>),
    load: impl Fn(&str) -> Result<(Handle<ModelicaSource>, String), String>,
) -> Result<Option<ProgramModels>, String> {
    let children: Vec<_> = reader
        .children(prim)
        .into_iter()
        .filter(|child| reader.has_api_schema(child, "LunCoProgramModelAPI"))
        .collect();
    if children.is_empty() {
        return Ok(None);
    }
    let shared_state = match reader.attr_value(prim, "lunco:programModels:sharedState") {
        Some(Value::TokenVec(names)) => names.iter().map(|name| name.to_string()).collect(),
        _ => Vec::<String>::new(),
    };
    if shared_state.is_empty() {
        return Err(format!(
            "{prim}: a program with several models needs lunco:programModels:sharedState, the state variables they exchange"
        ));
    }
    let minimum_secs = match reader.real(prim, "lunco:programModels:minimumTime") {
        Some(value) if value.is_finite() && value >= 0.0 => value,
        None if !reader.has_authored_attribute(prim, "lunco:programModels:minimumTime") => 1.0,
        _ => {
            return Err(format!(
                "{prim}: lunco:programModels:minimumTime must be a time in seconds, zero or more"
            ));
        }
    };
    let own_name = reader
        .text(prim, "lunco:programModels:ownName")
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| OWN_MODEL_NAME.to_owned());
    let (handle, asset_path, class) = own_source;
    let mut models = vec![ProgramModel {
        name: own_name,
        handle,
        asset_path,
        class,
        preparation: Preparation::Waiting,
    }];
    for child in children {
        let name = child
            .name()
            .ok_or_else(|| format!("{child}: a program model needs a prim name"))?
            .to_string();
        if models.iter().any(|model| model.name == name) {
            return Err(format!("{prim}: two of its models are named `{name}`"));
        }
        let source = reader
            .asset(&child, "lunco:programModel:sourceAsset")
            .filter(|source| source.ends_with(".mo"))
            .ok_or_else(|| {
                format!("{child}: lunco:programModel:sourceAsset must name a Modelica file")
            })?;
        let (handle, asset_path) = load(&source).map_err(|error| format!("{child}: {error}"))?;
        models.push(ProgramModel {
            name,
            handle,
            asset_path,
            class: reader
                .text(&child, "lunco:programModel:subIdentifier")
                .filter(|class| !class.is_empty()),
            preparation: Preparation::Waiting,
        });
    }
    Ok(Some(ProgramModels {
        shared_state,
        minimum_secs,
        models,
        running: 0,
        selected: None,
        pinned: false,
        changed_at: None,
        followed: None,
    }))
}

/// Whether the models of this peer are copies that follow those of a host.
fn follows_host(role: Option<&NetworkRole>) -> bool {
    role == Some(&NetworkRole::Client)
}

#[on_command(SelectProgramModel)]
fn on_select_program_model(
    trigger: On<SelectProgramModel>,
    role: Option<Res<NetworkRole>>,
    mut programs: Query<(&mut ProgramModels, &mut ModelicaModel)>,
) -> Result<Ack, String> {
    if follows_host(role.as_deref()) {
        // The host has the command and decides.
        return Ok(Ack::default());
    }
    let request = trigger.event();
    let (mut models, mut model) = programs
        .get_mut(request.target)
        .map_err(|_| "the target runs no Modelica program with several models".to_owned())?;
    if !model.is_compiled || model.is_compiling || model.last_error.is_some() {
        return Err("the program does not run".to_owned());
    }
    let clock = model.master_clock.elapsed_secs();
    if models.select(&request.model, request.pin, clock)? {
        model.take_over = Some(ModelicaTakeOver::Due);
    }
    Ok(Ack::new(OpId::new()))
}

#[on_command(UnpinProgramModel)]
fn on_unpin_program_model(
    trigger: On<UnpinProgramModel>,
    role: Option<Res<NetworkRole>>,
    mut programs: Query<&mut ProgramModels>,
) -> Result<Ack, String> {
    if follows_host(role.as_deref()) {
        return Ok(Ack::default());
    }
    programs
        .get_mut(trigger.event().target)
        .map_err(|_| "the target runs no Modelica program with several models".to_owned())?
        .pinned = false;
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_select_program_model, on_unpin_program_model,);

pub(super) fn register(app: &mut App) {
    register_all_commands(app);
    app.init_resource::<HostProgramModels>();
    app.add_observer(cancel_removed_preparations);
}

fn cancel_removed_preparations(
    trigger: On<Remove<ProgramModels>>,
    programs: Query<&ProgramModels>,
    channels: Option<Res<ModelicaChannels>>,
    mut preparations: ResMut<ModelicaPreparations>,
) {
    let Ok(models) = programs.get(trigger.entity) else {
        return;
    };
    for model in &models.models {
        if let Preparation::Submitted { request, .. } = &model.preparation {
            preparations.cancel(*request, channels.as_deref());
        }
    }
}

fn ordered_programs(world: &mut World, wanted: impl Fn(&World, Entity) -> bool) -> Vec<Entity> {
    let mut programs: Vec<_> = world
        .query_filtered::<(Entity, &UsdPrimPath), With<ProgramModels>>()
        .iter(world)
        .map(|(entity, path)| (path.path.clone(), entity))
        .collect();
    programs.sort();
    programs
        .into_iter()
        .map(|(_, entity)| entity)
        .filter(|entity| wanted(world, *entity))
        .collect()
}

/// Compile and check the models that do not run, once the program itself runs.
pub(super) fn prepare(world: &mut World) {
    let programs = ordered_programs(world, |world, entity| {
        world
            .get::<ModelicaModel>(entity)
            .is_some_and(|model| model.is_compiled && !model.is_compiling)
            && world.get::<ProgramModels>(entity).is_some_and(|models| {
                models.models.iter().any(|model| {
                    matches!(
                        model.preparation,
                        Preparation::Waiting | Preparation::Submitted { .. }
                    )
                })
            })
    });
    for entity in programs {
        let Some(running) = world.get::<ResolvedUsdModelicaInterface>(entity).cloned() else {
            continue;
        };
        let mut program = world
            .get_mut::<ProgramModels>(entity)
            .expect("listed above");
        // Out of the World while its assets and channels are used.
        let mut models = std::mem::take(&mut program.models);
        let shared_state = program.shared_state.clone();
        let index = program.running;
        if !matches!(models[index].preparation, Preparation::Ready(_)) {
            models[index].preparation = match check(&shared_state, &running, &running, None) {
                Ok(()) => Preparation::Ready(Box::new(running.clone())),
                Err(error) => Preparation::Failed(error),
            };
        }
        for model in &mut models {
            let previous = std::mem::replace(&mut model.preparation, Preparation::Waiting);
            let own_error = |error: String| {
                error!("[usd-cosim] program model `{}`: {error}", model.name);
                Preparation::Failed(error)
            };
            let next = match previous {
                Preparation::Waiting => match submit(world, entity, model) {
                    Ok(next) => next,
                    Err(error) => own_error(error),
                },
                Preparation::Submitted { request, lease } => {
                    match world.resource_mut::<ModelicaPreparations>().take(request) {
                        None => Preparation::Submitted { request, lease },
                        Some(outcome) => outcome
                            .and_then(|outcome| match outcome {
                                ModelicaPreparationOutcome::Interface(outcome) => Ok(outcome),
                                ModelicaPreparationOutcome::Initialization(_) => {
                                    Err("the worker returned an initialization".to_owned())
                                }
                            })
                            .and_then(|outcome| interfaces::checked_surface(entity, lease, outcome))
                            .and_then(|surface| {
                                check(
                                    &shared_state,
                                    &running,
                                    &surface,
                                    world.get::<UsdModelicaPortContract>(entity),
                                )
                                .map(|()| surface)
                            })
                            .map_or_else(own_error, |surface| {
                                Preparation::Ready(Box::new(surface))
                            }),
                    }
                }
                finished => finished,
            };
            model.preparation = next;
        }
        world
            .get_mut::<ProgramModels>(entity)
            .expect("only its list was taken")
            .models = models;
    }
}

pub(super) fn preparation_needed(programs: Query<&ProgramModels>) -> bool {
    programs.iter().any(|models| {
        models.models.iter().any(|model| {
            matches!(
                model.preparation,
                Preparation::Waiting | Preparation::Submitted { .. }
            )
        })
    })
}

fn submit(world: &mut World, entity: Entity, model: &ProgramModel) -> Result<Preparation, String> {
    let session = world
        .get::<ModelicaModel>(entity)
        .ok_or("the program runs no model")?
        .session_id;
    let Some(lease) = interfaces::asset_lease(
        world,
        entity,
        &model.handle,
        &model.asset_path,
        model.class.as_ref(),
        session,
    )?
    else {
        return Ok(Preparation::Waiting);
    };
    // A value the scene authors for one model need not exist in another.
    let lease = lease.with_optional_values();
    if !interfaces::admit_roots(world, lease.roots())? {
        return Ok(Preparation::Waiting);
    }
    let request = world
        .resource_mut::<ModelicaPreparations>()
        .allocate(lease.generation())?;
    let command = lease.prepare_command(request, entity)?;
    if world
        .resource::<ModelicaChannels>()
        .tx
        .send(command)
        .is_err()
    {
        world.resource_scope(|world, mut preparations: Mut<ModelicaPreparations>| {
            preparations.cancel(request, world.get_resource::<ModelicaChannels>())
        });
        return Err("the Modelica worker channel is closed".to_owned());
    }
    Ok(Preparation::Submitted { request, lease })
}

/// A model may take over when it offers what the running one does: the same
/// inputs, every authored output and every shared state variable.
fn check(
    shared_state: &[String],
    running: &ResolvedUsdModelicaInterface,
    candidate: &ResolvedUsdModelicaInterface,
    contract: Option<&UsdModelicaPortContract>,
) -> Result<(), String> {
    let list = |names: Vec<&String>| {
        names
            .into_iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let different: Vec<_> = running
        .inputs
        .symmetric_difference(&candidate.inputs)
        .collect();
    if !different.is_empty() {
        return Err(format!(
            "its inputs differ from those of the running model: {}",
            list(different)
        ));
    }
    let missing: Vec<_> = contract
        .iter()
        .flat_map(|contract| &contract.outputs)
        .filter(|name| {
            !candidate.outputs.contains(*name) && !candidate.native_outputs.contains(*name)
        })
        .collect();
    if !missing.is_empty() {
        return Err(format!("it lacks the outputs {}", list(missing)));
    }
    let missing: Vec<_> = shared_state
        .iter()
        .filter(|name| !candidate.outputs.contains(*name))
        .collect();
    if !missing.is_empty() {
        return Err(format!("it lacks the shared state {}", list(missing)));
    }
    Ok(())
}

/// Report which model runs, for the peers that follow this one.
pub(super) fn report_running(
    mut commands: Commands,
    programs: Query<(Entity, &ProgramModels, Option<&RunningProgramModel>), Changed<ProgramModels>>,
) {
    for (entity, models, reported) in &programs {
        let running = RunningProgramModel {
            model: models.running().to_owned(),
            pinned: models.pinned,
        };
        if reported != Some(&running) {
            commands.entity(entity).try_insert(running);
        }
    }
}

/// On a peer that follows a host: run the models the host runs.
pub(super) fn follow_host(
    host: Res<HostProgramModels>,
    role: Option<Res<NetworkRole>>,
    mut programs: Query<(
        &lunco_core::GlobalEntityId,
        &UsdPrimPath,
        &mut ProgramModels,
        &mut ModelicaModel,
    )>,
    mut unknown: Local<std::collections::BTreeSet<u64>>,
) {
    if !follows_host(role.as_deref()) {
        return;
    }
    for (gid, path, mut models, mut model) in &mut programs {
        let Some(reported) = host.0.get(&gid.get()) else {
            continue;
        };
        if (models.running() == reported.model && models.pinned == reported.pinned)
            || !model.is_compiled
            || model.is_compiling
            || model.last_error.is_some()
        {
            continue;
        }
        match models.follow(reported) {
            Ok(true) => model.take_over = Some(ModelicaTakeOver::Due),
            Ok(false) => {}
            Err(error) => {
                if unknown.insert(gid.get()) {
                    error!("[usd-cosim] {}: {error}", path.path);
                }
            }
        }
    }
}

pub(super) fn exchange_needed(
    finished: Option<Res<Messages<ModelicaTakeOverFinished>>>,
    programs: Query<&ProgramModels>,
) -> bool {
    finished.is_some_and(|finished| !finished.is_empty())
        || programs.iter().any(|models| models.selected.is_some())
}

/// Finish the changes whose model has answered, then start those whose running
/// model stands at its communication point.
pub(super) fn exchange(world: &mut World) {
    let finished: Vec<_> = world
        .get_resource_mut::<Messages<ModelicaTakeOverFinished>>()
        .map(|mut finished| finished.drain().collect())
        .unwrap_or_default();
    for ModelicaTakeOverFinished { entity, result } in finished {
        if let Err(error) = result.and_then(|()| finish(world, entity)) {
            refuse(world, entity, error);
        }
    }
    let due = ordered_programs(world, |world, entity| {
        world.get::<ModelicaModel>(entity).is_some_and(|model| {
            model.take_over == Some(ModelicaTakeOver::Due)
                && model.in_flight_step.is_none()
                && !model.is_compiling
        })
    });
    for entity in due {
        if let Err(error) = start(world, entity) {
            refuse(world, entity, error);
        }
    }
}

fn start(world: &mut World, entity: Entity) -> Result<(), String> {
    let models = world
        .get::<ProgramModels>(entity)
        .ok_or("the program has no other models")?;
    let index = models.selected.ok_or("no model is selected")?.index;
    let selected = &models.models[index];
    let surface = match &selected.preparation {
        Preparation::Ready(surface) => surface,
        Preparation::Failed(error) => return Err(error.clone()),
        // The clock stands until the model is compiled.
        Preparation::Waiting | Preparation::Submitted { .. } => return Ok(()),
    };
    let variables = world
        .get::<ModelicaVariables>(entity)
        .ok_or("the running model has no published variables")?;
    let state = models
        .shared_state
        .iter()
        .map(|name| match variables.values().get(name) {
            Some(value) if value.is_finite() => Ok((name.clone(), *value)),
            Some(value) => Err(format!("shared state `{name}` is {value}")),
            None => Err(format!("the running model has no shared state `{name}`")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let model = world
        .get::<ModelicaModel>(entity)
        .ok_or("the program runs no model")?;
    let session_id = model
        .session_id
        .checked_add(1)
        .ok_or("Modelica session sequence exhausted")?;
    let mut inputs: Vec<_> = model.pending_step_inputs.clone().unwrap_or_else(|| {
        model
            .inputs
            .iter()
            .map(|(name, value)| (name.clone(), *value))
            .collect()
    });
    inputs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let command = surface.take_over_command(
        entity,
        session_id,
        model.live_solver,
        inputs,
        state,
        model.current_time,
    )?;
    let started = ModelicaTakeOver::Started {
        model_name: surface.outcome.interface.model_name.clone(),
        source_uri: selected.asset_path.clone(),
    };
    world
        .resource::<ModelicaChannels>()
        .tx
        .send(command)
        .map_err(|_| "the Modelica worker channel is closed")?;
    let mut model = world.get_mut::<ModelicaModel>(entity).expect("read above");
    model.session_id = session_id;
    model.take_over = Some(started);
    Ok(())
}

/// Publish the declarations of the model that has taken over.
fn finish(world: &mut World, entity: Entity) -> Result<(), String> {
    let (session, clock) = world
        .get::<ModelicaModel>(entity)
        .map(|model| (model.session_id, model.current_time))
        .ok_or("the program lost its model")?;
    let mut models = world
        .get_mut::<ProgramModels>(entity)
        .ok_or("the program lost its models")?;
    let Selection { index, pin } = models.selected.take().ok_or("no model was selected")?;
    models.pinned |= pin;
    let previous = std::mem::replace(&mut models.running, index);
    models.changed_at = Some(clock);
    let names = (
        models.models[previous].name.clone(),
        models.models[index].name.clone(),
    );
    let asset_path = models.models[index].asset_path.clone();
    let Preparation::Ready(surface) = &models.models[index].preparation else {
        return Err("the model that took over was not prepared".to_owned());
    };
    let surface = surface.for_session(session);
    interfaces::publish(world, entity, surface)?;
    if let Some(mut component) = world.get_mut::<SimComponent>(entity) {
        component.model_name = asset_path;
    }
    keep_checked_ports(world, entity, session);
    report(
        world,
        entity,
        PROGRAM_MODEL_CHANGED,
        Severity::Info,
        format!("changed from `{}` to `{}`", names.0, names.1),
    );
    Ok(())
}

/// The ports of the running model were checked before it took over, so its new
/// session needs no other check. That check would also ask each model for the
/// values the scene authors for another one.
fn keep_checked_ports(world: &mut World, entity: Entity, session_id: u64) {
    world
        .entity_mut(entity)
        .insert(ValidatedUsdModelicaPortContract { session_id });
}

fn refuse(world: &mut World, entity: Entity, error: String) {
    if let Some(mut model) = world.get_mut::<ModelicaModel>(entity) {
        model.take_over = None;
        // A model that was asked to start leaves the running one its session.
        let session = model.session_id;
        let running = world
            .get::<ResolvedUsdModelicaInterface>(entity)
            .map(|surface| surface.for_session(session));
        if let Some(running) = running {
            world.entity_mut(entity).insert(running);
        }
        keep_checked_ports(world, entity, session);
    }
    let mut detail = error;
    if let Some(mut models) = world.get_mut::<ProgramModels>(entity) {
        if let Some(Selection { index, .. }) = models.selected.take() {
            detail = format!(
                "`{}` cannot take over, `{}` goes on: {detail}",
                models.models[index].name,
                models.running()
            );
        }
    }
    warn!("[usd-cosim] program model refused: {detail}");
    report(
        world,
        entity,
        PROGRAM_MODEL_REFUSED,
        Severity::Warning,
        detail,
    );
}

fn report(world: &mut World, entity: Entity, name: &str, severity: Severity, detail: String) {
    let path = world
        .get::<UsdPrimPath>(entity)
        .map_or_else(|| format!("{entity:?}"), |path| path.path.clone());
    let source = world
        .get::<lunco_core::GlobalEntityId>(entity)
        .map_or(0, |id| id.get());
    world.trigger(TelemetryEvent {
        name: name.to_owned(),
        source,
        severity,
        data: TelemetryValue::String(format!("{path}: {detail}")),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models(minimum_secs: f64) -> ProgramModels {
        let model = |name: &str| ProgramModel {
            name: name.to_owned(),
            handle: Handle::default(),
            asset_path: format!("{name}.mo"),
            class: None,
            preparation: Preparation::Waiting,
        };
        ProgramModels {
            shared_state: vec!["soc".to_owned()],
            minimum_secs,
            models: vec![model("detailed"), model("simple")],
            running: 0,
            selected: None,
            pinned: false,
            changed_at: None,
            followed: None,
        }
    }

    fn change(models: &mut ProgramModels, clock: f64) {
        let selection = models.selected.take().expect("a selected model");
        models.running = selection.index;
        models.pinned |= selection.pin;
        models.changed_at = Some(clock);
    }

    #[test]
    fn a_pin_and_the_minimum_time_hold_off_a_policy_but_not_a_person() {
        let mut program = models(2.0);
        assert!(program.select("missing", false, 0.0).is_err());
        assert_eq!(program.select("detailed", false, 0.0), Ok(false));
        assert_eq!(program.select("simple", false, 1.0), Ok(true));
        assert!(program.select("detailed", true, 1.0).is_err());
        change(&mut program, 1.0);

        assert!(program.select("detailed", false, 2.9).is_err());
        assert_eq!(program.select("detailed", true, 2.9), Ok(true));
        change(&mut program, 2.9);
        assert!(program.is_pinned());

        assert!(program.select("simple", false, 9.0).is_err());
        program.pinned = false;
        assert_eq!(program.select("simple", false, 9.0), Ok(true));
    }

    #[test]
    fn a_peer_tries_the_hosts_model_once_until_the_host_changes_it() {
        let mut program = models(5.0);
        let host = |model: &str, pinned| RunningProgramModel {
            model: model.to_owned(),
            pinned,
        };
        assert_eq!(program.follow(&host("simple", true)), Ok(true));
        assert!(program.pinned);
        program.selected = None; // refused here
        assert_eq!(program.follow(&host("simple", true)), Ok(false));
        assert_eq!(program.follow(&host("detailed", false)), Ok(false));
        assert_eq!(program.follow(&host("simple", false)), Ok(true));
        assert!(program.follow(&host("missing", false)).is_ok());
        program.selected = None;
        assert!(program.follow(&host("missing", false)).is_err());
    }

    #[test]
    fn a_restart_returns_to_the_programs_own_model() {
        let mut program = models(0.0);
        assert_eq!(program.select("simple", true, 1.0), Ok(true));
        change(&mut program, 1.0);
        assert_eq!(program.restart(), ("detailed.mo".to_owned(), None));
        assert_eq!(program.running(), "detailed");
        assert!(!program.is_pinned());
    }
}
