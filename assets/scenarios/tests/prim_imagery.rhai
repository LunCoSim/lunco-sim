// Runtime imagery on a flat field plane, without a DEM terrain. The scene is
// anchored on Earth at the Sentinel-2 field fixture (45.25 N 20.40 E). Its
// 1.6 km `Field` plane carries the terrain shader. The gate drapes late-summer
// NDVI on the plane with `SetTerrainImagery` and a `target`, reads the product
// under each parcel through the `TerrainImagery` query, then switches to the
// spring acquisition at runtime: values change and the cloud over the
// south-east parcel is masked by its scene class. Negative cases: a target
// without a shader material and a target without a mesh (the sun) fail
// visibly, and clearing removes the drape from the plane's look.
const TIMEOUT_TICKS = 1800;
fn bands() { "lunco://scenes/tests/terrain_imagery/fixtures/earth_imagery_field/imagery/" }

// Site positions (east = +x, north = -z) over each parcel, and NDVI from the
// fixture's reflectances, (nir - red) / (nir + red).
fn parcels() { [
    #{ name: "north-west", x: -400.0, z: -400.0, summer: 0.08 / 0.40, spring: 0.38 / 0.46 },
    #{ name: "north-east", x: 400.0, z: -400.0, summer: 0.07 / 0.37, spring: 0.07 / 0.37 },
    #{ name: "south-west", x: -400.0, z: 400.0, summer: 0.43 / 0.49, spring: 0.18 / 0.34 },
    #{ name: "south-east", x: 500.0, z: 600.0, summer: 0.23 / 0.37, spring: 0.31 / 0.41 }
] }
// Inside the spring cloud (200 m around east 300, north -300).
fn cloud() { [300.0, 300.0] }

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["TerrainImagery"], required_inputs: [] }
}

fn request(target, date, label) {
    #{
        target: target, product: "ndvi", label: label,
        red: bands() + "S2_" + date + "_B04.tif",
        nir: bands() + "S2_" + date + "_B08.tif",
        classes: bands() + "S2_" + date + "_SCL.tif",
        mask_classes: [3, 8, 9, 10],
        reflectance_scale: 0.0001, reflectance_offset: -0.1,
        range_min: -0.2, range_max: 0.9, resolution: 64, opacity: 0.8
    }
}

// The imagery entry of entity `id`, or ().
fn entry(id, points) {
    for item in query("TerrainImagery", #{ points: points }).terrains {
        if item.entity == id { return item; }
    }
    ()
}

fn points() {
    let points = parcels().map(|parcel| [parcel.x, parcel.z]);
    points.push(cloud());
    // Outside the 1.6 km plane.
    points.push([1200.0, 0.0]);
    points
}

fn on_start(me, ctx) {
    this.done = false;
    this.checks = [];
    this.waited = 0;
    this.phase = "summer";
    this.field = find_path("/PrimImagery/Field");
    this.marker = find_path("/PrimImagery/Marker");
    this.sun = find_path("/PrimImagery/Sun");
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "PRIM IMAGERY", "PRIM_IMAGERY");
}

fn values_match(item, season) {
    let wrong = [];
    for i in 0..parcels().len() {
        let expected = parcels()[i][season];
        let value = item.samples[i];
        if value == () || (value - expected).abs() > 0.01 {
            wrong.push(parcels()[i].name + " " + value + " (want " + expected + ")");
        }
    }
    wrong
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS { this.finish("timed out in phase " + this.phase); return; }
    if this.phase == "summer" {
        if this.field == () || this.marker == () { return; }
        let sent = cmd("SetTerrainImagery", request(this.field, "20250803", "summer"));
        if sent.ok != true { this.finish("SetTerrainImagery was rejected: " + sent); return; }
        cmd("SetTerrainImagery", request(this.marker, "20250803", "marker"));
        cmd("SetTerrainImagery", request(this.sun, "20250803", "sun"));
        this.phase = "wait-summer";
        return;
    }
    if this.phase == "wait-summer" {
        let item = entry(this.field, points());
        if item == () { return; }
        // The plane's mesh is projected after the scene starts; until then
        // the request fails as not yet placeable, and is sent again.
        if item.state == "failed" && (item.error.contains("no mesh") || item.error.contains("not loaded yet")) {
            cmd("SetTerrainImagery", request(this.field, "20250803", "summer"));
            return;
        }
        if item.state == "loading" || (item.state == "ready" && item.overlay != true) { return; }
        this.checks.push(t_true(item.prim == true && item.state == "ready" && item.label == "summer" && item.draped,
            "the summer NDVI drape is ready on the field plane: " + item.error));
        this.checks.push(t_true(item.overlay == true, "the field plane's look shows the drape as its overlay"));
        let wrong = values_match(item, "summer");
        this.checks.push(t_true(wrong.is_empty(), "each parcel shows its summer NDVI: " + wrong));
        this.checks.push(t_true(item.samples[parcels().len()] != () && item.samples[parcels().len() + 1] == (),
            "summer has no cloud, and a point off the plane has no value"));
        this.checks.push(t_true(item.valid_fraction > 0.99, "the bands cover the whole plane: " + item.valid_fraction));
        let marker = entry(this.marker, []);
        this.checks.push(t_true(marker != () && marker.state == "failed" && marker.error.contains("shader material"),
            "a target without a shader material fails: " + marker));
        let sun = entry(this.sun, []);
        this.checks.push(t_true(sun != () && sun.state == "failed" && sun.error.contains("no mesh"),
            "a target without a mesh fails: " + sun));
        this.generation = item.generation;
        // Switch the acquisition at runtime; no scene authoring.
        cmd("SetTerrainImagery", request(this.field, "20250512", "spring"));
        this.phase = "wait-spring";
        return;
    }
    if this.phase == "wait-spring" {
        let item = entry(this.field, points());
        if item == () || item.label != "spring" || item.state == "loading" || item.overlay != true { return; }
        this.checks.push(t_true(item.state == "ready" && item.generation > this.generation,
            "the spring acquisition replaced the summer one: " + item.error));
        let wrong = values_match(item, "spring");
        this.checks.push(t_true(wrong.is_empty(), "each parcel shows its spring NDVI: " + wrong));
        this.checks.push(t_true(item.samples[parcels().len()] == (),
            "the spring cloud over the south-east parcel is masked"));
        this.checks.push(t_true(item.valid_fraction < 0.99, "the masked cloud lowers coverage: " + item.valid_fraction));
        cmd("ClearTerrainImagery", #{});
        this.phase = "cleared";
        return;
    }
    if this.phase == "cleared" {
        let item = entry(this.field, []);
        if item == () || item.draped { return; }
        if item.overlay != false { return; }
        this.checks.push(t_true(true, "clearing removes the drape from the field plane's look"));
        this.finish("");
    }
}
