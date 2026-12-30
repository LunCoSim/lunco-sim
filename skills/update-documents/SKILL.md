---
name: update-documents
description: >
  Update, compact or delete LunCoSim documentation: AGENTS.md, skills, architecture
  pages, crate READMEs, tutorials, specs and reviews. Use when code or assets changed
  and the docs must follow, when a page is stale or too long, when asked "where should
  this be documented", or when writing a new skill. Not for GitHub issues
  (write-github-issue).
---

# Update the documentation

A document says what is true now, where the source of truth is, and how to check it.

## Choose the one home

| Question | Home |
|---|---|
| How does it work, and why? | `docs/architecture/` |
| Which crate owns it? | `docs/crates-index.md` |
| How do I use this crate? | `crates/<crate>/README.md` |
| How do I run this application? | `docs/apps/` |
| How do I script it? | `docs/scripting-guide.md` |
| How do I do this task? | `skills/<name>/SKILL.md` |
| What must every change obey? | `AGENTS.md` |
| What must the feature do? | `specs/<nnn>-*/spec.md` |
| What is broken right now? | `docs/reviews/open-<name>.md` |

Update an existing page before you add one. Link to other homes; do not copy.
`docs/commands-reference.md` is generated from the runtime schema: regenerate it, never
edit it by hand.

## Edit

1. Read the owning source first. Check every path, command, flag and name you keep.
2. Replace a wrong claim everywhere: `rg -n '<old name>' AGENTS.md docs skills specs crates assets scripts mcp`.
   Code comments cite docs too.
3. Delete what is no longer useful: progress notes, dates, commit hashes, one-off
   measurements, finished plans, discarded approaches. Git keeps them.
4. Keep every trap and limit that still holds, with its reason.
5. Mark what is designed but not built.

**Reviews:** delete a report when its findings land. A problem that stays open gets one
short `open-<name>.md` with the evidence, the owner and the next step. A lasting design
lesson moves to the architecture page.

**Before you delete a page:** find its links and citations, move what is still open or
still true, and update the indexes.

## Write a useful skill

- **The description is the trigger.** Use the words a user would say ("the rover flips
  over") and the signs an agent would see in code. Name the neighbour it is not for.
  About 100 words at most.
- **Lead with what a capable agent gets wrong.** Leave out what it knows already and what
  `AGENTS.md` or `skills/README.md` says.
- **Order:** owner and what to read first, steps with exact commands, traps,
  verification.
- **Keep the body under 500 lines.** Move conditional detail to
  `references/<topic>.md`, one level deep, and say when to read it. The MCP server
  serves only `SKILL.md`, so the common case must work without the references.
- **One skill per task.** If two match the same request, merge them or let one defer.
- Add it to the table in [`skills/README.md`](../README.md) and to
  [`skills/manifest.toml`](../manifest.toml).

## Check

```bash
python3 scripts/validate_skills.py
git diff --check
rg -n '<deleted page or heading>' -g '!target' .
```

If you changed commands or code, also run the owner's focused check. A documentation-only
change does not invalidate earlier test results. Say what you could not verify.
