# Panel and status

Read this when you use the SysML Requirements panel, interpret its status words, or
consume evidence events.

## Panel

Open **Editor → SysML Requirements**. The **Requirement Details** panel shows the
chosen requirement, and the Twin panel has a **SysML model** view for navigation.

| Command | Use |
|---|---|
| `SelectSysmlRequirement` | Choose a requirement |
| `RunSysmlTests` (`chosen`, `failed`, `all`) | Run mapped tests: **Run its tests**, **Run the failed again**, **Run all tests** |
| `StopSysmlTests` | Stop the run |
| `OpenSysmlProblem` | Open the source of a diagnostic |
| `InspectRuntimeUiTables { surface: "sysml_requirements" }` | Read the table |

Tests run one after another through the headless scene-test runner and read saved
files, so save first. Results are kept until the Twin closes. Run again after an
edit. A requirement without a resolved `verify` link or test mapping is skipped and
stays visible as a gap. A subject type is not a satisfy link.

The model rebuilds when the Twin, sources, manifest or evidence change, not when a USD
editor opens or closes. If it rebuilds repeatedly, profile the
`sysml_requirements_rebuild` input flags and look for a mutable registry read during
idle publishing.

## Status words

| Dimension | Values |
|---|---|
| Requirement evidence | `PASS`, `FAIL`, `INCONCLUSIVE`, `ERROR`, `STALE`, `NO EVIDENCE` |
| Test execution, per linked test | `PASS`, `FAIL`, `INCONCLUSIVE`, `ERROR`, `PARTIAL`, `NOT RUN`, `RUNNING`, `CANCELLED`, `STALE`, `NO VERDICT`, `RUN ERROR` |
| Links | `NO VERIFY` (no resolved `verify` link), `NO RUNNER` (link without a test mapping) |
| Overall | `VERIFIED`, `FAILED`, `INCONCLUSIVE`, `ERROR`, `RUN ERROR`, `INVALID MODEL`, `STALE`, `RUNNING`, `INCOMPLETE` |

`VERIFIED` needs all of: no source diagnostics, a formal `require` criterion, every
`verify` link mapped to a Twin test, current passing evidence, and every mapped test
passing. `RUN ERROR` means that the runner gave no trustworthy result; it is never a
`FAILED` verdict. A missing criterion or link is a model gap, not a failed test.

`VERIFIED` summarizes authored evidence. It does not mean that all KerML constraints
were executed.

## Evidence events

- `report_structured_verdict` emits one `<CHANNEL>_EVIDENCE` summary. A large report
  also emits one `<CHANNEL>_EVIDENCE_RESULT` event per observation with a
  `result_index`. Group by channel and source revision, then sort by index.
- `sysml_requirement_checks::finish` streams constraint results also for small suites.
  The summary marks streamed details and their count, so an empty inline array is not
  missing evidence.
- The panel keeps up to 64 checks per requirement; counts stay complete.
- Consumers read this report and never infer a verdict from output text.
