// A low orbit with air drag, the Sun and the Moon stays near NASA's GMAT, which
// flew the same start with its full set of forces. The same orbit with gravity and
// J2 only falls behind, so the test also shows that the small forces do the work.
//
// Between two days the satellite moves 7.6 km every second. At 7200 orbit seconds
// per second a tick is 120 s, so each day ends exactly on a tick, and only there
// are the distances read.
//
// A second copy flies at half that speed. After a day it must be where the first
// one was: its distances to GMAT's positions of all three days fix the place.
const MODEL = "/OrbitForces/Comparison";
const HALF_SPEED = "/OrbitForces/HalfSpeed";
const DAYS = 3;
const TIMEOUT_TICKS = 4000;

fn simulation_dependencies(me, ctx) {
    let models = [find_path(MODEL), find_path(HALF_SPEED)];
    #{ modelica_entities: models, entity_reads: models, entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.day = 0;
    this.checks = [];
    this.after_a_day = ();
    this.rates_compared = false;
}

fn at_day(model, day) {
    let days = get(model, "days");
    days != () && abs(days - day) < 1.0e-7
}

fn distances(model) {
    let all = [];
    for name in ["bare", "complete"] {
        for day in 1..=DAYS { all.push(get(model, name + "_day_" + day + "_km")); }
    }
    all
}

fn compare_rates() {
    let half = find_path(HALF_SPEED);
    if this.rates_compared || this.after_a_day == () || !at_day(half, 1) { return; }
    this.rates_compared = true;
    let worst_km = 0.0;
    let slow = distances(half);
    for i in 0..slow.len() { worst_km = max(worst_km, abs(slow[i] - this.after_a_day[i])); }
    print("[orbit-forces] half speed: differs by " + worst_km * 1000.0 + " m after a day");
    this.checks.push(t_true(worst_km < 0.001,
        "the time rate does not change the orbit: " + worst_km * 1000.0 + " m after a day"));
}

fn finish() {
    this.day = DAYS + 1;
    report_verdict(this.checks, "ORBIT FORCES", "ORBIT_FORCES");
}

fn on_tick(me, ctx) {
    if this.day > DAYS { return; }
    this.ticks += 1;
    if this.ticks > TIMEOUT_TICKS {
        this.checks.push("the model reaches the end of day " + (this.day + 1));
        this.finish();
        return;
    }
    this.compare_rates();
    let model = find_path(MODEL);
    if !at_day(model, this.day + 1) { return; }
    this.day += 1;
    if this.day == 1 { this.after_a_day = distances(model); }
    let bare = get(model, "bare_day_" + this.day + "_km");
    let complete = get(model, "complete_day_" + this.day + "_km");
    print("[orbit-forces] day " + this.day + ": from GMAT, km: gravity and J2=" + bare
        + " with drag, Sun and Moon=" + complete);
    this.checks.push(t_true(complete < 3.0, "day " + this.day + ": all forces stay within 3 km, " + complete));
    if this.day < DAYS { return; }
    this.checks.push(t_true(bare > 10.0, "without them the orbit is more than 10 km off after three days, " + bare));
    this.checks.push(t_true(this.rates_compared, "the copy at half speed finished its day"));
    this.finish();
}
