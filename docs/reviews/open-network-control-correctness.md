# TODO: network control correctness

SC37, SC38, SC39, SC44, SC45 and SC46 are fixed, and the prediction replay
returns the live clocks. The
[live session delivery](../../crates/lunco-networking/SYNC_ARCHITECTURE.md#live-session-delivery)
contract has its two-peer cases. `scripts/net_smoke.sh` and
`scripts/api/test_network_session.py` list what each covers in their headers.

Still open, each seen in `scripts/api/test_network_session.py`:

- [ ] **A rover the client drives is up to 30 mm from the host's at the moment
  it stops.** The client predicts it and the host simulates it; the two agree
  within 0.3 mm once the rover is parked. Find what the prediction does not
  replay during braking.
- [ ] **The client's copy of a rover it drives runs about 18 mm ahead of the
  host's at speed.** Decide whether the reconcile should close it while under
  way.
- [ ] **The timing of the session is fixed in code.** `NetworkConfig`
  (`control_silence_secs`, `control_resend_secs`, `snapshot_refresh_secs`) has
  no entry in the settings file, so a host on a slow link cannot widen them.
