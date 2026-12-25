//! UI test commands: find runtime UI nodes by element id or label, read their
//! text, press and type through the real input path, and report layout faults.
//!
//! `InspectRuntimeUiNodes` lists the buttons, inputs, selects, checkboxes,
//! sliders, menus, colours, text and identified nodes of every mounted surface, with their logical window
//! rectangle, and reports text that does not fit its box, controls that
//! overlap and controls outside the window. `PressRuntimeUiNode` and
//! `TypeRuntimeUiNode` resolve one control and queue native pointer and
//! keyboard events at its centre through `InjectWindowInput`, one per frame,
//! so the press is picked and dispatched exactly as a user's would be. A
//! control that cannot be pressed fails with a distinct reason prefix:
//! `not-found`, `ambiguous`, `hidden`, `disabled` or `unreachable`.

use super::*;
use bevy::ui::{CalculatedClip, ComputedNode, InteractionDisabled, UiGlobalTransform};
use bevy::window::PrimaryWindow;
use lunco_controller::{
    InjectWindowInput, WindowInputEvent, WindowInputState, WindowPointerButton,
};
use std::collections::VecDeque;

/// List runtime UI nodes and layout faults. `surface` limits the list to one
/// surface id; empty lists every mounted surface.
#[lunco_core::Command(default, window)]
pub struct InspectRuntimeUiNodes {
    pub surface: String,
}

/// Press a button, select, checkbox, slider, menu or colour by element `id` or exact
/// `label`, with the real pointer at its centre. `surface` narrows the search to
/// one surface id.
#[lunco_core::Command(default, window)]
pub struct PressRuntimeUiNode {
    pub surface: String,
    pub id: String,
    pub label: String,
}

/// Scroll the row `key` of a keyed collection into view. A list with a
/// `row_height` builds only the rows near the view, so the controls of another
/// row can be inspected and pressed only after this. `surface` names the list's
/// surface and `source` its data source.
#[lunco_core::Command(default, window)]
pub struct RevealRuntimeUiRow {
    pub surface: String,
    pub source: String,
    pub key: String,
}

/// Click a text input by element `id` or exact `label` and type `text` into
/// it, one native key press per character. The text is appended.
#[lunco_core::Command(default, window)]
pub struct TypeRuntimeUiNode {
    pub surface: String,
    pub id: String,
    pub label: String,
    pub text: String,
}

/// Native input waiting to be delivered, one event per frame.
#[derive(Resource, Default)]
pub(super) struct RuntimeUiProbeInput(VecDeque<WindowInputEvent>);
impl lunco_core::SceneResource for RuntimeUiProbeInput {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Button,
    Select,
    Checkbox,
    Slider,
    Menu,
    Color,
    Chart,
    Input,
    Text,
    Node,
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Self::Button => "button",
            Self::Select => "select",
            Self::Checkbox => "checkbox",
            Self::Slider => "slider",
            Self::Menu => "menu",
            Self::Color => "color",
            Self::Chart => "chart",
            Self::Input => "input",
            Self::Text => "text",
            Self::Node => "node",
        }
    }

    fn control(self) -> bool {
        !matches!(self, Self::Text | Self::Node)
    }
}

struct ProbeNode {
    entity: Entity,
    surface: String,
    id: String,
    role: Role,
    label: String,
    text: String,
    /// Logical window rectangle.
    rect: Rect,
    visible: bool,
    enabled: bool,
    focused: bool,
    interactive: bool,
    /// Visible part after ancestor clipping, in logical window units.
    clip: Option<Rect>,
    /// Laid-out text larger than its node.
    overflows: bool,
}

#[derive(bevy::ecs::system::SystemParam)]
struct ProbeView<'w, 's> {
    roots: Query<'w, 's, (Entity, &'static RuntimeUiSurface, &'static Visibility)>,
    nodes: Query<
        'w,
        's,
        (
            &'static ComputedNode,
            &'static UiGlobalTransform,
            &'static InheritedVisibility,
            Option<&'static UiId>,
            Option<&'static Tags>,
            Option<&'static CalculatedClip>,
            Option<&'static EditableText>,
            Option<&'static Text>,
            Option<&'static bevy::text::TextLayoutInfo>,
            Has<RuntimeUiPressCallbacks>,
            Has<InteractionDisabled>,
            Has<choice::RuntimeUiChoiceOption>,
            Option<&'static controls::RuntimeUiControl>,
            Option<&'static controls::RuntimeUiPartName>,
        ),
    >,
    children: Query<'w, 's, &'static Children>,
    parents: Query<'w, 's, &'static ChildOf>,
    texts: Query<'w, 's, &'static Text>,
    spans: Query<'w, 's, &'static TextSpan>,
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    focus: Res<'w, bevy::input_focus::InputFocus>,
}

impl ProbeView<'_, '_> {
    fn window(&self) -> Option<(Vec2, f32)> {
        let window = self.windows.single().ok()?;
        Some((
            Vec2::new(window.width(), window.height()),
            window.scale_factor(),
        ))
    }

    fn collect(&self, only: &str) -> Vec<ProbeNode> {
        let scale = self.window().map_or(1.0, |(_, scale)| scale);
        let mut out = Vec::new();
        for (root, surface, visibility) in &self.roots {
            if !surface.mounted || (!only.is_empty() && surface.layout_id != only) {
                continue;
            }
            let surface_visible = *visibility == Visibility::Visible;
            for entity in std::iter::once(root).chain(self.children.iter_descendants(root)) {
                let Ok((
                    computed,
                    transform,
                    inherited,
                    id,
                    tags,
                    clip,
                    editable,
                    text,
                    layout,
                    pressable,
                    disabled,
                    option,
                    control,
                    part,
                )) = self.nodes.get(entity)
                else {
                    continue;
                };
                let role = if let Some(control) = control {
                    match control.kind {
                        controls::ControlKind::Checkbox => Role::Checkbox,
                        controls::ControlKind::Slider => Role::Slider,
                        controls::ControlKind::Select => Role::Select,
                        controls::ControlKind::Menu => Role::Menu,
                        controls::ControlKind::MenuItem | controls::ControlKind::Button => {
                            Role::Button
                        }
                        controls::ControlKind::Color => Role::Color,
                        controls::ControlKind::Chart => Role::Chart,
                        controls::ControlKind::Code => Role::Input,
                    }
                } else if editable.is_some() {
                    Role::Input
                } else if pressable || option {
                    Role::Button
                } else if text.is_some() && !self.whole_text(entity).trim().is_empty() {
                    Role::Text
                } else if part.is_some() {
                    Role::Slider
                } else if id.is_some() {
                    Role::Node
                } else {
                    continue;
                };
                // Text inside a control is reported as part of the control.
                if role == Role::Text && self.inside_control(entity, root) {
                    continue;
                }
                let size = computed.size() / scale;
                let center = transform.translation / scale;
                let rect = Rect::from_center_size(center, size);
                let text_value = match role {
                    _ if control.is_some() => control
                        .map(|control| control.text.clone())
                        .unwrap_or_default(),
                    Role::Input => editable.map(|e| e.value().to_string()).unwrap_or_default(),
                    Role::Text => self.whole_text(entity),
                    _ => accessibility::control_label(entity, None, &self.children, &self.texts),
                };
                let label = if let Some(control) = control {
                    control.label.clone()
                } else if let Some(part) = part {
                    part.label.clone()
                } else if role.control() {
                    accessibility::control_label(entity, tags, &self.children, &self.texts)
                } else {
                    text_value.clone()
                };
                let overflows = layout.is_some_and(|layout| {
                    let content = computed.content_box().size();
                    layout.size.x > content.x + 1.0 || layout.size.y > content.y + 1.0
                });
                out.push(ProbeNode {
                    entity,
                    surface: surface.layout_id.clone(),
                    id: id
                        .map(|id| id.id().clone())
                        .or_else(|| part.map(|part| part.id.clone()))
                        .unwrap_or_default(),
                    role,
                    label: label.trim().to_owned(),
                    text: text_value,
                    rect,
                    // `display: none` leaves a node without a box.
                    visible: surface_visible && inherited.get() && size.x > 0.0 && size.y > 0.0,
                    enabled: !disabled,
                    focused: self.focus.get() == Some(entity),
                    interactive: surface.interactive,
                    clip: clip.and_then(world_clip).map(|clip| Rect {
                        min: clip.min / scale,
                        max: clip.max / scale,
                    }),
                    overflows,
                });
            }
        }
        out
    }

    /// The text of an element with the spans that continue it.
    fn whole_text(&self, entity: Entity) -> String {
        let own = self.texts.get(entity).map(|text| text.0.as_str());
        let spans = self.children.iter_descendants(entity);
        let spans = spans.filter_map(|span| self.spans.get(span).ok());
        own.into_iter()
            .chain(spans.map(|span| span.0.as_str()))
            .collect()
    }

    fn inside_control(&self, entity: Entity, root: Entity) -> bool {
        let mut current = entity;
        while current != root {
            let Ok(parent) = self.parents.get(current) else {
                return false;
            };
            current = parent.parent();
            if let Ok(node) = self.nodes.get(current)
                && (node.6.is_some() || node.9 || node.11 || node.12.is_some())
            {
                return true;
            }
        }
        false
    }

    fn related(&self, a: Entity, b: Entity) -> bool {
        let ancestor = |child: Entity, ancestor: Entity| {
            let mut current = child;
            while let Ok(parent) = self.parents.get(current) {
                current = parent.parent();
                if current == ancestor {
                    return true;
                }
            }
            false
        };
        ancestor(a, b) || ancestor(b, a)
    }
}

/// Farther than any window reaches, in physical pixels.
const UNCLIPPED: Vec2 = Vec2::splat(1.0e6);

/// The visible window area left by a node's inherited clip rects, in
/// physical pixels; empty when the node is fully clipped.
fn world_clip(clip: &CalculatedClip) -> Option<Rect> {
    match clip {
        CalculatedClip::FullyClipped => Some(Rect::default()),
        CalculatedClip::Rects(rects) => rects
            .iter()
            .map(|clip| {
                // An axis that does not clip is infinite, which a transform
                // would turn into NaN.
                let bound = |corner: Vec2| corner.clamp(-UNCLIPPED, UNCLIPPED);
                let to_world = clip.world_to_clip_local.inverse();
                Rect::from_corners(
                    to_world.transform_point2(bound(clip.rect.min)),
                    to_world.transform_point2(bound(clip.rect.max)),
                )
            })
            .reduce(|a, b| a.intersect(b)),
    }
}

fn rect_value(rect: Rect) -> HookValue {
    HookValue::Array(
        [rect.min.x, rect.min.y, rect.width(), rect.height()]
            .into_iter()
            .map(|value| HookValue::Float(f64::from(value)))
            .collect(),
    )
}

fn node_name(node: &ProbeNode) -> String {
    if node.id.is_empty() {
        format!(
            "{} `{}` in `{}`",
            node.role.name(),
            node.label,
            node.surface
        )
    } else {
        format!("{} `{}` in `{}`", node.role.name(), node.id, node.surface)
    }
}

/// Layout faults: clipped text, overlapping controls and controls outside
/// the window.
fn layout_issues(view: &ProbeView, nodes: &[ProbeNode], window: Option<Vec2>) -> Vec<HookValue> {
    let mut issues = Vec::new();
    let issue = |kind: &str, node: &ProbeNode, detail: String| {
        HookValue::map([
            ("kind", HookValue::str(kind)),
            ("surface", HookValue::str(node.surface.clone())),
            ("id", HookValue::str(node.id.clone())),
            ("label", HookValue::str(node.label.clone())),
            ("detail", HookValue::str(detail)),
        ])
    };
    let shown: Vec<&ProbeNode> = nodes.iter().filter(|node| node.visible).collect();
    for node in &shown {
        let clipped_by_ancestor = node.clip.is_some_and(|clip| {
            clip.intersect(node.rect)
                .size()
                .cmplt(node.rect.size() - 1.0)
                .any()
        });
        let shows_content = node.role == Role::Text || node.role.control();
        if shows_content && node.overflows {
            issues.push(issue(
                "clipped-text",
                node,
                format!("the text of {} does not fit its box", node_name(node)),
            ));
        } else if shows_content && clipped_by_ancestor {
            issues.push(issue(
                "clipped",
                node,
                format!("{} is partly hidden by an enclosing box", node_name(node)),
            ));
        }
        if node.role.control()
            && let Some(window) = window
        {
            let inside = Rect::from_corners(Vec2::ZERO, window);
            if inside
                .intersect(node.rect)
                .size()
                .cmplt(node.rect.size() - 1.0)
                .any()
            {
                issues.push(issue(
                    "outside-window",
                    node,
                    format!(
                        "{} is not fully inside the {}x{} window",
                        node_name(node),
                        window.x,
                        window.y
                    ),
                ));
            }
        }
    }
    let controls: Vec<&&ProbeNode> = shown.iter().filter(|node| node.role.control()).collect();
    for (index, a) in controls.iter().enumerate() {
        for b in &controls[index + 1..] {
            if a.surface != b.surface || view.related(a.entity, b.entity) {
                continue;
            }
            let shared = a.rect.intersect(b.rect);
            if shared.width() > 1.0 && shared.height() > 1.0 {
                issues.push(issue(
                    "overlap",
                    a,
                    format!("{} overlaps {}", node_name(a), node_name(b)),
                ));
            }
        }
    }
    issues
}

#[lunco_core::on_command(InspectRuntimeUiNodes)]
fn on_inspect_runtime_ui_nodes(
    trigger: On<InspectRuntimeUiNodes>,
    view: ProbeView,
    diagnostics: Res<RuntimeUiDiagnostics>,
) -> Result<Ack, String> {
    let surface = &trigger.event().surface;
    let nodes = view.collect(surface);
    let window = view.window().map(|(size, _)| size);
    let mut issues = layout_issues(&view, &nodes, window);
    // What is wrong with the surface as authored, beside how it is laid out.
    issues.extend(diagnostics.of_surface(surface).map(|diagnostic| {
        HookValue::map([
            ("kind", HookValue::str(diagnostic.kind.name())),
            ("surface", HookValue::str(diagnostic.surface.clone())),
            ("id", HookValue::str("")),
            ("label", HookValue::str(diagnostic.subject.clone())),
            ("detail", HookValue::str(diagnostic.reason.clone())),
        ])
    }));
    let rows = nodes.iter().map(|node| {
        HookValue::map([
            ("surface", HookValue::str(node.surface.clone())),
            ("id", HookValue::str(node.id.clone())),
            ("role", HookValue::str(node.role.name())),
            ("label", HookValue::str(node.label.clone())),
            ("text", HookValue::str(node.text.clone())),
            ("rect", rect_value(node.rect)),
            ("visible", HookValue::Bool(node.visible)),
            ("enabled", HookValue::Bool(node.enabled)),
            ("focused", HookValue::Bool(node.focused)),
        ])
    });
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([
            (
                "window",
                window.map_or(HookValue::Unit, |size| {
                    HookValue::Array(vec![
                        HookValue::Float(f64::from(size.x)),
                        HookValue::Float(f64::from(size.y)),
                    ])
                }),
            ),
            ("nodes", HookValue::Array(rows.collect())),
            ("issues", HookValue::Array(issues)),
        ]),
    ))
}

/// Resolve exactly one reachable control of an accepted role.
fn resolve_control(
    view: &ProbeView,
    surface: &str,
    id: &str,
    label: &str,
    accepts: &[Role],
) -> Result<Vec2, String> {
    let (wanted, by) = match (id.trim(), label.trim()) {
        ("", "") => return Err("not-found: name the control by `id` or `label`".to_owned()),
        (id, "") => (id, "id"),
        ("", label) => (label, "label"),
        _ => return Err("not-found: name the control by `id` or `label`, not both".to_owned()),
    };
    let nodes = view.collect(surface);
    let matches: Vec<&ProbeNode> = nodes
        .iter()
        .filter(|node| accepts.contains(&node.role))
        .filter(|node| {
            if by == "id" {
                node.id == wanted
            } else {
                node.label == wanted
            }
        })
        .collect();
    let kinds = accepts
        .iter()
        .map(|role| role.name())
        .collect::<Vec<_>>()
        .join(" or ");
    // A visible match wins over hidden copies of the same control.
    let shown: Vec<&&ProbeNode> = matches.iter().filter(|node| node.visible).collect();
    let node = match (matches.as_slice(), shown.as_slice()) {
        ([], _) => {
            return Err(format!(
                "not-found: no {kinds} with {by} `{wanted}` in the mounted runtime UI"
            ));
        }
        (_, [one]) => **one,
        ([one], []) => *one,
        (_, []) => {
            return Err(format!(
                "hidden: every {kinds} with {by} `{wanted}` is hidden"
            ));
        }
        (_, many) => {
            return Err(format!(
                "ambiguous: {} visible controls have {by} `{wanted}`; name it by id or surface",
                many.len()
            ));
        }
    };
    let name = node_name(node);
    if !node.visible {
        return Err(format!("hidden: {name} is not visible"));
    }
    if !node.enabled {
        return Err(format!("disabled: {name} is disabled"));
    }
    if !node.interactive {
        return Err(format!(
            "unreachable: {name} is on a surface that takes no input"
        ));
    }
    let center = node.rect.center();
    if let Some((window, _)) = view.window()
        && !Rect::from_corners(Vec2::ZERO, window).contains(center)
    {
        return Err(format!(
            "unreachable: {name} is outside the {}x{} window",
            window.x, window.y
        ));
    }
    if node.clip.is_some_and(|clip| !clip.contains(center)) {
        return Err(format!(
            "unreachable: {name} is scrolled or clipped out of view"
        ));
    }
    Ok(center)
}

fn click(queue: &mut RuntimeUiProbeInput, at: Vec2) {
    queue.0.push_back(WindowInputEvent::Focus { focused: true });
    queue
        .0
        .push_back(WindowInputEvent::PointerMove { x: at.x, y: at.y });
    for state in [WindowInputState::Pressed, WindowInputState::Released] {
        queue.0.push_back(WindowInputEvent::PointerButton {
            button: WindowPointerButton::Primary,
            state,
            x: at.x,
            y: at.y,
        });
    }
}

#[lunco_core::on_command(PressRuntimeUiNode)]
fn on_press_runtime_ui_node(
    trigger: On<PressRuntimeUiNode>,
    view: ProbeView,
    mut queue: ResMut<RuntimeUiProbeInput>,
) -> Result<Ack, String> {
    let request = trigger.event();
    let at = resolve_control(
        &view,
        &request.surface,
        &request.id,
        &request.label,
        &[
            Role::Button,
            Role::Select,
            Role::Checkbox,
            Role::Slider,
            Role::Menu,
            Role::Color,
        ],
    )?;
    click(&mut queue, at);
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([("queued", HookValue::UInt(queue.0.len() as u64))]),
    ))
}

#[lunco_core::on_command(RevealRuntimeUiRow)]
fn on_reveal_runtime_ui_row(
    trigger: On<RevealRuntimeUiRow>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    rows: Query<(Entity, &RuntimeUiCollectionRow)>,
    ids: Query<&UiId>,
    parents: Query<&ChildOf>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let request = trigger.event();
    let row = rows.iter().find(|(entity, row)| {
        row.key == request.key
            && runtime_ui_surface_ancestor(*entity, &roots, &parents)
                .and_then(|root| roots.get(root).ok())
                .is_some_and(|(_, surface)| {
                    surface.layout_id == request.surface
                        && surface.collections.iter().any(|collection| {
                            collection.source == request.source
                                && ids
                                    .get(row.host)
                                    .is_ok_and(|id| id.id() == &collection.container)
                        })
                })
    });
    let Some((entity, row)) = row else {
        return Err(format!(
            "not-found: `{}` shows no row `{}` of `{}`",
            request.surface, request.key, request.source
        ));
    };
    commands
        .entity(row.host)
        .insert(RuntimeUiScrollIntoViewPending::new(entity));
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(TypeRuntimeUiNode)]
fn on_type_runtime_ui_node(
    trigger: On<TypeRuntimeUiNode>,
    view: ProbeView,
    mut queue: ResMut<RuntimeUiProbeInput>,
) -> Result<Ack, String> {
    let request = trigger.event();
    if request.text.chars().count() > 256 {
        return Err("type at most 256 characters at a time".to_owned());
    }
    let at = resolve_control(
        &view,
        &request.surface,
        &request.id,
        &request.label,
        &[Role::Input],
    )?;
    click(&mut queue, at);
    for character in request.text.chars() {
        for state in [WindowInputState::Pressed, WindowInputState::Released] {
            queue.0.push_back(WindowInputEvent::Key {
                // The text carries the character. F24 is a real key that no
                // input binding uses, so typing triggers no other action.
                key: "F24".to_owned(),
                state,
                text: (state == WindowInputState::Pressed).then(|| character.to_string()),
                repeat: false,
            });
        }
    }
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([("queued", HookValue::UInt(queue.0.len() as u64))]),
    ))
}

/// Deliver one queued input event per frame, so picking and focus see each
/// step in its own frame as they would from the window.
pub(super) fn deliver_probe_input(mut queue: ResMut<RuntimeUiProbeInput>, mut commands: Commands) {
    if let Some(event) = queue.0.pop_front() {
        commands.trigger(InjectWindowInput { event });
    }
}

lunco_core::register_commands!(
    on_inspect_runtime_ui_nodes,
    on_press_runtime_ui_node,
    on_reveal_runtime_ui_row,
    on_type_runtime_ui_node,
);

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    app.init_scene_resource::<RuntimeUiProbeInput>()
        .add_systems(Update, deliver_probe_input);
}
