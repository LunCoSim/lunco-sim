// `ValidateTwin` runs the `lint.runtime_ui` manifest rules over the Twin this
// test runs in. `clean-readout` declares every property it binds and shows;
// `broken-readout` names a stylesheet that is not in the Twin, binds
// `altitude` without declaring it and shows `{heading}` without
// declaring it, and has a condition that cannot be read.

const PATH = "twin://runtime_ui_manifest_lint";
const TIMEOUT_TICKS = 600;
const MANIFEST = "ui/runtime_surfaces.json";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ValidateTwin"], required_inputs: [] }
}

fn finding(report, rule, subject) {
    for f in report.findings {
        if f.rule == rule && f.subject == subject { return f; }
    }
    ()
}

fn checks(report) {
    let ui = report.findings.filter(|f| f.rule.starts_with("ui-"));
    let missing = finding(report, "ui-file-missing", "broken-readout");
    let binding = finding(report, "ui-binding-undeclared", "broken-readout/altitude");
    let property = finding(report, "ui-property-undeclared", "broken-readout/heading");
    let condition = finding(report, "ui-condition-invalid", "broken-readout/heading is known");
    [
        t_true(missing != () && missing.severity == "error"
            && missing.message.contains(MANIFEST) && missing.message.contains("ui/missing.css"),
            "a missing stylesheet is an error naming the manifest and file: " + missing),
        t_true(binding != () && binding.severity == "warning" && binding.message.contains(MANIFEST),
            "a binding to an undeclared property is reported: " + binding),
        t_true(property != () && property.severity == "warning",
            "an interpolated property nothing declares is reported: " + property),
        t_true(condition != () && condition.severity == "error" && condition.message.contains("ui_show"),
            "a condition that cannot be read is an error: " + condition),
        t_true(ui.len() == 4, "only the four faults are reported: " + ui),
        t_true(ui.filter(|f| f.subject.starts_with("clean-readout")).is_empty(),
            "the clean surface passes: " + ui),
        t_true(report.ok == false, "the missing file fails the Twin report"),
    ]
}

fn on_start(me, ctx) {
    this.done = false;
    this.wait_ticks = 0;
    this.operation_id = ();
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.wait_ticks += 1;
    let validation = if this.operation_id == () {
        query("ValidateTwin", #{ path: PATH })
    } else {
        query("ValidateTwin", #{ operation_id: this.operation_id })
    };
    if validation != () && validation.state == "pending" {
        this.operation_id = validation.operation_id;
        if this.wait_ticks <= TIMEOUT_TICKS { return; }
    }
    let result = if validation != () && validation.state == "ready" {
        checks(validation.report)
    } else {
        [t_true(false, "ValidateTwin did not produce its ready report: " + validation)]
    };
    report_verdict(result, "RUNTIME UI MANIFEST LINT", "RUNTIME_UI_MANIFEST_LINT");
    this.done = true;
}
