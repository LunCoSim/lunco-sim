// The spawn catalog states which entries are test fixtures (a `tests/` folder)
// so the Spawn palette can hide them, and names folders and files for people:
// a word with no vowel reads as an acronym (`gnc` -> "GNC").
//
// The catalog is served by the window World, so the scenario requests it and
// reads the answer on a later tick.
const TEST_KIND = "editor";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: [], required_inputs: [] }
}

fn catalog_entry(entries, entry_id) {
    for entry in entries {
        if entry.entry_id == entry_id { return entry; }
    }
    ()
}

fn finish(state, failures) {
    state.done = true;
    report_verdict(failures, "SPAWN CATALOG PRESENTATION", "SPAWN_CATALOG_PRESENTATION");
    state
}

fn on_start(me, ctx) {
    this = #{elapsed: 0.0, done: false, request: ()};
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed > 90.0 {
        this = finish(this, ["spawn catalog did not publish panel, landing_target and habitat_fsh"]);
        return;
    }
    if this.request == () {
        this.request = request_query("ListSpawnCatalog", #{});
        return;
    }
    let answer = query_answer(this.request);
    if answer.status == "pending" { return; }
    this.request = ();
    if answer.data == () || answer.data.entries == () { return; }
    let entries = answer.data.entries;
    let fixture = catalog_entry(entries, "panel");
    let target = catalog_entry(entries, "landing_target");
    let fsh = catalog_entry(entries, "habitat_fsh");
    // The scan publishes in batches; ask again until all three have landed.
    if fixture == () || target == () || fsh == () { return; }
    let failures = [];
    failures.push(t_true(fixture.is_test == true, "tests/ fixture is marked is_test"));
    failures.push(t_true(target.is_test == false, "component is not marked is_test"));
    failures.push(t_true(fsh.is_test == false, "structure is not marked is_test"));
    failures.push(t_true(target.category == "GNC", "gnc folder reads GNC, got " + target.category));
    failures.push(t_true(fsh.name == "Habitat FSH", "habitat_fsh reads Habitat FSH, got " + fsh.name));
    failures.push(t_true(target.name == "Landing Target", "landing_target reads Landing Target, got " + target.name));
    this = finish(this, failures);
}
