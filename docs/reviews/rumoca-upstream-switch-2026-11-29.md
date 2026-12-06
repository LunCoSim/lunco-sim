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

The full headless suite (184 scenes, `--threads 1 --jitter 0 --max-ticks 36000`
with the maintained determinism reference) passes except:

| Scene | Status |
|---|---|
| `cosim_chain` | needs the optional `python` feature build; the default binary reports the Python program inert |
| `continuous_articulated_mass` | pre-existing articulated continuous-contact defect (2026-11-05 review) |
| `crater_relay` | the plant draws up to 300 kW from the battery whenever it has work, so with a working relay the battery never charges within the 270 s run; the plant energy policy needs a decision |
| `multi_rover_stress_4/8/20` | the maintained reference predates the battery power variant's Battery variables. A regenerated candidate captures exact pairs for every profile, but its `scene-20-default` replay fails: one `on_tick` callback emits its final-sample evidence at both SimTick 780 and 781, so the simulation tick advances while a script hook runs under default threading. The reference is not replaced until that ordering defect is fixed |
