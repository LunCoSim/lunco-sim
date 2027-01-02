//! How QUIC sends to a player on an ordinary line.
//!
//! Everything goes as datagrams. Left to itself, quinn takes every lost packet for
//! a jam and halves its pace: on a wireless line that loses three in a hundred it
//! falls to some ten packets a second. What does not fit waits in a queue of 1 MB,
//! which is then half a minute of old positions in front of every new one.

use core::time::Duration;
use std::sync::Arc;
use wtransport::config::QuicTransportConfig;
use wtransport::quinn::congestion::BbrConfig;

/// Seconds without any packet after which a connection is given up. A page or a
/// program that loads a scene stands still for several seconds, and a line can be
/// gone for a moment. Must not be shorter than the timeout of netcode.
const PATIENCE: Duration = Duration::from_secs(30);

/// So many bytes may wait for the line; the oldest give way to new ones. Positions
/// are worthless by then, and reliable messages are sent again. It holds what both
/// reliable channels may have under way (`window.rs`).
const WAITING_BYTES: usize = 64 * 1024;

/// The settings of both ends. BBR sends at the pace the line has shown, whatever
/// gets lost on the way.
pub(crate) fn transport() -> QuicTransportConfig {
    let mut transport = QuicTransportConfig::default();
    transport
        .congestion_controller_factory(Arc::new(BbrConfig::default()))
        .datagram_send_buffer_size(WAITING_BYTES)
        .keep_alive_interval(Some(Duration::from_secs(1)))
        .max_idle_timeout(Some(PATIENCE.try_into().expect("a valid time")));
    transport
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
    use std::time::Instant;
    use wtransport::{ClientConfig, Endpoint, Identity, ServerConfig};

    const DELAY: Duration = Duration::from_millis(150);
    /// Every so-manyth packet is lost.
    const LOST: u32 = 33;

    /// A line between `near` and a host: it delays every packet and loses some.
    fn bad_line(host: SocketAddr) -> SocketAddr {
        let near = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let far = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = near.local_addr().unwrap();
        let (client, clients) = std::sync::mpsc::channel::<SocketAddr>();
        let carry = |from: UdpSocket,
                     to: UdpSocket,
                     target: Box<dyn Fn(SocketAddr) -> SocketAddr + Send>| {
            let (send, under_way) = std::sync::mpsc::channel::<(Instant, SocketAddr, Vec<u8>)>();
            std::thread::spawn(move || {
                for (due, to_whom, packet) in under_way {
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    let _ = to.send_to(&packet, to_whom);
                }
            });
            std::thread::spawn(move || {
                let mut buffer = [0; 65536];
                let mut count = 0u32;
                while let Ok((length, who)) = from.recv_from(&mut buffer) {
                    count += 1;
                    let whom = target(who);
                    // The handshake passes: this is about the pace afterwards.
                    if count > 20 && count.is_multiple_of(LOST) {
                        continue;
                    }
                    if send
                        .send((Instant::now() + DELAY, whom, buffer[..length].to_vec()))
                        .is_err()
                    {
                        break;
                    }
                }
            });
        };
        carry(
            near.try_clone().unwrap(),
            far.try_clone().unwrap(),
            Box::new(move |who| {
                let _ = client.send(who);
                host
            }),
        );
        let known = std::sync::Mutex::new(None);
        carry(
            far,
            near,
            Box::new(move |_| {
                let mut known = known.lock().unwrap();
                if let Some(newest) = clients.try_iter().last() {
                    *known = Some(newest);
                }
                known.expect("a client spoke first")
            }),
        );
        address
    }

    /// Sends 100 kB/s for some seconds; gives the part that arrived and the age of
    /// what came in the last second.
    async fn over_a_bad_line() -> (f64, Duration) {
        const PACKETS: u32 = 800;
        let start = Instant::now();
        let server = Endpoint::server(
            ServerConfig::builder()
                .with_bind_address((Ipv4Addr::LOCALHOST, 0).into())
                .with_custom_transport(Identity::self_signed(["localhost"]).unwrap(), transport())
                .build(),
        )
        .unwrap();
        let address = bad_line(server.local_addr().unwrap());
        tokio::spawn(async move {
            let connection = server.accept().await.await.unwrap().accept().await.unwrap();
            let mut beat = tokio::time::interval(Duration::from_millis(10));
            for _ in 0..PACKETS {
                beat.tick().await;
                let mut packet = vec![0; 1000];
                packet[..8].copy_from_slice(&(start.elapsed().as_micros() as u64).to_le_bytes());
                connection.send_datagram(packet).unwrap();
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        });
        let client = Endpoint::client(
            ClientConfig::builder()
                .with_bind_address((Ipv4Addr::LOCALHOST, 0).into())
                .with_no_cert_validation()
                .build(),
        )
        .unwrap();
        let connection = client
            .connect(format!("https://127.0.0.1:{}", address.port()))
            .await
            .unwrap();
        let (mut arrived, mut age) = (0u32, Duration::ZERO);
        while let Ok(Ok(packet)) =
            tokio::time::timeout(Duration::from_millis(700), connection.receive_datagram()).await
        {
            let sent = u64::from_le_bytes(packet[..8].try_into().unwrap());
            arrived += 1;
            age = start.elapsed().saturating_sub(Duration::from_micros(sent));
        }
        (f64::from(arrived) / f64::from(PACKETS), age)
    }

    /// With the defaults of quinn 0.4 arrived, the last of it 5.7 s old.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_line_that_loses_packets_stays_quick() {
        let (arrived, age) = over_a_bad_line().await;
        assert!(arrived > 0.9, "only {arrived:.2} arrived");
        assert!(age < Duration::from_millis(600), "{age:?} old");
    }
}
