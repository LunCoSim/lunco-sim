// Scene-graph assertion for the scenario-sync integration test
// (scripts/scenario_sync_test.sh). Run against the HOST serving the twin — NOT
// the client: the client's synced scene is asserted separately with
// the synchronous `ListEntities` API (scripts/api/entities_present.py).
//
// The prim paths to check come from `ASSERT_PRIMS`, injected by the harness as a
// prelude (`luncosim rhai --api <port> --stdout -e '<prelude>\n<file>'`). Each
// entity's Bevy `Name` is its full USD prim path, so `find(path) >= 0` proves the
// prim is present in this peer's scene graph. Verdict on the LAST line:
// `SYNC_OK` or `SYNC_FAIL missing: …`.

let missing = "";
for path in ASSERT_PRIMS {
    if find(path) < 0 {
        missing += path + " ";
    }
}

if missing == "" {
    print("SYNC_OK");
} else {
    print("SYNC_FAIL missing: " + missing);
}
