//! The `<code>` element. It shows the text of [`RuntimeUiCodeTexts`] that its
//! `tag:ui_code` names, with one text element for each row in view: a key press
//! lays out one row, whatever the length of the file.

use super::code_language::CodeColor;
use super::code_text::{
    CodeMarkKind, CodePosition, Reveal, RuntimeUiCodeText, RuntimeUiCodeTexts, Shown, show_tabs,
};
use super::*;
use bevy::ecs::system::SystemParam;
use bevy::input_focus::InputFocus;
use bevy::text::{ComputedTextBlock, FontSize, LineHeight};
use bevy::ui::UiSystems;
use parley::{Affinity, Cursor};
use std::ops::Range;
use std::time::Duration;

const FONT: &str = "fonts/FiraMono-Medium.ttf";
/// Characters in the text that the width of one is measured on.
const PROBE: usize = 32;
/// Around the line numbers, and between them and the text.
const GAP: f32 = 8.0;
const BLINK: Duration = Duration::from_millis(530);

/// A `<code>` element.
#[derive(Component, Default)]
struct RuntimeUiCode;

/// The parts of a `<code>` element.
#[derive(Component)]
pub(super) struct CodeView {
    /// The text it shows.
    pub(super) name: String,
    /// What scrolls, and what is in it.
    pub(super) area: Entity,
    content: Entity,
    /// Under the rows: the selection, what is found, and marks.
    quads_layer: Entity,
    quads: Vec<(Entity, Option<Quad>)>,
    rows_layer: Entity,
    rows: Vec<RowView>,
    gutter: Entity,
    caret: Entity,
    probe: Entity,
    find: Entity,
    /// The scrollbars at the side and below.
    bars: [Entity; 2],
    pub(super) hint: Entity,
    /// The line whose marks the pointer is on.
    pub(super) hinted: Option<usize>,
    font: Handle<Font>,
    metrics: Metrics,
    size: Vec2,
    /// What the rows were made for, and what is placed on them.
    made: Option<Made>,
    placed: Option<(Made, bool)>,
    /// Where the pointer selects to, in the window.
    pub(super) dragging: Option<Vec2>,
    /// When the caret last moved.
    moved: Duration,
}

/// Part of a scroll area that takes the pointer for a `<code>` element.
#[derive(Component)]
pub(super) struct CodeArea(pub(super) Entity);

/// What is scrolled. The wheel comes here before it comes to the scroll area.
#[derive(Component)]
pub(super) struct CodeContent(pub(super) Entity);

/// Logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Metrics {
    font: f32,
    row: f32,
    /// The width of a character.
    advance: f32,
    /// Where the text begins.
    left: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Made {
    stamp: u64,
    top: usize,
    count: usize,
    metrics: Metrics,
}

struct RowView {
    text: Entity,
    number: Entity,
    /// The row it shows.
    row: Option<usize>,
    spans: Vec<(Entity, String, CodeColor)>,
    numbered: (String, Option<CodeMarkKind>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Quad {
    area: Rect,
    color: Color,
}

impl CodeView {
    /// Whole rows in view.
    pub(super) fn page(&self) -> usize {
        ((self.size.y / self.metrics.row.max(1.0)) as usize).max(2) - 1
    }

    /// The rows in view as they are shown.
    pub(super) fn shown(&self) -> Vec<String> {
        let mut rows = self.rows.iter().filter(|row| row.row.is_some());
        let mut rows = rows.by_ref().collect::<Vec<_>>();
        rows.sort_by_key(|row| row.row);
        let text = |row: &RowView| row.spans.iter().map(|(_, text, _)| text.as_str()).collect();
        rows.into_iter().map(text).collect()
    }

    /// Where a line is in the content.
    pub(super) fn line_area(&self, text: &RuntimeUiCodeText, line: usize) -> Rect {
        let first = text.row_of(CodePosition::new(line, 0));
        let last = text.row_of(CodePosition::new(line, text.line(line).len()));
        let y = |row: usize| row as f32 * self.metrics.row;
        Rect::new(self.metrics.left, y(first), self.size.x, y(last + 1))
    }

    fn shown_row(&self, row: usize) -> Option<&RowView> {
        let view = self.rows.get(row.checked_rem(self.rows.len())?)?;
        (view.row == Some(row)).then_some(view)
    }
}

/// Reads positions from the rows that are laid out.
#[derive(SystemParam)]
pub(super) struct CodeRows<'w, 's> {
    blocks: Query<'w, 's, (&'static ComputedTextBlock, &'static ComputedNode)>,
    areas: Query<
        'w,
        's,
        (
            &'static ComputedNode,
            &'static UiGlobalTransform,
            &'static ScrollPosition,
        ),
        With<CodeArea>,
    >,
}

impl CodeRows<'_, '_> {
    /// How far right of the start of its row a place is.
    fn x(&self, view: &CodeView, text: &RuntimeUiCodeText, row: usize, byte: usize) -> Option<f32> {
        let shown = view.shown_row(row)?;
        let (block, node) = self.blocks.get(shown.text).ok()?;
        let (line, range) = text.row(row);
        let caret = text.caret();
        let mut at = Shown::new(&text.line(line)[range.clone()]).byte(byte - range.start);
        // What is being composed lies before all that follows the caret.
        if line == caret.line
            && range.contains(&caret.byte) | (range.end == caret.byte)
            && byte > caret.byte
        {
            at += text.compose.len();
        }
        Some(self.x_shown(block, node, at))
    }

    fn x_shown(&self, block: &ComputedTextBlock, node: &ComputedNode, at: usize) -> f32 {
        let layout = block.buffer();
        let cursor = Cursor::from_byte_index(layout, at, Affinity::Downstream);
        cursor.geometry(layout, 1.0).x0 as f32 * node.inverse_scale_factor()
    }

    fn caret_x(&self, view: &CodeView, text: &RuntimeUiCodeText) -> Option<f32> {
        let caret = text.caret();
        let row = text.row_of(caret);
        let shown = view.shown_row(row)?;
        let (block, node) = self.blocks.get(shown.text).ok()?;
        let (line, range) = text.row(row);
        let at = Shown::new(&text.line(line)[range.clone()]).byte(caret.byte - range.start);
        Some(self.x_shown(block, node, at + text.compose.len()))
    }

    /// The middle of a place, in the window.
    pub(super) fn window_place(
        &self,
        view: &CodeView,
        text: &RuntimeUiCodeText,
        at: CodePosition,
        ui_scale: f32,
    ) -> Option<Vec2> {
        let row = text.row_of(at);
        let x = self.x(view, text, row, at.byte)?;
        let (node, transform, scroll) = self.areas.get(view.area).ok()?;
        let corner = (transform.translation - node.size() / 2.0) * node.inverse_scale_factor();
        let within = Vec2::new(view.metrics.left + x, (row as f32 + 0.5) * view.metrics.row);
        Some((corner + within - scroll.0) * ui_scale)
    }

    /// The place in the text under a point of the window, and its line. A
    /// point beside the text gives the nearest place.
    pub(super) fn hit(
        &self,
        view: &CodeView,
        text: &RuntimeUiCodeText,
        point: Vec2,
        ui_scale: f32,
    ) -> Option<CodePosition> {
        let (node, transform, scroll) = self.areas.get(view.area).ok()?;
        let corner = transform.translation - node.size() / 2.0;
        // Pointer positions are in window units; nodes are in pixels.
        let scale = node.inverse_scale_factor();
        let at = point / ui_scale - corner * scale + scroll.0;
        let last = text.row_count() - 1;
        let row = ((at.y / view.metrics.row).floor().max(0.0) as usize).min(last);
        let made = view.made?;
        let row = row.clamp(
            made.top,
            (made.top + made.count).saturating_sub(1).max(made.top),
        );
        let shown = view.shown_row(row.min(last))?;
        let (block, node) = self.blocks.get(shown.text).ok()?;
        let (line, range) = text.row(row.min(last));
        let x = ((at.x - view.metrics.left) / node.inverse_scale_factor()).max(0.0);
        let layout = block.buffer();
        let height = view.metrics.row / node.inverse_scale_factor();
        let index = Cursor::from_point(layout, x, height / 2.0).index();
        let source = &text.line(line)[range.clone()];
        let mut byte = range.start + Shown::new(source).source(index);
        // The end of a broken row is the start of the next.
        if byte == range.end && byte < text.line(line).len() {
            byte -= source.chars().next_back().map_or(0, char::len_utf8);
        }
        Some(CodePosition::new(line, byte))
    }
}

fn absolute(left: f32, top: f32) -> Node {
    Node {
        position_type: PositionType::Absolute,
        left: px(left),
        top: px(top),
        ..default()
    }
}

/// Its look is set here, not by the page.
fn part(node: Node, parent: Entity) -> impl Bundle {
    (node, Styled::Block, Pickable::IGNORE, ChildOf(parent))
}

fn attach_code_views(
    mut commands: Commands,
    elements: Query<
        (Entity, &Tags),
        (
            With<RuntimeUiCode>,
            With<RuntimeUiHtmlInputAttributesCompiled>,
            Without<CodeView>,
        ),
    >,
    server: Res<AssetServer>,
    theme: Option<Res<lunco_theme::Theme>>,
) {
    for (element, tags) in &elements {
        let path = match lunco_assets_core::asset_path::load_asset_path(FONT, None, None, None) {
            Ok(path) => path,
            Err(error) => {
                error_once!("[runtime-ui] the font of code editors: {error}");
                return;
            }
        };
        let theme = theme.as_deref().cloned().unwrap_or_default();
        let whole = || Node {
            width: percent(100),
            height: percent(100),
            ..absolute(0.0, 0.0)
        };
        let area = commands
            .spawn((
                Node {
                    overflow: Overflow::scroll(),
                    ..whole()
                },
                ScrollPosition::default(),
                bevy_ui_widgets::ScrollArea,
                CodeArea(element),
                Pickable::default(),
                Styled::Block,
                ChildOf(element),
            ))
            .id();
        let content = commands
            .spawn((
                Node {
                    flex_shrink: 0.0,
                    ..default()
                },
                CodeContent(element),
                Pickable::default(),
                Styled::Block,
                ChildOf(area),
            ))
            .id();
        let quads_layer = commands.spawn(part(whole(), content)).id();
        let rows_layer = commands.spawn(part(whole(), content)).id();
        let caret = commands
            .spawn((
                part(absolute(0.0, 0.0), content),
                BackgroundColor(bevy_color(theme.tokens.text)),
                Visibility::Hidden,
            ))
            .id();
        let gutter = commands
            .spawn((
                part(whole(), content),
                BackgroundColor(bevy_color(theme.tokens.surface_sunken)),
            ))
            .id();
        let probe = commands
            .spawn((
                part(absolute(0.0, 0.0), content),
                Text::new("0".repeat(PROBE)),
                TextLayout::no_wrap(),
                Visibility::Hidden,
            ))
            .id();
        let find = commands
            .spawn((
                part(
                    Node {
                        right: px(18),
                        left: Val::Auto,
                        padding: UiRect::axes(px(GAP), px(4)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(theme.rounding.button)),
                        ..absolute(0.0, 6.0)
                    },
                    element,
                ),
                Text::default(),
                TextLayout::no_wrap(),
                TextColor(bevy_color(theme.tokens.text)),
                BackgroundColor(bevy_color(theme.tokens.surface_raised)),
                BorderColor::all(bevy_color(theme.tokens.accent)),
                Visibility::Hidden,
            ))
            .id();
        let hint = commands
            .spawn((
                part(
                    Node {
                        width: px(1),
                        ..absolute(0.0, 0.0)
                    },
                    content,
                ),
                Tags::default(),
            ))
            .id();
        let bars = [
            (bevy_ui_widgets::ControlOrientation::Vertical, true),
            (bevy_ui_widgets::ControlOrientation::Horizontal, false),
        ]
        .map(|(orientation, vertical)| {
            let node = if vertical {
                Node {
                    position_type: PositionType::Absolute,
                    right: px(2),
                    top: px(2),
                    bottom: px(12),
                    width: px(8),
                    ..default()
                }
            } else {
                Node {
                    position_type: PositionType::Absolute,
                    left: px(2),
                    right: px(12),
                    bottom: px(2),
                    height: px(8),
                    ..default()
                }
            };
            let track = commands
                .spawn((
                    node,
                    bevy_ui_widgets::Scrollbar {
                        target: area,
                        orientation,
                        min_thumb_length: theme.spacing.titlebar_control_size.y,
                    },
                    Pickable::default(),
                    Styled::Block,
                    ChildOf(element),
                ))
                .id();
            commands.spawn((
                RuntimeUiScrollbarThumb,
                bevy_ui_widgets::ScrollbarThumb {
                    border_radius: BorderRadius::all(px(theme.rounding.button)),
                    ..default()
                },
                BackgroundColor(bevy_color(theme.tokens.accent)),
                Pickable::default(),
                Styled::Block,
                ChildOf(track),
            ));
            track
        });
        let label = tags.tags().get("aria_label").cloned().unwrap_or_default();
        let node = accesskit::Node::new(accesskit::Role::MultilineTextInput);
        commands.entity(element).insert((
            controls::control_classes(tags, "code"),
            controls::control_focus(tags, node, &label),
            controls::RuntimeUiControl {
                kind: controls::ControlKind::Code,
                label,
                text: String::new(),
            },
            CodeView {
                name: String::new(),
                area,
                content,
                quads_layer,
                quads: Vec::new(),
                rows_layer,
                rows: Vec::new(),
                gutter,
                caret,
                probe,
                find,
                bars,
                hint,
                hinted: None,
                font: server.load(path),
                metrics: Metrics::default(),
                size: Vec2::ZERO,
                made: None,
                placed: None,
                dragging: None,
                moved: Duration::ZERO,
            },
        ));
    }
}

/// The pieces of a row by colour, with what is being composed at the caret.
fn pieces(text: &RuntimeUiCodeText, row: usize) -> Vec<(String, CodeColor)> {
    let (line, range) = text.row(row);
    let source = text.line(line);
    let caret = text.caret();
    let compose = (!text.compose.is_empty() && text.row_of(caret) == row).then_some(caret.byte);
    let mut out: Vec<(String, CodeColor)> = Vec::new();
    let mut column = 0;
    let mut add = |piece: &str, color: CodeColor| {
        let blank = piece.trim().is_empty();
        match out.last_mut() {
            // White space has no colour of its own.
            Some((last, shown)) if *shown == color || blank => {
                column = show_tabs(piece, column, last);
            }
            _ => {
                let mut shown = String::new();
                column = show_tabs(piece, column, &mut shown);
                out.push((shown, color));
            }
        }
    };
    let mut at = 0;
    let mut read = |piece: &str, color: CodeColor| {
        let from = at.max(range.start);
        at += piece.len();
        let to = at.min(range.end);
        if from >= to {
            return;
        }
        match compose.filter(|byte| (from..to).contains(byte)) {
            Some(byte) => {
                add(&source[from..byte], color);
                add(&text.compose, CodeColor::Plain);
                add(&source[byte..to], color);
            }
            None => add(&source[from..to], color),
        }
    };
    match text.options().language {
        Some(language) => {
            language.read(source, text.line_start(line), read);
        }
        None => read(source, CodeColor::Plain),
    }
    if compose == Some(range.end) {
        add(&text.compose, CodeColor::Plain);
    }
    out
}

/// Make the rows in view.
fn show_code(
    mut commands: Commands,
    mut views: Query<(Entity, &mut CodeView, &Tags)>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    mut areas: Query<(&ComputedNode, &mut ScrollPosition), With<CodeArea>>,
    probes: Query<(&ComputedTextBlock, &ComputedNode), Without<CodeArea>>,
    mut nodes: Query<&mut Node>,
    mut faults: controls::ControlFaults,
    mut focus: ResMut<InputFocus>,
    theme: Option<Res<lunco_theme::Theme>>,
    time: Res<Time<Real>>,
) {
    let default_theme;
    let themed = theme.as_ref().is_some_and(|theme| theme.is_changed());
    let theme = match theme.as_deref() {
        Some(theme) => theme,
        None => {
            default_theme = lunco_theme::Theme::default();
            &default_theme
        }
    };
    // What the editor keeps in a text is no news for its owner.
    let texts = texts.bypass_change_detection();
    let focused = focus.get().and_then(|focused| views.get(focused).ok());
    let focused = focused.map(|(_, view, _)| view.name.clone());
    texts.focus(focused.as_deref());

    for (element, mut view, tags) in &mut views {
        let view = &mut *view;
        let name = tags.tags().get("ui_code").map_or("", String::as_str);
        let Ok((computed, mut scroll)) = areas.get_mut(view.area) else {
            continue;
        };
        let renamed = view.name != name;
        if renamed {
            name.clone_into(&mut view.name);
            (view.made, view.placed, view.dragging) = (None, None, None);
            if let Some(text) = texts.get_mut(name) {
                scroll.0 = text.scroll;
            }
        }
        if renamed || tags_changed(view, texts) {
            let missing = !name.is_empty() && texts.get(name).is_none();
            let fault = missing.then(|| format!("its owner has not given the text `{name}`"));
            faults.set(element, tags, "code", fault.as_deref());
        }
        let Some(text) = texts.get_mut(name) else {
            view.clear(&mut commands);
            continue;
        };
        if computed.is_empty() {
            continue;
        }
        if std::mem::take(&mut text.wants_focus) {
            focus.set(element, bevy::input_focus::FocusCause::Navigated);
        }
        let scale = computed.inverse_scale_factor();
        view.size = computed.size() * scale;
        let font = (f64::from(theme.typography.code) * text.options().scale) as f32;
        let font_of = |view: &CodeView| TextFont {
            font: view.font.clone().into(),
            font_size: FontSize::Px(font),
            ..default()
        };
        if view.metrics.font != font {
            view.metrics = Metrics {
                font,
                // Whole pixels keep the rows from blurring.
                row: (font * 1.4 / scale).round() * scale,
                ..default()
            };
            commands.entity(view.probe).insert(font_of(view));
            commands.entity(view.find).insert(font_of(view));
            view.reset(&mut commands);
            continue;
        }
        if themed {
            view.reset(&mut commands);
            for (entity, color) in [
                (view.gutter, theme.tokens.surface_sunken),
                (view.caret, theme.tokens.text),
            ] {
                let color = BackgroundColor(bevy_color(color));
                commands.entity(entity).insert(color);
            }
        }
        // Nothing can be placed before the font is there.
        let Ok((block, node)) = probes.get(view.probe) else {
            continue;
        };
        let advance = block.buffer().width() * node.inverse_scale_factor() / PROBE as f32;
        if advance <= 0.0 {
            continue;
        }
        let digits = text.line_count().to_string().len().max(3);
        view.metrics.advance = advance;
        view.metrics.left = digits as f32 * advance + 3.0 * GAP;
        let metrics = view.metrics;

        let room = view.size.x - metrics.left - GAP * 2.0;
        text.lay_out((room / advance).max(1.0) as usize);
        let across = if text.options().wrap {
            view.size.x
        } else {
            let widest = metrics.left + (text.widest() + 3) as f32 * advance;
            widest.max(view.size.x)
        };
        let whole = Vec2::new(
            across,
            (text.row_count() as f32 * metrics.row).max(view.size.y),
        );
        if let Ok(mut node) = nodes.get_mut(view.content) {
            let (width, height) = (px(whole.x), px(whole.y));
            if (node.width, node.height) != (width, height) {
                (node.width, node.height) = (width, height);
            }
        }
        let hidden = [whole.y <= view.size.y, whole.x <= view.size.x];
        for (bar, hidden) in view.bars.into_iter().zip(hidden) {
            let display = if hidden { Display::None } else { Display::Flex };
            if let Ok(mut node) = nodes.get_mut(bar)
                && node.display != display
            {
                node.display = display;
            }
        }
        if let Ok(mut node) = nodes.get_mut(view.gutter) {
            let place = (px(scroll.x), px(metrics.left - GAP));
            if (node.left, node.width) != place {
                (node.left, node.width) = place;
            }
        }
        let within = scroll
            .0
            .clamp(Vec2::ZERO, (whole - view.size).max(Vec2::ZERO));
        if scroll.0 != within {
            scroll.0 = within;
        }
        text.scroll = scroll.0;

        let top = (scroll.y / metrics.row) as usize;
        let made = Made {
            stamp: text.stamp(),
            top,
            count: (view.size.y / metrics.row).ceil() as usize + 1,
            metrics,
        };
        if view.made == Some(made) {
            continue;
        }
        if view.made.is_none_or(|before| before.stamp != made.stamp) {
            view.moved = time.elapsed();
        }
        if view.made.is_none_or(|before| before.metrics != metrics) || view.rows.len() != made.count
        {
            view.reset(&mut commands);
        }
        let font = font_of(view);
        while view.rows.len() < made.count {
            let text_node = Node {
                height: px(metrics.row),
                ..absolute(metrics.left, 0.0)
            };
            let number_node = Node {
                left: Val::Auto,
                right: px(GAP),
                height: px(metrics.row),
                ..absolute(0.0, 0.0)
            };
            let mut row = |node, parent| {
                let element = commands.spawn((
                    part(node, parent),
                    Text::default(),
                    font.clone(),
                    LineHeight::Px(metrics.row),
                    TextLayout::no_wrap(),
                ));
                element.id()
            };
            let made = RowView {
                text: row(text_node, view.rows_layer),
                number: row(number_node, view.gutter),
                row: None,
                spans: Vec::new(),
                numbered: default(),
            };
            view.rows.push(made);
        }
        let count = view.rows.len();
        for row in top..top + count {
            let shown = &mut view.rows[row % count];
            let exists = row < text.row_count();
            if shown.row != exists.then_some(row) {
                shown.row = exists.then_some(row);
                let mut place = absolute(metrics.left, row as f32 * metrics.row);
                place.height = px(metrics.row);
                let mut beside = place.clone();
                (beside.left, beside.right) = (Val::Auto, px(GAP));
                if !exists {
                    place.display = Display::None;
                    beside.display = Display::None;
                }
                commands.entity(shown.text).insert(place);
                commands.entity(shown.number).insert(beside);
            }
            if !exists {
                continue;
            }
            shown.write(&mut commands, pieces(text, row), &font, metrics.row, theme);
            let (line, range) = text.row(row);
            let number = if range.start == 0 {
                (line + 1).to_string()
            } else {
                String::new()
            };
            let mark = text.mark(line);
            if shown.numbered != (number.clone(), mark) {
                let color = mark_color(theme, mark).unwrap_or(theme.tokens.text_subdued);
                commands
                    .entity(shown.number)
                    .insert((Text(number.clone()), TextColor(bevy_color(color))));
                shown.numbered = (number, mark);
            }
        }
        view.made = Some(made);
        view.show_search(&mut commands, text);
        // Assistive technology reads the line the caret is in.
        let label = tags.tags().get("aria_label").map_or("", String::as_str);
        let mut node = accesskit::Node::new(accesskit::Role::MultilineTextInput);
        node.set_value(text.line(text.caret().line));
        if text.options().read_only {
            node.set_read_only();
        }
        commands
            .entity(element)
            .insert(controls::control_focus(tags, node, label));
    }
}

/// Whether the text appeared or went away since the rows were made.
fn tags_changed(view: &CodeView, texts: &RuntimeUiCodeTexts) -> bool {
    view.made.is_some() != texts.get(&view.name).is_some()
}

fn mark_color(theme: &lunco_theme::Theme, kind: Option<CodeMarkKind>) -> Option<egui::Color32> {
    kind.map(|kind| match kind {
        CodeMarkKind::Note => theme.tokens.accent,
        CodeMarkKind::Warning => theme.tokens.warning,
        CodeMarkKind::Error => theme.tokens.error,
    })
}

impl RowView {
    /// Show these pieces, changing no more elements than differ.
    fn write(
        &mut self,
        commands: &mut Commands,
        mut pieces: Vec<(String, CodeColor)>,
        font: &TextFont,
        height: f32,
        theme: &lunco_theme::Theme,
    ) {
        let color = |color: CodeColor| TextColor(bevy_color(color.of(theme)));
        // Bevy keeps drawing the last text of an element that loses all its spans.
        if pieces.is_empty() {
            pieces.push((String::new(), CodeColor::Plain));
        }
        if pieces.len() == self.spans.len() {
            for ((entity, text, shown), (piece, wanted)) in self.spans.iter_mut().zip(pieces) {
                if *text != piece {
                    commands.entity(*entity).insert(TextSpan(piece.clone()));
                    *text = piece;
                }
                if *shown != wanted {
                    commands.entity(*entity).insert(color(wanted));
                    *shown = wanted;
                }
            }
            return;
        }
        for (entity, ..) in self.spans.drain(..) {
            commands.entity(entity).despawn();
        }
        for (piece, wanted) in pieces {
            let span = commands.spawn((
                TextSpan(piece.clone()),
                font.clone(),
                LineHeight::Px(height),
                color(wanted),
                ChildOf(self.text),
            ));
            self.spans.push((span.id(), piece, wanted));
        }
    }
}

impl CodeView {
    /// Take the rows away; they are made anew.
    fn reset(&mut self, commands: &mut Commands) {
        for row in self.rows.drain(..) {
            commands.entity(row.text).despawn();
            commands.entity(row.number).despawn();
        }
        (self.made, self.placed) = (None, None);
    }

    /// Show no text.
    fn clear(&mut self, commands: &mut Commands) {
        if self.made.is_none() {
            return;
        }
        self.reset(commands);
        for (quad, _) in self.quads.drain(..) {
            commands.entity(quad).despawn();
        }
        for entity in [self.caret, self.find] {
            commands.entity(entity).insert(Visibility::Hidden);
        }
    }

    fn show_search(&self, commands: &mut Commands, text: &RuntimeUiCodeText) {
        let mut find = commands.entity(self.find);
        let Some(search) = &text.search else {
            find.insert(Visibility::Hidden);
            return;
        };
        let end = if search.typing { "|" } else { "" };
        let found = match text.found() {
            _ if search.query.is_empty() => "type to find".to_owned(),
            (_, 0) => "not found".to_owned(),
            (0, count) => format!("{count} found"),
            (current, count) => format!("{current} of {count}"),
        };
        let shown = format!("Find: {}{end}   {found}", search.query);
        find.insert((Text(shown), Visibility::Inherited));
    }
}

/// Put the caret, the selection and the marks on the rows, once these are laid
/// out, and scroll to the caret.
fn place_code(
    mut commands: Commands,
    mut views: Query<(Entity, &mut CodeView)>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    rows: CodeRows,
    mut nodes: Query<&mut Node>,
    theme: Option<Res<lunco_theme::Theme>>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    ui_scale: Res<UiScale>,
    time: Res<Time<Real>>,
    mut visible: Query<&mut Visibility>,
) {
    let default_theme;
    let theme = match theme.as_deref() {
        Some(theme) => theme,
        None => {
            default_theme = lunco_theme::Theme::default();
            &default_theme
        }
    };
    let texts = texts.bypass_change_detection();
    for (_, mut view) in &mut views {
        let view = &mut *view;
        let Some(made) = view.made else {
            continue;
        };
        let Some(text) = texts.get_mut(&view.name) else {
            continue;
        };
        let blink = time.elapsed().saturating_sub(view.moved).as_millis() / BLINK.as_millis();
        let caret_row = text.row_of(text.caret());
        let shown = text.focused && blink % 2 == 0 && view.shown_row(caret_row).is_some();
        if let Ok(mut caret) = visible.get_mut(view.caret) {
            caret.set_if_neq(if shown {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            });
        }
        // The rows are of an earlier state until they are made again.
        if made.stamp != text.stamp() || view.placed == Some((made, text.focused)) {
            continue;
        }
        view.placed = Some((made, text.focused));
        let metrics = made.metrics;
        let caret_x = rows.caret_x(view, text);
        if let (Some(x), Ok(mut node)) = (caret_x, nodes.get_mut(view.caret)) {
            let mut wanted = absolute(metrics.left + x, caret_row as f32 * metrics.row);
            (wanted.width, wanted.height) = (px(1.5), px(metrics.row));
            node.set_if_neq(wanted);
        }
        view.scroll_to_caret(&mut commands, text, caret_row, caret_x);

        if text.focused
            && let Some(x) = caret_x
            && let Ok((node, transform, scroll)) = rows.areas.get(view.area)
            && let Ok(mut window) = windows.single_mut()
        {
            let corner = (transform.translation - node.size() / 2.0) * node.inverse_scale_factor();
            let below = Vec2::new(metrics.left + x, (caret_row + 1) as f32 * metrics.row);
            let at = (corner + below - scroll.0) * ui_scale.0;
            if window.ime_position != at {
                window.ime_position = at;
            }
        }

        let quads = wanted_quads(view, text, &rows, theme);
        for index in 0..quads.len().max(view.quads.len()) {
            let quad = quads.get(index).copied();
            let layer = view.quads_layer;
            if index == view.quads.len() {
                view.quads
                    .push((commands.spawn(part(Node::default(), layer)).id(), None));
            }
            let (entity, shown) = &mut view.quads[index];
            if *shown == quad {
                continue;
            }
            *shown = quad;
            match quad {
                Some(Quad { area, color }) => {
                    let mut node = absolute(area.min.x, area.min.y);
                    (node.width, node.height) = (px(area.width()), px(area.height()));
                    commands
                        .entity(*entity)
                        .insert((node, BackgroundColor(color)));
                }
                None => {
                    let node = Node {
                        display: Display::None,
                        ..default()
                    };
                    commands.entity(*entity).insert(node);
                }
            }
        }
    }
}

impl CodeView {
    fn scroll_to_caret(
        &self,
        commands: &mut Commands,
        text: &mut RuntimeUiCodeText,
        row: usize,
        x: Option<f32>,
    ) {
        let Some(reveal) = text.reveal else {
            return;
        };
        let Metrics {
            row: height,
            advance,
            left,
            ..
        } = self.metrics;
        let mut to = text.scroll;
        let y = row as f32 * height;
        let hidden = y < to.y || y + height > to.y + self.size.y;
        if hidden {
            to.y = match reveal {
                Reveal::Middle => y - self.size.y / 2.0,
                Reveal::Near if y < to.y => y,
                Reveal::Near => y + height - self.size.y,
            };
        }
        // A row that is not in view is laid out when it comes there.
        if let Some(x) = x {
            let room = self.size.x - left - 3.0 * advance;
            if x < to.x {
                to.x = x - 4.0 * advance;
            } else if x > to.x + room && !text.options().wrap {
                to.x = x - room;
            }
            text.reveal = None;
        }
        let to = to.max(Vec2::ZERO);
        if to != text.scroll {
            commands.entity(self.area).insert(ScrollPosition(to));
        }
    }
}

fn wanted_quads(
    view: &CodeView,
    text: &RuntimeUiCodeText,
    rows: &CodeRows,
    theme: &lunco_theme::Theme,
) -> Vec<Quad> {
    let metrics = view.metrics;
    let mut quads = Vec::new();
    let selection = text.selection();
    let caret = text.caret();
    for row in view.rows.iter().filter_map(|row| row.row) {
        let (line, range) = text.row(row);
        let top = row as f32 * metrics.row;
        let mut quad = |bytes: Range<usize>, more: f32, height: f32, color: egui::Color32| {
            let ends = (
                rows.x(view, text, row, bytes.start),
                rows.x(view, text, row, bytes.end),
            );
            if let (Some(start), Some(end)) = ends {
                let area = Rect::new(
                    metrics.left + start,
                    top + metrics.row - height,
                    metrics.left + end + more,
                    top + metrics.row,
                );
                let color = bevy_color(color);
                quads.push(Quad { area, color });
            }
        };
        let clip = |bytes: Range<usize>| {
            let bytes = bytes.start.max(range.start)..bytes.end.min(range.end);
            (bytes.start < bytes.end).then_some(bytes)
        };
        for bytes in text.found_in(line).into_iter().filter_map(clip) {
            quad(bytes, 0.0, metrics.row, theme.tokens.warning_subdued);
        }
        if !selection.is_empty() && (selection.start.line..=selection.end.line).contains(&line) {
            let start = if line == selection.start.line {
                selection.start.byte
            } else {
                0
            };
            let (end, more) = if line == selection.end.line {
                (selection.end.byte, 0.0)
            } else {
                // The end of the line is selected too.
                (text.line(line).len(), metrics.advance / 2.0)
            };
            let last = range.end == text.line(line).len();
            let more = if last { more } else { 0.0 };
            let bytes = start.max(range.start)..end.min(range.end);
            if bytes.start < bytes.end || (bytes.start == bytes.end && more > 0.0) {
                quad(bytes, more, metrics.row, theme.tokens.selection_fill);
            }
        }
        if let Some(color) = mark_color(theme, text.mark(line)) {
            let source = text.line(line);
            let first = source.len() - source.trim_start().len();
            // An empty line shows its mark where its text would be.
            let more = if source.is_empty() {
                metrics.advance
            } else {
                0.0
            };
            let bytes = first.clamp(range.start, range.end)..range.end;
            quad(bytes, more, 2.0, color);
        }
        if !text.compose.is_empty() && text.row_of(caret) == row {
            let end = rows.caret_x(view, text).unwrap_or(0.0);
            let start = rows.x(view, text, row, caret.byte).unwrap_or(end);
            let area = Rect::new(
                metrics.left + start,
                top + metrics.row - 2.0,
                metrics.left + end,
                top + metrics.row,
            );
            let color = bevy_color(theme.tokens.accent);
            quads.push(Quad { area, color });
        }
    }
    quads
}

pub(super) fn install(app: &mut App) {
    controls::register_element::<RuntimeUiCode>(app, "code");
    app.init_resource::<RuntimeUiCodeTexts>();
    app.add_systems(
        Update,
        (
            attach_code_views
                .after(resolve_runtime_ui_html_input_attributes)
                .after(sync_runtime_ui_html_classes),
            code_input::run_commands,
            code_input::drag,
            show_code,
        )
            .chain()
            .before(bevy_hui::HuiSystems::Style),
    )
    .add_systems(PostUpdate, place_code.after(UiSystems::PostLayout));
    code_input::install(app);
}
