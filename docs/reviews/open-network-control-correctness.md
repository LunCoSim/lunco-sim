# TODO: network control correctness

SC37, SC38, SC39, SC44, SC45 and SC46 are fixed, and the prediction replay
returns the live clocks. Their unit tests are in `lunco-core-session`,
`lunco-cosim` and `lunco-networking-core`. The production two-peer gate
(`scripts/net_smoke.sh`) covers the host capture of remote controls, two partial
writes of one tick, an endpoint deleted with queued input, a takeover without an
avatar `ControlLink`, a late packet of an earlier possession, and the replay
with `LUNCO_ROLLBACK=1`.

The [live session delivery](../../crates/lunco-networking/SYNC_ARCHITECTURE.md#live-session-delivery)
contract has unit tests in `lunco-time`, `lunco-networking-core` and
`lunco-networking-sync`. The same gate needs its two-peer cases: a dropped final
write that the client resends until acknowledged, a peer that joins a paused
host and receives every resting body, a client pause and rate change that both
peers follow, a host that ticks slower than its client, and an uncommittable
action on one vessel while another keeps driving.

- [ ] **A refused control frame is silent on the host.** A sequenced write the
  host's input queue refuses (an earlier possession, an already committed
  sequence, a full queue) records a rejected command result and nothing else:
  no log line, and no refusal notice to the client. Decide whether the host
  reports these, at a bounded rate.
