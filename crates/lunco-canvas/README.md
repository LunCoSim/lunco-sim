# lunco-canvas

A stateful 2D scene editor substrate for LunCoSim.

The generic model of an editable diagram. It draws nothing and knows no domain.

| File | What |
|---|---|
| `scene.rs` | `Scene`: nodes, ports and edges, and what lies under a point |
| `viewport.rs` | `Viewport`: pan and zoom, eased |
| `selection.rs` | `Selection` of nodes and edges, and a focused port |
| `event.rs` | `InputEvent` in, `SceneEvent` out |
| `tool.rs` | `DefaultTool`: select, move, resize, connect, bend, delete |
| `route.rs` | orthogonal wires between ports |

Hosts may install `DefaultTool::with_validator` to admit endpoints before
`EdgeCreated`. The same validator serves drag and click gestures; rejected
connections emit `ConnectionRejected`. Port activation remains available in
read-only views. `Selection::set_port` focuses an exact endpoint without
selecting its wires for editing.

The `<diagram>` element of `lunco-ui` draws a scene and feeds the tool. The
Modelica diagram and the USD connection canvas make scenes from documents.
