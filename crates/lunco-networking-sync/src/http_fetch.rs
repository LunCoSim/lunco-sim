//! Client-side HTTP **bytes plane** — fetch scenario assets by CID.
//!
//! The manifest (which CIDs a scenario needs, and where its bytes live) arrives on
//! the authenticated QUIC session; the blobs themselves are pulled over HTTP from
//! `<asset_base_url><cid>`. A base that is a path (`/scenario-assets/`) names that
//! path on the HTTPS origin of the host: the web client resolves it against its
//! page, a native client against the host name it connected to ([`asset_url`]).
//!
//! ## Why not stream the bytes through the game session?
//!
//! lightyear's reliable sender never rejects a message: `buffer_send` unconditionally
//! inserts into `unacked_messages` and resends until acked. `MAX_CHUNKS_PER_FRAME`
//! throttles *queueing*, not *delivery*, so any transfer larger than the link can
//! drain grows the backlog without bound until delivery stalls — observed on a 40 MB
//! twin: the client wedged at ~12 MB while the host's queue passed 27 k chunks. HTTP
//! gets the OS's flow control for free, and a stalled download can't take the
//! simulation session down with it.
//!
//! ## Trust
//!
//! The endpoint is untrusted: every fetched blob is re-hashed and must match the CID
//! we asked for (`cid_for_content(&bytes) == cid`), so a hostile or misconfigured
//! server can withhold bytes but never substitute them. The shared
//! `DownloadSettings` policy retries transient transport/body failures while the
//! received prefix is retained for an HTTP-Range resume. A terminal failure is
//! reported visibly and remains claimed for this manifest revision, avoiding a
//! per-frame retry hot loop. If HTTP is unavailable entirely, the caller falls
//! back to the in-session chunk path.

use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender, bounded};

use crate::scenario_sync::{
    AssetDownloads, AssetPersist, RemoteScenarioManifest, asset_storage_handle,
};
use lunco_core_session::NetworkRole;

use lunco_networking_scenario::cid_for_content;

/// Max asset fetches in flight at once. Bounded so a many-file scenario doesn't open
/// dozens of sockets (and, on wasm, doesn't queue dozens of `fetch()` promises); the
/// per-connection HTTP flow control does the rest.
const MAX_INFLIGHT_FETCHES: usize = 4;

/// A completed (or failed) HTTP asset fetch, reported back to the Bevy world.
pub(crate) struct FetchOutcome {
    pub cid: Vec<u8>,
    /// Verified bytes, or `None` if the fetch or the hash check failed.
    pub bytes: Option<Vec<u8>>,
}

/// Client-side channel carrying HTTP fetch results (sibling of `AssetPersist`).
#[derive(Resource)]
pub struct AssetHttpFetch {
    tx: Sender<FetchOutcome>,
    rx: Receiver<FetchOutcome>,
    /// Number of fetches currently in flight (bounded by `MAX_INFLIGHT_FETCHES`).
    inflight: usize,
}

/// Result-queue capacity. BOUNDED for the same reason as lunco-api's HTTP
/// command queue (see its `channel(256)`): an unbounded channel turns a slow
/// drain into unbounded memory growth, and this queue is fed by remote HTTP
/// responses. The drain runs every frame and in-flight fetches are capped at
/// [`MAX_INFLIGHT_FETCHES`], so 256 sits far above any real backlog while
/// still capping the worst case ([`MAX_INFLIGHT_FETCHES`] outcomes can be
/// pending at once, so the bound is a hard safety cap, not a working limit);
/// if it were ever full the sender task blocks (backpressure), never grows.
const FETCH_RESULT_QUEUE: usize = 256;

impl Default for AssetHttpFetch {
    fn default() -> Self {
        let (tx, rx) = bounded(FETCH_RESULT_QUEUE);
        Self {
            tx,
            rx,
            inflight: 0,
        }
    }
}

/// Client: pull missing assets over HTTP when the host advertised an endpoint.
///
/// Runs in place of `request_missing_assets` (which speaks the QUIC chunk protocol)
/// whenever `asset_base_url` is present. Verified bytes are handed to the same
/// `submit_persist` path the chunk reassembler uses, so cache layout, the
/// duplicate-CID fan-out, and progress accounting are all shared.
pub fn fetch_missing_assets_http(
    role: Res<NetworkRole>,
    remote: Res<RemoteScenarioManifest>,
    connection: Res<lunco_core_session::ClientConnection>,
    status: Res<lunco_core_session::NetStatus>,
    probe: Res<crate::scenario_sync::CacheProbeState>,
    mut downloads: ResMut<AssetDownloads>,
    mut fetch: ResMut<AssetHttpFetch>,
    persist: Res<AssetPersist>,
    settings: Res<lunco_settings::DownloadSettings>,
) {
    if !remote.is_live(*role, connection.0) {
        return;
    }
    let Some(manifest) = remote.manifest.as_ref() else {
        return;
    };
    // `asset_base_url` is host-advertised over the authenticated session. The
    // HTTP bytes are still verified by CID before they enter the cache; the
    // URL is a deployment-trusted transport endpoint, not an asset authority.
    let Some(base) = manifest.asset_base_url.as_deref() else {
        return; // no HTTP endpoint → the QUIC chunk path handles this scenario
    };
    // Same gate as the chunk path: don't fetch what a prior session already cached.
    if !probe.settled_for(manifest.revision) {
        return;
    }
    // Drain finished fetches first, freeing slots for the issue loop below.
    while let Ok(outcome) = fetch.rx.try_recv() {
        fetch.inflight = fetch.inflight.saturating_sub(1);
        let Some(bytes) = outcome.bytes else {
            // The shared transport policy has already exhausted its configured
            // attempts. Keep the request claimed so this frame cannot spin.
            error!(
                "[net] giving up on scenario asset after {} configured attempts \
                 (bytes never matched their CID) — scenario will not finish loading",
                settings.max_attempts
            );
            continue;
        };
        // Fan out to EVERY manifest path carrying this CID (byte-identical files
        // share one content id), exactly as the chunk path does.
        let targets: Vec<_> = manifest
            .assets
            .iter()
            .filter(|a| a.cid == outcome.cid)
            .filter_map(|a| {
                asset_storage_handle(&manifest.scenario_id, &manifest.revision, &a.path)
            })
            .collect();
        if targets.is_empty() {
            warn!("[net] fetched asset has no manifest entry / safe path; discarding");
            downloads.forget_requested(&outcome.cid);
            continue;
        }
        downloads.expect_writes(outcome.cid.clone(), targets.len());
        for handle in targets {
            crate::scenario_sync::submit_persist(
                persist.tx.clone(),
                outcome.cid.clone(),
                handle,
                bytes.clone(),
            );
        }
    }

    // Issue new fetches up to the concurrency cap.
    for asset in &manifest.assets {
        if fetch.inflight >= MAX_INFLIGHT_FETCHES {
            break;
        }
        if downloads.is_requested(&asset.cid) {
            continue;
        }
        let Some(cid) = lunco_networking_scenario::cid_from_bytes(&asset.cid) else {
            continue;
        };
        downloads.mark_requested(asset.cid.clone());
        fetch.inflight += 1;
        match asset_url(base, &cid.to_string(), &status.endpoint) {
            Ok(url) => spawn_fetch(fetch.tx.clone(), asset.cid.clone(), url, settings.clone()),
            Err(reason) => {
                warn!("[net] scenario asset address: {reason}");
                let _ = fetch.tx.try_send(FetchOutcome {
                    cid: asset.cid.clone(),
                    bytes: None,
                });
            }
        }
    }
}

/// The address of the blob `cid` under the host-advertised `base`.
///
/// An absolute `base` is used as it is. A `base` that is a path names that path
/// on the HTTPS origin of the host. The web client leaves it relative, so the
/// browser resolves it against the page; a native client resolves it against
/// `endpoint`, the `host:port` it connected to.
fn asset_url(base: &str, cid: &str, endpoint: &str) -> Result<String, String> {
    if !base.starts_with('/') {
        return url::Url::parse(base)
            .and_then(|base| base.join(cid))
            .map(String::from)
            .map_err(|error| format!("asset base URL `{base}` is not a URL or a path: {error}"));
    }
    if cfg!(target_arch = "wasm32") {
        return Ok(format!("{base}{cid}"));
    }
    let origin = url::Url::parse(&format!("https://{endpoint}"))
        .ok()
        .filter(|origin| origin.host().is_some())
        .ok_or_else(|| {
            format!("asset base URL `{base}` is a path and the host address `{endpoint}` gives no origin for it")
        })?;
    let host = origin.host_str().unwrap_or_default();
    url::Url::parse(&format!("https://{host}"))
        .and_then(|origin| origin.join(base))
        .and_then(|base| base.join(cid))
        .map(String::from)
        .map_err(|error| format!("asset base URL `{base}` on host `{host}`: {error}"))
}

/// Fetch `url`, verify the bytes hash back to `cid`, and report the outcome.
/// Fail-closed: any error, or a hash that doesn't match, yields `bytes: None`.
fn spawn_fetch(
    tx: Sender<FetchOutcome>,
    cid: Vec<u8>,
    url: String,
    settings: lunco_settings::DownloadSettings,
) {
    #[cfg(not(target_arch = "wasm32"))]
    bevy::tasks::IoTaskPool::get()
        .spawn(async move {
            let fetched = fetch_bytes_native(&url, &settings);
            let _ = tx.send(verified(cid, url, fetched));
        })
        .detach();
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        let fetched = fetch_bytes_web(&url, &settings).await;
        let _ = tx.send(verified(cid, url, fetched));
    });
}

/// Turn a fetch result into an outcome, accepting the bytes ONLY if they hash back
/// to the CID we asked for. The endpoint is untrusted: it can withhold bytes, but it
/// cannot substitute them.
fn verified(cid: Vec<u8>, url: String, fetched: Result<Vec<u8>, String>) -> FetchOutcome {
    let bytes = match fetched {
        Ok(bytes) if cid_for_content(&bytes).to_bytes() == cid => Some(bytes),
        Ok(_) => {
            warn!("[net] asset {url} failed CID verification; discarding");
            None
        }
        Err(e) => {
            warn!("[net] fetch {url}: {e}");
            None
        }
    };
    FetchOutcome { cid, bytes }
}

/// Native byte-GET through the shared asset transport — hence the `IoTaskPool`,
/// not the compute pool.
#[cfg(not(target_arch = "wasm32"))]
fn fetch_bytes_native(
    url: &str,
    settings: &lunco_settings::DownloadSettings,
) -> Result<Vec<u8>, String> {
    lunco_assets_transport::download_bytes_with_resume(url, settings)
}

/// Web byte-GET, cache-first-forever in a Cache-Storage bucket: the blob is
/// content-addressed, so it can never go stale, and a page reload re-hydrates it
/// without touching the network.
///
/// The URL must be **same-origin** — `web_fetch` sets `RequestMode::SameOrigin`, and
/// an https page cannot fetch `http://host:5889` anyway (mixed content). Deployments
/// therefore reverse-proxy `/scenario-assets/` to the host's asset port and set
/// `LUNCO_ASSET_BASE_URL=/scenario-assets/`. Not `/assets/` — that is bevy's web
/// asset root, and proxying it away 404s the whole app.
#[cfg(target_arch = "wasm32")]
async fn fetch_bytes_web(
    url: &str,
    settings: &lunco_settings::DownloadSettings,
) -> Result<Vec<u8>, String> {
    lunco_assets_core::web_fetch::fetch_bytes_cached("lunco-scenario-assets-v1", url, settings)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_url_keeps_an_absolute_base_and_resolves_a_path_on_the_connected_host() {
        assert_eq!(
            asset_url(
                "http://10.0.0.5:5889/scenario-assets/",
                "bafy",
                "10.0.0.5:5888"
            ),
            Ok("http://10.0.0.5:5889/scenario-assets/bafy".into())
        );
        assert_eq!(
            asset_url("/scenario-assets/", "bafy", "sim.example.org:5888"),
            Ok("https://sim.example.org/scenario-assets/bafy".into())
        );
        assert_eq!(
            asset_url("/scenario-assets/", "bafy", "[2001:db8::1]:5888"),
            Ok("https://[2001:db8::1]/scenario-assets/bafy".into())
        );
        assert!(asset_url("/scenario-assets/", "bafy", "").is_err());
        assert!(asset_url("scenario-assets/", "bafy", "sim.example.org:5888").is_err());
    }

    /// The trust boundary of the whole hybrid transport: the HTTP endpoint is
    /// untrusted, so [`verified`] accepts fetched bytes ONLY when they re-hash to
    /// the CID we asked for. A server can therefore withhold bytes (or serve the
    /// wrong ones) but can never make the client accept a substitution.
    #[test]
    fn verified_accepts_only_bytes_matching_the_requested_cid() {
        let content = b"the real asset bytes".to_vec();
        let cid = cid_for_content(&content).to_bytes();

        // Correct bytes → accepted.
        let ok = verified(cid.clone(), "http://h/a".into(), Ok(content.clone()));
        assert_eq!(ok.cid, cid);
        assert_eq!(ok.bytes.as_deref(), Some(content.as_slice()));

        // Substituted bytes (a hostile/misconfigured server) → rejected, CID kept
        // so the caller can retry/fall back rather than cache a lie.
        let substituted = verified(cid.clone(), "http://h/a".into(), Ok(b"evil".to_vec()));
        assert_eq!(substituted.cid, cid);
        assert!(
            substituted.bytes.is_none(),
            "mismatched content must be discarded"
        );

        // Even empty bytes must not pass for a non-empty CID.
        let empty = verified(cid.clone(), "http://h/a".into(), Ok(Vec::new()));
        assert!(empty.bytes.is_none());

        // A transport error → no bytes, CID preserved for retry.
        let errored = verified(cid.clone(), "http://h/a".into(), Err("404".into()));
        assert_eq!(errored.cid, cid);
        assert!(errored.bytes.is_none());
    }

    /// Two different contents produce different CIDs, so a blob fetched for one
    /// CID cannot satisfy another (no cross-asset confusion).
    #[test]
    fn verified_rejects_valid_bytes_offered_under_the_wrong_cid() {
        let a = b"asset A".to_vec();
        let b = b"asset B".to_vec();
        let cid_a = cid_for_content(&a).to_bytes();
        let cid_b = cid_for_content(&b).to_bytes();
        assert_ne!(cid_a, cid_b);

        // B's real bytes offered where A was requested → rejected.
        let wrong = verified(cid_a, "http://h/a".into(), Ok(b));
        assert!(wrong.bytes.is_none());
    }
}
