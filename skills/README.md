# LunCoSim skills

Task runbooks for AI agents and contributors. Each `skills/<name>/SKILL.md` says who
owns a task, which steps to follow, what usually goes wrong, and how to prove the
result. The reasons behind a design live in [`docs/architecture/`](../docs/architecture/README.md);
the rules for every change live in [`AGENTS.md`](../AGENTS.md).

## How to use them

1. State the outcome you want, not an implementation.
2. Choose **one** primary skill from the table. New here:
   [`luncosim-onboarding`](luncosim-onboarding/SKILL.md). Not sure the feature exists:
   [`capability-discovery`](capability-discovery/SKILL.md).
3. Load another skill only when the primary one defers to it. Read a file under
   `references/` only when its link says you need it.
4. Finish with the [handoff](#handoff).

`skills/` is linked as `.claude/skills/`, so Claude Code loads it by itself. In any
other host, say: *use `skills/<name>/SKILL.md` as the primary runbook for this task*.
The MCP server offers the same files through `list_skills` and `read_skill`.

## Choose a skill

### Orientation

| Skill | Use it to | Then load |
|---|---|---|
| [luncosim-onboarding](luncosim-onboarding/SKILL.md) | Start: pick a format, set up a terminal, go from checkout to pull request | the skill for your task |
| [repo-map](repo-map/SKILL.md) | Find a binary, a crate or a folder | |
| [capability-discovery](capability-discovery/SKILL.md) | Check whether something exists before you call it missing | the owner's skill |
| [luncosim-architecture](luncosim-architecture/SKILL.md) | Design or review a feature that crosses USD, Modelica, Rust and Rhai | usd-projection |
| [rust-rhai-modelica-boundary](rust-rhai-modelica-boundary/SKILL.md) | Decide which layer owns a feature | |
| [coordinate-frames](coordinate-frames/SKILL.md) | Work on BigSpace, reference frames, poses, or jitter far from the origin | |

### Build the world

| Skill | Use it to | Then load |
|---|---|---|
| [use-asset-library](use-asset-library/SKILL.md) | Find or add a shared asset; see which Twins an edit affects | author-usd-component, validate-assets |
| [author-usd-component](author-usd-component/SKILL.md) | Model a reusable USD part | author-usd-physics, validate-assets |
| [author-usd-physics](author-usd-physics/SKILL.md) | Author bodies, joints, colliders and gravity; fix parts that fall off | coordinate-frames |
| [build-usd-scene](build-usd-scene/SKILL.md) | Assemble a scene from existing assets | build-vehicle, author-scenario |
| [build-vehicle](build-vehicle/SKILL.md) | Assemble a rover or other wheeled vehicle | authoring-vessel-controllers |
| [edit-usd-assembly](edit-usd-assembly/SKILL.md) | Change an assembly in a live Editor session | assembly-quality |
| [interactive-component-authoring](interactive-component-authoring/SKILL.md) | Plan a realistic model: split it into parts, source its dimensions, build and check one part at a time | edit-usd-assembly, assembly-quality |
| [assembly-quality](assembly-quality/SKILL.md) | Review the geometry, dimensions and look of an assembly | validate-assets |
| [geo-assets](geo-assets/SKILL.md) | Bring real lunar terrain into a scene | build-usd-scene, render-quality |

### Give it behavior

| Skill | Use it to | Then load |
|---|---|---|
| [author-scenario](author-scenario/SKILL.md) | Write missions, waypoints and reactions in Rhai | test-via-api |
| [author-rhai-tool](author-rhai-tool/SKILL.md) | Write a reusable Rhai tool library | validate-assets |
| [author-hook-policy](author-hook-policy/SKILL.md) | Change an engine decision with a Rhai hook | author-rhai-tests |
| [authoring-vessel-controllers](authoring-vessel-controllers/SKILL.md) | Write an autopilot or guidance and control | run-modelica |
| [author-modelica-system](author-modelica-system/SKILL.md) | Model a plant, factory, ISRU line or logistics | run-modelica |
| [compose-multidomain-twin](compose-multidomain-twin/SKILL.md) | Combine USD, Modelica, SysML and Rhai into one Twin | author-scenario |
| [sysml-requirements](sysml-requirements/SKILL.md) | Write and verify SysML v2 requirements | validate-assets |
| [author-tutorial](author-tutorial/SKILL.md) | Write a guided in-app lesson | author-scenario |

### Run and prove

| Skill | Use it to | Then load |
|---|---|---|
| [validate-assets](validate-assets/SKILL.md) | Parse and lint files or a whole Twin in seconds | |
| [author-rhai-tests](author-rhai-tests/SKILL.md) | Write a scene test with a verdict | validate-assets |
| [test-via-api](test-via-api/SKILL.md) | Prove a change end to end through the API | inspect-simulation |
| [inspect-simulation](inspect-simulation/SKILL.md) | Read ports, variables and screenshots of a running simulation | |
| [debug-ui-interactions](debug-ui-interactions/SKILL.md) | Reproduce a UI bug with real keys and clicks | |
| [run-modelica](run-modelica/SKILL.md) | Compile, run or sweep a Modelica model | |
| [record-video](record-video/SKILL.md) | Record a video or an image sequence | |
| [performance-profiling](performance-profiling/SKILL.md) | Find the cause of low FPS, slow physics or stalls | |

### Extend the engine and the interface

| Skill | Use it to | Then load |
|---|---|---|
| [usd-projection](usd-projection/SKILL.md) | Teach the engine a USD type or attribute; fix an edit that does not show | luncosim-architecture |
| [visualize-physics-with-shaders](visualize-physics-with-shaders/SKILL.md) | Show a simulated value in a material | |
| [render-quality](render-quality/SKILL.md) | Fix terrain color, shadows or lighting | geo-assets, performance-profiling |
| [runtime-ui](runtime-ui/SKILL.md) | Write an HTML/CSS surface for the application or a Twin | lunco-theme |
| [lunco-ui](lunco-ui/SKILL.md) | Change application panels, menus, Settings or perspectives | lunco-theme |
| [lunco-theme](lunco-theme/SKILL.md) | Use design tokens for color, spacing and rounding | |

### Deliver and maintain

| Skill | Use it to | Then load |
|---|---|---|
| [mcp-integration](mcp-integration/SKILL.md) | Connect an MCP host | |
| [networking-deployment](networking-deployment/SKILL.md) | Host or deploy a shared session | |
| [packaged-builds](packaged-builds/SKILL.md) | Build or check an installer or update | |
| [update-documents](update-documents/SKILL.md) | Change docs, `AGENTS.md` or a skill | |
| [write-github-issue](write-github-issue/SKILL.md) | Write or review an issue | |
| [deep-audit](deep-audit/SKILL.md) | Audit the workspace across domains | subagent-batches |
| [subagent-batches](subagent-batches/SKILL.md) | Split many independent fixes between agents | |

## Shared conventions

Skills rely on these and do not repeat them.

Set the binaries once per shell. The default is the installed command; in a checkout,
point them at your own build, for example `target/debug/luncosim`.

```bash
export LUNCOSIM_BIN="${LUNCOSIM_BIN:-luncosim}"
export LUNCOSIM_SERVER_BIN="${LUNCOSIM_SERVER_BIN:-luncosim-server}"
export LUNICA_BIN="${LUNICA_BIN:-lunica}"
"$LUNCOSIM_BIN" --api 4101      # your own session, on a free port
```

- **Drive it with curl**: `POST /api/commands` with
  `{"type":"ExecuteCommand","command":"<Name>","params":{}}`. List the live commands
  with `{"type":"DiscoverSchema"}`; do not hard-code them.
- **Validate before you run**: `"$LUNCOSIM_BIN" --validate <files>` parses and lints
  without a graphics chip or a port. For a loaded scene use `RunLint`, then
  `GetDiagnostics`. The rules are Rhai files, `assets/scripting/policy/lint_*.rhai`.
- **Shipped assets are `@lunco://...@`.** A relative path resolves against the file
  that contains it and breaks, sometimes silently, when a Twin mounts that file.
- **Color is `primvars:displayColor`**, with or without a shader. WESL opts in with
  `//!@engine display_color`.
- Session ownership, tests, builds and USD editing follow [`AGENTS.md`](../AGENTS.md).

## Handoff

End every session with these, also when the result is negative:

```text
Skills used:
Owner and source:
Files changed:
Checks and evidence (exact commands and results):
Limits or blocker:
Branch, commit, next step:
```

## Write or change a skill

Follow [`update-documents`](update-documents/SKILL.md#write-a-useful-skill). Every skill
needs a row above and an entry in [`manifest.toml`](manifest.toml). Then run
`python3 scripts/validate_skills.py`.
