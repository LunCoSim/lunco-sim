// The two USD ways to author the stages of a scene, in a running scene.
//
// Timed visibility: `Survey` is shown until time code 4 and `Base` from it on.
// The stage has 2 time codes per second, so the change falls at 2 s of mission
// time. `SetMissionEpoch` starts mission time again and both prims follow it.
// `ControlAnimation` moves the animation preview, which neither is bound to.
//
// Variant: `Plan` holds a tent in variant `one` and a dome in variant `two`.
// Selecting `two` replaces the geometry in the scene.
//
// Negative case: `Still` has no samples and stands outside the variant. It keeps
// its visibility and its identity throughout.
const TEST_KIND = "headless";
const CHANGE_S = 2.0;
// One fixed step for the sample to arrive, and one for the script to read it.
const LATE_S = 0.05;
const TIMEOUT_S = 30.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [],
       entity_reads: ["Survey", "Survey/Mast", "Base", "Base/Dome", "Still", "Plan"].map(|name| find_path("/World/" + name)),
       entity_writes: [], query_reads: ["ListOpenDocuments"], required_inputs: [] }
}

fn shown(name) {
    let id = find_path("/World/" + name);
    if id < 0 { throw "/World/" + name + " is not in the scene"; }
    !get(id, "Visibility").to_string().contains("Hidden")
}

// Which stage the timed prims show, read on the geometry below them:
// "survey", "base", or what is wrong.
fn stage() {
    let survey = shown("Survey/Mast");
    let base = shown("Base/Dome");
    if survey && !base { "survey" } else if base && !survey { "base" } else { "survey " + survey + ", base " + base }
}

fn exists(name) { find_path("/World/" + name) >= 0 }

fn check(ok, what) { this.checks.push(t_true(ok, what)); }

fn enter(phase) { this.phase = phase; this.since = clock_snapshot().fixed_elapsed_s; }

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "TIMED VISIBILITY AND VARIANT", "TIMED_VISIBILITY_AND_VARIANT");
}

fn on_start(me, ctx) {
    this.checks = [];
    this.still = find_path("/World/Still");
    this.enter("first survey");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let clock = clock_snapshot();
    let mission = clock.presentation_sim_s;
    let waited = clock.fixed_elapsed_s - this.since;
    if waited > TIMEOUT_S { this.check(false, "timed out in phase " + this.phase); this.finish(); return; }
    if this.phase == "first survey" {
        if mission < 1.0 { return; }
        this.check(stage() == "survey", "before the later sample the first stage shows: " + stage());
        this.check(shown("Still"), "a prim without samples shows from the start");
        this.enter("first base");
        return;
    }
    if this.phase == "first base" {
        if stage() != "base" { return; }
        this.check(mission >= CHANGE_S && mission <= CHANGE_S + LATE_S,
            "the later sample applies at its time code: mission time " + mission + " s");
        this.check(shown("Still"), "a prim without samples keeps its visibility over the change");
        let sought = cmd("ControlAnimation", #{ seek_secs: 0.0 });
        this.check(sought.ok == true, "the animation preview moves: " + sought);
        this.enter("preview moved");
        return;
    }
    if this.phase == "preview moved" {
        if waited < 0.5 { return; }
        this.check(stage() == "base", "a prim without a binding does not follow the animation preview: " + stage());
        let set = cmd("SetMissionEpoch", #{ epoch_jd: 2451546.0 });
        this.check(set.ok == true, "the script sets the mission epoch: " + set);
        this.enter("second survey");
        return;
    }
    if this.phase == "second survey" {
        if waited < 0.5 { return; }
        this.check(mission < CHANGE_S && stage() == "survey",
            "timed visibility follows the time the script set: " + stage() + " at " + mission + " s");
        this.enter("second base");
        return;
    }
    if this.phase == "second base" {
        if stage() != "base" { return; }
        this.check(mission >= CHANGE_S && mission <= CHANGE_S + LATE_S,
            "the later sample applies again after it: mission time " + mission + " s");
        this.check(exists("Plan/Tent") && !exists("Plan/Dome"), "only the selected variant is in the scene");
        this.doc = ();
        for document in query("ListOpenDocuments").open_documents {
            if document.kind == "usd" && document.active { this.doc = document.doc_id; }
        }
        this.request = assembly_edit::variant(this.doc, "@view@", "/World/Plan", "phase", "two", ());
        this.enter("variant");
        return;
    }
    let result = if this.request.status == "pending" { command_result(this.request.id) } else { this.request };
    if result.status == "pending" { return; }
    if result.ok != true { this.check(false, "the variant selection was refused: " + result); this.finish(); return; }
    if !exists("Plan/Dome") || exists("Plan/Tent") { return; }
    this.check(true, "the geometry of the new variant replaces that of the old one");
    // The projection can spawn a prim again under the identity of its path, and
    // read access belongs to the live entity.
    track_entity_read(this.still);
    this.check(this.still == find_path("/World/Still") && shown("Still"),
        "a prim outside the variant keeps its identity and its visibility");
    this.finish();
}
