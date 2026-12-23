// A dataset participant that asks for a channel its file does not have must
// report that and publish nothing, while a sound one beside it keeps running.
fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path("/World/Weather"), find_path("/World/Sound"), find_path("/World/Undated")],
       entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) { this.ticks = 0; this.done = false; }

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks < 120 { return; }
    this.done = true;
    report_verdict([
        t_true(get(find_path("/World/Sound"), "level") != (), "a sound dataset publishes"),
        t_true(get(find_path("/World/Weather"), "depth") == () && get(find_path("/World/Weather"), "valid") == (),
            "a dataset without the requested channel publishes nothing"),
        t_true(get(find_path("/World/Undated"), "level") == (), "a live dataset without a maximum age is refused"),
    ], "DATASET PARTICIPANT UNBOUND", "DATASET_PARTICIPANT_UNBOUND");
}
