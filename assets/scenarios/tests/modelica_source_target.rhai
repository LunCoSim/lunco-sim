import "lunco://scripting/tools/asset_preflight" as preflight;

// Source admission selects the runnable class of a source and its structural
// bindings, and removing the programs releases their live participants. The
// library-only rejection is the separate negative gate
// `scenes/tests/modelica_source_no_target.usda`.
fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["ListOpenDocuments", "CosimStatus", "ValidateAsset"], required_inputs: []}
}
const ROOT = "/ModelicaRuntimeContracts";
const TARGET = "lunco://models/tests/SourceTargetProbe.mo";
const STRUCTURAL = "lunco://models/tests/StructuralBindingProbe.mo";
fn attach(doc, name, source) {
    assembly_edit::attach_program(doc, #{edit_target: "@runtime@", host_path: ROOT,
        name: name, source_asset: source, inputs: [],
        outputs: [#{name: "sample", type_name: "double", connections: []}],
        realtime_safe: false})
}
fn attach_structural(doc, name, n, capacity) {
    assembly_edit::attach_program(doc, #{edit_target: "@runtime@", host_path: ROOT,
        name: name, source_asset: STRUCTURAL, inputs: [
            #{name: "n", type_name: "double", default_value: n, connection: ()},
            #{name: "capacity", type_name: "double", default_value: capacity, connection: ()},
            #{name: "gain", type_name: "double", default_value: 3.0, connection: ()}],
        outputs: [#{name: "sample", type_name: "double", connections: []}], realtime_safe: false})
}
fn row(rows, path) {
    for item in rows { if item.name == path { return item; } }
    ()
}
fn finish(state, failures) {
    state.done = true;
    report_verdict(failures, "MODELICA SOURCE TARGET", "MODELICA_SOURCE_TARGET");
    state
}
fn on_start(me, ctx) {
    this = #{done: false, ticks: 0, phase: "admission", doc: (), failures: []};
    this.preflight = preflight::create([TARGET]);
    this.interface_checked = false;
    this.participants = query("CosimStatus").synchronization.active_participants;
    for doc in query("ListOpenDocuments").open_documents {
        if doc.kind == "usd" && doc.title == "modelica_source_target" { this.doc = doc.doc_id; }
    }
    if this.doc == () { this = finish(this, ["runtime contract document is missing"]); return; }
    let admitted = attach(this.doc, "Target", TARGET);
    if admitted == () || admitted.ok != true {
        this = finish(this, ["program attachment failed: " + admitted.to_string()]); return;
    }
    for spec in [["StructuralA", 3.0, 20.0], ["StructuralB", 4.0, 40.0]] {
        let admitted = attach_structural(this.doc, spec[0], spec[1], spec[2]);
        if admitted == () || admitted.ok != true {
            this = finish(this, ["structural fixture attachment failed: " + admitted.to_string()]); return;
        }
    }
}
fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > 3000 { this = finish(this, ["source target admission timed out at " + this.phase]); return; }
    if !this.interface_checked {
        this.preflight = preflight::advance(this.preflight);
        if this.preflight.error != () { this = finish(this, [this.preflight.error]); return; }
        if !this.preflight.done { return; }
        let report = this.preflight.reports[TARGET];
        this.failures += [
            t_true(report.info.model == "SourceTargetProbe" && report.info.params.len() == 1
                && report.info.params.gain == 3.0,
                "source parameters belong to the selected runnable class"),
            t_true(report.info.inputs.len() == 0,
                "unselected and nested class inputs are absent from the source interface"),
            t_true(report.info.input_defaults.len() == 0,
                "unselected and nested defaults are absent from the source interface")
        ];
        this.interface_checked = true;
    }
    let status = query("CosimStatus");
    if status == () || status.entities == () { return; }
    let target = row(status.entities, ROOT + "/Target");
    let structural_a = row(status.entities, ROOT + "/StructuralA");
    let structural_b = row(status.entities, ROOT + "/StructuralB");
    if this.phase == "cleanup" {
        if target != () || structural_a != () || structural_b != ()
            || status.synchronization.active_participants != this.participants { return; }
        this.failures.push(t_true(status.synchronization.active_participants == this.participants,
            "removed source fixtures release live participants"));
        this = finish(this, this.failures); return;
    }
    if target == () || structural_a == () || structural_b == () { return; }
    if target.status != "Running" || structural_a.status != "Running"
        || structural_b.status != "Running" { return; }
    this.failures += [
        t_true(target.modelica_construction_profile != ()
            && target.modelica_construction_profile.session_ns.to_float() > 0.0
            && target.modelica_construction_profile.initial_observation_ns.to_float() > 0.0,
            "successful construction exposes real solver and observation service measurements"),
        t_true(target.outputs.sample == 3.0, "a valid source runs its actual selected class"),
        t_true(target.modelica_var_count.to_float() == 1.0 && target.modelica_error == (),
            "the participant exposes only its checked observations"),
        t_true(structural_a.outputs.sample == 360.0,
            "typed integer and real structural bindings combine with tunable lowering"),
        t_true(structural_b.outputs.sample == 1200.0,
            "a second structural variant keeps its own compiled dimensions and bindings")
    ];
    let compact = row(query("CosimStatus", #{include_values: false}).entities, ROOT + "/Target");
    this.failures.push(t_true(compact.modelica_construction_profile == target.modelica_construction_profile,
        "compact diagnostics retain the same construction measurements"));
    let removed = cmd("ApplyUsdOps", #{doc_id: this.doc, ops: [
        #{RemovePrim: #{edit_target: "@runtime@", path: ROOT + "/Target"}},
        #{RemovePrim: #{edit_target: "@runtime@", path: ROOT + "/StructuralA"}},
        #{RemovePrim: #{edit_target: "@runtime@", path: ROOT + "/StructuralB"}}
    ]});
    if removed == () || removed.ok != true { this = finish(this, ["fixture removal failed"]); return; }
    this.phase = "cleanup";
}
