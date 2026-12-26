// A circular orbit 100 km over the Moon's equator has a closed form, with J2 as well.
// LunCo.Flight flies it in axes that turn with the Moon and LunCo.Orbits in axes that
// do not; both must stay on that circle and on each other.
//
// In 240 s the vehicle flies 392 km. Leaving out J2 would put it 11 m off the circle,
// and leaving out the Coriolis term 250 m, so a metre tells them apart.
const ORBIT = "/FlightFramesMoon/Orbit";
// 240 s at 60 ticks a second.
const FLIGHT_TICKS = 14400;
// 2 pi r / sqrt(mu/r*(1 + 1.5*J2*(R/r)^2)) with the constants of the example. Without
// J2 it is 7067.46 s.
const PERIOD_S = 7066.499;

fn simulation_dependencies(me, ctx) {
    let orbit = find_path(ORBIT);
    #{ modelica_entities: [orbit], entity_reads: [orbit], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.done = false;
    this.separation = 0.0;
    this.circle_error = 0.0;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    let orbit = find_path(ORBIT);
    let separation = get(orbit, "separation");
    let circle_error = get(orbit, "circle_error");
    if separation != () { this.separation = max(this.separation, separation); }
    if circle_error != () { this.circle_error = max(this.circle_error, circle_error); }
    if this.ticks < FLIGHT_TICKS { return; }
    this.done = true;
    let period = get(orbit, "period_s");
    let round_trip = get(orbit, "round_trip");
    let height = get(orbit, "height_km");
    let longitude = get(orbit, "longitude");
    print("[flight-frames-moon] separation=" + this.separation + " m, off the circle=" + this.circle_error
        + " m, period=" + period + " s, round trip=" + round_trip + " m, height=" + height
        + " km, longitude=" + longitude);
    let checks = [];
    if separation == () || circle_error == () || period == () || round_trip == () || height == () || longitude == () {
        checks.push("the model reports its outputs");
    } else {
        checks.push(t_true(this.separation < 1.0, "turning and fixed axes agree, " + this.separation + " m"));
        checks.push(t_true(this.circle_error < 1.0, "the flight stays on the closed-form circle, " + this.circle_error + " m"));
        checks.push(t_true(abs(period - PERIOD_S) < 0.1, "one turn takes the closed-form time, " + period + " s"));
        checks.push(t_true(round_trip < 1.0e-3, "elements give the state back, " + round_trip + " m"));
        checks.push(t_true(abs(height - 100.0) < 1.0e-3, "the height stays 100 km, " + height + " km"));
        // 30 deg at the start and 12.227 deg of flight, less the 0.037 deg the ground turns.
        checks.push(t_true(abs(longitude - 42.190) < 0.02, "the orbit is flown over the turning ground, " + longitude + " deg"));
    }
    report_verdict(checks, "FLIGHT FRAMES MOON", "FLIGHT_FRAMES_MOON");
}
