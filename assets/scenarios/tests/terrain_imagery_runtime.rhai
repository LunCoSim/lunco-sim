// @timing presentation
// Runtime dated-imagery drape over a WGS84 DEM: the catalog chooses the
// acquisition, the terrain owner reads Sentinel-2 L2A-shaped UTM 34N bands,
// masks clouds by scene classification, and publishes NDVI. Switching dates,
// replaying a date, rejecting imagery outside the site, and clearing the
// drape are all observed through the public `TerrainImagery` query. The
// scene is a Twin: dated bands are read by the Twin's stable addresses, the
// off-site band by its library address, and an unopened Twin's address is
// refused.
import "lunco://scripting/lib/imagery.rhai" as imagery;

const LIBRARY_BANDS = "lunco://scenes/tests/terrain_imagery/fixtures/earth_imagery_field/imagery/";
const UNOPENED_TWIN_BAND = "twin://uuid-00000000000000000000000000000000/imagery/B04.tif";

fn twin_band(name) {
    twin_address("twin:/fixtures/earth_imagery_field/imagery/" + name)
}

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["TerrainImagery"], required_inputs: []}
}

// Dataset rows in the `ListDatasets` shape a Twin catalog publishes.
fn band_row(scene, datetime, cloud_cover, band) {
    let date = datetime.sub_string(0, 10);
    date.replace("-", "");
    #{
        artifact_uri: twin_band("S2_" + date + "_" + band + ".tif"),
        metadata: #{imagery: #{
            scene: scene, datetime: datetime, band: band, cloud_cover: cloud_cover,
            reflectance_scale: 0.0001, reflectance_offset: -0.1
        }}
    }
}

fn catalog() {
    let rows = [#{artifact_uri: twin_address("twin:/fixtures/earth_imagery_field"), metadata: ()}];
    for band in ["B04", "B08", "SCL"] {
        rows.push(band_row("S2_FIELD_20250512", "2025-05-12T09:40:39Z", 8.0, band));
        rows.push(band_row("S2_FIELD_20250803", "2025-08-03T09:40:41Z", 0.4, band));
    }
    // A cloudier pass between them is skipped by the cloud-cover policy.
    rows.push(band_row("S2_FIELD_20250620", "2025-06-20T09:40:39Z", 92.0, "B04"));
    rows
}

fn on_start(me, ctx) {
    this.done = false;
    this.checks = [];
    this.acquisitions = imagery::acquisitions(catalog());
    this.generation = 0;
    this.spring = ();
    this.spring_red = "";
}

fn request(args) {
    let admitted = cmd("SetTerrainImagery", args);
    if admitted.ok != true { throw(admitted.to_string()); }
    this.generation += 1;
}

fn settled(m) {
    if this.done { return true; }
    let state = imagery::terrain_imagery();
    state != () && state.generation == this.generation && state.state != "loading"
}

fn select_spring(m) {
    this.checks.push(t_true(this.acquisitions.len == 3, "the catalog groups bands into three acquisitions"));
    let spring = imagery::acquisition_on_or_before(this.acquisitions, "2025-07-01", 50.0, ["B04", "B08"]);
    this.spring_red = spring.bands.B04;
    this.checks.push(t_true(spring.scene == "S2_FIELD_20250512",
        "a June date selects the latest clear acquisition, skipping the cloudy pass"));
    this.request(imagery::ndvi_request(spring, 0.85, 256));
}

// A step whose product did not publish ends the gate with the owner's error.
fn published(state, expected) {
    if state.state == "ready" { return true; }
    this.checks.push(t_true(false, expected + " (state " + state.state + ": " + state.error + ")"));
    this.done = true;
    report_verdict(this.checks, "TERRAIN IMAGERY RUNTIME", "TERRAIN_IMAGERY_RUNTIME");
    false
}

fn record_spring(m) {
    let state = imagery::terrain_imagery();
    if !this.published(state, "the spring NDVI publishes") { return; }
    this.spring = state;
    this.checks.push(t_true(state.state == "ready" && state.draped && state.label == "S2_FIELD_20250512",
        "the spring NDVI is published as a terrain drape"));
    this.checks.push(t_true(state.valid_fraction > 0.85 && state.valid_fraction < 0.99,
        "scene classification masks the clouded parcel"));
    this.checks.push(t_true(state.mean > 0.3 && state.max > 0.75 && state.min < 0.25,
        "spring NDVI separates canopy from bare soil"));
    // Georeferenced placement: terrain-local x is east, -z is north.
    let probe = query("TerrainImagery", #{points: [[-300.0, -300.0], [300.0, -300.0],
        [-300.0, 300.0], [300.0, 300.0], [5000.0, 0.0]]}).terrains[0].samples;
    this.checks.push(t_true(probe[0] > 0.78 && probe[0] < 0.87,
        "the north-west canopy parcel lies north-west on the terrain"));
    this.checks.push(t_true(probe[1] > 0.15 && probe[1] < 0.23 && probe[2] > 0.49 && probe[2] < 0.57,
        "the bare north-east and young south-west parcels keep their places"));
    this.checks.push(t_true(probe[3] == () && probe[4] == (),
        "the clouded south-east texel is masked and off-crop points carry no value"));
    let summer = imagery::acquisition_on_or_before(this.acquisitions, "2025-09-01", 50.0, ["B04", "B08"]);
    this.request(imagery::ndvi_request(summer, 0.85, 256));
}

fn record_summer(m) {
    if this.done { return; }
    let state = imagery::terrain_imagery();
    if !this.published(state, "the summer NDVI publishes") { return; }
    this.checks.push(t_true(state.state == "ready" && state.label == "S2_FIELD_20250803",
        "switching the date publishes the summer acquisition"));
    this.checks.push(t_true(state.valid_fraction > 0.999, "the clear summer pass covers the whole crop"));
    this.checks.push(t_true(state.mean < this.spring.mean - 0.05,
        "the harvested wheat parcel lowers the field NDVI"));
    let spring = imagery::acquisition_on_or_before(this.acquisitions, "2025-05-31", 50.0, ["B04", "B08"]);
    this.request(imagery::ndvi_request(spring, 0.85, 256));
}

fn record_replay(m) {
    if this.done { return; }
    let state = imagery::terrain_imagery();
    if !this.published(state, "the replayed spring NDVI publishes") { return; }
    this.checks.push(t_true(state.state == "ready" && state.mean == this.spring.mean
        && state.valid_fraction == this.spring.valid_fraction
        && state.min == this.spring.min && state.max == this.spring.max,
        "replaying the spring date reproduces the identical product"));
    this.checks.push(t_true(this.spring_red.starts_with("twin://uuid-"),
        "the dated bands are read by the Twin's stable address"));
    this.request(reflectance(LIBRARY_BANDS + "S2_OFFSITE_B04.tif", "offsite"));
}

fn reflectance(red, label) {
    #{product: "reflectance", red: red,
      reflectance_scale: 0.0001, reflectance_offset: -0.1, range_min: 0.0, range_max: 0.3,
      resolution: 64, opacity: 1.0, label: label}
}

fn record_offsite(m) {
    if this.done { return; }
    let state = imagery::terrain_imagery();
    this.checks.push(t_true(state.state == "failed" && !state.draped
        && state.error.contains("does not overlap"),
        "imagery that does not cover the site fails visibly and removes the drape"));
    this.request(reflectance(UNOPENED_TWIN_BAND, "unopened"));
}

fn record_unopened(m) {
    if this.done { return; }
    let state = imagery::terrain_imagery();
    this.checks.push(t_true(state.state == "failed" && !state.draped
        && state.error.contains("is not readable"),
        `an address in a Twin that is not open is refused (${state.error})`));
    let admitted = cmd("ClearTerrainImagery", #{});
    if admitted.ok != true { throw(admitted.to_string()); }
    this.generation += 1;
}

fn record_cleared(m) {
    if this.done { return; }
    let state = imagery::terrain_imagery();
    this.checks.push(t_true(state.state == "ready" && !state.draped && state.valid_fraction == (),
        "clearing restores the authored terrain material"));
    this.done = true;
    report_verdict(this.checks, "TERRAIN IMAGERY RUNTIME", "TERRAIN_IMAGERY_RUNTIME");
}

fn task(me, ctx) {
    seq([
        once(Fn("select_spring")),
        wait_until(Fn("settled")),
        once(Fn("record_spring")),
        wait_until(Fn("settled")),
        once(Fn("record_summer")),
        wait_until(Fn("settled")),
        once(Fn("record_replay")),
        wait_until(Fn("settled")),
        once(Fn("record_offsite")),
        wait_until(Fn("settled")),
        once(Fn("record_unopened")),
        wait_until(Fn("settled")),
        once(Fn("record_cleared"))
    ])
}
