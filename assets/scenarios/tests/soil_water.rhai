// Gate for LunCo.Soil. The bucket and the layered column take the same inputs, reproduce the
// reference days and conserve water over 70 days. The scene shortens a day to one second, so
// a daily amount is written as amount * 86400 mm/d.
const DAY = 86400.0;
const SEASON_DAYS = 70;

fn simulation_dependencies(me, ctx) {
    let all = ["Bucket", "Column", "Dripper", "Blocked"].map(|n| find_path("/World/" + n));
    #{modelica_entities: all, entity_reads: all, entity_writes: all, query_reads: [], required_inputs: []}
}

fn on_start(me, ctx) {
    this.soils = [find_path("/World/Bucket"), find_path("/World/Column")];
    this.names = ["bucket", "column"];
    this.day = 0;
    this.started = false;
    this.checks = [];
    this.lost = [0.0, 0.0];
    this.dry = [0.0, 0.0];
    this.before = [0.0, 0.0];
    this.done = false;
    this.seen = -1.0;
    this.clock = 0.0;
    this.drip_done = false;
    // The dripper gives 0.50 L in 15 minutes at 2 L/h; 60 times the flow does it in 15 seconds.
    for name in ["Dripper", "Blocked"] { this.write(find_path("/World/" + name), [["discharge", 120.0]]); }
}

fn write(entity, writes) {
    let r = cmd("SetPorts", #{target: entity, writes: writes});
    if !r.ok { this.check(false, "input rejected: " + r); }
}
fn check(ok, text) { this.checks.push(t_true(ok, text)); }
fn near(a, b, tolerance) { a != () && abs(a - b) < tolerance }

// The weather of one day, the same for both soils.
fn weather(n) {
    if n == 1 { return [20.0, 1.0, 5.0, 2.0]; }
    if n == 2 { return [0.0, 0.0, 0.0, 50.0]; }
    [if n % 7 == 0 { 28.0 } else { 0.0 }, if n % 14 == 0 { 3.0 } else { 0.0 },
     if n % 5 == 0 { 6.0 } else { 0.0 }, if n < 35 { 2.5 } else { 7.5 }]
}

fn set_day(n) {
    let w = this.weather(n);
    for soil in this.soils {
        this.write(soil, [["rain", w[0] * DAY], ["runoff", w[1] * DAY], ["irrigation", w[2] * DAY],
            ["reference_et", w[3] * DAY]]);
    }
}

fn check_dripper() {
    let open = find_path("/World/Dripper");
    let blocked = find_path("/World/Blocked");
    let volume = get(open, "volume");
    if volume == () || volume < 0.5 - 1e-9 { return; }
    this.drip_done = true;
    this.check(near(volume, 0.5, 1e-6), "the dripper gives 0.50 L: " + volume);
    this.check(near(get(open, "radius"), 0.1564, 1e-4) && near(get(open, "depth"), 0.1877, 1e-4),
        "wetted radius 15.64 cm, depth 18.77 cm: " + get(open, "radius") + ", " + get(open, "depth"));
    // Negative fixture: a blocked dripper wets nothing.
    this.check(get(blocked, "volume") == 0.0 && get(blocked, "radius") == 0.0 && get(blocked, "irrigation") == 0.0,
        "a blocked dripper gives no water");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.clock += dt();
    if !this.started { this.started = true; this.set_day(1); return; }
    if !this.drip_done { this.check_dripper(); }
    // The models step on whole seconds; read and set the next day between two steps.
    if this.clock < this.day.to_float() + 1.5 { return; }
    this.day += 1;
    for i in 0..2 {
        let soil = this.soils[i];
        let name = this.names[i];
        if this.day == 1 {
            this.start_checks(soil, name);
            this.check(near(get(soil, "drained"), 9.75, 1e-6), name + " drains 9.75 mm on day 1: " + get(soil, "drained"));
        }
        if this.day == 2 {
            this.check(near(get(soil, "unmet"), 18.8, 1e-6), name + " leaves 18.80 mm unmet on day 2: " + get(soil, "unmet"));
            this.check(near(get(soil, "available"), 0.0, 1e-6), name + " ends day 2 at the wilting point");
        }
        this.lost[i] += get(soil, "drained");
        this.dry[i] += get(soil, "unmet");
    }
    if this.day < SEASON_DAYS { this.set_day(this.day + 1); return; }
    this.done = true;
    for i in 0..2 {
        let soil = this.soils[i];
        let name = this.names[i];
        let error = get(soil, "budget_error");
        let change = get(soil, "storage") - 81.0;
        let own = get(soil, "total_in") - get(soil, "total_out") - change;
        this.check(near(error, 0.0, 1e-6) && near(own, 0.0, 1e-6), name + " conserves water over 70 days: " + error + ", " + own);
        this.check(this.lost[i] > 20.0 && this.dry[i] > 20.0, name + " reaches both limits: " + this.lost[i] + ", " + this.dry[i]);
        // Negative fixture: the same budget without the drained water does not close.
        this.check(!near(own + this.lost[i], 0.0, 1.0), name + ": a budget that forgets drainage is rejected");
    }
    this.check(this.drip_done, "the dripper finished its watering");
    report_verdict(this.checks, "SOIL WATER", "SOIL_WATER");
}

fn start_checks(soil, name) {
    this.check(near(get(soil, "capacity"), 31.2, 1e-6), name + " can give plants 31.20 mm: " + get(soil, "capacity"));
    this.check(near(get(soil, "storage"), 93.25, 1e-6), name + " holds 93.25 mm at field capacity: " + get(soil, "storage"));
    this.check(near(get(soil, "storage") - get(soil, "available"), 62.05, 1e-6), name + " keeps 62.05 mm at the wilting point");
}
