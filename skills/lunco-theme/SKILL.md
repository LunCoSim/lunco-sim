---
name: lunco-theme
description: Choose or add a color, text size, spacing or corner radius in LunCoSim UI, and change or ship a theme. Use for "what color should this be", "restyle", "retheme", "dark mode", "light mode", "accent color", "add a theme to my Twin", any Color32::from_rgb, hex color, visuals or font size in a panel, overlay, gizmo label, plot or diagram, wire colors and class badges. Not for the layout or behavior of a panel (use lunco-ui), HTML surface structure (use runtime-ui) or 3D materials (use render-quality).
---

# Colors, type and spacing

Stylesheets in `assets/theme/` hold the values. `lunco-theme` reads them into the `Theme` resource. API, type roles
and stylesheet syntax: [`crates/lunco-theme/README.md`](../../crates/lunco-theme/README.md).

## Rules

1. No `Color32::from_rgb`, hex or RGBA value outside `crates/lunco-theme/`. If no token fits, add one.
2. Read a semantic token (`theme.tokens.*`, `theme.schematic.*`), not the palette (`theme.colors.*`). The palette is
   for defining tokens.
3. Never branch on a theme name. One token, and each stylesheet gives its value.
4. Spacing and radii come from `theme.spacing` and `theme.rounding`, not `4.0` or `Margin::same(8.0)`.
5. Text uses a role, never a size. Normal egui widgets already do. For `RichText` use
   `TypographyRole::text_style()`, for painter text `TypographyRole::font_id(ui.style())`.
   - Body: help, guidance, status messages.
   - Caption: secondary metadata, short status-bar text.
   - DenseData and DenseCode: only chart labels, timestamps and log rows.
6. A panel never calls `ctx.set_visuals`. The workbench applies `theme.to_visuals()` when the theme changes. A system
   that draws before the workbench runs after `ThemeApplySet`.
7. A translucent surface uses `theme.tokens.overlay_backdrop` with `overlay_border`
   (`lunco_theme::hud_window_frame` does both). The workbench fills panel bodies; keep a panel's own frame
   transparent.
8. Text in a Modelica model and labels in the 3D world keep the size of their own content.

## Pick a token

| Need | Use |
|---|---|
| Main action, brand | `theme.tokens.accent` |
| Success, warning, error | `theme.tokens.success`, `.warning`, `.error`; quiet forms end in `_subdued` |
| Text, secondary text | `theme.tokens.text`, `.text_subdued` |
| A live control that is off | `theme.tokens.inactive`, not `text_subdued` |
| Card or button, text field | `theme.tokens.surface_raised`, `.surface_sunken` |
| Floating panel over the scene | `theme.tokens.overlay_backdrop`, `.overlay_border`, `.alert_backdrop` |
| Selection | `theme.tokens.selection_fill` |
| Same color, less opacity | `token.alpha(a)` with `lunco_theme::ColorAlpha` |
| Diagram connection without an authored color | `theme.schematic.wire_unknown` |
| Class badge | `theme.schematic.class_<kind>_badge`; in Modelica code `ModelicaThemeExt` picks it from `ClassType` |
| Diagram text | `theme.schematic.text_muted`, `.text_heading` |
| Color authored in a Modelica model | `theme.modelica_icons.remap(color)` |
| A value that a user pinned | `theme.get_token(domain, token, fallback)` after `register_override` |

- For a Modelica connection, use the authored `Line.color`, then the `Icon` color of the connector, then
  `wire_unknown`. Never guess a domain from a connector's name.
- `get_token` is only for a pinned override. A default for a new color is a new field.

## Read the theme

```rust
// A Bevy system
fn my_system(theme: Res<lunco_theme::Theme>) { /* theme.tokens.success */ }

// Code with &mut World: copy it before you touch `ui`
let theme = world.resource::<lunco_theme::Theme>().clone();

// An egui paint callback, which cannot read the World
let theme = lunco_theme::active(ctx);
```

`WorkbenchPlugin` adds `ThemePlugin`. A test or a separate harness adds `lunco_theme::ThemePlugin` itself, or
`Res<Theme>` panics; without the workbench it also applies `theme.to_visuals()` itself.

## Add a token

1. Choose the owner: `DesignTokens` for any UI, `SchematicTokens` for block diagrams, `PlotTokens` for charts. A
   domain rule (which type gets which token) is a method of an extension trait in the domain crate.
2. Add the field in `crates/lunco-theme/src/lib.rs` and declare `--<token>` in `assets/theme/system.css`.
3. Declare it in `assets/theme/light.css` when the light value is not the same palette reference.
4. If an HTML surface needs it, add it to `apply_runtime_theme` in `crates/lunco-ui/src/style.rs`. Do not write a
   second system that copies theme values.

A missing or invalid token rejects the whole stylesheet set.

## Variables for HTML surfaces

HTML surfaces read these CSS variables. The bridge writes them when a surface mounts and when the theme changes.

| Variables | Source |
|---|---|
| `--panel-background`, `--panel-border`, `--panel-inner`, `--dock-background`, `--button-background`, `--button-border`, `--text-color`, `--muted-color`, `--accent-color`, `--active-text-color`, `--ok-color`, `--caution-color`, `--warm-color`, `--danger-color`, `--highlight-color` | colors |
| `--space-item`, `--space-panel`, `--button-padding-x`, `--button-padding-y`, `--titlebar-height` | `SpacingScale` |
| `--radius-window`, `--radius-button`, `--radius-panel` | `RoundingScale` |
| `--font-display`, `--font-title`, `--font-section`, `--font-body`, `--font-button`, `--font-label`, `--font-tree`, `--font-caption`, `--font-dense`, `--font-dense-code`, `--font-code`; `1rem` is the body size | `TypographyScale` |

## Change or ship a theme

- The Rhai policy `ui.theme.select` (`assets/scripting/policy/ui_theme.rhai`) names the themes and their stylesheets:
  `dark` is `system.css`, `light` adds `light.css`.
- A Twin adds `theme.css` (all themes) or `theme.<id>.css` (one theme) in its root. Its colors go when it closes.
- `SetTheme { name, persist }` selects one. `InspectTheme` shows the selection, the stylesheets and the last error.
- Saving a loaded stylesheet applies it at once, without a rebuild.

## Check

```bash
rg -n 'Color32::from_rgb|Color32::from_rgba' crates -g '!crates/lunco-theme/**'
rg -n 'theme\.colors\.' crates -g '!crates/lunco-theme/**'
rg -n 'set_visuals\(' crates
```

Your change must add no hit. Existing ones are candidates to clean up, not examples. Look at the result in both themes,
and run `"$LUNCOSIM_BIN" test --scene scenes/tests/ui_theme_policy/runner.usda` after a change to the policy or the
stylesheets.
