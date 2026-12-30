# Previews, views and gizmo

Read this for several views, camera control, text mode, exploded views, joint
frames or the transform gizmo. Contracts:
[Preview sessions and views](../../../docs/architecture/48-assembly-editor.md#preview-sessions-and-views).

## Preview and view

A `UsdPreviewId` is one document's session: selection and panel state. A
`UsdPreviewViewId` is one camera and render target in it. Neither is written to
USD.

- `preview_view_open(preview, view)` adds a view over the same stage; it does not
  load USD again. Drag its tab to an edge for a split.
- `preview_focus` and `preview_view_focus` choose what is visible;
  `preview_view_close` and `preview_close` end it.
- Each target is limited to 2048 px per axis and 4,194,304 px; all visible views
  share 8,388,608 px per frame. A zero limit leaves the target inactive.
- A Twin restores its saved view tabs. A failed one is removed, not left empty.

## Navigate

Pointer: left or middle drag pans, right drag orbits, wheel zooms. The same from
`assembly_edit`: `preview_view_projection` (`"perspective"`, `"orthographic"`),
`preview_view_pan`, `preview_view_zoom`, `preview_view_frame`,
`preview_view_frame_path(preview, view, path)`, `preview_view_reset`. They never
author USD.

`InspectUsdViewport` reports projection, target, yaw, pitch, distance, scale,
`image_rect` and `scale_factor`. Use them for equal-camera comparisons.

`preview_view_mode(view, "visual"|"text")` and
`preview_view_text_layer(view, "authored"|"composed")` show the same session as
read-only USDA. Require `text_ready` before you trust the text. Never save from
it.

**Camera presets:** `save_inspection_preset(view, name)`,
`apply_inspection_preset`, `delete_inspection_preset`. List them with the
`InspectUsdInspectionPresets` query and check `active_preset`. They live in
settings, not in the document.

## Select

`assembly_ui::select_prim(preview, path, extend, toggle)` resolves the path only
inside that preview. `InspectUsdSelection` returns exact paths, types, kind,
assembly and Inspector target; pass `#{ preview: id }` for a hidden one. It marks
empty, multiple, stale and duplicate entries. Never use the display `name` as a
key.

`assembly_ui::panel_templates(preview, doc, edit_target)` lists the Editor
surfaces. `focus` and `open_structure`, `open_inspector`, `open_connections`,
`open_animation`, `open_mount`, `open_review` bring one to the front. Animation is
a section of Environment; mount and review are sections of the Inspector.

## Exploded view

`preview_explode_enable(preview, doc, assembly, parts, axis, spacing)`, then
`preview_explode_update` or `preview_explode_reset`. `assembly` must have
`kind = "assembly"` and `parts` must be exact paths below it. It is a
presentation of the session: no USD, journal or physics change, and reprojection
clears it.

## Inspector and gizmo

- Preview transforms are local metres, Euler XYZ degrees and unitless scale. The
  Inspector commits the changed fields as one undo step.
- Several values of a `kind = "component"` prim: edit the draft under Component
  parameters, press **Prepare component proposal** once, review, commit. Invalid
  values block it; nothing is clamped.
- The gizmo edits the focused preview: select the exact prim, drag, release to
  commit. Escape cancels. A newer generation discards the drag.
- Never send a preview prim through `MoveEntity`; that command owns live
  entities.
- Repeated edits of a primitive's `axis` must apply the axis correction once.
  Compare the visible result with the composed attribute.
- A referenced child can be moved like a local part, after its dependencies are
  loaded.

**Joint frames:** select the joint prim and use `USD Joint` → `Frames` for local
position 0 and 1. The preview draws both anchors with XYZ arrows and a line
between them. Change the frame, not the joint prim's transform.

**Mouse automation:** use the `input_pointer_*` helpers and compute coordinates
from `image_rect` and `scale_factor`. Do not add panel-specific cursor math.
