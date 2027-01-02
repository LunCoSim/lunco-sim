//! How much may be under way to one peer.
//!
//! lightyear sends everything at once and sends again, several times a second,
//! what nobody has confirmed. One confirmation covers 33 packets, and packets are
//! numbered with 16 bits. A web page that stands still while it loads confirms
//! nothing: what the host has for it is sent again and again, thousands of packets
//! a second. The page then never confirms enough to catch up, or the numbers come
//! round and an old confirmation counts for a new packet, which is lost for good
//! and stops the ordered messages behind it.
//!
//! So reliable messages wait here until earlier ones have arrived. What waits
//! costs memory, not packets.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use lightyear::connection::host::HostClient;
use lightyear::link::SendPayload;
use lightyear::prelude::*;
use lightyear::transport::channel::registry::ChannelKind;
use lightyear::transport::packet::message::MessageId;
use lightyear::transport::plugin::TransportSystems;
use std::collections::VecDeque;

/// So much of one channel may be under way without a confirmation: about what one
/// confirmation covers. A single larger message goes alone.
const UNDER_WAY_BYTES: usize = 32 * 1024;

#[derive(Default)]
struct Lane {
    waiting: VecDeque<(SendPayload, f32)>,
    under_way: HashMap<MessageId, usize>,
    bytes: usize,
}

/// The reliable messages of one link that wait for their turn.
#[derive(Component, Default)]
struct Window(HashMap<ChannelKind, Lane>);

pub(crate) fn build(app: &mut App) {
    app.register_required_components::<Transport, Window>();
    app.add_observer(forget);
    app.add_systems(
        PostUpdate,
        hold_back
            .after(MessageSystems::Send)
            .before(TransportSystems::Send),
    );
}

/// A link that ended begins again with empty channels.
fn forget(ended: On<Add<Disconnected>>, mut links: Query<&mut Window>) {
    if let Ok(mut window) = links.get_mut(ended.entity) {
        window.0.clear();
    }
}

fn hold_back(mut links: Query<(&mut Transport, &mut Window), (With<Linked>, Without<HostClient>)>) {
    for (mut transport, mut window) in &mut links {
        let transport = &mut *transport;
        while let Ok((kind, bytes, priority)) = transport.recv_channel.try_recv() {
            if transport
                .channel_send(kind)
                .is_some_and(|channel| channel.mode().is_reliable())
            {
                let lane = window.0.entry(kind).or_default();
                lane.waiting.push_back((bytes, priority));
            } else if let Err(error) = transport.send_mut_erased(kind, bytes, priority) {
                error!("[net] a message was not sent: {error:?}");
            }
        }
        for (kind, lane) in &mut window.0 {
            let Some(channel) = transport.channel_send(*kind) else {
                continue;
            };
            for id in channel.message_acks() {
                if let Some(bytes) = lane.under_way.remove(id) {
                    lane.bytes -= bytes;
                }
            }
            while let Some((next, _)) = lane.waiting.front() {
                if lane.bytes > 0 && lane.bytes + next.len() > UNDER_WAY_BYTES {
                    break;
                }
                let Some((bytes, priority)) = lane.waiting.pop_front() else {
                    break;
                };
                let size = bytes.len().max(1);
                match transport.send_mut_erased(*kind, bytes, priority) {
                    Ok(Some(id)) => {
                        lane.bytes += size;
                        lane.under_way.insert(id, size);
                    }
                    Ok(None) => {}
                    Err(error) => error!("[net] a message was not sent: {error:?}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CmdChannel, Frame, ProtocolPlugin};
    use core::time::Duration;

    /// The numbers of the messages that arrived.
    #[derive(Resource, Default)]
    struct Got(Vec<u32>);

    fn read(mut links: Query<&mut MessageReceiver<Frame>>, mut got: ResMut<Got>) {
        for mut link in &mut links {
            for frame in link.receive() {
                let number = frame.0[..4].try_into().expect("a number");
                got.0.push(u32::from_le_bytes(number));
            }
        }
    }

    /// One end of a link that the test carries packets for.
    struct End {
        app: App,
        link: Entity,
    }

    impl End {
        fn new() -> Self {
            let mut app = App::new();
            app.add_plugins(bevy::app::TaskPoolPlugin::default());
            app.init_resource::<Time<Real>>();
            app.init_resource::<LocalTimeline>();
            app.init_resource::<lightyear::transport::prelude::ChannelRegistry>();
            app.add_plugins(lightyear_messages::plugin::MessagePlugin);
            app.add_plugins(ProtocolPlugin);
            app.init_resource::<Got>().add_systems(Update, read);
            app.finish();
            let link = app
                .world_mut()
                .spawn((
                    Client,
                    Link::default(),
                    Linked,
                    Transport::default(),
                    MessageSender::<Frame>::default(),
                    MessageReceiver::<Frame>::default(),
                    RemoteId(PeerId::Server),
                    LocalId(PeerId::Netcode(1)),
                    Connected,
                ))
                .id();
            app.world_mut()
                .get_mut::<Link>(link)
                .expect("the link")
                .stats
                .rtt = Duration::from_millis(50);
            Self { app, link }
        }

        /// One frame: takes what arrived, returns what it sends.
        fn frame(
            &mut self,
            now: Duration,
            arrived: Vec<lightyear::link::SendPayload>,
        ) -> Vec<lightyear::link::SendPayload> {
            let world = self.app.world_mut();
            let mut link = world.get_mut::<Link>(self.link).expect("the link");
            for packet in arrived {
                link.recv
                    .push_raw(lightyear::link::recv_payload_from_bytes(packet));
            }
            let mut time = world.resource_mut::<Time<Real>>();
            let passed = now.saturating_sub(time.elapsed());
            time.update_with_duration(passed);
            self.app.update();
            let mut link = self
                .app
                .world_mut()
                .get_mut::<Link>(self.link)
                .expect("the link");
            link.send.drain().collect()
        }
    }

    /// A page that stands still while it loads, except for one picture every
    /// `jerk_ms`, and the host that goes on meanwhile. Gives the messages that were
    /// sent and that arrived, and the most packets in one second.
    fn load(stands_ms: u64, jerk_ms: u64, end_ms: u64) -> (u32, u32, usize) {
        const PAGE_MS: u64 = 50;
        const LINE_MS: u64 = 25;
        const KEPT: usize = 300; // packets that the browser keeps for the page
        let (mut host, mut page) = (End::new(), End::new());
        let (mut down, mut up) = (VecDeque::new(), VecDeque::new());
        let (mut sent, mut got, mut most, mut second) = (0_u32, 0_u32, 0_usize, 0_usize);
        for now in (0..end_ms).step_by(10) {
            let time = Duration::from_millis(now);
            if now % 200 == 0 {
                let mut body = vec![7_u8; 10_000];
                body[..4].copy_from_slice(&sent.to_le_bytes());
                sent += 1;
                host.app
                    .world_mut()
                    .get_mut::<MessageSender<Frame>>(host.link)
                    .expect("the sender")
                    .send::<CmdChannel>(Frame(body));
            }
            let out = host.frame(time, arrived(&mut up, now));
            second = if now % 1000 == 0 { 0 } else { second } + out.len();
            most = most.max(second);
            down.extend(out.into_iter().map(|packet| (now + LINE_MS, packet)));
            while down.len() > KEPT {
                down.pop_front();
            }
            let stands = (500..stands_ms).contains(&now) && now % jerk_ms != 0;
            if now % PAGE_MS == 0 && !stands {
                let out = page.frame(time, arrived(&mut down, now));
                up.extend(out.into_iter().map(|packet| (now + LINE_MS, packet)));
                for number in page.app.world_mut().resource_mut::<Got>().0.drain(..) {
                    assert_eq!(number, got, "in order, none missing");
                    got += 1;
                }
            }
        }
        (sent, got, most)
    }

    fn arrived(line: &mut VecDeque<(u64, SendPayload)>, now: u64) -> Vec<SendPayload> {
        let here = line.iter().take_while(|(at, _)| *at <= now).count();
        line.drain(..here).map(|(_, packet)| packet).collect()
    }

    #[test]
    fn a_page_that_loads_slowly_catches_up() {
        for (stands_ms, jerk_ms, end_ms) in [
            (500, 1_000, 10_000),
            (25_000, 25_000, 40_000),
            (40_000, 3_000, 60_000),
        ] {
            let (sent, got, most) = load(stands_ms, jerk_ms, end_ms);
            assert!(sent - got < 5, "{} messages behind", sent - got);
            assert!(most < 500, "{most} packets in one second");
        }
    }
}
