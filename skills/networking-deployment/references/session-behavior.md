# How a session behaves

Read this when two peers disagree, or before you change `lunco-networking` or `lunco-networking-sync`. The contract is
[SYNC_ARCHITECTURE.md](../../../crates/lunco-networking/SYNC_ARCHITECTURE.md).

## What a user sees

- The host decides. A client applies its own command at once; if the host refuses it, the client gets a notice and the
  binding ends.
- A client simulates the vehicle it drives, so it answers at once, and corrects errors above 3 cm in small steps. Every
  other body is drawn behind the host by 0.18 s plus the measured lateness of the link.
- The host reports the rate it reaches ten times a second. If it is slow, clients slow down with it and show that the
  server is slow. The requested rate does not change.
- A client's scene ends with the host's scene: leaving, a lost connection or another Twin on the host closes it. A scene
  that the user opened from elsewhere stays. The client has the scene read-only and has no workspace Twin.
- **Follow** in **File → Network** shows another user's camera until the user moves, picks a camera, takes a vehicle or
  stops.
- Scene files come from the host's HTTP asset port. Without an advertised URL they come through the session at about
  256 KiB/s. A path such as `/scenario-assets/` belongs to the page's origin in a browser, and to the host name in a
  native client.

## Judge smoothness

Record the same moving body on both peers with wall-clock stamps. For a remote body, look at how the client's delay
*changes*, not at the distance. For the vehicle that the client drives, its copy must stay within a few centimetres of
the host's path and never step backward.

## Rules for a change

- **Lightyear is transport only.** Do not switch on its replication, prediction or interpolation. Desktop and browser use
  one message and channel registration.
- **One ordered path for control.** Writes and releases of a vessel share one sequence. Packets only fill a buffer; the
  fixed simulation step commits the earliest action once and acknowledges it after success. An invalid action changes
  nothing.
- **`SetPortsBatch` never crosses the network.** A client may use it only when all its targets are local. Use
  single-target sequenced controls.
- **Scope is explicit.** Keep the typed `ReplicationScope`; serialize it only in the wire adapter. `Application` is valid
  only in a world without a scene. A missing Twin owner is refused.
- **Keep the origin of a delayed message.** `SyncInboxEntry` carries its connection through retries. Journal replay reads
  `JournalIngressOrigins`; do not guess an owner from history.
- **A native client starts as Disconnected.** That is not a failed attempt; the attempt lease is installed after spawn
  and before Connect.
- **Refuse before you replace.** `JoinServer` with a bad address, key or pin keeps the present connection. A host name
  that is valid but does not resolve is a transport failure after that.
- **Handshake versions must match** (`lunco-networking-sync`, and the session-input archive). Change the version with the
  codec.
- A joining client takes the host's tick; Modelica and FMI participants stay frozen across that move.
- A failed build of the published Twin goes to `NetStatus.last_error`; no partial manifest is published. Limits:
  `FileClosureLimits` and `ScenarioCacheLimits.max_record_bytes`.

## Test a change at its owner

| Change | Cover |
|---|---|
| Lifecycle | old mount refused, same source reopened, connection replaced, late spawn and replay retired, asynchronous result cancelled, prediction buffer cleared; then a real host and client reload |
| Client attempts | `client_attempt_lease_ignores_initial_state_and_retires_only_its_connection` |
| Manifest | `scenario_manifest_preparation_rejects_missing_documents_and_invalid_limits` |
| Cache | revision isolation, mounts with one name, results out of order, corrupt or too large records, native and browser storage ([cache contract](../../../crates/lunco-networking/SYNC_ARCHITECTURE.md#revision-cache-and-catalog)) |
| Atomic writes | the [storage owner](../../../crates/lunco-storage/README.md#usage), not here |
