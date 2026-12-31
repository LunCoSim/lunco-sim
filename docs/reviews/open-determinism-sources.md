# Open: places where two runs or two computers can differ

The guarantee is [doc 62](../architecture/62-deterministic-runtime-and-async-boundaries.md): the same build, admitted
scene revision, initial state and ordered inputs give the same bits at every tick, on every computer. This file
lists what can still break it. It comes from reading the source. An entry is a place that *can* differ, not one that
did. "Avian" is the `LunCoSim/avian` fork pinned in `Cargo.toml`.

**One measured difference.** `multi_rover_stress_8` and `_20` once differed from the Linux reference in the last digit of a
bogie motor angle, on another x86_64 processor. Simulation code uses `libm` since then
(`scripts/check_portable_math.sh`). It is not confirmed that this was the cause.
**Next step:** replay the reference on a second processor type (`scripts/check_same_bits.sh`).

## A. Order that follows entity numbers

Bevy gives entity numbers in spawn order and reuses freed ones. A reload, an editor action or a changed plugin
alters them.

**Wanted:** a sort that decides authoritative state uses `PhysicsOrderKey` or `GlobalEntityId`. A missing or duplicate key
holds the operation, as in `ordered_physics_entities` (`crates/lunco-physics/src/order.rs`). Entity numbers stay
allowed for lookups and for work whose result does not depend on order. The code says which.

| # | Place | What the order decides |
|---|---|---|
| A1 | Avian `solver/xpbd/plugin.rs` | the order in which joints are solved. The solver is iterative, so the result changes |
| A2 | Avian `solver/xpbd/articulated.rs` | rows of the articulated system and its contacts |
| A3 | Avian `solver/islands/sleeping.rs` | which island splits when two have slept equally long |
| A4 | `crates/lunco-physics/src/assembly.rs` | members of an assembly and the order of its mass sums |
| A12 | `crates/lunco-celestial-spatial/src/globe_collision.rs` | globes with the same ephemeris id |
| A13 | `crates/lunco-scripting/src/scenario.rs` | scenario entities without a global identity |

**Next step:** A1 and A2 first, because they act on every vehicle at every step. The fork needs a generic order
component that LunCoSim fills from the authored identity. For the others, read each consumer first: where order does not
matter, the sort may stay.

Measured with `--state-trace` and `--entity-seed`: `multi_rover_stress_4` differs from step 59 when the entities have
other numbers.

## B. Order that follows insertion or ties

| # | Place | What can differ | Wanted |
|---|---|---|---|
| B1 | Avian `broad_phase/bvh_broad_phase.rs`, `solver/constraint_graph.rs` | contacts enter the constraint graph in tree order, which follows spawn order | color contacts by the authored identity of the pair |
| B2 | Avian `spatial_query/ray_caster.rs`, `shape_caster.rs` | hits at the same distance keep tree order | break ties by a stable collider key |
| B3 | `crates/lunco-mobility/src/` `raycast_travel.rs`, `wheel_axle.rs`, `wheel_spin.rs` | a wheel takes the first of several equal hits | a stated choice that does not depend on spawn order |
| B4 | `crates/lunco-physics/src/structural.rs` | impacts are sorted by closing speed only | break ties by `PhysicsOrderKey` |
| B5 | `crates/lunco-luncosim-simulation/src/lib.rs` | two fixed-schedule systems on the same data without a declared order | switch on Bevy's ambiguity check; order each pair or mark it independent |

Thread count is not a source by itself: the broad and narrow phases combine thread results in a fixed order.

## C. Computers

| # | Place | Open | Next step |
|---|---|---|---|
| C1 | BDF solver in `crates/lunco-modelica-solver/src/solver_backends.rs` | registered as not deterministic; never compared between computers | replay one recorded run on a second processor type |
| C2 | Windows, macOS, ARM | no recorded replay of the reference | replay `multi_rover_stress_8` on each |

## D. Identity, clock and inputs

| # | Place | What can differ | Wanted |
|---|---|---|---|
| D1 | `make_id_53` (`crates/lunco-id/src/lib.rs`), `allocate_authoritative` (`crates/lunco-core/src/lib.rs`) | an entity without an authored source gets an id from the clock and random bits. A sort by `GlobalEntityId` and Rhai random values follow it | take the id from the source or from the ordered spawn command |
| D4 | `PhysicsOrderKey` (`crates/lunco-usd-avian/src/lib.rs`) | the key of a referenced body contains the id of its Twin, which is drawn anew for a scene opened by path. With several such Twins open, their order differs between processes | order Twins by an authored name |
| D2 | `crates/lunco-usd-sim-celestial/src/lib.rs` | a scene without a root epoch starts at the computer's UTC | author the epoch in a scene used for comparison; `epoch-api-missing-time` reports a missing value |
| D3 | `wall_dt_s`, `wall_elapsed_s` (`crates/lunco-scripting-bridge-time/src/lib.rs`) | a script on the simulation clock can decide by wall time | block it, or report it with a lint rule |

## E. Replay and restore

- **No whole-session playback.** `crates/lunco-core-session/src/archive.rs` stores inputs only. It has no baseline manifest, no
  runtime state and no playback consumer.
- **Capture is not complete.** Direct port writes and some command payloads are not classified, so they are not recorded.
- **No Modelica restore for every backend.** Without a portable solver snapshot, replay must start at the first tick.
- **No joined content identity.** USD, SysML, Modelica and Rhai each compute a content closure. Nothing collects them into one
  session identity.
- **Broad Rhai reads** are declared by query name only, without a spatial region.

## Missing tests, in order of value

1. A gate that compares the `--state-trace` of two processes on one computer.
2. A gate that repeats it with `--entity-seed` (A, B1).
3. A second load in one process gives the trace of the first.
4. A shuffled order must make the gate fail. Without it, a pass does not show that the gate sees disorder.
5. A wheel on the seam of two colliders, spawned in both orders (B2, B3).
6. Snapshot and restore against a continuous run.
7. Other domains: regolith, a rocket with plume, many sleeping bodies, an FMU. The references cover rigid rovers on
   flat ground only.
8. `scripts/test-deterministic-physics-profiles.sh` (ten profiles) in a workflow. None runs it.
9. A source check for new `to_bits` sorts, unordered map iteration and wall-clock reads in simulation crates.
