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
| `crater_relay` | the plant draws up to 300 kW from the battery whenever it has work, so with a working relay the battery never charges within the run; the plant energy policy needs a decision. Since the 2026-12-05 physics changes the lander also completes one hop and one tanker service instead of two |
| `loaded_slider_slope` | the loaded island falls asleep under Avian's default 0.15 m/s / 0.15 rad/s threshold within 3 s, before its contact impulses reach equilibrium, and reports a frozen 1902 N reaction instead of the 6723 N supported weight; the sleep policy needs a decision |
| `multi_rover_stress_4/8/20` | the maintained reference predates the battery power variant's Battery variables. The final comparison now checks each Modelica row in one native comparison; a full per-variable walk exceeded the 1,000,000-operation hook budget and re-ran the final stage a tick late. A recaptured candidate pairs exactly and replays exactly for nine of ten profiles, but `scene-8-serial` replays `__member_Drivetrain_guidance_heading_error` at tick 180 as -1.57029783825956 against a captured -1.5703231883938473, a single-thread determinism defect. The maintained reference is not replaced until that is fixed |
