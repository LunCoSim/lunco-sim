//! Font installation — registers **DejaVu Sans** as a fallback
//! font on the egui context so Modelica icons can render math /
//! Greek / arrow / logic-operator glyphs without tofu boxes.
//!
//! # Why DejaVu Sans
//!
//! egui's default proportional font (Ubuntu-Light) covers Latin and
//! basic punctuation but tofus on `∧ ∨ Δ ρ φ ← →` — all of which
//! Modelica icons use heavily (Blocks.MathBoolean's `∧`, Thermal's
//! Δ, Magnetic's φ, signal-flow arrows).
//!
//! An earlier iteration of this module tried **Noto Sans +
//! Noto Sans Symbols 2** (Google's "no tofu" fonts). Verification
//! via `fc-query` showed both have holes in the Mathematical
//! Operators block (U+2200-22FF): Noto Sans covers up to U+21FF
//! (ends before math), Noto Sans Symbols 2 has sparse math
//! coverage (only a handful in U+22xx). Neither covers the common
//! `∧ ∨` logical operators.
//!
//! **DejaVu Sans** covers U+2190-U+2311 contiguously — arrows +
//! the full Mathematical Operators block + Miscellaneous
//! Technical — in a single file. This is why Godot and Blender
//! ship DejaVu for the same purpose.
//!
//! The file is an engine asset named `fonts/DejaVuSans.ttf`. The shared asset
//! runtime loads it for native and web consumers.
//!
//! # Fallback order
//!
//! egui walks a font family's Vec in order and uses the first entry
//! that has the glyph. We *append* DejaVu after the default, so
//! regular UI text renders in Ubuntu-Light as before — only the
//! rare characters (math, Greek, arrows) fall through to DejaVu.

use bevy_egui::egui;

/// Fallback font bytes once loaded. Every egui context installs them once;
/// a context created later receives them on its first frame.
#[derive(bevy::prelude::Resource, Default)]
pub struct FontsInstalled(pub Option<std::sync::Arc<Vec<u8>>>);

/// egui memory key marking a context that already has the fallback fonts.
pub(crate) fn installed_marker() -> egui::Id {
    egui::Id::unique("lunco_theme.fallback_fonts_installed")
}

/// Install the font bytes supplied by the shared asset runtime.
pub fn install_fallback_fonts_with_bytes(ctx: &egui::Context, dejavu: Vec<u8>) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "dejavu".into(),
        std::sync::Arc::new(egui::FontData::from_owned(dejavu)),
    );
    // Append — DejaVu runs after the default font, so common UI text
    // keeps the existing look and only the glyphs the primary font
    // lacks fall through to DejaVu.
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push("dejavu".into());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push("dejavu".into());

    ctx.set_fonts(fonts);
    bevy::log::info!(
        "[lunco-theme] installed DejaVu Sans fallback (covers U+2190-2311: \
         arrows, math operators, misc technical)"
    );
}
