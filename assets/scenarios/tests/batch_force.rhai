// Batch API fixture for simulation_core_contracts.usda, hosted on /World/ForceBody.
// Read a fixed interval after the port write, independently of HTTP polling.
const TEST_KIND = "headless";

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [me], entity_writes: [me],
      query_reads: ["QueryPhysicsState"], required_inputs: []}
}

fn on_start(me, ctx) {
    if ctx.steps <= 0 { throw "steps must be positive"; }
    this.write = cmd("SetPorts", #{target: me, writes: [["force_x", ctx.force_n]]});
}

fn on_tick(me, ctx) {
    if this.batch_result != () { return; }
    if this.write.status == "pending" {
        this.write = command_result(this.write.id);
        if this.write.status == "pending" { return; }
    }
    if !this.write.ok { throw "force rejected: " + this.write; }
    let clock = clock_snapshot();
    let body = query("QueryPhysicsState", #{id: me});
    let vx = body.linear_velocity_mps[0];
    if this.start == () {
        this.start = clock.sim_tick;
        this.v0 = vx;
        return;
    }
    let steps = clock.sim_tick - this.start;
    if steps < ctx.steps { return; }
    let dt = steps.to_float() * clock.physics_dt_s;
    let delta = vx - this.v0;
    let checks = [
        t_true(steps == ctx.steps, "sample the requested interval"),
        t_true(abs(body.mass_kg - 1.0) < 1e-6 && abs(delta - ctx.force_n * dt) < 1e-5,
            "a 1 kg body acquires the commanded impulse")
    ];
    if !report_verdict(checks, "Batch force", "BATCH_FORCE") { throw "impulse check failed"; }
    this.batch_result = #{seed: ctx.seed, delta_v_mps: delta, duration_s: dt};
}
