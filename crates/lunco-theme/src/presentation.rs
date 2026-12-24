//! Shared presentation preferences for engineering diagram hosts and widgets.
use bevy::prelude::*;

/// Hiding controls leaves authored topology, diagrams and live values intact.
/// The central settings owner persists this preference, never model source.
#[derive(Resource, Reflect, serde::Serialize, serde::Deserialize, Clone, PartialEq, Debug)]
#[reflect(Resource)]
#[serde(default)]
pub struct DiagramPresentationSettings {
    pub show_controls: bool,
    /// Reveal nested Modelica diagrams as components grow on screen.
    pub semantic_zoom: bool,
    /// Preserve deliberate authored backgrounds/text instead of the source
    /// library's automatic dark-theme color inversion.
    pub use_authored_colors: bool,
    /// Detailed pointer-hover cards can obscure a diagram during playback.
    pub show_hover_values: bool,
}

impl Default for DiagramPresentationSettings {
    fn default() -> Self {
        Self {
            show_controls: true,
            semantic_zoom: false,
            use_authored_colors: false,
            show_hover_values: true,
        }
    }
}

impl DiagramPresentationSettings {
    /// The colours of Modelica graphics under a theme.
    pub fn icon_palette(&self, theme: &crate::Theme) -> crate::ModelicaIconPalette {
        if self.use_authored_colors {
            crate::ModelicaIconPalette::identity()
        } else {
            theme.modelica_icons.clone()
        }
    }
}

impl lunco_settings::SettingsSection for DiagramPresentationSettings {
    const KEY: &'static str = "diagram_presentation";
}
