//! The curve of a signal on a plot of the diagram, as a picture.

use bevy::prelude::*;
use lunco_canvas::Node as SceneNode;
use lunco_doc::DocumentId;
use lunco_theme::ColorAlpha;
use lunco_ui::{DiagramOutline, RuntimeUiPicture, RuntimeUiPictureText};
use lunco_viz::SignalRegistry;
use lunco_viz::kinds::canvas_plot_node::{PlotBinding, PlotNodeData};
use lunco_viz::plot_fmt::{decimate_min_max, engineering};

use super::live;
use super::pictures::{Look, color, shape};

/// Points across a plot; each may keep a lowest and a highest sample.
const COLUMNS: f32 = 60.0;
/// Size of the title and the other texts, and the space around the curve,
/// relative to the height of the plot.
const TITLE: f32 = 0.11;
const TEXT: f32 = 0.08;
const MARGIN: f32 = 0.05;

/// What a curve was drawn from.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Drawn {
    entity: Option<Entity>,
    samples: usize,
    last: [f64; 2],
}

fn entity_of(world: &World, data: &PlotNodeData) -> Option<Entity> {
    match data.binding {
        PlotBinding::Pinned { entity } => Entity::try_from_bits(entity),
        PlotBinding::Doc { doc_id } => live::signals_of(world, DocumentId::new(doc_id)),
    }
}

/// Changes whenever the curve does.
pub(super) fn drawn(world: &World, data: &PlotNodeData) -> Drawn {
    let entity = entity_of(world, data);
    let history = entity.and_then(|entity| history(world, entity, &data.signal_path));
    let last = history.and_then(|history| history.back());
    Drawn {
        entity,
        samples: history.map_or(0, |history| history.len()),
        last: last.map_or([0.0; 2], |sample| [sample.time, sample.value]),
    }
}

fn history<'a>(
    world: &'a World,
    entity: Entity,
    path: &str,
) -> Option<&'a lunco_viz::ScalarHistory> {
    let signal = lunco_viz::SignalRef::new(entity, path);
    world
        .get_resource::<SignalRegistry>()?
        .scalar_history(&signal)
}

pub(super) fn picture(
    world: &World,
    node: &SceneNode,
    data: &PlotNodeData,
    look: &Look,
) -> RuntimeUiPicture {
    let entity = entity_of(world, data);
    let history = entity.and_then(|entity| history(world, entity, &data.signal_path));
    let samples = history.into_iter().flat_map(|history| history.iter());
    let samples = samples.map(|sample| [sample.time, sample.value]);
    let samples: Vec<_> = samples
        .filter(|sample| sample.iter().all(|value| value.is_finite()))
        .collect();
    let size = vec2(node.rect.width(), node.rect.height());
    curve(size, data, &samples, look)
}

fn curve(size: Vec2, data: &PlotNodeData, samples: &[[f64; 2]], look: &Look) -> RuntimeUiPicture {
    let theme = look.theme;
    let ink = color(theme.tokens.text);
    let margin = size.y * MARGIN;
    let area = Rect::from_corners(
        vec2(margin, margin * 2.0 + size.y * TITLE),
        size - Vec2::splat(margin),
    );
    let mut card = shape(
        DiagramOutline::Box,
        vec![size * 0.5, size * 0.5, Vec2::X, Vec2::splat(margin)],
        color(theme.colors.surface2),
        1.0,
    );
    card.fill = color(theme.colors.surface0);
    let title = match [data.title.as_str(), data.signal_path.as_str()] {
        ["", ""] => "(unbound plot)",
        ["", path] => path,
        [title, _] => title,
    };
    let mut picture = RuntimeUiPicture {
        size,
        shapes: vec![card],
        texts: vec![RuntimeUiPictureText {
            text: title.to_owned(),
            color: ink,
            center: vec2(size.x * 0.5, margin + size.y * TITLE * 0.5),
            justify: Justify::Center,
            axis: Vec2::X,
            font: size.y * TITLE,
            width: Some(size.x - margin * 2.0),
        }],
        images: Vec::new(),
    };
    let Some(end) = samples.last().map(|sample| sample[0]) else {
        return picture;
    };
    let grid = color(theme.colors.surface2.alpha(60));
    for share in [0.25, 0.5, 0.75] {
        let y = area.min.y + area.height() * share;
        let line = vec![vec2(area.min.x, y), vec2(area.max.x, y)];
        let line = shape(DiagramOutline::Line, line, grid, 1.0);
        picture.shapes.push(line);
    }
    let middle = area.center().x;
    let line = vec![vec2(middle, area.min.y), vec2(middle, area.max.y)];
    let line = shape(DiagramOutline::Line, line, grid, 1.0);
    picture.shapes.push(line);

    let values = samples.iter().map(|sample| sample[1]);
    let low = values.clone().fold(f64::INFINITY, f64::min);
    let high = values.fold(f64::NEG_INFINITY, f64::max);
    let start = samples[0][0];
    let share = |value: f64, from: f64, to: f64| {
        // Rendering precision: a share of the plot's area. A constant is drawn
        // in the middle.
        let span = to - from;
        (if span > 0.0 {
            (value - from) / span
        } else {
            0.5
        }) as f32
    };
    let kept = decimate_min_max(samples, COLUMNS, None);
    let line = match &kept {
        Some(kept) => kept,
        // Samples of one moment have no curve.
        None if samples.len() > 256 => &samples[..1],
        None => samples,
    };
    let line = line.iter();
    let line = line.map(|[time, value]| {
        let at = vec2(share(*time, start, end), 1.0 - share(*value, low, high));
        area.min + at * area.size()
    });
    let tint = color(lunco_viz::signal::color_for_signal(
        theme,
        &data.signal_path,
    ));
    let line = shape(DiagramOutline::Line, line.collect(), tint, 1.5);
    picture.shapes.push(line);

    let font = size.y * TEXT;
    let name = data.signal_path.rsplit('.').next().unwrap_or_default();
    let width = area.width() * 0.48;
    let mut corner = |text: String, x: f32, y: f32| {
        picture.texts.push(RuntimeUiPictureText {
            text,
            color: ink,
            center: vec2(x, y),
            justify: Justify::Center,
            axis: Vec2::X,
            font,
            width: Some(width),
        });
    };
    let [left, right] = [area.min.x + width * 0.5, area.max.x - width * 0.5];
    let [top, bottom] = [area.min.y + font * 0.5, area.max.y - font * 0.5];
    corner(format!("{name}: {}", engineering(high)), left, top);
    corner(format!("{name}: {}", engineering(low)), left, bottom);
    corner(format!("t: {} s", engineering(end)), right, bottom);
    picture
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_curve_fills_its_area_and_a_plot_without_samples_has_none() {
        let theme = lunco_theme::Theme::default();
        let look = Look {
            theme: &theme,
            palette: theme.modelica_icons.clone(),
            values: &default(),
            zoom: None,
        };
        let data = PlotNodeData {
            signal_path: "tank.level".to_owned(),
            ..default()
        };
        let size = vec2(60.0, 40.0);
        let empty = curve(size, &data, &[], &look);
        assert_eq!((empty.shapes.len(), empty.texts.len()), (1, 1));

        let samples = [[0.0, 1.0], [1.0, 3.0], [2.0, 2.0]];
        let full = curve(size, &data, &samples, &look);
        let line = &full.shapes.last().unwrap().points;
        let [top, bottom] = [2.0 * 2.0 + 40.0 * TITLE, 38.0];
        assert_eq!(line[0], vec2(2.0, bottom));
        assert_eq!(line[1], vec2(30.0, top));
        assert_eq!(line[2], vec2(58.0, (top + bottom) * 0.5));
        assert_eq!(full.texts[1].text, "level: 3.00");
    }
}
