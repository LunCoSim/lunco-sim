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
with the maintained determinism reference) passes except:

| Scene | Status |
|---|---|
| `cosim_chain` | needs the optional `python` feature build; the default binary reports the Python program inert |
| `loaded_slider_slope` | the LunCoSim Avian fork's `66f4c0c` adds an engaged prismatic end stop as a hard row of the articulated contact response. The response holds that row rigid while the joint's own pass releases it, because its bias asks the slider to close the gap within one substep, so a load resting near its stop never settles and its foot carries 1891 N of 6772 N. Without the stop row it carries 6771 N. The reproducer `a_load_on_its_slider_stop_reaches_the_ground` is on the fork branch `fix/loaded-prismatic-contact`; a correct fix must carry the stop's gap-closing bias inside the articulated response |
| `multi_rover_stress_4/8/20` | the maintained reference predates the battery power variant. A recaptured candidate pairs exactly and replays exactly for nine of ten profiles; one 8-rover profile diverges at tick 180 for one rover because its Modelica drivetrain sampled `autopilot_position_*` and `autopilot_yaw` at a different instant while the physics state at tick 180 is identical. Tick 1 matches, so the step phase of that participant is the suspect. The maintained reference is not replaced until the exchange is deterministic |
