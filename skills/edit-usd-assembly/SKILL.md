---
name: edit-usd-assembly
description: >
  Create or change a USD assembly or component through the live LunCoSim
  Editor: open the exact document and preview, plan typed operations, propose,
  review, commit, check a screenshot, save. Use for "move/resize/attach this
  part", "the selected part is wrong", "add a payload to the lander", "swap this
  variant", gizmo or Inspector edits, stale-generation or read-only-target
  rejections. Not for deciding how to split a model or source its dimensions
  (interactive-component-authoring), judging whether it looks and measures right
  (assembly-quality), or placing whole assets in a scene (build-usd-scene).
---

# Edit USD in the live Assembly Editor

This skill owns the Editor session: documents, previews, selection, typed edits,
proposals and saving. The window is shared: the person sees the preview, you
drive the same typed commands.

Read first: [Assembly Editor](../../docs/architecture/48-assembly-editor.md) for
contracts, and the
[Rhai editing guide](../../docs/scripting-guide.md#explicit-usd-assembly-editing)
for the `assembly_edit` API.

| Read | When |
|---|---|
| [Previews, views and gizmo](references/previews-and-gizmo.md) | several views, camera, text mode, exploded view, gizmo or joint-frame editing |
| [Planning helpers](references/planning-helpers.md) | choosing a planner: placement, mounts, bodies, references, patterns, properties |
| [Evidence and checks](references/evidence-and-checks.md) | document lint, audits, diffs, saved-reference checks, checks after changing the Editor itself |

## Rules

- **Never edit USDA text, ECS state or a file behind an open document.** A
  rejected command is feedback from the owner; fix the cause there.
- **Never guess an identity.** Document id, preview id, view id, prim path, edit
  target and generation all come from queries. Not from a title, a display name,
  the active tab or an earlier launch.
- **One coherent change at a time.** Do not apply a chain of unseen edits and
  show only the last frame.
- **Saving is a separate approval.** A commit never saves.
- **Edit the document that owns the part.** A component changes in its own file;
  the assembly holds references, placement, variants, joints and wiring.

## 1. Open the session

Run the Editor windowed, without `--offscreen` or `--no-ui`. If there is no
display, stop and say that this workflow cannot be observed.

```bash
"$LUNCOSIM_BIN" --api 4127
curl -s -X POST http://127.0.0.1:4127/api/commands -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"OpenTwin","params":{"path":"<twin-root>"}}'
curl -s -X POST http://127.0.0.1:4127/api/commands -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"ActivatePerspective","params":{"id":"editor"}}'
```

Wait for `/api/ready` to report `ready: true`, `world_hold: false` and
`pending_count: 0`.

- **Editor** edits one document in an isolated preview. It has no live Entity
  list or spawn palette.
- **Build** places whole assemblies in the live Twin. **View** operates the
  simulation. After typing in an Editor field, click the 3D scene once before
  you drive a vehicle; that click releases the keyboard.

## 2. Open the exact document and preview

1. Open a source with `assembly_edit::open(path)`, create one with
   `new_document()`, or fork with `fork_document(source, name)`. From a live
   entity use `document_for_entity(id)`; it fails when ownership is ambiguous.
   `LoadScene` only mounts a scene.
2. Take the `DocumentId` from `ListOpenDocuments`; check its kind and file.
3. `assembly_ui::open_session(preview, doc, "@root@")` activates the Editor and
   opens the preview.
4. Wait for `InspectUsdViewport.projection_ready: true`. Only then is
   `projected_generation` valid for selection and edits.
5. For a file inside a Twin, check that `stage_asset_path` is Twin-relative and
   the component's URI is in `recipe_layers`. A `__viewport_*` authority is right
   only for a file outside every Twin. Otherwise stop: the assembly would not
   refresh from this edit.

In a Rhai scenario, window queries answer on a later update. Read them with
`this.window_query(key, name, params)`, which returns `()` while it waits.

## 3. Choose the scope

| Scope | Author here |
|---|---|
| `SourceAsset` | reusable geometry, ports, mount plug, physical contract |
| `Assembly` | references, sockets, joints, composition |
| `InstanceOverride` | one composed instance, only where the USD arc permits it |

Use `resolve_target(doc, path, edit_target)` and obey its `edit_scope`. A
composed prim can be read-only in the current layer. For an independent editable
copy use `ForkDocument`, then `SaveAsDocument`. Never write a silent override
into another layer.

## 4. Plan, review, commit

1. Inspect: `describe(doc)` for topology, layers and generation;
   `inspect(doc, path)` for one prim.
2. Build a pure plan. It returns typed operations and changes nothing. Use the
   smallest intent that expresses the change:
   - `transform`, `attribute`, `schema`, `variant`, `relationship`, `connection`;
   - `add_prim`, `remove_prim`, `move_prim`, `payload`, `active`,
     `references`, `keyframe`, `remove_attribute`;
   - a [planning helper](references/planning-helpers.md) for a body, joint,
     mount, reference or placement.
3. Propose with the inspected generation, review, commit:

   ```rhai
   let before = assembly_edit::describe(doc);
   let proposal = assembly_edit::propose(doc, #{ Assembly: () }, "Adjust lander pose",
       plan.ops, before.generation);
   // review_session(doc), then:
   assembly_edit::commit_proposal(proposal);
   ```

   For one reviewed group without a proposal use
   `assembly_edit::batch(doc, label, ops, generation)`. Each is one undo step.
4. Read the result. `cmd` returns `{id, ok, status, data?, error?}`; poll
   `command_result(id)` while it is `pending`. A stale generation is a rejection:
   inspect again and make a new plan, never retry blindly.

`assembly_edit` keeps `xformOpOrder` correct. Do not author it by hand.

Traps:

- A connection source must be an existing property of the requested type, or an
  exact projected runtime port. The sink may be created; the source may not.
- Shader parameters are `inputs:<name>` on the bound `Shader` with its declared
  type. Never guess a `primvars:` destination.
- `references` list operations: `Prepend`, `Append`, `Add`, `Delete` keep weaker
  opinions; `Explicit` replaces this layer's list, and an empty one clears it. A
  new reference is verified only when it appears in the composed preview.
- `stage_metrics` changes how the whole document is read and rebuilds it. Correct
  a wrong unit there, never with scale or translation constants.
- `WriteUsdLayer {path, text}` writes a complete **new** layer after checking it.
  Edit an existing layer through its document.
- Drag or preview a continuous value live, then commit the accepted value once.
- A command without a wrapper: ask `DiscoverSchema` for its shape.

## 5. Checkpoint after each change

1. Wait for the matching `projected_generation`.
2. Query the affected composed prims. A generation acknowledgement does not prove
   the visible pose.
3. Capture and **look at** the picture. Use an ignored project path:

   ```bash
   mkdir -p target/assembly-editor
   curl -s -X POST http://127.0.0.1:4127/api/commands -H 'content-type: application/json' \
     -d '{"type":"ExecuteCommand","command":"CaptureScreenshot","params":{"save_to_file":true,"path":"target/assembly-editor/lander-after-mount.png"}}'
   ```

4. Show it and take feedback before the next material change. Undo with
   `UndoDocument`, redo with `RedoDocument` on the same id.

A component edit refreshes every open stage that references its `twin://` layer,
and keeps camera, selection and view. Do not add a reload loop or a copy of the
component. A Twin can change that with the
[`usd.component_refresh` hook](../../docs/scripting-guide.md#explicit-usd-assembly-editing).

## "The selected part is wrong"

The visible selection is what the person means, not a name from the
conversation.

1. Read `InspectUsdSelection`, then the viewport and `describe(doc)`. An empty,
   stale or ambiguous selection is a question to the person. Several selected
   parts with a singular request: ask, do not take the first one.
2. Inspect the prim and capture the frame. If these facts do not show the
   problem, ask what should change before you design something.
3. Build the proposal from the captured identities. Read selection and document
   again just before the commit. If focus, paths, target or generation changed,
   do not retarget silently.
4. Commit, checkpoint, and offer revision or undo. Explain the change in ordinary
   words; the person does not need internal handles.

## Mount or remove a part

1. `assembly_builder::authoring_context(doc, path, edit_target)` returns sockets,
   occupancy, plugs and the actions the authored facts allow.
   `selected_authoring_context(selection)` starts from one exact selection.
2. New part: `find_compatible_socket` and `mount_component`, or
   `assembly_edit::attach_component(doc, spec)` with the exact `AttachSpec` from
   `DiscoverSchema`. It writes reference, placement, joint, relationships and
   occupancy together.
3. Already mounted part: `mount_frame_realignment_plan`. Do not copy the socket
   pose by hand and do not recreate the part to move it.
4. Remove: `detach_component` with the exact component, joint and socket paths.
5. Check that the body, joint and relationships exist. A plausible picture is not
   enough: [hierarchy is not attachment](../author-usd-physics/SKILL.md#6-a-part-is-not-a-body).

## Variants

Use a variant set for a real configuration (`stowed`/`deployed`, equipment
package). Select it with `assembly_edit::variant` after the referenced children
exist, and check every supported selection. Never imitate a variant with
duplicate parts, name suffixes or hidden placeholders. Authoring rules are in
[`author-usd-component`](../author-usd-component/SKILL.md#variants).

If the typed surface cannot create something you need, report the smallest
missing generic operation.

## Save, verify and close

1. `editor_workflow::after_edit(doc)` runs inspect → projection → lint and
   returns `save_required`. It saves only when the Twin sets
   `usd.editor_autosave` to `true`.
2. After the person approves the visible result:
   `assembly_edit::save_document(doc)`, or `save_as_document(doc, path)` for a
   fork. Confirm that the document is clean. `discard_document(doc)` restores the
   file.
3. Reopen a consumer and verify through **its** document. Reading the source file
   back does not prove the handoff.
4. Physics, persistence and behavior need a production scene test with its own
   verdict. An Editor preview does not run Modelica, and a screenshot proves none
   of them.
5. Close with `CloseUsdPreview` and `close_document`. Exit only your own session.
