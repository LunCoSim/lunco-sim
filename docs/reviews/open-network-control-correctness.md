# TODO: network control correctness

SC37, SC38, SC39, SC44, SC45 and SC46 are fixed, and the prediction replay
returns the live clocks. The
[live session delivery](../../crates/lunco-networking/SYNC_ARCHITECTURE.md#live-session-delivery)
contract has its two-peer cases. `scripts/net_smoke.sh` and
`scripts/api/test_network_session.py` list what each covers in their headers.

Still open:

- [ ] **A rover taken over from its proxy accelerates behind the host's.** In
  its first ten steps the client's rover falls about 20 mm/s behind the host's
  for the same input, and keeps that difference while it accelerates. The
  reconcile corrects what gathers. Find the difference in the first steps:
  the chassis is seeded from the newest snapshot, its links follow one tick
  later from their proxy poses.
- [ ] **A correction at rest does not hold.** With the host's rover still, the
  client's is corrected to the edge of the 3 mm tolerance again and again until
  it returns to following the host, four seconds after the stop. Find what
  moves it back.
- [ ] **The opt-in replay (`LUNCO_ROLLBACK=1`) diverges in a full scene.** A
  driven rover ended 0.36 m from the host's, and the client reported other
  rovers' wheels 0.4 m inside the ground during the replays.
- [ ] **The timing of the session is fixed in code.** `NetworkConfig`
  (`control_silence_secs`, `control_resend_secs`, `snapshot_refresh_secs`) has
  no entry in the settings file, so a host on a slow link cannot widen them.
