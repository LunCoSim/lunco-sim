//! What programs of one session share: a program on any peer asks the host's
//! copy for something, and the host's copy publishes values every peer reads.
//!
//! The host decides about everything that is shared, so a program that serves
//! the user of a client cannot do such a thing itself. It sends [`AskHost`]; the
//! host's programs get the request as the event [`HOST_REQUEST_EVENT`] and act
//! on it or answer with [`RefuseRequest`]. What came of it is published with
//! [`PublishSessionValue`] and read with the `SessionValue` query; the event
//! [`SESSION_VALUE_EVENT`] tells programs that a value changed. A session with
//! one computer works the same way, so a program has one path.

use std::collections::BTreeMap;

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId, Reject, SessionId};
use lunco_core::{Command, on_command, register_commands};
use lunco_telemetry_core::{OrderedTelemetryEvent, Severity, TelemetryEvent, TelemetryValue};

use crate::{NetworkRole, SyncApplyGuard};

/// Raised on the host for each [`AskHost`], with `action`, `value` and, when
/// another computer asked, the session of its user as `peer`.
pub const HOST_REQUEST_EVENT: &str = "host.request";
/// Raised on every peer when a session value changes, with its `key`.
pub const SESSION_VALUE_EVENT: &str = "session.value";

/// Ask the host's programs for something. The session's host raises it as the
/// event `host.request`.
#[Command(default, simulation)]
pub struct AskHost {
    /// What is asked for, for example `navigation.send`.
    pub action: String,
    pub value: TelemetryValue,
}

/// Host: tell the user of another computer that a request they made with
/// [`AskHost`] is not met, and why.
#[Command(default, simulation)]
pub struct RefuseRequest {
    /// The `peer` of the request.
    pub peer: u64,
    /// The `action` of the request.
    pub action: String,
    pub reason: String,
}

/// Host: publish a value to every peer of the session, in place of the one the
/// key had. It lasts as long as the scene.
#[Command(default, simulation)]
pub struct PublishSessionValue {
    pub key: String,
    pub value: TelemetryValue,
}

/// The host refused a request of `session`; the networking adapter tells it.
#[derive(Event, Clone, Debug)]
pub struct PeerRequestRefused {
    pub session: SessionId,
    pub action: String,
    pub reason: String,
}

/// The values the host's programs published for this scene.
#[derive(Resource, Debug, Default)]
pub struct SessionValues(pub BTreeMap<String, TelemetryValue>);

impl SessionValues {
    /// Take the host's values and return the event for each one that changed.
    /// Values that are not among them stay, unless these are the `whole` set.
    pub fn adopt(
        &mut self,
        values: BTreeMap<String, TelemetryValue>,
        whole: bool,
    ) -> Vec<OrderedTelemetryEvent> {
        let changed = values
            .iter()
            .filter(|(key, value)| self.0.get(*key) != Some(*value))
            .map(|(key, _)| value_event(key))
            .collect();
        if whole {
            self.0 = values;
        } else {
            self.0.extend(values);
        }
        changed
    }
}

pub(crate) fn event(name: &str, data: BTreeMap<String, TelemetryValue>) -> OrderedTelemetryEvent {
    OrderedTelemetryEvent(TelemetryEvent {
        name: name.to_owned(),
        source: 0,
        severity: Severity::Info,
        data: TelemetryValue::Map(data),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    })
}

fn value_event(key: &str) -> OrderedTelemetryEvent {
    event(
        SESSION_VALUE_EVENT,
        BTreeMap::from([("key".to_owned(), TelemetryValue::String(key.to_owned()))]),
    )
}

#[on_command(AskHost)]
fn on_ask_host(
    trigger: On<AskHost>,
    role: Res<NetworkRole>,
    guard: Res<SyncApplyGuard>,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    if cmd.action.is_empty() {
        return Err(Reject::InvalidOp("AskHost needs an action".to_owned()));
    }
    // A client only sends the request; the host's programs hear it.
    if matches!(*role, NetworkRole::Client) {
        return Ok(Ack::new(OpId::new()));
    }
    let mut data = BTreeMap::from([
        (
            "action".to_owned(),
            TelemetryValue::String(cmd.action.clone()),
        ),
        ("value".to_owned(), cmd.value.clone()),
    ]);
    if let Some(peer) = guard.0 {
        data.insert("peer".to_owned(), TelemetryValue::U64(peer.0));
    }
    commands.trigger(event(HOST_REQUEST_EVENT, data));
    Ok(Ack::new(OpId::new()))
}

#[on_command(RefuseRequest)]
fn on_refuse_request(
    trigger: On<RefuseRequest>,
    role: Res<NetworkRole>,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    if !role.is_host() {
        return Err(Reject::InvalidOp(
            "only the host of a session refuses requests".to_owned(),
        ));
    }
    commands.trigger(PeerRequestRefused {
        session: SessionId(cmd.peer),
        action: cmd.action.clone(),
        reason: cmd.reason.clone(),
    });
    Ok(Ack::new(OpId::new()))
}

#[on_command(PublishSessionValue)]
fn on_publish_session_value(
    trigger: On<PublishSessionValue>,
    role: Res<NetworkRole>,
    mut values: ResMut<SessionValues>,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    if !role.is_authoritative() {
        return Err(Reject::InvalidOp(
            "only the host publishes session values".to_owned(),
        ));
    }
    if cmd.key.is_empty() {
        return Err(Reject::InvalidOp("a session value needs a key".to_owned()));
    }
    if values.0.get(&cmd.key) != Some(&cmd.value) {
        values.0.insert(cmd.key.clone(), cmd.value.clone());
        commands.trigger(value_event(&cmd.key));
    }
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_ask_host, on_refuse_request, on_publish_session_value);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<SessionValues>();
    register_all_commands(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_the_values_leaves_the_others_as_they_are() {
        let value = |n| TelemetryValue::I64(n);
        let mut ours = SessionValues::default();
        let all = BTreeMap::from([("a".to_owned(), value(1)), ("b".to_owned(), value(2))]);
        assert_eq!(ours.adopt(all, true).len(), 2);
        let part = BTreeMap::from([("b".to_owned(), value(3))]);
        assert_eq!(ours.adopt(part.clone(), false).len(), 1);
        assert_eq!(ours.0.get("a"), Some(&value(1)));
        assert_eq!(ours.0.get("b"), Some(&value(3)));
        ours.adopt(part, true);
        assert!(
            !ours.0.contains_key("a"),
            "the whole set replaces everything"
        );
    }
}
