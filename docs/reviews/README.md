# Reviews

This folder holds open problems only. It is not an archive: git keeps closed reports.

- `open-<name>.md` describes a problem, limit or unbuilt design that is still true in the current source. Delete it
  in the change that closes it.
- A dated `YYYY-MM-DD-<name>.md` is an audit report or a proposal. Delete it when its findings land. Move
  a finding that stays open to its own `open-<name>.md`.
- Move lasting design, contracts and traps to `docs/architecture/` or a skill before you delete the file.
- State the problem, the current evidence, the owner path and the next step. Leave out progress logs, commit
  hashes, session ports and one-off measurements.
- Add each kept file to the index below, and remove its line with the file.

## Open

| File | What is open |
|---|---|
| [`open-400fps-performance-handover.md`](open-400fps-performance-handover.md) | Frame rate, physics step and 4x/8x targets are not qualified on the current build |
| [`open-determinism-sources.md`](open-determinism-sources.md) | Places where two runs or two computers can differ; missing replay and restore |
| [`open-simulation-environment-and-signal-mirroring.md`](open-simulation-environment-and-signal-mirroring.md) | Sun probes see listed occluders only; `SunState` is computed in both Worlds |
| [`open-manipulator-joint-accuracy.md`](open-manipulator-joint-accuracy.md) | Robot-arm benchmarks against MuJoCo are not built ([reference data](panda-mujoco-reference.csv)) |
| [`open-lunar-regional-surface.md`](open-lunar-regional-surface.md) | No qualified regional datasets for the Apollo 15 and Nobile sites; none in the browser |
| [`open-daytime-sky.md`](open-daytime-sky.md) | Limits and owner decisions of the computed sky |
| [`open-path-traced-media.md`](open-path-traced-media.md) | Grids, light picking and 4K dispatch time of traced media |
| [`open-path-traced-surfaces.md`](open-path-traced-surfaces.md) | Textures, globe and terrain are not traced as WESL surfaces |
| [`open-rbac-not-enforced.md`](open-rbac-not-enforced.md) | The local API has no user authentication |
| [`2026-12-01-operator-view-and-camera-programs.md`](2026-12-01-operator-view-and-camera-programs.md) | Proposal: separate control, input route and view; camera programs |

## Leads to recheck

Seen in reports that are now deleted, and not checked against the current build. Reproduce one before you
work on it; delete the line when it is settled.

- Articulated scenes sometimes failed an exact replay, together with a continuous-collision case in Avian
  (October 2026, before the current wheel and joint solver work).
- A rejected recording with zero images ended with `free(): invalid pointer` (October 2026).
- One edit of a wheel, suspension or tire may refresh every wheel on the stage.
- Rover models: supports for the radio and drive housings, hub gaps on the six-wheel rover and Rucheyok
  ([Hyperdrive 562c6e09](https://hyperdrive.lunco.space/r/562c6e09-fa0d-4917-bbf7-0851a937435a)).
