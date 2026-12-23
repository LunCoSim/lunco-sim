//! Readiness: what the world is still waiting on, and what that waiting freezes.
//!
//! # The problem
//!
//! A scene does not become real all at once. A `.usda` loads, entities appear,
//! their programs (Modelica models, rhai scripts) are handed to a compiler, and
//! the compiler answers some frames — sometimes some *seconds* — later. Physics,
//! meanwhile, starts integrating immediately.
//!
//! The gap is not theoretical. A descent lander spawned with a guidance model
//! fell **55 m** before `begin: Compile model=DescentGuidance` appeared in the
//! log: by the time the thing that was supposed to fly it existed, it was
//! already somewhere else, at speed. Every "the vehicle was fine yesterday"
//! report of this shape is the same race.
//!
//! # The model
//!
//! Anything that will make an object controllable, collidable or correct
//! **declares itself** before it starts and clears when it finishes:
//!
//! ```ignore
//! let ticket = readiness.begin(Subject::Entity(e), kinds::PROGRAM_COMPILE, "DescentGuidance");
//! // …compile off-thread…
//! readiness.finish(ticket);
//! ```
//!
//! Three concepts, and keeping them apart is the whole design:
//!
//! | | Owner | Question |
//! |---|---|---|
//! | **Item** | the producer | "I am not ready yet" |
//! | **Action** | [policy](#policy) | "so what?" |
//! | **Effect** | the effector | "then freeze this" |
//!
//! A producer never decides whether the world stops — it cannot know whether a
//! given compile matters. It states a fact; policy interprets it.
//!
//! # Policy
//!
//! Every pending item is mapped to an [`Action`] — [`Proceed`](Action::Proceed),
//! [`HoldEntity`](Action::HoldEntity) or [`HoldWorld`](Action::HoldWorld) — by the
//! `readiness.action` hook ([`READINESS_HOOK`]), authored in
//! `assets/scripting/policy/readiness.rhai`. The action set is **closed**: policy
//! chooses between behaviours the engine already implements, so a bad rule can
//! pick the wrong one but cannot invent an unsafe one.
//!
//! Actions are re-evaluated **every frame**, not decided once at `begin`. That is
//! what makes a rule a function of `elapsed_s` and keeps the policy hot-swappable:
//! re-register the hook and the next frame obeys it. A pending item that reaches
//! the deadline is different: it is a terminal readiness failure, so the engine
//! raises a runtime fault and keeps the hold in force instead of releasing an
//! unresolved world.
//!
//! The scheduled policy call carries `Core/Simulation/Behavior`, sampled from
//! `Time<Fixed>` and sequenced by `SimTick`. Rhai policies can reject direct calls
//! from lifecycle, UI, or REPL cycles instead of treating them as readiness work.
//!
//! With no hook registered, [`Action::builtin`] decides — the same rule the
//! shipped policy states, so an app with no scripting behaves identically.
//!
//! # Effect
//!
//! This crate computes [`ReadinessState`] and marks held entities with
//! [`HeldForReadiness`]; it does not enforce anything and does not depend on a
//! physics engine. `lunco_physics::readiness` is the effector that turns
//! `world_hold` into a `PhysicsHolds` reason and [`HeldForReadiness`] into
//! disabled bodies and colliders.

pub mod presentation;

use std::collections::BTreeMap;

use bevy::prelude::*;
use lunco_core::{RuntimeClock, RuntimeCycle, RuntimeExecutionContext, RuntimePhase, RuntimeRoute};
use lunco_hooks::HookValue as H;
use lunco_settings::{AppSettingsExt, SettingsSection};
use serde::{Deserialize, Serialize};

/// Hook id for the readiness policy: `(context) -> action name`.
///
/// Authored in `assets/scripting/policy/readiness.rhai`, entry `readiness_action`.
/// Its `elapsed_s` / `elapsed_ticks` inputs are counted on the **fixed** clock, so
/// the same run reaches the same verdict at the same tick on every machine. The
/// scheduled invocation carries the core simulation route and fixed-clock sample.
pub const READINESS_HOOK: &str = "readiness.action";

lunco_hooks::declare_hook! {
    id: READINESS_HOOK,
    owner: "lunco-readiness",
    description: "Map a pending readiness fact to a closed engine action.",
    signature: [ctx: Map],
    output: String,
    deterministic: true,
    required: false,
    installable: true,
}

pub mod scene_loading;
pub use scene_loading::SceneLoading;

/// What a pending item is waiting for. A `&'static str` so it can be matched in
/// Rust and read by name in policy; the constants below are the vocabulary the
/// shipped policy knows.
pub mod kinds {
    /// The scene itself is still composing — entities, colliders and terrain are
    /// still arriving. Nothing in the world is trustworthy yet.
    pub const SCENE_LOAD: &str = "scene_load";
    /// A program (Modelica model, rhai script, …) that will drive a subject is
    /// being compiled or loaded.
    pub const PROGRAM_COMPILE: &str = "program_compile";
    /// A subject's simulation participant is being initialised — solver
    /// allocated, ports bound, first step not yet taken.
    pub const PARTICIPANT_INIT: &str = "participant_init";
    /// A required scene program failed after it was dispatched. This is distinct
    /// from a slow compile: the policy may fail closed indefinitely, or an
    /// operator may explicitly choose best-effort continuation.
    pub const PROGRAM_FAILED: &str = "program_failed";
}

/// Default behavior for failed required Modelica programs.
///
/// This is a default, not the final authority: the Rhai readiness policy sees
/// both this choice and its resulting action and may override it for a scene.
#[derive(Resource, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ReadinessSettings {
    /// Continue physics after a Modelica failure. Off by default: a failed
    /// controller or generated island makes the assembly invalid.
    pub ignore_failed_models: bool,
}

impl SettingsSection for ReadinessSettings {
    const KEY: &'static str = "readiness";
}

/// Who is not ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Subject {
    /// The scene as a whole.
    World,
    /// One object. Only this object need be frozen — the rest of the world can
    /// carry on around it.
    Entity(Entity),
}

/// What the engine does about a pending item.
///
/// A **closed** set: policy picks one of these, so an authored rule can be wrong
/// but cannot be unsafe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action {
    /// Let the world run. The item is still tracked and still reported — this
    /// says the wait does not justify freezing anything.
    #[default]
    Proceed,
    /// Freeze the subject alone: it neither moves nor collides until it is ready,
    /// while everything around it keeps simulating. `Subject::World` cannot be
    /// frozen this way and escalates to [`Action::HoldWorld`].
    HoldEntity,
    /// Freeze all physics until the item clears.
    HoldWorld,
}

impl Action {
    /// Parse a policy's answer. Unknown text is [`None`] so the caller can warn
    /// and fall back rather than silently choosing something.
    pub fn parse(s: &str) -> Option<Action> {
        match s {
            "proceed" => Some(Action::Proceed),
            "hold_entity" => Some(Action::HoldEntity),
            "hold_world" => Some(Action::HoldWorld),
            _ => None,
        }
    }

    /// The name policy uses for this action.
    pub fn name(self) -> &'static str {
        match self {
            Action::Proceed => "proceed",
            Action::HoldEntity => "hold_entity",
            Action::HoldWorld => "hold_world",
        }
    }

    /// The engine's own rule, used when no policy hook is registered (and when
    /// one is registered but faults). `assets/scripting/policy/readiness.rhai`
    /// states the same rule, so scripted and unscripted hosts agree.
    ///
    /// `elapsed_s` is fixed-clock seconds (`elapsed_ticks × timestep`), never
    /// wall-clock: see [`evaluate_readiness`].
    ///
    /// - A loading scene holds the world: nothing in it is trustworthy yet.
    /// - A program or participant that a *specific object* is waiting on freezes
    ///   that object only. A rover whose script has not compiled must not roll
    ///   away, but a second rover that is ready has no reason to wait for it.
    /// - The same wait for the world as a whole holds the world.
    /// - The deadline ([`Self::DEADLINE_S`], counted in fixed ticks by
    ///   [`Self::deadline_ticks`]) is a terminal failure boundary for an open wait. It
    ///   is enforced by [`evaluate_readiness`], which raises a runtime fault and
    ///   keeps the world held; it is never a permission to proceed with an
    ///   unresolved item. A [`kinds::PROGRAM_FAILED`] item is not an open wait:
    ///   its label names the failure and the policy decides its effect.
    pub fn builtin(kind: &str, subject: Subject, _elapsed_s: f64) -> Action {
        match (kind, subject) {
            (kinds::SCENE_LOAD, _) => Action::HoldWorld,
            (kinds::PROGRAM_COMPILE | kinds::PARTICIPANT_INIT, Subject::Entity(_)) => {
                Action::HoldEntity
            }
            (kinds::PROGRAM_COMPILE | kinds::PARTICIPANT_INIT, Subject::World) => Action::HoldWorld,
            _ => Action::Proceed,
        }
    }

    /// How long any single item may remain pending before the engine raises a
    /// terminal readiness fault, in seconds of fixed-clock time. Equal to
    /// wall-clock seconds only when the fixed clock is keeping up.
    pub const DEADLINE_S: f64 = 60.0;

    /// [`Self::DEADLINE_S`] as a whole number of fixed ticks of `timestep`
    /// seconds: the bound the engine counts against.
    ///
    /// Counted in ticks rather than wall-clock seconds so the terminal verdict is
    /// *reproducible*: a slow machine and a fast one both fault at the same tick,
    /// hence at the same simulation state, and a recorded run replays.
    pub fn deadline_ticks(timestep: f64) -> u64 {
        (Self::DEADLINE_S / timestep).round() as u64
    }
}

/// Handle to one declared wait. Returned by [`ReadinessRegistry::begin`] and
/// closed by [`ReadinessRegistry::finish`].
///
/// Opaque, so the only thing a producer can do with it is give it back. Ids are
/// never reused, which is what makes [`finish`](ReadinessRegistry::finish)
/// idempotent: a second call names a wait that is already closed, not somebody
/// else's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReadinessTicket(u64);

/// One declared, not-yet-finished wait.
#[derive(Clone, Debug)]
pub struct PendingItem {
    /// Who is waiting.
    pub subject: Subject,
    /// What is being waited on — one of [`kinds`].
    pub kind: &'static str,
    /// Human-readable detail for diagnostics (a model name, a file stem).
    pub label: String,
    /// Fixed ticks since this item was declared. The authoritative age: it is the
    /// same number on every machine for the same run, which is what makes the
    /// terminal fault at [`Action::deadline_ticks`] reproducible.
    pub elapsed_ticks: u64,
    /// [`Self::elapsed_ticks`] in seconds of fixed-clock time (`ticks × timestep`).
    /// Derived, not measured — kept because policy and the API report seconds.
    pub elapsed_s: f64,
    /// The action currently in force, as decided by policy this frame.
    pub action: Action,
    /// Set once the item has been reported as overdue, so the warning is emitted
    /// exactly once per item rather than every frame.
    warned: bool,
}

/// Everything the world is currently waiting on.
///
/// Producers hold `ResMut<ReadinessRegistry>` and call [`begin`](Self::begin) /
/// [`finish`](Self::finish). Nothing else should write to it.
#[derive(Resource, Clone, Debug, Default)]
pub struct ReadinessRegistry {
    items: BTreeMap<u64, PendingItem>,
    next: u64,
}

impl ReadinessRegistry {
    /// Declare that `subject` is not ready, and why.
    ///
    /// The returned ticket must be spent with [`finish`](Self::finish) on every
    /// path out — including failure. An abandoned ticket is a wait that never
    /// clears; the deadline is a terminal fault boundary, and the overdue error
    /// names a producer that failed to close its ticket.
    pub fn begin(
        &mut self,
        subject: Subject,
        kind: &'static str,
        label: impl Into<String>,
    ) -> ReadinessTicket {
        let id = self.next;
        self.next += 1;
        let label = label.into();
        let action = Action::builtin(kind, subject, 0.0);
        debug!("[readiness] begin {kind} {subject:?} {label}");
        self.items.insert(
            id,
            PendingItem {
                subject,
                kind,
                label,
                elapsed_ticks: 0,
                elapsed_s: 0.0,
                action,
                warned: false,
            },
        );
        ReadinessTicket(id)
    }

    /// Clear a wait. Idempotent — closing an already-closed wait does nothing,
    /// so a producer that parks its ticket in a component (the usual shape) can
    /// close it without first proving it is still open.
    pub fn finish(&mut self, ticket: ReadinessTicket) {
        if let Some(item) = self.items.remove(&ticket.0) {
            debug!(
                "[readiness] ready {} {:?} {} after {} ticks ({:.2}s)",
                item.kind, item.subject, item.label, item.elapsed_ticks, item.elapsed_s
            );
        }
    }

    /// Drop every wait. Called on scene teardown: the next scene's readiness is
    /// declared by the next scene's producers.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Everything still pending, oldest ticket first.
    pub fn pending(&self) -> impl Iterator<Item = &PendingItem> + '_ {
        self.items.values()
    }

    /// Is anything at all pending?
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Number of pending items.
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

/// The current *decision*, derived from the registry each frame. This is what an
/// effector reads; the registry itself is the producers' surface.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct ReadinessState {
    /// At least one pending item asked to freeze all physics.
    pub world_hold: bool,
    /// Entities that at least one pending item asked to freeze individually.
    pub held_entities: Vec<Entity>,
    /// At least one entity is held by a wait that can still end. A hold by a
    /// [`kinds::PROGRAM_FAILED`] item alone does not end.
    pub entity_waits: bool,
}

impl ReadinessState {
    /// Whether the scene as a whole must still wait. A failed program freezes
    /// its own subject and leaves the rest of the scene to run.
    pub fn holds_scene(&self) -> bool {
        self.world_hold || self.entity_waits
    }
}

/// Marks an entity frozen because something it needs is not ready.
///
/// Maintained by [`evaluate_readiness`] from [`ReadinessState`]. The physics
/// effector watches this component; anything else that must stand still while an
/// object is not ready (an animation driver, an audio source) can watch it too,
/// which is why the mark is a component rather than a private detail of the
/// physics bridge.
#[derive(Component, Debug, Clone, Copy)]
pub struct HeldForReadiness;

/// Ask policy what to do about one pending item.
///
/// Consults [`READINESS_HOOK`] and falls back to [`Action::builtin`] when no hook
/// is registered, when it faults, or when it answers with something outside the
/// closed action set.
fn decide(
    hooks: &lunco_hooks::HookRegistry,
    kind: &str,
    subject: Subject,
    label: &str,
    elapsed_ticks: u64,
    deadline_ticks: u64,
    elapsed_s: f64,
    deadline_s: f64,
    settings: &ReadinessSettings,
    runtime_context: RuntimeExecutionContext,
) -> Action {
    let entity_bits = match subject {
        Subject::Entity(e) => e.to_bits() as i64,
        Subject::World => -1,
    };
    let default_action = if kind == kinds::PROGRAM_FAILED && settings.ignore_failed_models {
        Action::Proceed
    } else if kind == kinds::PROGRAM_FAILED {
        // A failed participant is terminal for that participant, not for every
        // unrelated body in the scene. Keep the world-wide escalation only for
        // a genuinely world-scoped failure.
        match subject {
            Subject::Entity(_) => Action::HoldEntity,
            Subject::World => Action::HoldWorld,
        }
    } else {
        Action::builtin(kind, subject, elapsed_s)
    };
    let ctx = H::map([
        ("kind", H::str(kind)),
        (
            "subject",
            H::str(match subject {
                Subject::World => "world",
                Subject::Entity(_) => "entity",
            }),
        ),
        ("entity", H::Int(entity_bits)),
        ("label", H::str(label)),
        ("elapsed_s", H::Float(elapsed_s)),
        ("deadline_s", H::Float(deadline_s)),
        // The same two bounds in the unit the engine actually counts in. Policy
        // may branch on either; seconds are derived from ticks, so they agree.
        ("elapsed_ticks", H::Int(elapsed_ticks as i64)),
        ("deadline_ticks", H::Int(deadline_ticks as i64)),
        ("default_action", H::str(default_action.name())),
        (
            "ignore_failed_models",
            H::Bool(settings.ignore_failed_models),
        ),
    ]);

    let fallback = || default_action;
    let Some(result) = hooks.invoke_with_context(READINESS_HOOK, &[ctx], runtime_context) else {
        return fallback();
    };
    match result {
        Ok(v) => match v.as_str().and_then(Action::parse) {
            Some(action) => action,
            None => {
                bevy::log::warn_once!(
                    "[readiness] policy returned {v:?}, which is not one of \
                     proceed / hold_entity / hold_world — using the built-in rule"
                );
                fallback()
            }
        },
        Err(err) => {
            bevy::log::warn_once!("[readiness] policy faulted ({err}); using the built-in rule");
            fallback()
        }
    }
}

/// Age every pending item, re-run policy over it, and publish [`ReadinessState`].
///
/// Ages on the **fixed** clock (`Time<Fixed>`), counting whole fixed ticks — the
/// same steps `lunco_core_runtime::SimTick` counts. Wall-clock (`Time<Real>`) was the
/// obvious choice and the wrong one: a compile does take as long as it takes, but
/// measuring the terminal verdict in wall-clock seconds makes the tick at which
/// physics faults a function of how fast the machine is, so a slow box stops at a
/// different simulation state than a fast one and a recording does not replay.
/// Counting ticks faults at the same tick everywhere.
///
/// The trade this makes deliberately: a world whose fixed clock is not stepping
/// (paused) does not age its waits, so the terminal threshold does not burn down
/// while paused. That is not a hang — pause is a state the user chose and can see
/// — whereas a wall-clock threshold expiring behind a pause screen would fault a
/// frozen world without a fixed-tick cause.
///
/// Runs in `PreUpdate` (not `FixedPreUpdate`) because the effector reads
/// [`ReadinessState`] per frame; it simply consumes however many fixed ticks
/// elapsed since it last ran.
pub fn evaluate_readiness(
    time: Res<Time<Fixed>>,
    sim_tick: Res<lunco_core_runtime::SimTick>,
    entities: &bevy::ecs::entity::Entities,
    mut registry: ResMut<ReadinessRegistry>,
    mut state: ResMut<ReadinessState>,
    settings: Res<ReadinessSettings>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    hooks: Res<lunco_hooks::HookRegistry>,
    // Fixed-clock elapsed at the previous run. `Time<Fixed>::delta` is one step's
    // duration whatever happened this frame, so the number of steps has to come
    // from the difference in elapsed time.
    mut last_fixed_s: Local<f64>,
) {
    let timestep = time.timestep().as_secs_f64();
    let deadline_ticks = Action::deadline_ticks(timestep);
    let now_fixed_s = time.elapsed_secs_f64();
    let steps = if timestep > 0.0 {
        (((now_fixed_s - *last_fixed_s) / timestep).round() as i64).max(0) as u64
    } else {
        0
    };
    *last_fixed_s = now_fixed_s;
    let runtime_context = RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(RuntimeRoute::core(RuntimeCycle::Simulation)),
        phase: RuntimePhase::Behavior,
        clock: RuntimeClock::Simulation,
        time_seconds: Some(now_fixed_s),
        delta_seconds: Some(steps as f64 * timestep),
        sequence: Some(sim_tick.0),
        producer: None,
    };
    let mut world_hold = false;
    let mut held: Vec<Entity> = Vec::new();
    let mut entity_waits = false;

    // A despawned subject can never report ready, so its waits die with it.
    // Doing this here rather than asking producers to clean up on despawn is
    // deliberate: a producer that forgets leaks a permanent hold, and "every
    // producer must also handle teardown" is exactly the contract that gets
    // dropped when a scene reload despawns things out from under it.
    registry.items.retain(|_, item| match item.subject {
        Subject::Entity(e) => entities.contains(e),
        Subject::World => true,
    });

    for item in registry.items.values_mut() {
        item.elapsed_ticks += steps;
        item.elapsed_s = item.elapsed_ticks as f64 * timestep;
        // A failed program is a settled fact, not a wait that can be left open:
        // its label names the failure and policy alone decides its effect.
        let can_leak = item.kind != kinds::PROGRAM_FAILED;
        if can_leak && item.elapsed_ticks >= deadline_ticks {
            if !item.warned {
                item.warned = true;
                let (fault_entity, subject) = match item.subject {
                    Subject::World => (None, "world".to_string()),
                    Subject::Entity(entity) => (Some(entity), format!("entity:{entity:?}")),
                };
                let detail = format!(
                    "{} {:?} '{}' remained pending for {} fixed ticks ({:.3}s); \
                     producer failed to close its readiness ticket",
                    item.kind, item.subject, item.label, item.elapsed_ticks, item.elapsed_s,
                );
                error!("[readiness] terminal failure: {detail}");
                faults.raise("readiness-timeout", fault_entity, subject, detail);
            }
            // A faulted readiness item is never allowed to pass through policy,
            // including a policy that explicitly returns `proceed`.
            item.action = Action::HoldWorld;
        } else {
            item.action = decide(
                &hooks,
                item.kind,
                item.subject,
                &item.label,
                item.elapsed_ticks,
                deadline_ticks,
                item.elapsed_s,
                Action::DEADLINE_S,
                &settings,
                runtime_context,
            );
        }

        match (item.action, item.subject) {
            (Action::HoldWorld, _) => world_hold = true,
            // A world-subject item cannot freeze "just itself" — there is no
            // object to freeze — so the request escalates rather than evaporating.
            (Action::HoldEntity, Subject::World) => world_hold = true,
            (Action::HoldEntity, Subject::Entity(e)) => {
                held.push(e);
                entity_waits |= can_leak;
            }
            (Action::Proceed, _) => {}
        }
    }

    held.sort_unstable();
    held.dedup();

    let next = ReadinessState {
        world_hold,
        held_entities: held,
        entity_waits,
    };
    if *state != next {
        *state = next;
    }
}

/// Add and remove [`HeldForReadiness`] to match [`ReadinessState`].
///
/// Split from [`evaluate_readiness`] so the decision is testable without a
/// command queue, and so the mark is applied in one place.
pub fn apply_readiness_marks(
    state: Res<ReadinessState>,
    marked: Query<Entity, With<HeldForReadiness>>,
    mut commands: Commands,
) {
    // `try_*` rather than the panicking forms: the subject is live when
    // `evaluate_readiness` builds `held_entities`, but a scene load despawns
    // whole subtrees between this queue and its apply. That window is inherent
    // to deferred commands, so the reaper above cannot close it.
    for entity in &state.held_entities {
        if !marked.contains(*entity) {
            commands.entity(*entity).try_insert(HeldForReadiness);
        }
    }
    for entity in &marked {
        if !state.held_entities.contains(&entity) {
            commands.entity(entity).try_remove::<HeldForReadiness>();
        }
    }
}

/// Installs the readiness registry and its per-frame evaluation.
///
/// Enforcement is **not** here — see `lunco_physics::readiness` for the effector
/// that turns these decisions into frozen physics.
pub struct ReadinessPlugin;

/// System set holding readiness evaluation, so an effector can order itself
/// after the decision it consumes.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadinessSet;

impl Plugin for ReadinessPlugin {
    fn build(&self, app: &mut App) {
        app.register_settings_section::<ReadinessSettings>()
            .init_resource::<ReadinessRegistry>()
            .init_resource::<ReadinessState>()
            .init_resource::<lunco_hooks::HookRegistry>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .init_resource::<lunco_core::SceneTransitionCoordinator>()
            .init_resource::<lunco_core::SceneMountState>()
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .init_resource::<SceneLoading>()
            .add_systems(
                PreUpdate,
                (evaluate_readiness, apply_readiness_marks)
                    .chain()
                    .in_set(ReadinessSet),
            )
            .add_systems(PostUpdate, scene_loading::publish_scene_loading);
        if !app.is_plugin_added::<presentation::PresentationReadinessPlugin>() {
            app.add_plugins(presentation::PresentationReadinessPlugin);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(ReadinessPlugin);
        app.init_resource::<Time<Fixed>>();
        app.init_resource::<lunco_core_runtime::SimTick>();
        app
    }

    fn app_and_hooks() -> (App, lunco_hooks::HookRegistry) {
        let app = app();
        let hooks = app.world().resource::<lunco_hooks::HookRegistry>().clone();
        (app, hooks)
    }

    /// The deadline is authored in ticks; the seconds figure the policy sees must
    /// be the same bound, not a second opinion.
    #[test]
    fn the_deadline_states_one_bound_in_two_units() {
        assert_eq!(Action::deadline_ticks(1.0 / 60.0), 3_600);
        assert_eq!(Action::deadline_ticks(0.001), 60_000);
    }

    /// Ages come from fixed ticks, so a wait's reported seconds are a multiple of
    /// the timestep — the property that makes the terminal verdict reproducible.
    #[test]
    fn a_waits_age_is_a_whole_number_of_fixed_ticks() {
        let mut app = app();
        app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::World,
            kinds::SCENE_LOAD,
            "s",
        );
        for _ in 0..8 {
            app.update();
        }
        let timestep = app
            .world()
            .resource::<Time<Fixed>>()
            .timestep()
            .as_secs_f64();
        let registry = app.world().resource::<ReadinessRegistry>();
        let item = registry.pending().next().expect("still pending");
        assert!(
            (item.elapsed_s - item.elapsed_ticks as f64 * timestep).abs() < 1e-9,
            "elapsed_s must be derived from the tick count, got {} s / {} ticks",
            item.elapsed_s,
            item.elapsed_ticks
        );
    }

    /// The default rule, stated as behaviour rather than as a table: a loading
    /// scene stops the world; one object's compile stops that object.
    #[test]
    fn builtin_rule_scopes_the_hold_to_who_is_waiting() {
        let e = Entity::from_raw_u32(7).unwrap();
        assert_eq!(
            Action::builtin(kinds::SCENE_LOAD, Subject::World, 0.0),
            Action::HoldWorld
        );
        assert_eq!(
            Action::builtin(kinds::PROGRAM_COMPILE, Subject::Entity(e), 0.0),
            Action::HoldEntity
        );
        assert_eq!(
            Action::builtin(kinds::PROGRAM_COMPILE, Subject::World, 0.0),
            Action::HoldWorld
        );
    }

    /// A wait that outlives the deadline is a terminal failure. The engine keeps
    /// the world held and exposes the fault instead of running against unresolved
    /// state.
    #[test]
    fn builtin_never_releases_an_unresolved_wait() {
        let e = Entity::from_raw_u32(1).unwrap();
        assert_eq!(
            Action::builtin(kinds::SCENE_LOAD, Subject::World, Action::DEADLINE_S),
            Action::HoldWorld
        );
        assert_eq!(
            Action::builtin(
                kinds::PROGRAM_COMPILE,
                Subject::Entity(e),
                Action::DEADLINE_S
            ),
            Action::HoldEntity
        );
    }

    #[test]
    fn overdue_wait_raises_a_terminal_fault_and_keeps_the_world_held() {
        let mut app = app();
        app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::World,
            kinds::PARTICIPANT_INIT,
            "USD physics admission",
        );
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .advance_by(std::time::Duration::from_secs_f64(Action::DEADLINE_S));

        app.update();

        let fault = app
            .world()
            .resource::<lunco_core::RuntimeFaults>()
            .first
            .as_ref()
            .expect("an overdue readiness item must fault");
        assert_eq!(fault.kind, "readiness-timeout");
        assert!(fault.detail.contains("USD physics admission"));
        assert!(app.world().resource::<ReadinessState>().world_hold);
        assert_eq!(
            app.world()
                .resource::<ReadinessRegistry>()
                .pending()
                .next()
                .expect("the failed ticket remains visible")
                .action,
            Action::HoldWorld
        );
    }

    /// A failed program is a settled fact the policy acts on, not an open wait:
    /// past the deadline it raises no leaked-ticket fault, and a best-effort
    /// setting keeps the world running.
    #[test]
    fn a_failed_program_past_the_deadline_keeps_its_policy_action() {
        let mut app = app();
        app.insert_resource(ReadinessSettings {
            ignore_failed_models: true,
        });
        let e = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(e),
            kinds::PROGRAM_FAILED,
            "Guidance.mo failed: USD input `throttle` has no checked Modelica input",
        );
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .advance_by(std::time::Duration::from_secs_f64(Action::DEADLINE_S));

        app.update();

        assert!(
            app.world()
                .resource::<lunco_core::RuntimeFaults>()
                .first
                .is_none(),
            "a failed program must not be reported as a leaked readiness ticket"
        );
        assert!(!app.world().resource::<ReadinessState>().world_hold);
        assert_eq!(
            app.world()
                .resource::<ReadinessRegistry>()
                .pending()
                .next()
                .expect("the failure stays listed")
                .action,
            Action::Proceed
        );
    }

    /// An entity waiting on its program is marked; the mark clears when the wait
    /// does. This is the whole per-object contract, end to end.
    #[test]
    fn a_waiting_entity_is_marked_and_unmarked() {
        let mut app = app();
        let e = app.world_mut().spawn_empty().id();
        let ticket = app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(e),
            kinds::PROGRAM_COMPILE,
            "guidance",
        );

        app.update();
        assert!(app.world().entity(e).contains::<HeldForReadiness>());
        assert!(
            !app.world().resource::<ReadinessState>().world_hold,
            "one object's compile must not stop the world"
        );

        app.world_mut()
            .resource_mut::<ReadinessRegistry>()
            .finish(ticket);
        app.update();
        assert!(!app.world().entity(e).contains::<HeldForReadiness>());
    }

    /// Two objects, one waiting: the other must not be frozen on its behalf.
    #[test]
    fn a_held_object_does_not_freeze_its_neighbour() {
        let mut app = app();
        let waiting = app.world_mut().spawn_empty().id();
        let ready = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(waiting),
            kinds::PROGRAM_COMPILE,
            "x",
        );

        app.update();
        assert!(app.world().entity(waiting).contains::<HeldForReadiness>());
        assert!(!app.world().entity(ready).contains::<HeldForReadiness>());
    }

    /// A scene load holds the world, not an object.
    #[test]
    fn scene_load_holds_the_world() {
        let mut app = app();
        app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::World,
            kinds::SCENE_LOAD,
            "scene.usda",
        );
        app.update();
        let state = app.world().resource::<ReadinessState>();
        assert!(state.world_hold);
        assert!(state.held_entities.is_empty());
    }

    /// A despawned entity can never report ready, so its waits go with it — and
    /// the registry does that itself, because a producer whose subject vanished
    /// mid-reload is exactly the producer least likely to be around to clean up.
    #[test]
    fn a_despawned_subject_takes_its_waits_with_it() {
        let mut app = app();
        let e = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(e),
            kinds::PROGRAM_COMPILE,
            "x",
        );
        app.update();
        assert_eq!(app.world().resource::<ReadinessRegistry>().len(), 1);

        app.world_mut().despawn(e);
        app.update();
        assert!(app.world().resource::<ReadinessRegistry>().is_empty());
        assert!(
            app.world()
                .resource::<ReadinessState>()
                .held_entities
                .is_empty()
        );
    }

    /// Policy overrides the built-in rule, and re-registering it takes effect on
    /// the next frame — the "customisable in realtime" requirement.
    #[test]
    fn policy_overrides_the_builtin_and_can_be_swapped_live() {
        let (mut app, hooks) = app_and_hooks();
        use lunco_hooks::{HookResult, RegisteredHook, ScriptHook};
        use std::sync::Arc;

        struct Fixed(&'static str);
        impl ScriptHook for Fixed {
            fn invoke(&self, _invocation: &lunco_hooks::HookInvocation<'_>) -> HookResult {
                Ok(H::str(self.0))
            }
        }
        let install = |answer: &'static str| {
            hooks.register(RegisteredHook {
                id: READINESS_HOOK.into(),
                backend: "rust".into(),
                deterministic: false,
                hook: Arc::new(Fixed(answer)),
            });
        };

        let e = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::Entity(e),
            kinds::PROGRAM_COMPILE,
            "x",
        );

        // Built-in would freeze the object; policy says carry on.
        install("proceed");
        app.update();
        assert!(!app.world().entity(e).contains::<HeldForReadiness>());

        // Swap the rule with the item still pending — no restart, no re-declare.
        install("hold_world");
        app.update();
        assert!(app.world().resource::<ReadinessState>().world_hold);
    }

    /// A policy that answers with nonsense must not be obeyed, and must not take
    /// the engine down either — the built-in rule stands in.
    #[test]
    fn an_unparseable_policy_answer_falls_back_to_the_builtin() {
        let (mut app, hooks) = app_and_hooks();
        use lunco_hooks::{HookResult, RegisteredHook, ScriptHook};
        use std::sync::Arc;

        struct Nonsense;
        impl ScriptHook for Nonsense {
            fn invoke(&self, _invocation: &lunco_hooks::HookInvocation<'_>) -> HookResult {
                Ok(H::str("melt_the_reactor"))
            }
        }
        hooks.register(RegisteredHook {
            id: READINESS_HOOK.into(),
            backend: "rust".into(),
            deterministic: false,
            hook: Arc::new(Nonsense),
        });

        app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::World,
            kinds::SCENE_LOAD,
            "s",
        );
        app.update();
        assert!(
            app.world().resource::<ReadinessState>().world_hold,
            "unknown action ⇒ built-in rule, which holds the world for a scene load"
        );
    }

    /// `Subject::World` has no object to freeze, so a `hold_entity` verdict on it
    /// escalates rather than quietly doing nothing.
    #[test]
    fn hold_entity_on_the_world_escalates_to_a_world_hold() {
        let (mut app, hooks) = app_and_hooks();
        use lunco_hooks::{HookResult, RegisteredHook, ScriptHook};
        use std::sync::Arc;

        struct HoldEntityAlways;
        impl ScriptHook for HoldEntityAlways {
            fn invoke(&self, _invocation: &lunco_hooks::HookInvocation<'_>) -> HookResult {
                Ok(H::str("hold_entity"))
            }
        }
        hooks.register(RegisteredHook {
            id: READINESS_HOOK.into(),
            backend: "rust".into(),
            deterministic: false,
            hook: Arc::new(HoldEntityAlways),
        });

        app.world_mut().resource_mut::<ReadinessRegistry>().begin(
            Subject::World,
            kinds::PARTICIPANT_INIT,
            "cosim",
        );
        app.update();
        assert!(app.world().resource::<ReadinessState>().world_hold);
    }
}
