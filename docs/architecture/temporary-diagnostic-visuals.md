# Temporary diagnostic visuals

> Status: Active · Audience: contributors adding camera, collider, frame, or dynamics diagnostics

A diagnostic visual is a runtime overlay for an operator. It is not scene content: it writes no USD, physics state, viewport or port.
The owner is `crates/lunco-luncosim-edit-ui/src/diagnostic_visuals.rs`; it draws with Bevy `Gizmos`.

## Commands

| Command | Effect |
|---|---|
| `AcquireDiagnosticVisual { target, kind, policy }` | show a diagnostic for one entity; returns a lease |
| `UpdateDiagnosticVisual` | change the target, kind or policy of a lease |
| `ReleaseDiagnosticVisual { lease }` | remove it |
| `SetDiagnosticLayers` | switch the built-in layers: `physics_arrows`, `joints`, `wheel_forces`, `physics_mass`, `physics_forces`, `physics_frames` |

`target` is the entity's `api_id`. A name, the selection or camera order is not a target. `kind` is
`camera` or `collider`. `policy` accepts `default`. `assets/scripting/tools/debug_viz.rhai` wraps the commands for scripts:

```rhai
cmd("AcquireDiagnosticVisual", #{ target: target, kind: "collider" });
```

Acquire on an event or user action, never from a polling loop.

## Lease rules

- Acquiring the same target, kind and policy returns the existing lease. An unchanged update rebuilds nothing.
- A lease belongs to one Twin, scene root and mount generation. Reload, replacement, target removal and `TwinClosed` revoke it, and it is
  never drawn at a last known pose.
- A stale lease, a missing target, an unsupported shape and a missing viewport (`render_unavailable`) are errors. No box or guessed
  camera stands in for them.
- Leases are never saved, journaled or replicated.

## What is drawn

- **Camera**: the target's real `Projection` and propagated render pose, with a triad at its origin (forward is `-Z`). A camera that does
  not own the viewport is not promoted to it.
- **Collider**: the runtime Avian shape and its `ColliderTransform`, not a shape rebuilt from USD.

`GlobalTransform` here is a render value. Do not turn it back into a physics or USD pose. Heavy work is gated by lease revision, target
revision, projection and mount generation; the draw pass only repeats cached lines after transform propagation.

Gate: `assets/scenes/tests/diagnostic_visuals.usda`. Accept a new visual only with a windowed capture: a headless result cannot show that it
is visible and correctly framed.
