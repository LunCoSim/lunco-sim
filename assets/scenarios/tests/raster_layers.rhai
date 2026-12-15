// Raster layers sampled without a DEM terrain. The scene is anchored on Earth
// at the Sentinel-2 field fixture (45.25 N 20.40 E) and has no terrain. It
// loads the late-summer near-infrared and red bands (UTM 34N, 10 m pixels) as
// named layers, converts site positions over each parcel to latitude and
// longitude with `site_geolocation`, and reads the digital numbers the fixture
// generator wrote there through the `RasterLayer` query, many points at once.
// A newer load of a layer name replaces the older one, a point off the raster
// has no value, and a missing source, an unknown layer, a bad filter and an
// unloaded layer are each refused visibly.
const TIMEOUT_TICKS = 1200;
const BANDS = "lunco://scenes/tests/terrain_imagery/fixtures/earth_imagery_field/imagery/";

// Site positions (east = +x, north = -z) over each parcel, away from the
// parcel edges, and the late-summer digital numbers there:
// DN = (reflectance + 0.1) * 10000.
const PARCELS = [
    #{ name: "north-west", position: [-200.0, 0.0, -200.0], nir: 3400.0, red: 2600.0 },
    #{ name: "north-east", position: [200.0, 0.0, -200.0], nir: 3200.0, red: 2500.0 },
    #{ name: "south-west", position: [-200.0, 0.0, 200.0], nir: 5600.0, red: 1300.0 },
    #{ name: "south-east", position: [200.0, 0.0, 200.0], nir: 4000.0, red: 1700.0 }
];

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["RasterLayer"], required_inputs: [] }
}

fn layer(args) { query("RasterLayer", args) }

// Whether `reply` is a refusal whose reason contains `text`.
fn refused(reply, text) {
    reply.ok == false && reply.error.contains(text)
}

fn point(position) {
    let geo = site_geolocation(position);
    if geo == () { throw "no site geolocation for " + position; }
    [geo.lat, geo.lon]
}

fn on_start(me, ctx) {
    this.done = false;
    this.checks = [];
    this.waited = 0;
    this.phase = "load";
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "RASTER LAYERS", "RASTER_LAYERS");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS { this.finish("timed out in phase " + this.phase); return; }
    if this.phase == "load" {
        let anchor = site_geolocation([0.0, 0.0, 0.0]);
        this.checks.push(t_true(anchor != () && (anchor.lat - 45.25).abs() < 1e-9 && (anchor.lon - 20.40).abs() < 1e-9,
            "the site origin is the anchor 45.25 N 20.40 E: " + anchor));
        let north = site_geolocation([0.0, 0.0, -1000.0]);
        let east = site_geolocation([1000.0, 0.0, 0.0]);
        this.checks.push(t_true(north != () && north.lat > anchor.lat && (north.lon - anchor.lon).abs() < 1e-9,
            "a site point 1 km north lies north of the anchor: " + north));
        this.checks.push(t_true(east != () && east.lon > anchor.lon,
            "a site point 1 km east lies east of the anchor: " + east));
        this.checks.push(t_true(site_geolocation(()) == (), "no position has no geolocation"));
        // `nir` is loaded twice; the newer load (B08) must win over B04.
        for args in [
            #{ layer: "nir", source: BANDS + "S2_20250803_B04.tif", unit: "DN" },
            #{ layer: "nir", source: BANDS + "S2_20250803_B08.tif", unit: "DN" },
            #{ layer: "red", source: BANDS + "S2_20250803_B04.tif", unit: "DN" },
            #{ layer: "missing", source: BANDS + "S2_19990101_B04.tif", unit: "DN" }
        ] {
            let loaded = cmd("LoadRasterLayer", args);
            if loaded.ok != true { this.finish("LoadRasterLayer was rejected: " + loaded); return; }
        }
        this.phase = "wait";
        return;
    }
    if this.phase == "wait" {
        let states = ["nir", "red", "missing"].map(|name| layer(#{ layer: name }));
        if states.some(|reply| reply.state == "loading") { return; }
        let nir = states[0];
        let red = states[1];
        let missing = states[2];
        this.checks.push(t_true(nir.state == "ready" && nir.width == 180 && nir.height == 180 && nir.unit == "DN",
            "the nir layer holds the 180 x 180 band with its unit: " + nir));
        this.checks.push(t_true(nir.source.ends_with("S2_20250803_B08.tif"),
            "the newer load of `nir` replaced the older one: " + nir));
        this.checks.push(t_true(red.state == "ready", "the red layer is ready: " + red));
        this.checks.push(t_true(missing.state == "failed" && missing.error != () && missing.values.is_empty(),
            "a missing source fails the layer with its reason: " + missing));

        let points = PARCELS.map(|parcel| point(parcel.position));
        // Ten kilometres east of the site is off the 1.8 km band.
        points.push(point([10000.0, 0.0, 0.0]));
        for name in ["nir", "red"] {
            for filter in ["nearest", "bilinear"] {
                let reply = layer(#{ layer: name, points: points, filter: filter });
                let wrong = [];
                for i in 0..PARCELS.len() {
                    let expected = PARCELS[i][name];
                    let value = reply.values[i];
                    if value == () || (value - expected).abs() > 0.5 {
                        wrong.push(PARCELS[i].name + " " + value + " (want " + expected + ")");
                    }
                }
                this.checks.push(t_true(wrong.is_empty(), name + " " + filter + ": each parcel reads its digital number: " + wrong));
                this.checks.push(t_true(reply.values[PARCELS.len()] == (),
                    name + " " + filter + ": a point off the raster has no value"));
            }
        }

        // One query samples a grid of cells: 32 x 32 points over the field.
        let grid = [];
        for row in 0..32 {
            for col in 0..32 {
                grid.push(point([-775.0 + 50.0 * col, 0.0, -775.0 + 50.0 * row]));
            }
        }
        let cells = layer(#{ layer: "nir", points: grid });
        this.checks.push(t_true(cells.values.len() == 1024 && cells.values.all(|value| value != ()),
            "a 32 x 32 grid over the field is sampled in one query"));

        let unknown = layer(#{ layer: "soil" });
        this.checks.push(t_true(refused(unknown, "no layer `soil`"),
            "an unknown layer is refused: " + unknown));
        let filter = layer(#{ layer: "nir", filter: "cubic" });
        this.checks.push(t_true(refused(filter, "`filter` must be"),
            "an unknown filter is refused: " + filter));
        let bad_point = layer(#{ layer: "nir", points: [[45.25]] });
        this.checks.push(t_true(refused(bad_point, "points[0]"),
            "a malformed point is refused: " + bad_point));
        let unloaded = cmd("UnloadRasterLayer", #{ layer: "red" });
        let gone = layer(#{ layer: "red" });
        this.checks.push(t_true(unloaded.ok == true && refused(gone, "no layer `red`"),
            "an unloaded layer is gone: " + gone));
        this.finish("");
    }
}
