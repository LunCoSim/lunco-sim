// ── Vehicle control (SetPorts stores a persistent intent until release) ──
//
// Control is the ONE generic `SetPorts` command: a batch of named input-port
// writes on the vessel's FlightSoftware command surface (`throttle`/`steer`/
// `brake`). The authored Modelica/Rhai controller then maps those commands onto
// motor, brake, and joint ports.
// There are no rover-specific drive verbs. `SetPorts` is a level-triggered
// command: each named input persists through fixed ticks until it is replaced
// or explicitly released. Controllers may still re-emit a live setpoint each
// tick when their policy changes it; persistence is what makes a one-shot
// command deterministic rather than a one-tick pulse.

/// Drive a rover from its authored program: direct throttle/steer in [-1, 1].
/// Select direct program control and release the brake; waypoint guidance uses
/// modelica_waypoint instead. Session input adapters use SetPorts directly.
/// The complete setpoint persists until another command or a release.
/// `seq`/`tick` default to 0 — fine for host-local scenarios; networked control
/// should thread real sequence/tick numbers.
fn drive(rover, forward, steer) {
    let result = cmd("SetPorts", #{
        target: rover,
        writes: [["program_active", 1.0], ["autopilot_enable", 0.0],
                 ["throttle", forward], ["steer", steer], ["brake", 0.0]],
    });
    result
}

/// Emit one target-scoped semantic edge. The consuming Twin decides whether
/// the edge latches a control, releases it, toggles a device, or starts an
/// action; this helper never writes a port itself. The runtime publishes the
/// resulting `intent.edge` event to Rhai `on_event` hooks.
fn intent_edge(target, intent, edge) {
    cmd("SimulateIntentEdge", #{ target: target, intent: intent, edge: edge })
}

/// Emit a single atomic semantic pulse for a discrete action.
fn intent_pulse(target, intent) {
    intent_edge(target, intent, "pulse")
}

/// Apply the rover's authored stop setpoint. Other vehicle classes must author
/// their own stop values through `SetPorts` because safe values belong to the
/// Twin's control law.
fn brake(rover) {
    cmd("SetPorts", #{
        target: rover,
        writes: [["program_active", 1.0], ["autopilot_enable", 0.0],
                 ["throttle", 0.0], ["steer", 0.0], ["brake", 1.0]],
    })
}

/// Release every manual port hold and return the endpoint to its authored
/// wiring. This does not apply a stop setpoint.
fn release_control(vehicle) {
    cmd("ReleaseControl", #{ target: vehicle })
}

/// Read an authored `release` command and return its one-shot transition. The
/// scene owns the settled/detached policy and the authored joint; this helper
/// only keeps the edge calculation identical for scene-level delivery scripts.
fn dock_release_edge(lander, was_held, settled, detached) {
    let value = get(lander, "release");
    let held = value != () && value > 0.5;
    #{ held: held, fire: held && !was_held && settled && !detached }
}

// ── Scene / world manipulation shortcuts (all generic cmd() under the hood) ──

// `path` must already be a root-qualified address (`lunco://…` or `twin://…`).
// Filesystem paths enter through `OpenFile`, which owns Twin discovery and
// document-first mounting.
fn load_scene(path)            { cmd("LoadScene", #{ path: path }) }
fn clear_scene()               { cmd("ClearScene") }
// Reload the CURRENTLY-active scene from disk (LoadScene no-ops on the live one).
// Picks up .usda edits; pair with pause() for "reload then freeze".
fn restart_scene()             { cmd("RestartScene") }
// Attach a file-backed scenario through the asset graph. `scene_asset` may be
// empty for a UI-only scenario; otherwise the USD scene owner receives a
// generic transition intent before the scenario is allowed to run.
// `reload_policy` is
// `"retain"` for a stable orchestrator or `"restart"` to run `on_start` again
// after the next scene replacement.
fn run_scenario_asset(target, source_asset, params, scene_asset, reload_policy) {
    cmd("RunScenarioAsset", #{ target: target, source_asset: source_asset, params: params, scene_asset: scene_asset, reload_policy: reload_policy })
}
fn set_property(id, key, val)  { cmd("SetObjectProperty", #{ entity_id: id, property: key, value: val }) }

// ── Pose writing — the write half of `world_pos` / `world_rotation` ──────────
//
// Read with `world_pos(id)` / `world_rotation(id)` (math.rhai derives world_up,
// tilt_deg, … from the latter); write with these. Same representations both
// ways: position is `[x, y, z]`, orientation is `[x, y, z, w]` — so a script can
// read a pose, transform it with `qrot`/`vadd`, and write it straight back.
//
// FRAME: position and rotation are in the semantic active physics frame. The
// runtime owns conversion to the entity's actual parent and BigSpace cell/local
// storage; scripts never inspect grids or compensate for a rotating body frame.
//
// Both pin the body Kinematic for the write, so the physics solver treats the
// authored pose as authoritative for a tick instead of immediately arguing with
// it, and both carry the pose to joint-connected descendants.

/// Move an entity to an active-physics-frame position `[x, y, z]`.
fn set_world_pos(id, p)        { cmd("MoveEntity", #{ entity_id: id, translation: p }) }

/// Set an entity's world orientation from a quaternion `[x, y, z, w]` — the
/// same form `world_rotation(id)` returns. A degenerate quaternion is refused.
fn set_world_rotation(id, q)   { cmd("RotateEntity", #{ entity_id: id, rotation: q }) }

/// Turn a mounted part (gimbal, propeller, dish) relative to its parent. No pose
/// is read, so it stays exact while the parent moves. Physics bodies are refused.
fn set_local_rotation(id, q)   { cmd("RotateEntityLocal", #{ entity_id: id, rotation: q }) }

/// Write both halves of a live pose. The runtime converts the complete
/// active-frame pose to the entity's actual parent/cell storage without authoring USD.
fn set_world_pose(id, p, q) {
    cmd("TransformEntity", #{ entity_id: id, translation: p, rotation: q })
}
fn detach_joint(joint)         { cmd("DetachJoint", #{ target: joint }) }
/// Claim an endpoint for the active session without binding an avatar camera.
/// Use this for an autopilot, device controller, or other authored producer.
fn claim_control(endpoint)     { cmd("ClaimControl", #{ target: endpoint }) }
/// Release one endpoint's session authority without changing its producer.
fn release_control_claim(endpoint) { cmd("ReleaseControlClaim", #{ target: endpoint }) }
fn possess(vessel)             { cmd("AcquireControl", #{ target: vessel }) }

// ── Cinematic camera helpers (all generic cmd() under the hood) ──
// A cutscene is just a `seq([...])` task that cuts the active viewport between
// authored `def Camera` prims and dynamically frames moving vessels. Pair with
// keyframed (`xformOp:*.timeSamples`) cameras + `play_animation()` for dollies.

/// Cut the active viewport to a named `def Camera` prim (leaf name or full path).
fn set_camera(name)            { cmd("SetActiveCamera", #{ name: name }) }
/// Orbit-frame a target entity — keeps it centred; good for TRACKING a mover.
fn focus(target)               { cmd("FocusTarget", #{ target: target }) }
/// Chase a target with a spring-arm follow cam (rides behind/above it).
fn follow(target)              { cmd("FollowTarget", #{ target: target }) }
/// Tune the generic interactive camera response from an authored scenario.
/// Camera modes remain engine mechanisms, while their presentation policy can
/// be changed live without rebuilding the Rust camera/runtime packages.
fn set_camera_input(look_radians_per_pointer_unit, orbit_surface_min_scale, orbit_look_full_speed_altitude_m, orbit_look_altitude_curve_exponent, orbit_return_transition_duration_s) {
    cmd("SetCameraInput", #{
        look_radians_per_pointer_unit: look_radians_per_pointer_unit,
        orbit_surface_min_scale: orbit_surface_min_scale,
        orbit_look_full_speed_altitude_m: orbit_look_full_speed_altitude_m,
        orbit_look_altitude_curve_exponent: orbit_look_altitude_curve_exponent,
        orbit_return_transition_duration_s: orbit_return_transition_duration_s
    })
}
/// Set the user-global surface-mode engage and release clearances above covered DEM terrain.
/// Outside terrain coverage, the camera uses the body's reference radius.
fn set_camera_surface_mode_altitudes(engage_altitude_m, disengage_altitude_m) {
    cmd("SetCameraInput", #{
        surface_mode_engage_altitude_m: engage_altitude_m,
        surface_mode_disengage_altitude_m: disengage_altitude_m
    })
}
/// Set the user-global default duration for authored orbit-direction camera animations.
fn set_orbit_direction_animation_duration(duration_s) {
    cmd("SetCameraInput", #{ orbit_direction_animation_duration_s: duration_s })
}

/// Capture a screenshot from the active scene camera. For a vessel-mounted
/// photo, see `photo_from(vessel)` in `science.rhai`.
fn photo()                    { cmd("CaptureFromCamera") }

// World-time transport — pause/resume the WHOLE simulation (tick + physics) and
// set its speed. The live transport supports 0.1×–64×, and every listed rate
// advances causal fixed-step physics. `pause()` freezes that causal world;
// `set_rate(4.0)` = 4× realtime. CelestialTime has its own scale within the
// shared clock tree; it does not change the fixed physics or Modelica cadence.
fn pause()                     { cmd("SetTimeTransport", #{ playing: false }) }
fn play()                      { cmd("SetTimeTransport", #{ playing: true }) }
fn set_rate(r)                 { cmd("SetTimeTransport", #{ rate: r }) }

// CelestialTime is a scaled child of WorldTime. All celestial consumers use
// this sample while causal models retain their ordinary fixed-step cadence.
fn celestial_rate(r)           { cmd("SetCelestialClock", #{ scale: r }) }
fn celestial_seek(epoch_jd)    { cmd("SetCelestialClock", #{ epoch_jd: epoch_jd }) }

fn set_mission_epoch(epoch_jd) {
    cmd("SetMissionEpoch", #{ epoch_jd: epoch_jd })
}

// Explicit animation-preview transport. Scene animation defaults to the
// interpolated physical tick; camera/edit previews bind to this playhead.
fn play_animation()            { cmd("ControlAnimation", #{ playing: true }) }
fn pause_animation()           { cmd("ControlAnimation", #{ playing: false }) }
fn seek_animation(secs)        { cmd("ControlAnimation", #{ seek_secs: secs }) }
fn animation_rate(rate)        { cmd("ControlAnimation", #{ rate: rate }) }

// On-screen player notifications (toasts). `notify` is info-styled; `notify_kind`
// takes a style: "info" | "success" | "warn" | "error". Lets a scenario announce
// each phase without any Rust — drawn by the avatar UI overlay, logged headless.
fn notify(msg)                 { cmd("ShowNotification", #{ text: msg }) }
fn notify_kind(msg, kind)      { cmd("ShowNotification", #{ text: msg, kind: kind }) }
fn recent_event(msg, level)    { cmd("PostRecentEvent", #{ text: msg, level: level }) }
