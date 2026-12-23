// Daily totals of a gauge reach the simulation at midnight.
//
// `daily.json` is the `timeseries` recipe's result for `gauge.csv`: hourly rain
// and a water meter, with a row sent twice on 1 July, a meter reset the same
// day and four missing hours on 2 July. The scene starts two seconds before the
// midnight that ends 1 July. The scenario totals the same samples itself,
// compares them with the prepared file, and writes a total to a live participant as a
// script that listens to a sensor would.
const MIDNIGHT_S = 1782950400.0;
const DAY_S = 86400.0;
const TIMEOUT_TICKS = 1200;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path("/World/Rain"), find_path("/World/Water"), find_path("/World/Coverage"), find_path("/World/Latest")],
       entity_writes: [find_path("/World/Latest")], query_reads: [], required_inputs: [] }
}

fn port(prim, name) { get(find_path("/World/" + prim), name) }

fn options(of, unit) {
    #{ of: of, unit: unit, max_gap_s: 3600.0, boundary_s: 0.0, duplicates: "first", late: "reject" }
}

// The rows of `gauge.csv` from 00:00 on 30 June, as `[unix_s, value]`.
fn gauge() {
    let rain = [];
    let water = [];
    let meter = 100.0;
    for hour in 0..79 {
        if hour == 36 { meter = 0.0; }
        if hour < 53 || hour >= 57 {
            let time = MIDNIGHT_S - 2.0 * DAY_S + hour * 3600.0;
            for copy in 0..(if hour == 30 { 2 } else { 1 }) {
                rain.push([time, if hour <= 24 { 2.0 } else { 1.0 }]);
                water.push([time, meter]);
            }
        }
        meter += 10.0;
    }
    #{ rain: rain, water: water }
}

fn refusal(samples, options) {
    try { period_totals(samples, options); } catch (error) { return "" + error; }
    ""
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.done = false;
    this.checks = [];
    this.before = ();
    this.days = ();
}

fn total_samples() {
    let samples = gauge();
    let rain = samples.rain;
    let water = samples.water;
    this.days = period_totals(rain, options("increment", "mm"));
    this.meter = period_totals(water, options("counter", "L"));
    let again = period_totals(rain, options("increment", "mm"));
    let strict = options("increment", "mm");
    strict.duplicates = "reject";
    let misspelt = options("increment", "mm");
    misspelt.boundry_s = 0.0;
    let july_1 = this.days[2];
    let july_2 = this.days[3];
    this.checks += [
        t_true(july_1.total == 24.0 && july_1.complete && july_1.unit == "mm" && july_1.end_unix_s == MIDNIGHT_S,
            "a repeated row counts once: " + july_1),
        t_true(july_2.total == 20.0 && !july_2.complete && near(july_2.coverage, 19.0 / 24.0),
            "missing hours leave the total incomplete: " + july_2),
        t_true(this.meter[0].total == 240.0 && this.meter[0].complete, "a counter is differenced: " + this.meter[0]),
        t_true(this.meter[1].resets == 1 && !this.meter[1].complete, "a counter reset is flagged: " + this.meter[1]),
        t_true("" + again == "" + this.days, "the same samples give the same totals"),
        t_true(refusal(rain, strict).contains("given twice"), "a repeated row can be refused: " + refusal(rain, strict)),
        t_true(refusal(rain, misspelt).contains("boundry_s"), "an unknown option is refused: " + refusal(rain, misspelt)),
    ];
    let written = cmd("SetPorts", #{ target: find_path("/World/Latest"),
        writes: [["total", july_1.total], ["coverage", july_1.coverage], ["sample_time", july_1.end_unix_s]] });
    if written.ok != true { throw "the total was not written: " + written; }
}

fn near(value, expected) { value != () && abs(value - expected) < 1e-9 }

fn state() {
    #{ rain: port("Rain", "rain"), rain_valid: port("Rain", "valid"), water: port("Water", "water"),
       water_valid: port("Water", "valid"), rain_coverage: port("Coverage", "rain_coverage"),
       water_coverage: port("Coverage", "water_coverage") }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > TIMEOUT_TICKS {
        this.checks.push(t_true(false, "timed out: " + utc() + ", " + this.state()));
        this.finish();
        return;
    }
    if this.days == () {
        this.total_samples();
        return;
    }
    if utc() < "2026-07-01T23:59:59" { return; }
    if this.before == () && utc() < "2026-07-01T23:59:59.9" { this.before = this.state(); return; }
    if utc() < "2026-07-02T00:00:01" { return; }
    let before = this.before;
    let after = this.state();
    this.checks += [
        t_true(before != () && before.rain == 48.0 && before.rain_valid == 1.0 && before.water == 240.0 && before.water_valid == 1.0,
            "until midnight the ports hold the totals of 30 June: " + before),
        t_true(after.rain == this.days[2].total && after.rain_valid == 1.0 && after.rain_coverage == 1.0,
            "at midnight the total of 1 July is published: " + after),
        t_true(after.water == 240.0 && after.water_valid == 0.0 && near(after.water_coverage, this.meter[1].coverage),
            "an incomplete total is not valid and its coverage says so: " + after),
        t_true(port("Latest", "total") == 24.0 && port("Latest", "coverage") == 1.0 && port("Latest", "valid") == 1.0,
            "a total from the script is published by a live participant: " + port("Latest", "total") + ", " + port("Latest", "valid")),
    ];
    this.finish();
}

fn finish() {
    this.done = true;
    report_verdict(this.checks, "DATASET TOTALS", "DATASET_TOTALS");
}
