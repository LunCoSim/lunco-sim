// A 10 kW data center at a lunar pole through a 100-hour eclipse: energy and heat
// are conserved, a big enough battery keeps it alive, too small a battery loses it,
// too small a radiator slows it, and bad throttle limits stop the run.
import "lunco://scripting/tools/modelica_editor" as editor;

fn simulation_dependencies(me, params) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["CompileStatus", "RunStatus", "GetExperimentResult"], required_inputs: []}
}
fn cases() { ["Survives", "WorksInTheDark", "SmallBattery", "SmallRadiator", "SpedUp", "BadLimits"] }
// Simulated length of a case: the sped-up week passes in 336 s.
fn run_s(name) { if name == "SpedUp" { 336.0 } else { 604800.0 } }
fn finish(state, checks) {
    state.done = true;
    if state.doc != () { editor::close_scratch(state.doc); }
    report_verdict(checks, "POLAR EDGE DATA CENTER", "POLAR_EDGE_DATA_CENTER");
    state
}
fn lowest(values) { let m = values[0]; for v in values { if v < m { m = v; } } m }
fn highest(values) { let m = values[0]; for v in values { if v > m { m = v; } } m }
fn largest_error(values) { let m = 0.0; for v in values { if abs(v) > m { m = abs(v); } } m }
fn last(values) { values[values.len()-1] }
fn at(times, values, t) {
    let found = values[0];
    for i in 0..times.len() { if times[i] <= t { found = values[i]; } }
    found
}
fn on_start(me, params) {
    this = #{done: false, ticks: 0, doc: (), phase: "prepare", acks: #{}, runs: #{}};
    let created = editor::new_scratch(`package EdgeCases
  model Survives
    extends LunCo.Electrical.Examples.PolarEdgeDataCenter;
  end Survives;
  model WorksInTheDark
    extends LunCo.Electrical.Examples.PolarEdgeDataCenter(eclipse_demand=1.0);
  end WorksInTheDark;
  model SmallBattery
    extends LunCo.Electrical.Examples.PolarEdgeDataCenter(battery_kwh=30.0);
  end SmallBattery;
  model SmallRadiator
    extends LunCo.Electrical.Examples.PolarEdgeDataCenter(radiator_area_m2=12.0);
  end SmallRadiator;
  model SpedUp
    extends LunCo.Electrical.Examples.PolarEdgeDataCenter(eclipse_demand=1.0, speedup=1800.0);
  end SpedUp;
  model BadLimits
    extends LunCo.Electrical.Examples.PolarEdgeDataCenter(throttle_stop_k=300.0);
  end BadLimits;
end EdgeCases;`, "Polar edge data center cases");
    if created.ok != true { this = finish(this, [t_true(false, "source admission failed")]); return; }
    this.doc = created.doc_id;
}
fn on_tick(me, params) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > 20000 { this = finish(this, [t_true(false, "timeout in " + this.phase)]); return; }
    if this.phase == "prepare" {
        if query("CompileStatus", #{doc_id: this.doc}).ast_parsed != true { return; }
        for name in cases() {
            this.acks[name] = cmd("RunExperiment", #{doc_id: this.doc, class: "EdgeCases." + name,
              t_end: run_s(name), dt: run_s(name) / 336.0, tolerance: 1.0e-8, solver: "bdf", label: name});
        }
        this.phase = "admitted";
        return;
    }
    if this.phase == "admitted" {
        for name in cases() {
            if this.runs[name] != () { continue; }
            let ack = this.acks[name];
            if ack.status == "pending" { ack = command_result(ack.id); }
            if ack == () || ack.status == "pending" { return; }
            if ack.ok != true || ack.data == () || ack.data.experiment_id == () {
                this = finish(this, [t_true(false, name + " was not admitted: " + ack.to_string())]); return;
            }
            this.runs[name] = ack.data.experiment_id;
        }
        this.phase = "terminal";
    }
    let results = #{};
    let checks = [];
    for name in cases() {
        let status = query("RunStatus", #{experiment_id: this.runs[name]});
        if status.state != "done" && status.state != "failed" && status.state != "cancelled" { return; }
        if name == "BadLimits" {
            checks.push(t_true(status.state == "failed" && status.error != ()
                && status.error.contains("throttle_start_k < throttle_stop_k"),
                "throttle limits in the wrong order stop the run with their reason"));
            continue;
        }
        if status.state != "done" {
            this = finish(this, [t_true(false, name + " failed: " + status.to_string())]); return;
        }
        let r = query("GetExperimentResult", #{experiment_id: this.runs[name], max_points: 4000,
            variables: ["throughput", "charge", "server_k", "eclipse_work_h", "unpowered_h",
                        "energy_error_kwh", "heat_error_kwh"]});
        if r.times == () || r.series == () || r.downsampled || !r.missing_variables.is_empty() {
            this = finish(this, [t_true(false, name + " has no complete trajectory")]); return;
        }
        checks.push(t_true(abs(last(r.times) - run_s(name)) < 1.0e-3, name + " runs the full week"));
        checks.push(t_true(largest_error(r.series.energy_error_kwh) < 0.01,
            name + " conserves electrical energy: " + largest_error(r.series.energy_error_kwh) + " kWh"));
        checks.push(t_true(largest_error(r.series.heat_error_kwh) < 0.01,
            name + " conserves heat: " + largest_error(r.series.heat_error_kwh) + " kWh"));
        // Only the numbers compared below: whole runs of every case pass the size limit of a value.
        results[name] = #{steady_k: at(r.times, r.series.server_k, 86000.0),
            steady_work: at(r.times, r.series.throughput, 86000.0), end_work: last(r.series.throughput),
            lowest_k: lowest(r.series.server_k), dark_h: last(r.series.eclipse_work_h),
            unpowered_h: last(r.series.unpowered_h)};
    }

    let r = results["Survives"];
    // Steady sunlight has a closed form: 10 kW through 24 m2 at emissivity 0.85, facing
    // half regolith at 392 K * sin(1.5 deg)^(1/4) and half 3 K sky, then 10 K across the loop.
    let sink4 = 0.5 * pow(392.0, 4.0) * 0.026176948 + 0.5 * 81.0;
    let expected = pow(10000.0 / (0.85 * 5.670374e-8 * 24.0) + sink4, 0.25) + 10.0;
    let steady = r.steady_k;
    checks.push(t_true(abs(steady - expected) < 0.05, "sunlit servers settle at " + steady + " K, closed form " + expected + " K"));
    checks.push(t_true(r.unpowered_h < 1.0e-6 && r.lowest_k > 267.0,
        "200 kWh keeps the sleeping servers powered and warm: lowest " + r.lowest_k + " K"));
    checks.push(t_true(r.end_work > 0.999, "work resumes after the eclipse"));

    // From full to the 45 % reserve is 55 % of 200 kWh. The battery holds its energy above a
    // 1 % taper, so its plateau is 120 V / 0.995, and 5 mohm loses 34.6 W at 10 kW.
    let dark = results["WorksInTheDark"].dark_h;
    let dark_expected = 110.0 / 0.995 / 10.0346;
    checks.push(t_true(abs(dark - dark_expected) < 0.01,
        "110 kWh above the reserve buys " + dark + " h of full work in the dark, closed form " + dark_expected + " h"));

    let fast = results["SpedUp"].dark_h;
    let normal_k = results["WorksInTheDark"].lowest_k;
    let fast_k = results["SpedUp"].lowest_k;
    checks.push(t_true(abs(fast - dark) < 0.01 && abs(fast_k - normal_k) < 0.05,
        "a week 1800 times faster gives the same work and cold: " + fast + " h, " + fast_k + " K"));

    let small = results["SmallBattery"];
    checks.push(t_true(small.unpowered_h > 1.0 && small.lowest_k < 260.0,
        "30 kWh loses the servers: " + small.unpowered_h + " h without power, lowest " + small.lowest_k + " K"));

    let hot = results["SmallRadiator"].steady_work;
    let hot_k = results["SmallRadiator"].steady_k;
    checks.push(t_true(hot > 0.05 && hot < 0.95 && hot_k > 323.15 && hot_k < 343.15,
        "half the radiator slows the servers to " + hot + " at " + hot_k + " K"));
    this = finish(this, checks);
}
