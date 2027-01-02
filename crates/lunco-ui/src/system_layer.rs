//! The system layer: the part of the interface a Twin cannot change.
//!
//! The application's manifest declares its surfaces with `"owner": "system"`.
//! They draw on their own camera above every other layer, always use the bundled
//! system theme, and are refused in a Twin manifest. This module presents two of
//! them. `system-menu` offers Exit, Close Twin and the default interface, and
//! [`lunco_input_core::SYSTEM_KEY`] opens it; the key is read from the keyboard
//! directly, and every key profile that binds it is refused. `system-notice`
//! shows the scene fault or the interface error that stopped something.
//!
//! Their actions are decided here rather than by a policy: a Twin can replace a
//! policy, and the way out must not depend on one.

use super::*;
use bevy::input_focus::{FocusCause, InputFocus};
use lunco_workbench_core::{DefaultInterface, TwinInterface};

const MENU: &str = "system-menu";
const NOTICE: &str = "system-notice";

/// A press in a system surface. `system.exit` and the like belong to this module;
/// `system.<part>.<verb>` belongs to the part, which observes this event.
#[derive(Event, Clone, Debug)]
pub struct SystemLayerAction(pub String);

/// Prefix of the actions only a system surface can emit.
const ACTION_PREFIX: &str = "system.";

#[derive(Resource, Default)]
pub(crate) struct SystemLayer {
    open: bool,
    /// The modal system surface in front, which has the keyboard.
    front: Option<String>,
    /// The action that asked for a second press because it discards changes.
    confirm: Option<Discards>,
    problem: Option<Problem>,
    dismissed: Option<Problem>,
}

/// An action that discards unsaved changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Discards {
    CloseTwin,
    Exit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Problem {
    title: String,
    message: String,
}

impl SystemLayer {
    /// Whether the keyboard belongs to the system layer alone.
    pub(crate) fn holds_keyboard(&self) -> bool {
        self.open || self.front.is_some()
    }

    /// Whether `surface` waits behind another modal system surface. One shows at
    /// a time: the first the manifest declares.
    pub(crate) fn covers(&self, surface: &RuntimeUiSurface) -> bool {
        surface.modal
            && surface.owner == RuntimeUiSurfaceOwner::System
            && self.front.as_ref() != Some(&surface.layout_id)
    }

    fn show(&mut self, open: bool) {
        self.open = open;
        self.confirm = None;
    }
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<SystemLayer>()
        .init_resource::<DefaultInterface>()
        .init_resource::<TwinInterface>()
        .add_observer(on_system_layer_action)
        .add_observer(forget_closed_twin)
        .add_systems(
            PreUpdate,
            toggle_with_system_key
                .after(bevy::input::InputSystems)
                .before(publish_retained_ui_keyboard),
        )
        .add_systems(
            Update,
            (
                publish_system_layer.before(mount_runtime_ui_surfaces),
                choose_front_surface
                    .after(publish_system_layer)
                    .before(apply_runtime_ui_exposures),
                hold_keyboard_focus,
            )
                .in_set(lunco_core::RuntimeCycleSet::Ui),
        );
}

/// Emit an authored action, or hand it to this module when it is the system
/// layer's own. A Twin surface cannot emit those: they mean nothing outside a
/// system surface.
pub(crate) fn emit_action(
    world: &mut bevy::ecs::world::DeferredWorld,
    owner: RuntimeUiSurfaceOwner,
    action: RuntimeUiAction,
) {
    if owner == RuntimeUiSurfaceOwner::System && action.action.starts_with(ACTION_PREFIX) {
        world.trigger(SystemLayerAction(action.action));
    } else {
        world.trigger(action);
    }
}

fn toggle_with_system_key(keys: Res<ButtonInput<KeyCode>>, mut layer: ResMut<SystemLayer>) {
    if keys.just_pressed(lunco_input_core::SYSTEM_KEY) {
        let open = !layer.open;
        layer.show(open);
    }
}

/// Documents an action would discard the changes of: the Twin's when it closes,
/// every one on exit.
fn unsaved_documents(workspace: Option<&WorkspaceResource>, action: Discards) -> usize {
    let Some(workspace) = workspace else {
        return 0;
    };
    let owner = workspace
        .active_twin
        .map(lunco_workspace::DocumentRuntimeOwner::LocalTwin);
    workspace
        .documents()
        .iter()
        .filter(|entry| {
            entry.has_unsaved_changes()
                && (action == Discards::Exit || Some(workspace.runtime_owner_for(entry)) == owner)
        })
        .count()
}

/// Whether `action` may run: at once when nothing is lost, else on its second
/// press.
fn admitted(layer: &mut SystemLayer, unsaved: bool, action: Discards) -> bool {
    if unsaved && layer.confirm != Some(action) {
        layer.confirm = Some(action);
        return false;
    }
    layer.show(false);
    true
}

fn on_system_layer_action(
    trigger: On<SystemLayerAction>,
    workspace: Option<Res<WorkspaceResource>>,
    mut layer: ResMut<SystemLayer>,
    mut default_interface: ResMut<DefaultInterface>,
    mut manifest: ResMut<RuntimeUiManifestState>,
    mut commands: Commands,
) {
    let twin = workspace.as_ref().and_then(|w| w.active_twin);
    match trigger.event().0.as_str() {
        "system.open" => layer.show(true),
        "system.close" => layer.show(false),
        "system.dismiss" => layer.dismissed = layer.problem.clone(),
        "system.interface" => {
            layer.show(false);
            if twin.is_none() {
                manifest.scene_layer_set_aside = !manifest.scene_layer_set_aside;
                return;
            }
            let chosen = twin
                .map(TwinId::raw)
                .filter(|twin| !default_interface.covers(Some(*twin)));
            default_interface.set_if_neq(DefaultInterface(chosen));
        }
        "system.close_twin" => {
            let unsaved = unsaved_documents(workspace.as_deref(), Discards::CloseTwin) > 0;
            if admitted(&mut layer, unsaved, Discards::CloseTwin) {
                commands.trigger(lunco_workspace::open::CloseTwin {});
            }
        }
        "system.exit" => {
            // The window's own close flow may refuse, or ask in a dialog. This
            // is the way out, so the second press always leaves.
            let unsaved = unsaved_documents(workspace.as_deref(), Discards::Exit) > 0;
            if admitted(&mut layer, unsaved, Discards::Exit) {
                commands.trigger(lunco_workbench_core::app_close::CloseApplication {
                    discard_changes: unsaved,
                });
            }
        }
        // `system.update.install` and the like: the part they name answers them.
        owned if owned.matches('.').count() > 1 => {}
        other => error!("[system-layer] `{other}` is not a system action"),
    }
}

fn forget_closed_twin(closed: On<TwinClosed>, mut default_interface: ResMut<DefaultInterface>) {
    if default_interface.covers(Some(closed.event().twin.raw())) {
        default_interface.0 = None;
    }
}

/// What stopped, in the user's words: a scene fault first, since it holds the
/// simulation, then a Twin interface that could not be used.
fn current_problem(
    faults: Option<&lunco_core::RuntimeFaults>,
    manifest: &RuntimeUiManifestState,
) -> Option<Problem> {
    if let Some(fault) = faults.and_then(|faults| faults.first.as_ref()) {
        return Some(Problem {
            title: "The simulation stopped".to_owned(),
            message: format!("{}: {}", fault.subject, fault.detail),
        });
    }
    manifest.error.as_ref().map(|error| Problem {
        title: "This Twin's interface cannot be used".to_owned(),
        message: error.clone(),
    })
}

fn publish_system_layer(
    mut layer: ResMut<SystemLayer>,
    default_interface: Res<DefaultInterface>,
    workspace: Option<Res<WorkspaceResource>>,
    faults: Option<Res<lunco_core::RuntimeFaults>>,
    manifest: Res<RuntimeUiManifestState>,
    mut exposures: ResMut<EngineExposures>,
) {
    let published = exposures.surfaces.contains_key(MENU);
    if published
        && !layer.is_changed()
        && !default_interface.is_changed()
        && !manifest.is_changed()
        && !workspace.as_ref().is_some_and(|w| w.is_changed())
        && !faults.as_ref().is_some_and(|f| f.is_changed())
    {
        return;
    }
    if !published {
        exposures.retain_across_scenes(MENU);
        exposures.retain_across_scenes(NOTICE);
    }
    let problem = current_problem(faults.as_deref(), &manifest);
    if layer.problem != problem {
        layer.problem = problem.clone();
        // The same problem coming back is news once it had gone.
        layer.dismissed = None;
    }

    let twin = workspace.as_ref().and_then(|w| w.active_twin);
    let unsaved = layer
        .confirm
        .map_or(0, |action| unsaved_documents(workspace.as_deref(), action));
    let name = workspace
        .as_ref()
        .zip(twin)
        .and_then(|(workspace, id)| workspace.twin(id))
        .map_or_else(
            || "No Twin is open".to_owned(),
            |twin| {
                twin.manifest.as_ref().map_or_else(
                    || twin.root.display().to_string(),
                    |manifest| manifest.name.clone(),
                )
            },
        );
    let mut menu = exposures.writer(MENU);
    menu.visible(layer.open);
    menu.property("twin", name);
    menu.property(
        "fault",
        problem
            .as_ref()
            .map_or_else(String::new, |p| format!("{}. {}", p.title, p.message)),
    );
    menu.property("has_fault", problem.is_some());
    menu.property(
        "interface_label",
        if default_interface.covers(twin.map(TwinId::raw))
            || (twin.is_none() && manifest.scene_layer_set_aside)
        {
            "Use this Twin's interface"
        } else {
            "Use default interface"
        },
    );
    menu.property("twin_open", twin.is_some());
    menu.property(
        "interface_choice",
        twin.is_some() || manifest.scene_layer.is_some(),
    );
    menu.property(
        "close_twin_label",
        if layer.confirm == Some(Discards::CloseTwin) {
            "Close without saving"
        } else {
            "Close Twin"
        },
    );
    menu.property(
        "exit_label",
        if layer.confirm == Some(Discards::Exit) {
            "Exit without saving"
        } else {
            "Exit"
        },
    );
    menu.property("confirming", layer.confirm.is_some());
    menu.property(
        "unsaved",
        format!("Documents with unsaved changes: {unsaved}. Press again to discard them."),
    );

    let mut notice = exposures.writer(NOTICE);
    notice.visible(!layer.open && problem.is_some() && layer.dismissed != problem);
    if let Some(problem) = problem {
        notice.property("title", problem.title);
        notice.property("message", problem.message);
    }
}

fn choose_front_surface(
    mut layer: ResMut<SystemLayer>,
    manifest: Res<RuntimeUiManifestState>,
    exposures: Res<EngineExposures>,
) {
    if !exposures.is_changed() && !manifest.is_changed() {
        return;
    }
    let front = manifest
        .manifest()
        .into_iter()
        .flat_map(|manifest| &manifest.surfaces)
        .filter(|surface| surface.modal && surface.owner == RuntimeUiSurfaceOwner::System)
        .find(|surface| {
            exposures
                .surfaces
                .get(&surface.namespace)
                .is_some_and(|exposure| exposure.visible)
        })
        .map(|surface| surface.id.clone());
    if layer.front != front {
        layer.front = front;
    }
}

/// While a modal system surface shows it has the keyboard: focus that lies
/// elsewhere, or that something else takes, returns to the control its HTML marks
/// with `tag:ui_focus_start="true"`. Controls mount in no particular order, so the
/// first one present may be the wrong one to press.
fn hold_keyboard_focus(
    layer: Res<SystemLayer>,
    mut held: Local<bool>,
    mut focus: ResMut<InputFocus>,
    roots: Query<(Entity, &RuntimeUiSurface)>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    controls: Query<&Tags, With<bevy::input_focus::tab_navigation::TabIndex>>,
) {
    let Some(holder) = &layer.front else {
        if std::mem::take(&mut *held) {
            focus.clear();
        }
        return;
    };
    *held = true;
    let root = roots
        .iter()
        .find(|(_, surface)| surface.layout_id == *holder)
        .map(|(root, _)| root);
    let focused = focus
        .get()
        .and_then(|entity| runtime_ui_surface_ancestor(entity, &roots, &parents));
    if focused.is_some() && focused == root {
        return;
    }
    let start = root.and_then(|root| {
        children.iter_descendants_depth_first(root).find(|entity| {
            controls.get(*entity).is_ok_and(|tags| {
                tags.tags().get("ui_focus_start").map(String::as_str) == Some("true")
            })
        })
    });
    match start {
        Some(entity) => focus.set(entity, FocusCause::Navigated),
        None if focus.get().is_some() => focus.clear(),
        None => {}
    }
}
