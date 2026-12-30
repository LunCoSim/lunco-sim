//! Generic control contracts shared by input producers, authored control
//! bindings, and engine consumers.
//!
//! This package owns the semantic input boundary that used to be mixed into
//! `lunco-core`: the leafwing action vocabulary, authored intent-to-port
//! bindings, the typed producer/target relationship commands, egui input gate,
//! and bounded semantic-edge trace. The generic engine/port substrate remains
//! in `lunco-core`, so changes to control policy do not rebuild that high-fanout
//! crate.

use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll};
use bevy::prelude::*;
use leafwing_input_manager::prelude::*;
use lunco_core::GlobalEntityId;
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment};
use std::collections::VecDeque;

/// Schedule boundary for semantic control producers and their consumers.
///
/// The interaction schedule is the unpaused cadence used by client-local
/// control producers. Keeping its named boundary in this generic contract
/// package lets any producer or consumer order itself without depending on a
/// particular controller implementation.
#[derive(SystemSet, Debug, Hash, PartialEq, Eq, Clone)]
pub struct InteractionControlSet;

pub mod commands;
mod control_link;

pub use commands::{AcquireControl, ReleaseControlSource};
pub use control_link::ControlLink;

// ── User Intent (Input Abstraction) ───────────────────────────────────────────

/// High-level semantic actions intended by the user.
///
/// These actions are mapped from raw input (keyboard, controller) to
/// abstract simulation intents. This allows the simulation logic to remain
/// agnostic of the input hardware.
#[derive(Actionlike, PartialEq, Eq, Hash, Clone, Copy, Debug, Reflect)]
pub enum UserIntent {
    /// Forward longitudinal movement.
    MoveForward,
    /// Backward longitudinal movement.
    MoveBackward,
    /// Lateral movement to the left.
    MoveLeft,
    /// Lateral movement to the right.
    MoveRight,
    /// Upward vertical movement.
    MoveUp,
    /// Downward vertical movement.
    MoveDown,

    /// Multiplies free-flight translation speed while held.
    ///
    /// This is a presentation-control intent, not a vessel port. It remains
    /// in the shared input vocabulary so the avatar reads the same configured
    /// binding as the help overlay and input simulation tools.
    SpeedBoost,

    /// Camera look/orientation adjustment.
    #[actionlike(DualAxis)]
    Look,
    /// Camera focal length or distance adjustment.
    #[actionlike(Axis)]
    Zoom,
    /// Camera translation across the view plane or the ground (pointer drag
    /// with the configured pan button).
    #[actionlike(DualAxis)]
    Pan,

    /// Context-sensitive primary interaction.
    Action,
    /// Normalized propulsion command for a powered vehicle.
    ///
    /// This is deliberately separate from [`UserIntent::Action`]: Action is
    /// the autopilot/editor shortcut, while a powered vehicle may consume
    /// Thrust as its engine command.
    Thrust,
    /// Vehicle-specific braking or hold command.
    ///
    /// This is deliberately separate from [`UserIntent::Action`] and
    /// [`UserIntent::Thrust`]: the former is the autopilot shortcut, while the
    /// latter is a powered-vehicle engine command.
    Brake,
    /// Release/detach a dock or coupling (e.g. a lander→rover fixed joint). Routed
    /// through the normal intent→port machinery to a `release` command port.
    Release,
    /// First generic auxiliary actuator channel; its meaning is authored by the vessel.
    Auxiliary1,
    /// Second generic auxiliary actuator channel.
    Auxiliary2,
    /// Third generic auxiliary actuator channel.
    Auxiliary3,
    /// Fourth generic auxiliary actuator channel.
    Auxiliary4,
    /// Steps the window through the controlled vehicle's views (every world
    /// camera when no vehicle is controlled).
    SwitchMode,
    /// Steps the window through every world camera.
    CycleWorldCamera,
    /// Pauses or unpauses the simulation state.
    Pause,
    /// Cancel / back out: release an active control relationship or plain follow.
    /// A discrete key intent (default `Backspace`) — see the consuming runtime.
    /// While an egui field is focused egui consumes the key, so the guard suppresses
    /// this intent that frame and it acts only once the field is defocused.
    Cancel,
    /// Delete the current editor selection. This is an editor intent so the
    /// shortcut is rebindable and panels do not inspect raw keyboard state.
    DeleteSelection,
    /// Context-sensitive secondary interaction, independent of held actuator ports.
    SecondaryAction,
}

impl std::fmt::Display for UserIntent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::MoveForward => "Move forward",
            Self::MoveBackward => "Move backward",
            Self::MoveLeft => "Move left",
            Self::MoveRight => "Move right",
            Self::MoveUp => "Move up",
            Self::MoveDown => "Move down",
            Self::SpeedBoost => "Speed boost",
            Self::Look => "Look",
            Self::Zoom => "Zoom",
            Self::Pan => "Pan",
            Self::Action => "Primary action",
            Self::SecondaryAction => "Secondary action",
            Self::Thrust => "Vehicle thrust",
            Self::Brake => "Vehicle brake",
            Self::Release => "Release coupling",
            Self::Auxiliary1 => "Auxiliary actuator 1",
            Self::Auxiliary2 => "Auxiliary actuator 2",
            Self::Auxiliary3 => "Auxiliary actuator 3",
            Self::Auxiliary4 => "Auxiliary actuator 4",
            Self::SwitchMode => "Cycle vehicle cameras",
            Self::CycleWorldCamera => "Cycle world cameras",
            Self::Pause => "Pause simulation",
            Self::Cancel => "Cancel current tool",
            Self::DeleteSelection => "Delete selection",
        };
        f.write_str(label)
    }
}

impl UserIntent {
    /// Context interactions emit edges even without held actuator ports.
    pub const CONTEXT_ACTIONS: [Self; 2] = [Self::Action, Self::SecondaryAction];

    /// Every semantic intent in stable enum vocabulary order.
    pub const ALL: [Self; 24] = [
        Self::MoveForward,
        Self::MoveBackward,
        Self::MoveLeft,
        Self::MoveRight,
        Self::MoveUp,
        Self::MoveDown,
        Self::SpeedBoost,
        Self::Look,
        Self::Zoom,
        Self::Pan,
        Self::Action,
        Self::Thrust,
        Self::Brake,
        Self::Release,
        Self::SwitchMode,
        Self::CycleWorldCamera,
        Self::Pause,
        Self::Cancel,
        Self::DeleteSelection,
        Self::Auxiliary1,
        Self::Auxiliary2,
        Self::Auxiliary3,
        Self::Auxiliary4,
        Self::SecondaryAction,
    ];

    /// Canonical lower-case name used by authored bindings and event payloads.
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::MoveForward => "forward",
            Self::MoveBackward => "backward",
            Self::MoveLeft => "left",
            Self::MoveRight => "right",
            Self::MoveUp => "yaw_right",
            Self::MoveDown => "yaw_left",
            Self::SpeedBoost => "speed_boost",
            Self::Look => "look",
            Self::Zoom => "zoom",
            Self::Pan => "pan",
            Self::Action => "action",
            Self::SecondaryAction => "secondary_action",
            Self::Thrust => "thrust",
            Self::Brake => "brake",
            Self::Release => "release",
            Self::Auxiliary1 => "auxiliary_1",
            Self::Auxiliary2 => "auxiliary_2",
            Self::Auxiliary3 => "auxiliary_3",
            Self::Auxiliary4 => "auxiliary_4",
            Self::SwitchMode => "switch_mode",
            Self::CycleWorldCamera => "cycle_world_camera",
            Self::Pause => "pause",
            Self::Cancel => "cancel",
            Self::DeleteSelection => "delete_selection",
        }
    }
}

/// Alias for the leafwing ActionState using our [UserIntent] enum.
pub type IntentState = ActionState<UserIntent>;

/// The discrete transition of a target-scoped semantic intent.
///
/// A pressed/released edge is distinct from a held port value: it is delivered
/// once and does not latch an actuator. `Pulse` is one atomic one-shot event;
/// the consuming Twin or domain decides whether that means a latch, release,
/// toggle, or another policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Reflect)]
pub enum SemanticIntentEdgeKind {
    /// The semantic intent became active.
    Pressed,
    /// The semantic intent became inactive.
    Released,
    /// A one-shot semantic action with no preceding held state required.
    Pulse,
}

impl SemanticIntentEdgeKind {
    /// Parse the command spelling for one semantic edge.
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "pressed" | "press" => Some(Self::Pressed),
            "released" | "release" => Some(Self::Released),
            "pulse" => Some(Self::Pulse),
            _ => None,
        }
    }

    /// Canonical wire/script spelling for this edge kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pressed => "pressed",
            Self::Released => "released",
            Self::Pulse => "pulse",
        }
    }
}

impl std::fmt::Display for SemanticIntentEdgeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Admission stamp for an external semantic input consumed at a fixed tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Reflect)]
pub struct SimulationInputOrder {
    /// Successfully admitted scene generation that owns the target.
    pub scene_generation: u64,
    /// Fixed simulation tick at which the input becomes visible.
    pub effective_tick: u64,
    /// Stable order among inputs assigned to the same tick.
    pub sequence: u64,
}

/// Shared per-tick order source for admitted simulation inputs.
///
/// Producers in different crates use this resource so their records do not
/// invent independent sequence spaces. It assigns order only; owners still
/// validate and commit their typed payloads at the appropriate simulation
/// boundary.
#[derive(Resource, Debug, Default)]
pub struct SimulationInputOrderAllocator {
    sequence_tick: Option<u64>,
    next_sequence: u64,
}

impl SimulationInputOrderAllocator {
    /// Assign the next sequence for an admitted scene generation and tick.
    pub fn assign_order(
        &mut self,
        scene_generation: u64,
        effective_tick: u64,
    ) -> Result<SimulationInputOrder, String> {
        let sequence = match self.sequence_tick {
            Some(tick) if effective_tick < tick => {
                return Err(format!(
                    "simulation input tick moved backwards from {tick} to {effective_tick}"
                ));
            }
            Some(tick) if effective_tick == tick => self
                .next_sequence
                .checked_add(1)
                .ok_or_else(|| "simulation input sequence exhausted".to_owned())?,
            _ => 1,
        };
        self.sequence_tick = Some(effective_tick);
        self.next_sequence = sequence;

        Ok(SimulationInputOrder {
            scene_generation,
            effective_tick,
            sequence,
        })
    }

    /// Reset ordering state when the outgoing scene is torn down.
    pub fn reset(&mut self) {
        self.sequence_tick = None;
        self.next_sequence = 0;
    }
}

fn reset_simulation_input_order(mut order: ResMut<SimulationInputOrderAllocator>) {
    order.reset();
}

/// A target-scoped semantic edge emitted by the controller contract.
///
/// This event carries intent, target, correlation, and classified producer
/// provenance. It does not choose a vehicle port or mutate a domain; authored
/// policy consumes it and may issue the existing `SetPorts` command if that is
/// the intended effect.
#[derive(Event, Clone, Copy, Debug, PartialEq, Reflect)]
pub struct SemanticIntentEdge {
    /// The entity whose authored semantic control surface receives the edge.
    pub target: Entity,
    /// The shared semantic intent that changed or was pulsed.
    pub intent: UserIntent,
    /// The discrete transition delivered to the target.
    pub kind: SemanticIntentEdgeKind,
    /// The command/operation id that identifies this edge for read-only causal
    /// inspection. Physical input edges mint an id locally; API/Rhai dispatch
    /// reuses the active command id.
    pub correlation_id: u64,
    /// Caller-assigned stable identity for API, direct typed, or actorless Rhai
    /// producers. Twin actor identity remains in `origin`.
    pub producer_id: Option<u64>,
    /// Classified API/Rhai producer for commands routed through the typed
    /// dispatcher. Direct controller and Bevy producers leave this absent.
    #[reflect(ignore)]
    pub origin: Option<lunco_core::CommandOrigin>,
    /// Fixed-tick admission for externally submitted edges. Deterministic
    /// simulation hooks emit derived edges without an admission stamp.
    pub admission: Option<SimulationInputOrder>,
}

/// One bounded semantic edge retained for causal inspection.
///
/// This is deliberately only the immutable input-side record. Downstream
/// observations (port owner, connection, admission, and measurements) belong
/// to their existing owners and are composed by the `CausalTrace` API query;
/// keeping them out of this ledger avoids a second routing or telemetry store.
#[derive(Debug, Clone, PartialEq)]
pub struct CausalTraceRecord {
    /// The command/operation id that identifies this action.
    pub correlation_id: u64,
    /// The session-local entity that received the edge.
    pub target: Entity,
    /// Stable target identity captured when the edge was emitted.
    pub target_gid: Option<GlobalEntityId>,
    /// The shared semantic intent.
    pub intent: UserIntent,
    /// The delivered edge kind.
    pub kind: SemanticIntentEdgeKind,
    /// Producer classification retained from the typed semantic edge.
    pub origin: Option<lunco_core::CommandOrigin>,
    /// Caller-assigned stable identity when the producer is API, direct typed,
    /// or actorless Rhai.
    pub producer_id: Option<u64>,
    /// Fixed-tick admission stamp when the edge came through external ingress.
    pub admission: Option<SimulationInputOrder>,
}

/// Bounded, scene-scoped semantic edge ledger used by the causal trace query.
///
/// The ledger is not a second command path and does not retain per-frame
/// control traffic. It keeps only the most recent discrete actions so an
/// operator can correlate one semantic edge with the live topology and
/// measurements exposed by the owning domains.
#[derive(Resource, Debug, Default)]
pub struct CausalTrace {
    records: VecDeque<CausalTraceRecord>,
}

impl CausalTrace {
    /// Maximum number of discrete semantic edges retained for inspection.
    pub const MAX_RECORDS: usize = 256;

    /// Retain one semantic edge, evicting the oldest record at the documented
    /// bound. Zero is accepted for direct in-process event producers.
    pub fn record(&mut self, edge: &SemanticIntentEdge, target_gid: Option<GlobalEntityId>) {
        self.records.push_back(CausalTraceRecord {
            correlation_id: edge.correlation_id,
            target: edge.target,
            target_gid,
            intent: edge.intent,
            kind: edge.kind,
            origin: edge.origin,
            producer_id: edge.producer_id,
            admission: edge.admission,
        });
        while self.records.len() > Self::MAX_RECORDS {
            self.records.pop_front();
        }
    }

    /// Find one action for a stable target and correlation id.
    pub fn find(
        &self,
        target_gid: GlobalEntityId,
        correlation_id: u64,
    ) -> Option<&CausalTraceRecord> {
        self.records.iter().rev().find(|record| {
            record.target_gid == Some(target_gid) && record.correlation_id == correlation_id
        })
    }

    /// Return the newest recorded action for a stable target.
    pub fn latest_for_target(&self, target_gid: GlobalEntityId) -> Option<&CausalTraceRecord> {
        self.records
            .iter()
            .rev()
            .find(|record| record.target_gid == Some(target_gid))
    }

    /// Number of retained semantic edge records.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether no semantic edge records are retained.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Remove all scene-scoped records at the scene teardown boundary.
    pub fn clear(&mut self) {
        self.records.clear();
    }
}

/// A component that stores the current high-resolution analog values of user intents.
///
/// **Why**: While [UserIntent] tracks 'binary' state for mapping, complex
/// systems (like throttle control or gimbal steering) require the raw
/// floating-point deflection of the input device.
#[derive(Component, EntityEvent, Debug, Clone, Reflect)]
#[reflect(Component, Default)]
pub struct IntentAnalogState {
    /// The entity this intent state belongs to.
    pub entity: Entity,
    /// Normalized forward/backward value (-1.0 to 1.0).
    pub forward: f32,
    /// Normalized left/right value (-1.0 to 1.0).
    pub side: f32,
    /// Normalized up/down value (-1.0 to 1.0).
    pub elevation: f32,
    /// Pointer look delta in **screen space** — never radians.
    ///
    /// `+x` is pointer-right, `+y` is pointer-down (the raw device convention),
    /// in device units scaled by the capture gain: the producer
    /// (`lunco_avatar_input` or another input adapter) writes
    /// `ActionState::axis_pair(Look) * 10.0`, i.e. pointer motion, not an angle.
    ///
    /// A camera adapter turns it into an angle. Steering does **not** read this
    /// field; domain control flows through the port path
    /// (`ControlBinding` → `SetPorts`), so there is exactly one interpretation.
    ///
    /// Anything new that consumes it owns the same screen-space → radians
    /// conversion; do not write pre-converted angles here.
    pub look_delta: Vec2,
    /// Simulation time when this state was captured.
    pub timestamp: f64,
}

impl Default for IntentAnalogState {
    fn default() -> Self {
        Self {
            entity: Entity::PLACEHOLDER,
            forward: 0.0,
            side: 0.0,
            elevation: 0.0,
            look_delta: Vec2::ZERO,
            timestamp: 0.0,
        }
    }
}

/// Parse a canonical control-intent name (case-insensitive) into a
/// [`UserIntent`]. Used by USD authoring ([`ControlBinding::from_intent_entries`])
/// and the API; authored bindings use one vocabulary everywhere.
pub fn parse_user_intent(name: &str) -> Option<UserIntent> {
    match name.trim().to_ascii_lowercase().as_str() {
        "forward" => Some(UserIntent::MoveForward),
        "backward" => Some(UserIntent::MoveBackward),
        "left" => Some(UserIntent::MoveLeft),
        "right" => Some(UserIntent::MoveRight),
        "yaw_right" => Some(UserIntent::MoveUp),
        "yaw_left" => Some(UserIntent::MoveDown),
        "speed_boost" => Some(UserIntent::SpeedBoost),
        "action" => Some(UserIntent::Action),
        "secondary_action" => Some(UserIntent::SecondaryAction),
        "thrust" => Some(UserIntent::Thrust),
        "brake" => Some(UserIntent::Brake),
        "release" => Some(UserIntent::Release),
        "auxiliary_1" => Some(UserIntent::Auxiliary1),
        "auxiliary_2" => Some(UserIntent::Auxiliary2),
        "auxiliary_3" => Some(UserIntent::Auxiliary3),
        "auxiliary_4" => Some(UserIntent::Auxiliary4),
        "switch_mode" => Some(UserIntent::SwitchMode),
        "cycle_world_camera" => Some(UserIntent::CycleWorldCamera),
        "pause" => Some(UserIntent::Pause),
        "cancel" => Some(UserIntent::Cancel),
        "delete_selection" => Some(UserIntent::DeleteSelection),
        _ => None,
    }
}

/// Per-vessel **intent → port** binding: while a [`UserIntent`] is active it
/// contributes `scale` to the named input port. Multiple entries may share an
/// intent, or a port (e.g. `MoveForward`/`MoveBackward` summing into `throttle`
/// with +1/-1).
///
/// This is the SECOND, per-vessel stage of control. The first (key → intent) is
/// the shared leafwing [`UserIntent`] input map; this component decides only what
/// each intent *actuates* on this vessel, so a rover and a lander share the
/// intent vocabulary while binding different ports. It is authored purely from
/// USD as a `Controls` child scope (intent-named `def` prims with
/// `lunco:port`+`lunco:factor`, built via
/// [`from_intent_entries`](ControlBinding::from_intent_entries)) — there is NO
/// hardcoded Rust default. It is delivered as a child `references` arc to a
/// shared profile in `control_profiles.usda` (the same arc kind wheels use), so
/// it composes through a spawn/reference. The consuming system
/// (`lunco_controller::drive_from_bindings`) reads it off the controlled endpoint
/// via the controller link.
///
/// This is an **adapter**, not the input surface or authority predicate. An
/// endpoint exposes and accepts commands through [`InputPorts`]; it can be
/// remotely controlled with `SetPorts` without an avatar-keyboard binding.
/// Adding a `Controls` scope only makes shared `UserIntent`s (keyboard, gamepad,
/// simulated intent) translate into those exposed ports.
#[derive(Component, Debug, Clone, PartialEq)]
pub struct ControlBinding {
    /// `(intent, port_name, scale)` — each active intent adds its scale to the
    /// port; contributions to one port are summed then clamped to [-1, 1].
    pub binds: Vec<(UserIntent, String, f64)>,
}

impl ControlBinding {
    /// Build from `(intent_name, port, scale)` triples the USD reader collects by
    /// walking a vessel's `Controls` scope — each child prim's NAME is the intent
    /// (`parse_user_intent`), with `string lunco:port` + `double lunco:factor`.
    /// Unknown intents are skipped with a warning; returns `None` when nothing
    /// valid parsed, so the endpoint has no keyboard adapter. There is no
    /// topology fallback: an omitted or invalid authored binding remains
    /// unavailable rather than silently inventing a control surface.
    pub fn from_intent_entries(entries: &[(String, String, f64)]) -> Option<ControlBinding> {
        let mut binds = Vec::new();
        for (intent, port, scale) in entries {
            let Some(i) = parse_user_intent(intent) else {
                warn!("[ControlBinding] unknown control intent '{intent}' (skipped)");
                continue;
            };
            if port.trim().is_empty() {
                warn!("[ControlBinding] empty input port for intent '{intent}' (skipped)");
                continue;
            }
            if !scale.is_finite() {
                warn!(
                    "[ControlBinding] non-finite factor for intent '{intent}' and port '{port}' (skipped)"
                );
                continue;
            }
            binds.push((i, port.clone(), *scale));
        }
        (!binds.is_empty()).then_some(ControlBinding { binds })
    }

    /// The distinct port names this binding targets — i.e. the vessel's declared
    /// input surface (from USD). An endpoint seeds exactly these into its FSW
    /// `inputs` so the strict command backend accepts writes to them and no others.
    pub fn ports(&self) -> impl Iterator<Item = &str> {
        // `binds` is small (a handful of intents); a linear "seen" scan beats a
        // HashSet here and keeps the return borrow-clean.
        let mut seen: Vec<&str> = Vec::new();
        for (_i, port, _s) in &self.binds {
            if !seen.contains(&port.as_str()) {
                seen.push(port.as_str());
            }
        }
        seen.into_iter()
    }

    /// Whether this binding routes the given semantic intent to any port.
    /// Consumers use this to install intent-specific domain actuators only when
    /// the authored control profile actually exposes that intent.
    pub fn has_intent(&self, intent: UserIntent) -> bool {
        self.binds.iter().any(|(bound, _, _)| *bound == intent)
    }

    /// Resolve active intents into summed, clamped port writes. Every port named
    /// by the binding is present (0.0 when its intents are idle) so a released
    /// input writes 0 and clears the setpoint. `active(intent)` is the sole input
    /// — shared by the keyboard path and any internal (rhai/mission/AI) driver.
    pub fn resolve(&self, active: impl Fn(UserIntent) -> bool) -> Vec<(String, f64)> {
        // Keep the first authored occurrence order. HashMap iteration would make
        // the serialized SetPorts order vary between processes.
        let mut values: Vec<(String, f64)> = Vec::new();
        for (_intent, port, _s) in &self.binds {
            if !values.iter().any(|(name, _)| name == port) {
                values.push((port.clone(), 0.0));
            }
        }
        for (intent, port, s) in &self.binds {
            if active(*intent) {
                values
                    .iter_mut()
                    .find(|(name, _)| name == port)
                    .expect("resolve seeds every binding port")
                    .1 += *s;
            }
        }
        values
            .into_iter()
            .map(|(name, value)| (name, value.clamp(-1.0, 1.0)))
            .collect()
    }
}

/// Whether egui is currently consuming pointer / keyboard input.
///
/// egui is a second, immediate-mode input world layered on top of Bevy: it
/// reads its own copy of the winit events and never removes anything from
/// Bevy's `ButtonInput`. So a key pressed while an egui text field is focused
/// reaches BOTH egui and Bevy's `ButtonInput<KeyCode>` — and without this gate
/// it would also drive the avatar (typing `w`/`a`/`s`/`d` in the Inspector or a
/// REPL would move the vessel). Likewise a scroll/orbit over a panel would move
/// the camera.
///
/// This resource relays egui's `wants_keyboard_input()` / `wants_pointer_input()`
/// (from the primary egui context) into the ECS so scene-input systems can gate
/// on it without depending on `bevy_egui`. Populated once per frame by
/// `lunco-workbench` (the crate that owns the `PrimaryEguiContext`); a press in
/// the main scene explicitly surrenders stale editor focus before this resource
/// is published. On a headless server nothing writes it, so both flags stay
/// `false` and every gate is a no-op.
///
/// Discrete scene *picks* (click-to-select / click-to-spawn) do NOT need this —
/// they flow through `bevy_picking`, where egui occlusion is already handled by
/// the workbench's egui picking backend. This gate is for the *continuous / raw*
/// input systems: keyboard driving, camera orbit, scroll-zoom.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct EguiFocus {
    /// A focused egui widget (text field, drag-value, …) wants the keyboard.
    pub wants_keyboard: bool,
    /// The pointer is over an egui widget that wants pointer input.
    pub wants_pointer: bool,
}

/// Whether a retained (Bevy UI) control owns the keyboard.
///
/// Bevy's `InputFocus` also lands on a button the user
/// clicked, and a clicked button must not take the vehicle keys. The retained
/// UI owner (`lunco-ui`) publishes `captured` as: an editable
/// text field holds focus, or the user moved focus with the keyboard (Bevy's
/// visible focus indicator). On a host without retained UI nothing writes it
/// and it stays `false`.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetainedUiKeyboard {
    pub captured: bool,
}

/// Whether physical keyboard input is currently owned by an editor or retained
/// UI widget: egui panels publish [`EguiFocus`], retained UI publishes
/// [`RetainedUiKeyboard`].
pub fn keyboard_input_captured(
    egui_focus: Option<&EguiFocus>,
    retained_ui: Option<&RetainedUiKeyboard>,
) -> bool {
    egui_focus.is_some_and(|focus| focus.wants_keyboard)
        || retained_ui.is_some_and(|retained| retained.captured)
}

/// Marks the app-level input surface that resolves the local user's semantic
/// intents when no avatar owns the keyboard. The workbench carries one such
/// surface so editor-only views can use the same rebindable intent vocabulary
/// as simulation control without inventing a raw-key path.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct LocalIntentSurface;

/// "The user asked to back out" — the [`UserIntent::Cancel`] intent.
///
/// Read this instead of sniffing `KeyCode::Escape`/`Backspace`: the bindings are DATA
/// (`assets/config/keybindings.json`), so a rebind works everywhere at once and every
/// mode agrees on what cancelling means. It reads both the local embodiment and the
/// workbench's app-level intent surface, so editor-only previews do not require an
/// embodiment. Suppressed while a text or control has the keyboard, so Backspace typed into
/// a text box edits text rather than backing out.
#[derive(bevy::ecs::system::SystemParam)]
pub struct CancelIntent<'w, 's> {
    embodiments: Query<'w, 's, &'static IntentState, (With<Embodiment>, With<LocalEmbodiment>)>,
    global_surface: Query<'w, 's, &'static IntentState, With<LocalIntentSurface>>,
    egui_focus: Res<'w, EguiFocus>,
    retained_ui: Option<Res<'w, RetainedUiKeyboard>>,
}

impl CancelIntent<'_, '_> {
    /// True on the frame the user pressed Cancel.
    pub fn just_pressed(&self) -> bool {
        if keyboard_input_captured(Some(&*self.egui_focus), self.retained_ui.as_deref()) {
            return false;
        }
        self.embodiments
            .iter()
            .any(|i| i.just_pressed(&UserIntent::Cancel))
            || self
                .global_surface
                .iter()
                .any(|i| i.just_pressed(&UserIntent::Cancel))
    }
}

/// Install the semantic-control resources and the shared leafwing action state.
pub struct LunCoControlPlugin;

/// Install the semantic-control substrate exactly once at an application
/// composition boundary.
///
/// Embodiment, controller, and workbench plugins can be composed independently in
/// headless, Editor, or GUI hosts. They all depend on the same substrate, so
/// making each caller hand-roll an `add_plugins` call turns normal composition
/// into a startup panic. This helper is an idempotent ownership check, not a
/// runtime fallback: the plugin is still required and is installed before the
/// caller registers systems that consume its resources.
pub fn ensure_control_plugin(app: &mut App) {
    if !app.is_plugin_added::<LunCoControlPlugin>() {
        app.add_plugins(LunCoControlPlugin);
    }
}

/// Whether anything the semantic intents are resolved from differs from the
/// previous frame. Resolving compares every pair of bindings for clashes, and the
/// same devices and bindings always resolve to the same intents, so a held key
/// or an untouched keyboard keeps the state it already has.
fn intent_inputs_changed(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    gamepads: Query<(), Changed<Gamepad>>,
    mut disconnected: RemovedComponents<Gamepad>,
    surfaces: Query<(), Or<(Changed<InputMap<UserIntent>>, Added<IntentState>)>>,
    mut previous: Local<(Vec2, Vec2)>,
) -> bool {
    let travel = (motion.delta, scroll.delta);
    let travelled = std::mem::replace(&mut *previous, travel) != travel;
    let lost_gamepad = disconnected.read().count() > 0;
    travelled
        || lost_gamepad
        || keys.is_changed()
        || buttons.is_changed()
        || !gamepads.is_empty()
        || !surfaces.is_empty()
}

impl Plugin for LunCoControlPlugin {
    fn build(&self, app: &mut App) {
        use leafwing_input_manager::{
            plugin::{CentralInputStorePlugin, InputManagerSystem},
            systems::{
                clear_central_input_store, release_on_input_map_removed, update_action_state,
            },
        };

        // Leafwing's client installation keeps a second action state for fixed
        // steps and resolves every binding again to fill it. Fixed-step readers
        // here sample only what is held, which one state answers at any cadence.
        // Its server installation is the type registrations and the per-frame
        // tick; the systems that read this World's devices are added beside it.
        app.add_plugins((
            CentralInputStorePlugin,
            InputManagerPlugin::<UserIntent>::server(),
        ))
        // The shared store must be empty before physical sources populate
        // it. Resource conflicts alone do not order reset before unification.
        .configure_sets(
            PreUpdate,
            (
                InputManagerSystem::Tick,
                InputManagerSystem::Unify,
                InputManagerSystem::Update,
            )
                .chain(),
        )
        .configure_sets(
            PreUpdate,
            InputManagerSystem::Update.before(bevy::picking::PickingSystems::Hover),
        )
        .add_systems(
            PreUpdate,
            (
                clear_central_input_store.in_set(InputManagerSystem::Tick),
                update_action_state::<UserIntent>
                    .in_set(InputManagerSystem::Update)
                    .run_if(intent_inputs_changed),
            ),
        )
        .add_systems(PostUpdate, release_on_input_map_removed::<UserIntent>)
        .init_resource::<EguiFocus>()
        .init_resource::<RetainedUiKeyboard>()
        .init_resource::<CausalTrace>()
        .init_resource::<SimulationInputOrderAllocator>()
        .add_systems(lunco_core::SceneTeardown, reset_simulation_input_order)
        .register_type::<UserIntent>()
        .register_type::<SemanticIntentEdgeKind>()
        .register_type::<SemanticIntentEdge>()
        .register_type::<IntentAnalogState>();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ControlBinding, LunCoControlPlugin, SimulationInputOrderAllocator, UserIntent,
        parse_user_intent,
    };
    use bevy::prelude::*;

    #[test]
    fn held_keyboard_survives_frames_and_fixed_catchup_without_repeats() {
        use bevy::input::{
            ButtonState, InputPlugin,
            keyboard::{Key, KeyboardInput, NativeKey},
        };
        use bevy::time::TimeUpdateStrategy;
        use leafwing_input_manager::prelude::{ActionState, InputMap};
        use std::time::Duration;
        #[derive(Resource, Default)]
        struct Observed {
            held: bool,
            lost: usize,
            ticks: usize,
        }
        fn observe(state: Query<&ActionState<UserIntent>>, mut observed: ResMut<Observed>) {
            observed.ticks += 1;
            if state.single().unwrap().pressed(&UserIntent::MoveForward) != observed.held {
                observed.lost += 1;
            }
        }
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, InputPlugin, LunCoControlPlugin))
            .init_resource::<Observed>()
            .add_systems(FixedUpdate, observe);
        let mut map = InputMap::default();
        map.insert(UserIntent::MoveForward, KeyCode::KeyW);
        let entity = app
            .world_mut()
            .spawn((ActionState::<UserIntent>::default(), map))
            .id();
        app.update();
        // Resetting the shared store after unification erases held state even
        // though Bevy still owns a pressed physical key. Composition must order
        // these public phases, independently of executor scheduling or repeats.
        {
            use bevy::ecs::schedule::{NodeId, SystemSet};
            use leafwing_input_manager::plugin::InputManagerSystem;
            let schedules = app.world().resource::<Schedules>();
            let graph = schedules.get(PreUpdate).unwrap().graph();
            let reset = graph
                .system_sets
                .get_key(InputManagerSystem::Tick.intern())
                .unwrap();
            let unify = graph
                .system_sets
                .get_key(InputManagerSystem::Unify.intern())
                .unwrap();
            assert!(
                graph
                    .dependency()
                    .graph()
                    .contains_edge(NodeId::Set(reset), NodeId::Set(unify)),
                "input reset must precede physical input unification"
            );
        }
        for pressed in [true, false] {
            app.world_mut().resource_mut::<Observed>().held = pressed;
            app.world_mut()
                .resource_mut::<Messages<KeyboardInput>>()
                .write(KeyboardInput {
                    key_code: KeyCode::KeyW,
                    logical_key: Key::Unidentified(NativeKey::Unidentified),
                    state: if pressed {
                        ButtonState::Pressed
                    } else {
                        ButtonState::Released
                    },
                    text: None,
                    repeat: false,
                    window: Entity::PLACEHOLDER,
                });
            for frame in 0..240 {
                app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                    [1, 100, 4, 0][frame % 4],
                )));
                app.update();
                assert_eq!(
                    app.world()
                        .get::<ActionState<UserIntent>>(entity)
                        .unwrap()
                        .pressed(&UserIntent::MoveForward),
                    pressed,
                    "frame {frame}"
                );
            }
        }
        let observed = app.world().resource::<Observed>();
        assert!(observed.ticks > 500);
        assert_eq!(observed.lost, 0);
    }

    #[test]
    fn intents_are_resolved_only_when_a_device_or_a_binding_changes() {
        use bevy::input::{InputPlugin, mouse::MouseMotion};
        use leafwing_input_manager::prelude::{
            ActionState, DualAxislikeChord, InputMap, MouseMove,
        };

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, InputPlugin, LunCoControlPlugin));
        let map = |key| {
            let mut map = InputMap::default();
            map.insert(UserIntent::MoveForward, key);
            map.insert_dual_axis(
                UserIntent::Look,
                DualAxislikeChord::new(MouseButton::Right, MouseMove::default()),
            );
            map
        };
        let entity = app
            .world_mut()
            .spawn((ActionState::<UserIntent>::default(), map(KeyCode::KeyW)))
            .id();
        fn state(app: &App, entity: Entity) -> &ActionState<UserIntent> {
            app.world().get::<ActionState<UserIntent>>(entity).unwrap()
        }
        app.update();

        // An edge lasts one frame, and what is held stays held without being
        // resolved again: a release written behind the devices' back survives.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyW);
        app.update();
        assert!(state(&app, entity).just_pressed(&UserIntent::MoveForward));
        app.update();
        assert!(state(&app, entity).pressed(&UserIntent::MoveForward));
        assert!(!state(&app, entity).just_pressed(&UserIntent::MoveForward));
        app.world_mut()
            .get_mut::<ActionState<UserIntent>>(entity)
            .unwrap()
            .release(&UserIntent::MoveForward);
        app.update();
        assert!(!state(&app, entity).pressed(&UserIntent::MoveForward));

        // A new binding is resolved against the keys already down.
        app.world_mut()
            .entity_mut(entity)
            .insert(map(KeyCode::KeyW));
        app.update();
        assert!(state(&app, entity).pressed(&UserIntent::MoveForward));
        app.world_mut()
            .entity_mut(entity)
            .insert(map(KeyCode::KeyE));
        app.update();
        assert!(!state(&app, entity).pressed(&UserIntent::MoveForward));

        // Pointer travel ends with the frame in which the pointer stops.
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        app.world_mut()
            .resource_mut::<Messages<MouseMotion>>()
            .write(MouseMotion {
                delta: Vec2::new(4.0, -2.0),
            });
        app.update();
        assert_eq!(
            state(&app, entity).axis_pair(&UserIntent::Look),
            Vec2::new(4.0, -2.0)
        );
        app.update();
        assert_eq!(state(&app, entity).axis_pair(&UserIntent::Look), Vec2::ZERO);
    }

    #[test]
    fn simulation_input_order_allocator_shares_sequences_per_tick_and_resets_forward() {
        let mut allocator = SimulationInputOrderAllocator::default();
        assert_eq!(allocator.assign_order(3, 10).unwrap().sequence, 1);
        assert_eq!(allocator.assign_order(3, 10).unwrap().sequence, 2);
        assert_eq!(allocator.assign_order(3, 11).unwrap().sequence, 1);
        assert!(allocator.assign_order(3, 10).is_err());
    }

    #[test]
    fn scene_teardown_resets_simulation_input_order_allocator() {
        let mut app = App::new();
        app.add_plugins(LunCoControlPlugin);
        let order = app
            .world_mut()
            .resource_mut::<SimulationInputOrderAllocator>()
            .assign_order(1, 24)
            .expect("first admitted input");
        assert_eq!(order.sequence, 1);
        assert_eq!(
            app.world_mut()
                .resource_mut::<SimulationInputOrderAllocator>()
                .assign_order(1, 24)
                .expect("second admitted input")
                .sequence,
            2
        );

        app.world_mut().run_schedule(lunco_core::SceneTeardown);

        assert_eq!(
            app.world_mut()
                .resource_mut::<SimulationInputOrderAllocator>()
                .assign_order(2, 1)
                .expect("the next scene starts a new order stream")
                .sequence,
            1
        );
    }

    /// Auxiliary controls use the same semantic names and input pipeline as
    /// primary controls; no editor or camera intent is borrowed by a vessel.
    #[test]
    fn auxiliary_intents_are_canonical_and_distinct() {
        let mut seen = std::collections::HashSet::new();
        for name in ["auxiliary_1", "auxiliary_2", "auxiliary_3", "auxiliary_4"] {
            let intent = parse_user_intent(name).expect("auxiliary control must parse");
            assert_eq!(intent.canonical_name(), name);
            assert!(UserIntent::ALL.contains(&intent));
            assert!(seen.insert(intent));
        }
        assert!(parse_user_intent("auxiliary_0").is_none());
        assert!(parse_user_intent("auxiliary_5").is_none());
    }

    #[test]
    fn secondary_action_is_a_distinct_canonical_intent() {
        let intent = parse_user_intent("secondary_action").expect("secondary action must parse");
        assert_eq!(intent.canonical_name(), "secondary_action");
        assert_ne!(intent, UserIntent::Action);
        assert!(UserIntent::ALL.contains(&intent));
    }

    /// Intent parsing accepts exactly the authored control vocabulary and rejects
    /// former aliases instead of silently changing their meaning.
    #[test]
    fn parse_user_intent_accepts_only_canonical_names() {
        for (name, expected) in [
            ("forward", UserIntent::MoveForward),
            ("backward", UserIntent::MoveBackward),
            ("left", UserIntent::MoveLeft),
            ("right", UserIntent::MoveRight),
            ("yaw_right", UserIntent::MoveUp),
            ("yaw_left", UserIntent::MoveDown),
            ("speed_boost", UserIntent::SpeedBoost),
            ("action", UserIntent::Action),
            ("thrust", UserIntent::Thrust),
            ("brake", UserIntent::Brake),
            ("release", UserIntent::Release),
            ("switch_mode", UserIntent::SwitchMode),
            ("cycle_world_camera", UserIntent::CycleWorldCamera),
            ("pause", UserIntent::Pause),
            ("cancel", UserIntent::Cancel),
            ("delete_selection", UserIntent::DeleteSelection),
        ] {
            assert_eq!(parse_user_intent(name), Some(expected), "{name}");
        }
        for old_spelling in [
            "moveforward",
            "movebackward",
            "moveleft",
            "moveright",
            "moveup",
            "movedown",
            "up",
            "down",
            "pitch_up",
            "pitch_down",
            "roll_left",
            "roll_right",
            "arm",
            "fire",
            "detach",
            "eject",
            "decouple",
            "switchmode",
            "back",
            "unpossess",
        ] {
            assert_eq!(parse_user_intent(old_spelling), None, "{old_spelling}");
        }
    }

    #[test]
    fn control_binding_reports_only_authored_intents() {
        let rover = ControlBinding::from_intent_entries(&[
            ("forward".into(), "throttle".into(), 1.0),
            ("backward".into(), "throttle".into(), -1.0),
            ("left".into(), "steer".into(), -1.0),
        ])
        .expect("rover profile has authored controls");
        assert!(!rover.has_intent(UserIntent::Release));
        assert!(rover.has_intent(UserIntent::MoveForward));

        let lander =
            ControlBinding::from_intent_entries(&[("release".into(), "release".into(), 1.0)])
                .expect("lander profile has an authored release control");
        assert!(lander.has_intent(UserIntent::Release));
    }

    #[test]
    fn control_binding_resolve_preserves_authored_port_order_and_sums() {
        let binding = ControlBinding::from_intent_entries(&[
            ("right".into(), "steer".into(), 0.25),
            ("forward".into(), "throttle".into(), 2.0),
            ("backward".into(), "throttle".into(), -1.0),
            ("left".into(), "steer".into(), 0.5),
        ])
        .expect("valid authored controls");

        assert_eq!(
            binding.resolve(|_| true),
            vec![("steer".into(), 0.75), ("throttle".into(), 1.0)]
        );
    }

    #[test]
    fn control_binding_rejects_malformed_authored_entries() {
        assert!(
            ControlBinding::from_intent_entries(&[
                ("forward".into(), " ".into(), 1.0),
                ("backward".into(), "throttle".into(), f64::NAN),
                ("not_an_intent".into(), "throttle".into(), 1.0),
            ])
            .is_none()
        );
    }
}
#[cfg(test)]
mod cancel_intent_tests {
    use super::{CancelIntent, EguiFocus, LocalIntentSurface, UserIntent};

    #[test]
    fn retained_ui_text_focus_captures_keyboard_input() {
        let egui_focus = EguiFocus::default();
        assert!(!super::keyboard_input_captured(Some(&egui_focus), None));

        let clicked_button = super::RetainedUiKeyboard { captured: false };
        assert!(!super::keyboard_input_captured(
            Some(&egui_focus),
            Some(&clicked_button)
        ));
        let text_field = super::RetainedUiKeyboard { captured: true };
        assert!(super::keyboard_input_captured(
            Some(&egui_focus),
            Some(&text_field)
        ));

        let egui_focus = EguiFocus {
            wants_keyboard: true,
            ..default()
        };
        assert!(super::keyboard_input_captured(Some(&egui_focus), None));
    }
    use bevy::prelude::*;
    use leafwing_input_manager::prelude::{ActionState, InputMap};

    #[derive(Resource, Default)]
    struct ObservedCancel(bool);

    fn observe_cancel(cancel: CancelIntent, mut observed: ResMut<ObservedCancel>) {
        observed.0 = cancel.just_pressed();
    }

    #[test]
    fn editor_cancel_works_without_a_local_avatar() {
        let mut app = App::new();
        app.add_plugins((
            bevy::time::TimePlugin,
            bevy::input::InputPlugin,
            super::LunCoControlPlugin,
        ))
        .init_resource::<ObservedCancel>()
        .add_systems(Update, observe_cancel);

        let mut input_map = InputMap::default();
        input_map.insert(UserIntent::Cancel, KeyCode::Escape);
        app.world_mut().spawn((
            LocalIntentSurface,
            ActionState::<UserIntent>::default(),
            input_map,
        ));

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();

        assert!(
            app.world().resource::<ObservedCancel>().0,
            "the shared cancel intent must read the app-level editor input surface"
        );
    }
}
