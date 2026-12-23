// @timing presentation
// A Twin whose globe limit cannot hold the detail its view asks for, as one
// windowed editor scene test.
//
// The Twin around this scene allows 1 MiB of globe tiles, and its view is low
// over the Earth. The window must apply that limit, settle on a coarser globe
// that still covers the whole body, finish loading, and say once in Recent
// Events that detail is reduced and which setting raises it. Without the limit
// in the window there is no notice; without the coarser globe the scene never
// becomes ready.
const TEST_KIND = "editor";
// Waits are counted in Recent Events answers, one per window frame.
const MAX_ANSWERS = 1200;
const SETTLED_ANSWERS = 60;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ReadRecentEvents"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.answers = 0;
    this.settled = 0;
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let recent = this.window_query("recent", "ReadRecentEvents", #{ source: "scene-visuals" });
    if recent == () { return; }
    if recent.ok == false { throw "ReadRecentEvents failed: " + recent.to_string(); }
    this.answers += 1;
    let readiness = query("GetReadiness");
    if readiness.ready == true { this.settled += 1; } else { this.settled = 0; }
    if this.settled < SETTLED_ANSWERS && this.answers < MAX_ANSWERS { return; }
    this.done = true;
    let notices = recent.events.filter(|event| event.message.contains("Globe detail is reduced"));
    report_verdict([
        t_true(this.settled >= SETTLED_ANSWERS, "the scene becomes ready and stays ready: " + readiness),
        t_true(notices.len() == 1 && notices[0].level == "warn",
            "the reduced detail is reported once: " + recent.events),
        t_true(notices.len() == 1 && notices[0].message.contains("fit 1 MiB")
            && notices[0].message.contains("celestial.globe_lod.max_resident_mesh_bytes"),
            "the notice names the Twin's own limit and its setting: " + notices),
    ], "GLOBE MEMORY LIMIT", "GLOBE_MEMORY_LIMIT");
}
