// `ValidateTwin` reports every `twin.toml` [documents] declaration that its
// owners cannot read, naming the declaration: an unknown role, an engine-only
// role, a path that leaves the Twin, a file that does not exist and a file of
// the wrong kind. The Twin also holds an undeclared runtime UI manifest with a
// missing stylesheet; only declared documents are read, so it adds no finding.

const PATH = "twin://twin_document_declarations";
const TIMEOUT_TICKS = 600;
const DECLARED = "twin.toml [documents] ";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ValidateTwin"], required_inputs: [] }
}

fn error_naming(report, declaration, reason) {
    for error in report.errors {
        if error.contains(DECLARED + declaration) && error.contains(reason) { return error; }
    }
    ()
}

fn checks(report) {
    let ui = report.findings.filter(|f| f.rule.starts_with("ui-"));
    [
        t_true(error_naming(report, "gravity_model = \"gravity.json\"", "unknown role") != (),
            "an unknown role is reported with its declaration: " + report.errors),
        t_true(error_naming(report, "program_contracts = \"contracts.json\"",
            "the engine library owns this role") != (),
            "a Twin cannot declare an engine-only role: " + report.errors),
        t_true(error_naming(report, "input_bindings = \"../escape.json\"",
            "stay inside the folder") != (),
            "a declared path cannot leave the Twin: " + report.errors),
        t_true(error_naming(report, "tutorial_catalog = \"missing.json\"",
            "no such file in the Twin") != (),
            "a declared file must exist: " + report.errors),
        t_true(error_naming(report, "runtime_ui = \"ui/bindings.json\"",
            "expected `lunco.runtime-ui-manifest.v1`") != (),
            "a declared runtime UI document of the wrong kind is rejected: " + report.errors),
        t_true(report.findings.filter(|f| f.rule == "twin-document-undeclared").is_empty(),
            "a second file of a declared role is a draft, not a finding: " + report.findings),
        t_true(ui.is_empty(), "the undeclared runtime UI manifest is not read: " + ui),
        t_true(report.ok == false, "declaration faults fail the Twin report"),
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
    report_verdict(result, "TWIN DOCUMENT DECLARATIONS", "TWIN_DOCUMENT_DECLARATIONS");
    this.done = true;
}
