// `GroundAtGeolocation` on the georeferenced Earth field of
// terrain_imagery/ground_at_geolocation.usda: a DEM 1280 m on a side centred on
// 45.25 N 20.40 E. The answer must lie on the ground that `TerrainHeight`
// reports, and convert back to the latitude and longitude that were asked for.
//
// Negative cases: a place outside the map and the far side of the body have no
// ground, and a latitude no place has is refused.
const TEST_KIND = "headless";
const INSIDE = [[45.25, 20.40], [45.2540, 20.4050], [45.2465, 20.3960]];
const MAX_TICKS = 20000;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["GetReadiness", "TerrainHeight", "GroundAtGeolocation"], required_inputs: []}
}

fn on_start(me, ctx) {
    this.checks = [];
    this.heights = [];
    this.ticks = 0;
    this.done = false;
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn ask(lat, lon) { query("GroundAtGeolocation", #{lat: lat, lon: lon}) }

fn check_inside(lat, lon) {
    let ground = ask(lat, lon);
    print(`[ground] ${lat}, ${lon}: ${ground}`);
    if ground == () || ground.found != true {
        this.check(false, `${lat}, ${lon} is on the map: ${ground}`);
        return;
    }
    let at = ground.position;
    let below = query("TerrainHeight", #{x: at[0], z: at[2]});
    this.check(below.found && (below.height - ground.height).abs() < 0.001
        && (below.height - at[1]).abs() < 0.001 && below.entity == ground.entity,
        `${lat}, ${lon} lies on the ground that TerrainHeight reports: ${ground} against ${below}`);
    this.check((below.slope - ground.slope).abs() < 1.0e-9,
        `${lat}, ${lon} has the slope of that ground`);
    this.heights.push(ground.height);
    let place = site_geolocation(at);
    this.check((place.lat - lat).abs() < 1.0e-8 && (place.lon - lon).abs() < 1.0e-8,
        `the ground point converts back to ${lat}, ${lon}: ${place}`);
}

fn task(me, ctx) {
    seq([
        wait_until(|m| {
            let here = query("TerrainHeight", #{x: 0.0, z: 0.0});
            query("GetReadiness").ready && here != () && here.found == true
        }),
        once(|m| {
            for place in INSIDE { this.check_inside(place[0], place[1]); }
            this.check(this.heights.len() == INSIDE.len()
                && (this.heights[0] - this.heights[1]).abs() + (this.heights[0] - this.heights[2]).abs() > 0.01,
                `the field has relief between the places: ${this.heights}`);
            // 0.004 degrees of latitude is 445 m north, which is -Z.
            let north = ask(45.2540, 20.40);
            this.check(north.found && (north.position[2] + 444.8).abs() < 1.0 && north.position[0].abs() < 1.0,
                `a place to the north lies along -Z: ${north}`);
            for place in [[45.30, 20.40], [-45.25, -159.60]] {
                let outside = ask(place[0], place[1]);
                this.check(outside != () && outside.found == false,
                    `${place} has no ground in this scene: ${outside}`);
            }
            let refused = ask(91.0, 20.40);
            this.check(refused != () && refused.ok == false && refused.status == "invalid",
                `a latitude of 91 degrees is refused: ${refused}`);
            this.done = true;
            report_verdict(this.checks, "GROUND AT GEOLOCATION", "GROUND_AT_GEOLOCATION");
        })
    ])
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > MAX_TICKS {
        this.done = true;
        fail_fast(`the terrain was not ready after ${MAX_TICKS} ticks`,
            "GROUND AT GEOLOCATION", "GROUND_AT_GEOLOCATION");
    }
}
