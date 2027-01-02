//! lightyear protocol: two messages-on-channels carrying our serialized
//! envelopes. Tiny + stable on purpose — all semantics live in `lunco-api`.

use bevy::prelude::*;
use core::time::Duration;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

/// One serialized `lunco_networking_sync::sync::SyncEnvelope` on the wire.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Frame(pub Vec<u8>);

/// Reliable, ordered channel — commands, handshake, spawn replication.
pub(crate) struct CmdChannel;

/// Best-effort channel — state snapshots (latest-ish wins).
pub(crate) struct SnapChannel;

/// Reliable, ordered channel for **bulk** payloads — the scenario manifest
/// (and, Phase 3, the asset chunk stream). Separate from [`CmdChannel`] so a
/// large manifest / a multi-MB asset transfer can't head-of-line-block the
/// join-critical, latency-sensitive traffic on `CmdChannel` (Handshake,
/// Ownership, Profiles, AcquireControl, spawn). Both are `OrderedReliable`;
/// they're independent lightyear channels, so backpressure on one doesn't
/// stall the other.
pub(crate) struct BulkChannel;

/// A message is sent again when nothing confirmed it for 1.5 round trips, but not
/// before a slow picture on the other side could have sent its confirmation.
const RELIABLE: ReliableSettings = ReliableSettings {
    rtt_resend_factor: 1.5,
    rtt_resend_min_delay: Duration::from_millis(100),
};

/// How long a confirmation still counts. The round trip is measured without the
/// time that the other side takes for a picture, and lightyear forgets a packet
/// after 1.5 round trips. Somebody who draws slower than that, such as a web page
/// that loads, would confirm every packet too late: nothing would ever count as
/// delivered, and the ordered messages would stop for good.
const CONFIRMATION: PacketNackSettings = PacketNackSettings {
    rtt_multiplier: 1.5,
    jitter_multiplier: 2.0,
    minimum_timeout: Duration::from_secs(5),
    maximum_timeout: Duration::from_secs(10),
};

fn keep_confirmations(added: On<Add<Transport>>, mut links: Query<&mut Transport>) {
    if let Ok(mut link) = links.get_mut(added.entity) {
        link.set_packet_nack_settings(CONFIRMATION);
    }
}

/// Registers the message type + the three channels, all bidirectional.
pub(crate) struct ProtocolPlugin;

impl Plugin for ProtocolPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(keep_confirmations);
        crate::window::build(app);

        app.register_message::<Frame>()
            .add_direction(NetworkDirection::Bidirectional);

        app.add_channel::<CmdChannel>(ChannelSettings {
            mode: ChannelMode::OrderedReliable(RELIABLE),
            ..default()
        })
        .add_direction(NetworkDirection::Bidirectional);

        app.add_channel::<SnapChannel>(ChannelSettings {
            mode: ChannelMode::UnorderedUnreliable,
            ..default()
        })
        .add_direction(NetworkDirection::Bidirectional);

        app.add_channel::<BulkChannel>(ChannelSettings {
            mode: ChannelMode::OrderedReliable(RELIABLE),
            ..default()
        })
        .add_direction(NetworkDirection::Bidirectional);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_link_waits_for_the_confirmations_of_a_slow_page() {
        let mut app = App::new();
        app.add_observer(keep_confirmations);
        let link = app.world_mut().spawn(Transport::default()).id();
        let kept = app
            .world()
            .get::<Transport>(link)
            .expect("the link keeps its transport")
            .packet_nack_settings();
        assert_eq!(kept, CONFIRMATION);
        assert!(kept.minimum_timeout > Duration::from_secs(3));
    }
}
