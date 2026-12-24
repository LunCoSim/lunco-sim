//! What an API edit added flashes for a moment, and the camera goes there.
//!
//! The queues are in [`crate::canvas_feedback`]; the scene shows a new
//! component only after its projection, so an entry waits for it.

use std::time::Duration;

use bevy::prelude::*;
use lunco_canvas::Scene;
use lunco_ui::{DiagramOutline, DiagramShape, RuntimeUiPicture, RuntimeUiPictureText};
use web_time::Instant;

use super::drops::Held;
use super::pictures::shape;
use super::rows::{find_node, wire_data};
use super::{CanvasDiagramState, ICON_W};
use crate::canvas_feedback::{PendingApiConnectionQueue, PendingApiFocusQueue};

/// Edits closer together than this are shown as one.
const BATCH_WINDOW: Duration = Duration::from_millis(200);
/// A component that has not appeared by then never will: its edit was refused
/// or it was renamed.
const FOCUS_TIMEOUT: Duration = Duration::from_secs(5);
/// Between the starts of two flashes of one batch.
const STAGGER: Duration = Duration::from_millis(250);
/// Rings around a component, the distance between them in diagram units, and
/// how much weaker each is.
const RINGS: usize = 4;
const RING_STEP: f32 = 1.0;
const RING_FADE: f32 = 0.22;
const STRENGTH: f32 = 0.65;
/// Size of the name of a held component, in diagram units.
const HELD_NAME: f32 = 4.0;
const WIRE_COLOR: Color = Color::srgb(1.0, 0.77, 0.235);

/// What flashes, by what it is called in the source, so it outlasts a new
/// projection.
#[derive(Clone, Debug, PartialEq)]
pub enum Flashing {
    Component(String),
    Wire { from: String, to: String },
}

#[derive(Clone, Debug)]
pub struct Pulse {
    pub what: Flashing,
    pub started: Instant,
    pub duration: Duration,
}

impl Pulse {
    /// How strong the flash is, or `None` once it is over.
    fn strength(&self, now: Instant) -> Option<f32> {
        let Some(age) = now.checked_duration_since(self.started) else {
            return Some(0.0);
        };
        let share = age.as_secs_f32() / self.duration.as_secs_f32().max(1.0e-3);
        (share < 1.0).then(|| 1.0 - share.powi(4))
    }
}

/// The flashes of this moment and the component held over the diagram, over the
/// whole diagram.
pub(super) fn picture(
    pulses: &mut Vec<Pulse>,
    scene: &Scene,
    held: Option<&Held>,
    accent: Color,
) -> RuntimeUiPicture {
    let mut shapes = Vec::new();
    if !pulses.is_empty() {
        let now = Instant::now();
        pulses.retain(|pulse| pulse.strength(now).is_some());
        for pulse in pulses {
            let strength = pulse.strength(now).unwrap_or_default();
            flash(&mut shapes, &pulse.what, scene, accent, strength);
        }
    }
    let mut texts = Vec::new();
    if let Some(held) = held {
        let center = vec2(held.at.x, held.at.y);
        let half = Vec2::splat(ICON_W * 0.5);
        let points = vec![center, half, Vec2::X, Vec2::ONE];
        let mut frame = shape(DiagramOutline::Box, points, accent, 1.5);
        frame.fill = accent.with_alpha(0.2);
        shapes.push(frame);
        texts.push(RuntimeUiPictureText {
            text: held.name.clone(),
            color: accent,
            center: center + vec2(0.0, half.y + HELD_NAME),
            justify: Justify::Center,
            axis: Vec2::X,
            font: HELD_NAME,
            width: None,
        });
    }
    RuntimeUiPicture {
        shapes,
        texts,
        ..default()
    }
}

fn flash(
    shapes: &mut Vec<DiagramShape>,
    what: &Flashing,
    scene: &Scene,
    accent: Color,
    strength: f32,
) {
    match what {
        Flashing::Component(name) => {
            let Some((_, node)) = find_node(scene, name) else {
                return;
            };
            let center = node.rect.center();
            let half = vec2(node.rect.width(), node.rect.height()) * 0.5;
            for ring in 0..RINGS {
                let half = half + Vec2::splat(RING_STEP * (ring + 1) as f32);
                let alpha = strength * STRENGTH * (1.0 - ring as f32 * RING_FADE);
                let points = vec![vec2(center.x, center.y), half, Vec2::X, Vec2::ONE];
                let color = accent.with_alpha(alpha);
                shapes.push(shape(DiagramOutline::Box, points, color, 2.0));
            }
        }
        Flashing::Wire { from, to } => {
            let mut wires = scene.edges().map(|(_, edge)| edge);
            let wire = wires.find(|edge| {
                wire_data(edge).is_some_and(|data| {
                    let ends = [data.source_path.as_str(), data.target_path.as_str()];
                    ends == [from, to] || ends == [to, from]
                })
            });
            let Some(edge) = wire else { return };
            let Some((start, end)) = scene.edge_endpoint_positions(edge) else {
                return;
            };
            let points = [start].into_iter().chain(edge.waypoints.iter().copied());
            let points = points.chain([end]).map(|at| vec2(at.x, at.y)).collect();
            let color = WIRE_COLOR.with_alpha(strength);
            shapes.push(shape(DiagramOutline::Line, points, color, 5.0));
        }
    }
}

pub fn drive_pending_api_connections(
    mut queue: ResMut<PendingApiConnectionQueue>,
    mut state: ResMut<CanvasDiagramState>,
) {
    if queue.0.is_empty() {
        return;
    }
    let now = Instant::now();
    for entry in queue.0.drain(..) {
        if entry.animation_ms == 0 || now.duration_since(entry.queued_at) > FOCUS_TIMEOUT {
            continue;
        }
        let what = Flashing::Wire {
            from: format!("{}.{}", entry.from_component, entry.from_port),
            to: format!("{}.{}", entry.to_component, entry.to_port),
        };
        for (_, doc, tab) in state.iter_mut() {
            if doc == entry.doc {
                tab.pulses.push(Pulse {
                    what: what.clone(),
                    started: now,
                    duration: Duration::from_millis(entry.animation_ms.into()),
                });
            }
        }
    }
}

/// Flash the added components and fit the diagram, once for a whole batch: the
/// camera would otherwise jump from one to the next.
pub fn drive_pending_api_focus(
    mut queue: ResMut<PendingApiFocusQueue>,
    mut state: ResMut<CanvasDiagramState>,
) {
    let Some(latest) = queue.0.last() else {
        return;
    };
    let now = Instant::now();
    if now.duration_since(latest.queued_at) < BATCH_WINDOW {
        return;
    }
    let shown = |entry: &crate::canvas_feedback::PendingApiFocus| {
        let tab = state.get_for_doc(entry.doc);
        tab.is_some_and(|tab| find_node(&tab.canvas.scene, &entry.name).is_some())
    };
    let waiting = queue.0.iter().any(|entry| {
        let open = state.get_for_doc(entry.doc).is_some();
        open && !shown(entry) && now.duration_since(entry.queued_at) <= FOCUS_TIMEOUT
    });
    if waiting {
        return;
    }
    let added: Vec<_> = queue
        .0
        .iter()
        .filter(|entry| shown(entry))
        .cloned()
        .collect();
    queue.0.clear();
    for (_, doc, tab) in state.iter_mut() {
        let added = added.iter().filter(|entry| entry.doc == doc);
        for (index, entry) in added.enumerate() {
            if entry.animation_ms > 0 {
                tab.pulses.push(Pulse {
                    what: Flashing::Component(entry.name.clone()),
                    started: now + STAGGER * index as u32,
                    duration: Duration::from_millis(entry.animation_ms.into()),
                });
            }
            tab.pending_fit = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flash_starts_late_fades_and_ends() {
        let start = Instant::now() + Duration::from_secs(10);
        let pulse = Pulse {
            what: Flashing::Component("tank".to_owned()),
            started: start,
            duration: Duration::from_secs(1),
        };
        assert_eq!(pulse.strength(start - Duration::from_secs(1)), Some(0.0));
        assert_eq!(pulse.strength(start), Some(1.0));
        let half = pulse.strength(start + Duration::from_millis(500)).unwrap();
        assert!((half - 0.9375).abs() < 1.0e-4);
        assert_eq!(pulse.strength(start + Duration::from_secs(1)), None);
    }
}
