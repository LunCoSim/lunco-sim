# Queries and snapshots

Read this when a policy or API client reads large sources, pages tables, waits for an
analysis, or reads after a save.

## Which query

| Query | Gives | Protocol |
|---|---|---|
| `AnalyzeSysml` on a mounted Twin | Selected typed tables | Direct read with `state` |
| `AnalyzeSysml` on one file | The same tables | `pending`, then poll `operation_id` |
| `ValidateSysml` | Status, diagnostics, lint findings, files, revision | `pending`, then poll `operation_id` |
| `ReadActiveTwinContract` | Component and verification bindings | Direct |

- Mounted `state`: read again only while it is `pending`. `ready` includes the facts;
  `failed` and `unprepared` include a terminal diagnostic. An unknown source rejects.
- An operation id is consumed once. Poll with only the id, then use `ready.report` or
  `failed.diagnostic`.
- `ValidateSysml` on a Twin needs a ready analysis. Wait for `ready`, admit it once,
  and do not retry a terminal rejection.
- Address the active set as `"twin://" + twin_source_identity()`. In a dependency plan
  its required input is `sysml.twin-analysis` with `twin_source_identity()`.
- Saving an indexed file starts a new analysis. Unsaved edits are not in the Twin
  snapshot. An empty optional source set gives an empty ready snapshot.

## Pages

```rhai
let facts = query("AnalyzeSysml", #{
    path: "twin://my_twin",
    tables: ["requirements", "verifications"], offset: 0, limit: 16
});
if facts.ok != true { throw(facts.errors); }
```

Tables: `elements`, `references`, `relationships`, `constraints`, `attributes`,
`requirements`, `verifications`, `diagnostics`. `attribute_names` narrows
`attributes`. `analysis.page.tables` has `total`, `returned`, `offset`, `limit` and
`has_more` per table.

- Check the source revision on every page and stop if it changes.
- A full unpaged analysis can exceed Rhai's value limit. Joining all pages into one
  map exceeds it too, because Rhai counts nested strings together.
- `sysml_requirements::source()` already pages for you: it keeps native
  `SysmlRequirement` and `SysmlVerification` records from one revision, and joins them
  with the Twin contract. It fails when there is no active Twin or source, when there
  is a diagnostic or registry error, or when revisions differ.
- `model.requirements(offset, limit)` and `model.verifications(offset, limit)` give
  slices; `requirement_count` and `verification_count` give totals.
- `sysml_analysis(path)` suits small sources. In a browser it needs a prepared mounted
  snapshot.

## Identity and lifetime

- A document generation or short revision number does not identify a source: two Twins
  can share it. Snapshot reuse also compares the fingerprint, library contents and
  cache format.
- Consumers in Rust use `state_for_source_identity` with the exact Twin and root.
- A browser pick creates a fresh pathless document; equal file names are not equal
  sources. Invalid UTF-8 is rejected.
- `CloseDocument` retires a SysML document with its drafts. Replacing the Twin closes
  all of its SysML documents, and a pending open cannot install afterwards.
- Edit with revision-checked `ApplySysmlOps` and `SaveDocument`.

See [source admission](../../../docs/architecture/55-scene-addressing-and-roots.md#document-source-admission-and-lifetime)
and [validate-assets](../../validate-assets/SKILL.md).
