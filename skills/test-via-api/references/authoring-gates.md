# Authoring and editor gates

Observable behaviour belongs in a USD fixture with a Rhai observer. Do not build Rust
tests from inline USDA to repeat it.

| Changed | Gate |
|---|---|
| `model_authoring` facades | `./scripts/run_scene_tests.sh --no-build --exact model_authoring` |
| USD query provider | `usd_query_api` |
| Material edits, whole-source replacement, two previews of one document | `usd_material_edit_projection` (editor runner) |
| Preview does not run Modelica | `preview_domain_isolation` |
| Opening a source keeps Twin and physics | `scripts/api/test_usd_source_isolation.py --scene <scene> --source <source> --selection-path <path> --port <port> --log <path>` |
| Program attach and removal | `"$LUNCOSIM_BIN" test --scene scenes/tests/program_attach_command.usda --max-ticks 3000` |
| Editor drafts, shader create and import | `scripts/api/test_ui_review_followup.py --port <port>` |

- Wait for preview readiness before you inspect a composed preview. Framing uses projected
  bounds, so a correct USD edit alone does not pass.
- `InspectWorkbench.rendered_panels` proves that a panel was drawn.
  `InspectBehaviourEditor` shows drafts, compile and admission. A draft-run
  acknowledgement proves neither compile nor save.
- `ExportText` acknowledges a request. Wait for the final Export status and read the file.
- After a typed edit, `SaveDocument` and read the document back.

## Programs

Find the USD document with `ListOpenDocuments`, send `AttachProgram`, then check
`ListPorts`, `CosimStatus` and `GetBrokenConnections`. A prim in the tree is not a running
model. A connection may resolve before its first sample; a missing value is not zero.

For a generated network, query
`GeneratedModelicaSource { network_root, include_source: false }`. Require
`document_source_matches == true`, keep `document_id` and `document_generation`, and
reject changed metadata. Run that document; do not copy its equations. The example is
`assets/scenarios/tests/generated_source_metadata.rhai`.

## Tutorials

- Lessons live in `assets/tutorials/**/*.rhai`, their scene gates in
  `assets/scenes/tests/`, and observers in `assets/scenarios/tests/`.
- The observer checks public `cmd:*` events *and* the resulting state.
- An autopilot check watches the same `AcquireControl` and port writes as a person would
  cause, plus real movement and the final goal. See
  [tutorial autopilot and port contracts](../../../docs/architecture/tutorial-autopilot-and-port-contracts.md).
- An intermediate milestone must not send a final PASS while assertions remain.
