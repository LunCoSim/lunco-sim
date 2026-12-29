//! The Appearance page of the Settings panel.

use lunco_theme::DiagramPresentationSettings;
use lunco_ui::property_panel::{Rows, change};
use lunco_workbench_core::PanelCtx;

use crate::WorkbenchAppearanceSettings;
use crate::theme_command::ConfigureDiagramPresentation;

/// The interface scales offered, as multipliers on the operating-system scale
/// factor.
const INTERFACE_SCALE_PRESETS: [f32; 7] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

pub(crate) fn install(app: &mut bevy::prelude::App) {
    lunco_ui::settings_panel::register_settings_page(app, "appearance", "Appearance", describe);
}

fn describe(rows: &mut Rows, ctx: &mut PanelCtx) {
    type Appearance = WorkbenchAppearanceSettings;
    let Some(settings) = ctx.resource::<Appearance>().copied() else {
        return;
    };
    rows.hint("On uses a themed translucent surface that keeps the 3D scene visible behind every tab; off uses the same opaque background in every tab.")
        .flag(
            "translucent_tab_content",
            "Translucent tab content",
            settings.translucent_tab_content,
            change(|settings: &mut Appearance, on| settings.translucent_tab_content = on),
        );
    let mut scales = INTERFACE_SCALE_PRESETS.to_vec();
    if !scales.contains(&settings.interface_scale) {
        scales.push(settings.interface_scale);
    }
    rows.pick(
        "interface_scale",
        "Interface scale",
        &settings.interface_scale,
        scales
            .into_iter()
            .map(|scale| (scale, format!("{:.0}%", scale * 100.0))),
        change(|settings: &mut Appearance, scale| settings.interface_scale = scale),
    );
    rows.note("Multiplies the system scale for menus, panels and scene HUDs alike. Ctrl + and Ctrl − change it too.");
    #[cfg(debug_assertions)]
    rows.hint("Show developer diagnostics for widget alignment and changing widget IDs.")
        .flag(
            "egui_debug_overlays",
            "Egui debug overlays",
            settings.egui_debug_overlays,
            change(|settings: &mut Appearance, on| settings.egui_debug_overlays = on),
        );
    let Some(diagrams) = ctx.resource::<DiagramPresentationSettings>() else {
        return;
    };
    let diagram = |change: fn(&mut ConfigureDiagramPresentation, bool)| {
        move |ctx: &mut PanelCtx, on| {
            let mut request = ConfigureDiagramPresentation::default();
            change(&mut request, on);
            ctx.trigger(request);
        }
    };
    rows.heading("Diagrams");
    rows.hint("Hide toolbars, connection-view controls and zoom buttons for a presentation; model contents and live values stay visible.")
        .flag(
            "show_controls",
            "Diagram editing and navigation controls",
            diagrams.show_controls,
            diagram(|request, on| request.show_controls = Some(on)),
        );
    rows.hint(
        "Use the model's own icon and connection colors, including authored dark backgrounds.",
    )
    .flag(
        "use_authored_colors",
        "Preserve authored diagram colors",
        diagrams.use_authored_colors,
        diagram(|request, on| request.use_authored_colors = Some(on)),
    );
    rows.flag(
        "show_hover_values",
        "Diagram hover values",
        diagrams.show_hover_values,
        diagram(|request, on| request.show_hover_values = Some(on)),
    );
    rows.hint("Scroll into components to reveal their nested diagrams and source equations. Double-click still opens a component for editing.")
        .flag(
            "semantic_zoom",
            "Modelica semantic zoom",
            diagrams.semantic_zoom,
            diagram(|request, on| request.semantic_zoom = Some(on)),
        );
}
