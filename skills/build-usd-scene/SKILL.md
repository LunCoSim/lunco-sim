---
name: build-usd-scene
description: >
  Build or edit a LunCoSim scene: load a scene, spawn, place, move, rotate or delete
  objects, set mass or material, choose the light, date, sky and terrain. Use for
  "put a lander near that crater", "spawn rovers", "load the Moon scene", "why is it
  dark", "build a scene with X and Y", or work with `LoadScene`, `SpawnEntity`,
  `TransformEntity`, `SetObjectProperty` or a catalog `entry_id`. Not for editing the
  reusable rover, lander or part itself (edit-usd-assembly), behavior (author-scenario),
  joints and gravity rules (author-usd-physics), or terrain data (geo-assets).
---

# Build and edit a scene

USD holds the scene; the running world is projected from it. First decide which one you
mean to change:

| You want | Do |
|---|---|
| A trial in the running simulation | the scene command as it is (live is the default) |
| A change that is saved | the same command with `intent: "Persistent"`, or typed USD operations, then `SaveDocument` |

A live change is gone after a reload. See
[live values and saved settings](../../docs/architecture/50-usd-driven-visuals.md#live-values-and-saved-settings).
Before you build a mechanism, sky or dust yourself, look at the
[shared parts](../use-asset-library/SKILL.md#shared-parts).

| Read | When |
|---|---|
| [Sky, exposure and time](references/sky-exposure-and-time.md) | dark or washed-out picture, stars, haze, dates, animation |
| [Addresses and loading](references/addresses-and-loading.md) | a scene or reference is refused, Twin addresses, odd file names, Windows |

## Steps

1. Open the Twin and the scene. Read the mounted document's ID, generation and edit
   target.
2. Choose the light and time model below, before you add objects.
3. Find a catalog entry with `list_bundled` (MCP) or `ListBundled`. Do not guess an
   `entry_id`.
4. Place it: `SpawnEntity { entry_id, position, intent: "Persistent" }`. Read the result:
   the first entry of `paths` is the new prim.
5. Move or tune it with the commands below. Pass the intent on **each** command.
6. To change the source file, target `@root@` with typed operations, then `SaveDocument`
   and open the file again. The runtime layer (`@runtime@`) has its own save settings.
7. Validate, then look at it in a window. Numbers do not show whether framing, contact or
   terrain fit is right.

**For a scene from many parts** use one plan instead of separate commands:

```rhai
let context = model_authoring::model_context(doc, root, "@root@");
let recipe = model_authoring::scene_recipe(doc, "@root@", scene_spec, context.generation);
```

`scene_spec` may hold `references`, `terrain`, `cameras`, `initial_state`, `routes` and
`programs`. Review `recipe.ops` and apply them with `assembly_edit::batch` or as a
proposal. Routes go to `waypoint_editor`, programs to `assembly_edit::attach_program`.
Missing parents and old generations are refused before a plan is returned. Check
`readiness_report` before you run. Keep a reusable route in its own USD file. See the
[scripting guide](../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai).

## Choose the scene's lighting and time model

| Scene | Author | For |
|---|---|---|
| Fixed light | a `DistantLight` such as `lunco://lighting/sun.usda` with your rotation; no celestial payload, no epoch | lessons, test pads |
| Dated site, no sky | that light, `LunCoAnchorAPI` (`lunco:anchor:body`, `lat`, `lon`) and `LunCoEpochAPI` (`double lunco:time:epochJd`) on the root; no celestial payload. The Sun follows place and date; the authored rotation is ignored | true sunlight on Earth or Moon |
| Ephemeris world | `lunco://celestial/solar_system.usda` under `SolarSystem`; an epoch on the root for a repeatable date | lunar day, orbits, pointing at a station |
| Existing world | a reference or payload of the scene that owns light, gravity and time | a lesson or assembly in a known place |
| UI only | nothing | menus and workbench |

- `luncosim sun --lat DEG --lon DEG --utc TIME` prints the epoch and the Sun direction.
- **An anchor plus an epoch hands the light to the ephemeris.** For a fixed light author no
  epoch.
- **Without a valid epoch a celestial scene uses the computer's time**, warns, and lints
  `epoch-api-missing-time`.
- **Gravity: one owner.** An anchored site gets it from its body; the body ID must exist in
  the composed celestial content. A flat test pad has no anchor and one `UsdPhysicsScene`.
  Do not combine them. See
  [gravity](../author-usd-physics/SKILL.md#3-gravity-is-authored-per-scene) and
  [inspection](../inspect-simulation/SKILL.md#site-anchored-gravity-and-rover-motion).

Tutorial scenes: [options](../../assets/tutorials/README.md). Reuse a scene; do not copy its
environment.

## Coordinates

Y up, right-handed, −Z forward, metres, f64. Foreign `upAxis`, `metersPerUnit` and glTF are
converted once at import. Never branch on units in placement code. `SpawnEntity` replaces
the translation and rotation of the asset's root and keeps its scale.

## Commands

| Command | Notes |
|---|---|
| `LoadScene { path, root_prim }` | `lunco://…` or `twin://<source-identity>/…`; empty `root_prim` = `defaultPrim` |
| `ClearScene`, `ResetSceneRuntime` | remove the scene; project the same stage again |
| `RestartScene { reset_document? }` | read the file again. `reset_document: true` needs an open Twin file and the authoritative session |
| `SpawnEntity { entry_id, position, rotation?, producer_id?, intent? }` | live by default |
| `MoveEntity`, `TransformEntity { entity_id, translation, rotation, intent? }` | position; complete pose |
| `SetObjectProperty { entity_id, property, value, intent? }` | on an entity with a shader, colour and roughness name the shader's parameter. "Still loading": send it again |
| `SelectEntities { entity_ids, intent?, gizmo? }` | `Replace`, `Extend`, `Toggle`, `Remove`; read back with `InspectSelection` |
| `SetPorts { target, writes: [[name, value]], producer_id? }` | holds an input until `ReleasePort` or `ReleaseControl` |
| `DeleteEntity` | |

- **`producer_id`:** the HTTP API and scripts without an actor give a stable nonzero one for
  live spawns and port holds. Twin scripts leave it out.
- **Read the terminal result.** A warning is not a success, and a refusal ends the command.
- `ReleaseControl` does not change values. A stop is written explicitly with `SetPorts`.
- Keep a selected USD path across edits, not an entity id. Prefer the `selection.changed`
  event to polling.
- **Gizmo drags are live by default.** A Twin that wants them saved binds the
  `scene.gizmo.commit` hook to return `Persistent`.

All commands: `DiscoverSchema`.

## Placement

- **The API uses your `position` exactly.** Give a real height. Only a click in the window
  fits the object to the terrain.
- An asset without `defaultPrim` or without a collision shape cannot be placed by click.
- A saved pose that overlaps changed terrain is held. Repair it with `TransformEntity` or
  remove it with `DeleteEntity`.
- An environment probe is a separate source prim, and `antenna_tracking.usda` is the dish
  that points: [wiring rules](../use-asset-library/SKILL.md#shared-parts).

## Traps

- **Duplicate names are silent.** Two prims of one name in one parent, or one property
  authored twice, change the result without a message. Look for them before you debug a
  shader.
- **Use the standard USD field** before a `lunco:` one.
- **A moving part is a joint**, not a script that writes transforms. Springs, landing legs
  and signs: [joints and drives](../author-usd-physics/references/joints-and-drives.md).
- **A physical part reads physics, flight software reads sensors.** A leg that reacts to the
  altimeter needs a copied offset and reacts before touchdown; use its contact or joint
  force. A model constant that only translates between two prims' positions means that the
  wire is wrong.
- **Show the result, not the command.** A strut's load is the joint's measured `force`, not
  the force a model asks for. If a display reacts too early, it reads an input.
- **A Modelica program in a child `Scope` has no ports on the parent** for a script. Read
  the child, or connect its outputs.
- Shader inputs use the WESL names in snake_case; `inputs:starDensity` does nothing.
- A `Cone` along Y has its tip up. Check in a picture before you turn it.
- Write powers in Rhai as `pow(x, y)`.
- Behavior is not scene content: [`author-scenario`](../author-scenario/SKILL.md),
  [`authoring-vessel-controllers`](../authoring-vessel-controllers/SKILL.md).

## Do not

- Use `SetDocumentSource` to build a scene. It replaces the whole source and cancels running
  work.
- Pass a bare or absolute file path to `LoadScene`.
- Change component transforms and expect them to be saved.
