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
//!   [`SchematicTokens`], [`PlotTokens`], [`JournalTokens`], [`ThemeMode`] and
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
use std::sync::Arc;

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

/// Read the active theme published this frame, or a dark-mode default
/// (tests, standalone demos, or a frame before the app pushed one).
pub fn active(ctx: &egui::Context) -> Arc<Theme> {
    ctx.data(|d| d.get_temp::<Arc<Theme>>(active_theme_id()))
        .unwrap_or_else(|| Arc::new(Theme::dark()))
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

/// Supported theme modes.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Reflect, serde::Serialize, serde::Deserialize,
)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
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

#[derive(Clone, Copy)]
struct CatppuccinRgb {
    rosewater: [u8; 3],
    flamingo: [u8; 3],
    pink: [u8; 3],
    mauve: [u8; 3],
    red: [u8; 3],
    maroon: [u8; 3],
    peach: [u8; 3],
    yellow: [u8; 3],
    green: [u8; 3],
    teal: [u8; 3],
    sky: [u8; 3],
    sapphire: [u8; 3],
    blue: [u8; 3],
    lavender: [u8; 3],
    text: [u8; 3],
    subtext1: [u8; 3],
    subtext0: [u8; 3],
    overlay2: [u8; 3],
    overlay1: [u8; 3],
    overlay0: [u8; 3],
    surface2: [u8; 3],
    surface1: [u8; 3],
    surface0: [u8; 3],
    base: [u8; 3],
    mantle: [u8; 3],
    crust: [u8; 3],
}

impl ColorPalette {
    fn from_catppuccin(f: CatppuccinRgb) -> Self {
        let rgb = |[r, g, b]: [u8; 3]| egui::Color32::from_rgb(r, g, b);
        Self {
            rosewater: rgb(f.rosewater),
            flamingo: rgb(f.flamingo),
            pink: rgb(f.pink),
            mauve: rgb(f.mauve),
            red: rgb(f.red),
            maroon: rgb(f.maroon),
            peach: rgb(f.peach),
            yellow: rgb(f.yellow),
            green: rgb(f.green),
            teal: rgb(f.teal),
            sky: rgb(f.sky),
            sapphire: rgb(f.sapphire),
            blue: rgb(f.blue),
            lavender: rgb(f.lavender),
            text: rgb(f.text),
            subtext1: rgb(f.subtext1),
            subtext0: rgb(f.subtext0),
            overlay2: rgb(f.overlay2),
            overlay1: rgb(f.overlay1),
            overlay0: rgb(f.overlay0),
            surface2: rgb(f.surface2),
            surface1: rgb(f.surface1),
            surface0: rgb(f.surface0),
            base: rgb(f.base),
            mantle: rgb(f.mantle),
            crust: rgb(f.crust),
        }
    }
}

const MOCHA: CatppuccinRgb = CatppuccinRgb {
    rosewater: [245, 224, 220],
    flamingo: [242, 205, 205],
    pink: [245, 194, 231],
    mauve: [203, 166, 247],
    red: [243, 139, 168],
    maroon: [235, 160, 172],
    peach: [250, 179, 135],
    yellow: [249, 226, 175],
    green: [166, 227, 161],
    teal: [148, 226, 213],
    sky: [137, 220, 235],
    sapphire: [116, 199, 236],
    blue: [137, 180, 250],
    lavender: [180, 190, 254],
    text: [205, 214, 244],
    subtext1: [186, 194, 222],
    subtext0: [166, 173, 200],
    overlay2: [147, 153, 178],
    overlay1: [127, 132, 156],
    overlay0: [108, 112, 134],
    surface2: [88, 91, 112],
    surface1: [69, 71, 90],
    surface0: [49, 50, 68],
    base: [30, 30, 46],
    mantle: [24, 24, 37],
    crust: [17, 17, 27],
};

const LATTE: CatppuccinRgb = CatppuccinRgb {
    rosewater: [220, 138, 120],
    flamingo: [221, 120, 120],
    pink: [234, 118, 203],
    mauve: [136, 57, 239],
    red: [210, 15, 57],
    maroon: [230, 69, 83],
    peach: [254, 100, 11],
    yellow: [223, 142, 29],
    green: [64, 160, 43],
    teal: [23, 146, 153],
    sky: [4, 165, 229],
    sapphire: [32, 159, 181],
    blue: [30, 102, 245],
    lavender: [114, 135, 253],
    text: [76, 79, 105],
    subtext1: [92, 95, 119],
    subtext0: [108, 111, 133],
    overlay2: [124, 127, 147],
    overlay1: [140, 143, 161],
    overlay0: [156, 160, 176],
    surface2: [172, 176, 190],
    surface1: [188, 192, 204],
    surface0: [204, 208, 218],
    base: [239, 241, 245],
    mantle: [230, 233, 239],
    crust: [220, 224, 232],
};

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
    /// Card / button background — always **lighter** than the panel
    /// fill in both modes so "raised" tiles read as raised. Catppuccin
    /// Latte inverts the surface scale (surface0 < mantle in lightness),
    /// so a naive `surface0` here gives dark cards on a light panel.
    pub surface_raised: egui::Color32,
    /// Inset background (text inputs, code editor gutter) — always
    /// **darker** than the panel fill in both modes for the opposite
    /// "sunken" affordance.
    pub surface_sunken: egui::Color32,
    /// Border for raised tiles. Visible against both the panel and
    /// the raised surface in both modes.
    pub surface_raised_border: egui::Color32,
    /// Full-viewport dimming wash behind a modal or help overlay.
    ///
    /// Semi-transparent BLACK in both modes, deliberately not a palette
    /// colour: a scrim darkens what is behind it, and a light-mode scrim built
    /// from a light surface would *brighten* the backdrop and destroy the depth
    /// cue it exists to create. Only the alpha varies by mode — a light UI needs
    /// less wash to read as the same separation.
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
}

impl DesignTokens {
    pub fn from_palette(p: &ColorPalette, mode: ThemeMode) -> Self {
        let (raised, sunken, raised_border) = match mode {
            // Mocha: surface scale climbs *lighter* than mantle, so
            // surface0 reads as raised and crust as sunken.
            ThemeMode::Dark => (p.surface0, p.crust, p.surface2),
            // Latte: surface scale climbs *darker* than mantle, so we
            // pick `base` (lighter than mantle) for raised and stick
            // with surface0 for sunken (darker than mantle).
            ThemeMode::Light => (p.base, p.surface0, p.overlay0),
        };
        Self {
            accent: p.mauve,
            success: p.green,
            warning: p.yellow,
            error: p.red,
            success_subdued: p.green.linear_multiply(0.4),
            warning_subdued: p.yellow.linear_multiply(0.4),
            error_subdued: p.red.linear_multiply(0.4),
            text: p.text,
            text_subdued: p.subtext0,
            surface_raised: raised,
            surface_sunken: sunken,
            surface_raised_border: raised_border,
            // Black wash in BOTH modes — see the field docs on why a light-mode
            // scrim must not be built from a light surface. Latte needs less of
            // it because the contrast step from a light backdrop is larger.
            scrim: match mode {
                ThemeMode::Dark => egui::Color32::from_black_alpha(160),
                ThemeMode::Light => egui::Color32::from_black_alpha(96),
            },
            // `mantle`/`crust` are the darkest palette steps, so they carry
            // `text` over a bright viewport. Alpha is high enough to stay
            // legible against a sunlit regolith frame and low enough to keep
            // the scene readable behind a HUD.
            overlay_backdrop: match mode {
                ThemeMode::Dark => p.mantle.alpha(235),
                ThemeMode::Light => p.crust.alpha(235),
            },
            alert_backdrop: match mode {
                ThemeMode::Dark => p.crust.lerp_to_gamma(p.red, 0.18).alpha(235),
                ThemeMode::Light => p.mantle.lerp_to_gamma(p.red, 0.12).alpha(242),
            },
            overlay_border: p.overlay0,
            inactive: p.overlay1,
            // Node cards are raised tiles that happen to live on a canvas, so
            // the body/selected variants are *tints* of the raised fill rather
            // than colours of their own — a tinted card still reads as a card,
            // whereas an accent-coloured one reads as a button. Gamma lerp
            // keeps them opaque; a premultiplied `linear_multiply` would let
            // the canvas grid show through the card.
            node_card: raised,
            node_card_body: raised.lerp_to_gamma(p.peach, 0.18),
            node_card_selected: raised.lerp_to_gamma(p.blue, 0.35),
            node_border: raised_border,
            node_border_selected: p.blue,
            port_input: p.sky,
            port_output: p.green,
            port_outline: sunken,
        }
    }
}

/// Semantic colours for any typed-block-diagram editor — wires by
/// connector domain (electrical, mechanical, signal, …) and class /
/// component badges by kind (model, block, package, …).
///
/// Theme authors customise these through light/dark overrides. Domain
/// crates (Modelica, SysML, electrical CAD) read them as plain
/// fields — no string lookups, no per-call defaults — so the palette
/// → intent mapping lives in **one** place: [`Self::from_palette`].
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
    /// Reads as a subtle warm grey in dark mode and near-white in
    /// Latte, so source library components look like they're on a drafting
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
/// colours ignored the active theme entirely (the same garish blues on a light theme as a
/// dark one) and could not be re-themed. Deriving it from [`ColorPalette`] here puts plot
/// colour where every other colour in the app already lives.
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
    /// Map the raw palette onto the plot-series intent. The only site that does so.
    ///
    /// Twelve accents, ordered so that consecutive signals are maximally distinguishable
    /// (warm/cool alternating) rather than in palette order, which would put four blues
    /// next to each other.
    pub fn from_palette(p: &ColorPalette) -> Self {
        Self {
            series: vec![
                p.blue, p.peach, p.green, p.red, p.mauve, p.teal, p.yellow, p.pink, p.sky,
                p.lavender, p.maroon, p.sapphire,
            ],
            series_invalid: p.overlay0,
        }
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
    /// Build the semantic schematic-editor colours from a raw
    /// palette. This is the *only* site that maps palette entries
    /// to intent — all consumer code reads the resulting fields.
    pub fn from_palette(p: &ColorPalette) -> Self {
        Self {
            wire_electrical: p.blue,
            wire_mechanical: p.maroon,
            wire_thermal: p.peach,
            wire_fluid: p.teal,
            wire_signal: p.mauve,
            wire_boolean: p.red,
            wire_integer: p.green,
            wire_multibody: p.lavender,
            wire_unknown: p.overlay1,

            class_model_badge: p.blue,
            class_block_badge: p.green,
            class_class_badge: p.overlay1,
            class_connector_badge: p.peach,
            class_record_badge: p.mauve,
            class_type_badge: p.overlay0,
            class_package_badge: p.red,
            class_function_badge: p.sapphire,
            class_operator_badge: p.yellow,
            class_badge_fg: p.base,

            text_muted: p.subtext0,
            text_heading: p.text,

            // The Catppuccin palette's `surface1` is a neutral
            // mid-tone that, unlike `surface0` / `base` / `mantle`
            // (which all carry the theme's cool blue wash), reads
            // warm-neutral in both Mocha and Latte. That's exactly
            // what Modelica blue icons want underneath them.
            canvas_card: p.surface1,
            // One step warmer for the paper — `rosewater` in Mocha
            // lifts the canvas off the panel chrome just enough to
            // separate it; in Latte `rosewater` is a soft cream,
            // which reads as "drafting sheet" rather than UI.
            //
            // Actually, use `surface0` with a slight warm tint via
            // blending toward `rosewater`. Since the palette is
            // fixed, we pick the nearest palette entry that matches
            // the drafting-sheet intent: `surface0` in Mocha (a bit
            // warmer than `mantle`) and the identical slot in Latte
            // reads near-white with a faint cream cast.
            canvas_paper: p.surface0,
        }
    }
}

/// Semantic colours for the edit-journal / history log — one per
/// edit-category intent (add / remove / modify / wire / …). The journal panel
/// (and any CLI / API surface that colours rows) reads these as plain fields,
/// mapping its `EntryCategory` onto them; the palette → intent mapping lives
/// only in [`Self::from_palette`], like [`SchematicTokens`]. Kept domain-free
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
    /// Map the raw palette to journal-row intents. The single mapping site —
    /// theme authors retune by swapping palette entries here.
    pub fn from_palette(p: &ColorPalette) -> Self {
        Self {
            add: p.green,
            remove: p.red,
            modify: p.yellow,
            wire: p.blue,
            unwire: p.peach,
            text: p.subtext0,
            snapshot: p.lavender,
            lifecycle: p.teal,
            other: p.overlay1,
        }
    }
}

/// Core design tokens — color, typography, spacing, and rounding.
#[derive(Resource, Clone, Debug)]
pub struct Theme {
    pub mode: ThemeMode,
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
    /// well under the active theme. Identity in light mode.
    pub modelica_icons: ModelicaIconPalette,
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
/// and saturated accents. Rendered untouched on a dark theme, the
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
/// Light theme defaults to identity (no remap) — source library already looks
/// right on a light background.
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

    /// Dark-theme defaults: re-color the canonical source library palette so it
    /// sits naturally on a dark Catppuccin-mocha-ish bg, invert the
    /// rest. Tuned by eye; iterate via theme JSON as needed.
    pub fn dark_default(c: &ColorPalette) -> Self {
        // Anchor RGBs: the values source library uses everywhere. We match these
        // ±eps and substitute the theme-mapped equivalent.
        let anchors: Vec<(egui::Color32, egui::Color32)> = vec![
            // Pure black — outlines, default text. Map to high-contrast
            // theme text so outlines read on dark bg.
            (egui::Color32::from_rgb(0, 0, 0), c.text),
            // Pure white — default fillColor (the "page" feel). Map to
            // a slightly lighter surface than the canvas bg so source library
            // bodies (Inertia rectangle, white-fill rects) feel like
            // they sit on a card, not blend into the background.
            (egui::Color32::from_rgb(255, 255, 255), c.surface2),
            // Pure blue — `%name` titles, signal block accents. Use
            // the theme's blue/sapphire so it harmonises with wires.
            (egui::Color32::from_rgb(0, 0, 255), c.sapphire),
            // Pure red — error markers. Slightly desaturated.
            (egui::Color32::from_rgb(255, 0, 0), c.red),
            // source library "warm red" 191,0,0 — heat ports, thermal indicators.
            (egui::Color32::from_rgb(191, 0, 0), c.maroon),
            // Pure green — sensors, "ok" markers.
            (egui::Color32::from_rgb(0, 255, 0), c.green),
            // Modest green 0,128,0 — same family.
            (egui::Color32::from_rgb(0, 128, 0), c.green),
            // Light gray 192,192,192 — flange axles, cylinder rims.
            // Theme overlay2 is a near-equivalent on dark.
            (egui::Color32::from_rgb(192, 192, 192), c.overlay2),
            // Mid gray 128,128,128 — secondary outlines, hatching.
            (egui::Color32::from_rgb(128, 128, 128), c.overlay1),
            // Dark gray 64,64,64 — secondary text (e.g. parameter
            // labels like `tau`). Map to subtext so it reads.
            (egui::Color32::from_rgb(64, 64, 64), c.subtext0),
            // 95-ish gray (often used for transmission shading).
            (egui::Color32::from_rgb(95, 95, 95), c.overlay0),
            // Lighter "gray ramp" 224,224,224 — light shading.
            (egui::Color32::from_rgb(224, 224, 224), c.surface2),
        ];
        Self {
            enabled: true,
            anchors,
            anchor_eps: 8,
            invert_l_min: 0.18,
            invert_l_max: 0.92,
        }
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

impl Default for SpacingScale {
    fn default() -> Self {
        Self {
            window_padding: 8.0,
            item_spacing: 4.0,
            button_padding: Vec2::new(6.0, 2.0),
            titlebar_height: 32.0,
            titlebar_control_size: Vec2::new(28.0, 28.0),
        }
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

impl Default for TypographyScale {
    fn default() -> Self {
        Self {
            display: 32.0,
            title: 24.0,
            section: 20.0,
            body: 16.0,
            button: 16.0,
            label: 14.0,
            tree: 14.0,
            caption: 12.0,
            dense_data: 11.0,
            dense_code: 11.0,
            code: 14.0,
        }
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

impl Default for RoundingScale {
    fn default() -> Self {
        Self {
            window: 6.0,
            button: 4.0,
            panel: 0.0,
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

impl Theme {
    pub fn dark() -> Self {
        let colors = ColorPalette::from_catppuccin(MOCHA);
        let tokens = DesignTokens::from_palette(&colors, ThemeMode::Dark);
        let schematic = SchematicTokens::from_palette(&colors);
        let journal = JournalTokens::from_palette(&colors);
        let plot = PlotTokens::from_palette(&colors);
        let modelica_icons = ModelicaIconPalette::dark_default(&colors);
        Self {
            mode: ThemeMode::Dark,
            colors,
            tokens,
            schematic,
            journal,
            plot,
            typography: TypographyScale::default(),
            modelica_icons,
            spacing: SpacingScale::default(),
            rounding: RoundingScale::default(),
            overrides: HashMap::new(),
            revision: 1,
        }
    }

    pub fn light() -> Self {
        let colors = ColorPalette::from_catppuccin(LATTE);
        let tokens = DesignTokens::from_palette(&colors, ThemeMode::Light);
        let schematic = SchematicTokens::from_palette(&colors);
        let journal = JournalTokens::from_palette(&colors);
        let plot = PlotTokens::from_palette(&colors);
        Self {
            mode: ThemeMode::Light,
            colors,
            tokens,
            schematic,
            journal,
            plot,
            typography: TypographyScale::default(),
            modelica_icons: ModelicaIconPalette::identity(),
            spacing: SpacingScale::default(),
            rounding: RoundingScale::default(),
            overrides: HashMap::new(),
            revision: 1,
        }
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

    /// Toggle between Dark and Light mode.
    pub fn toggle_mode(&mut self) {
        let new_mode = match self.mode {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
        self.set_mode(new_mode);
    }

    /// Apply an explicit [`ThemeMode`], preserving registered overrides.
    ///
    /// Prefer this over [`Self::toggle_mode`] when a caller knows the
    /// target mode: toggling only happens to land on the right value for
    /// a 2-state enum and silently breaks the moment a third mode (e.g.
    /// System) is added (CQ-519).
    pub fn set_mode(&mut self, mode: ThemeMode) {
        if self.mode == mode {
            return;
        }
        let mut new_theme = match mode {
            ThemeMode::Dark => Self::dark(),
            ThemeMode::Light => Self::light(),
        };
        // Preserve user-selected presentation across palette changes.
        new_theme.overrides = self.overrides.clone();
        new_theme.typography = self.typography.clone();
        new_theme.revision = self.revision.wrapping_add(1);
        *self = new_theme;
    }

    /// Map theme tokens to egui::Visuals.
    pub fn to_visuals(&self) -> egui::Visuals {
        let mut visuals = match self.mode {
            ThemeMode::Dark => egui::Visuals::dark(),
            ThemeMode::Light => egui::Visuals::light(),
        };

        let f = &self.colors;

        let to_c32 = |c: egui::Color32| c;

        // Base surface colors
        visuals.window_fill = to_c32(f.crust);
        visuals.panel_fill = to_c32(f.mantle);
        visuals.extreme_bg_color = to_c32(f.base);

        // Text colors. In light mode the Catppuccin Latte `subtext0`
        // (~#6c6f85) sits at borderline contrast on the lighter
        // surfaces and most secondary labels render gray-on-white. Use
        // `text` for noninteractive and `subtext1` for inactive in
        // light mode to keep button/tab labels legible; dark mode
        // already has plenty of contrast so the original mapping
        // stands.
        visuals.override_text_color = Some(to_c32(f.text));
        let (noninteractive_fg, inactive_fg, hovered_fg, active_fg) = match self.mode {
            ThemeMode::Dark => (f.subtext1, f.subtext0, f.text, f.text),
            ThemeMode::Light => (f.text, f.subtext1, f.text, f.text),
        };
        visuals.widgets.noninteractive.fg_stroke.color = to_c32(noninteractive_fg);
        visuals.widgets.inactive.fg_stroke.color = to_c32(inactive_fg);
        visuals.widgets.hovered.fg_stroke.color = to_c32(hovered_fg);
        visuals.widgets.active.fg_stroke.color = to_c32(active_fg);

        // Widget fills. Use the semantic `surface_raised` token so
        // buttons read as "raised" in both modes — in Latte the raw
        // `surface0` is darker than `mantle` and produces dark
        // buttons on a light panel.
        let raised = self.tokens.surface_raised;
        let raised_hover = match self.mode {
            ThemeMode::Dark => f.surface1,
            // Light: convention says hover gets *darker*; surface0
            // is the closest darker step that still has contrast
            // against the surrounding panel (mantle).
            ThemeMode::Light => f.surface0,
        };
        let raised_active = match self.mode {
            ThemeMode::Dark => f.surface2,
            ThemeMode::Light => f.surface1,
        };
        visuals.widgets.inactive.bg_fill = to_c32(raised);
        visuals.widgets.inactive.weak_bg_fill = to_c32(raised);
        visuals.widgets.hovered.bg_fill = to_c32(raised_hover);
        visuals.widgets.active.bg_fill = to_c32(raised_active);

        // Borders. In light mode `surface1` is barely distinct from
        // `surface0`/`mantle` so widget outlines vanish — bump to
        // `overlay0` for visible separation between adjacent buttons.
        let border = match self.mode {
            ThemeMode::Dark => f.surface1,
            ThemeMode::Light => f.overlay0,
        };
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, to_c32(border));
        visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, to_c32(border));

        // Selection / Accent
        visuals.selection.bg_fill = to_c32(f.mauve).linear_multiply(0.4);
        visuals.selection.stroke = egui::Stroke::new(1.0, to_c32(f.mauve));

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
/// `Theme::dark()` fallback for every other caller — dark text on the light theme's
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
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = &ui.ctx().clone();
            let general = HudTier::General.area(ctx, egui::Id::new("general"));
            let specific = HudTier::Specific.area(ctx, egui::Id::new("specific"));
            // Registered and painted general-first; stacking still puts it on top.
            general.show(ctx, |ui| ui.label("general"));
            specific.show(ctx, |ui| ui.label("specific"));
            stack_hud_layers(ctx);
        });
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
        let mut theme = Theme::dark();
        let initial = theme.revision();

        theme.register_override("test", "accent", egui::Color32::WHITE);
        assert!(theme.revision() > initial);
        let changed = theme.revision();

        theme.register_override("test", "accent", egui::Color32::WHITE);
        assert_eq!(theme.revision(), changed);

        theme.set_mode(ThemeMode::Light);
        assert!(theme.revision() > changed);
    }

    #[test]
    fn typography_roles_resolve_from_the_shared_scale() {
        let typography = TypographyScale::default();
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
