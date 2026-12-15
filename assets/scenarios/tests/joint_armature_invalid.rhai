// A live hinge with a negative `physxJoint:armature` is rejected at native
// projection with `usd-physics-joint-armature-invalid`, not installed with its
// armature dropped. The positive response is `joint_armature`.
const TEST_KIND = "headless";
const ROOT = "/JointArmatureInvalid";

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [find_path(ROOT + "/Body")], entity_writes: [],
      query_reads: ["ListOpenDocuments", "QueryUsdPrim", "QueryPhysicsState"], required_inputs: []}
}

fn on_start(me, ctx) {
    this.opened = false;
    this.started = false;
    expect_runtime_fault("usd-physics-joint-armature-invalid");
}

fn on_tick(me, ctx) {
    if this.started {
        if sim_tick() > this.started_tick + 300 { throw("the negative armature was not rejected"); }
        return;
    }
    let doc = ();
    for document in query("ListOpenDocuments", #{}).open_documents {
        if document.origin != () && document.origin.path.ends_with("joint_armature_invalid.usda") { doc = document.doc_id; }
    }
    if doc == () {
        if !this.opened { this.opened = true; cmd("OpenFile", #{path: "lunco://scenes/tests/joint_armature_invalid.usda"}); }
        if sim_tick() > 120 { throw("the armature fixture document did not open"); }
        return;
    }
    if query("QueryPhysicsState", #{id: find_path(ROOT + "/Body")}).physics_state_ready != true {
        throw("the body was not admitted before the invalid hinge");
    }
    let source = query("QueryUsdPrim", #{doc_id: doc, path: ROOT});
    this.started = true;
    this.started_tick = sim_tick();
    let hinge = ROOT + "/Hinge";
    let result = cmd("ApplyUsdOps", #{doc_id: doc, parent_gen: source.generation,
        label: "Exercise armature rejection",
        ops: [
            #{AddPrim: #{edit_target: "@runtime@", parent_path: ROOT, name: "Hinge",
                type_name: "PhysicsRevoluteJoint", reference: (), reference_prim_path: ()}},
            #{SetRelationship: #{edit_target: "@runtime@", path: hinge, name: "physics:body1", targets: [ROOT + "/Body"]}},
            #{SetAttribute: #{edit_target: "@runtime@", path: hinge, name: "physics:axis", type_name: "token", value: "\"Y\""}},
            #{SetAttribute: #{edit_target: "@runtime@", path: hinge, name: "physxJoint:armature", type_name: "float", value: "-1"}}
        ]});
    if result.ok != true { throw(`the invalid armature stimulus was rejected before projection: ${result}`); }
}
