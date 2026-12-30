# Simulation rate

`transport_rate` is a request. The achieved rate is
`SimulationTimingProfile.transport.achieved_rate`, also shown in the Time menu. The design
is in [unified time](../../../docs/architecture/19-unified-time-and-clock.md).

```sh
python3 scripts/api/test_simulation_transport_rate.py --port <free-port> --output <dir>
```

It compares completed ticks with wall time at 2x, 4x and 8x, in a window with and without
focus. Its rates must be within one percent.

| Option | Use |
|---|---|
| `--twin <root> --participants <n>`, `--scene <scene>` | Measure your own content |
| `--rates <rates>` | Only some rates |
| `--settle-seconds`, `--warmup-seconds` | Leave out loading and the change of rate |
| `--sample-seconds 30` | A sustained measurement |
| `--check-modelica-hud` | Also check running, paused and cleared states of the meter |
| `--keep-focus` | Do not change focus; report any focus change |
| `--vsync` | A display-paced diagnostic, not acceptance |

- Do not poll the API while you measure and do not use `--no-throttle`: both wake the
  window and hide a pacing defect.
- A pass at a lower rate does not cover a failed higher rate. Keep both results.
- `SimulationTimingProfile` also shows cost per cycle and pending time. A scene change
  clears the debt and sets 1x; a pause or hold in the same scene keeps it.
- The meter shows completion bursts, so its one-second value can differ from the request.

Pause, single step and render easing:
`scripts/api/test_physical_presentation_time.py --windowed --port <port> --output <dir>`.
