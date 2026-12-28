# lunco-ui

The general LunCoSim UI crate. It draws HTML, CSS and Rhai surfaces authored
under `assets/ui/` or in a Twin, and owns styling, input, reload, readiness and
the shared dialogs.

It knows no domain. A domain crate publishes typed data and accepts typed
commands; it never depends on this crate.
[`scripts/check_ui_boundary.sh`](../../scripts/check_ui_boundary.sh) enforces both
directions.

| Modules | Own |
|---|---|
| `manifest`, `manifest_state` | The surface manifest, its validation and Twin layering |
| `surface`, `placement`, `window`, `dock_panels`, `workspace_pages` | Mounted surfaces and where they sit |
| `style`, `scroll`, `input_regions`, `accessibility` | Styling hand-over, scrolling, pointer and keyboard behaviour |
| `actions`, `forms`, `values`, `collections` | Buttons, forms, screen values and repeated rows |
| `text_input`, `checkbox`, `slider`, `number` (also vectors), `color`, `select`, `choice`, `menu`, `tooltip`, `chart`, `table` | The elements; `controls` holds what the form controls share and `popup` what opens under one |
| `visibility`, `huds`, `capture`, `diagnostics`, `ui_probe` | Visibility, HUD menu, recording, errors and test commands |
| `modal`, `system_layer`, `images`, `property_panel`, `settings_panel`, `fallback_font` | The dialog queue, the system layer, pictures and resource addresses, panels made of property rows, the Settings panel with a page for each area, the font for symbols |
| `log`, `busy`, `view_sync` | Helpers for panels that are still drawn with egui |

Authoring guide:
[`docs/architecture/runtime-authored-ui.md`](../../docs/architecture/runtime-authored-ui.md).
Place in the app:
[`docs/architecture/11-workbench.md`](../../docs/architecture/11-workbench.md),
section 11.
