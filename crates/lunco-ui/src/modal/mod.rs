//! The application's dialogs, one at a time.
//!
//! An owner puts a [`ModalRequest`] in the [`ModalQueue`] and polls its
//! [`ModalId`] until there is an outcome, then sends its own command. The host
//! shows the first request in the `dialog` system surface, above every other part
//! of the interface and in the bundled theme. The body is a text, or property rows
//! that change the owner's state while the dialog is open.

mod host;
pub(crate) use host::DIALOG;

use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_workbench_core::PanelCtx;

use crate::property_panel::Rows;

/// Opaque id for a queued modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModalId(u64);

/// What the user did. The host always produces exactly one outcome
/// per [`ModalRequest`] before retiring it from the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalOutcome {
    /// User pressed the confirm-kind button (or the only button).
    /// Carries the button label for multi-confirm dialogs.
    Confirmed(String),
    /// User pressed a cancel-kind button or dismissed via Esc / scrim.
    Cancelled,
    /// User pressed a destructive-kind button. Distinct from
    /// `Confirmed` so callers can require an extra check.
    Destructive(String),
}

/// A button of a dialog, with its label.
pub enum ModalButton {
    /// Go ahead, such as "Save".
    Confirm(String),
    /// Change nothing. Escape does the same.
    Cancel(String),
    /// Go ahead and lose something, such as "Don't save".
    Destructive(String),
}

impl ModalButton {
    fn label(&self) -> &str {
        match self {
            Self::Confirm(label) | Self::Cancel(label) | Self::Destructive(label) => label,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Confirm(_) => "confirm",
            Self::Cancel(_) => "cancel",
            Self::Destructive(_) => "destructive",
        }
    }

    fn outcome(&self) -> ModalOutcome {
        match self {
            Self::Confirm(label) => ModalOutcome::Confirmed(label.clone()),
            Self::Cancel(_) => ModalOutcome::Cancelled,
            Self::Destructive(label) => ModalOutcome::Destructive(label.clone()),
        }
    }
}

/// Describes the rows of a dialog, as a property panel's owner does.
pub type DescribeRows = Arc<dyn Fn(&mut Rows, &mut PanelCtx) + Send + Sync>;

/// What a dialog shows between its title and its buttons.
#[derive(Clone)]
pub enum ModalBody {
    Text(String),
    Rows(DescribeRows),
}

/// Close the open dialog as if its Cancel button was pressed.
#[Command(default, window)]
pub struct CloseModal {}

#[on_command(CloseModal)]
fn on_close_modal(_trigger: On<CloseModal>, mut queue: ResMut<ModalQueue>) {
    queue.dismiss_active();
}

/// Press a button of the open dialog by its label.
#[Command(default, window)]
pub struct AnswerModal {
    /// Label of the button, such as `Save`.
    pub button: String,
}

#[on_command(AnswerModal)]
fn on_answer_modal(trigger: On<AnswerModal>, mut queue: ResMut<ModalQueue>) -> Result<Ack, String> {
    queue.answer(&trigger.button)?;
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_close_modal, on_answer_modal,);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<ModalQueue>().add_systems(
        Update,
        host::publish_dialog
            .before(crate::mount_runtime_ui_surfaces)
            .in_set(lunco_core::RuntimeCycleSet::Ui),
    );
    register_all_commands(app);
}

/// One pending modal.
pub struct ModalRequest {
    pub title: String,
    pub body: ModalBody,
    pub buttons: Vec<ModalButton>,
}

/// The dialogs that wait for an answer, the open one first.
#[derive(Resource, Default)]
pub struct ModalQueue {
    next_id: u64,
    pub(crate) pending: Vec<(ModalId, ModalRequest)>,
    pub(crate) results: HashMap<ModalId, ModalOutcome>,
}

impl ModalQueue {
    /// Enqueue `request` for display. Returns the id used by
    /// [`Self::poll`] to retrieve the outcome.
    pub fn request(&mut self, request: ModalRequest) -> ModalId {
        let id = ModalId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        self.pending.push((id, request));
        id
    }

    /// Returns `Some(outcome)` exactly once after the user resolves
    /// the modal `id`, then forgets the result.
    pub fn poll(&mut self, id: ModalId) -> Option<ModalOutcome> {
        self.results.remove(&id)
    }

    /// Withdraw a modal request whose owner has lost interest — e.g.
    /// the document the dialog targeted was closed via another path
    /// before the user acted on it. Removes the request from the
    /// pending queue *and* any unpolled outcome from `results`, so it
    /// can never surface as a ghost dialog after its context is gone.
    /// No-op when `id` was already polled or never existed.
    pub fn cancel(&mut self, id: ModalId) {
        self.pending.retain(|(qid, _)| *qid != id);
        self.results.remove(&id);
    }

    /// Resolve the open dialog with the button labelled `label`.
    fn answer(&mut self, label: &str) -> Result<(), String> {
        let Some((id, request)) = self.pending.first() else {
            return Err("no dialog is open".to_owned());
        };
        let outcome = request
            .buttons
            .iter()
            .find(|button| button.label() == label)
            .map(ModalButton::outcome)
            .ok_or_else(|| format!("the dialog `{}` has no button `{label}`", request.title))?;
        self.results.insert(*id, outcome);
        self.pending.remove(0);
        Ok(())
    }

    /// Resolve the displayed modal as cancelled, allowing its owner to finish
    /// cleanup and advance the queue. This is the API/Rhai-safe close path;
    /// removing the request without an outcome would strand the owner's state.
    pub fn dismiss_active(&mut self) -> bool {
        let Some((id, _)) = self.pending.first() else {
            return false;
        };
        let id = *id;
        self.pending.remove(0);
        self.results.insert(id, ModalOutcome::Cancelled);
        true
    }

    /// Whether a dialog is on screen or waits for its turn.
    pub fn is_open(&self) -> bool {
        !self.pending.is_empty()
    }

    /// `true` if a dialog is open or its outcome has not been read.
    pub fn is_active(&self) -> bool {
        self.is_open() || !self.results.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(title: &str) -> ModalRequest {
        ModalRequest {
            title: title.to_string(),
            body: ModalBody::Text(String::new()),
            buttons: vec![ModalButton::Confirm("OK".into())],
        }
    }

    #[test]
    fn request_returns_unique_ids() {
        let mut q = ModalQueue::default();
        let a = q.request(req("A"));
        let b = q.request(req("B"));
        assert_ne!(a, b);
        assert_eq!(q.pending.len(), 2);
        assert!(q.is_active());
    }

    #[test]
    fn poll_consumes_outcome_exactly_once() {
        let mut q = ModalQueue::default();
        let id = q.request(req("A"));
        // Simulate the host resolving the modal.
        q.results.insert(id, ModalOutcome::Confirmed("OK".into()));
        assert_eq!(q.poll(id), Some(ModalOutcome::Confirmed("OK".into())));
        assert_eq!(q.poll(id), None);
    }

    #[test]
    fn cancel_removes_pending_request() {
        let mut q = ModalQueue::default();
        let a = q.request(req("A"));
        let b = q.request(req("B"));
        q.cancel(a);
        assert_eq!(q.pending.len(), 1);
        assert_eq!(q.pending[0].0, b);
    }

    #[test]
    fn cancel_drops_unpolled_outcome() {
        let mut q = ModalQueue::default();
        let id = q.request(req("A"));
        q.results.insert(id, ModalOutcome::Confirmed("OK".into()));
        q.cancel(id);
        assert_eq!(q.poll(id), None);
    }

    #[test]
    fn cancel_unknown_id_is_noop() {
        let mut q = ModalQueue::default();
        let id = q.request(req("A"));
        q.cancel(ModalId(9999));
        assert_eq!(q.pending.len(), 1);
        // Original entry untouched.
        assert_eq!(q.pending[0].0, id);
    }

    #[test]
    fn pending_order_preserved() {
        let mut q = ModalQueue::default();
        let ids: Vec<_> = ["A", "B", "C"].iter().map(|t| q.request(req(t))).collect();
        let order: Vec<_> = q.pending.iter().map(|(id, _)| *id).collect();
        assert_eq!(order, ids);
    }

    #[test]
    fn an_answer_names_a_button_of_the_open_dialog() {
        let mut q = ModalQueue::default();
        assert!(q.answer("OK").is_err());
        let id = q.request(req("A"));
        assert!(q.answer("Save").unwrap_err().contains("no button"));
        assert_eq!(q.poll(id), None);
        q.answer("OK").unwrap();
        assert_eq!(q.poll(id), Some(ModalOutcome::Confirmed("OK".into())));
    }

    #[test]
    fn dismiss_active_resolves_the_head_for_its_owner() {
        let mut q = ModalQueue::default();
        let id = q.request(req("A"));
        assert!(q.dismiss_active());
        assert!(q.pending.is_empty());
        assert_eq!(q.poll(id), Some(ModalOutcome::Cancelled));
        assert!(!q.dismiss_active());
    }
}
