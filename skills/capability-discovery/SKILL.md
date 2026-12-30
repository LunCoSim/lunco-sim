---
name: capability-discovery
description: >
  Check whether LunCoSim can already do something, and find its owner, before calling it
  missing, unsupported or impossible, and before adding a command, crate, schema or
  workaround. Use for "can LunCoSim do X", "is X supported", "I cannot find the command
  or button for X", or when a failed build or search suggests an API is gone.
---

# Find an existing capability

One failed search proves nothing. A feature can carry its owner's name, appear only
through a registration, live in a Rhai tool, or belong to a dependency.

## 1. Search with several vocabularies

Check the branch and dirty state first; an old report, another worktree or an old binary
is only a lead. Turn the request into the user's words, the domain noun, a USD schema
name, and a command, query or tool name:

```bash
rg -n -i '<terms>' AGENTS.md skills docs specs crates assets scripts
rg -n -i '<name>' docs/commands-reference.md docs/crates-index.md docs/component-index.md
```

Then look in [`skills/README.md`](../README.md),
[`docs/README.md`](../../docs/README.md) and
[`docs/apps/README.md`](../../docs/apps/README.md) for the topic's owner.

## 2. Follow it from file to effect

```text
authored file -> loader or parser -> owner and registration
  -> command, query, port or tool -> runtime effect -> test or example
```

A source file without a registration or caller is not a usable feature. Check Cargo
features, registration macros, and the maintained dependency (OpenUSD, Bevy, Avian,
Rumoca, wgpu).

## 3. Ask the running application

With your own session on a free port:

```bash
curl -s http://127.0.0.1:4101/api/commands/schema | jq .
```

Rhai tools: `ListToolLibraries`, `GetToolLibrary` and `ScriptingCatalog`; shared libraries
are in `assets/scripting/tools/`, a Twin's own in `<twin>/tools/`. Being listed does not
prove that it works: call it, or run its scene test.

## 4. Report one result

| Result | Give |
|---|---|
| Found and usable | Path, symbol, command or workflow; then switch to its skill |
| Implemented but not wired | Owner, and the missing registration, feature or caller |
| Present elsewhere | Exact branch, commit or version |
| Not found in the searched scope | Terms, paths and owners you checked |
| Blocked from outside | The dependency, platform or permission, and who can fix it |

Say "impossible" only when a contract, dependency, platform or permission limit proves it.

## 5. If it is really missing

- Policy, authoring, inspection or lint behavior: compose or extend a Rhai tool. No
  rebuild is needed ([`author-rhai-tool`](../author-rhai-tool/SKILL.md)).
- A changeable engine decision: a hook
  ([`author-hook-policy`](../author-hook-policy/SKILL.md)).
- A generic engine mechanism that cannot be composed: Rust, at its owner
  ([`rust-rhai-modelica-boundary`](../rust-rhai-modelica-boundary/SKILL.md)).

When docs and runtime disagree, trust the current source and an observed run, and correct
the doc in the same change.
