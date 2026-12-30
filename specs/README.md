# Feature spec index

A spec says what a feature must do. It was written before the code, so its names of
crates, types and files can differ from what was built; for the system as it is, read
[`docs/architecture/`](../docs/architecture/README.md).

Status legend: **Implemented** (built, in tree) · **Partial** (core built, gaps remain) · **Not built** (roadmap, not started) · **Superseded** (design replaced).

| Spec | Title | Status | Notes |
|------|-------|--------|-------|
| 002 | Celestial Visualization & World Foundation | Implemented | "Implemented & Stable" |
| 003 | Simple Astronaut Character | Partial | avatar = camera/intents/recording only; no IK/skeleton/anim |
| 004 | Technical Logging | Partial | bevy `tracing` only; no OpenTelemetry/Jaeger |
| 008 | Developer Experience | Partial | Rhai is the scripting language; Python programs run only in builds with the `python` feature; no Lua |
| 009 | Coordinate Frame Tree | Partial | `big_space` floating origin and a celestial `FrameTree` built; no joint-level TF tree |
| 010 | Authority / RBAC | Partial | session roles and control authority built; the local HTTP API has no user authentication, see [`open-rbac-not-enforced`](../docs/reviews/open-rbac-not-enforced.md) |
| 011 | Interactive Tutorials | Implemented | authored Rhai scenarios under `assets/tutorials`, cataloged by the application menu and launched through generic `RunScenarioAsset` + USD scene transitions; no tutorial crate or USD tutorial schema |
| 012 | Sensor-to-Dashboard | Partial | telemetry bridge, scalar sensing and live camera feeds built; no OpenMCT or Grafana connector |
| 013 | SysML Integration | Partial | SysML v2 parsing, requirements with verification links, reports and constraint lowering to Modelica built; scenes are not built from SysML |
| 014 | Modelica Simulation | Implemented | rumoca runtime |
| 015 | Realtime Assembly | Partial | spawn/catalog/gizmo built; no snap-assembly or auto-wiring |
| 017 | Advanced Interop (Robotics/Kinematics) | Partial | USD export built; URDF, ROS2 and DDS planned |
| 018 | Astronomical Environment | Implemented | |
| 020 | World State & Replay | Partial | doc journal + snapshot + replay; no ECS WorldSnapshot/MCAP |
| 021 | Asset Pipeline | Partial | dataset downloads and caching, GeoTIFF terrain and imagery processing built; no geometry decimation or KTX output |
| 025 | Terramechanics | Partial | wheel–soil contact with sinkage, shear and lateral force built (`LunCo.Mobility.RegolithWheelContact`); used by both wheel types on ground with a soil material |
| 030 | USD Scene Integration | Implemented | |
| 031 | Sandbox Editing Tools | Implemented | |

## Overlap notes

- **015 ↔ 031** — sandbox spawn/gizmo tooling (031, implemented) overlaps realtime-assembly (015); assembly auto-wiring still pending.
- **013 ↔ 017** — SysML model mapping (013) and robotics/interop standards (017) share the model-to-ECS / export surface.
