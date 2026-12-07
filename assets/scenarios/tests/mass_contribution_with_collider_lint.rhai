// Gate over `scenes/tests/mass_contribution_with_collider_lint.usda`: a
// LunCoMassContributionAPI point mass carries its own mass, inertia and centre
// of mass, so a collider beneath it has no consistent share.
//
// 1. Lint: ValidateAsset of `mass_contribution_with_collider/carrier.usda`
//    reports exactly that point mass, and not the point mass without a collider.
// 2. Physics: a collider added beneath this scene's point mass at runtime makes
//    the physics owner fault the body without crashing. The runner ends on that
//    declared terminal fault.
import "lunco://scripting/tools/asset_preflight" as preflight;

const TEST_KIND = "headless";
const FIXTURE = "lunco://scenes/tests/mass_contribution_with_collider/carrier.usda";
const FIXTURE_CARRIER = "/MassContributionWithCollider/Body/Carrier";
const FIXTURE_EMPTY_CARRIER = "/MassContributionWithCollider/Body/EmptyCarrier";
const BODY = "/MassContributionWithColliderLint/Body";
const CARRIER = BODY + "/Carrier";
const TITLE = "MASS CONTRIBUTION WITH COLLIDER LINT";
const CHANNEL = "MASS_CONTRIBUTION_WITH_COLLIDER_LINT";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path(BODY)], entity_writes: [],
       query_reads: ["ValidateAsset", "ListOpenDocuments", "QueryPhysicsState"],
       required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false; this.elapsed = 0.0; this.doc = ();
    this.preflight = preflight::create([FIXTURE]);
    subscribe("TASK_FAILED");
}

fn validated(me) {
    this.preflight = preflight::advance(this.preflight);
    if this.preflight.error != () { throw this.preflight.error; }
    this.preflight.done
}

fn finding_subjects(report) {
    let subjects = [];
    for finding in report.findings {
        if finding.rule == "mass-contribution-with-collider" { subjects.push(finding.subject); }
    }
    subjects
}

fn verify_lint(me) {
    let report = this.preflight.reports[FIXTURE];
    let subjects = finding_subjects(report);
    let checks = [
        t_true(subjects == [FIXTURE_CARRIER],
            "only the point mass containing a collider is reported: " + subjects),
        t_true(!subjects.contains(FIXTURE_EMPTY_CARRIER),
            "a point mass without a collider is not reported"),
    ];
    let failed = false;
    for check in checks { if check != "" { failed = true; } }
    if failed {
        this.done = true;
        report_verdict(checks, TITLE, CHANNEL);
        throw "lint verdict failed";
    }
}

fn body_admitted(me) {
    let state = query("QueryPhysicsState", #{id: find_path(BODY)});
    state != () && state.physics_state_ready == true
}

fn find_document(me) {
    for document in query("ListOpenDocuments", #{}).open_documents {
        if document.origin != () && document.origin.path != ()
            && document.origin.path.ends_with("mass_contribution_with_collider_lint.usda") {
            this.doc = document.doc_id;
        }
    }
    this.doc != ()
}

fn add_collider(me) {
    expect_runtime_fault("usd-rigid-body-mass-invalid");
    let result = cmd("ApplyUsdOps", #{doc_id: this.doc, parent_gen: (),
        label: "Add a collider beneath the point mass",
        ops: [
            #{AddPrim: #{edit_target: "@runtime@", parent_path: CARRIER, name: "Bracket",
                type_name: "Cube", reference: (), reference_prim_path: ()}},
            #{SetApiSchemas: #{edit_target: "@runtime@", path: CARRIER + "/Bracket",
                schemas: ["PhysicsCollisionAPI"]}},
        ]});
    if result == () || result.ok != true { throw "the collider edit was not admitted: " + result; }
}

fn task(me, ctx) {
    seq([wait_until(Fn("validated")), once(Fn("verify_lint")),
        wait_until(Fn("body_admitted")), wait_until(Fn("find_document")),
        once(Fn("add_collider"))])
}

fn on_event(me, evt, ctx) {
    if evt.name == "TASK_FAILED" && !this.done {
        this.done = true;
        report_verdict([t_true(false, "task failed: " + evt.value)], TITLE, CHANNEL);
    }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed > 30.0 {
        this.done = true;
        report_verdict([t_true(false, "lint or physics fault timed out")], TITLE, CHANNEL);
    }
}
