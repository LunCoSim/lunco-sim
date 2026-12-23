//! The popup a control opens under itself: where it goes, when it closes and
//! where the keyboard focus returns. `bevy_ui_widgets` drives it with
//! [`MenuEvent`]s; it closes on Escape and when the focus leaves it.

use super::*;
use bevy::ecs::system::SystemParam;
use bevy::input_focus::tab_navigation::{NavAction, TabIndex};
use bevy::input_focus::{FocusCause, InputFocus, InputFocusVisible};
use bevy::ui::{ComputedUiRenderTargetInfo, OverrideClip};
use bevy_ui_widgets::{MenuAction, MenuFocusState, MenuPopup};

const POPUP_Z: i32 = 9000;
/// Space between the popup, its control and the window edge.
const POPUP_GAP: f32 = 4.0;
/// A popup opens downwards when this much height is free below its control.
const POPUP_ROOM: f32 = 240.0;

/// The popups of one control, a child of the control's own node.
#[derive(SystemParam)]
pub(super) struct PopupHost<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    popups: Query<'w, 's, &'static mut MenuFocusState, With<MenuPopup>>,
    boxes: Query<
        'w,
        's,
        (
            &'static ComputedNode,
            &'static UiGlobalTransform,
            &'static ComputedUiRenderTargetInfo,
        ),
    >,
    focus: ResMut<'w, InputFocus>,
    visible: Res<'w, InputFocusVisible>,
    theme: Option<Res<'w, lunco_theme::Theme>>,
}

impl PopupHost<'_, '_> {
    /// Carry out `action` for the popup of `owner`. Returns the popup to spawn
    /// when it is to open.
    pub(super) fn drive(
        &mut self,
        owner: Entity,
        action: MenuAction,
        class: &str,
    ) -> Option<impl Bundle + use<>> {
        let open: Vec<Entity> = self
            .children
            .get(owner)
            .into_iter()
            .flatten()
            .copied()
            .filter(|child| {
                self.popups
                    .get(*child)
                    .is_ok_and(|state| *state != MenuFocusState::Closed)
            })
            .collect();
        let first = match action {
            MenuAction::FocusRoot => {
                if self.visible.0 {
                    self.focus.set(owner, FocusCause::Navigated);
                } else {
                    self.focus.clear();
                }
                return None;
            }
            MenuAction::Open(first) if open.is_empty() => first,
            MenuAction::Toggle if open.is_empty() => NavAction::First,
            MenuAction::Open(_) => return None,
            MenuAction::Toggle | MenuAction::CloseAll => {
                for popup in open {
                    if let Ok(mut state) = self.popups.get_mut(popup) {
                        *state = MenuFocusState::Closed;
                    }
                }
                return None;
            }
        };
        let (node, transform, target) = self.boxes.get(owner).ok()?;
        let scale = node.inverse_scale_factor;
        let place = popup_node(
            Rect::from_center_size(transform.translation * scale, node.size() * scale),
            target.logical_size(),
        );
        let theme = self.theme.as_deref().cloned().unwrap_or_default();
        Some((
            Node {
                padding: UiRect::all(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(theme.rounding.button)),
                ..place
            },
            BackgroundColor(bevy_color(theme.tokens.surface_raised)),
            BorderColor::all(bevy_color(theme.tokens.surface_raised_border)),
            ClassList::new(class),
            (GlobalZIndex(POPUP_Z), OverrideClip, Pickable::default()),
            (ScrollPosition::default(), bevy_ui_widgets::ScrollArea),
            // A press between the popup's controls keeps the focus inside it.
            TabIndex(-1),
            (MenuPopup::default(), MenuFocusState::Opening(first)),
            ChildOf(owner),
        ))
    }
}

/// Place a popup against its control on the side of the window with room for
/// it. It scrolls when its content needs more.
fn popup_node(control: Rect, window: Vec2) -> Node {
    let above = control.min.y - 2.0 * POPUP_GAP;
    let below = window.y - control.max.y - 2.0 * POPUP_GAP;
    let opens_down = below >= POPUP_ROOM.min(above);
    let to_right = control.center().x <= window.x / 2.0;
    let edge = |used: bool, value: Val| if used { value } else { Val::Auto };
    Node {
        position_type: PositionType::Absolute,
        flex_direction: FlexDirection::Column,
        top: edge(opens_down, percent(100)),
        bottom: edge(!opens_down, percent(100)),
        left: edge(to_right, px(0)),
        right: edge(!to_right, px(0)),
        margin: UiRect::vertical(px(POPUP_GAP)),
        max_height: px(if opens_down { below } else { above }.max(0.0)),
        overflow: Overflow::scroll_y(),
        ..default()
    }
}

pub(super) fn install(app: &mut App) {
    // Escape closes the popup before it may dismiss the surface.
    app.add_systems(Update, retire_closed_popups.after(dismiss_runtime_ui));
}

fn retire_closed_popups(
    mut commands: Commands,
    mut popups: Query<(Entity, &mut MenuFocusState, &InheritedVisibility), With<MenuPopup>>,
) {
    for (entity, mut state, visibility) in &mut popups {
        // A popup that has been laid out and is hidden belongs to a hidden
        // surface.
        if *state == MenuFocusState::Open && !visibility.get() {
            *state = MenuFocusState::Closed;
        }
        if *state == MenuFocusState::Closed {
            commands.entity(entity).try_despawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_popup_opens_to_the_side_with_room() {
        let window = Vec2::new(1000.0, 800.0);
        let top = popup_node(Rect::new(10.0, 10.0, 110.0, 40.0), window);
        assert_eq!((top.top, top.left), (percent(100), px(0)));
        assert_eq!(top.max_height, px(752));
        let corner = popup_node(Rect::new(890.0, 760.0, 990.0, 790.0), window);
        assert_eq!((corner.bottom, corner.right), (percent(100), px(0)));
        assert_eq!(corner.max_height, px(752));
    }
}
