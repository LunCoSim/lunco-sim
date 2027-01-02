//! Host (listen-server) adapter: WebTransport server + connection lifecycle +
//! outbox→clients / clients→inbox ferry. Native only.

use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use lightyear::netcode::NetcodeServer;
use lightyear::netcode::server_plugin::NetcodeConfig;
use lightyear::prelude::server::*;
use lightyear::prelude::*;
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use lunco_command_contracts::{SessionId, SyncChannel};
use lunco_core_runtime::SimTick;
use lunco_core_session::{NetStatus, SessionProfiles, SessionRegistry};
use lunco_doc_bevy::JournalResource;
use lunco_networking_core::session::{
    BrokenJoints, CommandedVessels, ProgramsWithModels, VesselInputs, broken_joint_ids,
    vessel_inputs,
};
use lunco_networking_scenario::{
    ScenarioAsset, ScenarioJournalHead, ScenarioManifestMsg, cid_for_content, scenario_revision,
};
use lunco_networking_sync::scenario_sync::ScenarioManifestResource;
use lunco_networking_sync::sync::{
    BrokenJointsMsg, HandshakeMsg, HostPaceMsg, MAX_SNAPSHOT_ENTRIES, MAX_WHEEL_SPIN_ENTRIES,
    NetworkConfig, NetworkTimingSettings, OwnershipMsg, PausedSystemsMsg, PeerInterest,
    ProfilesMsg, ProgramModelsMsg, ReplicationState, SessionValuesMsg, SnapshotMsg, SyncEnvelope,
    SyncInbox, SyncOutbox, TimeTransportMsg, VesselInputsMsg, ViewCenters, WheelSpinMsg,
    paused_system_entries,
};
use lunco_workspace::twin_findings::{TwinFinding, TwinFindings};
use lunco_workspace::{Twin, TwinAdded, WorkspaceResource};

/// Host-authoritative map: live connection (deterministic netcode peer key) →
/// **server-assigned** [`SessionId`]. The authority id is drawn from server
/// entropy at connect (`lunco_id::random_session_id`), NOT derived from the
/// client-chosen netcode id, so a client can neither pick nor guess its own
/// identity (review H4) and two clients cannot collide (H5). Every authority
/// decision — RBAC, ownership, and the inbound-sender binding in `host_recv_inbox`
/// — keys off this value; the client only learns its id from the handshake. The
/// peer key (a deterministic function of the connection) is just the lookup
/// handle; it never becomes the authority id.
#[derive(Resource, Default)]
struct AssignedSessions {
    by_peer: std::collections::HashMap<u64, SessionId>,
    /// Client entity → its connection peer key, so a disconnect can still
    /// resolve (and free) the session when the despawning client entity no
    /// longer exposes `RemoteId` by the time the observer runs.
    by_entity: std::collections::HashMap<Entity, u64>,
}

impl AssignedSessions {
    /// Allocate (or return the existing) server session for a connection key.
    fn assign(&mut self, peer_key: u64, entity: Entity) -> SessionId {
        self.by_entity.insert(entity, peer_key);
        *self
            .by_peer
            .entry(peer_key)
            .or_insert_with(|| SessionId(lunco_id::random_session_id()))
    }
    fn get(&self, peer_key: u64) -> Option<SessionId> {
        self.by_peer.get(&peer_key).copied()
    }
    fn peer_key_of(&self, entity: Entity) -> Option<u64> {
        self.by_entity.get(&entity).copied()
    }
    fn remove(&mut self, peer_key: u64) -> Option<SessionId> {
        self.by_entity.retain(|_, k| *k != peer_key);
        self.by_peer.remove(&peer_key)
    }
}

use crate::protocol::{BulkChannel, CmdChannel, Frame, SnapChannel};
use crate::shared::{PROTOCOL_ID, is_dev_netcode_key, netcode_key, peer_to_session};
use lunco_networking_sync::codec::{deserialize_env, serialize_env};

use lunco_storage::{FileStorage, Storage, StorageHandle};
use std::path::{Path, PathBuf};
use wtransport::tls::{Certificate, CertificateChain, PrivateKey};

/// Env vars naming a CA-signed cert + key (PEM). When both are set the host
/// serves that identity and browsers validate via the normal chain — no digest.
/// Typical production values point at certbot's output, e.g.
/// `/etc/letsencrypt/live/sandbox.lunco.space/{fullchain,privkey}.pem`.
const ENV_TLS_CERT: &str = "LUNCO_TLS_CERT";
const ENV_TLS_KEY: &str = "LUNCO_TLS_KEY";

/// Resolve explicit `(cert_path, key_path)` PEM paths to serve, or `None` for
/// the dev self-signed path. Two ways to point at a cert, CLI taking precedence:
///
/// - **CLI** `--cert <path>` (the easy "just say where they are"):
///   - a **directory** (e.g. a certbot live dir) → `<dir>/fullchain.pem` +
///     `<dir>/privkey.pem`. So `--cert /etc/letsencrypt/live/sandbox.lunco.space`
///     is all you need.
///   - a **file** (extension `.pem`/`.crt`/`.cer`, case-insensitive) → that cert; the key comes from
///     `--key <file>`, else the sibling `privkey.pem` next to it.
/// - **Env** (fallback): `LUNCO_TLS_CERT` + `LUNCO_TLS_KEY`, both required.
/// `--key` overrides the default key for both file and directory certificate paths.
///
/// `None` ⇒ both unset and no `--cert` ⇒ dev self-signed.
fn resolve_cert_paths(
    args: impl IntoIterator<Item = std::ffi::OsString>,
    env_cert: Option<std::ffi::OsString>,
    env_key: Option<std::ffi::OsString>,
) -> Result<Option<(PathBuf, PathBuf)>, String> {
    let mut cli_cert = None;
    let mut cli_key = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let target = if arg == "--cert" {
            Some(&mut cli_cert)
        } else if arg == "--key" {
            Some(&mut cli_key)
        } else {
            None
        };
        if let Some(target) = target {
            let value = args
                .next()
                .filter(|value| {
                    !value.is_empty()
                        && !value.to_str().is_some_and(|value| value.starts_with("--"))
                })
                .ok_or_else(|| format!("TLS: {} requires a path", arg.to_string_lossy()))?;
            if target.replace(PathBuf::from(value)).is_some() {
                return Err(format!(
                    "TLS: {} was specified more than once",
                    arg.to_string_lossy()
                ));
            }
        }
    }
    if let Some(cert) = cli_cert {
        let is_file = cert
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|extension| {
                ["pem", "crt", "cer"]
                    .iter()
                    .any(|known| extension.eq_ignore_ascii_case(known))
            });
        let default_key = if is_file {
            cert.with_file_name("privkey.pem")
        } else {
            cert.join("privkey.pem")
        };
        let cert = if is_file {
            cert
        } else {
            cert.join("fullchain.pem")
        };
        return Ok(Some((cert, cli_key.unwrap_or(default_key))));
    }
    if cli_key.is_some() {
        return Err("TLS: --key requires --cert".into());
    }
    match (env_cert, env_key) {
        (Some(cert), Some(key)) if !cert.is_empty() && !key.is_empty() => {
            Ok(Some((cert.into(), key.into())))
        }
        (None, None) => Ok(None),
        _ => Err(format!(
            "TLS: {ENV_TLS_CERT} and {ENV_TLS_KEY} must both contain paths"
        )),
    }
}

/// Seconds without any packet after which a connection is given up. The
/// WebTransport endpoint of lightyear gives up after 5 s; a user whose line is
/// gone for a moment would have to start again.
const PATIENCE_SECS: u64 = 30;

/// The address that clients connect to. Takes the place of lightyear's
/// `WebTransportEndpoint`, whose plugin still accepts the sessions.
#[derive(Component)]
struct PatientEndpoint {
    /// TLS identity of the server.
    certificate: Identity,
}

fn open_endpoint(
    trigger: On<LinkStart>,
    query: Query<(Entity, &PatientEndpoint, &LocalAddr), (Without<Linking>, Without<Linked>)>,
    mut commands: Commands,
) {
    let Ok((entity, endpoint, address)) = query.get(trigger.entity) else {
        return;
    };
    let (certificate, address) = (endpoint.certificate.clone_identity(), address.0);
    commands.queue(move |world: &mut World| {
        let config = aeronet_webtransport::server::ServerConfig::builder()
            .with_bind_address(address)
            .with_identity(certificate)
            .keep_alive_interval(Some(core::time::Duration::from_secs(1)))
            .max_idle_timeout(Some(core::time::Duration::from_secs(PATIENCE_SECS)))
            .expect("a valid time")
            .build();
        let server = world.spawn((
            lightyear_aeronet::AeronetLinkOf(entity),
            Name::from("WebTransportServer"),
        ));
        aeronet_webtransport::server::WebTransportServer::open(config).apply(server);
    });
}

/// Explicit certificate failures reject host admission. Omitted certificate
/// configuration creates a self-signed development identity. Its digest belongs
/// to the session's invite/status resource.
fn resolve_identity() -> Result<(Identity, String), String> {
    let identity = match resolve_cert_paths(
        std::env::args_os(),
        std::env::var_os(ENV_TLS_CERT),
        std::env::var_os(ENV_TLS_KEY),
    )? {
        Some((cert_path, key_path)) => {
            let identity = load_pem_identity(&cert_path, &key_path)?;
            info!("TLS: WebTransport using cert from {}", cert_path.display());
            identity
        }
        None => Identity::self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()])
            .map_err(|error| format!("TLS: cannot create self-signed certificate: {error}"))?,
    };
    validate_identity(&identity)?;
    let digest = certificate_digest(&identity)?;
    Ok((identity, digest))
}

/// Compute and log the first certificate's DER-SHA256 digest for this session.
fn certificate_digest(identity: &Identity) -> Result<String, String> {
    let certificate = identity
        .certificate_chain()
        .as_slice()
        .first()
        .ok_or_else(|| "TLS: certificate chain is empty".to_string())?;
    let digest = format!("{}", certificate.hash());
    info!("TLS: WebTransport cert digest: {digest}");
    Ok(digest
        .chars()
        .filter(char::is_ascii_hexdigit)
        .map(|character| character.to_ascii_lowercase())
        .collect())
}

/// Best-guess primary LAN IPv4 for the invite-link prefill: open a UDP socket
/// "to" a routable address (no packets are sent — `connect` only sets the route)
/// and read back which local interface would be used. Returns `None` with no
/// default route. Std-only, no dependency.
fn primary_lan_ip() -> Option<std::net::IpAddr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    sock.local_addr().ok().map(|a| a.ip())
}

/// Host-side handle to the HTTP **bytes plane** (`GET <base_url><cid>`).
///
/// The manifest — which CIDs a scenario needs — stays on the authenticated QUIC
/// session; only the opaque blobs move over HTTP. That split exists because
/// lightyear's reliable sender queues without bound (`buffer_send` never rejects),
/// so pushing a multi-MB twin through `AssetChunkMsg` saturates the link and
/// delivery stalls. HTTP inherits the OS's flow control instead.
///
/// Absent (resource missing) when the host was built without `transport-http`, or
/// the operator disabled it: `asset_base_url` then stays `None` and clients fall
/// back to the in-session chunk path.
#[cfg(feature = "transport-http")]
#[derive(Resource)]
pub(crate) struct AssetHttpServer {
    /// What clients prepend to a CID. Ends with `/`.
    pub(crate) base_url: String,
    /// Shared CID-string → path index, read by the HTTP handler.
    index: lunco_api_transport::transports::assets::AssetIndex,
}

#[cfg(feature = "transport-http")]
impl AssetHttpServer {
    /// Start the listener and derive the advertised base URL.
    ///
    /// Two env knobs, because the listener's address and the URL clients are told
    /// to use are not the same thing behind a proxy:
    /// - `LUNCO_ASSET_BIND` (default `0.0.0.0`) — where to listen. Set `127.0.0.1`
    ///   when nginx fronts this, so the proxy is the only public door.
    /// - `LUNCO_ASSET_BASE_URL` (default `http://<lan-ip>:<port>/scenario-assets/`)
    ///   — what to advertise. The web deployment sets `/scenario-assets/`: an https
    ///   page cannot fetch `http://host:5889` (mixed content) and `web_fetch` is
    ///   same-origin by construction, so nginx reverse-proxies that path here. It
    ///   must NOT be `/assets/` — that's bevy's web asset root (shaders, scenes).
    pub(crate) fn start(port: u16) -> Self {
        let index: lunco_api_transport::transports::assets::AssetIndex = Default::default();
        let bind_host = std::env::var("LUNCO_ASSET_BIND").unwrap_or_else(|_| "0.0.0.0".to_string());
        lunco_api_transport::transports::assets::spawn_asset_server(
            format!("{bind_host}:{port}"),
            index.clone(),
        );
        let base_url = std::env::var("LUNCO_ASSET_BASE_URL").unwrap_or_else(|_| {
            let host = primary_lan_ip()
                .map(|ip| ip.to_string())
                .unwrap_or_else(|| "127.0.0.1".to_string());
            format!("http://{host}:{port}/scenario-assets/")
        });
        info!("[net] serving scenario assets over HTTP at {base_url}");
        Self { base_url, index }
    }

    /// Republish the CID→path index for a freshly built manifest. Replaces the map
    /// wholesale: a stale CID from a previous scenario must never serve bytes.
    pub(crate) fn publish(&self, cid_paths: &[(Vec<u8>, PathBuf)]) {
        let Ok(mut map) = self.index.write() else {
            warn!("[net] asset index poisoned; HTTP asset serving is stale");
            return;
        };
        map.clear();
        for (cid, path) in cid_paths {
            // Key on the canonical base32 string — exactly what a client puts in
            // the URL — so the handler never parses or trusts caller-shaped input.
            if let Some(cid) = lunco_networking_scenario::cid_from_bytes(cid) {
                map.insert(cid.to_string(), path.clone());
            }
        }
    }
}

/// Validate the exact TLS pair before the transport's infallible identity path.
fn validate_identity(identity: &Identity) -> Result<(), String> {
    use wtransport::tls::rustls;
    let certificates = identity
        .certificate_chain()
        .as_slice()
        .iter()
        .map(|certificate| rustls::pki_types::CertificateDer::from(certificate.der().to_vec()))
        .collect();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(
        identity.private_key().secret_der().to_vec(),
    ));
    // This is the same fallible certificate/key check used by rustls's
    // with_single_cert, before wtransport's infallible identity path.
    rustls::sign::CertifiedKey::from_der(
        certificates,
        key,
        &rustls::crypto::ring::default_provider(),
    )
    .map_err(|error| format!("TLS certificate/private key rejected: {error}"))?;
    Ok(())
}

/// Read native PEM paths through storage; parse at the TLS owner.
fn load_pem_identity(cert_path: &Path, key_path: &Path) -> Result<Identity, String> {
    let storage = FileStorage::new();
    let cert_bytes = storage
        .read_sync(&StorageHandle::File(cert_path.to_path_buf()))
        .map_err(|e| format!("read cert {}: {e:?}", cert_path.display()))?;
    let key_bytes = storage
        .read_sync(&StorageHandle::File(key_path.to_path_buf()))
        .map_err(|e| format!("read key {}: {e:?}", key_path.display()))?;
    identity_from_pem(&cert_bytes, &key_bytes)
}

fn identity_from_pem(cert_bytes: &[u8], key_bytes: &[u8]) -> Result<Identity, String> {
    let mut cert_rd = cert_bytes;
    let certs = rustls_pemfile::certs(&mut cert_rd)
        .map(|r| {
            r.map_err(|e| format!("parse cert PEM: {e}"))
                .and_then(|der| {
                    Certificate::from_der(der.as_ref().to_vec())
                        .map_err(|e| format!("invalid certificate: {e:?}"))
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if certs.is_empty() {
        return Err("TLS: no CERTIFICATE blocks in certificate PEM".into());
    }

    let mut key_rd = key_bytes;
    let key_der = rustls_pemfile::private_key(&mut key_rd)
        .map_err(|e| format!("parse key PEM: {e}"))?
        .ok_or_else(|| "TLS: no PRIVATE KEY block in key PEM".to_string())?;
    if !matches!(
        &key_der,
        wtransport::tls::rustls::pki_types::PrivateKeyDer::Pkcs8(_)
    ) {
        return Err("WebTransport private key must use PKCS#8 PEM encoding".into());
    }
    // certbot writes PKCS#8 (`BEGIN PRIVATE KEY`); wtransport wraps the DER as such.
    let private_key = PrivateKey::from_der_pkcs8(key_der.secret_der().to_vec());

    Ok(Identity::new(CertificateChain::new(certs), private_key))
}

/// Prepared host inputs contain no admitted transport or ECS state.
pub(crate) struct PreparedHost {
    identity: Identity,
    digest: String,
    netcode_key: [u8; 32],
    address: SocketAddr,
    max_users: usize,
}

/// Users a host admits at once unless `LUNCO_MAX_USERS` says otherwise, and the
/// most that the transport can carry.
const MOST_USERS: usize = 256;

fn resolve_max_users(value: Option<&str>) -> Result<usize, String> {
    let Some(value) = value else {
        return Ok(MOST_USERS);
    };
    value
        .trim()
        .parse()
        .ok()
        .filter(|count| (1..=MOST_USERS).contains(count))
        .ok_or_else(|| format!("LUNCO_MAX_USERS={value}: it must be 1..={MOST_USERS}"))
}

fn resolve_host_bind(value: Option<&str>, key: &[u8; 32]) -> Result<IpAddr, String> {
    let default = if is_dev_netcode_key(key) {
        "127.0.0.1"
    } else {
        "0.0.0.0"
    };
    let value = value.unwrap_or(default);
    let ip = value
        .parse::<IpAddr>()
        .map_err(|error| format!("invalid LUNCO_NET_BIND={value}: {error}"))?;
    if is_dev_netcode_key(key) && !ip.is_loopback() {
        return Err(format!(
            "refusing non-loopback WebTransport bind {ip} with the development netcode key; provide LUNCO_NETCODE_KEY or LUNCO_NETCODE_KEY_FILE"
        ));
    }
    Ok(ip)
}

pub(crate) fn prepare_host(port: u16) -> Result<PreparedHost, String> {
    if port == 0 {
        return Err("host port must be 1..=65535".into());
    }
    let netcode_key = netcode_key()?;
    let bind_host = std::env::var_os("LUNCO_NET_BIND")
        .map(|value| {
            value
                .into_string()
                .map_err(|_| "LUNCO_NET_BIND is not valid UTF-8".to_string())
        })
        .transpose()?;
    let bind_ip = resolve_host_bind(bind_host.as_deref(), &netcode_key)?;
    let max_users = resolve_max_users(std::env::var("LUNCO_MAX_USERS").ok().as_deref())?;
    let (identity, digest) = resolve_identity()?;
    Ok(PreparedHost {
        identity,
        digest,
        netcode_key,
        address: SocketAddr::new(bind_ip, port),
        max_users,
    })
}

/// Admit a fully validated host, then register its lifecycle and ferry systems.
pub(crate) fn setup_host(app: &mut App, prepared: PreparedHost) {
    let PreparedHost {
        identity,
        digest,
        netcode_key,
        address: server_addr,
        max_users,
    } = prepared;
    let port = server_addr.port();

    // Seed the *Copy invite link* prefill (LAN IP:port) + the cert digest a
    // browser guest must pin, onto the always-on NetStatus seam so the workbench
    // menu can offer them with no networking dependency.
    {
        let mut status = app.world_mut().resource_mut::<NetStatus>();
        if let Some(ip) = primary_lan_ip() {
            status.invite_hint = format!("{ip}:{port}");
            info!("[net] invite hint (LAN): {}", status.invite_hint);
        }
        status.invite_digest = digest;
    }

    let server = app
        .world_mut()
        .spawn((
            Name::new("LunCoServer"),
            NetcodeServer::new(NetcodeConfig {
                protocol_id: PROTOCOL_ID,
                private_key: netcode_key,
                // 30s (default was ~10s): match the client QUIC `max_idle_timeout`
                // so a client that stalls during heavy startup (USD scene load +
                // Modelica cosim compile) or under host load isn't reaped before
                // its loop resumes. Without this the netcode layer dropped clients
                // ("Disconnection from netcode client …") seconds after connect.
                client_timeout_secs: 30,
                // Whoever comes when the host is full is told so and not admitted.
                max_clients: max_users,
                ..default()
            }),
            LocalAddr(server_addr),
            PatientEndpoint {
                certificate: identity,
            },
            lightyear::link::endpoint::Endpoint::default(),
        ))
        .id();
    info!("[net] host listening on {server_addr}");

    app.add_systems(Startup, move |mut commands: Commands| {
        commands.trigger(Start { entity: server });
    });
    app.init_resource::<AssignedSessions>();
    // Scenario distribution: the host's "current scenario" publisher resource,
    // plus the in-flight off-thread manifest build. The build is spawned from a
    // `Startup` system (below) rather than inline here so the
    // `AsyncComputeTaskPool` is initialized before the first spawn.
    app.init_resource::<ScenarioManifestResource>();
    app.init_resource::<PendingScenarioManifest>();
    app.init_resource::<lunco_assets_core::FileClosureLimits>();
    // Phase-3 host-only serving state: CID→path index (filled by
    // `drive_scenario_manifest`) + in-flight off-thread read jobs. These back the
    // in-session (QUIC) chunk path, which remains as the fallback when no HTTP
    // asset endpoint is advertised.
    app.init_resource::<lunco_networking_sync::scenario_sync::HostAssetPaths>();
    app.init_resource::<lunco_networking_sync::scenario_sync::AssetServeTasks>();
    // The HTTP bytes plane. Opt out with `LUNCO_ASSET_PORT=0` (clients then fall
    // back to in-session streaming, viable only for small scenarios).
    #[cfg(feature = "transport-http")]
    {
        let asset_port = std::env::var("LUNCO_ASSET_PORT")
            .ok()
            .and_then(|v| v.parse::<u16>().ok())
            .unwrap_or(lunco_api_transport::transports::assets::DEFAULT_ASSET_PORT);
        if asset_port != 0 {
            app.insert_resource(AssetHttpServer::start(asset_port));
        } else {
            info!("[net] LUNCO_ASSET_PORT=0 — HTTP asset serving disabled");
        }
    }
    // Bidirectional ingest: queue of client-offered imported assets.
    app.init_resource::<lunco_networking_sync::scenario_sync::PendingAssetOffers>();
    // Presence: client-side queue of host-sent experiment run-status updates
    // (required by `InboundClientCtx`, so init'd for both roles here).
    app.init_resource::<lunco_networking_sync::sync::PendingRunStatus>();
    // Public rebuild seam (mid-session content → manifest rebuild).
    app.init_resource::<lunco_networking_sync::sync::RequestManifestRebuild>();
    // Connect-time journal replay queue (review N5) — metered by
    // `replay_journal_chunks` instead of blasted from the connect observer.
    app.init_resource::<PendingJournalReplay>();
    app.add_systems(Startup, spawn_initial_scenario_manifest);

    app.add_observer(open_endpoint);
    app.add_observer(on_server_connected);
    app.add_observer(on_server_disconnected);
    app.add_observer(on_twin_added_host);
    app.add_observer(on_twin_closed_host);
    app.add_systems(PreUpdate, reconcile_host_scenario_owner);
    app.add_systems(Update, report_missing_twin_uuid);
    app.add_systems(
        PreUpdate,
        rest_silent_controllers
            .after(LinkSystems::Receive)
            .before(ConnectionSystems::Receive),
    );
    // NOTE: these MUST stay in `Update` (the lightyear message ferry). Moving them
    // to `FixedUpdate` silently breaks the RELIABLE `CmdChannel` (client→host
    // AcquireControl/SpawnEntity never arrive) — lightyear's reliable flush is
    // schedule-sensitive. The render-throttle-when-unfocused issue (this peer's
    // `Update` drops to ~5 Hz, so the ferry sends snapshots in bursts) is handled
    // WITHOUT touching the ferry: snapshot GENERATION (`gather_snapshot`) runs in
    // `FixedUpdate` at a steady 20 Hz and tick-stamps each batch, and the client
    // interpolates in tick-space (`interpolate_proxies`), so bursty sends still
    // render smoothly. See `lunco_networking_sync::sync::SyncPlugin`.
    app.add_systems(
        Update,
        (
            // Ferry order within the frame: recv → drain (the shared SyncPlugin
            // system) → host-authoritative pushes → send, so a client command or a
            // relay processed this frame is also SENT this frame, not next (up to
            // ~200 ms later when the host's `Update` is render-throttled while
            // unfocused). Intra-`Update` ordering only — the systems stay in
            // `Update` as the reliable-flush note above requires.
            host_recv_inbox.before(lunco_networking_sync::sync::drain_sync_inbox),
            update_host_netstatus,
            // Phase-3: turn queued client asset requests into off-thread read
            // jobs. Doesn't touch the lightyear sender, so it runs parallel; must
            // follow the drain that fills `PendingAssetRequests`.
            lunco_networking_sync::scenario_sync::serve_asset_requests
                .after(lunco_networking_sync::sync::drain_sync_inbox),
            // Bidirectional ingest: write client-offered imported assets into the
            // twin + rebuild the manifest. Follows the drain that fills the queue.
            ingest_asset_offers.after(lunco_networking_sync::sync::drain_sync_inbox),
            // Public rebuild seam: any subsystem that wrote new twin content (e.g.
            // a finished experiment result) sets `RequestManifestRebuild`; this
            // services it so already-connected peers pull the bytes now. Ordered
            // before the drive/broadcast pair so the build kicks off same frame.
            (follow_scene_datasets, service_manifest_rebuild_request)
                .chain()
                .before(drive_scenario_manifest),
            // `assemble_and_send_snapshots` shares `ServerMultiMessageSender` with
            // `host_send_outbox`, so chain (not parallel) to avoid the param conflict;
            // it edge-detects `ReplicationState.generation` to fire once per gather.
            (
                // Publish a finished off-thread manifest build BEFORE the
                // broadcast that edge-detects the resource, so a scenario opened
                // this frame ships the same frame.
                drive_scenario_manifest,
                broadcast_ownership,
                broadcast_paused_systems,
                (broadcast_broken_joints, broadcast_program_models).chain(),
                broadcast_vessel_inputs,
                broadcast_session_values
                    .run_if(resource_exists_and_changed::<lunco_core_session::SessionValues>),
                broadcast_profiles,
                broadcast_time_transport
                    .run_if(resource_exists_and_changed::<lunco_time::TimeTransport>),
                broadcast_host_pace.run_if(resource_exists::<lunco_time::TimeTransport>),
                broadcast_scenario_manifest,
                host_send_outbox,
                host_send_direct,
                assemble_and_send_snapshots,
                // Connect-time journal history, chunked + budgeted (review N5).
                // Shares `ServerMultiMessageSender` with the sends above → chained.
                // Ordered AFTER them so a joiner's session-context frames are never
                // stuck behind its (potentially thousands of entries) history.
                replay_journal_chunks,
                // Phase-3: poll finished read jobs and stream their chunks to the
                // requesting peer. Shares `ServerMultiMessageSender` with the two
                // sends above, so it's chained (not parallel) to avoid the param
                // conflict.
                drain_and_send_asset_chunks,
            )
                .chain()
                .after(lunco_networking_sync::sync::drain_sync_inbox),
        ),
    );
}

/// Broadcast the authoritative ownership table to all clients whenever it
/// changes (a claim or release). Reliable channel so the who-owns-what view
/// stays consistent. Host-only (registered in `setup_host`).
fn broadcast_ownership(
    registry: Res<SessionRegistry>,
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    mut outbox: ResMut<SyncOutbox>,
    mut last_scope: Local<Option<lunco_core_session::ReplicationScope>>,
) {
    let Some(scope) = facts.host_scene_scope() else {
        return;
    };
    if !registry.is_changed() && *last_scope == Some(scope) {
        return;
    }
    *last_scope = Some(scope);
    outbox.0.push((
        SyncChannel::CommandBus,
        SyncEnvelope::Ownership(OwnershipMsg {
            scope: lunco_networking_sync::scope::wire_scope(scope),
            entries: registry.snapshot(),
        }),
    ));
}

/// Broadcast the systems the host has paused to all clients whenever the list
/// changes. Reliable channel. Host-only (registered in `setup_host`).
fn broadcast_paused_systems(
    paused: Query<(
        &lunco_core::GlobalEntityId,
        &lunco_core::SimulationObjectPaused,
    )>,
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    mut outbox: ResMut<SyncOutbox>,
    mut last: Local<Option<PausedSystemsMsg>>,
) {
    if paused.is_empty() && last.as_ref().is_none_or(|sent| sent.systems.is_empty()) {
        return;
    }
    let Some(scope) = facts.host_scene_scope() else {
        return;
    };
    let report = PausedSystemsMsg {
        scope: lunco_networking_sync::scope::wire_scope(scope),
        systems: paused_system_entries(&paused),
    };
    if last.as_ref() == Some(&report) {
        return;
    }
    *last = Some(report.clone());
    outbox
        .0
        .push((SyncChannel::CommandBus, SyncEnvelope::PausedSystems(report)));
}

/// Broadcast the joints that broke on the host to all clients whenever the list
/// changes. Reliable channel. Host-only (registered in `setup_host`).
fn broadcast_broken_joints(
    broken: BrokenJoints,
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    mut outbox: ResMut<SyncOutbox>,
    mut last: Local<Option<BrokenJointsMsg>>,
) {
    if broken.is_empty() && last.as_ref().is_none_or(|sent| sent.joints.is_empty()) {
        return;
    }
    let Some(scope) = facts.host_scene_scope() else {
        return;
    };
    let report = BrokenJointsMsg {
        scope: lunco_networking_sync::scope::wire_scope(scope),
        joints: broken_joint_ids(&broken),
    };
    if last.as_ref() == Some(&report) {
        return;
    }
    *last = Some(report.clone());
    outbox
        .0
        .push((SyncChannel::CommandBus, SyncEnvelope::BrokenJoints(report)));
}

/// Broadcast which model each program runs whenever one changes. Reliable
/// channel. Host-only (registered in `setup_host`).
fn broadcast_program_models(
    programs: ProgramsWithModels,
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    mut outbox: ResMut<SyncOutbox>,
    mut last: Local<Option<ProgramModelsMsg>>,
) {
    if programs.is_empty() && last.as_ref().is_none_or(|sent| sent.programs.is_empty()) {
        return;
    }
    let Some(scope) = facts.host_scene_scope() else {
        return;
    };
    let report = ProgramModelsMsg::of(lunco_networking_sync::scope::wire_scope(scope), &programs);
    if last.as_ref() == Some(&report) {
        return;
    }
    *last = Some(report.clone());
    outbox
        .0
        .push((SyncChannel::CommandBus, SyncEnvelope::ProgramModels(report)));
}

/// Broadcast the values the host's programs published that changed.
/// Reliable channel. Host-only (registered in `setup_host`). A client drops them
/// with the scene, so a scene without values needs no message.
fn broadcast_session_values(
    values: Res<lunco_core_session::SessionValues>,
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    mut outbox: ResMut<SyncOutbox>,
    mut told: Local<Option<SessionValuesMsg>>,
) {
    if values.0.is_empty() {
        return;
    }
    let Some(scope) = facts.host_scene_scope() else {
        return;
    };
    let scope = lunco_networking_sync::scope::wire_scope(scope);
    let before = told
        .as_ref()
        .filter(|told| told.scope == scope && told.values.keys().all(|k| values.0.contains_key(k)));
    let changed = values
        .0
        .iter()
        .filter(|(key, value)| before.and_then(|told| told.values.get(*key)) != Some(*value))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let whole = before.is_none();
    *told = Some(SessionValuesMsg {
        scope: scope.clone(),
        values: values.0.clone(),
        whole: true,
    });
    outbox.0.push((
        SyncChannel::CommandBus,
        SyncEnvelope::SessionValues(SessionValuesMsg {
            scope,
            values: changed,
            whole,
        }),
    ));
}

/// Broadcast the command inputs of each replicated vessel when one of them
/// changes, at most once per snapshot interval. Reliable channel. Host-only
/// (registered in `setup_host`).
fn broadcast_vessel_inputs(
    vessels: CommandedVessels,
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    config: Res<NetworkConfig>,
    real: Res<Time<Real>>,
    mut outbox: ResMut<SyncOutbox>,
    mut sent: Local<Vec<VesselInputs>>,
    mut last_scope: Local<Option<lunco_core_session::ReplicationScope>>,
    mut last_sent: Local<f64>,
) {
    let now = real.elapsed_secs_f64();
    if now - *last_sent < 1.0 / f64::from(config.replication_hz.max(1.0)) {
        return;
    }
    let Some(scope) = facts.host_scene_scope() else {
        return;
    };
    if last_scope.replace(scope) != Some(scope) {
        sent.clear();
    }
    let present = vessel_inputs(&vessels);
    if *sent == present {
        return;
    }
    let changed = present
        .iter()
        .filter(|vessel| !sent.contains(vessel))
        .cloned()
        .collect();
    *sent = present;
    *last_sent = now;
    outbox.0.push((
        SyncChannel::CommandBus,
        SyncEnvelope::VesselInputs(VesselInputsMsg {
            scope: lunco_networking_sync::scope::wire_scope(scope),
            vessels: changed,
        }),
    ));
}

/// Broadcast the session's live transport to all clients whenever its play state
/// or rate changes. Reliable channel. Host-only (registered in `setup_host`). A
/// host composed without the time owner has no transport to report.
fn broadcast_time_transport(
    transport: Res<lunco_time::TimeTransport>,
    mut outbox: ResMut<SyncOutbox>,
    mut last: Local<Option<TimeTransportMsg>>,
) {
    let report = TimeTransportMsg::of(&transport);
    if last.is_some_and(|sent| {
        sent.playing == report.playing && sent.rate.to_bits() == report.rate.to_bits()
    }) {
        return;
    }
    *last = Some(report);
    outbox
        .0
        .push((SyncChannel::CommandBus, SyncEnvelope::TimeTransport(report)));
}

/// Report how far this host has simulated and the rate it achieves, while its
/// simulation runs. Clients keep that pace (`lunco_networking_core::host_pace`).
fn broadcast_host_pace(
    real: Res<Time<Real>>,
    tick: Res<SimTick>,
    timeline: Res<lunco_core_runtime::SimulationTimeline>,
    transport: Res<lunco_time::TimeTransport>,
    throughput: Res<lunco_time::TransportThroughput>,
    mut outbox: ResMut<SyncOutbox>,
    mut last: Local<(Duration, u64)>,
) {
    let now = real.elapsed();
    if tick.0 == last.1
        || now.saturating_sub(last.0).as_secs_f64()
            < lunco_networking_core::host_pace::REPORT_PERIOD_SECS
    {
        return;
    }
    *last = (now, tick.0);
    outbox.0.push((
        SyncChannel::ControlStream,
        SyncEnvelope::HostPace(HostPaceMsg {
            simulated_secs: timeline.seconds_at(*tick),
            achieved_rate: throughput.achieved_rate(&transport),
        }),
    ));
}

/// Broadcast the authoritative session profile names map to all clients whenever
/// it changes. Reliable channel. Host-only (registered in `setup_host`).
fn broadcast_profiles(profiles: Res<SessionProfiles>, mut outbox: ResMut<SyncOutbox>) {
    if !profiles.is_changed() {
        return;
    }
    outbox.0.push((
        SyncChannel::CommandBus,
        SyncEnvelope::Profiles(ProfilesMsg {
            entries: lunco_networking_sync::sync::profile_wire_entries(&profiles),
        }),
    ));
}

/// Broadcast the host's current scenario manifest to all clients whenever its
/// revision changes (the host re-loaded the scenario, or loaded one for the
/// first time). Reliable channel — the manifest is session context, not per-tick
/// state, and a mid-session scenario swap must reach every peer reliably. The
/// per-client-on-connect send lives in [`on_server_connected`]; this is the
/// "scenario changed while clients were connected" path. Host-only.
fn broadcast_scenario_manifest(
    scenario: Res<ScenarioManifestResource>,
    workspace: Option<Res<WorkspaceResource>>,
    mut outbox: ResMut<SyncOutbox>,
) {
    if scenario.owner.is_none()
        || scenario.owner
            != workspace
                .as_ref()
                .and_then(|workspace| workspace.active_twin)
    {
        return;
    }
    // `is_changed` fires when `setup_luncosim` fills the resource (None→Some) and
    // when a reload swaps the manifest (revision bumps). Edge-detecting on the
    // resource avoids re-sending every frame.
    if !scenario.is_changed() {
        return;
    }
    let Some(manifest) = scenario.manifest.clone() else {
        return;
    };
    outbox.0.push((
        SyncChannel::BulkData,
        SyncEnvelope::ScenarioManifest(manifest),
    ));
}

/// Mirror the live connected-client count into [`NetStatus`] for the status bar.
fn update_host_netstatus(
    q: Query<(), (With<ClientOf>, With<Connected>)>,
    mut status: ResMut<NetStatus>,
) {
    let n = q.iter().count() as u32;
    if status.peers != n {
        status.peers = n;
    }
}

/// Serialize + send one envelope to `target` on the channel matching its
/// `SyncChannel`.
fn server_send(
    sender: &mut ServerMultiMessageSender,
    server: &Endpoint,
    target: &NetworkTarget,
    channel: SyncChannel,
    env: &SyncEnvelope,
) {
    let Some(bytes) = serialize_env(env) else {
        return;
    };
    let frame = Frame(bytes);
    let nbytes = frame.0.len();
    let res = match channel {
        SyncChannel::ControlStream => sender.send::<Frame, SnapChannel>(&frame, server, target),
        SyncChannel::BulkData => sender.send::<Frame, BulkChannel>(&frame, server, target),
        _ => sender.send::<Frame, CmdChannel>(&frame, server, target),
    };
    // Never swallow a send error: lightyear's reliable sender queues without bound,
    // so a genuine failure here is the only signal that a peer's traffic is going
    // nowhere. (Was `let _ = …`, which hid exactly that during the Phase-3 bring-up.)
    if let Err(e) = res {
        warn!("[net] send failed ({nbytes} bytes on {channel:?}): {e:?}");
    }
}

/// New client confirmed: hand it its session id + current tick, its session/ownership
/// context, and let the per-peer assembler stream the entities it should see.
///
/// B4 Phase 2: this NO LONGER replays all spawns + a full-state baseline. A freshly
/// connected peer has no view center yet, so `compute_interest_sets` fail-opens it to
/// **all** gids at the first recompute (~200 ms), and `assemble_and_send_snapshots`
/// then sends the scoped `Spawn`+baseline. Replaying here too would double-send every
/// spawn (the assembler's per-peer `spawned` set starts empty and can't know what this
/// one-shot already sent). Handshake/Ownership/Profiles stay — they're session context,
/// not entity state, and the assembler doesn't carry them.
#[allow(clippy::too_many_arguments)]
fn on_server_connected(
    trigger: On<Add<Connected>>,
    q_client: Query<&RemoteId, With<ClientOf>>,
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    application: Res<lunco_networking_sync::scope::ApplicationJournalBinding>,
    // Bundled: an observer takes at most 16 parameters.
    (registry, values, paused, broken, vessels, programs): (
        Res<SessionRegistry>,
        Res<lunco_core_session::SessionValues>,
        Query<(
            &lunco_core::GlobalEntityId,
            &lunco_core::SimulationObjectPaused,
        )>,
        BrokenJoints,
        CommandedVessels,
        ProgramsWithModels,
    ),
    profiles: Res<SessionProfiles>,
    scenario: Option<Res<ScenarioManifestResource>>,
    journal: Option<Res<JournalResource>>,
    server: Single<&Endpoint, With<Server>>,
    tick: Res<SimTick>,
    // Absent on a host composed without the time owner.
    transport: Option<Res<lunco_time::TimeTransport>>,
    mut sender: ServerMultiMessageSender,
    mut rbac: ResMut<lunco_core_session::SessionRbac>,
    mut assigned: ResMut<AssignedSessions>,
    mut replay: ResMut<PendingJournalReplay>,
) {
    let Ok(remote) = q_client.get(trigger.entity) else {
        return;
    };
    let scope = facts.host_document_scope();
    let peer = remote.0;
    // Server-assigned identity: allocate a fresh, entropy-drawn SessionId for this
    // connection rather than trusting the client-chosen netcode id. `peer_to_session`
    // is used only as the deterministic per-connection *lookup key*, never as the
    // authority id (review H4/H5).
    let peer_key = peer_to_session(peer).0;
    let session = assigned.assign(peer_key, trigger.entity);
    // Server-side credential for `is_authorized`. It is NOT sent to the client any
    // more (review N6): the client stored it and never read it back, while real
    // authority is bound to the connection.
    let token = lunco_id::random_token();

    // Initialize client session in RBAC registry as an *authenticated* Observer with
    // its server-issued token. Observer-authorized-by-default: read-only telemetry
    // plus possession/structural commands (which `authorize` gates at Observer) work
    // immediately on connect — no profile-name round-trip required. The role is
    // deliberately assigned here and never promoted by a client-supplied name.
    rbac.sessions.insert(
        session.0,
        lunco_core_session::UserSession {
            session_id: session,
            username: format!("Player {}", session.0),
            role: lunco_core_session::AuthorityRole::Observer,
            authenticated: true,
            token: Some(token),
        },
    );
    let server = server.into_inner();
    let target = NetworkTarget::Single(peer);

    server_send(
        &mut sender,
        server,
        &target,
        SyncChannel::CommandBus,
        &SyncEnvelope::Handshake(HandshakeMsg {
            session: session.0,
            tick: tick.0,
            journal_author: lunco_networking_sync::journal_plane::author_for_session(session),
            // Review N4: the client refuses the session on a mismatch rather than
            // mis-decoding every later message (bincode is positional).
            wire_version: lunco_networking_sync::sync::WIRE_VERSION,
        }),
    );
    // Current ownership table, so the joiner immediately knows who owns what
    // (the periodic broadcast only fires on change).
    if let Some(scope) = facts.host_scene_scope() {
        server_send(
            &mut sender,
            server,
            &target,
            SyncChannel::CommandBus,
            &SyncEnvelope::Ownership(OwnershipMsg {
                scope: lunco_networking_sync::scope::wire_scope(scope),
                entries: registry.snapshot(),
            }),
        );
        server_send(
            &mut sender,
            server,
            &target,
            SyncChannel::CommandBus,
            &SyncEnvelope::PausedSystems(PausedSystemsMsg {
                scope: lunco_networking_sync::scope::wire_scope(scope),
                systems: paused_system_entries(&paused),
            }),
        );
        server_send(
            &mut sender,
            server,
            &target,
            SyncChannel::CommandBus,
            &SyncEnvelope::BrokenJoints(BrokenJointsMsg {
                scope: lunco_networking_sync::scope::wire_scope(scope),
                joints: broken_joint_ids(&broken),
            }),
        );
        server_send(
            &mut sender,
            server,
            &target,
            SyncChannel::CommandBus,
            &SyncEnvelope::ProgramModels(ProgramModelsMsg::of(
                lunco_networking_sync::scope::wire_scope(scope),
                &programs,
            )),
        );
        server_send(
            &mut sender,
            server,
            &target,
            SyncChannel::CommandBus,
            &SyncEnvelope::VesselInputs(VesselInputsMsg {
                scope: lunco_networking_sync::scope::wire_scope(scope),
                vessels: vessel_inputs(&vessels),
            }),
        );
        server_send(
            &mut sender,
            server,
            &target,
            SyncChannel::CommandBus,
            &SyncEnvelope::SessionValues(SessionValuesMsg {
                scope: lunco_networking_sync::scope::wire_scope(scope),
                values: values.0.clone(),
                whole: true,
            }),
        );
    }
    if let Some(transport) = transport {
        server_send(
            &mut sender,
            server,
            &target,
            SyncChannel::CommandBus,
            &SyncEnvelope::TimeTransport(TimeTransportMsg::of(&transport)),
        );
    }
    server_send(
        &mut sender,
        server,
        &target,
        SyncChannel::CommandBus,
        &SyncEnvelope::Profiles(ProfilesMsg {
            entries: lunco_networking_sync::sync::profile_wire_entries(&profiles),
        }),
    );
    // Scenario manifest: tell the joiner which scenario the server is running
    // so it can fetch the assets it's missing (Phase 3) and load the scene
    // (Phase 4). Only sent if the host has actually loaded a scenario — a bare
    // host that's still loading sends nothing here, and the periodic
    // `broadcast_scenario_manifest` will push it once `setup_luncosim` fills the
    // resource.
    if let Some(scenario) = &scenario {
        if let Some(manifest) = &scenario.manifest {
            if scope
                != scenario
                    .owner
                    .map(lunco_core_session::ReplicationScope::Twin)
            {
                return;
            }
            server_send(
                &mut sender,
                server,
                &target,
                SyncChannel::BulkData,
                &SyncEnvelope::ScenarioManifest(manifest.clone()),
            );
        }
    }
    // Full Twin-journal replay so a late joiner converges on the host's edit
    // history (journal plane). Ongoing appends then stream via the plane's
    // `broadcast_journal_entries`; overlap is idempotent (dedup by EntryId).
    //
    // QUEUED, NOT BLASTED (review N5). This used to push ONE reliable envelope per
    // journal entry, right here, inside the connect observer. `server_send`'s own
    // comment says it: lightyear's reliable sender queues WITHOUT BOUND — the exact
    // reason asset bytes were moved off this channel and onto HTTP. A twin with a
    // few thousand edits (their own test cites a real 982-entry journal) therefore
    // enqueued 982 reliable messages at the precise moment the client also needs its
    // ownership/profile/manifest frames and is fetching assets. Now the entries are
    // handed to `replay_journal_chunks`, which ships them in batches under a
    // per-frame budget, behind the session-context frames above.
    if let Some(journal) = &journal {
        let Some(scope) = facts.host_journal_scope(journal, &application) else {
            return;
        };
        let entries = lunco_networking_sync::journal_plane::full_journal_msgs(journal, scope);
        if !entries.is_empty() {
            info!(
                "[net] queueing {} journal entries for replay to session {} \
                 (chunked, {JOURNAL_REPLAY_BUDGET} entries/frame)",
                entries.len(),
                session.0
            );
            replay.0.push_back(PeerJournalReplay {
                peer,
                scope,
                remaining: entries.into(),
            });
        }
    }
    // Policies need no connect-time push: a `LunCoPolicy` prim is a USD doc op, so
    // it arrives in the full journal replay above and each peer's projector
    // activates it — determinism by identical composition, not by broadcast.
    info!(
        "[net] client connected: peer={peer:?} session={}",
        session.0
    );
}

// ── Connect-time journal replay, metered (review N5) ──────────────────────────

/// Journal entries per `JournalBatch` envelope. Batching amortizes the per-message
/// framing/ack overhead of the reliable channel over many small entries.
const JOURNAL_REPLAY_CHUNK: usize = 32;

/// Journal entries a single peer's replay may enqueue **per frame**. With the
/// default ~60 Hz `Update`, a 982-entry journal drains in ~4 frames instead of
/// landing in the reliable queue all at once, so the connect frames (ownership,
/// profiles, manifest) and the asset fetch are not stuck behind it.
const JOURNAL_REPLAY_BUDGET: usize = 256;

/// One connected peer's outstanding journal replay.
struct PeerJournalReplay {
    scope: lunco_core_session::ReplicationScope,
    peer: PeerId,
    remaining: std::collections::VecDeque<lunco_networking_sync::journal_plane::JournalEntryMsg>,
}

/// Host: journal replays still owed to freshly-connected peers.
#[derive(Resource, Default)]
struct PendingJournalReplay(std::collections::VecDeque<PeerJournalReplay>);

/// Ship each connecting peer's journal history in chunks, under a per-frame budget.
///
/// The connect observer only *queues* the history (see `on_server_connected`);
/// this drains it. Runs in the same chained `Update` tuple as the other sends
/// because it shares `ServerMultiMessageSender`.
fn replay_journal_chunks(
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    mut replay: ResMut<PendingJournalReplay>,
    server: Single<&Endpoint, With<Server>>,
    mut sender: ServerMultiMessageSender,
) {
    let scope = facts.host_document_scope();
    replay.0.retain(|pending| Some(pending.scope) == scope);
    if replay.0.is_empty() {
        return;
    }
    let server = server.into_inner();
    for pending in replay.0.iter_mut() {
        let target = NetworkTarget::Single(pending.peer);
        for chunk in take_replay_chunks(
            &mut pending.remaining,
            JOURNAL_REPLAY_BUDGET,
            JOURNAL_REPLAY_CHUNK,
        ) {
            server_send(
                &mut sender,
                server,
                &target,
                SyncChannel::BulkData,
                &SyncEnvelope::JournalBatch(chunk),
            );
        }
    }
    replay.0.retain(|p| !p.remaining.is_empty());
}

/// The per-frame send plan for one peer's journal replay: take at most `budget`
/// entries off the front, in chunks of `chunk`. Pure, so the budget/chunk behaviour
/// is testable without a lightyear sender.
fn take_replay_chunks(
    remaining: &mut std::collections::VecDeque<
        lunco_networking_sync::journal_plane::JournalEntryMsg,
    >,
    budget: usize,
    chunk: usize,
) -> Vec<Vec<lunco_networking_sync::journal_plane::JournalEntryMsg>> {
    let mut out = Vec::new();
    let mut sent = 0usize;
    while sent < budget && !remaining.is_empty() {
        let n = chunk.min(remaining.len()).min(budget - sent);
        sent += n;
        out.push(remaining.drain(..n).collect());
    }
    out
}

#[cfg(test)]
mod journal_replay_tests {
    use super::*;
    use lunco_networking_sync::journal_plane::JournalEntryMsg;

    fn journal(n: usize) -> std::collections::VecDeque<JournalEntryMsg> {
        (0..n)
            .map(|i| JournalEntryMsg {
                scope: lunco_networking_sync::scope::WireSceneScope::Application,
                json: format!("{{\"i\":{i}}}"),
            })
            .collect()
    }

    /// **Review N5.** The connect-time replay used to push ONE reliable envelope per
    /// journal entry, inside the connect observer — and lightyear's reliable sender
    /// queues WITHOUT BOUND (that is why asset bytes were moved to HTTP). A real
    /// 982-entry twin therefore dumped 982 reliable messages into the queue at the
    /// exact moment the joiner needs its ownership/profile/manifest frames. It is now
    /// chunked and metered: bounded work per frame, and every entry still delivered.
    #[test]
    fn connect_replay_is_chunked_and_budgeted() {
        let mut remaining = journal(982);

        let frame1 =
            take_replay_chunks(&mut remaining, JOURNAL_REPLAY_BUDGET, JOURNAL_REPLAY_CHUNK);
        let sent1: usize = frame1.iter().map(Vec::len).sum();
        assert_eq!(
            sent1, JOURNAL_REPLAY_BUDGET,
            "one frame ships exactly its budget"
        );
        assert!(
            frame1.len() < 20,
            "982 entries must not become ~982 reliable messages; got {} in frame 1",
            frame1.len()
        );
        assert!(frame1.iter().all(|c| c.len() <= JOURNAL_REPLAY_CHUNK));
        assert_eq!(remaining.len(), 982 - JOURNAL_REPLAY_BUDGET);

        // …and the whole history still arrives, in order, over a bounded number of frames.
        let mut frames = 1;
        let mut total = sent1;
        while !remaining.is_empty() {
            total +=
                take_replay_chunks(&mut remaining, JOURNAL_REPLAY_BUDGET, JOURNAL_REPLAY_CHUNK)
                    .iter()
                    .map(Vec::len)
                    .sum::<usize>();
            frames += 1;
            assert!(frames < 100, "replay must terminate");
        }
        assert_eq!(total, 982, "every entry is replayed");
        assert_eq!(frames, 982_usize.div_ceil(JOURNAL_REPLAY_BUDGET));
    }

    /// A journal smaller than one budget goes out in a single frame (no regression
    /// for the common small-twin case).
    #[test]
    fn small_journal_replays_in_one_frame() {
        let mut remaining = journal(10);
        let frame = take_replay_chunks(&mut remaining, JOURNAL_REPLAY_BUDGET, JOURNAL_REPLAY_CHUNK);
        assert_eq!(frame.len(), 1);
        assert_eq!(frame[0].len(), 10);
        assert!(remaining.is_empty());
    }
}

/// Client dropped: free everything its session owned (G5) and remove its profile.
#[allow(clippy::too_many_arguments)]
fn on_server_disconnected(
    trigger: On<Add<Disconnected>>,
    q_client: Query<&RemoteId, With<ClientOf>>,
    mut registry: ResMut<SessionRegistry>,
    mut profiles: ResMut<SessionProfiles>,
    mut rbac: ResMut<lunco_core_session::SessionRbac>,
    (mut dedup, mut buffered, mut wallets): (
        ResMut<lunco_networking_sync::sync::SyncDedup>,
        ResMut<lunco_core_session::BufferedClientInputs>,
        ResMut<lunco_core_session::SessionWallets>,
    ),
    mut assigned: ResMut<AssignedSessions>,
    (mut view_centers, mut followers): (
        ResMut<ViewCenters>,
        ResMut<lunco_networking_sync::user_view::ViewFollowers>,
    ),
    mut interest: ResMut<PeerInterest>,
    mut pending_offers: ResMut<lunco_networking_sync::scenario_sync::PendingAssetOffers>,
    mut pending_requests: ResMut<lunco_networking_sync::scenario_sync::PendingAssetRequests>,
    mut serve_tasks: ResMut<lunco_networking_sync::scenario_sync::AssetServeTasks>,
    mut replay: ResMut<PendingJournalReplay>,
    mut origins: ResMut<lunco_networking_sync::journal_plane::JournalIngressOrigins>,
    mut inbox: ResMut<SyncInbox>,
    mut commands: Commands,
) {
    inbox
        .entries
        .retain(|entry| entry.connection != trigger.entity);
    for owner in origins.retire_connection(trigger.entity) {
        commands.trigger(lunco_core_session::ReplicationOwnerRetired { owner });
    }
    // `TelemetrySubscriptions` is not reaped here: a disconnecting client's
    // telemetry subscriptions outlive its session
    // (needs a session/peer field on `TelemetrySubscription`, see
    // `lunco-api/src/subscription.rs`). Revisit before multiplayer hardening
    // (report_glm52.md CONC-1 / Tier B7).
    // Resolve the connection key via `RemoteId` when it's still present, else via
    // the entity itself — a despawning client entity may have lost `RemoteId`
    // before this observer runs, and its session must be freed regardless.
    let peer = q_client.get(trigger.entity).map(|remote| remote.0).ok();
    // Stop replaying journal history at a peer that has left (review N5) — its
    // queue would otherwise keep feeding the reliable sender for a dead connection.
    if let Some(peer) = peer {
        replay.0.retain(|p| p.peer != peer);
    }
    let peer_key = peer
        .map(|p| peer_to_session(p).0)
        .or_else(|| assigned.peer_key_of(trigger.entity));
    let Some(peer_key) = peer_key else {
        return;
    };
    // Resolve via the server-assigned map (same id authority used everywhere),
    // then drop the mapping so a reconnecting peer key gets a fresh session.
    let Some(session) = assigned.remove(peer_key) else {
        return;
    };
    let change = lunco_core_session::release_control(&mut registry, session);
    let freed = change.released.clone();
    commands.trigger(change);
    profiles.profiles.remove(&session.0);
    rbac.sessions.remove(&session.0);
    wallets.forget(session);
    dedup.forget(session);
    buffered.forget_session(session);
    // Drop AOI bookkeeping so neither map leaks across reconnects (a fresh
    // session id is minted on rejoin anyway).
    view_centers.0.remove(&session);
    followers.forget(session);
    interest.0.remove(&session);
    // Sweep queued asset-transfer work from/for the vanished session so a stale
    // offer isn't ingested and a stale request isn't served (or, once its serve
    // task completes, sent to whichever peer inherits the connection slot).
    pending_offers.0.retain(|(s, _)| *s != session);
    pending_requests.0.retain(|(s, _)| *s != session);
    serve_tasks.0.retain(|(s, _)| *s != session);
    info!(
        "[net] client disconnected: session={} freed {} entities, profiles updated",
        session.0,
        freed.len()
    );
}

/// Drain the broadcast outbox (ownership, profiles, spawns, despawns,
/// commands relayed to all) to every client.
///
/// B4 NOTE: snapshots are NO LONGER here — `gather_snapshot` stopped pushing them to
/// `SyncOutbox`; per-peer pose replication is done by `assemble_and_send_snapshots`
/// keyed on `PeerInterest`. The envelopes that remain are genuinely global (every
/// client must learn who owns what and what exists), so blanket
/// `All` is correct for them. Spawn/despawn stay broadcast under soft-exit AOI:
/// clients know every entity *exists*; AOI only gates the *pose update* stream, and a
/// body outside a peer's interest simply freezes at its last pose (Phase 2 will make
/// spawn/despawn itself interest-scoped).
fn host_send_outbox(
    mut outbox: ResMut<SyncOutbox>,
    server: Single<&Endpoint, With<Server>>,
    mut sender: ServerMultiMessageSender,
) {
    if outbox.0.is_empty() {
        return;
    }
    let server = server.into_inner();
    for (channel, env) in outbox.0.drain(..) {
        server_send(&mut sender, server, &NetworkTarget::All, channel, &env);
    }
}

/// Drain the envelopes addressed to one session each. An entry whose session
/// has no live connection is dropped: its receiver has left.
fn host_send_direct(
    mut direct: ResMut<lunco_networking_sync::sync::SyncDirectOutbox>,
    server: Single<&Endpoint, With<Server>>,
    clients: Query<&RemoteId, With<ClientOf>>,
    assigned: Res<AssignedSessions>,
    mut sender: ServerMultiMessageSender,
) {
    if direct.0.is_empty() {
        return;
    }
    let server = server.into_inner();
    for (session, channel, env) in direct.0.drain(..) {
        let peer = clients
            .iter()
            .find(|remote| assigned.get(peer_to_session(remote.0).0) == Some(session));
        if let Some(remote) = peer {
            server_send(
                &mut sender,
                server,
                &NetworkTarget::Single(remote.0),
                channel,
                &env,
            );
        }
    }
}

/// Let go of the inputs of a client the host has not heard from for
/// [`NetworkTimingSettings::control_silence_secs`], so its vehicle does not drive on
/// with the last input. The client keeps the control: a web page that loads
/// something is silent for seconds and then drives on. The control ends with the
/// connection, which the transport gives up after 30 s of silence. A live
/// client sends keep-alive packets many times a second whatever it is doing;
/// the transport's own keep-alive runs on another thread and so does not show
/// that the client's simulation is alive.
///
/// Runs between the link's receive and the connection's, where the packets of
/// this frame are still in the link buffer.
fn rest_silent_controllers(
    real: Res<Time<Real>>,
    timing: Res<NetworkTimingSettings>,
    links: Query<(Entity, &Link, &RemoteId), With<ClientOf>>,
    assigned: Res<AssignedSessions>,
    mut heard: Local<std::collections::HashMap<Entity, (f64, bool)>>,
    registry: Res<SessionRegistry>,
    mut commands: Commands,
) {
    let now = real.elapsed_secs_f64();
    heard.retain(|connection, _| links.contains(*connection));
    for (connection, link, remote) in &links {
        let (last, resting) = heard.entry(connection).or_insert((now, false));
        if link.recv.len() > 0 {
            (*last, *resting) = (now, false);
            continue;
        }
        let silent = now - *last;
        if *resting || silent < timing.control_silence_secs {
            continue;
        }
        let Some(session) = assigned.get(peer_to_session(remote.0).0) else {
            continue;
        };
        let targets = registry.gids_of(session);
        if targets.is_empty() {
            continue;
        }
        *resting = true;
        warn!(
            "[net] session {} has been silent for {silent:.1} s; the inputs of its {} entities rest until it is back",
            session.0,
            targets.len()
        );
        commands.trigger(lunco_core_session::ControllerSilent { targets });
    }
}

/// Host: assemble + send each connected peer ONLY the pose updates relevant to it
/// (B4 Phase 1 — the O(N×P)→O(Σ interest) routing flip).
///
/// For each peer we send every in-interest body whose `(pos, rot, ack)` differs from
/// what that peer was last sent (a per-peer digest). This one rule covers three cases
/// at once:
/// It covers steady updates because a moving body differs each generation,
/// soft-enter baselines because a newly interested body is absent from the
/// peer's digest, and render throttling because the digest holds the last pose
/// the peer received rather than the current generation's delta.
/// A body that leaves interest is dropped from the stream and digest (soft exit):
/// the client freezes its proxy at the last pose, and a later re-entry resends a
/// fresh baseline.
///
/// The `(position_bits, rotation_bits, last_input_seq)` key matches `gather_snapshot`'s own
/// change test (velocity is intentionally excluded, so a body isn't re-sent for
/// sub-quantum velocity wobble). Runs on the `Update` ferry and diffs once per
/// gather generation, or at the interest rate while the generation stands still.
/// A body's unchanged pose is sent again after `NetworkTimingSettings::snapshot_refresh_secs`,
/// because the snapshot channel does not retransmit.
/// Per-peer batches are chunked at `MAX_SNAPSHOT_ENTRIES` (single-fragment, L2).
fn assemble_and_send_snapshots(
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    repl: Res<ReplicationState>,
    interest: Res<PeerInterest>,
    (config, timing): (Res<NetworkConfig>, Res<NetworkTimingSettings>),
    assigned: Res<AssignedSessions>,
    q_client: Query<&RemoteId, With<ClientOf>>,
    server: Single<&Endpoint, With<Server>>,
    mut sender: ServerMultiMessageSender,
    real: Res<Time<Real>>,
    mut last_gen: Local<u64>,
    mut last_assembled: Local<f64>,
    mut last_scope: Local<Option<lunco_core_session::ReplicationScope>>,
    // Per-session record of the last pose ([`lunco_networking_sync::sync::SentPose`] —
    // `(position_bits, rotation_bits, last_input_seq)` and its send time) SENT to that
    // peer per gid. Diffed each assemble to decide what to send; out-of-interest
    // gids are evicted so a re-entry re-baselines.
    mut sent_last: Local<
        std::collections::HashMap<
            SessionId,
            std::collections::HashMap<u64, lunco_networking_sync::sync::SentPose>,
        >,
    >,
    // Per-session set of gids the peer has been sent a `Spawn` for (scoped-spawn,
    // Phase 2). Persists across AOI exit/re-entry (soft-exit keeps the proxy), so a
    // body is spawned at most once per peer; pruned to the live set + connected peers.
    mut spawned: Local<std::collections::HashMap<SessionId, std::collections::HashSet<u64>>>,
    // Per-session record of the last wheel rate sent per wheel gid.
    mut spins_sent: Local<
        std::collections::HashMap<
            SessionId,
            std::collections::HashMap<u64, lunco_networking_sync::sync::SentSpin>,
        >,
    >,
) {
    let Some(scope) = repl
        .scope
        .filter(|scope| facts.host_scene_scope() == Some(*scope))
    else {
        return;
    };
    if *last_scope != Some(scope) {
        sent_last.clear();
        spins_sent.clear();
        spawned.clear();
        *last_gen = 0;
        *last_scope = Some(scope);
    }
    // Diff once per gather generation. While the generation stands still (a paused
    // host gathers nothing), diff at the interest rate instead: a peer's set changes
    // no faster, and that pass is what sends a joining peer its baseline. `0` is the
    // never-gathered sentinel.
    let now = real.elapsed_secs_f64();
    let idle_pass_due = now - *last_assembled >= 1.0 / f64::from(config.interest_hz.max(1.0));
    if repl.generation == 0 || (repl.generation == *last_gen && !idle_pass_due) {
        return;
    }
    *last_gen = repl.generation;
    *last_assembled = now;
    let server = server.into_inner();
    let mut seen: std::collections::HashSet<SessionId> = std::collections::HashSet::new();

    for remote in q_client.iter() {
        let peer = remote.0;
        let Some(session) = assigned.get(peer_to_session(peer).0) else {
            continue;
        };
        seen.insert(session);
        // No interest computed yet (connected this frame, before the first recompute):
        // skip — the peer gets its full set within one recompute interval (~200 ms). A
        // centerless peer is NOT this case: `compute_interest_sets` fail-opens it to all
        // gids, so it still receives everything until it possesses or reports a center.
        let Some(set) = interest.0.get(&session) else {
            continue;
        };
        let target = NetworkTarget::Single(peer);

        // B4 Phase 2 — scoped spawn: send a `Spawn` (reliable) for any NetSpawn body
        // ENTERING this peer's interest for the first time, before its pose baseline.
        // `spawned` tracks what the peer has been told to reconstruct; under soft-exit
        // the proxy persists, so a body is spawned at most once per peer (no re-spawn
        // when it leaves+re-enters interest). Pruned to the live set below.
        let known = spawned.entry(session).or_default();
        for &gid in set {
            if known.insert(gid) {
                if let Some(spawn) = repl.spawn_info.get(&gid) {
                    server_send(
                        &mut sender,
                        server,
                        &target,
                        SyncChannel::CommandBus,
                        &SyncEnvelope::Spawn(spawn.clone()),
                    );
                }
            }
        }
        // Forget proxies the peer no longer holds (the body was truly despawned and left
        // `spawn_info`/`entries`); gids are never reused, so this can't cause a re-spawn.
        known.retain(|gid| repl.entries.contains_key(gid));

        let spins = lunco_networking_sync::sync::diff_peer_wheel_spins(
            set,
            &repl.wheel_spins,
            spins_sent.entry(session).or_default(),
            now,
            timing.snapshot_refresh_secs,
        );
        for chunk in spins.chunks(MAX_WHEEL_SPIN_ENTRIES) {
            server_send(
                &mut sender,
                server,
                &target,
                config.snapshot_channel,
                &SyncEnvelope::WheelSpins(WheelSpinMsg {
                    scope: lunco_networking_sync::scope::wire_scope(scope),
                    tick: repl.tick,
                    wheels: chunk.to_vec(),
                }),
            );
        }

        let digest = sent_last.entry(session).or_default();
        let batch = lunco_networking_sync::sync::diff_peer_batch(
            set,
            &repl.entries,
            digest,
            now,
            timing.snapshot_refresh_secs,
        );

        if batch.is_empty() {
            continue;
        }
        let Some(frame) = repl.frame else {
            continue;
        };
        for chunk in batch.chunks(MAX_SNAPSHOT_ENTRIES) {
            server_send(
                &mut sender,
                server,
                &target,
                config.snapshot_channel,
                &SyncEnvelope::Snapshot(SnapshotMsg {
                    scope: lunco_networking_sync::scope::wire_scope(scope),
                    tick: repl.tick,
                    frame,
                    entries: chunk.to_vec(),
                }),
            );
        }
    }
    // Drop per-session memory for peers no longer connected.
    sent_last.retain(|s, _| seen.contains(s));
    spins_sent.retain(|s, _| seen.contains(s));
    spawned.retain(|s, _| seen.contains(s));
}

/// Pull inbound frames from each client link into the inbox, tagged with the
/// connection-derived session (the trusted origin for authority).
fn host_recv_inbox(
    mut q: Query<(Entity, &RemoteId, &mut MessageReceiver<Frame>), With<ClientOf>>,
    mut inbox: ResMut<SyncInbox>,
    assigned: Res<AssignedSessions>,
) {
    for (connection, remote, mut receiver) in q.iter_mut() {
        // Bind every inbound envelope to the SERVER-ASSIGNED session for this
        // connection — the unforgeable trusted origin. A peer cannot spoof another
        // session: the id comes from the connection, not the wire (review H4). A
        // connection with no assignment yet (pre-`on_server_connected`) is skipped.
        let peer_key = peer_to_session(remote.0).0;
        let Some(session) = assigned.get(peer_key) else {
            // Drain so the receiver buffer doesn't grow while we wait for assignment.
            for _ in receiver.receive() {}
            continue;
        };
        for frame in receiver.receive() {
            if let Some(env) = deserialize_env(&frame.0) {
                inbox
                    .entries
                    .push(lunco_networking_sync::sync::SyncInboxEntry {
                        sender: session,
                        connection,
                        envelope: env,
                    });
            }
        }
    }
}

/// One indexed scenario file captured for native worker preparation.
/// The worker derives its final root-relative manifest key after traversal.
struct AssetDescriptor {
    abs_path: PathBuf,
    media_type: Option<String>,
}

/// Everything the off-thread manifest build needs, owned (no `&Twin` borrow) so
/// it can cross the `AsyncComputeTaskPool` boundary.
struct ScenarioBuildInput {
    owner: lunco_workspace::TwinId,
    root: PathBuf,
    limits: lunco_assets_core::FileClosureLimits,
    scenario_id: [u8; 16],
    name: String,
    default_scene: Option<String>,
    descriptors: Vec<AssetDescriptor>,
    /// Prepared files outside the folder, by their address inside the Twin.
    prepared: Vec<(PathBuf, PathBuf)>,
    /// The host's journal head at build time — the base the asset snapshot
    /// corresponds to (journal-plane Layer B). Captured on the main thread by
    /// the caller (the build task has no World access).
    journal_head: Option<ScenarioJournalHead>,
}

/// Live-mutating host state that must NOT ride the content plane.
///
/// Defined once in [`lunco_twin::is_runtime_state`] — see there for why. It used
/// to live here, which meant the *packaging* scripts had no way to ask the same
/// question and shipped `.lunco/` into releases.
///
/// `history/journal.json` is the concrete case for this caller: it grows on every
/// authored edit and is **already replicated on the journal plane**
/// (`full_journal_msgs` on connect + `broadcast_journal_entries` thereafter).
use lunco_twin::is_runtime_state;

/// Capture already-indexed folder paths and metadata without reading source
/// bytes. The build task resolves dependencies, re-roots paths and hashes files.
fn collect_scenario_input(
    owner: lunco_workspace::TwinId,
    twin: &Twin,
    selected_scene: Option<&str>,
    journal_head: Option<lunco_twin_journal::EntryId>,
    limits: &lunco_assets_core::FileClosureLimits,
    prepared: Vec<(PathBuf, PathBuf)>,
) -> Result<Option<ScenarioBuildInput>, String> {
    limits.validate().map_err(|error| error.to_string())?;
    let Some(manifest) = twin.manifest.as_ref() else {
        return Err(format!(
            "cannot host {}: the folder has no twin.toml",
            twin.root.display()
        ));
    };
    // Clients receive the files of this folder only.
    if let Some(dependency) = manifest.dependencies.first() {
        return Err(format!(
            "cannot host `{}`: it uses the Twin `{}` ([[dependencies]]), whose files are not sent to clients",
            manifest.name, dependency.name
        ));
    }
    let Some(uuid) = manifest.uuid else {
        return Ok(None);
    };
    let scenario_id = uuid.into_bytes();
    let name = manifest.name.clone();

    // 1. The files of the folder, keyed by absolute path. `is_runtime_state` is
    //    judged on the Twin-relative path (its semantic form) BEFORE any
    //    re-rooting in step 3.
    let mut by_abs: BTreeMap<PathBuf, Option<String>> = BTreeMap::new();
    for entry in twin.files() {
        if is_runtime_state(&lunco_assets_path::slashed(&entry.relative_path)) {
            continue;
        }
        if by_abs.len() >= limits.max_files {
            return Err(format!(
                "scenario exceeds {} indexed files",
                limits.max_files
            ));
        }
        by_abs.insert(
            twin.root.join(&entry.relative_path),
            media_type_for(&entry.relative_path),
        );
    }

    // The index leaves `twin.toml` out, but it declares the Twin's documents, such
    // as the interface that a client shows with the scene.
    let declaration = Path::new(lunco_twin::MANIFEST_FILENAME);
    by_abs.insert(twin.root.join(declaration), media_type_for(declaration));

    let default_scene_raw = selected_scene.map(str::to_owned);

    Ok(Some(ScenarioBuildInput {
        owner,
        root: twin.root.clone(),
        limits: *limits,
        scenario_id,
        name,
        default_scene: default_scene_raw,
        descriptors: by_abs
            .into_iter()
            .map(|(abs_path, media_type)| AssetDescriptor {
                abs_path,
                media_type,
            })
            .collect(),
        prepared,
        journal_head: journal_head
            .as_ref()
            .map(lunco_networking_sync::scenario_sync::scenario_journal_head),
    }))
}

/// Extension → manifest media type (USD text/binary, glTF binary, images).
fn media_type_for(path: &Path) -> Option<String> {
    match path.extension().and_then(|s| s.to_str()) {
        Some("usd" | "usda" | "usdc") => Some("model/vnd.usd".to_string()),
        Some("glb") => Some("model/gltf-binary".to_string()),
        Some("png") => Some("image/png".to_string()),
        Some("jpg" | "jpeg") => Some("image/jpeg".to_string()),
        _ => None,
    }
}

/// Longest shared path prefix of two paths — their deepest common ancestor
/// directory, compared component-wise. Picks a manifest root that contains both
/// the Twin and any out-of-tree references it pulls in.
fn common_ancestor(a: &Path, b: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for (ca, cb) in a.components().zip(b.components()) {
        if ca == cb {
            out.push(ca.as_os_str());
        } else {
            break;
        }
    }
    out
}

/// Off-thread step: read + SHA-256-hash every descriptor and assemble the
/// manifest. **Fail-closed**: if any file can't be read, the whole build
/// returns an error rather than emitting a manifest over the readable subset — a
/// partial manifest hashes to a `revision` that matches its own truncated asset
/// list, so it looks complete and a client would never request the dropped CID,
/// leaving that asset permanently absent on every peer (review: silently dropped
/// unreadable files corrupt the asset list and revision together).
/// Off-thread build result: the wire manifest plus the host-local CID → absolute
/// path map [`serve_asset_requests`](lunco_networking_sync::scenario_sync::serve_asset_requests)
/// reads bytes through (Phase 3). Kept out of the wire type — the client only
/// ever sees relative paths; abs paths are the host's private serving index.
type ScenarioBuildOutput = (ScenarioManifestMsg, Vec<(Vec<u8>, PathBuf)>);

fn build_manifest_from_input(input: ScenarioBuildInput) -> Result<ScenarioBuildOutput, String> {
    let ScenarioBuildInput {
        owner,
        root,
        limits,
        scenario_id,
        name,
        default_scene: default_scene_raw,
        descriptors,
        prepared,
        journal_head,
    } = input;
    let mut by_abs: BTreeMap<_, _> = descriptors
        .into_iter()
        .map(|descriptor| (descriptor.abs_path, descriptor.media_type))
        .collect();
    // Include out-of-tree dependencies from the entry scene, or all indexed
    // USD documents when no entry scene is selected.
    let roots: Vec<PathBuf> = match &default_scene_raw {
        Some(ds) => vec![root.join(ds)],
        None => by_abs
            .keys()
            .filter(|p| lunco_usd_compose::is_usd_layer(p))
            .cloned()
            .collect(),
    };
    for f in lunco_assets_core::transitive_file_closure(
        &roots,
        &limits,
        lunco_usd_compose::is_usd_layer,
        |bytes| lunco_usd_compose::layer_dependency_arcs(bytes).map_err(|error| error.to_string()),
    )
    .map_err(|error| error.to_string())?
    {
        if f.starts_with(&root) {
            continue; // in-tree — already enumerated by the folder walk
        }
        if !by_abs.contains_key(&f) && by_abs.len() >= limits.max_files {
            return Err(format!(
                "scenario exceeds {} admitted files",
                limits.max_files
            ));
        }
        let mt = media_type_for(&f);
        by_abs.entry(f).or_insert(mt);
    }

    // Re-root the union so every manifest key is free of parent traversal.
    let mut manifest_root = root.clone();
    for abs in by_abs.keys() {
        if let Some(parent) = abs.parent() {
            manifest_root = common_ancestor(&manifest_root, parent);
        }
    }

    // 4. Descriptors, keyed relative to the manifest root. Once re-rooted, a
    //    reference like `@../../vessels/…@` in the entry scene canonicalizes back
    //    INSIDE the scenario root on the client (its loader mirrors this path
    //    math), so it resolves against the now-shipped cached file.
    let mut descriptors = Vec::with_capacity(by_abs.len());
    for (abs_path, media_type) in by_abs {
        let rel = abs_path.strip_prefix(&manifest_root).map_err(|error| {
            format!(
                "cannot address scenario asset {}: {error}",
                abs_path.display()
            )
        })?;
        let rel_path = lunco_assets_path::slashed(rel);
        descriptors.push((
            AssetDescriptor {
                abs_path,
                media_type,
            },
            rel_path,
        ));
    }

    // Prepared datasets live in a cache of this computer. Clients get them under
    // the address that the scene uses, unless the folder has a file there.
    for (logical, abs_path) in prepared {
        let address = root.join(&logical);
        let rel = address.strip_prefix(&manifest_root).map_err(|error| {
            format!(
                "cannot address prepared file {}: {error}",
                logical.display()
            )
        })?;
        let rel_path = lunco_assets_path::slashed(rel);
        if descriptors.iter().any(|(_, known)| *known == rel_path) {
            continue;
        }
        if descriptors.len() >= limits.max_files {
            return Err(format!(
                "scenario exceeds {} admitted files",
                limits.max_files
            ));
        }
        let media_type = media_type_for(&abs_path);
        descriptors.push((
            AssetDescriptor {
                abs_path,
                media_type,
            },
            rel_path,
        ));
    }

    // 5. Two entry-scene forms:
    //    - `twin_scene` = the Twin-relative path (raw `default_scene`), so a
    //      client holding the Twin locally loads through its own mount authority
    //      with the same logical source → matching per-prim gids.
    //    - `default_scene` = re-rooted to the manifest root, so a client WITHOUT
    //      a local checkout resolves it against the cache dir mounted as that
    //      Twin's root.
    let twin_scene = default_scene_raw.clone();
    let default_scene = default_scene_raw
        .map(|ds| {
            let path = root.join(&ds);
            path.strip_prefix(&manifest_root)
                .map(lunco_assets_path::slashed)
                .map_err(|error| {
                    format!("cannot address scenario entry {}: {error}", path.display())
                })
        })
        .transpose()?;

    let mut assets = Vec::with_capacity(descriptors.len());
    let mut cid_paths = Vec::with_capacity(descriptors.len());
    for (d, rel_path) in descriptors {
        let bytes = match lunco_storage::read_file_sync(&d.abs_path) {
            Ok(b) => b,
            Err(error) => {
                return Err(format!(
                    "cannot read scenario asset {}: {error}",
                    d.abs_path.display()
                ));
            }
        };
        let cid = cid_for_content(&bytes).to_bytes();
        cid_paths.push((cid.clone(), d.abs_path));
        assets.push(ScenarioAsset {
            path: rel_path,
            cid,
            size: bytes.len() as u64,
            media_type: d.media_type,
        });
    }
    // A distributable scenario requires at least one asset. Report an empty
    // build instead of publishing a successful zero-asset revision.
    if assets.is_empty() {
        return Err("scenario contains no distributable assets".into());
    }
    let revision = scenario_revision(&assets);
    let manifest =
        // `asset_base_url` is stamped at publish time (`drive_scenario_manifest`) —
        // this build is pure and knows nothing about how the host is reachable.
        ScenarioManifestMsg {
            mount_id: owner.raw(),
            scenario_id,
            revision,
            name,
            default_scene,
            assets,
            journal_head,
            asset_base_url: None,
            twin_scene,
        };
    lunco_networking_scenario::validate_manifest_paths(&manifest)?;
    Ok((manifest, cid_paths))
}

/// Host-side: an in-flight off-thread scenario-manifest build. The walk reads +
/// SHA-256-hashes every scenario file — tens-to-hundreds of MB for a Twin with
/// large binaries (terrain, meshes, textures). Run inline on the main thread it
/// would stall the netcode ferry (ownership broadcast, snapshot assembly,
/// reliable `CmdChannel` flush all run in `Update`), giving every connected
/// client a multi-second hitch. So the build is spawned on the
/// `AsyncComputeTaskPool` and drained into [`ScenarioManifestResource`] by
/// [`drive_scenario_manifest`]. Host-only.
#[derive(Resource, Default)]
pub(crate) struct PendingScenarioManifest {
    // Admission remains until withdrawal even if preparation fails: actor
    // messages from this mount still need an explicit retirement on close.
    owner: Option<lunco_workspace::TwinId>,
    task: Option<Task<Result<ScenarioBuildOutput, String>>>,
    /// Prepared dataset files that the active scene reads, kept by
    /// [`follow_scene_datasets`] for every build.
    prepared: Vec<(PathBuf, PathBuf)>,
    preparation_error: Option<PreparationError>,
}

#[derive(bevy::ecs::system::SystemParam)]
struct HostScenarioLifecycle<'w> {
    pending: ResMut<'w, PendingScenarioManifest>,
    replay: ResMut<'w, PendingJournalReplay>,
    scenario: ResMut<'w, ScenarioManifestResource>,
    paths: ResMut<'w, lunco_networking_sync::scenario_sync::HostAssetPaths>,
    tasks: ResMut<'w, lunco_networking_sync::scenario_sync::AssetServeTasks>,
    outbox: ResMut<'w, SyncOutbox>,
    origins: ResMut<'w, lunco_networking_sync::journal_plane::JournalIngressOrigins>,
    #[cfg(feature = "transport-http")]
    http: Option<Res<'w, AssetHttpServer>>,
}

impl HostScenarioLifecycle<'_> {
    fn withdraw(&mut self, commands: &mut Commands) {
        let owner = self.scenario.owner.or(self.pending.owner);
        let retired = match owner {
            Some(owner) => self
                .origins
                .retire_scope(lunco_core_session::ReplicationScope::Twin(owner)),
            None => self.origins.clear(),
        };
        for owner in retired {
            commands.trigger(lunco_core_session::ReplicationOwnerRetired { owner });
        }
        self.replay.0.clear();
        self.pending.task = None;
        self.pending.preparation_error = None;
        self.pending.owner = None;
        self.scenario.owner = None;
        self.scenario.manifest = None;
        self.paths.0.clear();
        self.tasks.0.clear();
        self.outbox.0.retain(|(_, message)| {
            !matches!(
                message,
                SyncEnvelope::ScenarioManifest(_)
                    | SyncEnvelope::AssetChunk(_)
                    | SyncEnvelope::JournalEntry(_)
                    | SyncEnvelope::JournalBatch(_)
                    | SyncEnvelope::Ownership(_)
                    | SyncEnvelope::Snapshot(_)
                    | SyncEnvelope::WheelSpins(_)
                    | SyncEnvelope::Spawn(_)
                    | SyncEnvelope::Despawn(_)
                    | SyncEnvelope::RunStatus(_)
            )
        });
        #[cfg(feature = "transport-http")]
        if let Some(http) = self.http.as_ref() {
            http.publish(&[]);
        }
        if let Some(owner) = owner {
            self.outbox.0.push((
                SyncChannel::BulkData,
                SyncEnvelope::ScenarioWithdrawn {
                    mount_id: owner.raw(),
                },
            ));
        }
    }
}

fn on_twin_closed_host(
    event: On<lunco_workspace::TwinClosed>,
    mut state: HostScenarioLifecycle,
    mut commands: Commands,
) {
    if state.pending.owner == Some(event.twin) || state.scenario.owner == Some(event.twin) {
        state.withdraw(&mut commands);
    }
}

fn reconcile_host_scenario_owner(
    role: Res<lunco_core_session::NetworkRole>,
    workspace: Option<Res<WorkspaceResource>>,
    mut state: HostScenarioLifecycle,
    mut commands: Commands,
) {
    let active = workspace.as_ref().and_then(|w| w.active_twin);
    if (!role.is_host() && role.is_changed())
        || state
            .pending
            .owner
            .is_some_and(|owner| Some(owner) != active)
        || state
            .scenario
            .owner
            .is_some_and(|owner| Some(owner) != active)
    {
        state.withdraw(&mut commands);
    }
}

/// Why no manifest build could start for the active Twin.
enum PreparationError {
    MissingUuid(String),
    Failed(String),
}

/// Producer key of the host's finding about a Twin without a UUID.
const TWIN_UUID_PRODUCER: &str = "networking.twin-uuid";

/// Raise an error in Recent Events while the Twin this host serves has no UUID.
fn report_missing_twin_uuid(
    role: Res<lunco_core_session::NetworkRole>,
    workspace: Option<Res<WorkspaceResource>>,
    findings: Option<ResMut<TwinFindings>>,
) {
    let (Some(workspace), Some(mut findings)) = (workspace, findings) else {
        return;
    };
    if !role.is_changed() && !workspace.is_changed() {
        return;
    }
    let missing = workspace
        .active_twin
        .filter(|_| role.is_host())
        .filter(|id| {
            workspace
                .twin(*id)
                .and_then(|twin| twin.manifest.as_ref())
                .is_some_and(|manifest| manifest.uuid.is_none())
        })
        .map(|twin| TwinFinding {
            twin,
            severity: lunco_core::DiagnosticSeverity::Error,
            code: "twin-uuid-missing".to_owned(),
            subject: "uuid".to_owned(),
            message: "cannot be hosted: its twin.toml has no UUID, so clients receive no scene. \
                      Add one with the AddTwinUuid command."
                .to_owned(),
        });
    findings.replace(
        TWIN_UUID_PRODUCER,
        lunco_workspace::twin_findings::TWIN_UUID_MISSING,
        missing.into_iter().collect(),
    );
}

/// Spawn an off-thread manifest build for `twin`, replacing any in-flight one
/// (a newer scenario supersedes a build still running for the previous one).
fn spawn_manifest_build(
    owner: lunco_workspace::TwinId,
    twin: &Twin,
    selected_scene: Option<&str>,
    roots: Option<&lunco_assets_core::TwinRoots>,
    journal_head: Option<lunco_twin_journal::EntryId>,
    limits: &lunco_assets_core::FileClosureLimits,
    pending: &mut PendingScenarioManifest,
) {
    pending.owner = Some(owner);
    pending.task = None;
    pending.preparation_error = None;
    let Some(roots) = roots else {
        pending.preparation_error = Some(PreparationError::Failed(
            "cannot build a scenario manifest without the Twin asset registry".into(),
        ));
        return;
    };
    if let Err(error) = roots.register_twin(twin) {
        pending.preparation_error = Some(PreparationError::Failed(format!(
            "cannot admit scenario source identity: {error}"
        )));
        return;
    }
    let input = match collect_scenario_input(
        owner,
        twin,
        selected_scene,
        journal_head,
        limits,
        pending.prepared.clone(),
    ) {
        Ok(Some(input)) => input,
        Ok(None) => {
            pending.preparation_error = Some(PreparationError::MissingUuid(format!(
                "cannot host {}: its twin.toml has no UUID",
                twin.root.display()
            )));
            return;
        }
        Err(error) => {
            pending.preparation_error = Some(PreparationError::Failed(error));
            return;
        }
    };
    let pool = AsyncComputeTaskPool::get();
    pending.owner = Some(owner);
    pending.task = Some(pool.spawn(async move { build_manifest_from_input(input) }));
}

/// The host's current journal head (build-time base for Layer B), or `None` if
/// there's no journal / empty history.
fn journal_head(
    journal: &Option<Res<JournalResource>>,
    twin: &Twin,
) -> Option<lunco_twin_journal::EntryId> {
    journal.as_ref().and_then(|j| {
        j.with_read(|jj| {
            (jj.twin().0 == twin.root.to_string_lossy())
                .then(|| jj.merged_head())
                .flatten()
        })
    })
}

/// Startup: if a Twin is already open when the host boots, kick off its manifest
/// build. Runs as a `Startup` system (not inline in `setup_host`) so the
/// `AsyncComputeTaskPool` is guaranteed initialized by then.
fn spawn_initial_scenario_manifest(
    workspace: Option<Res<WorkspaceResource>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    journal: Option<Res<JournalResource>>,
    limits: Res<lunco_assets_core::FileClosureLimits>,
    mut pending: ResMut<PendingScenarioManifest>,
) {
    let Some(workspace) = workspace else { return };
    let Some(active) = workspace.active_twin else {
        return;
    };
    if let Some(twin) = workspace.twin(active) {
        info!(
            "[net] Host started with active twin, building scenario manifest for {:?}",
            twin.root
        );
        spawn_manifest_build(
            active,
            twin,
            workspace.selected_scene(active),
            roots.as_deref(),
            journal_head(&journal, twin),
            &limits,
            &mut pending,
        );
    }
}

/// Poll the in-flight manifest build; when it finishes, publish the result into
/// [`ScenarioManifestResource`] (which `is_changed`-triggers the broadcast).
/// A failed refresh keeps valid content only within the same live mount.
/// Mount replacement withdraws previous content before building. Host-only.
fn drive_scenario_manifest(
    workspace: Option<Res<WorkspaceResource>>,
    role: Res<lunco_core_session::NetworkRole>,
    mut status: ResMut<NetStatus>,
    mut commands: Commands,
    mut pending: ResMut<PendingScenarioManifest>,
    mut scenario: ResMut<ScenarioManifestResource>,
    mut asset_paths: ResMut<lunco_networking_sync::scenario_sync::HostAssetPaths>,
    #[cfg(feature = "transport-http")] http_assets: Option<Res<AssetHttpServer>>,
) {
    if !role.is_host()
        || pending.owner.is_none()
        || pending.owner != workspace.as_ref().and_then(|w| w.active_twin)
    {
        pending.task = None;
        pending.owner = None;
        pending.preparation_error = None;
        return;
    }
    if let Some(error) = pending.preparation_error.take() {
        let (PreparationError::MissingUuid(message) | PreparationError::Failed(message)) = &error;
        status.last_error = message.clone();
        warn!("[net] {message}");
        let PreparationError::Failed(message) = error else {
            // `report_missing_twin_uuid` raises it for as long as it stands.
            return;
        };
        commands.trigger(lunco_core::RuntimeError {
            name: "scenario-manifest-preparation-failed".into(),
            message,
        });
        return;
    }
    let owner = pending.owner;
    let Some(task) = pending.task.as_mut() else {
        return;
    };
    let Some(result) = block_on(future::poll_once(task)) else {
        return;
    };
    pending.task = None;
    match result {
        Ok((manifest, cid_paths)) => {
            status.last_error.clear();
            info!(
                "[net] scenario manifest built: {} assets",
                manifest.assets.len()
            );
            // Rebuild the CID→path serving index for the new scenario (a reload
            // replaces the whole map — stale CIDs from the previous scenario must
            // not linger and serve wrong bytes).
            asset_paths.0 = cid_paths.iter().cloned().collect();
            // Publish the same mapping to the HTTP bytes plane, keyed by the CID's
            // canonical base32 string (what a client puts in the URL), and advertise
            // the endpoint. Stamped here, not in the off-thread build: the build is
            // pure (path → CID) and knows nothing about how this host is reachable.
            #[cfg(feature = "transport-http")]
            let mut manifest = manifest;
            #[cfg(feature = "transport-http")]
            if let Some(http) = http_assets.as_ref() {
                http.publish(&cid_paths);
                manifest.asset_base_url = Some(http.base_url.clone());
            }
            scenario.owner = owner;
            scenario.manifest = Some(manifest);
        }
        Err(message) => {
            status.last_error = message.clone();
            warn!("[net] {message}");
            commands.trigger(lunco_core::RuntimeError {
                name: "scenario-manifest-preparation-failed".into(),
                message,
            });
        }
    }
}

/// Observer: when a new Twin is opened/added on the host, kick off an off-thread
/// rebuild of the scenario manifest (see [`PendingScenarioManifest`]).
fn on_twin_added_host(
    trigger: On<TwinAdded>,
    workspace: Res<WorkspaceResource>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    journal: Option<Res<JournalResource>>,
    limits: Res<lunco_assets_core::FileClosureLimits>,
    mut state: HostScenarioLifecycle,
    mut commands: Commands,
) {
    if workspace.active_twin != Some(trigger.event().twin) {
        return;
    }
    if state.scenario.owner != Some(trigger.event().twin) {
        state.withdraw(&mut commands);
    }
    if let Some(twin) = workspace.twin(trigger.event().twin) {
        info!(
            "[net] Twin added; building scenario manifest for {:?}",
            twin.root
        );
        spawn_manifest_build(
            trigger.event().twin,
            twin,
            workspace.selected_scene(trigger.event().twin),
            roots.as_deref(),
            journal_head(&journal, twin),
            &limits,
            &mut state.pending,
        );
    }
}

/// Host (bidirectional ingest): write each client-**offered** imported asset into
/// the shared twin (CID-verified, traversal-safe path), then rebuild the manifest —
/// which re-advertises so every peer fetches the new bytes. This is what makes "a
/// client imports something → it distributes": the host stays the content hub, but
/// any peer may now contribute. No-op off-host / when idle.
///
/// TODO(bidirectional-content): a host-side fs-watcher (or an explicit "asset
/// imported locally" trigger) so the host's OWN imports re-advertise too — today a
/// rebuild only fires on `TwinAdded`, startup, or (now) a client offer.
fn ingest_asset_offers(
    role: Res<lunco_core_session::NetworkRole>,
    mut offers: ResMut<lunco_networking_sync::scenario_sync::PendingAssetOffers>,
    workspace: Option<Res<WorkspaceResource>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    journal: Option<Res<JournalResource>>,
    limits: Res<lunco_assets_core::FileClosureLimits>,
    mut pending: ResMut<PendingScenarioManifest>,
) {
    if !role.is_host() || offers.0.is_empty() {
        return;
    }
    let batch = std::mem::take(&mut offers.0);
    let Some((owner, twin)) = workspace
        .as_ref()
        .and_then(|w| w.active_twin.and_then(|a| w.twin(a).map(|twin| (a, twin))))
    else {
        return; // no active twin to ingest into; drop the batch
    };
    let mut wrote = false;
    for (session, offer) in batch {
        // Defense in depth: the inbox drain already caps offer size, but this is
        // the last gate before bytes hit the shared twin's disk.
        if offer.data.len() > lunco_networking_sync::scenario_sync::MAX_ASSET_OFFER_BYTES {
            warn!(
                "[net] rejected oversized asset offer from {session}: {} bytes (cap {})",
                offer.data.len(),
                lunco_networking_sync::scenario_sync::MAX_ASSET_OFFER_BYTES
            );
            continue;
        }
        // Fail-closed: the bytes must hash to the advertised CID (never trust a
        // wire-supplied path/bytes pairing).
        if lunco_networking_scenario::cid_for_content(&offer.data).to_bytes() != offer.cid {
            warn!(
                "[net] rejected asset offer: bytes don't match CID ({})",
                offer.path
            );
            continue;
        }
        let Some(rel) = lunco_networking_sync::scenario_sync::safe_rel_path(&offer.path) else {
            continue; // traversal-guarded; safe_rel_path logs the rejection
        };
        let dest = twin.root.join(rel);
        // No explicit mkdir — the storage layer (`write_file_sync` → FileStorage)
        // creates parent dirs itself, so all I/O stays behind the storage seam.
        match lunco_storage::write_file_sync(&dest, &offer.data) {
            Ok(()) => {
                info!(
                    "[net] ingested imported asset {dest:?} ({} bytes)",
                    offer.data.len()
                );
                wrote = true;
            }
            Err(e) => warn!("[net] asset offer write {dest:?} failed: {e}"),
        }
    }
    // Rebuild + re-advertise once for the batch — the manifest revision bump drives
    // the existing broadcast, so the import reaches every peer.
    if wrote {
        spawn_manifest_build(
            owner,
            twin,
            workspace
                .as_ref()
                .and_then(|workspace| workspace.selected_scene(owner)),
            roots.as_deref(),
            journal_head(&journal, twin),
            &limits,
            &mut pending,
        );
    }
}

/// Rebuild the manifest when the prepared dataset files that the active scene
/// reads become available or change, so that clients which cannot prepare
/// datasets themselves, such as a page, get them with the scene. Host-only.
fn follow_scene_datasets(
    role: Res<lunco_core_session::NetworkRole>,
    workspace: Option<Res<WorkspaceResource>>,
    registry: Option<Res<lunco_assets_datasets::DatasetRegistry>>,
    scene: Option<Res<lunco_assets_datasets::SceneDatasetRequirements>>,
    mut pending: ResMut<PendingScenarioManifest>,
    mut rebuild: ResMut<lunco_networking_sync::sync::RequestManifestRebuild>,
) {
    let (Some(workspace), Some(registry), Some(scene)) = (workspace, registry, scene) else {
        return;
    };
    if !role.is_host() || !(workspace.is_changed() || registry.is_changed() || scene.is_changed()) {
        return;
    }
    let root = workspace
        .active_twin
        .and_then(|active| workspace.twin(active))
        .map(|twin| &twin.root);
    let prepared: Vec<_> = scene
        .artifacts
        .keys()
        .filter_map(|id| registry.entry(id))
        .filter(|entry| {
            matches!(&entry.scope,
                lunco_assets_datasets::DatasetScope::Twin { root: owner, .. } if Some(owner) == root)
        })
        .flat_map(|entry| entry.prepared_files())
        .collect();
    if pending.prepared != prepared {
        pending.prepared = prepared;
        rebuild.0 = true;
    }
}

/// Service the public [`RequestManifestRebuild`](lunco_networking_sync::sync::RequestManifestRebuild)
/// seam: when a subsystem wrote new twin content mid-session (e.g. the assembly
/// crate's finished-experiment-result writer) and flipped the flag, kick off an
/// off-thread manifest rebuild so already-connected peers pull the new bytes now.
/// One-shot (resets the flag). Host-only; no-op when idle.
fn service_manifest_rebuild_request(
    role: Res<lunco_core_session::NetworkRole>,
    mut req: ResMut<lunco_networking_sync::sync::RequestManifestRebuild>,
    workspace: Option<Res<WorkspaceResource>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    journal: Option<Res<JournalResource>>,
    limits: Res<lunco_assets_core::FileClosureLimits>,
    mut pending: ResMut<PendingScenarioManifest>,
) {
    if !role.is_host() || !req.0 {
        return;
    }
    req.0 = false;
    let Some((owner, twin)) = workspace
        .as_ref()
        .and_then(|w| w.active_twin.and_then(|a| w.twin(a).map(|twin| (a, twin))))
    else {
        return;
    };
    spawn_manifest_build(
        owner,
        twin,
        workspace
            .as_ref()
            .and_then(|workspace| workspace.selected_scene(owner)),
        roots.as_deref(),
        journal_head(&journal, twin),
        &limits,
        &mut pending,
    );
}

/// Host (Phase 3): poll finished off-thread read jobs and stream their chunks to
/// the requesting peer over the reliable `BulkChannel`, capped at
/// [`MAX_CHUNKS_PER_FRAME`](lunco_networking_sync::scenario_sync::MAX_CHUNKS_PER_FRAME) per frame
/// so a large multi-asset transfer can't flood lightyear's send buffer in one
/// `Update`. Leftover chunks (and chunks whose task is still running) persist to
/// the next frame; chunks for a peer that disconnected mid-transfer are dropped.
fn drain_and_send_asset_chunks(
    mut tasks: ResMut<lunco_networking_sync::scenario_sync::AssetServeTasks>,
    assigned: Res<AssignedSessions>,
    q_client: Query<&RemoteId, With<ClientOf>>,
    server: Single<&Endpoint, With<Server>>,
    mut sender: ServerMultiMessageSender,
    time: Res<Time>,
    scenario: Res<ScenarioManifestResource>,
    mut ready_owner: Local<Option<lunco_workspace::TwinId>>,
    // Carries chunks not yet flushed (per-frame cap / still-arriving tasks) across
    // frames. A `Local` (not a resource) — this is the only reader/writer.
    mut ready: Local<Vec<(SessionId, lunco_networking_scenario::AssetChunkMsg)>>,
    // Per-peer estimate of chunks lightyear still holds unacked (sends minus the
    // assumed drain) — the sender-side high-water mark. See
    // [`MAX_UNACKED_CHUNK_ESTIMATE`](lunco_networking_sync::scenario_sync::MAX_UNACKED_CHUNK_ESTIMATE).
    mut unacked_estimate: Local<std::collections::HashMap<SessionId, f32>>,
) {
    if *ready_owner != scenario.owner {
        ready.clear();
        unacked_estimate.clear();
        *ready_owner = scenario.owner;
    }
    if scenario.owner.is_none() {
        tasks.0.clear();
        return;
    }
    // Decay the unacked estimate: assume each peer drained at the conservative
    // rate since last frame. Runs before the empty-check so the budget refills
    // even on frames with nothing to flush.
    if !unacked_estimate.is_empty() {
        let drained =
            lunco_networking_sync::scenario_sync::ASSUMED_DRAIN_CHUNKS_PER_SEC * time.delta_secs();
        unacked_estimate.retain(|_, est| {
            *est -= drained;
            *est > 0.0
        });
    }
    // Harvest finished read jobs; keep the still-running ones.
    if !tasks.0.is_empty() {
        let mut still_running = Vec::new();
        for (session, mut task) in tasks.0.drain(..) {
            match block_on(future::poll_once(&mut task)) {
                Some(chunks) => ready.extend(chunks.into_iter().map(|c| (session, c))),
                None => still_running.push((session, task)),
            }
        }
        tasks.0 = still_running;
    }
    if ready.is_empty() {
        return;
    }

    // Resolve session → connected peer once for this frame.
    let server = server.into_inner();
    let mut peer_of: std::collections::HashMap<SessionId, _> = std::collections::HashMap::new();
    for remote in q_client.iter() {
        if let Some(session) = assigned.get(peer_to_session(remote.0).0) {
            peer_of.insert(session, remote.0);
        }
    }

    // Flush FIFO up to the per-frame cap AND the per-peer unacked budget;
    // requeue the remainder. The budget is the real flow control: lightyear's
    // reliable `buffer_send` never rejects, so past the high-water mark a
    // stalled client's chunks wait HERE (inert Vec) instead of growing the
    // resend bookkeeping without bound (C3).
    let mut sent = 0usize;
    let mut requeue = Vec::new();
    for (session, chunk) in std::mem::take(&mut *ready) {
        if sent >= lunco_networking_sync::scenario_sync::MAX_CHUNKS_PER_FRAME {
            requeue.push((session, chunk));
            continue;
        }
        if let Some(&peer) = peer_of.get(&session) {
            let est = unacked_estimate.entry(session).or_insert(0.0);
            if *est >= lunco_networking_sync::scenario_sync::MAX_UNACKED_CHUNK_ESTIMATE {
                // Over budget for this peer — hold the chunk until the
                // estimate drains. FIFO order is preserved by the requeue.
                requeue.push((session, chunk));
                continue;
            }
            server_send(
                &mut sender,
                server,
                &NetworkTarget::Single(peer),
                SyncChannel::BulkData,
                &SyncEnvelope::AssetChunk(chunk),
            );
            *est += 1.0;
            sent += 1;
        }
        // Peer disconnected mid-transfer → drop its chunks (it re-requests on
        // reconnect from a fresh manifest).
    }
    // A disconnected peer's estimate must not linger into a reused session id.
    unacked_estimate.retain(|session, _| peer_of.contains_key(session));
    *ready = requeue;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenario_manifest_preparation_rejects_missing_documents_and_invalid_limits() {
        let root = tempfile::tempdir().unwrap();
        let input = |limits| ScenarioBuildInput {
            owner: lunco_workspace::TwinId::new(1),
            root: root.path().to_path_buf(),
            limits,
            scenario_id: [1; 16],
            name: "generic".into(),
            default_scene: Some("missing.usda".into()),
            descriptors: Vec::new(),
            prepared: Vec::new(),
            journal_head: None,
        };
        let error =
            build_manifest_from_input(input(lunco_assets_core::FileClosureLimits::default()))
                .err()
                .unwrap();
        assert!(
            error.contains("missing.usda") && error.contains("cannot read asset document"),
            "{error}"
        );
        // Invalid limits are rejected before any filesystem access.
        let error = build_manifest_from_input(input(lunco_assets_core::FileClosureLimits {
            max_document_bytes: 0,
            ..Default::default()
        }))
        .err()
        .unwrap();
        assert!(error.contains("must be positive"), "{error}");
    }

    /// People see the name of the Twin; its UUID identifies the scenario.
    #[test]
    fn clients_get_the_name_of_the_twin_and_its_uuid_apart() {
        AsyncComputeTaskPool::get_or_init(Default::default);
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join("twin.toml"),
            "name = \"Polar Works\"\nversion = \"0.1.0\"\nuuid = \"7b4dba35-eb6d-401a-a24e-994f66b551f6\"\n",
        )
        .unwrap();
        std::fs::write(folder.path().join("notes.txt"), "Follow the regolith.").unwrap();
        let lunco_twin::TwinMode::Twin(twin) = lunco_twin::TwinMode::open(folder.path()).unwrap()
        else {
            panic!("the folder is a Twin");
        };
        let mut pending = PendingScenarioManifest::default();
        spawn_manifest_build(
            lunco_workspace::TwinId::new(1),
            &twin,
            None,
            Some(&lunco_assets_core::TwinRoots::default()),
            None,
            &lunco_assets_core::FileClosureLimits::default(),
            &mut pending,
        );
        let task = pending.task.expect("the manifest is being built");
        let (manifest, _) = bevy::tasks::block_on(task).unwrap();
        assert_eq!(manifest.name, "Polar Works");
        assert_eq!(manifest.scenario_id[..4], [0x7b, 0x4d, 0xba, 0x35]);
        let sent: Vec<_> = manifest.assets.iter().map(|a| a.path.as_str()).collect();
        assert_eq!(sent, ["notes.txt", "twin.toml"]);
    }

    /// A page prepares no datasets: it gets the prepared files with the scene,
    /// under the address that the scene uses.
    #[test]
    fn prepared_files_travel_under_their_address_in_the_twin() {
        let folder = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("notes.txt"), "notes").unwrap();
        std::fs::write(folder.path().join("own.tif"), "own").unwrap();
        let heights = cache.path().join("heightmap.tif");
        std::fs::write(&heights, "heights").unwrap();
        let file = |name: &str| AssetDescriptor {
            abs_path: folder.path().join(name),
            media_type: None,
        };
        let (manifest, paths) = build_manifest_from_input(ScenarioBuildInput {
            owner: lunco_workspace::TwinId::new(1),
            root: folder.path().to_path_buf(),
            limits: lunco_assets_core::FileClosureLimits::default(),
            scenario_id: [1; 16],
            name: "generic".into(),
            default_scene: None,
            descriptors: vec![file("notes.txt"), file("own.tif")],
            prepared: vec![
                (PathBuf::from("terrain/site/heightmap.tif"), heights.clone()),
                (PathBuf::from("own.tif"), heights.clone()),
            ],
            journal_head: None,
        })
        .unwrap();
        let listed: Vec<_> = manifest
            .assets
            .iter()
            .map(|asset| (asset.path.as_str(), asset.size))
            .collect();
        assert_eq!(
            listed,
            [
                ("notes.txt", 5),
                ("own.tif", 3),
                ("terrain/site/heightmap.tif", 7)
            ]
        );
        assert!(paths.iter().any(|(_, path)| *path == heights));
    }

    /// The content plane assumes a path's bytes are immutable between manifest
    /// builds. `history/journal.json` grows on every authored edit, so a client
    /// that fetched it always hashed something other than the advertised CID and
    /// rejected it forever — while the journal plane was already replicating the
    /// same data. Runtime state must never enter the asset manifest.
    #[test]
    fn runtime_state_is_excluded_from_the_content_plane() {
        assert!(is_runtime_state("history/journal.json"));
        assert!(is_runtime_state("history/anything.tmp"));
        assert!(is_runtime_state(".lunco/run/overlay.usda"));

        // Real scenario content still ships.
        assert!(!is_runtime_state("moonbase_scene.usda"));
        assert!(!is_runtime_state("structures/lander.glb"));
        assert!(!is_runtime_state("terrain/dem/metadata.yaml"));
        // Not a prefix match on a similarly-named directory.
        assert!(!is_runtime_state("historical_data/site.usda"));
    }
}

#[cfg(test)]
mod configuration_tests {
    use super::*;
    use std::ffi::OsString;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(|value| OsString::from(*value)).collect()
    }

    #[test]
    fn tls_path_configuration_rejects_incomplete_and_preserves_native_paths() {
        assert_eq!(resolve_cert_paths(args(&[]), None, None).unwrap(), None);
        for invalid in [
            args(&["--cert"]),
            args(&["--cert", ""]),
            args(&["--key", "key.pem"]),
            args(&["--cert", "--key", "key.pem"]),
            args(&["--cert", "one", "--cert", "two"]),
        ] {
            assert!(resolve_cert_paths(invalid, None, None).is_err());
        }
        assert!(resolve_cert_paths(args(&[]), Some("cert.pem".into()), None).is_err());
        assert!(resolve_cert_paths(args(&[]), Some("".into()), Some("key.pem".into())).is_err());
        let directory = PathBuf::from("native # % δ certs");
        assert_eq!(
            resolve_cert_paths(
                vec!["--cert".into(), directory.clone().into_os_string()],
                None,
                None
            )
            .unwrap(),
            Some((
                directory.join("fullchain.pem"),
                directory.join("privkey.pem")
            ))
        );
        assert_eq!(
            resolve_cert_paths(
                args(&["--cert", "fullchain.PEM", "--key", "explicit key.pem"]),
                Some("ignored".into()),
                None
            )
            .unwrap(),
            Some(("fullchain.PEM".into(), "explicit key.pem".into()))
        );
    }

    #[test]
    fn a_host_admits_as_many_users_as_it_is_told() {
        assert_eq!(resolve_max_users(None), Ok(MOST_USERS));
        assert_eq!(resolve_max_users(Some(" 24 ")), Ok(24));
        for wrong in ["0", "257", "-1", "many", ""] {
            assert!(resolve_max_users(Some(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn host_bind_rejects_invalid_and_public_development_admission() {
        let development = crate::shared::DEV_NETCODE_KEY;
        assert!(resolve_host_bind(Some("not an IP"), &development).is_err());
        assert!(resolve_host_bind(Some(""), &development).is_err());
        assert!(resolve_host_bind(Some("0.0.0.0"), &development).is_err());
        assert!(resolve_host_bind(None, &development).unwrap().is_loopback());
        assert!(
            resolve_host_bind(Some("::1"), &development)
                .unwrap()
                .is_loopback()
        );
        assert_eq!(
            resolve_host_bind(Some("0.0.0.0"), &[0xab; 32]).unwrap(),
            IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
        );
    }

    #[test]
    fn tls_identity_validates_key_and_certificate_before_admission() {
        let first = Identity::self_signed(["localhost"]).unwrap();
        let other = Identity::self_signed(["localhost"]).unwrap();
        assert!(validate_identity(&first).is_ok());
        let mismatch = Identity::new(
            first.certificate_chain().clone(),
            other.private_key().clone_key(),
        );
        assert!(validate_identity(&mismatch).is_err());
        let invalid = Identity::new(
            first.certificate_chain().clone(),
            PrivateKey::from_der_pkcs8(vec![1, 2, 3]),
        );
        assert!(validate_identity(&invalid).is_err());
        assert!(identity_from_pem(b"not a certificate", b"not a key").is_err());
        let cert = first.certificate_chain().as_slice()[0].to_pem();
        let key = first.private_key().to_secret_pem();
        let parsed = identity_from_pem(cert.as_bytes(), key.as_bytes()).unwrap();
        assert!(validate_identity(&parsed).is_ok());
        let empty = Identity::new(
            CertificateChain::new(Vec::new()),
            first.private_key().clone_key(),
        );
        assert!(certificate_digest(&empty).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn tls_windows_drive_and_unc_paths_use_native_sibling_resolution() {
        for directory in [r"C:\native # % δ certs", r"\\host\share\native certs"] {
            let directory = PathBuf::from(directory);
            let cert = directory.join("fullchain.pem");
            assert_eq!(
                resolve_cert_paths(
                    vec!["--cert".into(), cert.clone().into_os_string()],
                    None,
                    None
                )
                .unwrap(),
                Some((cert, directory.join("privkey.pem")))
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn tls_native_non_utf8_paths_remain_os_paths() {
        use std::os::unix::ffi::OsStringExt;
        let directory = PathBuf::from(OsString::from_vec(vec![b'c', 0xff]));
        assert_eq!(
            resolve_cert_paths(
                vec!["--cert".into(), directory.clone().into_os_string()],
                None,
                None
            )
            .unwrap(),
            Some((
                directory.join("fullchain.pem"),
                directory.join("privkey.pem")
            ))
        );
    }
}
