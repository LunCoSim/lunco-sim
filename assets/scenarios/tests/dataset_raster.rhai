// A raster feeds a scene at a place its inputs name.
//
// The scene is anchored in the Sentinel-2 field fixture, whose parcels hold the
// digital numbers below. "Beneath" is wired to a body that crosses from the
// north-west parcel into the north-east one and leaves the raster. "Point" is a
// latitude and longitude. "Smooth" and "Class" read the same place beside a
// parcel edge with both filters. "Elsewhere" lies off the raster.
const NIR_WEST = 3400.0;
const NIR_EAST = 3200.0;
const RED_WEST = 2600.0;
const RED_EAST = 2500.0;
const TIMEOUT_TICKS = 1800;

fn simulation_dependencies(me, ctx) {
    let reads = [];
    for name in ["Mover", "Beneath", "Point", "Smooth", "Class", "Elsewhere"] {
        reads.push(find_path("/World/" + name));
    }
    #{ modelica_entities: [], entity_reads: reads, entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.done = false;
    this.west = 0;
    this.east = 0;
    this.wrong = "";
    this.last = ();
}

fn port(prim, name) { get(find_path("/World/" + prim), name) }

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    let x = port("Mover", "position_x");
    let dn = port("Beneath", "dn");
    let valid = port("Beneath", "valid");
    if this.ticks > TIMEOUT_TICKS { this.finish(x); return; }
    if x == () || valid == () || this.ticks < 5 { return; }
    // Away from the parcel edge at x = 0, whose pixels blend both values.
    if x > -190.0 && x < -20.0 {
        this.west += 1;
        if dn != NIR_WEST || valid != 1.0 { this.wrong = "at x = " + x + ": " + dn + ", " + valid; }
    }
    if x > 20.0 && x < 300.0 {
        this.east += 1;
        this.last = dn;
        if dn != NIR_EAST || valid != 1.0 { this.wrong = "at x = " + x + ": " + dn + ", " + valid; }
    }
    if x > 1200.0 { this.finish(x); }
}

fn finish(x) {
    this.done = true;
    let smooth = port("Smooth", "dn");
    report_verdict([
        t_true(this.west > 50 && this.east > 50 && this.wrong == "",
            "a moving body reads the raster beneath it: " + this.west + ", " + this.east + ", " + this.wrong),
        t_true(port("Beneath", "valid") == 0.0 && port("Beneath", "dn") != () && port("Beneath", "dn") != 0.0,
            "off the raster the value is kept and not valid: x " + x + ", " + port("Beneath", "dn") + ", " + port("Beneath", "valid")),
        t_true(port("Point", "dn") == RED_WEST && port("Point", "valid") == 1.0 && port("Point", "age_s") == 0.0,
            "a latitude and longitude name a place: " + port("Point", "dn")),
        t_true(smooth != () && smooth < RED_WEST && smooth > RED_EAST, "the default filter blends pixels: " + smooth),
        t_true(port("Class", "dn") == RED_WEST, "`nearest` keeps the pixel's value: " + port("Class", "dn")),
        t_true(port("Elsewhere", "valid") == 0.0 && port("Elsewhere", "dn") == 7.0,
            "a place that was never on the raster keeps the authored value: " + port("Elsewhere", "dn")),
    ], "DATASET RASTER", "DATASET_RASTER");
}
