---
name: lunco-theme
description: >
  LunCoSim's centralised theming system. Use this skill whenever you are
  about to write, touch, or review UI code that involves a color, spacing
  value, rounding, or egui visual style — in any panel, overlay, widget,
  gizmo label, or diagram. Trigger on any `Color32::from_rgb`, hex color,
  `ui.style_mut()`, `visuals.*`, `ctx.set_visuals`, "dark mode", "light
  mode", "accent color", "highlight", palette tweak, mention of
  Catppuccin, or work on a typed block-diagram editor (wire colours,
  class-kind badges). Also trigger when adding a new panel that needs
  colors, or when the user asks to "restyle", "retheme", or "make it
  match". The rules here are project-specific — defaults from egui or
  Bevy alone will lead you to hard-code colors, which violates the
  Tunability Mandate.
---

# LunCoSim Theming (`lunco-theme`)

Full API reference: `crates/lunco-theme/README.md`. This skill is the
decision guide for *where* colors/spacing come from in this repo.

## Hard rules

1. **No `Color32::from_rgb(...)`, hex literals, or RGBA tuples outside
   `crates/lunco-theme/`.** Every color in a panel, overlay, widget,
   or gizmo routes through the `Theme` resource. If the color you
   want doesn't exist yet, **add a typed field** at the right tier —
   don't inline the value.
2. **Palette reads (`theme.colors.*`) only when defining a new
   token.** Anywhere else — including inside extension traits that
   provide defaults via `get_token` — is a smell. If the default you
   want is a palette entry, that's a sign you should be adding a
   field to `SchematicTokens` or `DesignTokens` first.
3. **Four tiers, pick the right one.** See [§ Tier guide](#tier-guide).
   Consumer code reads **fields**; `get_token` is reserved for
   resolving pinned user overrides.
4. **Never call `ctx.set_visuals(...)` from a panel.**
   `lunco-workbench` applies `theme.to_visuals()` when its theme changes;
   `ThemePlugin` applies shared typography styles in `ThemeApplySet`. Systems
   that render directly before the workbench should run after that set; the
   workbench orders its panels and overlays around it. The shell owns chrome
   styling.
5. **Themes are policy, colors are stylesheets.** Rust has no dark or light
   concept and never branches on a theme name. See
   [§ Stylesheets and policy](#stylesheets-and-policy).
6. **Spacing and rounding come from `theme.spacing` and
   `theme.rounding`** (declared in the theme stylesheets), not ad-hoc `4.0` / `6.0` / `Margin::same(8.0)`
   literals. The merged workbench title bar uses
   `theme.spacing.titlebar_height` and
   `theme.spacing.titlebar_control_size` for one shared alignment contract.
7. **Translucent workbench surfaces use `theme.tokens.overlay_backdrop`.**
   Let `lunco-workbench` own the body fill and keep standard `PanelCtx` content
   frames transparent over it; do not introduce panel-local alpha values or
   duplicate backdrop tokens.
8. **Typography is role-based and theme-owned.** `ThemePlugin` maps egui's
   built-in text styles and LunCoSim named roles from `theme.typography` across
   the primary egui context. Use egui's normal widget styles for ordinary body,
   button, heading, caption, and monospace text. Use
   `TypographyRole::text_style()` for semantic `RichText`, and
   `TypographyRole::font_id(ui.style())` for custom painter text. Help, status
   messages, and ordinary guidance use Body. Caption is for secondary metadata
   and compact status-bar summaries; reserve DenseData and DenseCode for
   genuinely compact information such as chart labels, timestamps, and log
   rows. Keep authored model text and spatial label sizing under their
   content/spatial owner.

### Runtime-authored HTML/CSS surfaces

Runtime surfaces under `assets/ui/` are the explicit exception to the egui
consumer rules above: their authored presentation belongs in Flair CSS. The
runtime bridge writes the theme into every surface root as CSS custom
properties when it mounts and when the theme changes (never per frame), and sets
`rem` to the theme's body text size. Stylesheets read these variables instead of
declaring colors or pixel sizes for these roles. Use `--ui-<property>` bindings for engine-driven state.

| Tokens | Theme source |
|---|---|
| `--panel-background`, `--panel-border`, `--panel-inner`, `--button-background`, `--button-border`, `--text-color`, `--muted-color`, `--accent-color`, `--active-text-color`, `--ok-color`, `--caution-color`, `--warm-color`, `--danger-color`, `--highlight-color` | `DesignTokens` colours |
| `--space-item`, `--space-panel`, `--button-padding-x`, `--button-padding-y` | `SpacingScale` |
| `--radius-window`, `--radius-button`, `--radius-panel` | `RoundingScale` |
| `--font-display`, `--font-title`, `--font-section`, `--font-body`, `--font-button`, `--font-label`, `--font-tree`, `--font-caption`, `--font-dense`, `--font-dense-code`, `--font-code` | `TypographyScale` |
| `1rem` | `TypographyScale::body` (Bevy `RemSize`) |

To add a token, add it to `apply_runtime_theme` in
`lunco-workbench-runtime-ui`; do not add a
second Rust system that copies `Theme` fields into the HTML tree.

## Tier guide

Four tiers. Always work at the highest (most specific) tier that fits.
If you're tempted to hardcode a palette entry at a lower tier, you're
at the wrong tier — go up a level and add a field.

### Tier 1 — `DesignTokens` (generic semantic, universal to any UI)

Fields on `DesignTokens`, read from the stylesheet token of the same name.
Colours *every* UI uses regardless of domain.

```rust
theme.tokens.accent
theme.tokens.success
theme.tokens.warning
theme.tokens.error
theme.tokens.text
theme.tokens.text_subdued
theme.tokens.success_subdued
```

Add a field here when the token is cross-cutting (e.g. a new
"destructive-action red" colour).

### Tier 2 — `SchematicTokens` (typed block-diagram editors)

Fields on `SchematicTokens`, read from the stylesheet token of the same name.
Colours that any schematic editor uses — Modelica, SysML, electrical
CAD, flow charts. Shared vocabulary, one palette→intent mapping.

```rust
// Connections without an authored color
theme.schematic.wire_unknown

// Class/component-kind badges
theme.schematic.class_model_badge
theme.schematic.class_block_badge
theme.schematic.class_class_badge
theme.schematic.class_connector_badge
theme.schematic.class_record_badge
theme.schematic.class_type_badge
theme.schematic.class_package_badge
theme.schematic.class_function_badge
theme.schematic.class_operator_badge
theme.schematic.class_badge_fg

// Schematic-panel typography
theme.schematic.text_muted
theme.schematic.text_heading
```

Add a field here when you need a new schematic concept (e.g. a
"selected wire" colour, a new connector domain).

### Tier 3 — Domain translation (extension trait)

Typed domain facts select **tier 2 fields** through an extension trait on
`Theme` inside the domain crate. For example, parsed `ClassType` selects
`class_model_badge` or `class_package_badge`. The trait does not read palette
entries or infer physical semantics from declaration names.

Modelica connection presentation preserves authored `Line.color`, then the
resolved connector `Icon` color. Render those colors through
`theme.modelica_icons.remap(color)`. When no color is authored, use
`theme.schematic.wire_unknown`. Connector identity and causality come from
Rumoca's resolved facts; spelling does not select a domain or color.

### Tier 4 — User override (pin a value)

`theme.register_override(domain, token, colour)` + `theme.get_token(domain, token, fallback)`. Use **only** when:

- A theme author or end-user needs to pin a specific colour that
  should *not* track the stylesheets, or
- You're resolving a token whose default is itself a tier 2
  field (e.g. `theme.get_token("modelica", "class.model", theme.schematic.class_model_badge)`).

`get_token` is **not** the pattern for introducing new defaults.
If you're writing `self.colors.blue` as the fallback, stop — the
right fix is a new field in tier 2.

## How to read `Theme`

### From a Bevy system

```rust
fn my_system(
    mut contexts: EguiContexts,
    theme: Res<lunco_theme::Theme>,
) {
    let ctx = contexts.ctx_mut().unwrap();
    egui::Area::new("x".into()).show(ctx, |ui| {
        ui.colored_label(theme.tokens.success, "ok");
        ui.colored_label(theme.schematic.wire_electrical, "bus");
    });
}
```

### From a `&mut World` widget / `WorkbenchPanel::ui_world`

Clone the whole `Theme` out of `World` before touching `ui` — you
can't hold `Res<Theme>` and `&mut World` at the same time:

```rust
let theme = world.resource::<lunco_theme::Theme>().clone();
// now render freely with `theme.tokens.*`, `theme.schematic.*`,
// or typed class badge accessors through `ModelicaThemeExt`.
```

### Imports

```rust
use lunco_ui::prelude::{Theme, ThemePlugin}; // re-exported
// or directly:
use lunco_theme::{Theme, ThemePlugin, DesignTokens, SchematicTokens, ColorPalette};
// Domain extension (if any):
use crate::ui::theme::ModelicaThemeExt;
```

## Picking the right token

| Need                           | Use                                               |
|--------------------------------|---------------------------------------------------|
| Primary/brand action           | `theme.tokens.accent`                             |
| Success / ok / online          | `theme.tokens.success`                            |
| Warning / caution              | `theme.tokens.warning`                            |
| Error / offline / destructive  | `theme.tokens.error`                              |
| Body text                      | `theme.tokens.text`                               |
| Secondary / muted text         | `theme.tokens.text_subdued`                       |
| Panel background               | `theme.colors.mantle`                             |
| Widget surface                 | `theme.colors.surface0..surface2`                 |
| Uncolored Modelica connection  | `theme.schematic.wire_unknown`                    |
| Class-kind badge               | `theme.schematic.class_<kind>_badge`              |
| Schematic diagram muted text   | `theme.schematic.text_muted`                      |
| Authored Modelica color        | `theme.modelica_icons.remap(color)`               |
| User-pinned override           | `theme.get_token(...)` with prior `register_override` |

If the answer is "none of these fit" — **add a field in the right
tier**. Tier 1 if the colour is cross-UI; tier 2 if schematic-specific.
Don't default tier 3 with palette picks.

## Plugin wiring

- `lunco-workbench::WorkbenchPlugin` auto-adds `ThemePlugin` — full
  app shells get it for free.
- Headless UI tests or standalone panel harnesses: add it yourself,
  `app.add_plugins(lunco_theme::ThemePlugin)`. Without it,
  `Res<Theme>` will not be present and systems will panic on access.
- `WorkbenchPlugin`'s layout/render loop is what pushes `Theme` into the
  egui context (`ctx.set_visuals(theme.to_visuals())`). A standalone panel
  harness without the workbench must apply `theme.to_visuals()` itself
  (e.g. `ui.style_mut().visuals = theme.to_visuals();`).

## Stylesheets and policy

`assets/theme/system.css` is compiled into `lunco-theme` and declares every
token. The `ui.theme.select` policy
(`assets/scripting/policy/ui_theme.rhai`) names the offered themes and the
stylesheets layered over it; `light` is `assets/theme/light.css`. A Twin ships
`theme.css` (every theme) or `theme.<id>.css` (one theme) in its root.
`lunco-workbench::theme_command` loads and applies the layers, owns `SetTheme`,
`InspectTheme` and the persisted name, and retires a Twin's colors when it
closes. Value syntax and facts: `crates/lunco-theme/README.md`.

The stylesheets hold colors, text sizes, spacing and radii.
To add a token: add the `Theme` field and declare `--<token>` in `system.css`.
Verify with `assets/scenes/tests/ui_theme_policy/runner.usda`.

## What NOT to do

| ❌ Don't                                               | ✅ Do                                                    |
|-------------------------------------------------------|---------------------------------------------------------|
| `Color32::from_rgb(46, 194, 126)`                     | `theme.tokens.success`                                  |
| `theme.colors.blue` in a panel                        | Add a field to `SchematicTokens` or `DesignTokens`      |
| `self.colors.blue` as a default in an extension trait | `self.schematic.wire_electrical` field (add if missing) |
| `ui.visuals_mut().override_text_color = Some(...)`    | Let `lunco-workbench` apply `theme.to_visuals()`        |
| `if theme_name == "dark" { red } else { dark_red }`   | One token; each stylesheet declares its value           |
| Infer wire domain from a connector name               | Render authored colors; use the neutral token when omitted |
| `Margin::same(8.0)`                                   | `theme.spacing.window_padding`                          |
| Add a new `catppuccin-egui` dep in a domain crate     | Consume colors via `Theme`; bridging lives in `lunco-theme` only |

## Review checklist

Before merging any UI change, scan the diff for:

- [ ] No new `Color32::from_rgb`, hex, or RGBA tuples outside `lunco-theme`.
- [ ] No `theme.colors.*` reads in new code outside
      tier-4 `get_token` fallbacks.
- [ ] Every new colour goes through `theme.tokens.*`, `theme.schematic.*`,
      or a domain extension trait mapping domain types → those fields.
- [ ] New domain-specific colours modelled as extension-trait methods
      returning `theme.schematic.*` fields, not inlined at call sites.
- [ ] User-specific overrides registered via `register_override` in the
      domain plugin's `build`.
- [ ] No new `ctx.set_visuals` calls in panel code.
- [ ] Spacing/rounding pulled from `theme.spacing` / `theme.rounding`
      where a token exists.
- [ ] UI text resolves through `Theme.typography` roles; no ad-hoc font sizes
      remain in ordinary widget or painter text.
- [ ] Guidance and status use Body; DenseData/DenseCode are limited to compact
      data such as charts, timestamps, and log rows.
- [ ] No branches on a theme name picking colors.
- [ ] A new token is declared in `assets/theme/system.css`, and in `light.css`
      when its light value is not the same palette reference.

## Quick sanity check on an existing file

```bash
# Colors that should be routed through theme (ignore lunco-theme itself):
grep -rn "Color32::from_rgb\|Color32::from_rgba" crates/ \
  | grep -v "crates/lunco-theme/"

# Palette reads outside lunco-theme:
grep -rn "theme\.colors\." crates/ \
  | grep -v "crates/lunco-theme/"

# ctx.set_visuals calls (should only be in the workbench theme refresh):
grep -rn "set_visuals" crates/
```

Findings from any command are candidates to refactor into theme
tokens at the appropriate tier.
