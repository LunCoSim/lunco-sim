# lunco-theme

Centralised design tokens for every LunCoSim UI surface. One Bevy `Resource`
(`Theme`) holds the active palette, semantic tokens, spacing, and rounding.
Colors, text sizes, spacing and radii come from CSS theme stylesheets; the
crate has no notion of dark or light.
Every panel, overlay, or widget reads from it — **no hard-coded colors in
downstream crates**.

## What's inside

- **`Theme`** (`Resource`, `Clone`) — the single source of truth.
  - `colors: ColorPalette` — 26 Catppuccin swatches (`mauve`, `mantle`,
    `surface0`, …), represented directly as the workspace `egui::Color32`
    type.
    **Read from this tier only when defining a new semantic token.**
  - `tokens: DesignTokens` — **generic semantic colours** for any UI:
    `accent`, `success`, `warning`, `error`, `success_subdued`, `text`,
    `text_subdued`.
  - `schematic: SchematicTokens` — **schematic-editor semantic colours**
    (typed block-diagram editors, Modelica/SysML/etc.): wire colours by
    domain (electrical, mechanical, signal, thermal, fluid, …), class-
    kind badge backgrounds (model, block, package, …), schematic-
    panel text (muted / heading).
  - `typography: TypographyScale` — **application-wide egui type roles**
    for display, title, section, body, button, label, tree, caption, dense
    data, and code text.
  - `spacing: SpacingScale` — `window_padding`, `item_spacing`, `button_padding`,
    and the shared merged-titlebar height/control size.
  - `rounding: RoundingScale` — `window`, `button`, `panel`.
  - `overrides: HashMap<(u64, u64), Color32>` — **user-customisation
    slot**: `register_override(domain, token, colour)` pins a value
    and detaches it from the palette. Use for theme-author or
    end-user customisation, **not** for defaults.
- **`ThemePlugin`** — registers `Theme` as a `Resource` (default = the bundled system
  stylesheet).
  Auto-added by `lunco-workbench`; add it yourself for headless-UI tests.

`Theme::revision()` tracks color and override changes for consumers that
cache derived UI state. Workbench visual caching also reads Bevy change
detection, so edits to public fields such as `Theme.typography` are applied
without requiring a palette revision.

`ThemePlugin` applies the type roles to egui's built-in text styles and named
styles, so egui widgets, panels, menus, and overlays resolve text through the
same theme. Sizes are logical points; egui applies native display scaling.
Its built-in Cmd/Ctrl +/−/0 shortcuts zoom the full interface, including these
roles.
Default roles are display 32, title 24, section 20, body/button 16, label/tree
14, caption 12, dense data/dense code 11, and regular code 14. `DenseCode` is
11-point monospace; `Code` is 14-point monospace. Use Caption for secondary
metadata and compact status-bar summaries. Use DenseData and DenseCode only for
compact information such as chart labels, timestamps, and log rows. Ordinary
help, status messages, and guidance use Body. Change
`--font-<role>` in a theme stylesheet to customize the application ramp.

| Role | Default | Typical use |
|---|---:|---|
| Display | 32 pt | Large in-product display headings |
| Title | 24 pt | Screen or panel title |
| Section | 20 pt | Section heading |
| Body | 16 pt | Guidance, descriptions, and ordinary content |
| Button | 16 pt | Action labels |
| Label | 14 pt | Form labels and compact controls |
| Tree | 14 pt | Hierarchy and tree rows |
| Caption | 12 pt | Secondary metadata and compact status-bar summaries |
| Dense data | 11 pt | Chart labels and compact data columns |
| Dense code | 11 pt | Compact monospace values and log rows |
| Code | 14 pt | Monospace content that should remain easy to read |

Use `TypographyRole::text_style()` for semantic `RichText` and
`TypographyRole::font_id(ui.style())` for custom painter text. Prefer egui's
ordinary widget APIs so built-in styles (`Body`, `Button`, `Heading`, `Small`,
and `Monospace`) inherit the mapped roles automatically. Systems that render
directly in `EguiPrimaryContextPass` before the workbench should run after
`ThemeApplySet`; the workbench orders its panels and application overlays around
that set. Authored Modelica text, icon annotations, and world-space labels keep
their content-owned or spatial typography because their size is part of those
respective contracts.

`lunco_theme::ThemePlugin`, `ThemeApplySet`, `Theme`,
`TypographyScale`, and `TypographyRole` are re-exported from
`lunco_ui::prelude`, so most call sites import from there.

## Three token tiers

Pick the tier that matches the scope of the colour:

| Tier | Where | Declared by | Used for |
|------|-------|--------------|----------|
| **Generic semantic** | `theme.tokens.*` (`DesignTokens`) | `--<token>` | Colours every UI uses — accent, success, error, body text |
| **Schematic-editor semantic** | `theme.schematic.*` (`SchematicTokens`) | `--<token>` | Colours any block-diagram editor uses — wire colours, class badges, diagram text |
| **Domain translation** | extension trait on `Theme` inside the domain crate | trait body maps domain types → schematic/generic tokens | Domain-specific translations ("a Modelica `Pin` is an electrical wire") |
| **User override** | `theme.overrides` via `register_override` / `get_token` | registered at runtime | Theme-author / end-user customisations that pin a colour and deliberately detach from the palette |

**Prefer a semantic token to a palette read (`theme.colors.*`).** A panel that
needs a color with no token declares a new one.

## Using it

### 1. Plugin setup

```rust
// Full-app shell
app.add_plugins(lunco_workbench::WorkbenchPlugin); // adds ThemePlugin

// Or, in a headless UI harness / test:
app.add_plugins(lunco_theme::ThemePlugin);
```

`ThemePlugin` applies typography in `ThemeApplySet`. The workbench applies
`theme.to_visuals()` when the resource changes. UI systems rendered directly
before the workbench must run after `ThemeApplySet`; the workbench orders its
panels and application overlays around the same boundary. Panels should not
call `ctx.set_visuals` or apply typography themselves.

### 2. Reading in a system

```rust
fn draw_badge(
    mut contexts: EguiContexts,
    theme: Res<lunco_theme::Theme>,
) {
    let ctx = contexts.ctx_mut().unwrap();
    egui::Area::new("badge".into()).show(ctx, |ui| {
        ui.colored_label(theme.tokens.success, "ok");
        ui.colored_label(theme.schematic.wire_electrical, "bus");
    });
}
```

### 3. Reading inside a `&mut World` widget

Clone the fields you need out of `World` before touching `ui`:

```rust
let theme = {
    let t = world.resource::<lunco_theme::Theme>();
    t.clone() // whole struct clone; ~kilobyte, sub-µs
};
// ...render freely with `theme.tokens.*` / `theme.schematic.*`.
```

### 4. Styling an `egui::Ui` wholesale

`Theme::to_visuals()` returns a full `egui::Visuals` mapped from the
tokens. The workbench shell applies it when the theme changes — don't
reapply it from panels.

### 5. Stylesheets and theme selection

`assets/theme/system.css` is compiled into the crate and declares every token:
the palette (`--palette-*`), then semantic, widget, schematic, journal, plot and
Modelica icon tokens. `Theme::from_stylesheets` cascades further stylesheets
over it; a later declaration wins, and `var()` references follow the winner.

A stylesheet holds `:root { --token: value; }` blocks and nothing else. A color
is hex, `rgb()`, a named color, `var(--token)` or
`color-mix(in srgb, <color> <percent>%, <color>)`. A size is `<number>px`; text
sizes are larger than zero. A missing or invalid token
rejects the whole set; tokens nothing reads are reported as warnings.

Which stylesheets apply is the `ui.theme.select` policy, shipped as
`assets/scripting/policy/ui_theme.rhai`:

```
facts:  #{ preference: name | (), twin: () | #{ root_uri, stylesheets: [path] } }
result: #{ selected: id, choices: [#{ id, label }], stylesheets: [asset uri] }
```

The shipped policy offers `dark` (the system stylesheet) and `light` (which adds
`assets/theme/light.css`). A Twin changes colors with `theme.css` in its root,
and `theme.<id>.css` for one theme only:

```css
:root { --accent: #ff8800; --font-body: 18px; }
```

`SetTheme { name, persist }` selects an offered name; Settings lists the same
names. `InspectTheme` reports the selection, the layered stylesheets and the
last error. Closing a Twin retires its colors. Editing a loaded stylesheet
applies it again.

### 6. Domain-specific translation (the extension-trait pattern)

Typed domain facts select semantic schematic tokens through an extension
trait on `Theme` inside the domain crate. Modelica's parsed `ClassType`
selects its class badge through `ModelicaThemeExt::class_badge_bg`.

Modelica connections preserve authored `Line.color`, then the resolved
connector `Icon` color, remapped through `theme.modelica_icons.remap(color)`.
An omitted color uses `theme.schematic.wire_unknown`. Declaration names do
not determine physical domains or connection colors.
### 7. User overrides (pinning a specific value)

When a theme author or end-user wants to pin a colour that should
**not** track the stylesheets:

```rust
theme.register_override("modelica.diagram", "port.fill", MY_CUSTOM_COLOR);
let color = theme.get_token("modelica.diagram", "port.fill", fallback);
```

This is the only legitimate use of `get_token` — resolving a pinned
override with a schematic-token fallback. Don't use it to "add a token
with a palette default"; that's what fields on `SchematicTokens` are
for.

## What to pick

| Need                          | Reach for                                       |
|-------------------------------|-------------------------------------------------|
| Primary action / brand        | `theme.tokens.accent`                           |
| Success / warning / error     | `theme.tokens.{success,warning,error}`          |
| Body / muted text             | `theme.tokens.{text,text_subdued}`              |
| Panel background              | `theme.colors.mantle`                           |
| Widget surface                | `theme.colors.surface0..surface2`               |
| Uncolored Modelica connection | `theme.schematic.wire_unknown`                  |
| Class-kind badge              | `theme.schematic.class_{model,block,package,…}_badge` |
| Schematic muted / heading     | `theme.schematic.{text_muted,text_heading}`     |
| Authored Modelica color       | `theme.modelica_icons.remap(color)`              |
| User override                 | `theme.get_token(domain, token, fallback)` with prior `register_override` |

## Adding a new token

1. **Generic semantic (universal to all UI)** — add a field to
   `DesignTokens`, declare `--<name>` in `assets/theme/system.css`. All
   panels get it.
2. **Schematic-editor semantic** (any block-diagram editor) — add a
   field to `SchematicTokens`, declare `--<name>` in `assets/theme/system.css`.
   All schematic domains (Modelica, SysML, electrical CAD) share it.
3. **Domain translation** (mapping a domain type name to an existing
   schematic token) — add a method to the domain's extension trait on
   `Theme`, returning `self.schematic.<field>`. Do **not** add a
   palette default; if the schematic token doesn't exist yet, add it
   in tier 2 first.
4. **User override** — no code change. Themes/users call
   `register_override`; consumer reads via `get_token`.

**Tier choice rule:** if you're about to write `self.colors.blue` as
a default inside tier 3, stop — you should be adding to tier 2 first.

## Non-goals

- **No hard-coded colors elsewhere.** If you find yourself typing
  `Color32::from_rgb(...)` in another crate, add a token here instead.
- **No duplicate egui-version dependency.** The palette values are owned here
  and converted directly to the workspace egui type, so the theme does not
  introduce a second egui release.
- **Not a general theming framework.** Scope is LunCoSim's own panels;
  we don't aim to theme third-party widgets beyond what
  `to_visuals()` covers.
