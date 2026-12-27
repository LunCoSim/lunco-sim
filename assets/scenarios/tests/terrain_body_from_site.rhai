// @timing presentation
// A terrain that names no body stands on the body of its site. The Earth field
// of terrain_imagery_runtime.usda joins Earth's globe, and a crate falls onto it
// at Earth's gravity.
//
// Negative case: a live `lunco:anchor:body = 301` on the terrain contradicts the
// Earth site and is reported; naming Earth again withdraws the report.
const TEST_KIND = "headless";
const TERRAIN = "/World/Terrain";
const CRATE = "/World/Crate";
const MOON = 301;
const EARTH = 399;
const REST_HEIGHT = 0.5;
const REST_TOLERANCE = 0.05;
// The whole scenario takes 3 s of wall time; one stage may take this long.
const STAGE_TIMEOUT_S = 30.0;
const BODY_CODES = ["site-anchor-body", "mixed-terrain-body", "terrain-body-missing", "site-anchor-cardinality"];

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["GetReadiness", "RuntimeDiagnostics", "QueryPhysicsState", "QueryUsdPrim", "TerrainHeight"],
      required_inputs: []}
}

fn on_start(me, ctx) {
    this.checks = [];
    this.done = false;
    this.pending = ();
    this.enter("the first ready scene");
}

fn enter(stage) {
    this.stage = stage;
    this.entered = timestamp();
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn body_findings() {
    query("RuntimeDiagnostics").findings.filter(|finding| BODY_CODES.contains(finding.code))
}

fn contradicted() {
    body_findings().filter(|finding| finding.code == "site-anchor-body").len() > 0
}

fn crate_body() { query("QueryPhysicsState", #{id: find_path(CRATE)}) }

fn check_site_body() {
    let found = body_findings();
    this.check(found.len() == 0, `the terrain and its site agree on the body: ${found}`);
    let pull = crate_body().constant_linear_acceleration_mps2;
    let gravity = if pull == () { 0.0 } else { vlen(pull) };
    this.check(gravity > 9.7 && gravity < 9.9, `the crate feels Earth's gravity: ${pull}`);
}

fn check_rest() {
    let at = world_pos(find_path(CRATE));
    let below = query("TerrainHeight", #{x: at[0], z: at[2]});
    let gap = if below.found { at[1] - below.height } else { -1.0 };
    this.check((gap - REST_HEIGHT).abs() < REST_TOLERANCE,
        `the crate rests on the terrain: its centre is ${gap} m above it`);
}

fn name_body(body) {
    let doc = query("QueryUsdPrim", #{path: "/World"}).doc_id;
    let edit = cmd("ApplyUsdOps", #{doc_id: doc, label: `Name body ${body} on the terrain`,
        ops: [#{SetAttribute: #{edit_target: "@runtime@", path: TERRAIN,
            name: "lunco:anchor:body", type_name: "int", value: body.to_string()}}]});
    this.pending = edit.id;
    this.check(this.pending != (), `the edit to body ${body} is admitted: ${edit}`);
}

fn check_edit(body) {
    let edit = command_result(this.pending);
    this.check(edit.ok == true, `the terrain names body ${body}: ${edit}`);
}

fn task(me, ctx) {
    seq([
        wait_until(|m| {
            let here = query("TerrainHeight", #{x: 0.0, z: 0.0});
            query("GetReadiness").ready && here != () && here.found == true
                && crate_body().constant_linear_acceleration_mps2 != ()
        }),
        once(|m| { this.check_site_body(); this.enter("the crate at rest"); }),
        wait_until(|m| crate_body().sleeping == true),
        once(|m| {
            this.check_rest();
            this.name_body(MOON);
            this.enter("the edit to the Moon");
        }),
        wait_until(|m| command_result(this.pending).status != "pending"),
        once(|m| { this.check_edit(MOON); this.enter("the report of the contradiction"); }),
        wait_until(|m| contradicted()),
        once(|m| {
            this.check(!query("GetReadiness").faulted, "a contradicted site is reported and has not failed");
            this.name_body(EARTH);
            this.enter("the edit to Earth");
        }),
        wait_until(|m| command_result(this.pending).status != "pending"),
        once(|m| { this.check_edit(EARTH); this.enter("the withdrawn report"); }),
        wait_until(|m| body_findings().len() == 0 && query("GetReadiness").ready),
        once(|m| {
            this.done = true;
            report_verdict(this.checks, "TERRAIN BODY FROM SITE", "TERRAIN_BODY_FROM_SITE");
        })
    ])
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.entered.elapsed > STAGE_TIMEOUT_S {
        this.done = true;
        let failed = this.checks.filter(|failure| failure != "");
        fail_fast(`timed out waiting for ${this.stage}; the terrain authors ${query("QueryUsdPrim", #{path: TERRAIN}).attrs}, findings ${query("RuntimeDiagnostics").findings}, earlier failures ${failed}, ${query("GetReadiness")}`,
            "TERRAIN BODY FROM SITE", "TERRAIN_BODY_FROM_SITE");
    }
}
