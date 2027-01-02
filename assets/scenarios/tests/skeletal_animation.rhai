// UsdSkel in a running scene.
//
// The elbow of `Arm` turns a quarter about +Y from time code 0 to 4. The stage
// has 2 time codes per second, so the turn ends at 2 s of mission time. `Hand`
// follows the forearm as a whole, and `Tip` is a child of it. `SetMissionEpoch`
// starts mission time again and the arm follows it.
//
// `Looped` repeats the same turn, half a second ahead. `PlaySkelAnimation` holds
// it at one moment and then fades it into `Up`, an animation that the scene does
// not bind. Then it plays the turn from a moment to come, and from one long past.
// A prim that is no animation is refused and changes nothing.
//
// Negative case: the animation of `Broken` gives no translation for its joint.
// Its hand stays where it is authored and the scene runs on. An edit that gives
// the translation makes the hand follow; an edit that takes it away again is
// reported and puts the hand back.
const TEST_KIND = "headless";
const TURN_S = 2.0;
const TURN = "/World/Looped/Bones/Bend";
// One fixed step for the sample to arrive, and one for the script to read it.
const LATE_S = 0.05;
const NEAR_M = 0.0001;
const TIMEOUT_S = 30.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [],
       entity_reads: ["Arm/Hand", "Arm/Hand/Tip", "Broken/Hand", "Looped/Hand"].map(|name| find_path("/World/" + name)),
       entity_writes: [find_path("/World/Looped")], query_reads: ["GetReadiness", "ListOpenDocuments"], required_inputs: [] }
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

// Where the hand of `Looped` is when its elbow has turned by `part` of a quarter.
fn looped(part) { let at = forearm(1.2, part); at[1] = 5.0; at }

fn play(params) {
    params.target = find_path("/World/Looped");
    cmd("PlaySkelAnimation", params)
}

fn check(ok, what) { this.checks.push(t_true(ok, what)); }

fn enter(phase) { this.phase = phase; this.since = clock_snapshot().fixed_elapsed_s; }

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "SKELETAL ANIMATION", "SKELETAL_ANIMATION");
}

fn on_start(me, ctx) {
    this.checks = []; this.rejected = ""; this.start = 0.0; this.early = false; this.doc = ();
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
        this.enter("looping");
        return;
    }
    if this.phase == "looping" {
        let part = ((mission + 0.5) / TURN_S) % 1.0;
        if part < 0.3 || part > 0.7 { return; }
        let off = vlen(vsub(place("Looped/Hand"), looped(part)));
        this.check(off < 1.2 * 1.6 * LATE_S / TURN_S + NEAR_M, "a loop goes on after its last key: " + off + " m off at " + mission + " s");
        let held = this.play(#{ rate: 0.0, at_secs: 1.0 });
        this.check(held.ok == true, "a figure is held at one moment: " + held);
        this.enter("held");
        return;
    }
    if this.phase == "held" {
        if waited < 0.3 { return; }
        this.check(is_at("Looped/Hand", looped(0.5)), "the held figure shows that moment: " + place("Looped/Hand"));
        let refused = this.play(#{ animation: "/World/Looped/Hand" });
        this.check(refused.ok == false && refused.error.contains("/World/Looped/Hand"), "a prim that is no animation is refused: " + refused);
        let chosen = this.play(#{ animation: "/World/Looped/Bones/Up", blend_secs: 1.0 });
        this.check(chosen.ok == true, "another animation is chosen: " + chosen);
        this.enter("fading");
        return;
    }
    if this.phase == "fading" {
        if waited < 0.5 { return; }
        let hand = place("Looped/Hand");
        this.check(!is_at("Looped/Hand", looped(0.5)) && hand[1] > 5.1 && hand[1] < 6.1, "half way the hand is between both poses: " + hand);
        this.enter("chosen");
        return;
    }
    if this.phase == "chosen" {
        if waited < 0.7 { return; }
        this.check(is_at("Looped/Hand", [1.0, 6.2, 0.0]), "the chosen animation plays: " + place("Looped/Hand"));
        this.start = mission + 0.4;
        let timed = this.play(#{ animation: TURN, start_secs: this.start });
        this.check(timed.ok == true, "an animation is chosen for a moment to come: " + timed);
        this.enter("timed");
        return;
    }
    if this.phase == "timed" {
        if mission < this.start - 0.1 { if waited > 0.15 && !is_at("Looped/Hand", [1.0, 6.2, 0.0]) { this.early = true; } return; }
        let part = (mission - this.start) / TURN_S;
        if part < 0.3 { return; }
        this.check(!this.early, "until that moment the figure goes on as before");
        let off = vlen(vsub(place("Looped/Hand"), looped(part)));
        this.check(off < 1.2 * 1.6 * LATE_S / TURN_S + NEAR_M, "the animation runs from its moment: " + off + " m off at " + mission + " s");
        let past = this.play(#{ animation: TURN, start_secs: mission - 9.0 });
        this.check(past.ok == true, "an animation that is long over is chosen: " + past);
        this.enter("over");
        return;
    }
    if this.phase == "over" {
        if waited < 0.2 { return; }
        this.check(is_at("Looped/Hand", looped(1.0)), "it shows its last key: " + place("Looped/Hand"));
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
