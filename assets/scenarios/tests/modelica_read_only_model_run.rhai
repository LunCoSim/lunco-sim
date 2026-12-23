// A bundled example opens as a read-only library document. Its run admits the
// example's own source root and compiles the class from it. A library file that
// no registered source root owns fails visibly at admission instead.
const CASES = [
    #{path: "lunco://models/BouncyBall.mo", title: "BouncyBall", class: "BouncyBall", runs: true},
    #{path: "lunco://models/tests/SourceTargetProbe.mo", title: "SourceTargetProbe",
      class: "SourceTargetProbe", runs: false},
];

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["ListOpenDocuments", "CompileStatus", "RunStatus", "GetExperimentResult"],
      required_inputs: []}
}
fn finish(state, failures) {
    state.done = true;
    for doc in state.docs { cmd("CloseDocument", #{doc_id: doc}); }
    report_verdict(failures, "MODELICA READ-ONLY MODEL RUN", "MODELICA_READ_ONLY_MODEL_RUN");
    state
}
fn on_start(me, ctx) {
    this = #{done: false, docs: [], doc: (), ticks: 0, phase: "open", index: 0, failures: []};
}
fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > 18000 { this = finish(this, ["read-only model run timed out at " + this.phase]); return; }
    let item = CASES[this.index];
    if this.phase == "open" {
        let opened = cmd("OpenFile", #{path: item.path});
        if opened == () || opened.ok != true { this = finish(this, ["OpenFile failed: " + opened.to_string()]); return; }
        this.phase = "find"; return;
    }
    if this.phase == "find" {
        for entry in query("ListOpenDocuments", #{}).open_documents {
            if entry.title == item.title { this.doc = entry.doc_id; this.writable = entry.origin.writable; }
        }
        if this.doc == () { return; }
        this.docs.push(this.doc);
        this.failures.push(t_true(this.writable == false, item.title + " opens read-only"));
        this.phase = "parse";
    }
    if this.phase == "parse" {
        let status = query("CompileStatus", #{doc_id: this.doc});
        if status == () || status.ast_parsed != true { return; }
        this.pending = cmd("RunExperiment", #{doc_id: this.doc, class: item.class,
            t_end: 1.0, n_intervals: 10, tolerance: 1.0e-6});
        this.phase = "admission"; return;
    }
    if this.phase == "admission" {
        let admitted = this.pending;
        if admitted != () && admitted.status == "pending" && admitted.id != () { admitted = command_result(admitted.id); }
        if admitted == () || admitted.status == "pending" { return; }
        if !item.runs {
            this.failures.push(t_true(admitted.ok != true && admitted.error != ()
                && admitted.error.contains("SourceTargetProbe"),
                "a library file without a registered source root is refused by name: " + admitted.to_string()));
            this = finish(this, this.failures); return;
        }
        if admitted.ok != true { this = finish(this, ["run admission failed: " + admitted.to_string()]); return; }
        this.run = admitted.data.experiment_id; this.phase = "complete";
    }
    if this.phase != "complete" { return; }
    let status = query("RunStatus", #{experiment_id: this.run});
    if status == () || status.state == "pending" || status.state == "queued" || status.state == "running" { return; }
    if status.state != "done" { this = finish(this, [item.title + " run failed: " + status.to_string()]); return; }
    let result = query("GetExperimentResult", #{experiment_id: this.run});
    this.failures.push(t_true(result != () && result.series != () && result.series.h != ()
        && result.series.h.len() == 11 && (result.series.h[0] - 10.0).abs() < 1.0e-9,
        "the bundled example runs from its source root and starts at its authored height"));
    this.index += 1; this.doc = (); this.phase = "open";
}
