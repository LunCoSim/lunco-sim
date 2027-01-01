# Admission and dependencies

Read this when a script is refused access, starts too early or not at all, or must
survive a scene change. Contract:
[execution target and timing](../../../docs/scripting-guide.md#scenario-execution-target-and-timing).

## Order of a start

1. Source and imports load; physics waits at tick 0.
2. `simulation_dependencies(me, ctx)`: declare only. Its required inputs are not ready.
3. Top-level statements, once the inputs are ready.
4. `on_start`, then tasks and events. In a scene test this is tick 0 and the first
   `on_tick` is tick 1.

Read the current state in `on_start`. Earlier events are not repeated.

## The plan

```rhai
fn simulation_dependencies(me, ctx) {
    #{
        modelica_entities: [find_path("/Rover/Controller")],
        entity_reads: [], entity_writes: [], query_reads: [],
        required_inputs: [#{ owner: "sysml.twin-analysis", identity: twin_source_identity() }],
    }
}
```

| List | Grants |
|---|---|
| `modelica_entities` | read, write and events of these running models. An id that is not a model fails the program |
| `entity_reads`, `entity_writes` | `get`, `port`, `ReadPorts`, single-entity queries such as `QueryPhysicsState`; direct writes |
| `query_reads` | broad queries by name: `EntitiesInRadius`, `Raycast`, `CosimStatus` |
| `required_inputs` | nothing; the program waits until the owner reports Ready |

- All five lists are required. A missing one is a source error.
- A query outside the plan stops the function with an error that names the query. It does
  not answer `()`. Name also what prelude functions read: `terrain_height` needs
  `TerrainHeight`, `session_value` needs `SessionValue`, `raycast` needs `Raycast`.
- A USD connection or another script's plan gives this script no access.
- An entity you find or spawn later: call `track_entity_read(id)` or
  `track_entity_write(id)` before the first access.

## Finding the right entity

- `find_path(path)`: one live match over all mounted scenes.
- `find_path_in_stage(me, path)`: in the scene that owns this program.
- `find_path_in_document(doc_id, path)`: when you have the document.

All three ignore previews and return `-1` when missing or ambiguous. Pass
`source_entity_id: me` to `QueryUsdPrim(s)` for the same scope. If the document attaches
after `on_start`, wait for the matching `usd.document.projected`; do not try again every
pass.

## Who owns the program

- A program in USD belongs to its scene and stops with it.
- A Twin program stops at `TwinClosed`. An application program does not.
- With `reload_policy: "retain"`, a Twin program keeps `this` over a scene change and
  `on_start` does not run again. Its dependency plan does: find the entities again there,
  because old ids give no access.
- `execution_context()` tells owner, cycle and tick. Do not derive the owner from the Twin
  that happens to be active.

`on_visualization(me, ctx)` runs once before the first tick and may prepare drawing with
read-only queries. Do not add your own `init` or `ready` hooks. For a stateless decision
outside the simulation, use a [policy hook](../../author-hook-policy/SKILL.md).
