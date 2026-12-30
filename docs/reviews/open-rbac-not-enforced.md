# Open: the local API has no user authentication

Network peers are authenticated and their commands are authorized. The local HTTP API is not: every process
that can reach its port has full control.

## The open boundary

- The API listens on `127.0.0.1` only. It has no user or session authentication.
- `OpenFile`, `OpenFolder` and `OpenTwin` accept any local path on purpose, so that a user can open a Twin outside
  the workspace.
- This is safe only while every local process and user is trusted. Do not expose the API through a proxy or a
  public interface without a gateway that authenticates.

**Next step:** decide on an API credential before any use on a shared computer or behind a proxy.

## What is enforced

- The host rejects undeclared and `Local` command types from peers before they reach the reflection registry
  (`crates/lunco-networking-sync/src/sync.rs`).
- A public bind needs `LUNCO_NET_BIND` and a real key in `LUNCO_NETCODE_KEY` or `LUNCO_NETCODE_KEY_FILE`. The
  development key is refused on every address except loopback (`crates/lunco-networking/src/server.rs`).
- A peer joins as an authenticated `Observer`. Its profile name is display data and grants no role.
- Script writes go through `enforce_script_authority` (`crates/lunco-scripting-bridge-core/src/lib.rs`).
- API screenshots stay under `LUNCO_SCREENSHOT_ROOT`, by default the working directory
  (`crates/lunco-capture/src/screenshot.rs`).
