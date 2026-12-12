# Models

`LunCo/` is the reusable packaged Modelica library, grouped by physical or
engineering domain. Keep equations and continuous state here; expose scalar
inputs/outputs and acausal connectors for USD assemblies to compose.

Top-level `.mo` files are standalone demonstrations or focused runtime models.
New reusable production models should normally live in
`LunCo/<Domain>/<Class>.mo` with the matching `package.order` entry.

The runtime parser intentionally supports the project subset of Modelica. Avoid
`import`; use a local type name inside the same package and a fully qualified
name such as `LunCo.Electrical.Pin` across packages.

Do not copy assembly topology into a rover-level model. Reference component
models from component USD assets, then collect and connect those parts in the
vehicle's USD `CollectionAPI:components`.

`LunCo/Process/` holds units that work in steps: the shared state machine
engine, a batch machine, a bounded buffer, an electric load ledger and a
sampled sensor, with `Examples/RegolithOxygenPlant.mo`. Plant, factory and
logistics models build on it; see
[`author-modelica-system`](../../skills/author-modelica-system/SKILL.md).

`LunCo/Sensors/SoilProbe/` simulates an analog soil-moisture probe read by an
Arduino, one class per layer: soil water (watering, infiltration, drainage),
the sensing element (dry/wet response curve, calibration drift), the A0
voltage, the `analogRead`/`Serial.println` sketch, and the host serial bridge
(`SerialFeed`: calibration to wetness, sequence, unreadable, out-of-order and
stale frames). `ProbeFeed` is the boundary its consumers read, and its one
`SerialFeed` owns those rules for both sources. Its `inputs:simulated` selects
where frames come from: `0` reads the live bridge's raw frames (`SetPorts` on
`line_id`, `frame_counts`, `line_frames`, `frame_readable`, `frame_time_s` and
`feed_mode`), `1` reads the simulated sketch with `feed_mode` 1. The bridge is
transport only and never calibrates: each connection writes a new `line_id` and
counts `line_frames` from zero, and a new line restarts frame order, so a replay
may reuse older timestamps. Calibration is authored on the prim as
`parameters:dry_raw` and `parameters:wet_raw`. Silence is measured on the
simulation clock, so a paused simulation does not report a stale feed.
`watering_seq` passes through in both and waters the simulated soil only while
`simulated` is `1`; `fault_missed` and `fault_stale` corrupt the simulated
frames or stop the simulated board from printing. The outputs keep the same
names either way, so a scene flips sources by changing that one authored input.
`assets/scenes/tests/soil_probe_feed.usda` is the gate.
