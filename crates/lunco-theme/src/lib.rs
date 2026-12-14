//! # lunco-theme
//!
//! Core design tokens and theming system for LunCoSim.
//!
//! # TODO: split into a render-free core + an egui binding
//!
//! **This crate links the GPU stack.** Measured with
//! `cargo tree -p lunco-theme -i bevy_render -e normal`:
//!
//! ```text
//! bevy_render <- bevy_core_pipeline <- bevy_egui <- lunco-theme
//! ```
//!
//! So `lunco-theme` transitively pulls `bevy_render` → wgpu/naga, and any crate
//! depending on it **unconditionally** relinks that whole stack — including into
//! the `--no-ui` server and the wasm worker. That is the exact failure
//! `docs/architecture/render-decoupling.md` exists to prevent, and it has
//! already happened twice in this repo by this mechanism.
//!
//! ## The consequence today
//!
//! `lunco-networking` and `lunco-avatar` are both reachable from
//! `lunco-luncosim-server` (verified with
//! `cargo tree -p lunco-luncosim-server -i <crate> -e normal`). Neither may take
//! a plain dependency on this crate. If they need tokens, the dep must be
//! **optional and behind their existing `ui` feature** — which is already how
//! `lunco-networking` gates egui
//! (`ui = ["networking", "dep:bevy_egui", "layout-sync"]`, CQ-601).
//! The application scenario catalog menu keeps this dependency on its UI path, so
//! headless scenario execution does not pull the render stack.
//!
//! ## The split, when it is worth doing
//!
//! Follow the established pair pattern — `lunco-doc`/`lunco-doc-bevy`,
//! `lunco-usd-document`/`lunco-usd-bevy`, `lunco-render`/`lunco-render-bevy`:
//!
//! * **`lunco-theme` (core, render-free)** — [`ColorPalette`], [`DesignTokens`],
//!   [`SchematicTokens`], [`PlotTokens`], [`JournalTokens`] and
//!   the override map, with colours expressed as `bevy_color::Srgba`
//!   (render-free and already in the graph — do not invent a colour type).
//! * **`lunco-theme-egui` (binding)** — `From<Srgba> for egui::Color32`,
//!   [`ColorAlpha`], [`store_active`] / [`active`], and the egui-styling half of
//!   [`ThemePlugin`].
//!
//! Do it as a **crate split, not `#[cfg(feature = "egui")]`**: the
//! render-decoupling work deliberately reached its result "without a single
//! `#[cfg(feature = \"render\")]` inside domain code", on the grounds that the
//! gate should be *which crate you depend on*, not conditional compilation
//! sprinkled through the source.
//!
//! ## Why it is NOT done yet
//!
//! No render-free consumer needs colour values today — every `Color32` site
//! surveyed across the workspace sits in an egui panel or overlay. The cost is
//! real: this crate's entire API surface is `egui::Color32`, so a split means a
//! neutral colour type plus conversions at every boundary and every consumer.
//! **The trigger for this work is the first render-free consumer that needs a
//! colour.** Until then it is speculative; after that the pattern above makes it
//! a known path rather than a redesign.

use bevy::prelude::*;
use bevy_egui::egui;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, LazyLock};

mod stylesheet;
use stylesheet::Tokens;
pub use stylesheet::{SYSTEM_STYLESHEET, ThemeStylesheetError};

/// Shared viewport HUD chrome for graph and camera windows.
pub fn hud_window_frame(theme: &Theme) -> egui::Frame {
    egui::Frame::new()
        .fill(theme.tokens.overlay_backdrop)
        .stroke(egui::Stroke::new(1.0, theme.tokens.overlay_border))
        .corner_radius(theme.rounding.window)
        .inner_margin(egui::Margin::same(theme.spacing.window_padding as i8))
}

/// Terse "same colour, different alpha" for opaque design tokens.
///
/// Every palette entry / design token in this crate is **opaque**
/// (`Color32::from_rgb`). Overlays (grid dots, shadows, marquees,
/// dashed guides) need the *same hue* at reduced opacity. Before this
/// trait that meant `Color32::from_rgba_unmultiplied(c.r(), c.g(),
/// c.b(), a)` spelled out at every site; now it's just `c.alpha(a)`.
pub trait ColorAlpha {
    /// Return this colour with its alpha set to `a` (0–255), keeping
    /// the RGB hue. Source is assumed opaque (true for all tokens).
    fn alpha(self, a: u8) -> egui::Color32;
}

impl ColorAlpha for egui::Color32 {
    #[inline]
    fn alpha(self, a: u8) -> egui::Color32 {
        egui::Color32::from_rgba_unmultiplied(self.r(), self.g(), self.b(), a)
    }
}

/// egui data-cache id under which the active [`Theme`] is published for
/// the current frame.
fn active_theme_id() -> egui::Id {
    egui::Id::new("lunco_theme.active")
}

/// Publish the active theme into the egui data cache for this frame.
///
/// egui paint callbacks (canvas layers, node/edge painters, overlays)
/// run *outside* the Bevy world, so they can't read `Res<Theme>`. The
/// app calls this **once per frame** (before any egui paint) and every
/// paint helper then reads it back via [`active`]. One theme, one
/// transport — no per-consumer projection structs.
pub fn store_active(ctx: &egui::Context, theme: &Theme) {
    ctx.data_mut(|d| d.insert_temp(active_theme_id(), Arc::new(theme.clone())));
}

/// Read the active theme published this frame, or the system theme
/// (tests, standalone demos, or a frame before the app pushed one).
pub fn active(ctx: &egui::Context) -> Arc<Theme> {
    ctx.data(|d| d.get_temp::<Arc<Theme>>(active_theme_id()))
        .unwrap_or_else(|| Arc::new(Theme::default()))
}

/// Diagram paint policy over the same active theme transport. An authored dark
/// card must not be inverted a second time when its presentation opts out.
pub fn diagram_icon_palette(ctx: &egui::Context) -> ModelicaIconPalette {
    let authored = ctx
        .data(|data| data.get_temp::<bool>(egui::Id::new("lunco_theme.diagram_authored_colors")))
        .unwrap_or(false);
    if authored {
        ModelicaIconPalette::identity()
    } else {
        active(ctx).modelica_icons.clone()
    }
}

/// Helper for fast, allocation-free keys
pub fn theme_key(domain: &str, token: &str) -> (u64, u64) {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    domain.hash(&mut hasher);
    let domain_id = hasher.finish();

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    token.hash(&mut hasher);
    let token_id = hasher.finish();

    (domain_id, token_id)
}

/// Catppuccin color palette represented in the active egui version.
#[derive(Clone, Debug)]
pub struct ColorPalette {
    pub rosewater: egui::Color32,
    pub flamingo: egui::Color32,
    pub pink: egui::Color32,
    pub mauve: egui::Color32,
    pub red: egui::Color32,
    pub maroon: egui::Color32,
    pub peach: egui::Color32,
    pub yellow: egui::Color32,
    pub green: egui::Color32,
    pub teal: egui::Color32,
    pub sky: egui::Color32,
    pub sapphire: egui::Color32,
    pub blue: egui::Color32,
    pub lavender: egui::Color32,
    pub text: egui::Color32,
    pub subtext1: egui::Color32,
    pub subtext0: egui::Color32,
    pub overlay2: egui::Color32,
    pub overlay1: egui::Color32,
    pub overlay0: egui::Color32,
    pub surface2: egui::Color32,
    pub surface1: egui::Color32,
    pub surface0: egui::Color32,
    pub base: egui::Color32,
    pub mantle: egui::Color32,
    pub crust: egui::Color32,
}

impl ColorPalette {
    fn from_tokens(t: &Tokens) -> Result<Self, ThemeStylesheetError> {
        let c = |name: &str| t.color(&format!("palette-{name}"));
        Ok(Self {
            rosewater: c("rosewater")?,
            flamingo: c("flamingo")?,
            pink: c("pink")?,
            mauve: c("mauve")?,
            red: c("red")?,
            maroon: c("maroon")?,
            peach: c("peach")?,
            yellow: c("yellow")?,
            green: c("green")?,
            teal: c("teal")?,
            sky: c("sky")?,
            sapphire: c("sapphire")?,
            blue: c("blue")?,
            lavender: c("lavender")?,
            text: c("text")?,
            subtext1: c("subtext1")?,
            subtext0: c("subtext0")?,
            overlay2: c("overlay2")?,
            overlay1: c("overlay1")?,
            overlay0: c("overlay0")?,
            surface2: c("surface2")?,
            surface1: c("surface1")?,
            surface0: c("surface0")?,
            base: c("base")?,
            mantle: c("mantle")?,
            crust: c("crust")?,
        })
    }
}

/// Semantic design tokens for functional UI styling.
#[derive(Clone, Debug)]
pub struct DesignTokens {
    /// Primary action/brand color.
    pub accent: egui::Color32,
    /// Color for successful states.
    pub success: egui::Color32,
    /// Color for warning/caution states.
    pub warning: egui::Color32,
    /// Color for error/critical states.
    pub error: egui::Color32,
    /// Subdued version of success (e.g. for backgrounds).
    pub success_subdued: egui::Color32,
    /// Subdued version of warning — the inactive-track counterpart of
    /// [`Self::warning`], for gauge bands and other "this zone exists but is not
    /// the live reading" fills.
    pub warning_subdued: egui::Color32,
    /// Subdued version of error. See [`Self::warning_subdued`].
    pub error_subdued: egui::Color32,
    /// Primary text color.
    pub text: egui::Color32,
    /// Subdued/secondary text.
    pub text_subdued: egui::Color32,
    /// Card / button background. Reads as raised above the panel fill.
    pub surface_raised: egui::Color32,
    /// Inset background (text inputs, code editor gutter). Reads as sunken
    /// below the panel fill.
    pub surface_sunken: egui::Color32,
    /// Border for raised tiles, visible against the panel and the raised surface.
    pub surface_raised_border: egui::Color32,
    /// Full-viewport dimming wash behind a modal or help overlay. A
    /// semi-transparent black: a scrim darkens what is behind it.
    pub scrim: egui::Color32,
    /// Background for a translucent surface drawn OVER the 3D viewport
    /// (workbench panel, input overlay, guidance card, telemetry readout).
    ///
    /// Distinct from [`Self::surface_raised`], which is opaque and sits on a
    /// panel: this is translucent so the scene stays partly legible through it,
    /// and it must therefore stay dark enough to carry [`Self::text`] over
    /// arbitrary scene content — including a blown-out lunar surface.
    pub overlay_backdrop: egui::Color32,
    /// Error-tinted backdrop for a blocking HUD alert.
    pub alert_backdrop: egui::Color32,
    /// Border/keyline for a floating HUD panel. Pairs with
    /// [`Self::overlay_backdrop`].
    pub overlay_border: egui::Color32,
    /// Foreground for a control that exists but is not currently active — an
    /// unpressed key in the input overlay, a disabled button's label.
    ///
    /// Not [`Self::text_subdued`], which is for secondary *content*. This is a
    /// live control in its off state: the affordance must stay visible while
    /// losing decisively to the active one.
    pub inactive: egui::Color32,
    /// Fill for a node card on a graph canvas.
    pub node_card: egui::Color32,
    /// Fill for a node card whose subject is a physics body — the warm
    /// counterpart of [`Self::node_card`], so "this is simulated" survives the
    /// zoom levels at which the type label is hidden.
    pub node_card_body: egui::Color32,
    /// Fill for a selected node card.
    pub node_card_selected: egui::Color32,
    /// Keyline around a node card, and the fallback for a port whose kind is
    /// neither input nor output.
    pub node_border: egui::Color32,
    /// Keyline for the selected node, and the wire colour for the selected
    /// edge — one colour so selection reads identically on both.
    pub node_border_selected: egui::Color32,
    /// Input port dot on a node card.
    pub port_input: egui::Color32,
    /// Output port dot. Must differ from [`Self::port_input`] in hue, not just
    /// lightness: direction is the only thing a dot conveys.
    pub port_output: egui::Color32,
    /// Hairline around a port dot, separating it from the card fill beneath.
    pub port_outline: egui::Color32,
    /// Fill behind selected or highlighted content.
    pub selection_fill: egui::Color32,
}

impl DesignTokens {
    fn from_tokens(t: &Tokens) -> Result<Self, ThemeStylesheetError> {
        Ok(Self {
            accent: t.color("accent")?,
            success: t.color("success")?,
            warning: t.color("warning")?,
            error: t.color("error")?,
            success_subdued: t.color("success-subdued")?,
            warning_subdued: t.color("warning-subdued")?,
            error_subdued: t.color("error-subdued")?,
            text: t.color("text")?,
            text_subdued: t.color("text-subdued")?,
            surface_raised: t.color("surface-raised")?,
            surface_sunken: t.color("surface-sunken")?,
            surface_raised_border: t.color("surface-raised-border")?,
            scrim: t.color("scrim")?,
            overlay_backdrop: t.color("overlay-backdrop")?,
            alert_backdrop: t.color("alert-backdrop")?,
            overlay_border: t.color("overlay-border")?,
            inactive: t.color("inactive")?,
            node_card: t.color("node-card")?,
            node_card_body: t.color("node-card-body")?,
            node_card_selected: t.color("node-card-selected")?,
            node_border: t.color("node-border")?,
            node_border_selected: t.color("node-border-selected")?,
            port_input: t.color("port-input")?,
            port_output: t.color("port-output")?,
            port_outline: t.color("port-outline")?,
            selection_fill: t.color("selection-fill")?,
        })
    }
}

/// Semantic colours for any typed-block-diagram editor — wires by
/// connector domain (electrical, mechanical, signal, …) and class /
/// component badges by kind (model, block, package, …).
///
/// Theme authors set these in theme stylesheets. Domain
/// crates (Modelica, SysML, electrical CAD) read them as plain
/// fields — no string lookups, no per-call defaults — so the palette
/// → intent mapping lives in **one** place: the system stylesheet.
#[derive(Clone, Debug)]
pub struct SchematicTokens {
    // Wire colours
    pub wire_electrical: egui::Color32,
    pub wire_mechanical: egui::Color32,
    pub wire_thermal: egui::Color32,
    pub wire_fluid: egui::Color32,
    pub wire_signal: egui::Color32,
    pub wire_boolean: egui::Color32,
    pub wire_integer: egui::Color32,
    pub wire_multibody: egui::Color32,
    pub wire_unknown: egui::Color32,

    // Class/component-kind badge backgrounds
    pub class_model_badge: egui::Color32,
    pub class_block_badge: egui::Color32,
    pub class_class_badge: egui::Color32,
    pub class_connector_badge: egui::Color32,
    pub class_record_badge: egui::Color32,
    pub class_type_badge: egui::Color32,
    pub class_package_badge: egui::Color32,
    pub class_function_badge: egui::Color32,
    pub class_operator_badge: egui::Color32,
    pub class_badge_fg: egui::Color32,

    // Typography outside of egui's `visuals.*` chain
    pub text_muted: egui::Color32,
    pub text_heading: egui::Color32,

    // ── Canvas-specific backgrounds ───────────────────────────────
    //
    // Tuned to sit well with Modelica-style blue-heavy icons: cool
    // blues on the canvas background fight (source library Blocks use strong
    // blue outlines and blue fills, which blend into a bluish
    // backdrop). These tokens give the schematic editor a slightly
    // **warm neutral** canvas that makes blue icons read cleanly
    // without darkening the rest of the app chrome.
    /// Card background underneath each component on the canvas.
    /// Slightly warmer / more neutral than `colors.surface0` so
    /// Modelica blue icon strokes and fills stay contrasty.
    pub canvas_card: egui::Color32,
    /// The diagram's "paper" — the area the grid dots sit on.
    /// It sits just off the panel chrome, so source library components look like they're on a drafting
    /// sheet rather than a UI surface.
    pub canvas_paper: egui::Color32,
}

/// Plot / timeseries tokens — the colours every signal-plotting surface draws with.
///
/// [`series`](Self::series) is an **ordered** palette: a signal picks its colour by a
/// stable hash of its path into this list, so the same signal is the same colour on the
/// Graphs panel, in a canvas plot node, and in a `VizPanel` — and stays that colour
/// across sessions.
///
/// It used to be a 12-entry Tab10 palette hardcoded inside `lunco-viz`, which meant plot
/// colours ignored the active theme. The `--plot-series-<n>` tokens put plot colour
/// where every other colour in the app lives.
///
/// **Only ever APPEND to this list.** The index is a hash modulo its length, so changing
/// the length re-colours every existing saved layout.
#[derive(Clone, Debug)]
pub struct PlotTokens {
    /// Ordered series colours, indexed by a stable hash of the signal path.
    pub series: Vec<egui::Color32>,
    /// Colour for a signal whose value is out of range / non-finite, and for the
    /// "no data" placeholder.
    pub series_invalid: egui::Color32,
}

impl PlotTokens {
    /// Number of `--plot-series-<n>` tokens. The series index is a hash modulo
    /// this count, so changing it re-colours every saved layout.
    const SERIES: usize = 12;

    fn from_tokens(t: &Tokens) -> Result<Self, ThemeStylesheetError> {
        Ok(Self {
            series: (1..=Self::SERIES)
                .map(|index| t.color(&format!("plot-series-{index}")))
                .collect::<Result<_, _>>()?,
            series_invalid: t.color("plot-series-invalid")?,
        })
    }
    /// Deterministic colour for a signal path. Same path ⇒ same colour, on every plot
    /// surface and across sessions.
    ///
    /// FNV-1a, so it does not depend on `HashMap`'s randomised hasher (which would give a
    /// different colour every run — the bug this function's fixed hash exists to avoid).
    pub fn color_for_path(&self, path: &str) -> egui::Color32 {
        if self.series.is_empty() {
            return self.series_invalid;
        }
        let mut h: u32 = 0x811c_9dc5;
        for b in path.as_bytes() {
            h ^= *b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        self.series[(h as usize) % self.series.len()]
    }
}

impl SchematicTokens {
    fn from_tokens(t: &Tokens) -> Result<Self, ThemeStylesheetError> {
        Ok(Self {
            wire_electrical: t.color("wire-electrical")?,
            wire_mechanical: t.color("wire-mechanical")?,
            wire_thermal: t.color("wire-thermal")?,
            wire_fluid: t.color("wire-fluid")?,
            wire_signal: t.color("wire-signal")?,
            wire_boolean: t.color("wire-boolean")?,
            wire_integer: t.color("wire-integer")?,
            wire_multibody: t.color("wire-multibody")?,
            wire_unknown: t.color("wire-unknown")?,
            class_model_badge: t.color("class-model-badge")?,
            class_block_badge: t.color("class-block-badge")?,
            class_class_badge: t.color("class-class-badge")?,
            class_connector_badge: t.color("class-connector-badge")?,
            class_record_badge: t.color("class-record-badge")?,
            class_type_badge: t.color("class-type-badge")?,
            class_package_badge: t.color("class-package-badge")?,
            class_function_badge: t.color("class-function-badge")?,
            class_operator_badge: t.color("class-operator-badge")?,
            class_badge_fg: t.color("class-badge-fg")?,
            text_muted: t.color("schematic-text-muted")?,
            text_heading: t.color("schematic-text-heading")?,
            canvas_card: t.color("canvas-card")?,
            canvas_paper: t.color("canvas-paper")?,
        })
    }
}

/// Semantic colours for the edit-journal / history log — one per
/// edit-category intent (add / remove / modify / wire / …). The journal panel
/// (and any CLI / API surface that colours rows) reads these as plain fields,
/// mapping its `EntryCategory` onto them; the palette → intent mapping lives
/// in the system stylesheet, like [`SchematicTokens`]. Kept domain-free
/// (no `lunco-twin-journal` dependency) so the theme crate stays standalone.
#[derive(Clone, Debug)]
pub struct JournalTokens {
    /// Additive ops (AddComponent, AddPrim, AddClass, …).
    pub add: egui::Color32,
    /// Destructive ops (Remove*, delete).
    pub remove: egui::Color32,
    /// In-place edits (Set*, Reverse*, parameter/placement changes).
    pub modify: egui::Color32,
    /// Connection added.
    pub wire: egui::Color32,
    /// Connection removed.
    pub unwire: egui::Color32,
    /// Text / source replacement edits.
    pub text: egui::Color32,
    /// Source snapshots / version baselines.
    pub snapshot: egui::Color32,
    /// Lifecycle events (open / save / close).
    pub lifecycle: egui::Color32,
    /// Anything else / unknown variant.
    pub other: egui::Color32,
}

impl JournalTokens {
    fn from_tokens(t: &Tokens) -> Result<Self, ThemeStylesheetError> {
        Ok(Self {
            add: t.color("journal-add")?,
            remove: t.color("journal-remove")?,
            modify: t.color("journal-modify")?,
            wire: t.color("journal-wire")?,
            unwire: t.color("journal-unwire")?,
            text: t.color("journal-text")?,
            snapshot: t.color("journal-snapshot")?,
            lifecycle: t.color("journal-lifecycle")?,
            other: t.color("journal-other")?,
        })
    }
}

/// Core design tokens — color, typography, spacing, and rounding.
#[derive(Resource, Clone, Debug)]
pub struct Theme {
    /// The raw color palette.
    pub colors: ColorPalette,
    /// The functional design tokens (Semantic).
    pub tokens: DesignTokens,
    /// Schematic-editor tokens (wire colours, class-kind badges,
    /// typography). Shared by every block-diagram-style editor in
    /// the workspace.
    pub schematic: SchematicTokens,
    /// Edit-journal / history-log row colours, keyed by edit category.
    pub journal: JournalTokens,
    /// Plot / timeseries colours. The signal-series palette lives here rather than
    /// hardcoded in `lunco-viz`, so plots follow the active theme like everything else.
    pub plot: PlotTokens,
    /// Semantic egui font roles shared by every application UI surface.
    pub typography: TypographyScale,
    /// Anchor + invert rules for re-coloring authored Modelica icon
    /// primitives so source library (designed for paper-white backgrounds) reads
    /// well under the active theme.
    pub modelica_icons: ModelicaIconPalette,
    /// Window, panel and widget colors behind [`Self::to_visuals`].
    widgets: WidgetColors,
    pub spacing: SpacingScale,
    pub rounding: RoundingScale,
    /// Generic registry for domain-specific theme overrides.
    pub overrides: HashMap<(u64, u64), egui::Color32>,
    /// Monotonic revision for consumers that cache derived egui state.
    revision: u64,
}

/// Color-mapping rules for Modelica icon primitives.
///
/// source library was authored against a paper-white canvas with black outlines
/// and saturated accents. Rendered untouched on a dark background, the
/// black outlines vanish into the bg and the bright primary blue/red
/// scream against the muted UI palette.
///
/// This palette runs every authored source library `Color` through:
///   1. **Anchor table** — canonical source library colors (pure black, pure
///      white, primary RGB, the gray ramp) get an explicit theme-
///      tuned remap. Match is RGB distance ≤ `anchor_eps`.
///   2. **Luminance invert (HSL)** — anything else flips its lightness
///      while keeping hue + saturation, then clamps to
///      `[invert_l_min, invert_l_max]` so user-authored colors stay
///      readable without losing identity.
///
/// A stylesheet declares `--modelica-icon-remap: none` where authored colors
/// already read well.
#[derive(Clone, Debug)]
pub struct ModelicaIconPalette {
    pub enabled: bool,
    /// `(library_rgb, target)` pairs. First match wins.
    pub anchors: Vec<(egui::Color32, egui::Color32)>,
    /// L1 RGB distance under which an authored color counts as the
    /// anchor. 8 catches `{0,0,255}` ↔ `{0,0,254}` style near-misses
    /// without colliding distinct hues.
    pub anchor_eps: u8,
    pub invert_l_min: f32,
    pub invert_l_max: f32,
}

impl ModelicaIconPalette {
    /// Identity palette — every color passes through unchanged.
    pub fn identity() -> Self {
        Self {
            enabled: false,
            anchors: Vec::new(),
            anchor_eps: 0,
            invert_l_min: 0.0,
            invert_l_max: 1.0,
        }
    }

    /// Read `--modelica-icon-remap` and, for `invert`, the anchor targets and
    /// lightness bounds.
    fn from_tokens(t: &Tokens) -> Result<Self, ThemeStylesheetError> {
        let remap = match t.keyword("modelica-icon-remap")? {
            "none" => false,
            "invert" => true,
            other => {
                return Err(ThemeStylesheetError(format!(
                    "token `--modelica-icon-remap` is `{other}`; use `invert` or `none`"
                )));
            }
        };
        // The anchor and bound tokens are validated under either keyword.
        let invert_l_min = t.number("modelica-invert-min")?;
        let invert_l_max = t.number("modelica-invert-max")?;
        if !(0.0 <= invert_l_min && invert_l_min <= invert_l_max && invert_l_max <= 1.0) {
            return Err(ThemeStylesheetError(
                "the Modelica invert bounds must satisfy 0 <= min <= max <= 1".into(),
            ));
        }
        // The canonical library colors, matched within `anchor_eps`.
        let anchors = [
            ([0, 0, 0], "modelica-black"),
            ([255, 255, 255], "modelica-white"),
            ([0, 0, 255], "modelica-blue"),
            ([255, 0, 0], "modelica-red"),
            ([191, 0, 0], "modelica-dark-red"),
            ([0, 255, 0], "modelica-green"),
            ([0, 128, 0], "modelica-dark-green"),
            ([192, 192, 192], "modelica-light-gray"),
            ([128, 128, 128], "modelica-gray"),
            ([64, 64, 64], "modelica-dark-gray"),
            ([95, 95, 95], "modelica-mid-gray"),
            ([224, 224, 224], "modelica-pale-gray"),
        ]
        .into_iter()
        .map(|([r, g, b], name)| Ok((egui::Color32::from_rgb(r, g, b), t.color(name)?)))
        .collect::<Result<_, ThemeStylesheetError>>()?;
        if !remap {
            return Ok(Self::identity());
        }
        Ok(Self {
            enabled: true,
            anchors,
            anchor_eps: 8,
            invert_l_min,
            invert_l_max,
        })
    }

    /// Apply remap rules to `(r, g, b, a)`. Alpha preserved.
    pub fn remap_rgba(&self, r: u8, g: u8, b: u8, a: u8) -> (u8, u8, u8, u8) {
        if !self.enabled {
            return (r, g, b, a);
        }
        // Anchor pass — first within-eps match wins.
        let eps = self.anchor_eps as i32;
        for (src, dst) in &self.anchors {
            let dr = (src.r() as i32 - r as i32).abs();
            let dg = (src.g() as i32 - g as i32).abs();
            let db = (src.b() as i32 - b as i32).abs();
            if dr.max(dg).max(db) <= eps {
                return (dst.r(), dst.g(), dst.b(), a);
            }
        }
        // Luminance-invert in HSL, clamp to [min,max].
        let (h, s, l) = rgb_to_hsl(r, g, b);
        let mut l_inv = 1.0 - l;
        l_inv = l_inv.clamp(self.invert_l_min, self.invert_l_max);
        let (rr, gg, bb) = hsl_to_rgb(h, s, l_inv);
        (rr, gg, bb, a)
    }

    /// Convenience for `egui::Color32` callers.
    pub fn remap(&self, c: egui::Color32) -> egui::Color32 {
        let (r, g, b, a) = self.remap_rgba(c.r(), c.g(), c.b(), c.a());
        egui::Color32::from_rgba_unmultiplied(r, g, b, a)
    }
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    if (max - min).abs() < f32::EPSILON {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == rf {
        ((gf - bf) / d) + if gf < bf { 6.0 } else { 0.0 }
    } else if max == gf {
        ((bf - rf) / d) + 2.0
    } else {
        ((rf - gf) / d) + 4.0
    } / 6.0;
    (h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    if s.abs() < f32::EPSILON {
        let v = (l * 255.0).round() as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let r = hue_to_rgb(p, q, h + 1.0 / 3.0);
    let g = hue_to_rgb(p, q, h);
    let b = hue_to_rgb(p, q, h - 1.0 / 3.0);
    (
        (r * 255.0).round().clamp(0.0, 255.0) as u8,
        (g * 255.0).round().clamp(0.0, 255.0) as u8,
        (b * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

fn hue_to_rgb(p: f32, q: f32, mut t: f32) -> f32 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        return p + (q - p) * 6.0 * t;
    }
    if t < 1.0 / 2.0 {
        return q;
    }
    if t < 2.0 / 3.0 {
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
    }
    p
}

#[derive(Clone, Debug, Reflect)]
pub struct SpacingScale {
    pub window_padding: f32,
    pub item_spacing: f32,
    pub button_padding: Vec2,
    /// Height of the merged workbench title bar. Every title-bar control is
    /// laid out inside this same full-height row so text and painted icons
    /// share one vertical centre.
    pub titlebar_height: f32,
    /// Interactive size of the icon-only controls in the merged title bar.
    pub titlebar_control_size: Vec2,
}

impl SpacingScale {
    fn from_tokens(t: &Tokens) -> Result<Self, ThemeStylesheetError> {
        Ok(Self {
            window_padding: t.length("space-panel")?,
            item_spacing: t.length("space-item")?,
            button_padding: Vec2::new(t.length("button-padding-x")?, t.length("button-padding-y")?),
            titlebar_height: t.length("titlebar-height")?,
            titlebar_control_size: Vec2::new(
                t.length("titlebar-control-width")?,
                t.length("titlebar-control-height")?,
            ),
        })
    }
}

#[derive(Clone, Debug, Reflect)]
pub struct RoundingScale {
    pub window: f32,
    pub button: f32,
    pub panel: f32,
}

/// Semantic text roles used throughout LunCoSim's egui interfaces.
///
/// Sizes are egui logical points. Egui applies the operating-system scale
/// factor separately, so these values remain consistent across display DPI.
#[derive(Clone, Debug, PartialEq)]
pub struct TypographyScale {
    pub display: f32,
    pub title: f32,
    pub section: f32,
    pub body: f32,
    pub button: f32,
    pub label: f32,
    pub tree: f32,
    pub caption: f32,
    pub dense_data: f32,
    pub dense_code: f32,
    pub code: f32,
}

impl TypographyScale {
    fn from_tokens(t: &Tokens) -> Result<Self, ThemeStylesheetError> {
        let size = |role: &str| match t.length(&format!("font-{role}")) {
            Ok(0.0) => Err(ThemeStylesheetError(format!(
                "token `--font-{role}` must be larger than 0px"
            ))),
            size => size,
        };
        Ok(Self {
            display: size("display")?,
            title: size("title")?,
            section: size("section")?,
            body: size("body")?,
            button: size("button")?,
            label: size("label")?,
            tree: size("tree")?,
            caption: size("caption")?,
            dense_data: size("dense")?,
            dense_code: size("dense-code")?,
            code: size("code")?,
        })
    }
}

/// Application UI stacking, top to bottom:
///
/// 1. menus and 2. popups use egui's `Foreground` order;
/// 3. UI — floating windows, dialogs, guided cards, notices — uses [`UI_ORDER`];
/// 4. the general HUD (clocks, toasts, global notices) and
/// 5. the specific HUD (scene- or vehicle-specific readouts) share
///    egui's `Background` order above the docked panels and are stacked by
///    [`stack_hud_layers`]. Authored runtime HUI is painted before the egui
///    pass and therefore stays below every egui tier.
///
/// HUD areas belong inside the viewport rectangle; docked panels share the
/// `Background` order and are not above a HUD that overlaps them.
pub const UI_ORDER: egui::Order = egui::Order::Middle;

/// The two HUD tiers below every menu, popup and UI surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudTier {
    /// Global readouts such as the sky clock, toasts and render notices.
    General,
    /// Readouts owned by one scene or vehicle.
    Specific,
}

impl HudTier {
    /// egui order shared by both HUD tiers.
    pub const ORDER: egui::Order = egui::Order::Background;

    /// Register `id` as this tier's layer for the current frame and return it.
    pub fn layer(self, ctx: &egui::Context, id: egui::Id) -> egui::LayerId {
        let layer = egui::LayerId::new(Self::ORDER, id);
        ctx.data_mut(|data| {
            let layers = data.get_temp_mut_or_default::<HudLayers>(hud_layers_id());
            let tier = match self {
                Self::General => &mut layers.general,
                Self::Specific => &mut layers.specific,
            };
            if !tier.contains(&layer) {
                tier.push(layer);
            }
        });
        layer
    }

    /// An `Area` drawn in this tier.
    pub fn area(self, ctx: &egui::Context, id: egui::Id) -> egui::Area {
        egui::Area::new(self.layer(ctx, id).id).order(Self::ORDER)
    }
}

#[derive(Clone, Default)]
struct HudLayers {
    general: Vec<egui::LayerId>,
    specific: Vec<egui::LayerId>,
}

fn hud_layers_id() -> egui::Id {
    egui::Id::new("lunco_theme_hud_layers")
}

/// Raise the HUD layers registered since the previous call above the docked
/// panels and place every general-HUD layer directly above the top-most
/// specific-HUD layer, so the general tier is drawn and hit-tested above it.
/// egui applies `move_to_top` as a stable sort, so the tier boundary uses its
/// sublayer mechanism. Call once per egui pass after the application overlays.
pub fn stack_hud_layers(ctx: &egui::Context) {
    let layers = ctx.data_mut(|data| data.remove_temp::<HudLayers>(hud_layers_id()));
    let Some(HudLayers { general, specific }) = layers else {
        return;
    };
    for layer in specific.iter().chain(&general) {
        ctx.move_to_top(*layer);
    }
    let top_specific = ctx.memory(|memory| {
        let order: Vec<_> = memory.layer_ids().collect();
        specific
            .iter()
            .copied()
            .max_by_key(|layer| order.iter().position(|candidate| candidate == layer))
    });
    if let Some(parent) = top_specific {
        for layer in general {
            ctx.set_sublayer(parent, layer);
        }
    }
}

/// A stable egui text-style key for a semantic typography role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypographyRole {
    Display,
    Title,
    Section,
    Body,
    Button,
    Label,
    Tree,
    Caption,
    DenseData,
    DenseCode,
    Code,
}

impl TypographyRole {
    /// Resolve this role through an egui style configured by [`TypographyScale`].
    pub fn text_style(self) -> egui::TextStyle {
        match self {
            Self::Display => egui::TextStyle::Name("lunco.display".into()),
            Self::Title => egui::TextStyle::Name("lunco.title".into()),
            Self::Section => egui::TextStyle::Heading,
            Self::Body => egui::TextStyle::Body,
            Self::Button => egui::TextStyle::Button,
            Self::Label => egui::TextStyle::Name("lunco.label".into()),
            Self::Tree => egui::TextStyle::Name("lunco.tree".into()),
            Self::Caption => egui::TextStyle::Small,
            Self::DenseData => egui::TextStyle::Name("lunco.dense_data".into()),
            Self::DenseCode => egui::TextStyle::Name("lunco.dense_code".into()),
            Self::Code => egui::TextStyle::Monospace,
        }
    }

    /// Resolve this role's font from the active egui style.
    pub fn font_id(self, style: &egui::Style) -> egui::FontId {
        self.text_style().resolve(style)
    }
}

impl TypographyScale {
    /// Apply role sizes to an egui style while retaining egui's named-style
    /// resolution for widgets and text layout.
    pub fn apply_to_style(&self, style: &mut egui::Style) {
        use egui::{FontId, TextStyle};

        style.text_styles.insert(
            TextStyle::Name("lunco.display".into()),
            FontId::proportional(self.display),
        );
        style.text_styles.insert(
            TextStyle::Name("lunco.title".into()),
            FontId::proportional(self.title),
        );
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::proportional(self.section));
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(self.body));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(self.button));
        style.text_styles.insert(
            TextStyle::Name("lunco.label".into()),
            FontId::proportional(self.label),
        );
        style.text_styles.insert(
            TextStyle::Name("lunco.tree".into()),
            FontId::proportional(self.tree),
        );
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(self.caption));
        style.text_styles.insert(
            TextStyle::Name("lunco.dense_data".into()),
            FontId::proportional(self.dense_data),
        );
        style.text_styles.insert(
            TextStyle::Name("lunco.dense_code".into()),
            FontId::monospace(self.dense_code),
        );
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(self.code));
    }
}

impl RoundingScale {
    fn from_tokens(t: &Tokens) -> Result<Self, ThemeStylesheetError> {
        Ok(Self {
            window: t.length("radius-window")?,
            button: t.length("radius-button")?,
            panel: t.length("radius-panel")?,
        })
    }
}

/// Window, panel and widget colors.
#[derive(Clone, Debug)]
struct WidgetColors {
    window_fill: egui::Color32,
    panel_fill: egui::Color32,
    extreme_background: egui::Color32,
    widget_text: egui::Color32,
    widget_text_inactive: egui::Color32,
    widget_text_hovered: egui::Color32,
    widget_text_active: egui::Color32,
    widget_hovered_fill: egui::Color32,
    widget_active_fill: egui::Color32,
    widget_border: egui::Color32,
    selection_stroke: egui::Color32,
}

impl WidgetColors {
    fn from_tokens(t: &Tokens) -> Result<Self, ThemeStylesheetError> {
        Ok(Self {
            window_fill: t.color("window-fill")?,
            panel_fill: t.color("panel-fill")?,
            extreme_background: t.color("extreme-background")?,
            widget_text: t.color("widget-text")?,
            widget_text_inactive: t.color("widget-text-inactive")?,
            widget_text_hovered: t.color("widget-text-hovered")?,
            widget_text_active: t.color("widget-text-active")?,
            widget_hovered_fill: t.color("widget-hovered-fill")?,
            widget_active_fill: t.color("widget-active-fill")?,
            widget_border: t.color("widget-border")?,
            selection_stroke: t.color("selection-stroke")?,
        })
    }
}

impl Default for Theme {
    /// The bundled system stylesheet on its own.
    fn default() -> Self {
        static SYSTEM: LazyLock<Theme> = LazyLock::new(|| {
            Theme::from_stylesheets(&[SYSTEM_STYLESHEET])
                .expect("the bundled system stylesheet declares every token")
                .0
        });
        SYSTEM.clone()
    }
}

impl Theme {
    /// Build a theme from stylesheets cascaded in order, returning the declared
    /// tokens that nothing read.
    pub fn from_stylesheets(sheets: &[&str]) -> Result<(Self, Vec<String>), ThemeStylesheetError> {
        let t = Tokens::cascade(sheets)?;
        let theme = Self {
            colors: ColorPalette::from_tokens(&t)?,
            tokens: DesignTokens::from_tokens(&t)?,
            schematic: SchematicTokens::from_tokens(&t)?,
            journal: JournalTokens::from_tokens(&t)?,
            plot: PlotTokens::from_tokens(&t)?,
            typography: TypographyScale::from_tokens(&t)?,
            modelica_icons: ModelicaIconPalette::from_tokens(&t)?,
            widgets: WidgetColors::from_tokens(&t)?,
            spacing: SpacingScale::from_tokens(&t)?,
            rounding: RoundingScale::from_tokens(&t)?,
            overrides: HashMap::new(),
            revision: 1,
        };
        Ok((theme, t.unread()))
    }

    /// Resolve a theme token.
    pub fn get_token(&self, domain: &str, token: &str, default: egui::Color32) -> egui::Color32 {
        self.overrides
            .get(&theme_key(domain, token))
            .copied()
            .unwrap_or(default)
    }

    /// Register a theme override.
    pub fn register_override(&mut self, domain: &str, token: &str, color: egui::Color32) {
        if self.overrides.insert(theme_key(domain, token), color) != Some(color) {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Revision of the active theme and all derived token overrides.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Take the stylesheet values of `source`, keeping registered overrides.
    pub fn adopt(&mut self, source: Theme) {
        let overrides = std::mem::take(&mut self.overrides);
        let revision = self.revision.wrapping_add(1);
        *self = Theme {
            overrides,
            revision,
            ..source
        };
    }

    /// Map theme tokens to egui::Visuals.
    pub fn to_visuals(&self) -> egui::Visuals {
        let w = &self.widgets;
        // egui's own light/dark defaults (shadows, code highlighting) follow
        // the panel background the stylesheets chose.
        let mut visuals = if egui::Rgba::from(w.panel_fill).intensity() < 0.5 {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };

        visuals.window_fill = w.window_fill;
        visuals.panel_fill = w.panel_fill;
        visuals.extreme_bg_color = w.extreme_background;

        visuals.override_text_color = Some(self.tokens.text);
        visuals.widgets.noninteractive.fg_stroke.color = w.widget_text;
        visuals.widgets.inactive.fg_stroke.color = w.widget_text_inactive;
        visuals.widgets.hovered.fg_stroke.color = w.widget_text_hovered;
        visuals.widgets.active.fg_stroke.color = w.widget_text_active;

        let raised = self.tokens.surface_raised;
        visuals.widgets.inactive.bg_fill = raised;
        visuals.widgets.inactive.weak_bg_fill = raised;
        visuals.widgets.hovered.bg_fill = w.widget_hovered_fill;
        visuals.widgets.active.bg_fill = w.widget_active_fill;

        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, w.widget_border);
        visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, w.widget_border);

        visuals.selection.bg_fill = self.tokens.selection_fill;
        visuals.selection.stroke = egui::Stroke::new(1.0, w.selection_stroke);

        visuals
    }
}

pub mod fonts;

/// Plugin to register theme resources.
///
/// Also installs the bundled DejaVu Sans fallback on the egui context once
/// the context is live. Modelica icons use math / Greek / arrow glyphs that
/// egui's default font does not cover, so DejaVu is appended in the
/// `Proportional` / `Monospace` font families.
pub mod presentation;
pub use presentation::{DiagramPresentationSettings, diagram_hover_values};

pub struct ThemePlugin;

/// Ordering boundary for applying `Theme.typography` to egui styles.
///
/// Application UI systems that render outside the workbench should run after
/// this set so their first frame and theme-change frame use the active roles.
#[derive(bevy::ecs::schedule::SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThemeApplySet;

impl Plugin for ThemePlugin {
    fn build(&self, app: &mut App) {
        lunco_settings::ensure_download_settings(app);
        use lunco_settings::AppSettingsExt;
        app.register_settings_section::<DiagramPresentationSettings>();
        app.register_type::<DiagramPresentationSettings>();
        app.init_resource::<Theme>()
            .init_resource::<fonts::FontsInstalled>()
            // Theme and fonts are context state, not pass content: apply them
            // to every egui context before any pass of the frame runs, so a
            // demand-driven pass and the per-frame scene overlay agree.
            .configure_sets(
                PostUpdate,
                ThemeApplySet.before(bevy_egui::EguiPostUpdateSet::EndPass),
            )
            .add_systems(
                PostUpdate,
                (publish_active_theme, install_fallback_fonts_once).in_set(ThemeApplySet),
            );
    }
}

/// Publish `Res<Theme>` into the egui data cache every frame — the missing half of
/// [`store_active`]'s contract ("the app calls this once per frame").
///
/// Nothing did. The only `store_active` caller was the Modelica canvas, which fills the
/// cache inside its own render for its own subtree, so [`active`] silently returned its
/// system-theme fallback for every other caller — system-theme text on another theme's
/// panels, with no error. Publishing it here makes the transport true app-wide, which is
/// what World-less paint callbacks (canvas layers, node/edge painters, overlays) depend
/// on: they hold only a `Ui`/`Painter` and cannot read `Res<Theme>`.
///
/// Ordering inside the pass does not matter. egui's `insert_temp` store persists across
/// frames, so a reader scheduled before this system sees the PREVIOUS frame's theme —
/// identical unless the theme changed that very frame. Only the first frame of the app
/// can fall back to the default.
///
/// Change-driven: the clone only happens when `Theme` actually changes (or on the first
/// frames, until the context exists).
fn publish_active_theme(
    mut contexts: Query<&mut bevy_egui::EguiContext>,
    theme: Res<Theme>,
    diagrams: Res<DiagramPresentationSettings>,
) {
    for mut context in &mut contexts {
        let ctx = context.get_mut();
        // `is_changed()` covers insertion, so the first successful frame always
        // publishes. The `get_temp` check publishes into a context created
        // later and re-publishes if egui evicted the entry.
        let present = ctx.data(|d| d.get_temp::<Arc<Theme>>(active_theme_id()).is_some());
        let mut published = false;
        if theme.is_changed() || !present {
            store_active(ctx, &theme);
            ctx.all_styles_mut(|style| theme.typography.apply_to_style(style));
            published = true;
        }
        let key = egui::Id::new("lunco_theme.diagram_authored_colors");
        if diagrams.is_changed() || ctx.data(|data| data.get_temp::<bool>(key)).is_none() {
            ctx.data_mut(|data| data.insert_temp(key, diagrams.use_authored_colors));
            published = true;
        }
        let hover_key = egui::Id::new("lunco_theme.diagram_hover_values");
        if diagrams.is_changed() || ctx.data(|data| data.get_temp::<bool>(hover_key)).is_none() {
            ctx.data_mut(|data| data.insert_temp(hover_key, diagrams.show_hover_values));
            published = true;
        }
        if published {
            // Presentation changed outside any pass; show it on the next one.
            ctx.request_repaint();
        }
    }
}

/// Install the DejaVu fallback into every egui context once the font bytes are
/// available. Lives in a frame schedule (not `on_startup`) because egui
/// contexts are created with their cameras, and a context created later (for
/// example the scene overlay) must receive the same glyph coverage.
///
/// `set_fonts` outside a pass is applied by egui at the start of that
/// context's next pass. While a cold-start download is pending, egui keeps its
/// default font and installs this fallback when the asset arrives.
fn install_fallback_fonts_once(
    mut contexts: Query<&mut bevy_egui::EguiContext>,
    mut loaded: ResMut<fonts::FontsInstalled>,
    mut initial_attempted: Local<bool>,
    mut font_load: Local<Option<std::sync::mpsc::Receiver<Vec<u8>>>>,
    settings: Res<lunco_settings::DownloadSettings>,
    registry: Option<Res<lunco_assets_datasets::DatasetRegistry>>,
) {
    if loaded.0.is_none() {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = &registry;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(registry) = registry {
                if !registry.is_scope_scanned(&lunco_assets_datasets::DatasetScope::Engine)
                    || !registry
                        .state(lunco_assets_runtime::font::DEJAVU_ASSET_ID)
                        .is_some_and(lunco_assets_datasets::DatasetState::is_installed)
                {
                    return;
                }
            }
        }
        if !*initial_attempted {
            *initial_attempted = true;
            bevy::log::info!("[lunco-theme] loading fallback fonts (Greek/math/arrow coverage)…");
            *font_load = Some(lunco_assets_runtime::font::load_dejavu_sans_bytes(
                &settings,
            ));
        }
        let Some(receiver) = font_load.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(bytes) => {
                loaded.0 = Some(Arc::new(bytes));
                *font_load = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                bevy::log::warn!("[lunco-theme] fallback font loader ended without font bytes");
                *font_load = None;
                return;
            }
        }
    }
    let Some(bytes) = loaded.0.as_ref() else {
        return;
    };
    for mut context in &mut contexts {
        let ctx = context.get_mut();
        let marker = fonts::installed_marker();
        if ctx.data(|data| data.get_temp::<bool>(marker)).is_some() {
            continue;
        }
        fonts::install_fallback_fonts_with_bytes(ctx, bytes.as_ref().clone());
        ctx.data_mut(|data| data.insert_temp(marker, true));
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_tiers_stack_below_ui_and_menus() {
        assert!(UI_ORDER < egui::Order::Foreground);
        assert!(HudTier::ORDER < UI_ORDER);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = &ui.ctx().clone();
            let general = HudTier::General.area(ctx, egui::Id::new("general"));
            let specific = HudTier::Specific.area(ctx, egui::Id::new("specific"));
            // Registered and painted general-first; stacking still puts it on top.
            general.show(ctx, |ui| ui.label("general"));
            specific.show(ctx, |ui| ui.label("specific"));
            stack_hud_layers(ctx);
        });
        output.textures_delta.clear();
        let order = ctx.memory(|memory| memory.layer_ids().collect::<Vec<_>>());
        let position = |name: &str| {
            order
                .iter()
                .position(|layer| layer.id == egui::Id::new(name))
                .expect("HUD layer")
        };
        assert!(position("specific") < position("general"));
    }

    #[test]
    fn theme_revision_changes_only_when_derived_visuals_can_change() {
        let mut theme = Theme::default();
        let initial = theme.revision();

        theme.register_override("test", "accent", egui::Color32::WHITE);
        assert!(theme.revision() > initial);
        let changed = theme.revision();

        theme.register_override("test", "accent", egui::Color32::WHITE);
        assert_eq!(theme.revision(), changed);

        theme.adopt(Theme::default());
        assert!(theme.revision() > changed);
        assert_eq!(
            theme.get_token("test", "accent", egui::Color32::BLACK),
            egui::Color32::WHITE
        );
    }

    #[test]
    fn a_later_stylesheet_replaces_tokens_and_their_references() {
        let (theme, unread) = Theme::from_stylesheets(&[
            SYSTEM_STYLESHEET,
            ":root { --palette-mauve: #010203; --warning: rgb(4 5 6); --typo: red; }",
        ])
        .unwrap();
        let mauve = egui::Color32::from_rgb(1, 2, 3);
        assert_eq!(theme.colors.mauve, mauve);
        assert_eq!(theme.tokens.accent, mauve);
        assert_eq!(theme.tokens.warning, egui::Color32::from_rgb(4, 5, 6));
        assert_eq!(unread, ["typo"]);
        let (_, unread) =
            Theme::from_stylesheets(&[SYSTEM_STYLESHEET, ":root { --modelica-icon-remap: none; }"])
                .unwrap();
        assert!(unread.is_empty(), "{unread:?}");
    }

    #[test]
    fn a_stylesheet_sets_sizes() {
        let (theme, unread) = Theme::from_stylesheets(&[
            SYSTEM_STYLESHEET,
            ":root { --font-body: 18px; --radius-button: 5.5px; --space-item: 0px; }",
        ])
        .unwrap();
        assert!(unread.is_empty(), "{unread:?}");
        assert_eq!(theme.typography.body, 18.0);
        assert_eq!(theme.rounding.button, 5.5);
        assert_eq!(theme.spacing.item_spacing, 0.0);
        for sheet in [
            ":root { --font-body: 18; }",
            ":root { --font-body: 0px; }",
            ":root { --space-panel: -1px; }",
            ":root { --radius-window: NaNpx; }",
        ] {
            assert!(
                Theme::from_stylesheets(&[SYSTEM_STYLESHEET, sheet]).is_err(),
                "{sheet}"
            );
        }
    }

    #[test]
    fn color_mix_interpolates_premultiplied_srgb() {
        let (theme, _) = Theme::from_stylesheets(&[
            SYSTEM_STYLESHEET,
            ":root { --accent: color-mix(in srgb, #ff0000 25%, #0000ff); \
                     --error: color-mix(in srgb, #ff0000 40%, transparent); }",
        ])
        .unwrap();
        assert_eq!(theme.tokens.accent, egui::Color32::from_rgb(64, 0, 191));
        assert_eq!(theme.tokens.error.a(), 102);
    }

    #[test]
    fn invalid_stylesheets_are_rejected() {
        for sheet in [
            "body { --accent: red; }",
            ":root { color: red; }",
            ":root { --accent: nonsense; }",
            ":root { --accent: var(--missing); }",
            ":root { --accent: var(--accent); }",
            ":root { --modelica-icon-remap: maybe; }",
        ] {
            assert!(
                Theme::from_stylesheets(&[SYSTEM_STYLESHEET, sheet]).is_err(),
                "{sheet}"
            );
        }
        assert!(Theme::from_stylesheets(&[":root { --accent: red; }"]).is_err());
    }

    #[test]
    fn typography_roles_resolve_from_the_shared_scale() {
        let typography = Theme::default().typography;
        let mut style = egui::Style::default();
        typography.apply_to_style(&mut style);

        for (role, expected) in [
            (TypographyRole::Display, typography.display),
            (TypographyRole::Title, typography.title),
            (TypographyRole::Section, typography.section),
            (TypographyRole::Body, typography.body),
            (TypographyRole::Button, typography.button),
            (TypographyRole::Label, typography.label),
            (TypographyRole::Tree, typography.tree),
            (TypographyRole::Caption, typography.caption),
            (TypographyRole::DenseData, typography.dense_data),
            (TypographyRole::DenseCode, typography.dense_code),
            (TypographyRole::Code, typography.code),
        ] {
            assert_eq!(role.font_id(&style).size, expected);
        }

        assert_eq!(
            TypographyRole::DenseCode.font_id(&style).family,
            egui::FontFamily::Monospace
        );
        assert_eq!(
            TypographyRole::Code.font_id(&style).family,
            egui::FontFamily::Monospace
        );
    }
}
