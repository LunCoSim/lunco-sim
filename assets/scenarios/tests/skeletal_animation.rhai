// UsdSkel in a running scene.
//
// The elbow of `Arm` turns a quarter about +Y from time code 0 to 4. The stage
// has 2 time codes per second, so the turn ends at 2 s of mission time. `Hand`
// follows the forearm as a whole, and `Tip` is a child of it. `SetMissionEpoch`
// starts mission time again and the arm follows it.
//
// Negative case: the animation of `Broken` gives no translation for its joint.
// Its hand stays where it is authored and the scene runs on. An edit that gives
// the translation makes the hand follow; an edit that takes it away again is
// reported and puts the hand back.
const TEST_KIND = "headless";
const TURN_S = 2.0;
// One fixed step for the sample to arrive, and one for the script to read it.
const LATE_S = 0.05;
const NEAR_M = 0.0001;
const TIMEOUT_S = 30.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [],
       entity_reads: ["Arm/Hand", "Arm/Hand/Tip", "Broken/Hand"].map(|name| find_path("/World/" + name)),
       entity_writes: [], query_reads: ["GetReadiness", "ListOpenDocuments"], required_inputs: [] }
}

fn place(name) {
    let id = find_path("/World/" + name);
    if id < 0 { throw "/World/" + name + " is not in the scene"; }
    world_pos(id)
}

fn is_at(name, where) { vlen(vsub(place(name), where)) < NEAR_M }

// Where a point of the forearm is when the elbow has turned by `part` of a quarter.
fn forearm(along, part) {
    let a = part * 3.141592653589793 / 2.0;
    [1.0 + along * a.cos(), 1.0, -along * a.sin()]
}

fn check(ok, what) { this.checks.push(t_true(ok, what)); }

fn enter(phase) { this.phase = phase; this.since = clock_snapshot().fixed_elapsed_s; }

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "SKELETAL ANIMATION", "SKELETAL_ANIMATION");
}

fn on_start(me, ctx) {
    this.checks = []; this.rejected = ""; this.doc = ();
    subscribe("usd-skel-rejected");
    this.enter("turning");
}

fn on_event(me, evt, ctx) {
    if evt.name == "usd-skel-rejected" { this.rejected = evt.value.to_string(); }
}

// Give the animation of `Broken` these translations.
fn translate(value) {
    for document in query("ListOpenDocuments").open_documents {
        if document.kind == "usd" && document.active { this.doc = document.doc_id; }
    }
    let done = cmd("ApplyUsdOp", #{ doc_id: this.doc, op: #{ SetAttribute: #{
        edit_target: "@runtime@", path: "/World/Broken/Bones/Bend", name: "translations",
        type_name: "float3[]", value: value } } });
    this.check(done.ok == true || done.status == "pending", "the translations are edited: " + done);
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let clock = clock_snapshot();
    let mission = clock.presentation_sim_s;
    let waited = clock.fixed_elapsed_s - this.since;
    if waited > TIMEOUT_S { this.check(false, "timed out in phase " + this.phase); this.finish(); return; }
    if this.phase == "turning" {
        if mission < 1.0 || mission > 1.5 { return; }
        // The sample is at most `LATE_S` behind the clock the script reads.
        let hand = place("Arm/Hand");
        let now = vlen(vsub(hand, forearm(1.2, mission / TURN_S)));
        this.check(now < 1.2 * 1.6 * LATE_S / TURN_S + NEAR_M, "half way the hand is on its arc: " + hand + " at " + mission + " s");
        let reach = vlen(vsub(hand, [1.0, 1.0, 0.0]));
        this.check(abs(reach - 1.2) < NEAR_M, "the hand keeps its distance from the elbow: " + reach);
        this.enter("turned");
        return;
    }
    if this.phase == "turned" {
        if mission < TURN_S + 0.5 { return; }
        this.check(is_at("Arm/Hand", forearm(1.2, 1.0)), "after the last key the hand stays: " + place("Arm/Hand"));
        this.check(is_at("Arm/Hand/Tip", forearm(1.45, 1.0)), "a child of the hand follows it: " + place("Arm/Hand/Tip"));
        this.check(is_at("Broken/Hand", [1.5, 3.0, 0.0]), "a part with a wrong animation stays at rest: " + place("Broken/Hand"));
        this.check(query("GetReadiness").faulted == false, "a wrong animation does not stop the scene");
        let set = cmd("SetMissionEpoch", #{ epoch_jd: 2451546.0 });
        this.check(set.ok == true, "the script sets the mission epoch: " + set);
        this.enter("again");
        return;
    }
    if this.phase == "mended" {
        if !is_at("Broken/Hand", [1.0, 3.0, 1.0]) { return; }
        this.check(this.rejected == "", "a mended animation moves its hand and is not reported: " + this.rejected);
        this.translate("[]");
        this.enter("broken again");
        return;
    }
    if this.phase == "broken again" {
        if this.rejected == "" || !is_at("Broken/Hand", [1.5, 3.0, 0.0]) { return; }
        this.check(this.rejected.contains("/World/Broken/Bones/Bend"), "the report names the animation: " + this.rejected);
        this.finish();
        return;
    }
    if mission >= TURN_S || waited < 0.3 { return; }
    this.check(!is_at("Arm/Hand", forearm(1.2, 1.0)) && mission < 1.0,
        "the arm starts again with mission time: " + place("Arm/Hand") + " at " + mission + " s");
    this.rejected = "";
    this.translate("[(1, 0, 0)]");
    this.enter("mended");
}
