# Exercise the three USD dependency faults

Read this when you test the validators, or when a file validates cleanly and its content is still missing or
wrong. Each exercise makes one fault in a disposable copy. Work through the
[API](../../test-via-api/SKILL.md) of your own session.

A clean report cannot rule out the first two faults. Inspect them as shown.

## Prepare

1. `OpenFile` with the exact `path`. Match its origin in `ListOpenDocuments`
   and wait for `/api/ready` to report ready with no fault. Use
   `InspectUsdDocument {doc_id, path}`
   with the **prim** path. Record origin, generation, `layers.root.id` and dirty
   state. Recurse through the USD layers in `composition.dependencies` and
   check non-USD files separately, relative to their contributing layer.
   Compare `prim.references.authored.root` with `prim.references.composed`.
2. For the exercises below, start each time with a clean checkout's
   `assets/props/ball_static.usda` at `/BallStatic`. Use `SaveAsDocument`
   with its `doc_id` and a fresh absolute scratch `path` outside the library.
   Use `CloseDocument {doc_id}` and reopen that copy. Repeat step 1 and
   require the scratch origin.
3. Use `ApplyUsdOps` with the current `doc_id`, `parent_gen` from inspection,
   a `label` and the indicated `ops` array. Use the inspected persistent
   `@root@` here. Require `status: "applied"` and the expected paths. On success
   `SaveDocument {doc_id}`, close, reopen and inspect again with the new ID.
   Require clean state and the expected opinion. Run
   `"$LUNCOSIM_BIN" --validate "$path"` on each saved file. A clean report
   alone cannot rule out either of the first two faults below.

## Self-reference

In `self.usda`, compare each resolved layer and target
prim with the active chain before applying the proposed arc. This one returns
directly to the same pair. Reject it in real work. A sibling using the same
asset is legal. For the disposable test, if admitted, verify that
`prim.references.authored.root.items` points back to the same file and prim.

```json
[{"SetReferenceArcs":{"edit_target":"@root@","path":"/BallStatic","list_op":"Explicit","references":[{"asset_path":"./self.usda","prim_path":"/BallStatic"}]}}]
```

## Missing mesh

In `mesh.usda`, inspect `/BallStatic/Visual`. Binary leaves
such as GLB bypass layer parsing. For this local relative arc, check
`test -f "$scratch/missing.glb" && test -r "$scratch/missing.glb"` with
`scratch` set to the contributing layer's directory. It must fail. For
logical URIs use the [registered asset owner](../../use-asset-library/SKILL.md#the-lunco-scheme).
Check any asset label separately and verify visibility in the renderer.

```json
[{"AddPrim":{"edit_target":"@root@","parent_path":"/BallStatic","name":"Visual","type_name":"Xform","reference":null,"reference_prim_path":null}},
 {"SetReferenceArcs":{"edit_target":"@root@","path":"/BallStatic/Visual","list_op":"Explicit","references":[{"asset_path":"./missing.glb","prim_path":null}]}}]
```

## Broken collider link

In `group.usda`, start with the valid group below.
Use `QueryUsdPrim` with `doc_id`, `path: "/BallStatic/Group"` and
`rels: ["collection:colliders:includes"]`. Follow each returned `relationships`
target. Require an existing subtree with the intended enabled collider.
Inspect `/BallStatic/Body` for the sphere and `physics:collisionEnabled = true`.
Repeat step 3 with only `SetRelationship`, changing the target to
`/BallStatic/Missing`. Expect `prim.exists = false` there and
`collision-group-include-missing` on the group.

```json
[{"AddPrim":{"edit_target":"@root@","parent_path":"/BallStatic","name":"Group","type_name":"PhysicsCollisionGroup","reference":null,"reference_prim_path":null}},
 {"SetRelationship":{"edit_target":"@root@","path":"/BallStatic/Group","name":"collection:colliders:includes","targets":["/BallStatic/Body"]}}]
```
