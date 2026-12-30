# LunCoSim Documentation

**New to LunCoSim?** Install it and take the first drive: [Try it](../README.md#try-it).
**Going to change its code?** Follow the [reading order](#reading-order-for-newcomers).
**An AI agent?** Read [`../AGENTS.md`](../AGENTS.md), then choose a runbook in
[`../skills/README.md`](../skills/README.md).

---

## I want to…

| … | Go to |
|---|---|
| Run the thing | [`apps/README.md`](apps/README.md) — every binary, its flags, when to use it |
| Find which crate does X | [`crates-index.md`](crates-index.md) |
| Find a Modelica model or USD part | [`component-index.md`](component-index.md) |
| Call the app from code / curl / MCP | [`commands-reference.md`](commands-reference.md) — public commands, generated from the runtime schema |
| Build a mission end-to-end | [`tutorials/`](tutorials/README.md) |
| Write rhai behaviour | [`scripting-guide.md`](scripting-guide.md) · [task trees](architecture/rhai-task-tree.md) |
| Build or inspect a USD assembly with human/AI tools | [`architecture/48-assembly-editor.md`](architecture/48-assembly-editor.md) · [`scripting-guide.md#model-and-assembly-authoring-human-and-ai`](scripting-guide.md#model-and-assembly-authoring-human-and-ai) |
| Build a rover or lander | [`architecture/55-building-vessels-rovers-and-landers.md`](architecture/55-building-vessels-rovers-and-landers.md) |
| Build an application or Twin HTML/CSS surface | [`architecture/runtime-authored-ui.md`](architecture/runtime-authored-ui.md) · [`../skills/runtime-ui/SKILL.md`](../skills/runtime-ui/SKILL.md) |
| Record a video / frame-exact capture | [`offline-recording.md`](offline-recording.md) |
| Open a LunCoSim scene in usdview, Blender or Omniverse | [`usd-external-tools.md`](usd-external-tools.md) |
| Understand how it all fits together | [`architecture/README.md`](architecture/README.md) |
| Know the rules before writing code | [`principles.md`](principles.md) · [`../AGENTS.md`](../AGENTS.md) |
| Do a task with an agent | [`../skills/README.md`](../skills/README.md) |
| Check what's specced vs built | [`../specs/README.md`](../specs/README.md) |
| See planned integrations and engineering priorities | [`architecture/engineering-backlog-and-standards.md`](architecture/engineering-backlog-and-standards.md) |
| See open problems and proposals | [`reviews/`](reviews/README.md) |

## Applications

Every runnable binary is indexed in [`apps/README.md`](apps/README.md). The
main ones:

| App | Purpose |
|---|---|
| [**luncosim**](apps/luncosim/README.md) | The main application (+ headless [server](apps/luncosim/OPS.md)) |
| [**lunica**](apps/lunica/README.md) | Modelica engineering workbench |
| [**assets-manager**](apps/assets-manager/README.md) | Download and prepare external assets and a Twin's datasets |

> `cargo run` alone is ambiguous — pick a target. See the apps index.

## Skills

[`../skills/`](../skills/README.md) holds task runbooks for agents and
contributors; its README is the full table. Most used:
[repo-map](../skills/repo-map/SKILL.md) to find a binary or a crate,
[capability-discovery](../skills/capability-discovery/SKILL.md) before you call a
feature missing, [build-usd-scene](../skills/build-usd-scene/SKILL.md),
[author-scenario](../skills/author-scenario/SKILL.md) and
[test-via-api](../skills/test-via-api/SKILL.md).

## Documentation map

| Path | What lives there |
|---|---|
| [`architecture/`](architecture/README.md) | The design narrative — how and why LunCoSim is shaped this way |
| [`apps/`](apps/README.md) | Per-binary guides: flags, controls, workflows |
| [`tutorials/`](tutorials/README.md) | Build-something-real walkthroughs (and how the in-app lessons work) |
| [`reviews/`](reviews/README.md) | Open problems and proposals |
| [`research/lunar-surface-rendering.md`](research/lunar-surface-rendering.md) | External research on lunar terrain data, reflectance, detail, and real-time rendering |
| [Which solver](architecture/25-experiments.md#which-solver) | Choosing a solver for an experiment |
| [`../specs/`](../specs/README.md) | Feature contracts, with an Implemented/Partial/Not-built index |
| `../crates/<crate>/README.md` | Per-crate quick-start — "how do I use this crate now" |

## Reading order for newcomers

1. [`architecture/00-overview.md`](architecture/00-overview.md) — what LunCoSim is, the three-tier model, crate layers
2. [`principles.md`](principles.md) — the design commitments
3. [`architecture/01-ontology.md`](architecture/01-ontology.md) — vocabulary: Space System, Port, Connection, Typed Command
4. [`architecture/10-document-system.md`](architecture/10-document-system.md) — the data model: Documents, DocumentOps, DocumentViews
5. [`architecture/21-domain-usd.md`](architecture/21-domain-usd.md) — USD is the source of truth; ECS is a projection of it
6. [`architecture/12-api.md`](architecture/12-api.md) — the transport-agnostic command/query layer
7. [`architecture/13-twin-and-workflow.md`](architecture/13-twin-and-workflow.md) — what a Twin is; save, load, workflow
8. [`architecture/11-workbench.md`](architecture/11-workbench.md) — UI/UX: workspaces, panels, command palette
9. Domain docs as needed: `20-domain-modelica`, `22-domain-cosim`, `23-domain-environment`

## Conventions

**Numbering.** Architecture docs carry a numeric prefix; un-numbered files are
topic docs and substrates. See [`architecture/README.md`](architecture/README.md)
for the live index.

| Range | Category |
|---|---|
| `00`–`09` | Foundation — overview, ontology |
| `10`–`19` | Framework — documents, workbench, API, twin, time, simulation layers |
| `20`–`29` | Domains — Modelica, USD, cosim, environment, SysML, experiments |
| `30`–`39` | Platform — wasm/web, networking, spacecraft & multi-domain composition |
| `40`–`49` | Cross-cutting — asset I/O, axes & units, frame discipline, views, connectivity |
| `50`–`69` | Feature subsystems — visuals, camera, suspension, terrain georeferencing, lifecycle |
| un-numbered | Substrates (`*-substrate.md`) and standalone topic docs |

**Status header.** Every architecture doc opens with one line:

```
> Status: Active | Design | Draft · Audience: <who should read this>
```

- **Active** — describes the system as built. The default.
- **Design** — agreed shape, not fully built. Say what is missing.
- **Draft** — under live review; may be wrong.

**Where a doc belongs.** One topic, one home — link, never duplicate.

| Kind | Home | Answers |
|---|---|---|
| Crate README | `crates/<crate>/README.md` | "How do I use this crate right now?" |
| App README | `docs/apps/<app>/` | "What is this binary and how do I run it?" |
| Architecture doc | `docs/architecture/` | "How does LunCoSim fit together, and why?" |
| Spec | `specs/<nnn>-<name>/` | "What MUST this feature do?" (written before code) |
| Skill | `skills/<name>/SKILL.md` | "Walk me through doing this task." |

**Lifecycle.** A doc that describes shipped work stays Active — it is reference,
not history. A doc whose only content is *how we got here* (migration plans,
completed execution checklists, closed audits) is **deleted**; git remembers it.
