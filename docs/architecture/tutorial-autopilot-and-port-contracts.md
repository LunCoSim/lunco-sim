# Tutorial, Task Programs, and Port Contracts

> Status: Active · Audience: contributors authoring tutorials, task programs, and USD/Modelica connections

What makes a lesson work both for a person and for an automated run. Writing a lesson is
covered by [`author-tutorial`](../../skills/author-tutorial/SKILL.md); running the test
by [`test-via-api`](../../skills/test-via-api/SKILL.md).

## 1. Human and authored-program control are one path

A task program is another policy, not another way to actuate:

```text
AcquireControl -> ControlBinding -> SetPorts -> port registry -> Avian or Modelica
```

A scenario may choose unattended execution with `is_unattended()`. It must not write
velocity, position or model inputs directly, because that skips the authority and wiring
that a person uses. A route program publishes the inputs of a continuous controller; it
does not calculate dynamics.

## 2. What a tutorial test must prove

| Evidence | Proves |
|---|---|
| `cmd:AcquireControl` | control was gained through the session |
| `cmd:SetPorts` | the same surface as a person was used |
| a live position or port | the command had an effect |
| the last waypoint or mission check | the behaviour |

`MISSION_COMPLETE` alone is not enough: a test can finish without using the controls.
`tutorial_lander_mission.rhai` is the example.

Use separate `TutorialHost` and `TestHost` program prims when lesson and test watch the
same world. The test must not replace the production supervisor.

## 3. Declared ports are separate from live samples

A source has the names that may be connected (`DeclaredOutputPorts`) and the values it
has produced (`SimComponent.outputs`). A connection may bind before the first sample; a
read before it is unavailable, not zero.

`probe.usda` shows why. It authors no output attributes: `LunCoEnvironmentProbeAPI`
declares them, and the projection publishes the names. Do not add dummy attributes to
the probe or a special alias in the wiring. When a target or frame is missing or
ambiguous, the direction sample is removed and a diagnostic is raised. The available
outputs are listed in [23](23-domain-environment.md).
