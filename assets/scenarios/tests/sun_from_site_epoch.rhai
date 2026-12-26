// The Sun of a scene that authors a date and a place. Four small scenes run
// this file; the site and the prims beside the sensor tell it which one:
//   sun_from_site_epoch.usda           Moon site, epoch, no celestial bodies
//   sun_from_site_epoch_sky.usda       the same site and epoch with a SolarSystem
//   sun_from_site_epoch_earth.usda     Earth site, epoch, no celestial bodies
//   sun_from_site_epoch_missing.usda   Moon site with LunCoEpochAPI but no epoch
//
// The expected azimuth and elevation are JPL Horizons values (observer table,
// quantity 4, airless) for the site at two dates. The first two scenes meet the
// same values within 0.05 degrees, so they agree with each other within 0.1.
// The last scene is the negative case: lint reports the missing epoch and the
// light keeps the direction its transform authors.
//
// Site axes: East = +X, Up = +Y, North = -Z.
const TEST_KIND = "headless";
const PROBE = "/SunFromSiteEpoch/SunSensor/Probe";
// Only the scene without an epoch has this prim.
const NO_EPOCH = "/SunFromSiteEpoch/NoEpoch";
// The direction authored by lighting/sun.usda, `rotateXYZ = (-30, 45, 0)`.
const AUTHORED = #{az: 135.0, el: 30.0};
// 2024-06-21 14:00 UTC, the epoch the scenes author, in TDB.
const EPOCH_JD = 2460483.0841340744;
const MOON = #{
    tolerance_deg: 0.05,
    at_epoch: #{az: 187.346012, el: 65.309435},
    // 2024-06-25 14:00 UTC.
    later_jd: 2460487.0841340744,
    later: #{az: 252.536698, el: 34.520483}
};
const EARTH = #{
    tolerance_deg: 0.15,
    at_epoch: #{az: 60.121969, el: 37.019706},
    // 2024-06-21 20:00 UTC.
    later_jd: 2460483.3341340744,
    later: #{az: 303.452350, el: 43.821766}
};
// Celestial seconds after a seek within which the sky still matches the table:
// the Earth turns 0.004 degrees a second.
const FRESH_S = 5.0;
const MAX_TICKS = 20000;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [find_path(PROBE)], entity_writes: [],
      query_reads: ["GetReadiness", "GetDiagnostics"], required_inputs: []}
}

fn on_start(me, ctx) {
    this.checks = [];
    this.polls = 0;
    this.ticks = 0;
    this.done = false;
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

// Degrees between the probe's Sun and an azimuth and elevation, or `()` before
// the probe publishes one.
fn error_deg(expected) {
    let probe = find_path(PROBE);
    let x = get(probe, "sun_direction_x");
    let y = get(probe, "sun_direction_y");
    let z = get(probe, "sun_direction_z");
    if x == () || y == () || z == () { return (); }
    let az = expected.az * PI() / 180.0;
    let el = expected.el * PI() / 180.0;
    let dx = x - cos(el) * sin(az);
    let dy = y - sin(el);
    let dz = z + cos(el) * cos(az);
    sqrt(dx * dx + dy * dy + dz * dz) * 180.0 / PI()
}

// Seconds of celestial time since `jd`.
fn celestial_s_since(jd) { (clock_snapshot().celestial_epoch_jd - jd) * 86400.0 }

fn seek(jd) {
    let answer = cmd("SetCelestialClock", #{epoch_jd: jd});
    this.check(answer.ok == true, `the celestial clock moves to ${jd}: ${answer}`);
    this.polls = 0;
}

// Two callbacks after the clock reached the date, so the probe has published
// the Sun of a step that ran there.
fn reached(jd) {
    let since = this.celestial_s_since(jd);
    if since >= 0.0 && since < 60.0 { this.polls += 1; }
    this.polls > 2
}

fn check_sun(jd, expected, what) {
    let error = this.error_deg(expected);
    let since = this.celestial_s_since(jd);
    print(`[site-sun] ${what}: error_deg=${error} celestial_s=${since}`);
    this.check(since < FRESH_S, `${what}: sampled ${since} s after its date`);
    this.check(error != () && error < this.site.tolerance_deg,
        `${what}: the Sun is ${error} degrees from az ${expected.az} el ${expected.el}`);
}

fn finish() {
    this.done = true;
    report_verdict(this.checks, "SUN FROM SITE AND EPOCH", "SUN_FROM_SITE_EPOCH");
}

fn dated_task() {
    seq([
        wait_until(|m| query("GetReadiness").ready && this.error_deg(AUTHORED) != ()),
        once(|m| {
            this.site = if site_frame().body_id == 399 { EARTH } else { MOON };
            this.check(this.error_deg(AUTHORED) > 10.0,
                `the light's own transform does not aim the Sun: ${this.error_deg(AUTHORED)} degrees`);
            this.seek(EPOCH_JD);
        }),
        wait_until(|m| this.reached(EPOCH_JD)),
        once(|m| {
            this.check_sun(EPOCH_JD, this.site.at_epoch, "at the authored epoch");
            this.seek(this.site.later_jd);
        }),
        wait_until(|m| this.reached(this.site.later_jd)),
        once(|m| {
            this.check_sun(this.site.later_jd, this.site.later, "at a later date");
            this.finish();
        })
    ])
}

fn undated_task() {
    seq([
        wait_until(|m| query("GetReadiness").ready && this.error_deg(AUTHORED) != ()),
        once(|m| {
            let lint = cmd("RunLint", #{});
            this.check(lint.ok == true, `the stage lint runs: ${lint}`);
            this.polls = 0;
        }),
        // RunLint publishes a pending scope before the queued inspection runs;
        // its report is read from the next frame on.
        wait_until(|m| {
            this.polls += 1;
            let report = query("GetDiagnostics", #{scope: "loaded_stages"});
            this.polls > 2 && report != () && report.available == true && report.complete == true
        }),
        once(|m| {
            let missing = query("GetDiagnostics", #{scope: "loaded_stages"}).diagnostics
                .filter(|f| f.code == "epoch-api-missing-time");
            this.check(missing.len() == 1, `lint names the missing epoch once: ${missing}`);
            let error = this.error_deg(AUTHORED);
            print(`[site-sun] without an epoch: error_deg=${error} missing=${missing}`);
            this.check(error != () && error < 0.001,
                `without an epoch the light keeps its authored direction: ${error} degrees away`);
            this.finish();
        })
    ])
}

fn task(me, ctx) {
    if find_path(NO_EPOCH) < 0 { dated_task() } else { undated_task() }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > MAX_TICKS {
        this.done = true;
        fail_fast(`no verdict after ${MAX_TICKS} ticks; checks so far ${this.checks}`,
            "SUN FROM SITE AND EPOCH", "SUN_FROM_SITE_EPOCH");
    }
}
