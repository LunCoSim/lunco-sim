# Open: simulation-owned Sun and probe shadows

The simulation World owns what changes or measures the system. The window shows it
([thread ownership](../architecture/63-simulation-thread-ownership.md)). GPU shadow maps are never an input to the
simulation: they depend on camera, LOD, resolution and frame rate.

## 1. `SunState` has two producers

`project_authored_sun_state` (`crates/lunco-usd-sim/src/lib.rs`) runs in both Worlds from the same clock and
authored light.

**Next step:** the simulation owns `SunState` and mirrors it. The window reads the mirror only.

## 2. An unlisted object does not shade a probe

`lunco_terrain_surface::solar_visibility` computes terrain shadow with an f64 ray march and a disc-edge bisection.
Bodies shade a probe only when its `CollectionAPI:occluders` lists them. A rover, rock or crate outside that
collection never shades the panel, and nothing reports it.

Target design:

1. **Occluders by standard USD collection rules.** Templates author `includeRoot`, or an include of the scene root, with
   `excludes`. A new lint rule `probe-occluders-missing` reports a Sun or sight probe without the
   collection. The probe's own collider is excluded by identity. The rest of its vehicle still shades it.
2. **One spatial index.** Query Avian's spatial BVH with a filter from the collection. Do not keep a second index per probe.
   Finer optical shapes come from USD `purpose = "proxy"` meshes, not from render meshes.
3. **Penumbra for bodies.** Use the disc-edge bisection of the terrain for bodies too.
4. **Bounded cost.** Sample wired outputs only, at an authored cadence with held values. Commit worker results at a fixed
   tick, never in completion order
   ([doc 62](../architecture/62-deterministic-runtime-and-async-boundaries.md)).
5. **Rhai scene tests.** A crater rim shades a panel. A block shades a rover, which recovers when it drives out. A partial
   overlap gives a fraction. An excluded occluder does not shade. A missing collection is reported.

Thermal radiation can later use the same probes and index. It belongs in `lunco-environment` and reaches Modelica
through `SimComponent` outputs.

## 3. Shared compute pool

Both Worlds, Avian and the render app share one small `ComputeTaskPool`. More workers did not shorten the
window frame. The simulation's non-physics schedules could use `SingleThreadedExecutor`, as `FixedFirst` and
`FixedPostUpdate` do. Measure the step time before you change it.
