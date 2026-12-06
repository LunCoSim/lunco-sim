# Rumoca upstream switch — open failures (2026-11-29, updated 2026-12-06)

All Rumoca packages pin upstream
[CogniPilot/rumoca](https://github.com/CogniPilot/rumoca) `main` at
`860968aa04fb9952cdf2a476821195f172939dbf` (0.11.0). Every change from the
former LunCoSim fork pin `44f34f7c1434370f74fe6139360f316d5c11a512` is in
upstream: PRs #842 and #880–#886, and the input-admission tracing,
loop-defined array and matched-row subscript changes, which upstream `main`
already contains. The workspace compiles with no API changes.

## Unit tests on the upstream pin

`cargo test` over lunco-modelica-{api,assets,ast,compiler,core,document,
execution,index,runner,runtime,solver,source-roots,telemetry,worker},
lunco-sysml-modelica, lunco-mobility and lunco-scene-validation passes. The
structural-override provenance failures were fixed upstream (#842). The
LunCoSim-owned failures were fixed at their owners:

- `resolve_requested_class` splits paths with the quote-aware
  `lunco_modelica_ast::modelica_path_parts`, so `'A.B'` stays one identifier.
- `rumoca_adapter::component_declarations` reports a class as unresolved when
  any transitive `extends` base is neither a session class nor a predefined
  type; Rumoca's member query silently omits an unresolved base's members.
- The diagram snapshot test asserts captured content, not the `Arc` identity of
  a cache that no longer exists.
- The prepared-cache key test builds `SimOptions` through the canonical
  `rumoca_options` builder.
- The test-discovery fixture reads a `lunco://` source from the library assets
  root; `assets/.cache` is not a cache root.

## Scene gates on the upstream pin

The full headless suite (185 scenes after merging main, `--threads 1 --jitter 0 --max-ticks 36000`
with the maintained determinism reference) passes on the LunCoSim Avian fork
branch `fix/loaded-prismatic-contact` except:

| Scene | Status |
|---|---|
| `cosim_chain` | needs the optional `python` feature build; the default binary reports the Python program inert |

That branch carries two solver fixes on top of `903ccbb`:

- `d3395d0` engages a prismatic end stop in the articulated contact response
  only while it is pressed. Each contact pass chooses its stops from the
  velocities and contact impulses at its start: a stop the slider moves away
  from is free, and a stop takes part when the carried impulses press it or the
  slider closes on it without those impulses pulling it away. The
  `loaded_slider_slope` load now rests on its stop and its foot carries
  6771.5 N of 6771.6 N; `landing_legs` keeps the hull within 0.05° of level.
- `e0d3683` breaks ties between equally sleepy island split candidates by
  entity bits instead of ECS query order, which followed archetype creation
  order. Islands now sleep in the same order in every run, so the
  `multi_rover_stress` profiles pair and replay exactly, and the lunar-base
  Twin's `griffin_rover_leg_collision` reaches the same 2.574 mm maximum
  penetration (5 mm limit) in every run, with and without 0.3 frame-time
  jitter.

`crater_cup` bounds the material left in the press hopper by the samples the
relay delivered in the final second, twice the press's 0.5 s drain time
constant, because the refinery's extraction rate sets how many grams are in
flight.
