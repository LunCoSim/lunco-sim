// `ValidateTwin` warns about a document that `twin.toml` does not declare. The
// Twin holds two runtime UI manifests and declares no `runtime_ui`, so its HUD
// would silently stay empty: one warning names both files. The negative cases
// stay quiet: a draft beside the declared input bindings, and a data file that
// only mentions the manifest kind.

const PATH = "twin://twin_documents_undeclared";
const TIMEOUT_TICKS = 600;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ValidateTwin"], required_inputs: [] }
}

fn checks(report) {
    let found = report.findings.filter(|f| f.rule == "twin-document-undeclared");
    if found.len() != 1 {
        return [t_true(false, "exactly one undeclared role is reported: " + report.findings)];
    }
    let finding = found[0];
    [
        t_true(finding.subject == "runtime_ui" && finding.severity == "warning",
            "the undeclared role is a warning: " + finding),
        t_true(finding.message.contains("ui/runtime_surfaces.json")
            && finding.message.contains("ui/second_surfaces.json"),
            "the warning names both manifests: " + finding.message),
        t_true(finding.message.contains("runtime_ui = \"ui/runtime_surfaces.json\""),
            "the warning gives the line to add: " + finding.message),
        t_true(!finding.message.contains("results.json"),
            "a data file that mentions the kind is not a manifest: " + finding.message),
        t_true(report.errors.is_empty(), "the Twin has no declaration errors: " + report.errors),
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
    report_verdict(result, "TWIN DOCUMENTS UNDECLARED", "TWIN_DOCUMENTS_UNDECLARED");
    this.done = true;
}
