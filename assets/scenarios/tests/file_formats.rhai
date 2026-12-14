// @timing presentation
// Reading Twin data files from a script, and the celestial conversions that
// place them. The Twin holds a GeoJSON field (a polygon with a hole, a point
// and a track), CSV and JSONL logs, and malformed versions of each.
//
// Checks: twin_read reads text by handle; CSV keeps quoted commas, quotes and
// empty fields and round-trips through to_csv; JSONL keeps types; GeoJSON
// features convert to site points, the hole is subtracted from the area and
// the measures match the geodesy; the site frame and body catalog agree; a
// conversion round-trips; a known city distance matches a published value.
// Negatives: a path out of the Twin, `.lunco/` state, a missing file and a
// read over its limit are refused; an unequal CSV row, an invalid JSONL line,
// an open polygon ring and swapped [lat, lon] each throw an error naming the
// problem.
import "lunco://scripting/lib/geojson.rhai" as geojson;

const TIMEOUT_TICKS = 1200;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

// Files read in order; each result is kept by name.
fn files() {
    ["field.geojson", "open_ring.geojson", "swapped.geojson", "probe.csv", "bad.csv",
     "events.jsonl", "bad.jsonl"]
}

fn error_of(f) {
    try { f.call(); return ""; } catch (error) { return "" + error; }
}

fn refused(path) {
    try { twin_read(path); return ""; } catch (error) { return "" + error; }
}

fn near(a, b, tolerance) { (a - b).abs() <= tolerance }

fn on_start(me, ctx) {
    this.phase = "read";
    this.waited = 0;
    this.checks = [];
    this.texts = #{};
    this.next = 0;
    this.pending = ();
    this.limited = ();
    this.missing = ();
}

fn finish(problem) {
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "FILE FORMATS", "FILE_FORMATS");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS { this.finish("timed out reading file " + this.next); return; }
    if this.phase == "read" {
        if this.pending == () {
            if this.next == 0 {
                let escape = refused("../file_formats.rhai");
                let state = refused(".lunco/settings.json");
                this.checks.push(t_true(escape.contains("must be a path inside the Twin"), "a path out of the Twin is refused: " + escape));
                this.checks.push(t_true(state.contains("local Twin state"), "local .lunco state is refused: " + state));
                this.limited = twin_read("data/probe.csv", 16);
                this.missing = twin_read("data/absent.csv");
            }
            this.pending = twin_read("data/" + files()[this.next]);
            return;
        }
        let reply = twin_read_result(this.pending);
        if reply == () { return; }
        let name = files()[this.next];
        if !reply.ok { this.finish("cannot read " + name + ": " + reply.error); return; }
        this.texts[name] = reply.text;
        this.pending = ();
        this.next += 1;
        if this.next < files().len() { return; }
        this.phase = "limits";
        return;
    }
    if this.phase == "limits" {
        let limited = twin_read_result(this.limited);
        let missing = twin_read_result(this.missing);
        if limited == () || missing == () { return; }
        this.checks.push(t_true(!limited.ok && limited.error.contains("16-byte read limit"), "a read over its limit fails: " + limited.error));
        this.checks.push(t_true(!missing.ok && missing.error.contains("does not exist"), "a missing file fails: " + missing.error));
        this.phase = "checks";
        this.check_tables();
        this.check_celestial();
        this.check_geojson();
        this.finish("");
        return;
    }
    if this.phase == "checks" {
        this.finish("a check threw an error (see the log)");
    }
}

fn check_tables() {
    let rows = parse_csv(this.texts["probe.csv"]);
    this.checks.push(t_true(rows.len() == 3 && rows[0].moisture_pct == "31.5" && rows[1].note == "after rain, light"
        && rows[2].moisture_pct == "" && rows[2].note == "probe \"B\" offline",
        "CSV keeps quoted commas, quotes and empty fields: " + rows));
    let text = to_csv(rows, ["utc", "moisture_pct", "note"]);
    this.checks.push(t_true(parse_csv(text) == rows, "CSV round-trips through to_csv: " + text));
    let plain = parse_csv("a;b\n1;2\n", #{ delimiter: ";", header: false });
    this.checks.push(t_true(plain == [["a", "b"], ["1", "2"]], "CSV reads another delimiter without a header: " + plain));
    let text = this.texts["bad.csv"];
    let bad = error_of(|| parse_csv(text));
    this.checks.push(t_true(bad.contains("CSV line 3") && bad.contains("3 fields"), "an unequal CSV row throws, naming its line: " + bad));
    let missing_column = error_of(|| to_csv([#{ utc: "x" }], ["utc", "note"]));
    this.checks.push(t_true(missing_column.contains("has no `note`"), "to_csv refuses a row missing a column: " + missing_column));

    let events = parse_jsonl(this.texts["events.jsonl"]);
    this.checks.push(t_true(events.len() == 2 && events[0].litres == 120 && events[1].probe == "B" && events[1].wet == 861,
        "JSONL keeps each line's values and types: " + events));
    this.checks.push(t_true(parse_jsonl(to_jsonl(events)) == events, "JSONL round-trips through to_jsonl"));
    let text = this.texts["bad.jsonl"];
    let bad = error_of(|| parse_jsonl(text));
    this.checks.push(t_true(bad.contains("JSONL line 2"), "an invalid JSONL line throws, naming it: " + bad));
}

fn check_celestial() {
    let frame = site_frame();
    let earth = celestial_body("Earth");
    this.checks.push(t_true(frame != () && frame.body_id == 399 && frame.lat == 45.25 && earth != () && earth.id == 399
        && frame.radius_m == earth.radius_m && celestial_body(399).name == earth.name
        && celestial_bodies().some(|b| b.id == 301),
        "the site frame names its body, and the catalog agrees: " + frame));
    let r = frame.radius_m;
    let origin = site_position(#{ lat: frame.lat, lon: frame.lon, height: frame.height });
    this.checks.push(t_true(origin.all(|v| v.abs() < 1e-6), "the anchor is the site origin: " + origin));
    // 0.001° north at the anchor's height h: exactly (R + h)·sin δ north and
    // (R + h)·(cos δ − 1) down on the tangent plane.
    let d = (0.001).to_radians();
    let rh = r + frame.height;
    let north = site_position([frame.lat + 0.001, frame.lon, frame.height]);
    this.checks.push(t_true(near(north[2], -rh * d.sin(), 1e-6) && near(north[1], rh * (d.cos() - 1.0), 1e-6) && north[0].abs() < 1e-6,
        "a point north of the site lies on −Z: " + north));
    let back = site_geolocations(site_positions([[45.2512, 20.4031, 81.5]]))[0];
    this.checks.push(t_true(near(back.lat, 45.2512, 1e-10) && near(back.lon, 20.4031, 1e-10) && near(back.height, 81.5, 1e-6),
        "site_positions and site_geolocations invert each other: " + back));
    let paris_london = great_circle_distance([48.8566, 2.3522], [51.5074, -0.1278], 6371000.0);
    this.checks.push(t_true(near(paris_london, 343500.0, 1000.0), "Paris to London is about 343.5 km: " + paris_london));
    let fixed = geodetic_to_body_fixed([0.0, 90.0], 1000.0);
    this.checks.push(t_true(near(fixed[2], -1000.0, 1e-9) && body_fixed_to_geodetic(fixed, 1000.0).lon == 90.0 && wrap_lon(270.0) == -90.0,
        "body-fixed conversions use East-of-Greenwich = −Z: " + fixed));
    let bad = error_of(|| site_positions([[45.0, 20.0], [95.0, 20.0]]));
    this.checks.push(t_true(bad.contains("point 1") && bad.contains("outside ±90"), "a batch names its invalid point: " + bad));
}

fn check_geojson() {
    let features = geojson::features(this.texts["field.geojson"]);
    this.checks.push(t_true(features.len() == 3 && features[0].id == "field-1" && features[0].properties.crop == "maize",
        "a FeatureCollection reads its features and properties"));
    let field = geojson::to_site(features[0].geometry);
    // Expected area on the tangent plane: outer 0.002° × 0.003° minus a 0.0005° square hole.
    let r = site_frame().radius_m;
    let cell = |dlat, dlon, lat| (dlat.to_radians() * r) * (dlon.to_radians() * r * lat.to_radians().cos());
    let expected = cell.call(0.002, 0.003, 45.2520) - cell.call(0.0005, 0.0005, 45.25175);
    let area = geojson::area_m2(field);
    this.checks.push(t_true(near(area, expected, expected * 0.002), "the field area subtracts its hole: " + area + " vs " + expected));
    let well = geojson::to_site(features[1].geometry);
    this.checks.push(t_true(well.points.all(|v| v.abs() < 1e-6), "the well at the anchor is the site origin: " + well.points));
    let track = geojson::length_m(geojson::to_site(features[2].geometry));
    let along = great_circle_distance([45.25, 20.40], [45.251, 20.40], r) + great_circle_distance([45.251, 20.40], [45.251, 20.401], r);
    this.checks.push(t_true(near(track, along, 0.05), "the track length matches the great-circle legs: " + track + " vs " + along));
    this.checks.push(t_true(geojson::lat_lon_points(features[2].geometry)[1] == [45.251, 20.4], "lat_lon_points swaps to [lat, lon]"));
    let text = this.texts["open_ring.geojson"];
    let open_ring = error_of(|| geojson::features(text));
    this.checks.push(t_true(open_ring.contains("not closed"), "an open polygon ring is refused: " + open_ring));
    let text = this.texts["swapped.geojson"];
    let swapped = error_of(|| geojson::features(text));
    this.checks.push(t_true(swapped.contains("look swapped"), "a [lat, lon] position is refused as swapped: " + swapped));
    let other = error_of(|| geojson::features(`{"type": "GeometryCollection", "geometries": []}`));
    this.checks.push(t_true(other.contains("not supported"), "an unsupported geometry type is named: " + other));
}
