// An input default belongs to its own component, not to one with the same name.
import "lunco://scripting/tools/modelica_editor" as editor;

fn simulation_dependencies(me, params) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["CompileStatus", "SnapshotVariables", "RunStatus", "GetExperimentResult"], required_inputs: [] }
}
fn finish(state, failures) {
    if state.done { return state; }
    state.done = true;
    for doc in state.docs { editor::close_scratch(doc); }
    report_verdict(failures, "MODELICA SCOPED INPUT DEFAULTS", "MODELICA_SCOPED_INPUT_DEFAULTS");
    state
}
fn prepared(doc, class) {
    let s = query("CompileStatus", #{doc_id: doc});
    s != () && s.ast_parsed == true && s.candidates != () && s.candidates.contains(class)
}
fn defaults(snapshot, expected_a) {
    let failures = [];
    failures.push(t_true(snapshot.variables.wired_value == 9.0,
        "an instance modifier replaces the nested input default"));
    for pair in [["enabled", 9.0], ["a.enabled", expected_a], ["again.enabled", 1.0],
                 ["b.enabled", 0.0], ["d.enabled", 5.0], ["expression.value", 6.0]] {
        let actual = snapshot.inputs[pair[0]];
        failures.push(t_true(actual != () && (actual - pair[1]).abs() < 1.0e-10,
            pair[0] + " retains its declaration default: " + actual.to_string()));
    }
    failures.push(t_true(snapshot.inputs["gains[1]"] == 3.0 && snapshot.inputs["gains[2]"] == 4.0,
        "array defaults retain both initialized elements"));
    failures.push(t_true(snapshot.variables.x != () && snapshot.t > 0.0
        && (snapshot.variables.x - (29.0 + expected_a) * snapshot.t).abs() < 1.0e-8,
        "continuous state consumes class, array, internal, and expression defaults: " + snapshot.to_string()));
    failures
}
fn on_start(me, params) {
    this.done = false; this.ticks = 0; this.phase = "prepare"; this.docs = []; this.failures = [];
    let good = editor::new_scratch(`model ScopedProbe
function scale input Real x=2.0; output Real y; algorithm y:=x*3.0; end scale;
model On input Real enabled=1.0; output Real y; equation y=enabled; end On;
model Off input Real enabled=0.0; output Real y; equation y=enabled; end Off;
model Base input Real enabled=5.0; output Real y; equation y=enabled; end Base;
model Derived extends Base; end Derived;
model Expression parameter Real offset=3.0; input Real value=offset*2.0+scale()-6.0; output Real y; equation y=value; end Expression;
input Real enabled=9.0; input On a; input On again;
input Off b; input Derived d; input Expression expression;
input Real gains[2]={3.0,4.0}; On local; On wired(enabled=enabled);
output Real y; output Real wired_value; Real x(start=0.0, fixed=true);
equation y=enabled+a.y+again.y+b.y+d.y+expression.y+sum(gains)+local.y; der(x)=y; wired_value=wired.y;
end ScopedProbe;`, "Scoped defaults positive");
    let bad = editor::new_scratch("model InvalidDefault input Real enabled=missing; output Real y; equation y=enabled; end InvalidDefault;", "Scoped defaults invalid binding");
    let duplicate = editor::new_scratch("model DuplicateBinding model Part input Real u=1.0; output Real y; equation y=u; end Part; Part part; output Real y; equation part.u=2.0; y=part.y; end DuplicateBinding;", "Duplicate nested input equation");
    if good.ok != true || bad.ok != true || duplicate.ok != true { this = finish(this, ["scratch admission failed"]); return; }
    this.good = good.doc_id; this.bad = bad.doc_id; this.duplicate = duplicate.doc_id;
    this.docs = [this.good, this.bad, this.duplicate];
}
fn on_tick(me, params) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > 12000 { this = finish(this, ["scoped-defaults timed out at " + this.phase]); return; }
    if this.phase == "prepare" {
        if !prepared(this.good, "ScopedProbe") || !prepared(this.bad, "InvalidDefault") { return; }
        cmd("CompileModel", #{doc_id: this.good, class: "ScopedProbe", resume_after_compile: true});
        this.phase = "initial"; return;
    }
    if this.phase == "initial" {
        let status = query("CompileStatus", #{doc_id: this.good});
        if status.state == "error" { this = finish(this, ["positive compile failed: " + status.to_string()]); return; }
        let s = query("SnapshotVariables", #{doc_id: this.good});
        if s.compiled != true || s.t == () || s.t < 0.05 { return; }
        this.failures += defaults(s, 1.0);
        cmd("SetModelInput", #{doc_id: this.good, name: "a.enabled", value: 4.0, producer_id: 81271});
        this.before = s.t; this.before_x = s.variables.x; this.phase = "override"; return;
    }
    if this.phase == "override" {
        let s = query("SnapshotVariables", #{doc_id: this.good});
        if s.t <= this.before + 0.05 { return; }
        this.failures.push(t_true(s.inputs["a.enabled"] == 4.0 && s.inputs["again.enabled"] == 1.0
            && s.inputs["b.enabled"] == 0.0
            && (s.variables.x - this.before_x - 33.0 * (s.t - this.before)).abs() < 1.0e-8,
            "qualified override changes only the selected instance: " + s.to_string()));
        cmd("ResetActiveModel", #{doc_id: this.good}); this.phase = "reset"; return;
    }
    if this.phase == "reset" {
        let s = query("SnapshotVariables", #{doc_id: this.good});
        if s.variables.y == () || s.t < 0.05 { return; }
        this.failures += defaults(s, 4.0);
        this.failures.push(t_true(s.inputs["a.enabled"] == 4.0, "reset preserves the explicit input override"));
        cmd("CompileModel", #{doc_id: this.bad, class: "InvalidDefault"});
        this.phase = "negative"; return;
    }
    if this.phase == "negative" {
        let s = query("CompileStatus", #{doc_id: this.bad});
        if s.state != "error" { return; }
        this.failures.push(t_true(s.error_message != () && s.error_message.contains("missing"),
            "invalid default fails visibly without a fabricated value: " + s.to_string()));
        cmd("CompileModel", #{doc_id: this.duplicate, class: "DuplicateBinding"});
        this.phase = "duplicate"; return;
    }
    if this.phase == "duplicate" {
        let s = query("CompileStatus", #{doc_id: this.duplicate});
        if s.state != "error" { return; }
        this.failures.push(t_true(s.error_message != () && s.error_message.contains("unbalanced"),
            "a separate equation does not replace a nested default binding: " + s.to_string()));
        this.ack = cmd("RunExperiment", #{doc_id: this.good, class: "ScopedProbe", t_end: 0.1, n_intervals: 10});
        this.phase = "batch_ack"; return;
    }
    if this.phase == "batch_ack" {
        let ack = this.ack;
        if ack != () && ack.status == "pending" && ack.id != () { ack = command_result(ack.id); }
        if ack == () || ack.status == "pending" { return; }
        if ack.ok != true || ack.data == () || ack.data.experiment_id == () {
            this = finish(this, ["batch rejected: " + ack.to_string()]); return;
        }
        this.run = ack.data.experiment_id; this.phase = "batch"; return;
    }
    if this.phase == "batch" {
        let status = query("RunStatus", #{experiment_id: this.run});
        if status.state == "pending" || status.state == "queued" || status.state == "running" { return; }
        if status.state != "done" { this = finish(this, ["batch failed: " + status.to_string()]); return; }
        let r = query("GetExperimentResult", #{experiment_id: this.run, variables: ["x"]});
        let valid = r != () && r.series != () && r.series.x != () && r.series.x.len() > 1;
        if valid {
            for i in 0..r.series.x.len() {
                let x = r.series.x[i];
                valid = valid && x.is_finite() && (x - 30.0 * r.times[i]).abs() < 1.0e-8;
            }
        }
        this.failures.push(t_true(valid, "batch uses the same scoped initialization and survives negative compile"));
        this = finish(this, this.failures);
    }
}
