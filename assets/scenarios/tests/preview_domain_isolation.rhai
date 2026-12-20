// TEST-ONLY: preview ownership must not admit runtime Modelica networks.
// The live electrical baseline uses an explicit normal-incidence solar stimulus.
const TEST_KIND = "editor";
const ROOT = "/PreviewDomainIsolation";
const DORMANT = "/DormantPreviewNetwork";
const LIVE_PREVIEW = 15501;
const FORK_PREVIEW = 15502;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [find_path(ROOT + "/Network")], entity_reads: [], entity_writes: [],
       query_reads: ["ListOpenDocuments", "InspectUsdDocument", "InspectUsdViewport", "ReadExposures"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = 0; this.beats = 0; this.observed = 0.0; this.observed_from = 0; this.observed_from = 0;
    this.done = false; this.doc = (); this.fork = ();
    this.ids = []; this.checks = []; this.leaked = false; this.rejection_id = ();
}
fn ready(viewport, preview, doc) {
    for p in viewport.previews {
        if p.preview.to_string() == preview.to_string()
            && p.doc_id == doc && p.projection_ready {
            let document = assembly_edit::describe(doc);
            return document != () && document.ok != false
                && p.projected_generation == document.generation;
        }
    }
    false
}
fn preview_has_solver() {
    for d in query("ListOpenDocuments").open_documents {
        if d.kind == "modelica" && d.title.contains("DormantPreviewNetwork") { return true; }
    }
    let entity = find_path(DORMANT + "/Network");
    entity >= 0
}
// The gate runs physics at 64x, so the bound counts window answers, not
// simulation time.
fn overdue(limit) {
    if this.window_query("beat", "ReadExposures", #{ surface: "engine-health" }) != () {
        this.beats += 1;
    }
    this.beats > limit
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.overdue(1800) {
        this.checks.push(t_true(false, "preview isolation timeout phase " + this.phase));
        this.done = true;
        report_verdict(this.checks, "PREVIEW DOMAIN ISOLATION", "PREVIEW_DOMAIN_ISOLATION");
        return;
    }
    let viewport = this.window_query("viewport", "InspectUsdViewport", #{});
    if viewport == () { return; }
    if viewport.ok == false { throw "InspectUsdViewport failed: " + viewport.error; }
    if this.phase == 0 {
        let live = find_path(ROOT + "/Network");
        if live < 0 || get(live, "voltage") == () { return; }
        this.live = live;
        this.checks.push(t_true(get(live, "voltage") > 20.0, "live electrical network solves"));
        for d in query("ListOpenDocuments").open_documents {
            this.ids.push(d.doc_id);
            if d.kind == "usd" {
                let prim = assembly_edit::inspect(d.doc_id, ROOT).prim;
                if prim != () && prim.exists { this.doc = d.doc_id; }
            }
        }
        if this.doc == () { return; }
        assembly_ui::open_session(LIVE_PREVIEW, this.doc, "@root@");
        assembly_edit::fork_document(this.doc, "Dormant network preview");
        this.phase = 1;
        return;
    }
    if this.phase == 1 {
        if !ready(viewport, LIVE_PREVIEW, this.doc) { return; }
        for d in query("ListOpenDocuments").open_documents {
            if d.kind == "usd" && !this.ids.contains(d.doc_id) { this.fork = d.doc_id; }
        }
        if this.fork == () { return; }
        let g = assembly_edit::describe(this.fork).generation;
        let ack = assembly_edit::batch(this.fork, "Distinct preview-only network",
            [#{ MovePrim: #{ edit_target: "@root@", from_path: ROOT, to_path: DORMANT } },
             #{ SetDefaultPrim: #{ edit_target: "@root@", default_prim: DORMANT } }], g);
        if ack.ok == false { this.beats = 1000000; return; }
        assembly_ui::open_session(FORK_PREVIEW, this.fork, "@root@");
        this.phase = 2;
        return;
    }
    if this.phase == 3 && this.rejection_id != () {
        let result = command_result(this.rejection_id);
        if result.status == "pending" { return; }
        this.checks.push(t_true(result.status == "failed" || result.status == "rejected",
            "a connection to a missing source must be rejected before authoring"));
        this.checks.push(t_true(result.error != () && (result.error.contains("missing prim")
            || result.error.contains("source")),
            "the rejected connection must expose its source failure"));
        this.rejection_id = ();
        this.observed = 0.0; this.observed_from = this.beats; this.leaked = false;
        return;
    }
    if this.phase == 2 || this.phase == 3 {
        if !ready(viewport, FORK_PREVIEW, this.fork) { return; }
        this.leaked = this.leaked || preview_has_solver();
        this.observed += dt();
        if this.observed < 3.0 || this.beats - this.observed_from < 60 { return; }
        this.checks.push(t_true(!this.leaked, "preview phase " + this.phase + " has no generated solver or output"));
        this.checks.push(t_true(get(this.live, "voltage") != () && get(this.live, "voltage") > 20.0,
            "preview edits preserve the live solver"));
        if this.phase == 2 {
            let g = assembly_edit::describe(this.fork).generation;
            let ack = assembly_edit::batch(this.fork, "Invalid preview connection remains inert",
                [#{ SetConnection: #{ edit_target: "@root@", path: DORMANT + "/Network/Panel",
                    name: "inputs:target_mount_x", type_name: "double", sources: ["/Absent.outputs:sun_direction_x"] } }], g);
            if ack == () || ack.id == () {
                this.checks.push(t_true(false, "invalid preview connection did not produce a deferred result id"));
                this.done = true;
                report_verdict(this.checks, "PREVIEW DOMAIN ISOLATION", "PREVIEW_DOMAIN_ISOLATION");
                return;
            }
            if ack.status == "failed" || ack.status == "rejected" {
                this.checks.push(t_true(ack.ok == false,
                    "a connection to a missing source must be rejected before authoring"));
                this.checks.push(t_true(ack.error != () && (ack.error.contains("missing prim")
                    || ack.error.contains("source")),
                    "the rejected connection must expose its source failure"));
                this.rejection_id = ();
            } else {
                this.rejection_id = ack.id;
            }
            this.observed = 0.0; this.observed_from = this.beats; this.leaked = false; this.phase = 3;
            return;
        }
        let inspected = assembly_edit::inspect(this.fork, DORMANT + "/Network/Panel");
        this.checks.push(t_true(inspected.prim.exists, "invalid preview remains inspectable"));
        assembly_edit::preview_close(FORK_PREVIEW);
        assembly_edit::close_document(this.fork);
        assembly_edit::preview_close(LIVE_PREVIEW);
        this.done = true;
        report_verdict(this.checks, "PREVIEW DOMAIN ISOLATION", "PREVIEW_DOMAIN_ISOLATION");
    }
}
