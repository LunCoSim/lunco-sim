// Policy-separation acceptance: structural validation reports the missing
// requirement subject, while policy-neutral analysis still exposes the
// source-backed requirement facts to independent Rhai policies.

import "lunco://scripting/tools/asset_preflight" as preflight;

const TEST_KIND = "headless";
// The query prepares off the simulation thread. A headless run is not paced to
// real time and its `clock_snapshot()` counts simulated time only, so the wait is
// bounded with `timestamp()`.
const PREFLIGHT_WALL_S = 60.0;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["AnalyzeSysml", "ValidateSysml"], required_inputs: []}
}
fn on_start(me, ctx) {
    this.done = false; this.started = timestamp(); this.preflight = preflight::requests();
    this.warm_index = 0;
    this.warm_requests = [
        #{query_name: "ValidateSysml", params: #{path: "lunco://scripting/tests/fixtures/sysml_policy_isolation.sysml"}},
        #{query_name: "AnalyzeSysml", params: #{path: "lunco://scripting/tests/fixtures/sysml_policy_isolation.sysml", tables: ["requirements"]}}
    ];
}
fn on_tick(me, ctx) {
    if this.done { return; }
    if this.preflight.error != () || this.started.elapsed > PREFLIGHT_WALL_S {
        this.done = true;
        report_verdict([if this.preflight.error != () { this.preflight.error } else { "SysML file query preparation timed out" }], "SYSML POLICY ISOLATION", "SYSML_POLICY_ISOLATION");
        return;
    }
    if this.warm_index < this.warm_requests.len() {
        let request = this.warm_requests[this.warm_index];
        let prepared = preflight::read(request.query_name, request.params, this.preflight);
        this.preflight = prepared.state;
        if prepared.ready { this.warm_index += 1; }
        return;
    }
    let path = "lunco://scripting/tests/fixtures/sysml_policy_isolation.sysml";
    let checks = [];

    let prepared_validation = preflight::read("ValidateSysml", #{path: path}, this.preflight);
    this.preflight = prepared_validation.state;
    if !prepared_validation.ready { return; }
    let validation = prepared_validation.report;
    checks.push(t_true(validation != () && validation.ok == false,
        "source validation applies the structural SysML quality policy"));

    let prepared_analysis = preflight::read("AnalyzeSysml", #{path: path, tables: ["requirements"]}, this.preflight);
    this.preflight = prepared_analysis.state;
    if !prepared_analysis.ready { return; }
    let analysis = prepared_analysis.report;
    checks.push(t_true(analysis != () && analysis.ok == true
        && analysis.analysis.requirements.len() == 5,
        "typed source analysis remains available independently of structural lint findings"));

    let usage_found = false;
    for requirement in analysis.analysis.requirements {
        if requirement.element.kind == "RequirementUsage"
            && requirement.element.qualified_name == "PolicyIsolation::massBudget" {
            usage_found = true;
        }
    }
    checks.push(t_true(usage_found,
        "the independent analysis policy receives the source-backed requirement usage"));
    let missing_source = #{};
    for item in validation.findings {
        if item.rule == "sysml-requirement-usage-missing-source" {
            missing_source[item.subject.split(" @ ")[0]] = true;
        }
    }
    checks.push(t_true(!missing_source.contains("PolicyIsolation::sourcedBudget"),
        "a requirement linked to a source with a populated locator has provenance"));
    checks.push(t_true(missing_source.contains("PolicyIsolation::emptySourceBudget"),
        "a linked source with an empty locator remains a missing-source diagnostic"));
    checks.push(t_true(missing_source.contains("PolicyIsolation::unlinkedBudget"),
        "another requirement's populated locator cannot satisfy an unlinked evidence record"));
    this.done = true;
    report_verdict(checks, "SYSML POLICY ISOLATION", "SYSML_POLICY_ISOLATION");
}
fn on_stop(me, ctx) {
    if !this.done { this.done = true; report_verdict(["SysML file query scenario stopped before validation"], "SYSML POLICY ISOLATION", "SYSML_POLICY_ISOLATION"); }
}
