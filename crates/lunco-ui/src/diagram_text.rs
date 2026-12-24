//! The text of a [`Diagram`](super::diagram::Diagram): that of its nodes' HTML
//! and pictures, the names of ports and the texts on wires.
//!
//! All text of one colour is one element of the interface: a list of placed
//! glyphs. The glyphs of a text are rasterized at its size on screen once the
//! zoom rests, by an element that lives for one layout. Until then the view
//! scales what is there.

use super::diagram::{Diagram, PORT_LABEL_GAP, number, text};
use super::diagram_draw::{Drawing, near, snap};
use super::*;
use bevy::ecs::system::SystemParam;
use bevy::text::{ComputedTextBlock, FontSize, PositionedGlyph, RemSize, TextLayoutInfo};
use bevy::ui::{ComputedUiRenderTargetInfo, UiTransform, Val2};
use lunco_canvas::{Pos, Rect as WorldRect};
use std::sync::Arc;

/// The smallest size text is drawn at, in logical pixels: a label that would be
/// smaller keeps this size.
const MIN_LEGIBLE_TEXT_PX: f32 = 8.0;
/// Text that would be smaller than this is not drawn.
pub(super) const HIDE_LABEL_BELOW_PX: f32 = 4.0;

/// Largest rasterized font size in physical pixels; bigger text is scaled up.
const MAX_FONT_PX: f32 = 160.0;
/// Zoom below which the texts on wires are not shown.
const WIRE_LABEL_ZOOM: f32 = 0.35;
/// Texts rasterized in one frame.
const RASTERS_PER_FRAME: usize = 64;
/// Step of the size of the element that holds glyphs, in physical pixels.
const BOX_STEP: f32 = 64.0;
/// Elements kept to lay out the next changed texts.
const IDLE: usize = 16;
/// Frames after which a text without glyphs is taken as empty.
const RASTER_FRAMES: u8 = 30;
/// Frames that changed texts wait for their glyphs before the others show.
const PATIENCE: u8 = 6;

/// A text and where it is.
#[derive(Clone, Debug)]
pub(super) struct DrawnText {
    pub(super) text: String,
    pub(super) font: TextFont,
    pub(super) color: Color,
    pub(super) layout: TextLayout,
    /// The place in diagram units, from the node's corner or the diagram's origin.
    pub(super) at: Vec2,
    /// The part of the text that lies on it: 0 is its left or top edge, 1 the
    /// right or bottom one.
    pub(super) anchor: Vec2,
    /// The size its lines were broken for. `None` for a single line.
    pub(super) size: Option<Vec2>,
    /// Font size in diagram units.
    pub(super) source_px: f32,
    /// Width in diagram units that a longer text is made smaller for.
    pub(super) fit: Option<f32>,
    /// It is turned around `at`.
    pub(super) turn: Rot2,
    /// Size on screen below which it is not shown.
    pub(super) least: f32,
}

impl DrawnText {
    /// Font size in diagram units, and whether it is known to fit.
    fn size(&self, texts: &Texts) -> (f32, bool) {
        let Some(room) = self.fit else {
            return (self.source_px, true);
        };
        let width = texts.widths.get(&self.text);
        let fitting = width.map(|width| room / width.max(f32::EPSILON));
        let size = fitting.map_or(self.source_px, |size| size.min(self.source_px));
        (size, fitting.is_some())
    }

    /// Rasterized font size in logical pixels at a zoom, and the remaining scale.
    pub(super) fn shown(&self, texts: &Texts, zoom: f32, ratio: f32) -> (f32, f32) {
        Self::raster(self.size(texts).0 * zoom, ratio)
    }

    fn raster(font_px: f32, ratio: f32) -> (f32, f32) {
        let wanted = font_px * ratio;
        let scale = (wanted / MAX_FONT_PX).max(1.0);
        (wanted.round().clamp(1.0, MAX_FONT_PX) / ratio, scale)
    }
}

/// What decides the glyphs of a text.
#[derive(PartialEq)]
struct Setting {
    font: TextFont,
    justify: Justify,
    linebreak: LineBreak,
    width: Option<f32>,
}

struct Glyphs {
    /// Physical pixels.
    size: Vec2,
    glyphs: Vec<PositionedGlyph>,
}

/// The glyphs of a text in one setting, or the element laying them out.
struct Raster {
    setting: Setting,
    glyphs: Result<Arc<Glyphs>, Entity>,
    age: u8,
    used: bool,
}

/// An element styled like a kind of text, to take its font and colour from.
struct Sample {
    text: Entity,
    look: Option<(TextFont, Color)>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum SampleOf {
    /// The ports of a kind of node.
    Ports(String),
    /// The pictures of a kind of node.
    Pictures(String),
    /// The wires of a colour, active or not.
    Wires([u8; 4], bool),
}

/// What a diagram has written.
pub(super) struct Texts {
    /// A text, or where it is, changed.
    pub(super) stale: bool,
    /// Texts on wires changed, or where they are.
    pub(super) wires_stale: bool,
    /// Nodes have ports to be named.
    pub(super) names_due: bool,
    layer: Entity,
    /// The elements holding the glyphs, each with its scale at `zoom`.
    written: Vec<(Entity, f32)>,
    zoom: f32,
    /// Zoom that the elements are scaled to.
    scaled: f32,
    /// The part of the diagram whose texts are written.
    area: WorldRect,
    rasters: HashMap<String, Vec<Raster>>,
    /// Elements that laid out a text and wait for the next one.
    idle: Vec<Entity>,
    /// Some of them are not laid out yet.
    rastering: bool,
    /// Nothing more can be done for the changed texts until they are.
    awaiting: bool,
    /// Widths of the texts that have to fit, for a font size of 1.
    widths: HashMap<String, f32>,
    waited: u8,
    samples: HashMap<SampleOf, Sample>,
    wires: Vec<DrawnText>,
}

impl Texts {
    pub(super) fn new(layer: Entity) -> Self {
        Self {
            stale: true,
            wires_stale: true,
            names_due: true,
            layer,
            written: default(),
            zoom: 1.0,
            scaled: 1.0,
            area: WorldRect::from_min_max(Pos::new(0.0, 0.0), Pos::new(0.0, 0.0)),
            rasters: default(),
            idle: default(),
            rastering: false,
            awaiting: false,
            widths: default(),
            waited: 0,
            samples: default(),
            wires: default(),
        }
    }

    /// Rasterize everything again.
    pub(super) fn forget(&mut self, commands: &mut Commands) {
        for raster in self.rasters.drain().flat_map(|(_, rasters)| rasters) {
            if let Err(entity) = raster.glyphs {
                commands.entity(entity).try_despawn();
            }
        }
        self.widths.clear();
        self.stale = true;
    }

    /// The font and colour of a kind of text, once its style is known.
    fn sample(&mut self, commands: &mut Commands, of: SampleOf) -> Option<&(TextFont, Color)> {
        let layer = self.layer;
        let sample = self.samples.entry(of.clone()).or_insert_with(|| {
            let hidden = Node {
                position_type: PositionType::Absolute,
                ..default()
            };
            let mut root =
                commands.spawn((hidden, Visibility::Hidden, Pickable::IGNORE, ChildOf(layer)));
            let label = match of {
                SampleOf::Pictures(_) => "diagram-picture-text",
                _ => "diagram-port-label",
            };
            let words = (Text::default(), TextLayout::no_wrap(), Pickable::IGNORE);
            let text = match of {
                SampleOf::Ports(kind) | SampleOf::Pictures(kind) => {
                    root.insert(ClassList::new(&format!("diagram-node diagram-node-{kind}")));
                    let root = root.id();
                    let label = ClassList::new(label);
                    commands.spawn((words, label, ChildOf(root))).id()
                }
                SampleOf::Wires(color, active) => {
                    let color = egui::Color32::from_rgba_unmultiplied(
                        color[0], color[1], color[2], color[3],
                    );
                    let mut style = InlineStyle::default();
                    style.set("--ui-color".to_owned(), css_color(color));
                    let active = if active { " active" } else { "" };
                    let label = ClassList::new(&format!("diagram-wire-label{active}"));
                    let root = root.id();
                    commands.spawn((words, label, style, ChildOf(root))).id()
                }
            };
            Sample { text, look: None }
        });
        sample.look.as_ref()
    }
}

/// An element holding the glyphs of texts of one colour.
#[derive(Component)]
pub(super) struct Lettering;

type LetteringParts = (
    &'static mut Node,
    &'static mut UiTransform,
    &'static mut TextColor,
    &'static mut TextLayoutInfo,
);

#[derive(SystemParam)]
pub(super) struct Written<'w, 's> {
    commands: Commands<'w, 's>,
    rem: Res<'w, RemSize>,
    looks: Query<'w, 's, (&'static TextFont, &'static TextColor), Without<Lettering>>,
    layouts: Query<'w, 's, &'static TextLayoutInfo, Without<Lettering>>,
    lettering: Query<'w, 's, LetteringParts, With<Lettering>>,
}

/// Write the texts of each diagram.
pub(super) fn write_texts(
    mut diagrams: Query<(&mut Diagram, &ComputedNode, &ComputedUiRenderTargetInfo)>,
    mut written: Written,
) {
    for (mut diagram, computed, target) in &mut diagrams {
        // Writing does not change the diagram, so it must not wake its readers.
        let diagram = diagram.bypass_change_detection();
        // Nothing is laid out in a hidden diagram.
        if computed.is_empty() || !diagram.drawing.fitted() {
            continue;
        }
        let mut restyled = HashSet::new();
        for (of, sample) in &mut diagram.drawing.texts.samples {
            let Ok((font, color)) = written.looks.get(sample.text) else {
                continue;
            };
            let known = sample.look.as_ref();
            if known.is_none_or(|(known, shade)| known != font || *shade != color.0) {
                sample.look = Some((font.clone(), color.0));
                restyled.insert(of.clone());
            }
        }
        name_ports(diagram, &mut written, target, &restyled);
        let wires_restyled = restyled.iter().any(|of| matches!(of, SampleOf::Wires(..)));
        if diagram.drawing.texts.wires_stale || wires_restyled {
            label_wires(diagram, &mut written, target);
        }
        let view = diagram.view_rect();
        let ratio = target.scale_factor();
        let made = diagram.drawing.zoom_made();
        let zoom = diagram.viewport.zoom;
        let texts = &mut diagram.drawing.texts;
        let rastering = std::mem::take(&mut texts.rastering);
        for raster in texts.rasters.values_mut().flatten().filter(|_| rastering) {
            let Err(entity) = raster.glyphs else {
                continue;
            };
            raster.age += 1;
            let layout = written.layouts.get(entity).ok();
            let laid_out = layout.filter(|layout| !layout.glyphs.is_empty());
            if laid_out.is_none() && raster.age < RASTER_FRAMES {
                texts.rastering = true;
                continue;
            }
            raster.glyphs = Ok(Arc::new(Glyphs {
                size: laid_out.map_or(Vec2::ZERO, |layout| layout.size),
                glyphs: laid_out.map_or(Vec::new(), |layout| layout.glyphs.clone()),
            }));
            if texts.idle.len() < IDLE {
                texts.idle.push(entity);
            } else {
                written.commands.entity(entity).try_despawn();
            }
        }
        let covered = texts.area.min.x <= view.min.x
            && texts.area.min.y <= view.min.y
            && texts.area.max.x >= view.max.x
            && texts.area.max.y >= view.max.y;
        let awaiting = texts.awaiting && texts.rastering && texts.waited < PATIENCE;
        if awaiting {
            texts.waited += 1;
        } else if texts.stale || !covered || texts.zoom != made {
            write(diagram, &mut written, view, made, ratio);
        }
        let texts = &mut diagram.drawing.texts;
        if texts.scaled != zoom {
            texts.scaled = zoom;
            for (entity, scale) in &texts.written {
                if let Ok((_, mut transform, ..)) = written.lettering.get_mut(*entity) {
                    transform.scale = Vec2::splat(scale * zoom / texts.zoom);
                }
            }
        }
    }
}

/// The names of the ports and the texts of the pictures of the nodes whose
/// ports, picture, size or style changed.
fn name_ports(
    diagram: &mut Diagram,
    written: &mut Written,
    target: &ComputedUiRenderTargetInfo,
    restyled: &HashSet<SampleOf>,
) {
    if !diagram.drawing.texts.names_due && restyled.is_empty() {
        return;
    }
    diagram.drawing.texts.names_due = false;
    for (id, node) in &mut diagram.nodes {
        // Building it makes its names due again.
        if !node.built {
            continue;
        }
        let kind = || node.kind.clone();
        if !node.names_due
            && !restyled.contains(&SampleOf::Ports(kind()))
            && !restyled.contains(&SampleOf::Pictures(kind()))
        {
            continue;
        }
        let Some(width) = diagram.scene.node(*id).map(|node| node.rect.width()) else {
            continue;
        };
        let texts = &mut diagram.drawing.texts;
        let mut names = Vec::new();
        // Both styles are asked for at once: they are known on the next frame.
        let named = node
            .ports
            .iter()
            .any(|port| !text(port, "label").is_empty());
        let port_look = named.then(|| {
            let look = texts.sample(&mut written.commands, SampleOf::Ports(kind()));
            look.cloned()
        });
        let lettered = !node.icon_texts.is_empty();
        let picture_look = lettered.then(|| {
            let look = texts.sample(&mut written.commands, SampleOf::Pictures(kind()));
            look.cloned()
        });
        if matches!(port_look, Some(None)) || matches!(picture_look, Some(None)) {
            texts.names_due = true;
            continue;
        }
        if let Some(Some((font, _))) = picture_look {
            names.extend(node.icon_texts.iter().map(|part| DrawnText {
                text: part.text.clone(),
                font: font.clone(),
                color: part.color,
                layout: TextLayout::new(part.justify, LineBreak::NoWrap),
                at: part.center,
                anchor: Vec2::splat(0.5),
                size: None,
                source_px: part.font,
                fit: part.width,
                turn: Rot2::from_sin_cos(part.axis.y, part.axis.x),
                least: HIDE_LABEL_BELOW_PX,
            }));
        }
        let port_look = port_look.flatten().map(|(font, color)| {
            let source_px = font.font_size.eval(target.logical_size(), *written.rem);
            (font, color, source_px)
        });
        names.extend(node.ports.iter().filter_map(|port| {
            let (font, color, source_px) = port_look.as_ref()?;
            let label = Some(text(port, "label")).filter(|label| !label.is_empty())?;
            let (x, y) = (number(port, "x")?, number(port, "y")?);
            let left = x < width * 0.5;
            Some(DrawnText {
                text: label.to_owned(),
                font: font.clone(),
                color: *color,
                layout: TextLayout::no_wrap(),
                at: vec2(
                    if left {
                        x + PORT_LABEL_GAP
                    } else {
                        x - PORT_LABEL_GAP
                    },
                    y,
                ),
                anchor: vec2(if left { 0.0 } else { 1.0 }, 0.5),
                size: None,
                source_px: *source_px,
                fit: None,
                turn: Rot2::IDENTITY,
                least: MIN_LEGIBLE_TEXT_PX,
            })
        }));
        texts.stale |= !names.is_empty() || !node.names.is_empty();
        node.names = names;
        node.names_due = false;
    }
}

fn label_wires(diagram: &mut Diagram, written: &mut Written, target: &ComputedUiRenderTargetInfo) {
    let labels = diagram.wire_labels();
    let texts = &mut diagram.drawing.texts;
    texts.wires_stale = false;
    texts.stale = true;
    texts.wires.clear();
    for (_, at, color, text, active) in labels {
        let of = SampleOf::Wires(color.to_srgba().to_u8_array(), active);
        // Its style is known on the next frame, which comes back here.
        let Some((font, color)) = texts.sample(&mut written.commands, of).cloned() else {
            continue;
        };
        texts.wires.push(DrawnText {
            text,
            source_px: font.font_size.eval(target.logical_size(), *written.rem),
            font,
            color,
            layout: TextLayout::no_wrap(),
            at: vec2(at.x, at.y),
            anchor: Vec2::splat(0.5),
            size: None,
            fit: None,
            turn: Rot2::IDENTITY,
            least: 0.0,
        });
    }
}

/// Place the glyphs of every text in and around the view, once all have been
/// rasterized for the zoom.
fn write(diagram: &mut Diagram, written: &mut Written, view: WorldRect, zoom: f32, ratio: f32) {
    let Diagram {
        scene,
        nodes,
        drawing: Drawing { texts, .. },
        ..
    } = diagram;
    let in_nodes = nodes.iter().filter(|(_, node)| node.html.ready);
    let in_nodes = in_nodes.filter_map(|(id, node)| Some((scene.node(*id)?.rect, node)));
    let in_nodes = in_nodes
        .filter(|(rect, node)| near(node.around(*rect), view, true))
        .flat_map(|(rect, node)| {
            let corner = vec2(rect.min.x, rect.min.y);
            let texts = node.html.texts.iter().chain(&node.names);
            texts.map(move |text| (corner, text))
        });
    let on_wires = texts.wires.iter().filter(|text| {
        let at = Pos::new(text.at.x, text.at.y);
        zoom >= WIRE_LABEL_ZOOM && near(WorldRect::from_min_max(at, at), view, true)
    });
    let on_wires = on_wires.map(|text| (Vec2::ZERO, text));

    let mut groups: Vec<((Color, f32, Rot2), Vec<PositionedGlyph>)> = Vec::new();
    let (mut missing, mut started) = (0, 0);
    for (corner, text) in in_nodes.chain(on_wires) {
        let (source_px, measured) = text.size(texts);
        if source_px * zoom < text.least {
            continue;
        }
        let (font_px, scale) = DrawnText::raster(source_px * zoom, ratio);
        let size = text.size.map(|size| size * font_px / source_px);
        let setting = Setting {
            font: TextFont {
                font_size: FontSize::Px(font_px),
                ..text.font.clone()
            },
            justify: text.layout.justify,
            linebreak: text.layout.linebreak,
            // Whole physical pixels: a slightly wider box keeps the breaks.
            width: size.map(|size| ((size.x * ratio).ceil() + 1.0) / ratio),
        };
        if !texts.rasters.contains_key(&text.text) {
            texts.rasters.insert(text.text.clone(), Vec::new());
        }
        let Some(known) = texts.rasters.get_mut(&text.text) else {
            continue;
        };
        let raster = match known.iter().position(|raster| raster.setting == setting) {
            Some(index) => &mut known[index],
            None if started == RASTERS_PER_FRAME => {
                missing += 1;
                continue;
            }
            None => {
                started += 1;
                texts.rastering = true;
                let content = (
                    Node {
                        position_type: PositionType::Absolute,
                        width: setting.width.map_or(Val::Auto, px),
                        ..default()
                    },
                    Text::new(text.text.clone()),
                    setting.font.clone(),
                    text.layout,
                );
                let element = match texts.idle.pop() {
                    // The glyphs of the last text are not those of this one.
                    Some(entity) => {
                        let mut element = written.commands.entity(entity);
                        element.insert((content, TextLayoutInfo::default()));
                        entity
                    }
                    None => {
                        let element = written.commands.spawn((
                            content,
                            Visibility::Hidden,
                            Pickable::IGNORE,
                            // Its look is a copy; the page's font must not replace it.
                            Styled::Block,
                            ChildOf(texts.layer),
                        ));
                        element.id()
                    }
                };
                known.push(Raster {
                    setting,
                    glyphs: Err(element),
                    age: 0,
                    used: true,
                });
                missing += 1;
                continue;
            }
        };
        raster.used = true;
        let Ok(raster) = &raster.glyphs else {
            missing += 1;
            continue;
        };
        if !measured {
            // The next frame rasterizes it at the size that fits.
            let width = raster.size.x / ratio / font_px;
            texts.widths.insert(text.text.clone(), width);
            missing += 1;
            continue;
        }
        let size = size.unwrap_or(raster.size / ratio) * scale;
        // An element is turned around the diagram's origin, too.
        let at = text.turn.inverse() * ((corner + text.at) * zoom);
        let place = snap(at - size * text.anchor, ratio);
        let place = place * ratio / scale;
        let look = (text.color, scale, text.turn);
        let group = match groups.iter().position(|(known, _)| *known == look) {
            Some(index) => &mut groups[index],
            None => {
                groups.push((look, Vec::new()));
                let last = groups.len() - 1;
                &mut groups[last]
            }
        };
        group
            .1
            .extend(raster.glyphs.iter().map(|glyph| PositionedGlyph {
                position: glyph.position + place,
                section_index: 0,
                ..glyph.clone()
            }));
    }
    texts.awaiting = started < RASTERS_PER_FRAME;
    if missing > 0 && texts.waited < PATIENCE {
        texts.waited += 1;
        texts.stale = true;
        return;
    }
    texts.stale = missing > 0;
    texts.waited = 0;
    (texts.zoom, texts.scaled) = (zoom, f32::NAN);
    let margin = vec2(view.width(), view.height()) * 0.4;
    texts.area = WorldRect::from_min_max(
        Pos::new(view.min.x - margin.x, view.min.y - margin.y),
        Pos::new(view.max.x + margin.x, view.max.y + margin.y),
    );
    // Glyphs no text used this time are not kept.
    texts.rasters.retain(|_, rasters| {
        rasters.retain_mut(|raster| {
            let used = std::mem::take(&mut raster.used);
            if !used && let Err(entity) = raster.glyphs {
                written.commands.entity(entity).try_despawn();
            }
            used
        });
        !rasters.is_empty()
    });

    for (entity, _) in texts.written.drain(groups.len().min(texts.written.len())..) {
        written.commands.entity(entity).try_despawn();
    }
    for (index, ((color, scale, turn), mut glyphs)) in groups.into_iter().enumerate() {
        // Glyphs of one image are drawn together.
        glyphs.sort_by_key(|glyph| glyph.atlas_info.texture);
        // Scaling keeps an element's middle in place, so that is the diagram's
        // origin. The box reaches every glyph: an element whose box is out of
        // view is not drawn.
        let half = glyphs.iter().fold(Vec2::ONE, |half, glyph| {
            half.max(glyph.position.abs() + glyph.atlas_info.rect.half_size())
        });
        // In steps, as a new size costs a layout of the whole surface.
        let half = (half / BOX_STEP).ceil() * BOX_STEP;
        for glyph in &mut glyphs {
            glyph.position += half;
        }
        let node = Node {
            position_type: PositionType::Absolute,
            left: px(-half.x / ratio),
            top: px(-half.y / ratio),
            width: px(2.0 * half.x / ratio),
            height: px(2.0 * half.y / ratio),
            ..default()
        };
        let layout = TextLayoutInfo {
            scale_factor: ratio,
            glyphs,
            ..default()
        };
        let transform = UiTransform {
            translation: Val2::ZERO,
            scale: Vec2::splat(scale),
            rotation: turn,
        };
        match texts.written.get_mut(index) {
            Some((entity, by)) => {
                *by = scale;
                if let Ok(mut parts) = written.lettering.get_mut(*entity) {
                    parts.0.set_if_neq(node);
                    parts.1.set_if_neq(transform);
                    parts.2.set_if_neq(TextColor(color));
                    *parts.3 = layout;
                }
            }
            None => {
                let element = written.commands.spawn((
                    node,
                    LayoutConfig {
                        use_rounding: false,
                    },
                    transform,
                    TextColor(color),
                    ComputedTextBlock::default(),
                    layout,
                    Lettering,
                    Pickable::IGNORE,
                    Styled::Block,
                    ChildOf(texts.layer),
                ));
                texts.written.push((element.id(), scale));
            }
        }
    }
}
