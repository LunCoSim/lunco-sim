# TODO: network control correctness

SC37, SC38, SC39, SC44, SC45 and SC46 are fixed, and the prediction replay
returns the live clocks. The
[live session delivery](../../crates/lunco-networking/SYNC_ARCHITECTURE.md#live-session-delivery)
contract has its two-peer cases. `scripts/net_smoke.sh` and
`scripts/api/test_network_session.py` list what each covers in their headers.

Still open:

- [ ] **A followed vehicle's joints are solved on the client.** The solver
  solves a joint between two kinematic bodies with both bodies' masses, so a
  followed rover's suspension links sit 23 to 37 mm from the host's and its
  wheels are placed from the authored chassis mount, not from the link that
  carries them. A takeover no longer reads those poses.
- [ ] **A takeover of a rolling vehicle starts one snapshot behind.** The
  vehicle is seated on the newest snapshot as sent; at 0.38 m/s that is 12 mm,
  which the reconcile then corrects.
- [ ] **The opt-in replay (`LUNCO_ROLLBACK=1`) diverges in a full scene.** A
  driven rover ended 0.36 m from the host's, and the client reported other
  rovers' wheels 0.4 m inside the ground during the replays.
