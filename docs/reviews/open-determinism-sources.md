# Open — sources of difference between two runs

**Reviewed:** 2026-12-27, by reading the source. No run was made for this list.
**Scope:** every place where two runs of the same build, scene revision and
ordered inputs can reach a different authoritative state, or where two machines
can.
**Verdict:** ordering is keyed by authored identity in the vehicle, joint
admission and co-simulation force paths. The joint solver, several LunCo sorts
and the contact order still follow Bevy entity numbers or insertion order, and
the mathematics library is not the same on every machine.

The guarantee is
[doc 62 §1](../architecture/62-deterministic-runtime-and-async-boundaries.md):
the same build, admitted scene revision, initial state and ordered inputs give
the same transitions at every tick. It promises no bitwise equality between
machines. The findings about preparation, admission and input replay are in
[`open-deterministic-simulation-contract.md`](open-deterministic-simulation-contract.md)
(D1–D28) and are not repeated here.

Paths without a repository name are in this checkout. "Avian" is
`LunCoSim/avian` at `2fd4c50`, "Rumoca" is `CogniPilot/rumoca` at `11a579f`.
A source listed here is a place that *can* differ. Only the section
[Measured difference](#measured-difference) records one that did.

## Measured difference

The nightly run 51780721513 (25 December) failed `multi_rover_stress_8` and
`multi_rover_stress_20` against the exact Linux reference. The first
differing row is tick 180: the last digit of one left bogie motor shaft angle, on
rovers more than 16 m from the centre. The two machines had a Xeon 8370C and an
EPYC 9V74 processor. The same scenes match the reference on the development
machine, also with a different entity numbering. The cause is not known.

A difference in the last digit on another processor fits group C best, but
that is a guess until a trace shows it. The trace needed is one row per
tick for the shafts of the failing rovers, taken on a GitHub machine and
compared with the same trace from a local run. It needs a manual
workflow run, which needs approval.

## A. Order that follows entity numbers

Bevy gives entity numbers in spawn order and reuses freed ones. They
are stable only while entities are created and removed in the same order. A
scene reload, an editor action or a changed plugin can alter them.

**Wanted contract:** a sort that decides authoritative state uses
`PhysicsOrderKey` or `GlobalEntityId`. A missing or duplicate key faults and
holds the operation, as `ordered_physics_entities`
(`crates/lunco-physics/src/order.rs:35`) does. Entity bits stay admissible for
lookups and for work whose result does not depend on order; the code says which.

| # | Place | What the order decides | Owner |
|---|---|---|---|
| A1 | Avian `src/dynamics/solver/xpbd/plugin.rs:199,204,209,358` | the order in which joints are solved. The solver is iterative, so the order changes the result | `LunCoSim/avian` |
| A2 | Avian `src/dynamics/solver/xpbd/articulated.rs:964,1093-1102` | rows of the articulated joint system; contacts keyed by the entity indices of both colliders | `LunCoSim/avian` |
| A3 | Avian `src/dynamics/solver/islands/sleeping.rs:248` | which island is split when two have slept equally long | `LunCoSim/avian` |
| A4 | `crates/lunco-physics/src/assembly.rs:200,203` | members of an assembly and the order of its mass sums | `lunco-physics` |
| A5 | `crates/lunco-physics/src/escape.rs:108,117,119,288` | joints and bodies in the escape check | `lunco-physics` |
| A6 | `crates/lunco-physics/src/contact_limit.rs:119` | contact pairs, held in a map keyed by entity pair | `lunco-physics` |
| A7 | `crates/lunco-physics/src/readiness.rs:185,255,276` | the order in which roots and bodies are admitted | `lunco-physics` |
| A8 | `crates/lunco-fmi/src/runtime.rs:529` | the order in which FMUs are stepped | `lunco-fmi` |
| A9 | `crates/lunco-cosim/src/object_pause.rs:140,163` | bodies held and released by an object pause | `lunco-cosim` |
| A10 | `crates/lunco-port-core/src/ports.rs:2129,2140` | which of several owners of a port comes first | `lunco-port-core` |
| A11 | `crates/lunco-usd-sim-cosim-api/src/shadow_inputs.rs:150,206,211` | the order of shadow inputs | `lunco-usd-sim-cosim-api` |
| A12 | `crates/lunco-terrain-surface/src/surface_query.rs:426` | which surface answers when several match | `lunco-terrain-surface` |
| A13 | `crates/lunco-celestial-spatial/src/globe_collision.rs:300` | globes with the same ephemeris id only | `lunco-celestial-spatial` |
| A14 | `crates/lunco-scripting/src/scenario.rs:3478` | scenario entities without a global identity | `lunco-scripting` |

A1 and A2 come first: they act on every vehicle at every step. The fork has no
`PhysicsOrderKey`, so it needs a generic order component that LunCoSim fills
from the authored identity. A4 to A14 need a look at each consumer first: where
the result does not depend on the order, the sort may stay.

## B. Order that follows insertion or ties

| # | Place | What can differ | Owner | Wanted contract |
|---|---|---|---|---|
| B1 | Avian `src/collision/broad_phase/bvh_broad_phase.rs:71`, `src/dynamics/solver/constraint_graph.rs:234-265` | contacts enter the constraint graph in the order found, which follows the bounding tree and so the spawn order; graph colour and solve order follow it | `LunCoSim/avian` | contact constraints are coloured in the order of the authored identity of the pair |
| B2 | Avian `src/spatial_query/ray_caster.rs:358`, `src/spatial_query/shape_caster.rs:494` | hits are sorted by distance only. Two hits at the same distance keep the tree order | `LunCoSim/avian` | equal distances are ordered by a stable key of the collider |
| B3 | `crates/lunco-mobility/src/raycast_travel.rs:246`, `crates/lunco-mobility/src/wheel_axle.rs:23`, `crates/lunco-mobility/src/wheel_spin.rs:108` | a wheel takes the first contact of its sweep, or of its ray where the sweep finds no ground, so the order of the collider tree chooses its ground where two colliders meet | `lunco-mobility` | the wheel's choice between equal hits is stated and does not depend on spawn order |
| B4 | `crates/lunco-physics/src/structural.rs:314` | impacts sorted by closing speed only; equal ones keep the contact graph order | `lunco-physics` | equal speeds are ordered by `PhysicsOrderKey` |
| B5 | `crates/lunco-luncosim-simulation/src/lib.rs:303-315` | the fixed schedules run on one thread, but two systems that touch the same data with no declared order run in the order Bevy builds. No ambiguity check is switched on | `lunco-luncosim-simulation` | the fixed schedules report ambiguities, and each reported pair is ordered or marked as independent |

The broad and narrow phases combine the results of their threads in a fixed
order, so the number of threads is not a source by itself.

## C. Floating-point results that differ between machines

These do not break the guarantee of doc 62 on one machine. They matter because
the nightly gate compares exact rows recorded on another machine.

| # | Place | What can differ | Owner | Wanted contract |
|---|---|---|---|---|
| C1 | `crates/lunco-mobility/src/lib.rs:1533`, `crates/lunco-mobility/src/jointed_tire.rs:991,1144`, `crates/lunco-mobility/src/wheel_spin.rs:273`, `crates/lunco-mobility/src/soil_tire.rs:106,410,477`, `crates/lunco-physics/src/joint.rs:293` | `atan2`, `tan`, `sin`, `cos` and `powf` of the standard library use the mathematics library of the platform. It can choose its code by processor and system version | `lunco-mobility`, `lunco-physics` | authoritative code uses the pure-Rust `libm` functions that Avian uses under `enhanced-determinism` |
| C2 | Rumoca `crates/rumoca-exec-cranelift/src/emit/host_runtime.rs:217,247` | compiled Modelica equations call the same platform functions | Rumoca; LunCoSim pins it | an option of the compiled model for `libm` functions, on for LunCoSim |
| C3 | Rumoca `crates/rumoca-solver-diffsol/src/lib.rs:16-21` | the BDF solver uses `faer`, which chooses its vector instructions at run time | Rumoca | BDF stays outside exact comparison. LunCoSim registers it as not usable live (`crates/lunco-modelica-solver/src/solver_backends.rs:26`) |
| C4 | Avian solver state | solver values are `f32`, positions `f64`. The operations are basic arithmetic, which gives the same result on each processor for the same binary | `LunCoSim/avian` | no change; a new non-basic operation goes through `libm` |

The choice to make first: either exact comparison between machines becomes a
promise, and C1 and C2 are needed, or it does not, and the references carry the
processor they were recorded on. Doc 62 makes no such promise.

## D. Identity, clock and random values

| # | Place | What can differ | Owner | Wanted contract |
|---|---|---|---|---|
| D-a | `crates/lunco-id/src/lib.rs:25`, `crates/lunco-core/src/lib.rs:168`, `crates/lunco-core-session/src/lib.rs:127` | an entity without an authored source gets an id from the wall clock and random bits. A sort by `GlobalEntityId` that includes such an id differs between processes | `lunco-core-session` | an entity in the simulated state takes its id from its source or from the ordered spawn command |
| D-b | `crates/lunco-scripting-bridge-core/src/lib.rs:2256` | the random values of Rhai are a function of the entity id, the event sequence and the call order. They repeat unless the id comes from D-a | `lunco-scripting-bridge-core` | no change once D-a holds |
| D-c | `crates/lunco-usd-sim-celestial/src/lib.rs:272` | a scene without a root `LunCoEpochAPI` starts at the computer's UTC, so Sun and planets differ per run | scene author | a scene used for comparison authors its epoch; lint rule `epoch-api-missing-time` covers a missing value |
| D-d | `crates/lunco-scripting-bridge-time/src/lib.rs:507` | scripts can read `wall_dt_s` and `wall_elapsed_s`. The snapshot marks them as not deterministic | `lunco-scripting-bridge-time` | a hook with the simulation clock cannot use a wall-clock value in its decision, or a lint rule reports it |
| D-e | hardware and network inputs | they arrive at a wall-clock time | `lunco-core-session` | they enter through the ordered input queue and are replayed from its record (finding D27) |

## Ordered by authored identity

These need no change and are the pattern to follow: raycast wheels, gears and
tyres through `ordered_physics_entities`; joint admission
(`crates/lunco-usd-avian-joints/src/lib.rs`); co-simulation forces
(`crates/lunco-cosim/src/avian.rs`); Modelica inputs sorted by name
(`crates/lunco-modelica-worker/src/worker/bridge.rs`); rock placement from an
authored seed (`crates/lunco-obstacle-field/src/sampler.rs`).

## Tests that exist

- `multi_rover_stress_4`, `_8`, `_20` compare 780 ticks with an exact reference
  per platform (Linux and Windows x86_64) and reject an altered row.
- `scripts/test-deterministic-physics-profiles.sh` runs ten profiles: three
  sizes, serial and default threads, four frame jitter seeds. No workflow runs it.
- `scripts/compare_deterministic_startup_dependencies.py` compares the
  dependencies of two starts.
- `a_step_reads_the_same_sky_however_steps_fall_on_updates`
  (`crates/lunco-celestial-spatial/tests/celestial_integration.rs`) covers the
  sky clock.

`multi_rover_stress_negative` checks a wrong rover count only.

## Tests that are missing

In the order of value for the open difference:

1. **Trace of the state per tick.** A hash of all bodies and model states at each
   tick, so that a failure names the first tick and the first body. The present
   rows are sparse.
2. **Two processes on one machine**, compared exactly, with no stored reference.
   It separates "not repeatable" from "another machine".
3. **Another entity numbering**: spawn and remove entities before the scene
   loads, then require the same trace. It covers group A and B1.
4. **Reload in one process**: the second load gives the trace of the first.
5. **Injected disorder**: a test-only shuffle of one ordered list must make the
   gate fail. Without it, a pass does not show that the gate can see disorder.
6. **Equal-distance ground hits**: a wheel on the seam of two colliders, spawned in
   both orders (B2, B3).
7. **Another mathematics library or processor**: the result of the functions in
   C1 for a fixed list of inputs, compared between machines. It is
   small, needs no scene, and answers whether C1 can explain the nightly failure.
8. **Snapshot and restore** against a continuous run.
9. **Other domains**: a rover on regolith, a rocket with plume, many sleeping and
   contacting bodies, a scene with an FMU. The references cover rigid rovers on
   flat ground only.
10. **A macOS reference.** There is none.
11. **The ten profiles in the nightly run**, and one short profile for each
    change.
12. **A source check** that lists new `to_bits` sorts, unordered map iteration
    and wall-clock reads in simulation crates.
