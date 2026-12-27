# TODO: network control correctness

SC37, SC38, SC39, SC44, SC45 and SC46 are fixed, and the prediction replay
returns the live clocks. The
[live session delivery](../../crates/lunco-networking/SYNC_ARCHITECTURE.md#live-session-delivery)
contract has its two-peer cases. `scripts/net_smoke.sh` and
`scripts/api/test_network_session.py` list what each covers in their headers.

Still open:

- [ ] **A rover taken over from its proxy accelerates behind the host's.** The
  client's rover runs 7 to 11 ms of travel behind the host's while it
  accelerates, about 1 % of its speed, and the reconcile corrects what gathers.
  In its first step as a dynamic body it gains 27 mm/s, the lunar gravity of
  one step: a body that was kinematic has no contacts yet. Find whether the
  rover can be taken over with its contacts in place.
- [ ] **A correction at rest does not hold.** With the host's rover still, the
  client's is corrected to the edge of the 3 mm tolerance again and again until
  it returns to following the host, four seconds after the stop. Find what
  moves it back.
- [ ] **The opt-in replay (`LUNCO_ROLLBACK=1`) diverges in a full scene.** A
  driven rover ended 0.36 m from the host's, and the client reported other
  rovers' wheels 0.4 m inside the ground during the replays.
