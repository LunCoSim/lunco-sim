// @timing presentation
// A raster composite declared from Rhai, built without network and read back
// as a raster layer. The Twin holds the Sentinel-2-shaped field fixture: the
// spring pass split into two same-day tiles (west and east halves, DN 0 as
// no-data elsewhere) with a cloud over the south-east parcel (SCL class 9),
// and a complete late-summer pass. The composite lists the two spring tiles,
// then summer. The tiles join, the cloud falls through to summer, and cells
// east of every band stay missing. The report in the composite says how many
// cells each source filled and carries the attribution. Requesting it again
// reuses the cached result, and a changed source list makes it stale.
// Negative cases: a source that does not exist fails the build readably, and
// a composite with a `url` is refused at declaration.
const TEST_KIND = "editor";
const TIMEOUT_TICKS = 3600;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListDatasets", "RasterLayer"], required_inputs: [] }
}

fn band(name) { "twin:/fixtures/earth_imagery_field/imagery/S2_" + name + ".tif" }

fn sources(order) {
    let spring_w = #{ band: band("20250512_W_B04"), classes: band("20250512_W_SCL"),
                      mask_classes: [3, 8, 9, 10], label: "2025-05-12",
                      attribution: "Copernicus Sentinel-2 data 2025" };
    let spring_e = #{ band: band("20250512_E_B04"), classes: band("20250512_E_SCL"),
                      mask_classes: [3, 8, 9, 10], label: "2025-05-12",
                      attribution: "Copernicus Sentinel-2 data 2025" };
    let summer = #{ band: band("20250803_B04"), label: "2025-08-03",
                    attribution: "Copernicus Sentinel-2 data 2025" };
    if order == "spring-first" { [spring_w, spring_e, summer] } else { [summer, spring_w, spring_e] }
}

// 1.8 km east-west by 1.6 km north-south around the site; the bands reach
// 900 m from the centre, so the eastmost 100 m is outside every source.
fn grid() {
    let sw = site_geolocation([-800.0, 0.0, 800.0]);
    let ne = site_geolocation([1000.0, 0.0, -800.0]);
    #{ min_lat: sw.lat, min_lon: sw.lon, max_lat: ne.lat, max_lon: ne.lon, width: 180, height: 160 }
}

fn declaration(order, missing_source) {
    let spec = grid();
    spec.filter = "nearest";
    spec.sources = sources(order);
    if missing_source { spec.sources[0].band = band("19990101_B04"); }
    #{ name: "Red composite", url: "", dest: "composites/red.tif", composite: spec }
}

fn declare(key, entry) {
    try {
        return "accepted " + declare_dataset(key, entry);
    } catch (error) {
        return "rejected " + error;
    }
}

fn dataset(key) {
    for entry in query("ListDatasets", #{}).datasets {
        if entry.key == key && entry.group == "runtime" { return entry; }
    }
    ()
}

fn point(x, z) {
    let geo = site_geolocation([x, 0.0, z]);
    [geo.lat, geo.lon]
}

fn on_start(me, ctx) {
    this.phase = "declare";
    this.waited = 0;
    this.checks = [];
}

fn finish(problem) {
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "RASTER COMPOSITE", "RASTER_COMPOSITE");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS { this.finish("timed out in phase " + this.phase + " " + dataset("red")); return; }
    if this.phase == "declare" {
        // The Twin's datasets are discovered after the scene starts.
        let declared = declare("red", declaration("summer-first", false));
        if declared.contains("still being discovered") { return; }
        if !declared.starts_with("accepted ") { this.finish("the composite was refused: " + declared); return; }
        this.priming = false;
        this.phase = "prime";
        return;
    }
    if this.phase == "prime" {
        // The Twin cache outlives a run. Leave another source order installed,
        // so the composite checked below is built by this run.
        let primed = dataset("red");
        if primed.state.kind == "missing" {
            if !this.priming {
                let declared = declare("red", declaration("summer-first", false));
                if !declared.starts_with("accepted ") { this.finish("the composite was refused: " + declared); return; }
                let requested = cmd("RequestDataset", #{ id: dataset("red").id });
                if requested.ok != true { this.finish("RequestDataset was refused: " + requested); return; }
                this.priming = true;
            }
            return;
        }
        if primed.state.kind == "failed" { this.finish("the priming composite failed: " + primed.state); return; }
        if primed.state.kind != "installed" { return; }
        let declared = declare("red", declaration("spring-first", false));
        if !declared.starts_with("accepted ") { this.finish("the composite was refused: " + declared); return; }
        this.checks.push(t_true(dataset("red").state.kind == "missing",
            "the composite is unbuilt before it is requested: " + dataset("red").state));
        let with_url = declaration("spring-first", false);
        with_url.url = "https://fixture.invalid/red.tif";
        let refused = declare("with_url", with_url);
        this.checks.push(t_true(refused.starts_with("rejected ") && refused.contains("leave `url` empty"),
            "a composite with a url is refused: " + refused));
        let broken = declaration("spring-first", true);
        broken.dest = "composites/broken.tif";
        declare("broken", broken);
        let requested = cmd("RequestDataset", #{ id: dataset("red").id });
        cmd("RequestDataset", #{ id: dataset("broken").id });
        if requested.ok != true { this.finish("RequestDataset was refused: " + requested); return; }
        this.phase = "build";
        return;
    }
    if this.phase == "build" {
        let red = dataset("red");
        let broken = dataset("broken");
        if red == () || broken == () { this.finish("a declared composite is not listed"); return; }
        let done = |entry| entry.state.kind == "installed" || entry.state.kind == "failed";
        if !done.call(red) || !done.call(broken) { return; }
        this.checks.push(t_true(red.state.kind == "installed", "the composite is built: " + red.state));
        this.checks.push(t_true(broken.state.kind == "failed" && broken.state.error.contains("19990101_B04"),
            "a missing source fails the build and names the source: " + broken.state));
        if red.state.kind != "installed" { this.finish(""); return; }
        cmd("LoadRasterLayer", #{ layer: "red", source: red.artifact_uri, unit: "DN" });
        this.phase = "read";
        return;
    }
    if this.phase == "read" {
        let points = [point(-400.0, -400.0), point(400.0, -400.0), point(-400.0, 400.0),
                      point(500.0, 600.0), point(300.0, 300.0), point(950.0, 0.0)];
        let layer = query("RasterLayer", #{ layer: "red", points: points, filter: "nearest" });
        if layer.ok == false { this.finish("the composite cannot be read: " + layer.error); return; }
        if layer.state == "loading" { return; }
        if layer.state != "ready" { this.finish("the composite layer failed: " + layer.error); return; }
        // DN = (reflectance + 0.1) * 10000 of the red band.
        let v = layer.values;
        this.checks.push(t_true(v[0] == 1400.0 && v[2] == 1800.0, "the west tile fills the western parcels: " + v));
        this.checks.push(t_true(v[1] == 2500.0 && v[3] == 1500.0, "the east tile of the same day joins it: " + v));
        this.checks.push(t_true(v[4] == 1700.0, "the cloud falls through to the summer pass: " + v[4]));
        this.checks.push(t_true(v[5] == (), "a cell east of every band stays missing"));
        let m = layer.metadata;
        let cells = parse_int(m.composite_cells);
        let filled = [parse_int(m.source_0_cells), parse_int(m.source_1_cells), parse_int(m.source_2_cells)];
        let missing = parse_int(m.composite_missing_cells);
        this.checks.push(t_true(cells == 180 * 160 && filled[0] + filled[1] + filled[2] + missing == cells,
            "the report accounts for every cell: " + filled + " + " + missing + " of " + cells));
        this.checks.push(t_true(filled.all(|n| n > 0) && missing > 0,
            "each source filled cells and the uncovered strip is missing: " + filled + ", " + missing));
        this.checks.push(t_true(m.source_0_label == "2025-05-12" && m.source_2_label == "2025-08-03"
            && m.attribution == "Copernicus Sentinel-2 data 2025",
            "the report names each source's date and the attribution: " + m.attribution));
        // Cached: requesting again keeps the installed result.
        cmd("RequestDataset", #{ id: dataset("red").id });
        this.phase = "cached";
        return;
    }
    if this.phase == "cached" {
        let red = dataset("red");
        if red.state.kind != "installed" && red.state.kind != "failed" { return; }
        this.checks.push(t_true(red.state.kind == "installed", "requesting it again keeps the cached composite"));
        declare("red", declaration("summer-first", false));
        let changed = dataset("red");
        this.checks.push(t_true(changed.state.kind == "missing",
            "a changed source list makes the cached composite stale: " + changed.state));
        this.finish("");
    }
}
