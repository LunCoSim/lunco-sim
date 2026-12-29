//! The hand-over of HUI styling to Flair, theme colours and rem size.

use super::*;

pub(crate) fn install_runtime_ui_style_handoff(app: &mut App) {
    app.add_systems(
        Update,
        (attach_runtime_ui_names, hand_runtime_ui_styling_to_flair)
            .after(sync_runtime_ui_manifest)
            .after(bevy_hui::HuiSystems::Build)
            .after(apply_runtime_ui_exposures)
            .after(apply_runtime_ui_surface_interactions)
            .after(reconcile_runtime_ui_collections)
            .before(bevy_hui::HuiSystems::Style)
            .in_set(lunco_core::RuntimeCycleSet::Ui),
    );
}

/// HUI's compiler requires its style context for dynamic attributes. Retain
/// that context outside the active style system so Flair owns rendered styles.
#[derive(Component)]
pub(crate) struct RuntimeUiTemplateStyle(pub(crate) HtmlStyle);

/// HUI's inline-style cache is not the style authority for runtime surfaces;
/// Flair's stylesheet is. Remove only HUI style components below a runtime
/// surface, leaving unrelated HUI templates untouched.
pub(crate) fn hand_runtime_ui_styling_to_flair(
    mut commands: Commands,
    roots: Query<Entity, With<RuntimeUiSurface>>,
    nodes: Query<(Entity, &HtmlStyle), Or<(Added<HtmlStyle>, Changed<HtmlStyle>)>>,
    parents: Query<&ChildOf>,
) {
    for (entity, style) in &nodes {
        let mut current = entity;
        let mut belongs_to_runtime_surface = false;
        loop {
            if roots.get(current).is_ok() {
                belongs_to_runtime_surface = true;
                break;
            }
            let Ok(child_of) = parents.get(current) else {
                break;
            };
            current = child_of.parent();
        }

        if belongs_to_runtime_surface {
            if let Some(pickable) = style.computed.pickable {
                commands.entity(entity).try_insert(pickable);
            }
            commands
                .entity(entity)
                .insert(RuntimeUiTemplateStyle(style.clone()))
                .remove::<HtmlStyle>();
        }
    }
}

pub(crate) fn bevy_color(color: egui::Color32) -> Color {
    Color::srgba_u8(color.r(), color.g(), color.b(), color.a())
}

/// Native thumb and caret styling follow the same theme as authored CSS.
pub(crate) fn sync_runtime_ui_theme_colors(
    theme: Option<Res<lunco_theme::Theme>>,
    mut thumbs: Query<&mut BackgroundColor, With<RuntimeUiScrollbarThumb>>,
    mut carets: Query<&mut bevy::text::TextCursorStyle, With<RuntimeUiTextInput>>,
) {
    let Some(theme) = theme else {
        return;
    };
    if !theme.is_changed() {
        return;
    }
    let color = bevy_color(theme.tokens.accent);
    for mut background in &mut thumbs {
        background.0 = color;
    }
    for mut caret in &mut carets {
        caret.color = color;
    }
}

const DOCK_BACKGROUND: &str = "--dock-background";

/// The theme variables a retained root's stylesheets read.
#[derive(bevy::ecs::system::SystemParam)]
pub struct SurfaceTheme<'w> {
    theme: Option<Res<'w, lunco_theme::Theme>>,
    dock: Option<Res<'w, lunco_workbench_core::DockBodyFill>>,
}

impl SurfaceTheme<'_> {
    pub(crate) fn is_changed(&self) -> bool {
        self.theme.as_ref().is_some_and(|theme| theme.is_changed())
            || self.dock.as_ref().is_some_and(|dock| dock.is_changed())
    }

    /// Write every variable; `changed` is set when a value differs. The system
    /// layer always has the bundled theme, so a Twin's colors cannot hide it.
    pub(crate) fn apply(
        &self,
        owner: RuntimeUiSurfaceOwner,
        style: &mut InlineStyle,
        changed: &mut bool,
    ) {
        let system = owner == RuntimeUiSurfaceOwner::System;
        let default_theme;
        let theme = match self.theme.as_deref() {
            Some(theme) if !system => theme,
            _ => {
                default_theme = lunco_theme::Theme::default();
                &default_theme
            }
        };
        apply_runtime_theme(theme, style, changed);
        let dock = self
            .dock
            .as_deref()
            .filter(|_| !system)
            .map_or(theme.tokens.overlay_backdrop, |dock| dock.0);
        set_style_variable(style, changed, DOCK_BACKGROUND, css_color(dock));
    }

    /// The style a retained root mounts with.
    pub(crate) fn inline_style(&self, owner: RuntimeUiSurfaceOwner) -> InlineStyle {
        let mut style = InlineStyle::default();
        self.apply(owner, &mut style, &mut false);
        style
    }
}

pub(crate) fn apply_runtime_theme(
    theme: &lunco_theme::Theme,
    style: &mut InlineStyle,
    changed: &mut bool,
) {
    for (name, value) in runtime_theme_values(theme) {
        set_style_variable(style, changed, name, value);
    }
}

/// The variables a theme gives every surface root, with their values.
fn runtime_theme_values(theme: &lunco_theme::Theme) -> Vec<(&'static str, String)> {
    let tokens = &theme.tokens;
    let values = [
        ("--panel-background", css_color(tokens.overlay_backdrop)),
        ("--panel-border", css_color(tokens.overlay_border)),
        ("--panel-inner", css_color(tokens.surface_sunken)),
        ("--button-background", css_color(tokens.surface_raised)),
        ("--button-border", css_color(tokens.surface_raised_border)),
        ("--text-color", css_color(tokens.text)),
        ("--muted-color", css_color(tokens.text_subdued)),
        ("--accent-color", css_color(tokens.accent)),
        ("--active-text-color", css_color(tokens.surface_sunken)),
        ("--ok-color", css_color(tokens.success)),
        ("--caution-color", css_color(tokens.warning)),
        ("--warm-color", css_color(tokens.warning)),
        ("--danger-color", css_color(tokens.error)),
        ("--highlight-color", css_color(tokens.selection_fill)),
    ];
    let spacing = &theme.spacing;
    let rounding = &theme.rounding;
    let typography = &theme.typography;
    let sizes = [
        ("--space-item", spacing.item_spacing),
        ("--space-panel", spacing.window_padding),
        ("--button-padding-x", spacing.button_padding.x),
        ("--button-padding-y", spacing.button_padding.y),
        ("--titlebar-height", spacing.titlebar_height),
        ("--radius-window", rounding.window),
        ("--radius-button", rounding.button),
        ("--radius-panel", rounding.panel),
        ("--font-display", typography.display),
        ("--font-title", typography.title),
        ("--font-section", typography.section),
        ("--font-body", typography.body),
        ("--font-button", typography.button),
        ("--font-label", typography.label),
        ("--font-tree", typography.tree),
        ("--font-caption", typography.caption),
        ("--font-dense", typography.dense_data),
        ("--font-dense-code", typography.dense_code),
        ("--font-code", typography.code),
    ]
    .map(|(name, size)| (name, format!("{size}px")));
    values.into_iter().chain(sizes).collect()
}

/// The name of every variable the runtime gives a surface root.
pub(crate) fn runtime_style_variables() -> HashSet<&'static str> {
    runtime_theme_values(&lunco_theme::Theme::default())
        .into_iter()
        .map(|(name, _)| name)
        .chain([DOCK_BACKGROUND])
        .collect()
}

fn set_style_variable(style: &mut InlineStyle, changed: &mut bool, name: &str, value: String) {
    if style.get(name) != Some(value.as_str()) {
        style.set(name.to_owned(), value);
        *changed = true;
    }
}

/// `rem` in every runtime stylesheet is the theme's body text size, so a
/// surface sized in `rem` follows the theme's type scale.
pub(crate) fn sync_runtime_rem_size(
    theme: Option<Res<lunco_theme::Theme>>,
    mut rem: ResMut<RemSize>,
) {
    let Some(theme) = theme.filter(|theme| theme.is_changed()) else {
        return;
    };
    let body = theme.typography.body;
    if !(body.is_finite() && body > 0.0) {
        warn!(
            "[runtime-ui] the theme's body text size {body} is not a positive size; rem keeps {}px",
            rem.0
        );
        return;
    }
    if rem.0 != body {
        rem.0 = body;
    }
}

pub(crate) fn css_color(color: egui::Color32) -> String {
    format!(
        "rgba({}, {}, {}, {:.3})",
        color.r(),
        color.g(),
        color.b(),
        f32::from(color.a()) / 255.0
    )
}
