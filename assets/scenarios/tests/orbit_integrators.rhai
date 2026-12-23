// Four integration methods fly one orbit at the same ten-second step. Their errors
// against the exact orbit must rank by method: Euler gains energy and leaves the
// orbit, the symplectic methods keep its size, and Runge-Kutta 4 stays within
// metres for a whole revolution.
const MODEL = "/OrbitIntegrators/Comparison";
// One 5739 s revolution at 100 orbit seconds per second, 60 ticks a second.
const ORBIT_TICKS = 3500;

fn simulation_dependencies(me, ctx) {
    let model = find_path(MODEL);
    #{ modelica_entities: [model], entity_reads: [model], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks < ORBIT_TICKS { return; }
    this.done = true;
    let model = find_path(MODEL);
    let euler = get(model, "euler_error_m");
    let symplectic = get(model, "symplectic_error_m");
    let verlet = get(model, "verlet_error_m");
    let rk4 = get(model, "rk4_error_m");
    print("[orbit-integrators] error after one orbit, m: euler=" + euler + " symplectic=" + symplectic
        + " verlet=" + verlet + " rk4=" + rk4);
    let checks = [];
    if euler == () || symplectic == () || verlet == () || rk4 == () {
        checks.push("every method reports its error");
    } else {
        checks.push(t_true(euler > 100000.0, "Euler leaves the orbit, " + euler + " m"));
        checks.push(t_true(symplectic < euler / 10.0, "symplectic Euler beats Euler, " + symplectic + " m"));
        checks.push(t_true(verlet < symplectic, "Verlet beats symplectic Euler, " + verlet + " m"));
        checks.push(t_true(rk4 > 0.0 && rk4 < 10.0, "Runge-Kutta 4 stays within metres, " + rk4 + " m"));
        checks.push(t_true(get(model, "euler_energy_drift") > 0.01, "Euler gains energy"));
        checks.push(t_true(abs(get(model, "verlet_energy_drift")) < 1.0e-6, "Verlet keeps its energy"));
    }
    report_verdict(checks, "ORBIT INTEGRATORS", "ORBIT_INTEGRATORS");
}
