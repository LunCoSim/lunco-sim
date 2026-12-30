---
name: write-github-issue
description: >
  Draft, open or review a GitHub issue for lunco-sim: file a bug, write up a feature
  idea, turn a chat message or voice note into an issue, propose a dependency or
  subsystem, or judge whether an open issue is worth doing. Not for tasks in Hyperdrive.
---

# Write a GitHub issue

The usual mistake is a draft from general knowledge about something this repository
already has.

## 1. Search first

```bash
rg -i "<topic keywords>" crates docs specs skills assets
gh issue list --search "<topic keywords>" --state all
```

Check [`docs/crates-index.md`](../../docs/crates-index.md) and
[`docs/architecture/README.md`](../../docs/architecture/README.md) too. If it exists, name
the file and do not draft an issue. That is a useful result.

## 2. Choose the shape

- **Bug**: exact commands, scene path, version (`luncosim -V`), what you saw, what you
  expected.
- **Task**: one decided change that fits one pull request, with a test or visible
  behavior that shows it is done.
- **Proposal**: a new dependency, subsystem or direction. Keep it short: problem, what it
  touches here, options, cost, first step. Settle the design in a pull request that adds a
  page to `docs/architecture/`, not in the issue.

Anything else, such as a tutorial or general advice, is not an issue.

## 3. Tighten it

- Cite at least one real path in this repository.
- Remove everything that is already built, and generic examples.
- Check versions against `Cargo.toml`; some dependencies are pinned to Git commits.
- Remove time estimates for work nobody has started.
- One paragraph is fine.

## 4. Review someone else's issue

Check the same points: is it already built, does it cite a file, is it really a proposal?
Say which checks fail and recommend close, keep or reframe.
