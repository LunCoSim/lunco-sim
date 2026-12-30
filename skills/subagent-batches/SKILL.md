---
name: subagent-batches
description: >
  Run many independent fixes, refactors or document edits with parallel subagents that
  own separate files, while one coordinator builds, tests and lands the result. Use for
  audit findings, migrations and sweeps across many files, or when asked to "use agents
  in parallel". Not for a single fix or tightly coupled changes.
---

# Parallel subagent batches

## Before you start

1. Read the source findings yourself and group them.
2. Split the work into lots by **files**, not by severity. No two running agents share a
   file.
3. Tell the user the plan. Ask only when the scope is unclear or something is destructive.
4. For a shared type or API change, land the core change yourself first, then fan out the
   callers.
5. Work in a separate worktree, so that other sessions are not disturbed.

## What every agent prompt says

- The worktree path, the goal, and where the findings are.
- The exact list of files it owns: "Other agents own every other file. Do not touch them."
- "Do not run cargo, builds, tests or the application. Do not commit."
- "Check each finding against the current code before you edit. 'Already fixed' or 'wrong'
  is a valid result."
- Patterns that look wrong but are intentional.
- The return format: file, what changed, what was not fixed and why, and changes needed
  in files it does not own.

Launch the agents of one batch together. Start a new lot only on files that no running
agent owns.

## While they run

- Apply changes that cross lots yourself, or queue them. Never drop one.
- If a finding turns out wrong, tell the agent that is working on it at once.
- If an agent deletes the only caller of something, check that the replacement exists.

## Finish

1. Read the whole diff.
2. Run one build and the focused checks for the touched owners. Decide for each failure
   whether the change, a stale test or an intended negative case caused it.
3. The coordinator commits and lands the work as [`AGENTS.md`](../../AGENTS.md) says.
   Subagents never commit.
4. Report per lot: fixed, skipped with the reason, deferred.
