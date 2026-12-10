// Negative gate: a library-only Modelica source has no runnable class. Its
// strict admission is a terminal `modelica-compile-failed` fault owned by
// co-simulation interface preparation; the runner ends on that declared fault.
const TEST_KIND = "headless";
const ROOT = "/ModelicaSourceNoTarget";
const LIBRARY = "lunco://models/tests/SourceLibrary.mo";

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["ListOpenDocuments"], required_inputs: []}
}

fn on_start(me, ctx) {
    this.done = false; this.ticks = 0;
    let doc = ();
    for item in query("ListOpenDocuments").open_documents {
        if item.kind == "usd" && item.title == "modelica_source_no_target" { doc = item.doc_id; }
    }
    if doc == () {
        this.done = true;
        report_verdict(["the fixture document is not open"], "MODELICA SOURCE NO TARGET",
            "MODELICA_SOURCE_NO_TARGET");
        return;
    }
    expect_runtime_fault("modelica-compile-failed");
    let admitted = assembly_edit::attach_program(doc, #{edit_target: "@runtime@", host_path: ROOT,
        name: "NoTarget", source_asset: LIBRARY, inputs: [],
        outputs: [#{name: "sample", type_name: "double", connections: []}],
        realtime_safe: false});
    if admitted == () || admitted.ok != true {
        this.done = true;
        report_verdict(["program attachment was not admitted: " + admitted],
            "MODELICA SOURCE NO TARGET", "MODELICA_SOURCE_NO_TARGET");
    }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > 3000 {
        this.done = true;
        report_verdict(["the library-only source did not fault its admission"],
            "MODELICA SOURCE NO TARGET", "MODELICA_SOURCE_NO_TARGET");
    }
}
