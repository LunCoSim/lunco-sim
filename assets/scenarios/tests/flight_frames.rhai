// An orbit is flown twice, by LunCo.Flight in axes that turn with the Earth and by
// LunCo.Orbits in axes that do not; the two must stay together. The elements taken
// from the first state must give that state back, and the standard atmosphere must
// agree with rows of its own table.
const ORBIT = "/FlightFrames/Orbit";
const AIR = "/FlightFrames/Air";
// Two minutes of flight, 900 km along the orbit, 60 ticks a second.
const FLIGHT_TICKS = 7200;

fn simulation_dependencies(me, ctx) {
    let orbit = find_path(ORBIT);
    let air = find_path(AIR);
    #{ modelica_entities: [orbit, air], entity_reads: [orbit, air], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.done = false;
    this.widest = 0.0;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    let orbit = find_path(ORBIT);
    let separation = get(orbit, "separation");
    if separation != () && separation > this.widest { this.widest = separation; }
    if this.ticks < FLIGHT_TICKS { return; }
    this.done = true;
    let air = find_path(AIR);
    let round_trip = get(orbit, "round_trip");
    let height = get(orbit, "height_km");
    let worst = get(air, "worst");
    let density = get(air, "density");
    print("[flight-frames] separation=" + this.widest + " m, round trip=" + round_trip
        + " m, height=" + height + " km, table difference=" + worst + ", density at 120 km=" + density);
    let checks = [];
    if separation == () || round_trip == () || height == () || worst == () || density == () {
        checks.push("both models report their outputs");
    } else {
        checks.push(t_true(this.widest < 1.0, "turning and fixed axes agree, " + this.widest + " m"));
        checks.push(t_true(round_trip < 1.0e-3, "elements give the state back, " + round_trip + " m"));
        checks.push(t_true(height > 240.0 && height < 300.0, "the orbit is flown, " + height + " km"));
        checks.push(t_true(worst < 1.0e-3, "the atmosphere agrees with its table, " + worst));
        checks.push(t_true(density > 1.0e-9 && density < 1.0e-7, "air at 120 km is thin but there, " + density));
    }
    report_verdict(checks, "FLIGHT FRAMES", "FLIGHT_FRAMES");
}
