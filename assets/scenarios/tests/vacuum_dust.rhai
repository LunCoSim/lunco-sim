// Dust on ground without air starts, thins and stops with the engines.
//
// The lander comes down from 25 m at 1 m/s, throttles to 60 % at 4 m, and stops its engines on the ground at 25 s.
const FULL_N = 1600.0;
fn soil() { find_path("/VacuumDustTest/Dust/Soil") }
fn exhaust() { find_path("/VacuumDustTest/Lander/Exhaust/Bounds") }
fn lander() { find_path("/VacuumDustTest/Lander") }
fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [soil()], entity_reads: [], entity_writes: [], query_reads: ["ReadPorts"], required_inputs: [] }
}
fn on_start(me, ctx) { this.t = 0.0; this.done = false; this.first = -1.0; this.full = 0.0; this.low = 0.0; this.before = 0.0; this.quiet = 0.0; this.gone = -1.0; this.cloud = 0.0; this.left = 0.0; }
fn on_tick(me, ctx) {
    if this.done { return; }
    this.t += dt();
    let h = if this.t < 25.0 { 25.0 - this.t } else { 0.0 };
    let level = if this.t < 21.0 { 1.0 } else if this.t < 25.0 { 0.6 } else { 0.0 };
    write_ports(soil(), [["axis_n", level * FULL_N], ["height_m", h]]);
    write_ports(exhaust(), [["level", level]]);
    write_ports(lander(), [["translation_y", h + 0.6]]);
    let v = #{}; for p in read_ports(soil(), ["sheet_kg_s", "cloud_kg_s", "tail_m", "front_m", "grain_mps", "pressure_pa", "eroded_kg"]).ports { v[p.name] = p.value; }
    if v.sheet_kg_s > 0.05 && this.first < 0.0 { this.first = h; }
    if this.first < 0.0 && v.sheet_kg_s > this.quiet { this.quiet = v.sheet_kg_s; }
    if this.t < 20.9 { this.full = v.sheet_kg_s; }
    if this.t < 24.9 { this.low = v.sheet_kg_s; this.before = v.grain_mps; }
    if v.cloud_kg_s > this.cloud { this.cloud = v.cloud_kg_s; }
    // The last grains have passed the edge of what is drawn, 60 m away.
    if this.t > 25.0 && this.gone < 0.0 && v.tail_m > 60.0 { this.gone = this.t - 25.0; this.left = v.eroded_kg; }
    if this.t < 29.0 { return; }
    this.done = true;
    print("[vacuum dust] starts " + this.first + " m up, " + this.full + " kg/s at full thrust, " + this.low + " kg/s throttled, grains at " + this.before + " m/s, gone " + this.gone + " s after the engines, " + v.eroded_kg + " kg lifted");
    report_verdict([
        t_true(this.first > 11.0 && this.first < 18.0, "dust starts where Blue Ghost's cameras saw it, 14 to 17 m, within 3 m; here at " + this.first),
        t_true(this.full > 0.5, "it grows on the way down, " + this.full + " kg/s"),
        t_true(this.low < 0.8 * this.full, "it thins when the engines throttle, " + this.low + " kg/s"),
        t_true(this.gone > 0.0 && this.gone < 2.0, "it is gone within 2 s of the engines' stop, " + this.gone + " s"),
        t_true(v.eroded_kg - this.left < 0.01, "nothing is lifted once they are off"),
        t_true(this.cloud < 0.001, "no cloud under a lander without a ring of engines, " + this.cloud)
    ], "VACUUM DUST", "VACUUM DUST");
}
