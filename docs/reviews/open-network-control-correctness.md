# TODO: network control correctness

SC37, SC38, SC39, SC44 and SC46 are fixed; their unit tests are in
`lunco-core-session`. The production two-peer gate (`scripts/net_smoke.sh`) does
not cover them yet: extend it with late packets of an earlier possession, a
deleted endpoint with queued input, a takeover without an avatar `ControlLink`,
and, with `LUNCO_ROLLBACK=1`, partial writes in one tick.

The [live session delivery](../../crates/lunco-networking/SYNC_ARCHITECTURE.md#live-session-delivery)
contract has unit tests in `lunco-time`, `lunco-networking-core` and
`lunco-networking-sync`. The same gate needs its two-peer cases: a dropped final
write that the client resends until acknowledged, a peer that joins a paused
host and receives every resting body, a client pause and rate change that both
peers follow, a host that ticks slower than its client, and an uncommittable
action on one vessel while another keeps driving.

- [ ] **SC45 — P2: record committed remote controls.**
  `lunco-cosim/src/lib.rs:1410` and the fixed consumer
  (`commit_producer_tick` in `lunco-networking-core/src/prediction.rs`) bypass
  the session-input recorder. A host capture completed with zero records while G2 moved to X=9.05
  and release was acknowledged. Feed successful commits into the existing typed
  ordered recorder. Acceptance: host capture contains remote writes/releases,
  reproduces their effect, and excludes rejected actions. Do not add a second
  recorder. Evidence: local ignored directory
  `.cache/codex-evidence/simulation-core-third-review-20261104/`.
- [ ] **Prediction replay must isolate the live physics clocks.**
  With `LUNCO_ROLLBACK=1`, `replay_one_tick` runs the exchange, then advances
  `Time<Physics>` and `Time<Substeps>` and runs the solver even if the exchange
  raised a terminal fault. Its caller restores only the generic `Time`. This
  path is outside the shared fixed runner. Exercise successful and rejected
  replay in the two-peer harness and verify live native elapsed time and substep
  time on both exits, plus zero replay integrations after a rejected exchange.
