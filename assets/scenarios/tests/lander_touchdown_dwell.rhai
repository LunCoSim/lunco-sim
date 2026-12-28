// Lander.mo counts a quiet four-pad contact as landed once it has lasted for
// `touchdown_dwell_s`. One controller has a dwell of 0.2 s, the other none.
const DWELL_TICKS = 12;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities:[find_path("/World/Dwell"),find_path("/World/Instant")],
      entity_reads:[],entity_writes:[],query_reads:[],required_inputs:[]}
}
fn on_start(me, ctx) {
    this.dwell = find_path("/World/Dwell");
    this.instant = find_path("/World/Instant");
    this.step = 0;
    this.quiet = 0;
    this.checks = [];
    this.done = false;
}
fn turn(gid, rate) {
    let result = cmd("SetPorts", #{target:gid, writes:[["gyro_x", rate]]});
    if result.ok != true { throw("turn rate was refused: " + result); }
}
fn landed(gid) { [get(gid, "landing_contact"), get(gid, "touchdown")] }

// Both hulls turn too fast, are quiet for a third of the dwell, turn again, and
// then stay quiet: the reversal of a rocking hull, followed by real rest.
fn on_tick(me, ctx) {
    if this.done { return; }
    this.step += 1;
    if this.step == 1 || this.step == 14 {
        turn(this.dwell, 0.1); turn(this.instant, 0.1);
        return;
    }
    if this.step == 10 || this.step == 24 {
        turn(this.dwell, 0.0); turn(this.instant, 0.0);
        return;
    }
    if this.step == 9 || this.step == 23 {
        this.checks.push(t_true(landed(this.dwell) == [0.0, 0.0] && landed(this.instant) == [0.0, 0.0],
            "a turning hull is not landed, step " + this.step));
    }
    if this.step == 13 {
        this.checks.push(t_true(landed(this.instant) == [1.0, 1.0], "without a dwell the first quiet contact is landed"));
    }
    if this.step > 10 && this.step < 24 + DWELL_TICKS / 2 {
        this.checks.push(t_true(landed(this.dwell) == [0.0, 0.0], "a short quiet spell is not landed, step " + this.step));
    }
    if this.step > 24 && landed(this.dwell) == [1.0, 1.0] {
        let ticks = this.step - 24;
        this.checks.push(t_true(ticks >= DWELL_TICKS && ticks <= DWELL_TICKS + 3,
            "the dwell passed in " + ticks + " steps, expected " + DWELL_TICKS));
        this.done = true;
        report_verdict(this.checks, "LANDER TOUCHDOWN DWELL", "LANDER_TOUCHDOWN_DWELL");
        return;
    }
    if this.step > 24 + DWELL_TICKS * 3 {
        this.checks.push(t_true(false, "a hull at rest is landed after the dwell"));
        this.done = true;
        report_verdict(this.checks, "LANDER TOUCHDOWN DWELL", "LANDER_TOUCHDOWN_DWELL");
    }
}
