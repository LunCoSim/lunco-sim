// A model that uses its library only through dotted function calls loads that
// library. The scene runs one, the ADC sketch of the soil probe, whose only
// reference to LunCo is a call to `LunCo.Process.whole`. A call to a function
// the library does not have ends in a compile error and leaves the scene running.
import "lunco://scripting/tools/modelica_editor" as editor;

const TEST_KIND = "headless";
const SKETCH = "/World/Sketch";
// 2.5 V of a 5 V reference on a 10-bit converter.
const EXPECTED_COUNTS = 512.0;
// Longest real time one compiler step may stay without a change, first library load included.
const STALL_S = 120.0;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["CosimStatus", "CompileStatus", "GetDocumentSource", "RunStatus"],
      required_inputs: []}
}

fn ack(value) {
    if value != () && value.status == "pending" && value.id != () { return command_result(value.id); }
    value
}

fn finish(state, checks) {
    state.done = true;
    if state.doc != () { editor::close_scratch(state.doc); }
    report_verdict(checks, "MODELICA FUNCTION-ONLY DEPENDENCY", "MODELICA_FUNCTION_ONLY_DEPENDENCY");
    state
}

fn sketch() {
    let status = query("CosimStatus");
    if status == () || status.entities == () { return (); }
    for row in status.entities { if row.name == SKETCH { return row; } }
    ()
}

/// Whether the awaited step stopped moving, which ends the test.
fn stalled(state) {
    this.wait = t_progress(this.wait, #{phase: this.phase, state: state});
    if this.wait.stalled_s <= STALL_S { return false; }
    this.checks.push("stopped at " + this.wait.state);
    true
}

fn on_start(me, ctx) {
    this = #{done: false, phase: "step", wait: (), doc: (), checks: []};
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.phase == "step" {
        let row = sketch();
        if row == () || row.status != "Running" || row.outputs.frames_sent == ()
            || row.outputs.frames_sent < 2.0 {
            let seen = if row == () { () } else { #{status: row.status, frames: row.outputs.frames_sent} };
            if this.stalled(seen) { this = finish(this, this.checks); }
            return;
        }
        this.checks.push(t_true(row.outputs.frame_counts == EXPECTED_COUNTS,
            "the library function gives the ADC count, got " + row.outputs.frame_counts));
        let opened = editor::new_scratch(`model UnknownFunction
  Real y;
equation
  y = LunCo.Process.notInLibrary(time);
end UnknownFunction;`, "Unknown library function");
        if opened.ok != true {
            this.checks.push("the scratch model was not created: " + opened);
            this = finish(this, this.checks); return;
        }
        this.doc = opened.doc_id;
        this.phase = "parse"; return;
    }

    if this.phase == "parse" {
        let status = query("CompileStatus", #{doc_id: this.doc});
        if status == () || status.ast_parsed != true {
            if this.stalled("parsing") { this = finish(this, this.checks); }
            return;
        }
        this.pending = cmd("RunModelicaSolve", #{doc_id: this.doc, class: "UnknownFunction",
            source_generation: query("GetDocumentSource", #{doc_id: this.doc}).generation,
            t_start: 0.0, t_end: 1.0, dt: 0.5, label: "Unknown library function"});
        this.phase = "admission"; return;
    }

    if this.phase == "admission" {
        let admitted = ack(this.pending);
        if admitted == () || admitted.status == "pending" {
            if this.stalled("pending") { this = finish(this, this.checks); }
            return;
        }
        if admitted.ok != true {
            this.checks.push("the run was not admitted: " + admitted);
            this = finish(this, this.checks); return;
        }
        this.run = admitted.data.experiment_id;
        this.phase = "reject"; return;
    }

    if this.phase == "reject" {
        let status = query("RunStatus", #{experiment_id: this.run});
        if status == () || status.state == "pending" || status.state == "queued"
            || status.state == "running" {
            if this.stalled(if status == () { () } else { status.state }) {
                this = finish(this, this.checks);
            }
            return;
        }
        this.checks.push(t_true(status.state == "failed" && status.has_result == false
            && status.error != () && status.error.contains("notInLibrary"),
            "a call to an unknown library function is a compile error that names it, got " + status));
        let row = sketch();
        if row == () {
            this.checks.push("the running model disappeared after the compile error");
            this = finish(this, this.checks); return;
        }
        this.frames = row.outputs.frames_sent;
        this.phase = "continue"; return;
    }

    let row = sketch();
    if row == () || row.outputs.frames_sent <= this.frames {
        if this.stalled("no new frame") { this = finish(this, this.checks); }
        return;
    }
    this.checks.push(t_true(row.status == "Running" && row.outputs.frame_counts == EXPECTED_COUNTS,
        "the scene keeps stepping after the compile error"));
    this = finish(this, this.checks);
}
