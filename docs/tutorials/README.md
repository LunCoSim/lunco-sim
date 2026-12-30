# LunCoSim tutorials

For a first classroom session, start with [Lunar Rover Lab](06-classroom-onboarding.md).
It connects driving, telemetry, a controlled input comparison, authoring and
saving a personal Twin in one practice yard. **Start Here** is the first catalog
track; the other tracks remain available as individual lessons and references.

This directory holds the authoring walkthroughs. The lessons themselves are Rhai
scenarios under `assets/tutorials/`, opened from **Scenarios → Tutorials**. To
write one, follow the [`author-tutorial`](../../skills/author-tutorial/SKILL.md)
runbook; for any other task, choose a runbook in
[`../../skills/README.md`](../../skills/README.md).

## Twin task layouts

[Ship a task perspective](05-twin-perspectives.md) shows how a Twin assembles
its own workbench with Rhai over the registered panel capabilities.

## In-app lessons

The catalog `assets/tutorials/catalog.json`, its menu and the launch policy are
data and Rhai; no lesson is compiled into the Rust core, so a lesson edit needs no
rebuild. The catalog fields, the lesson life cycle and the authoring recipe are in
[`../../assets/tutorials/README.md`](../../assets/tutorials/README.md).

A lesson test is a Rhai observer on a scene fixture:

| Asset | Holds |
|---|---|
| `assets/scenes/tests/<name>.usda` | The world and the lesson program |
| `assets/scenarios/tests/<name>.rhai` | The observation and the verdict |

It checks the behavior that the lesson teaches (command events, movement, ports,
the final objective), not only `MISSION_COMPLETE`, and it never drives the lesson
itself.

```bash
luncosim test --scene scenes/tests/tutorial_first_drive.usda --max-ticks 6000
```

## Authoring walkthroughs

| Tutorial | What you build |
|---|---|
| [00 — Create your first Twin](00-create-a-twin.md) | Create a small Twin and see how `twin.toml`, USD, Modelica, and Rhai divide ownership. |
| [01 — Lander → Rover mission](01-lander-rover-mission.md) | A reusable lander *vehicle* that flies itself down on a glowing engine plume, a scene that drops it into a mission, and an autopilot that drives the released rover through a waypoint course until you take over — with model-driven warnings, on-screen narration, and possession as the one source of control authority. |
| [02 — Author your own controller](02-authoring-a-controller.md) | Build a self-flying vessel from scratch: the control law in Modelica, logic in rhai, sensors + wiring + the `piloted` authority signal in USD — and a pilot who can take over. The layering behind every LunCoSim GNC. |
| [03 — Cosim: when a Model flies physics](03-cosim.md) | How a Modelica program and the physics engine exchange typed values at declared communication points, how USD connections become `SimConnection`s, and how to verify the live chain over the API. |
| [04 — Attach a simulation program](04-attach-a-program.md) | Attach a Modelica or Python source from the Programs panel, author an explicit USD port contract, and verify the projected cosimulation participant. |

Each walkthrough pairs with an in-app lesson and the reference **[skills](../../skills/README.md)**:

| Walkthrough | In-app lesson | Reference skills |
|---|---|---|
| 01 — Lander → Rover mission | *Lander & Rover Mission* (luncosim) | [build-usd-scene](../../skills/build-usd-scene/SKILL.md) · [author-scenario](../../skills/author-scenario/SKILL.md) · [compose-multidomain-twin](../../skills/compose-multidomain-twin/SKILL.md) |
| 02 — Author your own controller | *Script a Rover* (luncosim) | [authoring-vessel-controllers](../../skills/authoring-vessel-controllers/SKILL.md) |
| 03 — Cosim: when a Model flies physics | *Model Meets Physics* (LunCoSim) | [compose-multidomain-twin](../../skills/compose-multidomain-twin/SKILL.md) · [inspect-simulation](../../skills/inspect-simulation/SKILL.md) |
| 04 — Attach a simulation program | No paired in-app lesson | [compose-multidomain-twin](../../skills/compose-multidomain-twin/SKILL.md) · [use-asset-library](../../skills/use-asset-library/SKILL.md) · [test-via-api](../../skills/test-via-api/SKILL.md) |

The full list of script verbs is
in [`../scripting-guide.md`](../scripting-guide.md), the design behind scenarios is
in [`../architecture/34-scenario-and-multidomain.md`](../architecture/34-scenario-and-multidomain.md),
and every task skill is indexed in [`../../skills/README.md`](../../skills/README.md).
