import "lunco://scripting/tools/physics_proposal" as physics_proposal;
import "lunco://scripting/tools/assembly_edit" as assembly_edit;

// The physics proposal for a shape: a collider, a mass and an inertia from its
// geometry, a stated density and a stated length unit.
//
// Each part of the scene is an Xform with one shape and no physics. The expected
// numbers are the textbook ones for a box, a wedge and a cylinder. The plan of
// the turned box is then applied, and the live rigid body must have the mass and
// the inertia tensor the plan stated.
//
// Negative cases: every request that lacks a fact is refused with a reason that
// names it, and planning does not change the document.
const TEST_KIND = "headless";
const ROOT = "/World";
const PI = 3.141592653589793;
const TIMEOUT_S = 30.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListOpenDocuments", "QueryUsdPrim", "InspectUsdDocument", "QueryPhysicsState"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.phase = "plan";
    this.since = clock_snapshot().fixed_elapsed_s;
}

fn check(ok, what) { this.checks.push(t_true(ok, what)); }

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "PHYSICS PROPOSAL", "PHYSICS_PROPOSAL");
}

fn near(got, want) {
    if type_of(want) != "array" { return got != () && abs(got - want) <= 1.0e-5 * max(1.0, abs(want)); }
    if got == () || got.len() != want.len() { return false; }
    for i in 0..want.len() { if !near(got[i], want[i]) { return false; } }
    true
}

fn plan_for(doc, path, request) {
    request.path = ROOT + "/" + path;
    physics_proposal::plan(doc, "@root@", request)
}

fn water() { #{ density_kg_m3: 1000.0, length_unit: "m" } }

// The inertia tensor of a plan in the axes of its body.
fn tensor(plan) {
    let q = plan.principal_axes;
    let turn = quat_from([q[1], q[2], q[3], q[0]]);
    let axes = [vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 1.0)].map(|axis| vec3_array(qrot(turn, axis)));
    let out = [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]];
    for i in 0..3 { for j in 0..3 { for k in 0..3 { out[i][j] += plan.diagonal_inertia[k] * axes[k][i] * axes[k][j]; } } }
    out
}

fn refused(plan, reason) {
    this.check(plan.ok == false && plan.ops.is_empty() && plan.error.contains(reason), "refused for \"" + reason + "\": " + plan.error);
}

fn check_plans() {
    let doc = this.doc;
    let before = query("InspectUsdDocument", #{ doc_id: doc }).generation;

    // A 2 x 1 x 0.5 box, one metre up.
    let box = plan_for(doc, "Box/Shape", water());
    this.check(box.ok, "a closed mesh gets a plan: " + box.error);
    if !box.ok { return; }
    this.check(near(box.mass_kg, 1000.0) && near(box.center_of_mass, [0.0, 1.0, 0.0]),
        "a box has its mass and centre: " + box.mass_kg + " kg at " + box.center_of_mass);
    this.check(near(box.diagonal_inertia, [1000.0 * 1.25 / 12.0, 1000.0 * 4.25 / 12.0, 1000.0 * 5.0 / 12.0]),
        "a box has its moments: " + box.diagonal_inertia);
    this.check(box.collider.kind == "box" && near(box.collider.box_fill, 1.0), "a box gets a box collider: " + box.collider);
    this.check(box.body_path == ROOT + "/Box", "the Xform above the shape becomes the body: " + box.body_path);

    // The same numbers read as centimetres.
    let small = plan_for(doc, "Box/Shape", #{ density_kg_m3: 1000, length_unit: "cm" });
    this.check(small.ok && near(small.mass_kg * 1.0e6, 1000.0), "the length unit scales the mass by its cube: " + small.mass_kg + " kg");

    // The box again, turned 30 degrees about the vertical.
    this.turned = plan_for(doc, "Turned/Shape", water());
    let c = cos(PI / 6.0);
    let s = sin(PI / 6.0);
    let ix = 1000.0 * 1.25 / 12.0;
    let iz = 1000.0 * 5.0 / 12.0;
    this.want = [[ix * c * c + iz * s * s, 0.0, (iz - ix) * s * c], [0.0, 1000.0 * 4.25 / 12.0, 0.0], [(iz - ix) * s * c, 0.0, ix * s * s + iz * c * c]];
    this.check(this.turned.ok && near(tensor(this.turned), this.want),
        "a turned box has a turned inertia: " + if this.turned.ok { tensor(this.turned) } else { this.turned.error });

    // Half of a unit cube, cut along the diagonal of its X-Y face.
    let wedge = plan_for(doc, "Wedge/Shape", water());
    this.check(wedge.ok && near(wedge.mass_kg, 500.0) && near(wedge.center_of_mass, [1.0 / 3.0, 1.0 / 3.0, 0.5]),
        "a wedge has its mass and centre: " + wedge);
    this.check(wedge.ok && wedge.collider.kind == "convexHull" && wedge.collider.path == ROOT + "/Wedge/Shape",
        "a mesh that does not fill its box gets its convex hull: " + wedge.collider);

    let can = plan_for(doc, "Can/Shape", water());
    let mass = 1000.0 * PI * 0.25 * 2.0;
    this.check(can.ok && near(can.mass_kg, mass) && near(can.diagonal_inertia, [mass * (0.75 + 4.0) / 12.0, mass * 0.125, mass * (0.75 + 4.0) / 12.0]),
        "a cylinder has its mass and moments: " + can);

    this.refused(plan_for(doc, "Box/Shape", #{ length_unit: "m" }), "density_kg_m3");
    this.refused(plan_for(doc, "Box/Shape", #{ density_kg_m3: 0.0, length_unit: "m" }), "density_kg_m3");
    this.refused(plan_for(doc, "Box/Shape", #{ density_kg_m3: 1000.0 }), "length_unit");
    this.refused(plan_for(doc, "Box/Shape", #{ density_kg_m3: 1000.0, length_unit: "kg" }), "not a known length");
    this.refused(plan_for(doc, "Open/Shape", water()), "open");
    this.refused(plan_for(doc, "Scaled/Shape", water()), "scaled");
    this.refused(plan_for(doc, "Body/Shape", water()), "already a rigid body");
    this.refused(plan_for(doc, "Patch/Shape", water()), "without a volume");
    this.refused(plan_for(doc, "Box", water()), "is required, not Xform");
    this.refused(plan_for(doc, "Missing", water()), "not in the composed document");
    this.check(query("InspectUsdDocument", #{ doc_id: doc }).generation == before, "planning does not change the document");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if clock_snapshot().fixed_elapsed_s - this.since > TIMEOUT_S { this.check(false, "timed out in phase " + this.phase); this.finish(); return; }
    if this.phase == "plan" {
        this.doc = ();
        for document in query("ListOpenDocuments").open_documents {
            if document.kind == "usd" && document.active { this.doc = document.doc_id; }
        }
        if this.doc == () { return; }
        this.check_plans();
        if this.turned == () || !this.turned.ok { this.finish(); return; }
        this.request = assembly_edit::batch(this.doc, "Physics proposal", this.turned.ops, this.turned.generation);
        this.phase = "apply";
        return;
    }
    if this.phase == "apply" {
        let result = if this.request.status == "pending" { command_result(this.request.id) } else { this.request };
        if result.status == "pending" { return; }
        if result.ok != true { this.check(false, "the plan was not applied: " + result); this.finish(); return; }
        this.phase = "live";
        return;
    }
    let body = find_path(ROOT + "/Turned");
    if body < 0 { return; }
    track_entity_read(body);
    let state = query("QueryPhysicsState", #{ id: body });
    if state.mass_kg == () || state.inertia_tensor_kgm2 == () { return; }
    this.check(near(state.mass_kg, 1000.0), "the live body has the proposed mass: " + state.mass_kg + " kg");
    let close = true;
    for i in 0..3 { for j in 0..3 { if abs(state.inertia_tensor_kgm2[i][j] - this.want[i][j]) > 0.05 { close = false; } } }
    this.check(close, "the live body has the proposed inertia: " + state.inertia_tensor_kgm2);
    this.finish();
}
