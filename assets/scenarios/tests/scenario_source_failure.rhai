// A program the simulation cannot load has two owners. A `RunScenarioAsset`
// request belongs to its caller: it is rejected and the simulation keeps
// running. A program the scene authors belongs to the scene: it stops it.

const TEST_KIND = "headless";
const REJECTED = "scenario-request-rejected";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListOpenDocuments"], required_inputs: [] }
}

fn fail(message) {
    this.done = true;
    report_verdict([message], "SCENARIO SOURCE FAILURE", "SCENARIO_SOURCE_FAILURE");
}

fn on_start(me, ctx) {
    this.done = false;
    this.attached = false;
    this.ticks = 0;
    this.rejections = 0;
    let document = ();
    for entry in query("ListOpenDocuments").open_documents {
        if entry.kind == "usd" && entry.origin.kind == "file"
            && entry.origin.path.ends_with("scenario_source_failure.usda") {
            document = entry.doc_id;
        }
    }
    if document == () {
        fail("source-failure scene document is missing");
        return;
    }
    this.document = document;
    cmd("RunScenarioAsset", #{
        source_asset: "lunco://scenarios/tests/nonexistent_requested_probe.rhai",
    });
}

fn on_event(me, evt, ctx) {
    if evt.name == REJECTED { this.rejections += 1; }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if !this.attached {
        // The simulation still ticking after the rejection is the contract.
        if this.rejections > 0 && this.ticks > 30 {
            this.attached = true;
            attach_authored_missing_source(this.document);
        } else if this.ticks > 300 {
            fail("a requested missing source was not rejected");
        }
        return;
    }
    if this.ticks > 600 {
        fail("missing authored source did not produce a terminal runtime fault");
    }
}

fn attach_authored_missing_source(document) {
    expect_runtime_fault("scenario-source-failed");
    let result = assembly_edit::attach_program(document, #{
        edit_target: "@runtime@", host_path: "/World/FailureTarget", name: "MissingSource",
        source_asset: "lunco://scenarios/tests/nonexistent_source_admission_probe.rhai",
        inputs: [], outputs: [], realtime_safe: false,
    });
    if result.ok != true {
        fail("missing-source attachment was rejected before loader admission");
    }
}
